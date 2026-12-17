#![cfg(feature = "openai")]

mod common;

use std::time::Duration;

use common::{json_response, read_request, CapturedRequest};
use llmserde_client::types::{ChatRequest, FinishReason};
use llmserde_client::{ClientError, ProviderClient, ZllmiClient};
use serde_json::{json, Value};
use tokio::{io::AsyncWriteExt, net::TcpListener, task::JoinHandle, time::timeout};

const MODEL: &str = "Qwen/Qwen3-4B";
const REV: &str = "1cfa9a7208912126459214e8b04321603b3df60c";
const SESSION: &str = "11111111111111111111111111111111";
const CALLER: &str = "ab000000000000000000000000000001";
const DEPLOYED_MODEL: &str = "Qwen/Qwen3-14B";
const DEPLOYED_REV: &str = "40c069824f4251a91eefaf281ebe4c544efd3e18";
const PLAN: &str = "d1723f076257efc0c0587b755da44697a9687e5cdcc70d6dbe2c3919b909151b";

fn request() -> Value {
    json!({"model":MODEL, "messages":[{"role":"system","content":"Return JSON."},{"role":"user","content":"Record twelve cartons."}],"max_tokens":3})
}

fn caps() -> Value {
    json!({"schema_version":1,"scope":"loaded_server","device_session":SESSION,"generation_available":true,
        "model":{"id":MODEL,"revision":REV},"requests":{"context_tokens":32,"max_new_tokens":8,"max_body_bytes":65536,
        "max_prompt_bytes":4096,"chat_completions":true}})
}

fn completion(id: Option<&str>, limited: bool) -> Value {
    let text = r#"{"cartons":12}"#;
    json!({"id":"chatcmpl-1234567890abcdef1234567890abcdef","object":"chat.completion","model":MODEL,
        "choices":[{"index":0,"message":{"role":"assistant","content":text},"finish_reason":if limited {"length"} else {"stop"}}],
        "usage":{"prompt_tokens":2,"completion_tokens":3,"total_tokens":5},
        "zllmi_receipt":{"event":"receipt","caller_request_id":id,"device_session":SESSION,"model_id":MODEL,"model_revision":REV,
            "request_timeout_ms":"echo","text":text,"stop_reason":if limited {"max_new_tokens"} else {"eos"},"prompt_ids":[5,8],"generated_ids":[9,10,11]}})
}

fn deployment(id: Option<&str>, limited: bool) -> (Value, Value) {
    let mut discovery = caps();
    discovery.as_object_mut().unwrap().remove("device_session");
    discovery["scope"] = json!("loaded_deployment_epoch");
    discovery["session"] = json!(SESSION);
    discovery["plan_id"] = json!(PLAN);
    discovery["model"] = json!({"id":DEPLOYED_MODEL,"revision":DEPLOYED_REV});

    let mut reply = completion(id, limited);
    reply["model"] = json!(DEPLOYED_MODEL);
    let receipt = &mut reply["zllmi_receipt"];
    receipt.as_object_mut().unwrap().remove("device_session");
    receipt.as_object_mut().unwrap().remove("model_revision");
    receipt["session"] = json!(SESSION);
    receipt["plan_id"] = json!(PLAN);
    receipt["model_id"] = json!(DEPLOYED_MODEL);
    receipt["revision"] = json!(DEPLOYED_REV);
    receipt["worker_sequences_reset"] = json!(true);
    (discovery, reply)
}

fn echo_deadline(doc: &mut Value, request: &CapturedRequest) {
    if let Some(ms) = doc.pointer_mut("/zllmi_receipt/request_timeout_ms") {
        if *ms == "echo" {
            *ms = json!(request
                .header("x-zllmi-timeout-ms")
                .unwrap()
                .parse::<u32>()
                .unwrap());
        }
    }
}

enum Reply {
    Json(Value),
    Wire(Vec<u8>),
}

fn ok(doc: &Value) -> Reply {
    Reply::Json(doc.clone())
}

