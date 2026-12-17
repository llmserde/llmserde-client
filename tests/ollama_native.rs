#![cfg(feature = "ollama")]
mod common;
use common::{json_response, TestServer};
use llmserde_client::{ollama_native_config, OllamaNativeClient, ProviderClient, ResponseLimits};
use llmserde_providers::types::ChatRequest;
use serde_json::json;

fn request() -> ChatRequest {
    serde_json::from_value(json!({"model":"local-test","messages":[{"role":"user","content":"hello"}],"temperature":0.0,"max_tokens":32,"response_format":{"type":"json_object"}})).unwrap()
}
fn wire(body: &[u8]) -> Vec<u8> {
    let mut bytes = format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
    bytes.extend_from_slice(body);
    bytes
}
#[tokio::test]
async fn native_request_and_complete_response() {
    let server = TestServer::serve(json_response("200 OK", &json!({"model":"local-test","message":{"role":"assistant","content":"{}"},"done":true,"done_reason":"stop"}).to_string())).await;
    let client =
        OllamaNativeClient::new(ollama_native_config().with_base_url(server.base_url())).unwrap();
    let response = client.chat(&request()).await.unwrap();
    assert_eq!(response.raw.as_ref().unwrap()["done"], true);
    let captured = server.captured();
    assert_eq!(captured.path(), "/api/chat");
    assert!(captured.header("authorization").is_none());
    let body = captured.json();
    assert_eq!(body["stream"], false);
    assert_eq!(body["options"]["temperature"], 0.0);
    assert_eq!(body["options"]["num_predict"], 32);
    assert_eq!(body["format"], "json");
    assert!(body.get("max_tokens").is_none());
    assert!(body.get("response_format").is_none());
}
#[tokio::test]
async fn fragmented_utf8_and_crlf_keep_reasoning_separate() {
    let body = concat!("{\"model\":\"test\",\"message\":{\"content\":\"été😀\",\"thinking\":\"raison\"},\"done\":false}\r\n", "{\"model\":\"test\",\"done\":true,\"done_reason\":\"stop\",\"eval_count\":2}\n").as_bytes();
    let bytes = wire(body);
    let split = bytes.windows(4).position(|w| w == "😀".as_bytes()).unwrap() + 2;
    let server = TestServer::serve(vec![bytes[..split].to_vec(), bytes[split..].to_vec()]).await;
    let client =
        OllamaNativeClient::new(ollama_native_config().with_base_url(server.base_url())).unwrap();
    let mut stream = client.chat_stream(&request()).await.unwrap();
    let first = stream.recv().await.unwrap().unwrap();
    assert_eq!(first.choices[0].delta.content.as_deref(), Some("été😀"));
    assert_eq!(
        first.choices[0].delta.reasoning_content.as_deref(),
        Some("raison")
    );
    let last = stream.recv().await.unwrap().unwrap();
    assert!(last.choices[0].finish_reason.is_some());
    assert!(stream.recv().await.is_none());
    assert_eq!(server.captured().json()["stream"], true);
}
#[tokio::test]
async fn malformed_truncated_and_error_streams_never_complete() {
    for body in [
        b"{\"done\":false}\n".as_slice(),
        b"{\"done\":true}",
        b"{\"done\":true}\xff\n",
        b"[DONE]\n",
        b"{}\n",
        b"\n",
        b"{\"error\":\"failed\"}\n{\"done\":true}\n",
        b"{\"done\":false}\n{\"message\":\"cut",
    ] {
        let server = TestServer::serve(vec![wire(body)]).await;
        let client =
            OllamaNativeClient::new(ollama_native_config().with_base_url(server.base_url()))
                .unwrap();
        let mut stream = client.chat_stream(&request()).await.unwrap();
        let mut failed = false;
        while let Some(chunk) = stream.recv().await {
            if chunk.is_err() {
                failed = true;
            }
        }
        assert!(failed, "accepted malformed body: {body:?}");
    }
}
#[tokio::test]
async fn bounds_apply_to_native_body_and_each_record() {
    let body = b"{\"done\":true}\n";
    for streaming in [false, true] {
        let server = TestServer::serve(vec![wire(body)]).await;
        let client = OllamaNativeClient::new(
            ollama_native_config()
                .with_base_url(server.base_url())
                .with_response_limits(ResponseLimits {
                    success_bytes: 4,
                    error_bytes: 4,
                }),
        )
        .unwrap();
        if streaming {
            assert!(client
                .chat_stream(&request())
                .await
                .unwrap()
                .recv()
                .await
                .unwrap()
                .is_err());
        } else {
            assert!(client.chat(&request()).await.is_err());
        }
    }
}
#[tokio::test]
async fn clean_http_body_requires_native_completion() {
    for body in [
        json!({"done":false,"message":{"content":"{}"}}),
        json!({"error":"failed"}),
    ] {
        let server = TestServer::serve(json_response("200 OK", &body.to_string())).await;
        let client =
            OllamaNativeClient::new(ollama_native_config().with_base_url(server.base_url()))
                .unwrap();
        assert!(client.chat(&request()).await.is_err());
    }
}

