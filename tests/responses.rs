#![cfg(feature = "openai-responses")]
mod common;

use common::{json_response, sse_response, TestServer};
use llmserde_client::responses::{ResponseRequest, ResponseStreamEvent};
use llmserde_client::{ClientError, ResponsesClient, ResponsesConfig};
use serde_json::json;

fn envelope() -> serde_json::Value {
    // Same wire shape as the vendor-derived response_text conformance vector.
    json!({"id":"resp_1","object":"response","status":"completed","model":"test",
        "output":[{"type":"message","id":"msg_1","role":"assistant","status":"completed",
        "content":[{"type":"output_text","text":"pong","annotations":[]}]}],
        "future_field":{"keep":true}})
}

#[tokio::test]
async fn responds_with_native_input_and_preserves_the_envelope() {
    let body = envelope();
    let server = TestServer::serve(json_response("200 OK", &body.to_string())).await;
    let client = ResponsesClient::new(
        ResponsesConfig::new("secret").with_base_url(format!("{}/v1", server.base_url())),
    )
    .unwrap();
    let mut request = ResponseRequest::new("test", "ping");
    request.stream = Some(true);
    request.previous_response_id = Some("resp_previous".into());
    request
        .extra
        .insert("tools".into(), json!([{"type":"web_search"}]));
    let response = client.respond(&request).await.unwrap();
    let sent = server.captured();
    assert_eq!(sent.path(), "/v1/responses");
    assert_eq!(sent.header("authorization"), Some("Bearer secret"));
    assert_eq!(sent.json()["input"], "ping");
    assert_eq!(sent.json()["stream"], false);
    assert_eq!(sent.json()["previous_response_id"], "resp_previous");
    assert_eq!(sent.json()["tools"], request.extra["tools"]);
    assert_eq!(response.output_text(), "pong");
    assert_eq!(
        serde_json::to_value(response).unwrap()["future_field"],
        body["future_field"]
    );
    assert_eq!(request.stream, Some(true));
}

#[tokio::test]
async fn streams_fragmented_events_and_stops_at_terminal() {
    let terminal = format!(
        "event: response.completed\ndata: {}\n\n",
        json!({"type":"response.completed","sequence_number":2,"response":envelope()})
    );
    let server = TestServer::serve(sse_response(&[
        "event: response.future\ndata: {\"type\":\"response.future\",",
        "\"sequence_number\":1,\"payload\":{\"keep\":true}}\n\n",
        &terminal,
        "data: not JSON\n\n",
    ]))
    .await;
    let client =
        ResponsesClient::new(ResponsesConfig::new("k").with_base_url(server.base_url())).unwrap();
    let mut stream = client
        .respond_stream(&ResponseRequest::new("test", "ping"))
        .await
        .unwrap();
    let first = stream.recv().await.unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(first).unwrap()["payload"]["keep"],
        true
    );
    assert!(matches!(
        stream.recv().await.unwrap().unwrap(),
        ResponseStreamEvent::Completed { .. }
    ));
    assert!(stream.recv().await.is_none());
    assert_eq!(server.captured().json()["stream"], true);
}

#[tokio::test]
async fn eof_without_a_terminal_event_is_an_error() {
    let server =
        TestServer::serve(sse_response(&["data: {\"type\":\"response.future\"}\n\n"])).await;
    let client =
        ResponsesClient::new(ResponsesConfig::new("k").with_base_url(server.base_url())).unwrap();
    let mut stream = client
        .respond_stream(&ResponseRequest::new("test", "ping"))
        .await
        .unwrap();
    assert!(stream.recv().await.unwrap().is_ok());
    assert!(matches!(
        stream.recv().await.unwrap(),
        Err(ClientError::Stream(_))
    ));
    assert!(stream.recv().await.is_none());
}

#[tokio::test]
async fn http_failures_keep_retry_information() {
    let server = TestServer::serve(common::json_response_with_headers(
        "429 Too Many Requests",
        &[("Retry-After", "9")],
        "{}",
    ))
    .await;
    let client =
        ResponsesClient::new(ResponsesConfig::new("k").with_base_url(server.base_url())).unwrap();
    let error = client
        .respond(&ResponseRequest::new("test", "ping"))
        .await
        .unwrap_err();
    assert!(error.should_retry());
    assert_eq!(error.retry_after(), Some(std::time::Duration::from_secs(9)));
}

#[tokio::test]
async fn native_unsuccessful_terminal_events_remain_data_not_success_claims() {
    for kind in ["response.failed", "response.incomplete"] {
        let event = json!({"type":kind,"sequence_number":1,"response":{
            "id":"resp_failure","status":kind.trim_start_matches("response."),
            "model":"test","output":[],"error":{"code":"fixture","message":"not completed"},
            "incomplete_details":{"reason":"max_output_tokens"}}});
        let wire = format!("data: {event}\n\n");
        let server = TestServer::serve(sse_response(&[&wire])).await;
        let client =
            ResponsesClient::new(ResponsesConfig::new("k").with_base_url(server.base_url()))
                .unwrap();
        let mut stream = client
            .respond_stream(&ResponseRequest::new("test", "ping"))
            .await
            .unwrap();
        let received = serde_json::to_value(stream.recv().await.unwrap().unwrap()).unwrap();
        assert_eq!(received["type"], event["type"]);
        assert_eq!(received["response"]["error"], event["response"]["error"]);
        assert_eq!(
            received["response"]["incomplete_details"],
            event["response"]["incomplete_details"]
        );
        assert!(
            stream.recv().await.is_none(),
            "native API ends after returning the unsuccessful terminal state"
        );
    }
}