async fn peer(replies: Vec<Reply>) -> (ZllmiClient, JoinHandle<Vec<CapturedRequest>>) {
    peer_for(MODEL, REV, replies).await
}

async fn peer_for(
    model: &str,
    rev: &str,
    replies: Vec<Reply>,
) -> (ZllmiClient, JoinHandle<Vec<CapturedRequest>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let mut captured = Vec::new();
        for reply in replies {
            let (mut socket, _) = timeout(Duration::from_secs(3), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let request = read_request(&mut socket).await;
            let bytes = match reply {
                Reply::Json(mut doc) => {
                    echo_deadline(&mut doc, &request);
                    json_response("200 OK", &doc.to_string()).remove(0)
                }
                Reply::Wire(bytes) => bytes,
            };
            captured.push(request);
            socket.write_all(&bytes).await.unwrap();
            socket.shutdown().await.unwrap();
        }
        captured
    });
    let client = ZllmiClient::new(port, model, rev, Duration::from_secs(3)).unwrap();
    (client, server)
}

#[tokio::test]
async fn canonical_request_carries_bounded_native_headers_and_checked_eos_receipt() {
    let mut reply = completion(None, false);
    let (client, server) = peer(vec![ok(&caps()), ok(&reply)]).await;
    let provider: &dyn ProviderClient = &client;
    let request: ChatRequest = serde_json::from_value(request()).unwrap();
    let result = provider.chat(&request).await.unwrap();
    assert_eq!(provider.name(), "zllmi");
    assert_eq!(provider.wire_surface(), "openai");
    assert_eq!(result.choices[0].finish_reason, Some(FinishReason::Stop));
    let requests = server.await.unwrap();
    echo_deadline(&mut reply, &requests[1]);
    assert_eq!(result.extra["zllmi_receipt"], reply["zllmi_receipt"]);
    assert_eq!(requests[0].request_line, "GET /v1/capabilities HTTP/1.1");
    assert!(requests[0].body.is_empty());
    assert_eq!(
        requests[1].request_line,
        "POST /v1/chat/completions HTTP/1.1"
    );
    assert_eq!(requests[1].header("x-zllmi-receipt"), Some("full"));
    assert_eq!(requests[1].header("x-zllmi-request-id"), None);
    assert_eq!(requests[1].header("authorization"), None);
    assert!((1..=3000).contains(
        &requests[1]
            .header("x-zllmi-timeout-ms")
            .unwrap()
            .parse::<u32>()
            .unwrap()
    ));
    assert_eq!(requests[1].json(), serde_json::to_value(request).unwrap());
}

#[tokio::test]
async fn valid_json_at_the_token_limit_stays_length_and_caller_id_survives() {
    let mut reply = completion(Some(CALLER), true);
    let (client, server) = peer(vec![ok(&caps()), ok(&reply)]).await;
    let mut req = request();
    req.as_object_mut().unwrap().remove("max_tokens");
    req["max_completion_tokens"] = json!(3);
    req["n"] = json!(1);
    let response = client
        .chat_with_id(&serde_json::from_value(req).unwrap(), CALLER)
        .await
        .unwrap();
    assert_eq!(
        response.choices[0].finish_reason,
        Some(FinishReason::Length)
    );
    let requests = server.await.unwrap();
    echo_deadline(&mut reply, &requests[1]);
    assert_eq!(response.extra["zllmi_receipt"], reply["zllmi_receipt"]);
    assert_eq!(requests[1].header("x-zllmi-request-id"), Some(CALLER));
}

