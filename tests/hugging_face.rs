#![cfg(feature = "openai")]
mod common;
use common::{json_response, sse_response, TestServer};
use llmserde_client::{hugging_face_config, ChatRequest, OpenAiClient, ProviderClient};
use serde_json::json;

// Project-authored synthetic fixtures, not live captures. See docs/HUGGING_FACE.md.
#[test]
fn named_profile_keeps_the_existing_wire_contract_and_redacts_token() {
    let client = OpenAiClient::hugging_face("HF_SENTINEL_SECRET").unwrap();
    assert_eq!(
        client.chat_url().as_str(),
        "https://router.huggingface.co/v1/chat/completions"
    );
    assert_eq!(client.name(), "hugging-face");
    assert_eq!(client.wire_surface(), "openai");
    assert!(!format!("{client:?}").contains("HF_SENTINEL_SECRET"));
}

#[tokio::test]
async fn explicit_upstream_and_schema_are_sent_without_rewriting() {
    let raw = json!({"id":"hf-test","model":"org/model:upstream","choices":[{"index":0,"message":{"role":"assistant","content":"{\"ok\":true}"},"finish_reason":"stop"}],"upstream_metadata":{"synthetic":true}});
    let server = TestServer::serve(json_response("200 OK", &raw.to_string())).await;
    let client = OpenAiClient::new(
        hugging_face_config()
            .with_base_url(format!("{}/v1", server.base_url()))
            .with_api_key("hf-synthetic"),
    )
    .unwrap();
    let request: ChatRequest = serde_json::from_value(json!({"model":"org/model:upstream","messages":[{"role":"user","content":"Return JSON"}],"response_format":{"type":"json_schema","json_schema":{"name":"answer","strict":true,"schema":{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false}}}})).unwrap();
    let result = client.chat(&request).await.unwrap();
    assert_eq!(result.raw, Some(raw));
    let captured = server.captured();
    assert_eq!(captured.path(), "/v1/chat/completions");
    assert_eq!(
        captured.header("authorization"),
        Some("Bearer hf-synthetic")
    );
    assert_eq!(captured.json()["model"], "org/model:upstream");
    assert_eq!(
        captured.json()["response_format"],
        serde_json::to_value(&request).unwrap()["response_format"]
    );
}