#[tokio::test]
async fn native_timeout_and_redirect_policy() {
    use std::time::Duration;
    let server = TestServer::serve_hanging().await;
    let client = OllamaNativeClient::new(
        ollama_native_config()
            .with_base_url(server.base_url())
            .with_timeout(Duration::from_millis(30)),
    )
    .unwrap();
    assert!(matches!(
        client.chat(&request()).await,
        Err(llmserde_client::ClientError::Timeout)
    ));
    let target = TestServer::serve_hanging().await;
    let redirect = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {}\r\nContent-Length: 0\r\n\r\n",
        target.base_url()
    );
    let server = TestServer::serve(vec![redirect.into_bytes()]).await;
    let client = OllamaNativeClient::new(
        ollama_native_config()
            .with_base_url(server.base_url())
            .with_api_key("secret"),
    )
    .unwrap();
    assert!(matches!(
        client.chat(&request()).await,
        Err(llmserde_client::ClientError::Status { status: 307, .. })
    ));
    assert!(!format!("{client:?}").contains("secret"));
}

#[tokio::test]
async fn dropping_receiver_closes_an_idle_native_connection() {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0; 8192];
        assert!(socket.read(&mut buf).await.unwrap() > 0);
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\n\r\n").await.unwrap();
        // Await EOF (or reset) after the client drops its receiver. No done
        // record, timeout or server shutdown can make this test pass instead.
        loop {
            match socket.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                _ => {}
            }
        }
    });
    let client =
        OllamaNativeClient::new(ollama_native_config().with_base_url(format!("http://{addr}")))
            .unwrap();
    let stream = client.chat_stream(&request()).await.unwrap();
    drop(stream);
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("receiver drop cancels socket")
        .unwrap();
}

#[tokio::test]
async fn duplicate_terminal_flag_and_malformed_error_are_not_success() {
    for body in [
        r#"{"model":"test","message":{"content":"{}"},"done":false,"done":true}"#,
        r#"{"model":"test","message":{"content":"{}"},"done":true,"error":false}"#,
        r#"{"model":"test","message":{"content":"{}"},"done":true,"error":null}"#,
    ] {
        let server = TestServer::serve(json_response("200 OK", body)).await;
        let client =
            OllamaNativeClient::new(ollama_native_config().with_base_url(server.base_url()))
                .unwrap();
        assert!(
            client.chat(&request()).await.is_err(),
            "accepted ambiguous/error response: {body}"
        );
    }
}

#[tokio::test]
async fn every_native_byte_boundary_preserves_observations_and_truncation_fails() {
    let body = concat!(
        "{\"model\":\"test\",\"message\":{\"content\":\"été😀\",\"thinking\":\"réflexion\"},\"done\":false}\r\n",
        "{\"model\":\"test\",\"message\":{\"tool_calls\":[{\"function\":{\"name\":\"a\",\"arguments\":{\"x\":1}}}]},\"done\":false}\n",
        "{\"model\":\"test\",\"message\":{\"tool_calls\":[{\"function\":{\"name\":\"b\",\"arguments\":{\"y\":2}}}]},\"done\":false}\n",
        "{\"model\":\"test\",\"done\":true,\"done_reason\":\"stop\"}\n"
    ).as_bytes();
    async fn observe(pieces: Vec<Vec<u8>>) -> (serde_json::Value, bool) {
        let server = TestServer::serve(pieces).await;
        let client =
            OllamaNativeClient::new(ollama_native_config().with_base_url(server.base_url()))
                .unwrap();
        let mut stream = client.chat_stream(&request()).await.unwrap();
        let mut chunks = Vec::new();
        let mut failed = false;
        while let Some(chunk) = stream.recv().await {
            match chunk {
                Ok(chunk) => chunks.push(chunk),
                Err(_) => failed = true,
            }
        }
        (serde_json::to_value(chunks).unwrap(), failed)
    }
    let expected = observe(vec![wire(body)]).await;
    assert!(!expected.1);
    assert_ne!(
        expected.0[1]["choices"][0]["delta"]["tool_calls"][0]["id"],
        expected.0[2]["choices"][0]["delta"]["tool_calls"][0]["id"]
    );
    for boundary in 0..=body.len() {
        let bytes = wire(body);
        let offset = bytes.len() - body.len() + boundary;
        assert_eq!(
            observe(vec![bytes[..offset].to_vec(), bytes[offset..].to_vec()]).await,
            expected,
            "partition {boundary}"
        );
        if boundary < body.len() {
            assert!(
                observe(vec![wire(&body[..boundary])]).await.1,
                "truncated at {boundary}"
            );
        }
    }
}

