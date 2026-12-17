//! Synthetic HTTP and SSE checks. No provider account is used.
#![cfg(any(feature = "google", feature = "mistral"))]
mod common;
use common::{json_response, sse_response, TestServer};
use llmserde_client::{
    stream::StreamAccumulator,
    types::{ChatRequest, Content, FinishReason},
    ProviderClient,
};
use serde_json::json;

fn request() -> ChatRequest {
    serde_json::from_value(json!({
        "model":"fixture","messages":[{"role":"user","content":"Return the JSON result."}],
        "response_format":{"type":"json_schema","json_schema":{"name":"answer",
            "schema":{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]}}}
    }))
    .unwrap()
}

#[cfg(feature = "google")]
#[tokio::test]
async fn gemini_uses_the_same_structured_format_for_both_generate_content_routes() {
    use llmserde_client::{GoogleClient, GoogleConfig};
    let frame = json!({"responseId":"gemini-reply","candidates":[{"content":{
        "role":"model","parts":[{"text":r#"{"ok":true}"#}]},"finishReason":"STOP"}]});
    for stream in [false, true] {
        let wire = if stream {
            sse_response(&[
                &format!("data: {frame}\n\n"),
                "data: {\"usageMetadata\":{\"totalTokenCount\":7}}\n\n",
            ])
        } else {
            json_response("200 OK", &frame.to_string())
        };
        let server = TestServer::serve(wire).await;
        let client =
            GoogleClient::new(GoogleConfig::new("fixture").with_base_url(server.base_url()))
                .unwrap();
        let reply = if stream {
            let mut reader = client.chat_stream(&request()).await.unwrap();
            let mut acc = StreamAccumulator::new();
            while let Some(event) = reader.recv().await {
                acc.push(&event.unwrap());
            }
            let response = acc.finish();
            assert_eq!(
                serde_json::to_value(&response.usage).unwrap()["total_tokens"],
                7
            );
            response
        } else {
            client.chat(&request()).await.unwrap()
        };
        let captured = server.captured();
        let path = if stream {
            "/v1beta/models/fixture:streamGenerateContent?alt=sse"
        } else {
            "/v1beta/models/fixture:generateContent"
        };
        assert_eq!(captured.path(), path);
        assert_eq!(
            captured.json()["generationConfig"],
            json!({
                "responseFormat":{"text":{"mimeType":"APPLICATION_JSON","schema":{
                    "type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]
                }}}
            })
        );
        assert_eq!(reply.id.as_deref(), Some("gemini-reply"));
        assert_eq!(reply.choices[0].finish_reason, Some(FinishReason::Stop));
        assert_eq!(
            reply.choices[0].message.content,
            Content::from(r#"{"ok":true}"#)
        );
    }
}

#[cfg(feature = "google")]
#[tokio::test]
async fn gemini_filter_after_valid_json_is_still_a_filter() {
    use llmserde_client::{GoogleClient, GoogleConfig};
    let frame = json!({"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":r#"{"ok":true}"#}]}}]});
    let server = TestServer::serve(sse_response(&[
        &format!("data: {frame}\n\n"),
        "data: {\"candidates\":[{\"index\":0,\"finishReason\":\"SAFETY\"}]}\n\n",
    ]))
    .await;
    let client =
        GoogleClient::new(GoogleConfig::new("fixture").with_base_url(server.base_url())).unwrap();
    let mut stream = client.chat_stream(&request()).await.unwrap();
    let mut acc = StreamAccumulator::new();
    while let Some(chunk) = stream.recv().await {
        acc.push(&chunk.unwrap());
    }
    let choice = acc.finish().choices.remove(0);
    assert_eq!(choice.message.content, Content::from(r#"{"ok":true}"#));
    assert_eq!(choice.finish_reason, Some(FinishReason::ContentFilter));
}

#[cfg(feature = "mistral")]
#[tokio::test]
async fn mistral_thinking_is_never_part_of_the_answer() {
    use llmserde_client::{mistral_config, MistralClient};
    let parts = json!([{"type":"thinking","thinking":[{"type":"text","text":"analysis"}],"closed":true},
        {"type":"text","text":r#"{"ok":true}"#}]);
    for stream in [false, true] {
        let key = if stream { "delta" } else { "message" };
        let frame = json!({"model":"fixture","choices":[{"index":0,key:{
            "role":"assistant","content":parts,"tool_calls":null},"finish_reason":"stop"}]});
        let wire = if stream {
            sse_response(&[&format!("data: {frame}\n\ndata: [DONE]\n\n")])
        } else {
            json_response("200 OK", &frame.to_string())
        };
        let server = TestServer::serve(wire).await;
        let client = MistralClient::new(
            mistral_config()
                .with_base_url(server.base_url())
                .with_api_key("fixture"),
        )
        .unwrap();
        let mut req = request();
        req.extra.insert("reasoning_effort".into(), json!("low"));
        let response = if stream {
            let mut reader = client.chat_stream(&req).await.unwrap();
            let mut acc = StreamAccumulator::new();
            while let Some(event) = reader.recv().await {
                acc.push(&event.unwrap());
            }
            acc.finish()
        } else {
            client.chat(&req).await.unwrap()
        };
        assert_eq!(server.captured().json()["reasoning_effort"], "low");
        let choice = &response.choices[0];
        assert_eq!(choice.finish_reason, Some(FinishReason::Stop));
        assert_eq!(choice.message.content, Content::from(r#"{"ok":true}"#));
        assert_eq!(
            choice.message.reasoning_content.as_deref(),
            Some("analysis")
        );
    }
}