#[tokio::test]
async fn stream_requires_terminal_marker_even_for_router_profile() {
    for complete in [false, true] {
        let mut body = "data: {\"id\":\"hf-test\",\"model\":\"org/model:upstream\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello\"},\"finish_reason\":null}]}\n\n".to_owned();
        if complete {
            body.push_str("data: [DONE]\n\n");
        }
        let server = TestServer::serve(sse_response(&[&body])).await;
        let client = OpenAiClient::new(
            hugging_face_config()
                .with_base_url(server.base_url())
                .with_api_key("synthetic"),
        )
        .unwrap();
        let mut stream = client
            .chat_stream(&ChatRequest {
                model: "org/model:upstream".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let mut failed = false;
        let mut chunks = 0;
        while let Some(item) = stream.recv().await {
            match item {
                Ok(_) => chunks += 1,
                Err(_) => failed = true,
            }
        }
        assert_eq!(chunks, 1);
        assert_eq!(failed, !complete);
        assert_eq!(server.captured().json()["stream"], true);
    }
}

#[tokio::test]
async fn multimodal_and_generation_options_reach_router_unchanged() {
    let server = TestServer::serve(json_response("200 OK", r#"{"id":"hf","model":"org/model:provider","choices":[{"index":0,"message":{"role":"assistant","content":"image"},"finish_reason":"stop"}]}"#)).await;
    let client = OpenAiClient::new(
        hugging_face_config()
            .with_base_url(server.base_url())
            .with_api_key("test"),
    )
    .unwrap();
    let value = json!({"model":"org/model:provider","messages":[{"role":"user","content":[{"type":"text","text":"Describe café"},{"type":"image_url","image_url":{"url":"data:image/png;base64,aGVsbG8="}}]}],"reasoning_effort":"high","tool_prompt":"Prefer precise inputs","temperature":0.2,"seed":7,"stop":["END"],"response_format":{"type":"json_object"}});
    let request: ChatRequest = serde_json::from_value(value.clone()).unwrap();
    client.chat(&request).await.unwrap();
    let sent = server.captured().json();
    for key in [
        "messages",
        "model",
        "reasoning_effort",
        "tool_prompt",
        "temperature",
        "seed",
        "stop",
        "response_format",
    ] {
        assert_eq!(sent[key], value[key], "{key}");
    }
}

#[tokio::test]
async fn tool_identity_arguments_and_reasoning_survive_continuation() {
    let assistant = json!({"role":"assistant","content":null,"reasoning_content":"Check weather","tool_calls":[{"id":"call_hf_42","type":"function","function":{"name":"weather","arguments":"{\"city\":\"Zürich\"}"}}],"upstream_annotation":{"opaque":true}});
    let server = TestServer::serve(json_response("200 OK", &json!({"id":"hf","model":"org/model:provider","choices":[{"index":0,"message":assistant,"finish_reason":"tool_calls"}]}).to_string())).await;
    let client = OpenAiClient::new(
        hugging_face_config()
            .with_base_url(server.base_url())
            .with_api_key("test"),
    )
    .unwrap();
    let mut request: ChatRequest = serde_json::from_value(json!({"model":"org/model:provider","messages":[{"role":"user","content":"weather?"}],"tools":[{"type":"function","function":{"name":"weather","strict":true,"parameters":{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}}}],"tool_choice":"required"})).unwrap();
    let result = client.chat(&request).await.unwrap();
    request.messages.push(result.choices[0].message.clone());
    request.messages.push(
        serde_json::from_value(
            json!({"role":"tool","tool_call_id":"call_hf_42","content":"sunny"}),
        )
        .unwrap(),
    );
    let next = TestServer::serve(json_response("200 OK", r#"{"id":"hf2","model":"org/model:provider","choices":[{"index":0,"message":{"role":"assistant","content":"sunny"},"finish_reason":"stop"}]}"#)).await;
    OpenAiClient::new(
        hugging_face_config()
            .with_base_url(next.base_url())
            .with_api_key("test"),
    )
    .unwrap()
    .chat(&request)
    .await
    .unwrap();
    let sent = next.captured().json();
    for key in [
        "tool_calls",
        "reasoning_content",
        "upstream_annotation",
        "content",
    ] {
        assert_eq!(sent["messages"][1][key], assistant[key], "{key}");
    }
    assert_eq!(sent["messages"][2]["tool_call_id"], "call_hf_42");
    assert_eq!(sent["tools"][0]["function"]["strict"], true);
    assert_eq!(sent["tool_choice"], "required");
}

#[tokio::test]
async fn fragmented_tools_reasoning_and_usage_survive_router_stream() {
    let events = [
        json!({"id":"hf","model":"org/model:provider","choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"ré","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"weather","arguments":"{\"city\":"}}]},"finish_reason":null}]}),
        json!({"id":"hf","model":"org/model:provider","choices":[{"index":0,"delta":{"reasoning_content":"fléchir","tool_calls":[{"index":0,"function":{"arguments":"\"Zürich\"}"}}]},"finish_reason":null}]}),
        json!({"id":"hf","model":"org/model:provider","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
        json!({"id":"hf","model":"org/model:provider","choices":[],"usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}}),
    ];
    let body = events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect::<String>()
        + "data: [DONE]\n\n";
    let mut response = sse_response(&[&body]).concat();
    let split = response
        .windows(2)
        .position(|w| w == "é".as_bytes())
        .unwrap()
        + 1;
    let tail = response.split_off(split);
    let server = TestServer::serve(vec![response, tail]).await;
    let client = OpenAiClient::new(
        hugging_face_config()
            .with_base_url(server.base_url())
            .with_api_key("test"),
    )
    .unwrap();
    let request: ChatRequest = serde_json::from_value(
        json!({"model":"org/model:provider","messages":[],"stream_options":{"include_usage":true}}),
    )
    .unwrap();
    let mut stream = client.chat_stream(&request).await.unwrap();
    let mut accumulator = llmserde_client::stream::StreamAccumulator::new();
    while let Some(chunk) = stream.recv().await {
        accumulator.push(&chunk.unwrap());
    }
    let result = accumulator.finish();
    let message = &result.choices[0].message;
    assert_eq!(message.reasoning_content.as_deref(), Some("réfléchir"));
    assert_eq!(message.tool_calls[0].id, "call_1");
    assert_eq!(
        message.tool_calls[0].function.arguments,
        "{\"city\":\"Zürich\"}"
    );
    assert_eq!(
        serde_json::to_value(result.usage).unwrap()["total_tokens"],
        10
    );
    assert_eq!(
        server.captured().json()["stream_options"]["include_usage"],
        true
    );
}

#[tokio::test]
async fn router_refusal_and_error_are_not_rewritten_as_answers() {
    let raw = json!({"id":"hf","model":"org/model:provider","choices":[{"index":0,"message":{"role":"assistant","content":null,"refusal":"declined"},"finish_reason":"stop"}]});
    let server = TestServer::serve(json_response("200 OK", &raw.to_string())).await;
    let client = OpenAiClient::new(
        hugging_face_config()
            .with_base_url(server.base_url())
            .with_api_key("test"),
    )
    .unwrap();
    let result = client.chat(&ChatRequest::default()).await.unwrap();
    assert_eq!(result.choices[0].message.extra["refusal"], "declined");
    assert_eq!(result.raw, Some(raw));
    let server = TestServer::serve(sse_response(&["data: {\"error\":{\"message\":\"upstream unavailable\",\"type\":\"server_error\"}}\n\ndata: [DONE]\n\n"])).await;
    let client = OpenAiClient::new(
        hugging_face_config()
            .with_base_url(server.base_url())
            .with_api_key("test"),
    )
    .unwrap();
    let mut stream = client.chat_stream(&ChatRequest::default()).await.unwrap();
    assert!(stream.recv().await.unwrap().is_err());
    assert!(stream.recv().await.is_none());
}

#[tokio::test]
async fn router_rate_limit_retains_status_and_retry_hint() {
    let server = TestServer::serve(vec![
        b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: 5\r\n\r\nquota"
            .to_vec(),
    ])
    .await;
    let client = OpenAiClient::new(
        hugging_face_config()
            .with_base_url(server.base_url())
            .with_api_key("test"),
    )
    .unwrap();
    let error = client.chat(&ChatRequest::default()).await.unwrap_err();
    assert_eq!(error.status(), Some(429));
    assert_eq!(error.retry_after(), Some(std::time::Duration::from_secs(7)));
    assert!(error.should_retry());
}