#[tokio::test]
async fn stalled_consumer_has_bounded_queue_and_can_be_cancelled() {
    use std::time::Duration;
    let mut body =
        b"{\"model\":\"m\",\"message\":{\"content\":\"x\"},\"done\":false}\n".repeat(256);
    body.extend_from_slice(b"{\"model\":\"m\",\"done\":true}\n");
    let server = TestServer::serve(vec![wire(&body)]).await;
    let client =
        OllamaNativeClient::new(ollama_native_config().with_base_url(server.base_url())).unwrap();
    let stream = client.chat_stream(&request()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        stream.len(),
        32,
        "slow reader must not cause unbounded decoded buffering"
    );
    drop(stream);
}

// Exercise received assistant -> accumulated message -> actual next HTTP request.
// Expected native history is independent of the canonical converter under test.
#[tokio::test]
async fn continuation_preserves_thinking_and_tool_result_association() {
    let thinking = "réflexion 😀\nexacte";
    let calls = json!([
        {"function":{"name":"weather","arguments":{"city":"Paris"}}},
        {"function":{"name":"clock","arguments":{"zone":"UTC"}}}
    ]);
    for mode in ["single-record", "separate-records", "response"] {
        let response = json!({"model":"m","message":{"role":"assistant","content":"checking","thinking":thinking,"tool_calls":calls},"done":true,"done_reason":"stop"});
        let pieces = if mode == "response" {
            json_response("200 OK", &response.to_string())
        } else {
            let records = if mode == "single-record" {
                vec![response.clone()]
            } else {
                vec![
                    json!({"model":"m","message":{"content":"checking","thinking":thinking,"tool_calls":[calls[0].clone()]},"done":false}),
                    json!({"model":"m","message":{"tool_calls":[calls[1].clone()]},"done":false}),
                    json!({"model":"m","done":true,"done_reason":"stop"}),
                ]
            };
            let body = records.iter().map(|r| format!("{r}\n")).collect::<String>();
            vec![wire(body.as_bytes())]
        };
        let server = TestServer::serve(pieces).await;
        let client =
            OllamaNativeClient::new(ollama_native_config().with_base_url(server.base_url()))
                .unwrap();
        let received = if mode == "response" {
            client.chat(&request()).await.unwrap()
        } else {
            let mut stream = client.chat_stream(&request()).await.unwrap();
            let mut accumulator = llmserde_client::stream::StreamAccumulator::new();
            while let Some(chunk) = stream.recv().await {
                accumulator.push(&chunk.unwrap());
            }
            accumulator.finish()
        };
        let assistant = received.choices[0].message.clone();
        assert_eq!(assistant.tool_calls.len(), 2, "{mode}");
        assert_ne!(
            assistant.tool_calls[0].id, assistant.tool_calls[1].id,
            "{mode}"
        );
        let mut next = request();
        next.messages.push(assistant.clone());
        for (call, result) in assistant.tool_calls.iter().zip(["sunny", "12:00"]) {
            next.messages.push(
                serde_json::from_value(
                    json!({"role":"tool","tool_call_id":call.id,"content":result}),
                )
                .unwrap(),
            );
        }
        let server = TestServer::serve(json_response(
            "200 OK",
            r#"{"model":"m","message":{"content":"ok"},"done":true}"#,
        ))
        .await;
        let client =
            OllamaNativeClient::new(ollama_native_config().with_base_url(server.base_url()))
                .unwrap();
        client.chat(&next).await.unwrap();
        let sent = server.captured().json();
        assert_eq!(sent["messages"][1]["thinking"], thinking, "{mode}");
        assert_eq!(sent["messages"][1]["content"], "checking", "{mode}");
        assert_eq!(sent["messages"][1]["tool_calls"], calls, "{mode}");
        assert_eq!(sent["messages"][2]["tool_name"], "weather", "{mode}");
        assert_eq!(sent["messages"][2]["content"], "sunny", "{mode}");
        assert_eq!(sent["messages"][3]["tool_name"], "clock", "{mode}");
        assert_eq!(sent["messages"][3]["content"], "12:00", "{mode}");
    }
}