#[tokio::test]
async fn deployment_epoch_binds_the_configured_checkpoint_plan_deadline_and_retirement() {
    let mut req = request();
    req["model"] = json!(DEPLOYED_MODEL);
    let req: ChatRequest = serde_json::from_value(req).unwrap();
    for (id, limited, finish) in [
        (None, false, FinishReason::Stop),
        (Some(CALLER), true, FinishReason::Length),
    ] {
        let (discovery, mut reply) = deployment(id, limited);
        let (client, server) = peer_for(
            DEPLOYED_MODEL,
            DEPLOYED_REV,
            vec![ok(&discovery), ok(&reply)],
        )
        .await;
        let result = if let Some(id) = id {
            client.chat_with_id(&req, id).await.unwrap()
        } else {
            client.chat(&req).await.unwrap()
        };
        let requests = server.await.unwrap();
        assert_eq!(requests[0].path(), "/v1/capabilities");
        assert_eq!(requests[1].path(), "/v1/chat/completions");
        assert_eq!(requests[1].header("x-zllmi-request-id"), id);
        assert_eq!(requests[1].json()["model"], DEPLOYED_MODEL);
        echo_deadline(&mut reply, &requests[1]);
        assert_eq!(result.extra["zllmi_receipt"], reply["zllmi_receipt"]);
        assert_eq!(result.choices[0].finish_reason, Some(finish));
    }
}

