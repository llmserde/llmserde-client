#![cfg(feature = "openai")]

mod common;
use common::{json_response, sse_response, TestServer};
use llmserde_client::types::{Content, FinishReason};
use llmserde_client::{omlx_config, ChatRequest, OpenAiClient, ProviderClient};
use serde_json::{json, Value};

// Synthetic protocol cases, not live captures. Source and limitations: docs/OMLX.md.
fn reply(message: Value, finish: &str) -> Value {
    json!({"id":"omlx-test","model":"local-model","choices":[{
        "index":0,"message":message,"finish_reason":finish
    }],"usage":{"prompt_tokens":2,"completion_tokens":3,"total_tokens":5,
        "time_to_first_token":0.1,"prompt_tokens_details":{"cached_tokens":1}}})
}

#[test]
fn profile_is_configuration_not_a_new_wire_protocol() {
    let client = OpenAiClient::new(omlx_config("http://localhost:8000/v1")).unwrap();
    assert_eq!(
        client.chat_url().as_str(),
        "http://localhost:8000/v1/chat/completions"
    );
    assert_eq!(client.name(), "omlx");
    assert_eq!(client.wire_surface(), "openai");
    assert!(!client.configuration().unwrap().credential_present);
    let client =
        OpenAiClient::new(omlx_config("http://localhost:8000/v1").with_api_key("OMLX_SECRET"))
            .unwrap();
    assert!(!format!("{client:?}").contains("OMLX_SECRET"));
}

#[tokio::test]
async fn request_contract_and_options_are_forwarded_without_mutating_the_caller() {
    let raw = reply(
        json!({"role":"assistant","content":"{\"path\":\"src/lib.rs\"}"}),
        "stop",
    );
    let server = TestServer::serve(json_response("200 OK", &raw.to_string())).await;
    let client = OpenAiClient::new(
        omlx_config(format!("{}/v1", server.base_url())).with_api_key("local-test"),
    )
    .unwrap();
    let original = json!({"model":"local-model","messages":[{"role":"user","content":"Identify the relevant source file"}],
        "response_format":{"type":"json_schema","json_schema":{"name":"source","strict":true,
        "schema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}}},
        "tools":[{"type":"function","function":{"name":"read_file","strict":true,"parameters":{"type":"object"}}}],
        "tool_choice":"auto","chat_template_kwargs":{"enable_thinking":true},"thinking_budget":256,
        "structured_outputs":{"json":{"type":"object"}},"stream":true});
    let request: ChatRequest = serde_json::from_value(original.clone()).unwrap();
    let before = serde_json::to_value(&request).unwrap();
    let result = client.chat(&request).await.unwrap();
    assert_eq!(result.raw, Some(raw));
    assert_eq!(serde_json::to_value(&request).unwrap(), before);
    let captured = server.captured();
    assert_eq!(captured.path(), "/v1/chat/completions");
    assert_eq!(captured.header("authorization"), Some("Bearer local-test"));
    let mut expected = original;
    expected["stream"] = json!(false);
    assert_eq!(captured.json(), expected);
    assert_eq!(result.usage.unwrap().extra["time_to_first_token"], 0.1);
}

#[tokio::test]
async fn omitted_content_and_reasoning_survive_tool_continuation_with_raw_evidence() {
    let assistant = json!({"role":"assistant","reasoning_content":"inspect the file",
        "tool_calls":[{"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"src/lib.rs\"}"}}]});
    let raw = reply(assistant.clone(), "tool_calls");
    let server = TestServer::serve(json_response("200 OK", &raw.to_string())).await;
    let client = OpenAiClient::new(omlx_config(server.base_url())).unwrap();
    let result = client.chat(&ChatRequest::default()).await.unwrap();
    assert_eq!(result.raw, Some(raw));
    assert_eq!(result.choices[0].message.content, Content::None);
    assert_eq!(
        result.choices[0].finish_reason,
        Some(FinishReason::ToolCalls)
    );
    assert!(server.captured().header("authorization").is_none());
    let next = TestServer::serve(json_response(
        "200 OK",
        &reply(json!({"role":"assistant","content":"done"}), "stop").to_string(),
    ))
    .await;
    let request = ChatRequest {
        model: "local-model".into(),
        messages: vec![result.choices[0].message.clone()],
        ..Default::default()
    };
    OpenAiClient::new(omlx_config(next.base_url()))
        .unwrap()
        .chat(&request)
        .await
        .unwrap();
    let sent = &next.captured().json()["messages"][0];
    assert_eq!(sent["tool_calls"], assistant["tool_calls"]);
    assert_eq!(sent["reasoning_content"], assistant["reasoning_content"]);
    assert_eq!(sent.get("content"), Some(&Value::Null));
    assert!(sent.get("reasoning").is_none());
}

#[tokio::test]
async fn reasoning_tools_usage_and_utf8_survive_stream_transport() {
    let events = [
        json!({"model":"local-model","choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"vérifier"}}]}),
        json!({"model":"local-model","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"src/lib.rs\"}"}}]}}]}),
        json!({"model":"local-model","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
        json!({"model":"local-model","choices":[],"usage":{"prompt_tokens":2,"completion_tokens":3,"total_tokens":5,"time_to_first_token":0.1}}),
    ];
    let body = events
        .iter()
        .map(|v| format!("data: {v}\n\n"))
        .collect::<String>()
        + "data: [DONE]\n\n";
    let mut bytes = sse_response(&[&body]).concat();
    let split = bytes.windows(2).position(|w| w == "é".as_bytes()).unwrap() + 1;
    let tail = bytes.split_off(split);
    let server = TestServer::serve(vec![bytes, tail]).await;
    let client = OpenAiClient::new(omlx_config(server.base_url())).unwrap();
    let request: ChatRequest = serde_json::from_value(
        json!({"model":"local-model","messages":[],"stream_options":{"include_usage":true}}),
    )
    .unwrap();
    let mut stream = client.chat_stream(&request).await.unwrap();
    let mut accumulator = llmserde_client::stream::StreamAccumulator::new();
    while let Some(chunk) = stream.recv().await {
        accumulator.push(&chunk.unwrap());
    }
    let result = accumulator.finish();
    let message = &result.choices[0].message;
    assert_eq!(message.reasoning_content.as_deref(), Some("vérifier"));
    assert_eq!(message.tool_calls[0].id, "call_1");
    assert_eq!(
        message.tool_calls[0].function.arguments,
        "{\"path\":\"src/lib.rs\"}"
    );
    assert_eq!(
        result.choices[0].finish_reason,
        Some(FinishReason::ToolCalls)
    );
    assert_eq!(result.usage.unwrap().total_tokens, 5);
    assert_eq!(
        server.captured().json()["stream_options"]["include_usage"],
        true
    );
}

