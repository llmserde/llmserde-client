#![cfg(feature = "ollama")]
mod common;

use common::{json_response, sse_response, TestServer};
use llmserde_client::stream::StreamAccumulator;
use llmserde_client::types::ChatRequest;
use llmserde_client::{ollama_config, OllamaClient, ProviderClient};
use serde_json::json;

// Synthetic payloads based on Ollama v0.33.3 openai/openai.go, not live calls.
const RESPONSE: &str = r#"{"model":"qwen3:8b","choices":[{"index":0,"message":{"role":"assistant","content":"5","reasoning":"考える"},"finish_reason":"stop"}]}"#;

#[tokio::test]
async fn native_reasoning_survives_http_and_next_request() {
    let server = TestServer::serve(json_response("200 OK", RESPONSE)).await;
    let client =
        OllamaClient::new(ollama_config().with_base_url(format!("{}/v1", server.base_url())))
            .unwrap();
    let response = client.chat(&ChatRequest::default()).await.unwrap();
    assert_eq!(response.raw, Some(serde_json::from_str(RESPONSE).unwrap()));
    assert_eq!(
        response.choices[0].message.reasoning_content.as_deref(),
        Some("考える")
    );
    assert_eq!(server.captured().path(), "/v1/chat/completions");
    assert!(server.captured().header("authorization").is_none());
    let next = TestServer::serve(json_response("200 OK", RESPONSE)).await;
    let client =
        OllamaClient::new(ollama_config().with_base_url(format!("{}/v1", next.base_url())))
            .unwrap();
    client
        .chat(&ChatRequest {
            model: "qwen3:8b".into(),
            messages: vec![response.choices[0].message.clone()],
            ..Default::default()
        })
        .await
        .unwrap();
    let sent = next.captured().json();
    assert_eq!(sent["messages"][0]["reasoning"], "考える");
    assert!(sent["messages"][0].get("reasoning_content").is_none());
}

#[tokio::test]
async fn fragmented_utf8_reasoning_and_answer_accumulate_separately() {
    let body = concat!(
        "data: {\"model\":\"qwen3:8b\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning\":\"考える\"}}]}\r\n\r\n",
        "data: {\"model\":\"qwen3:8b\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning\":\"考える\"}}]}\n\n",
        "data: {\"model\":\"qwen3:8b\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"5\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    for interior in 1..3 {
        let bytes = sse_response(&[body]).concat();
        let split = bytes.windows(3).position(|w| w == "考".as_bytes()).unwrap() + interior;
        let server =
            TestServer::serve(vec![bytes[..split].to_vec(), bytes[split..].to_vec()]).await;
        let client = OllamaClient::new(ollama_config().with_base_url(server.base_url())).unwrap();
        let mut stream = client.chat_stream(&ChatRequest::default()).await.unwrap();
        let mut accumulator = StreamAccumulator::new();
        while let Some(chunk) = stream.recv().await {
            accumulator.push(&chunk.unwrap());
        }
        assert_eq!(accumulator.current_text(), "5");
        assert_eq!(accumulator.current_reasoning(), Some("考える考える"));
    }
}

#[tokio::test]
async fn conversion_failure_is_terminal_and_missing_done_stays_an_error() {
    for bad_tail in [
        "data: {\"model\":\"qwen3:8b\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning\":\"private\",\"reasoning_content\":\"conflict\"}}]}\n\ndata: [DONE]\n\n",
        "data: {\"model\":\"qwen3:8b\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    ] {
        let first = json!({"model":"qwen3:8b","choices":[{"index":0,"delta":{"reasoning":"first"}}]});
        let body = format!("data: {first}\n\n{bad_tail}");
        let server = TestServer::serve(sse_response(&[&body])).await;
        let client = OllamaClient::new(ollama_config().with_base_url(server.base_url())).unwrap();
        let mut stream = client.chat_stream(&ChatRequest::default()).await.unwrap();
        assert_eq!(stream.recv().await.unwrap().unwrap().choices[0].delta.reasoning_content.as_deref(), Some("first"));
        let mut errors = 0;
        while let Some(item) = stream.recv().await {
            if let Err(error) = item {
                assert!(!error.to_string().contains("private"));
                errors += 1;
            } else { assert_eq!(errors, 0, "success after failure"); }
        }
        assert_eq!(errors, 1);
    }
}