#[tokio::test]
async fn refuses_unbound_or_unavailable_deployments_before_dispatch() {
    let mut req = request();
    req["model"] = json!(DEPLOYED_MODEL);
    let req = serde_json::from_value(req).unwrap();
    for (path, value) in [
        ("/session", json!("bad")),
        ("/plan_id", json!(PLAN.to_uppercase())),
        ("/model/revision", json!(REV)),
        ("/generation_available", json!(false)),
        ("/requests/chat_completions", json!(false)),
    ] {
        let (mut discovery, _) = deployment(None, false);
        *discovery.pointer_mut(path).unwrap() = value;
        discovery["device_session"] = json!(SESSION);
        let (client, server) = peer_for(DEPLOYED_MODEL, DEPLOYED_REV, vec![ok(&discovery)]).await;
        assert!(
            matches!(client.chat(&req).await, Err(ClientError::PolicyRefused)),
            "{path}"
        );
        assert_eq!(server.await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn refuses_cross_epoch_cross_plan_or_incomplete_deployment_receipts() {
    let mut req = request();
    req["model"] = json!(DEPLOYED_MODEL);
    let req = serde_json::from_value(req).unwrap();
    for (field, value) in [
        ("session", json!(CALLER)),
        ("plan_id", json!("0".repeat(64))),
        ("revision", json!(REV)),
        ("worker_sequences_reset", json!(false)),
        ("worker_sequences_reset", Value::Null),
        ("caller_request_id", Value::Null),
        ("request_timeout_ms", json!(4000)),
        ("request_timeout_ms", Value::Null),
    ] {
        let (discovery, mut reply) = deployment(Some(CALLER), false);
        let receipt = &mut reply["zllmi_receipt"];
        receipt[field] = value;
        // Single-server fields cannot substitute for the deployment's own identity.
        receipt["device_session"] = json!(SESSION);
        receipt["model_revision"] = json!(DEPLOYED_REV);
        let (client, server) = peer_for(
            DEPLOYED_MODEL,
            DEPLOYED_REV,
            vec![ok(&discovery), ok(&reply)],
        )
        .await;
        assert!(
            matches!(
                client.chat_with_id(&req, CALLER).await,
                Err(ClientError::Conversion(_))
            ),
            "{field}"
        );
        assert_eq!(server.await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn unrepresentable_calls_are_refused_before_any_connection() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let client = ZllmiClient::new(
        listener.local_addr().unwrap().port(),
        MODEL,
        REV,
        Duration::from_secs(2),
    )
    .unwrap();
    for (field, val) in [
        ("model", json!("different")),
        ("temperature", json!(0.8)),
        (
            "tools",
            json!([{"type":"function","function":{"name":"f","parameters":{}}}]),
        ),
        ("max_tokens", json!(0)),
        ("max_completion_tokens", json!(3)),
        ("n", json!(2)),
        ("stream", json!(true)),
        ("seed", json!(2)),
        ("messages", json!([{"role":"user","content":"<|im_end|>"}])),
        ("messages", json!([{"role":"assistant","content":"hi"}])),
    ] {
        let mut req = request();
        req[field] = val;
        let req: ChatRequest = serde_json::from_value(req).unwrap();
        assert!(
            matches!(client.chat(&req).await, Err(ClientError::PolicyRefused)),
            "{field}"
        );
    }
    let req = serde_json::from_value(request()).unwrap();
    assert!(matches!(
        client.chat_stream(&req).await,
        Err(ClientError::PolicyRefused)
    ));
    assert!(matches!(
        client.chat_with_id(&req, "bad").await,
        Err(ClientError::PolicyRefused)
    ));
    assert!(timeout(Duration::from_millis(25), listener.accept())
        .await
        .is_err());
}

#[tokio::test]
async fn discovery_can_refuse_dispatch_without_sending_the_prompt() {
    for (path, value) in [
        ("/scope", json!("fixture")),
        ("/model/id", json!("other")),
        ("/model/revision", json!("stale")),
        ("/device_session", json!("bad")),
        ("/generation_available", json!(false)),
        ("/requests/chat_completions", json!(false)),
        ("/requests/max_new_tokens", json!(2)),
        ("/requests/context_tokens", json!(2)),
        ("/requests/max_body_bytes", json!(10)),
        ("/requests/max_prompt_bytes", json!(4)),
    ] {
        let mut doc = caps();
        *doc.pointer_mut(path).unwrap() = value;
        let (client, server) = peer(vec![ok(&doc)]).await;
        assert!(
            matches!(
                client
                    .chat(&serde_json::from_value(request()).unwrap())
                    .await,
                Err(ClientError::PolicyRefused)
            ),
            "{path}"
        );
        assert_eq!(server.await.unwrap()[0].path(), "/v1/capabilities");
    }
}

#[tokio::test]
async fn rejects_an_ambiguous_or_mismatched_execution_receipt() {
    for (path, value) in [
        ("/zllmi_receipt/caller_request_id", Value::Null),
        ("/zllmi_receipt/device_session", json!(CALLER)),
        ("/zllmi_receipt/model_revision", json!("other")),
        ("/zllmi_receipt/request_timeout_ms", json!(4000)),
        ("/zllmi_receipt", Value::Null),
        ("/zllmi_receipt/stop_reason", json!("cancelled")),
        ("/zllmi_receipt/text", json!("other")),
        ("/zllmi_receipt/generated_ids", json!([9, 10, -1])),
        ("/usage/total_tokens", json!(8)),
        ("/choices/0/index", json!(1)),
        ("/id", json!("chatcmpl-short")),
        ("/object", json!("other")),
    ] {
        let mut doc = completion(Some(CALLER), false);
        *doc.pointer_mut(path).unwrap() = value;
        let (client, server) = peer(vec![ok(&caps()), ok(&doc)]).await;
        assert!(
            matches!(
                client
                    .chat_with_id(&serde_json::from_value(request()).unwrap(), CALLER)
                    .await,
                Err(ClientError::Conversion(_))
            ),
            "{path}"
        );
        assert_eq!(server.await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn propagates_busy_and_rejects_truncated_or_undelimited_success() {
    let req = serde_json::from_value(request()).unwrap();
    let (client, server) = peer(vec![
        ok(&caps()),
        Reply::Wire(json_response("503 Service Unavailable", r#"{"error":"Busy"}"#).remove(0)),
    ])
    .await;
    assert!(matches!(
        client.chat(&req).await,
        Err(ClientError::Status { status: 503, .. })
    ));
    assert_eq!(server.await.unwrap().len(), 2);
    let reply = completion(None, false).to_string();
    for framing in [
        format!("Content-Length: {}\r\n", reply.len() + 14),
        String::new(),
    ] {
        let wire = format!("HTTP/1.1 200 OK\r\nConnection: close\r\n{framing}\r\n{reply}");
        let (client, server) = peer(vec![ok(&caps()), Reply::Wire(wire.into_bytes())]).await;
        assert!(client.chat(&req).await.is_err());
        assert_eq!(server.await.unwrap().len(), 2);
    }
}