#[tokio::test]
async fn terminal_errors_and_premature_eof_are_not_success() {
    for body in [
        "data: {\"model\":\"local-model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n",
        "data: {\"error\":{\"message\":\"generation failed\",\"type\":\"server_error\"}}\n\ndata: [DONE]\n\n",
        "data: {\"model\":\"local-model\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":42}}]}\n\ndata: [DONE]\n\n",
    ] {
        let server = TestServer::serve(sse_response(&[body])).await;
        let client = OpenAiClient::new(omlx_config(server.base_url())).unwrap();
        let mut stream = client.chat_stream(&ChatRequest::default()).await.unwrap();
        let mut errors = 0;
        while let Some(item) = stream.recv().await { if item.is_err() { errors += 1; } }
        assert_eq!(errors, 1);
    }
}

#[tokio::test]
async fn response_decoding_does_not_establish_application_acceptance() {
    for (message, finish) in [
        (
            json!({"role":"assistant","reasoning_content":"unfinished"}),
            "length",
        ),
        (json!({"role":"assistant","refusal":"declined"}), "stop"),
    ] {
        let raw = reply(message, finish);
        let server = TestServer::serve(json_response("200 OK", &raw.to_string())).await;
        let result = OpenAiClient::new(omlx_config(server.base_url()))
            .unwrap()
            .chat(&ChatRequest::default())
            .await
            .unwrap();
        assert_eq!(result.raw, Some(raw));
        assert_eq!(result.choices[0].message.content, Content::None);
        assert_eq!(
            serde_json::to_value(&result.choices[0].finish_reason).unwrap(),
            finish
        );
    }
    // No provider optional-field rule changes parsing into the caller's own type.
    #[derive(Debug, serde::Deserialize)]
    struct ApplicationObject {
        content: String,
    }
    assert!(llmserde::parse_llm_json::<ApplicationObject>("{}").is_err());
    assert_eq!(
        llmserde::parse_llm_json::<ApplicationObject>(r#"{"content":"ok"}"#)
            .unwrap()
            .content,
        "ok"
    );
}

#[tokio::test]
async fn authentication_failure_remains_an_http_error() {
    let server = TestServer::serve(json_response(
        "401 Unauthorized",
        r#"{"error":{"message":"invalid key"}}"#,
    ))
    .await;
    let client = OpenAiClient::new(omlx_config(server.base_url())).unwrap();
    let err = client.chat(&ChatRequest::default()).await.unwrap_err();
    assert_eq!(err.status(), Some(401));
}
