#![cfg(feature = "openai")]
mod common;
use common::{json_response, sse_response, TestServer};
use llmserde_client::{
    kimi_config, qwen_config, ChatCompletionsConfig, ChatRequest, OpenAiClient, ProviderClient,
};
use serde_json::json;

const CIPHERTEXT: &str = "opaque+/test==";

fn thinking_request(qwen: bool) -> ChatRequest {
    let mut body = if qwen {
        json!({
            "model":"qwen4-max",
            "enable_thinking":true,
            "thinking_display":"summarized",
            "preserve_thinking":true
        })
    } else {
        // K3.1 Pro always reasons and does not accept a thinking switch.
        json!({"model":"kimi-k3.1-pro","reasoning_effort":"high"})
    };
    body["messages"] = json!([{"role":"user","content":"lookup"}]);
    serde_json::from_value(body).unwrap()
}

fn assert_options(qwen: bool, body: &serde_json::Value) {
    let expected = serde_json::to_value(thinking_request(qwen)).unwrap();
    for key in [
        "model",
        "enable_thinking",
        "thinking_display",
        "preserve_thinking",
        "reasoning_effort",
        "thinking",
    ] {
        assert_eq!(body.get(key), expected.get(key), "{key}");
    }
}

async fn replay_tool_turn(
    qwen: bool,
    mut request: ChatRequest,
    message: llmserde_client::types::Message,
) -> serde_json::Value {
    request.messages.push(message);
    request.messages.push(
        serde_json::from_value(json!({"role":"tool","tool_call_id":"call_42","content":"done"}))
            .unwrap(),
    );
    let next = TestServer::serve(json_response(
        "200 OK",
        r#"{"id":"next","model":"selected-model","choices":[{"index":0,"message":{"role":"assistant","content":"done"},"finish_reason":"stop"}]}"#,
    ))
    .await;
    OpenAiClient::new(profile(qwen, &next.base_url()))
        .unwrap()
        .chat(&request)
        .await
        .unwrap();
    let body = next.captured().json();
    assert_options(qwen, &body);
    assert_eq!(body["messages"][2]["tool_call_id"], "call_42");
    body["messages"][1].clone()
}

fn profile(qwen: bool, base: &str) -> ChatCompletionsConfig {
    if qwen {
        qwen_config(base)
    } else {
        kimi_config().with_base_url(base)
    }
}
#[test]
fn deployment_identity_and_endpoint_rejection() {
    let q = OpenAiClient::qwen(
        "https://workspace.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
        "SENTINEL",
    )
    .unwrap();
    assert_eq!(q.name(), "qwen");
    assert_eq!(q.wire_surface(), "openai");
    assert!(q
        .chat_url()
        .path()
        .ends_with("/compatible-mode/v1/chat/completions"));
    let k = OpenAiClient::kimi("SENTINEL").unwrap();
    assert_eq!(k.name(), "kimi");
    assert_eq!(
        k.chat_url().as_str(),
        "https://api.moonshot.ai/v1/chat/completions"
    );
    assert!(!format!("{k:?} {q:?}").contains("SENTINEL"));
    for base in [
        "https://SENTINEL@host/v1",
        "https://host/v1?key=SENTINEL",
        "https://host/v1#SENTINEL",
        "file:///tmp/api",
        "https://host/\npath",
    ] {
        let error = OpenAiClient::new(profile(true, base)).unwrap_err();
        assert!(!error.to_string().contains("SENTINEL"));
    }
}
#[tokio::test]
async fn complete_assistant_continuation_and_request_options() {
    for qwen in [true, false] {
        let mut assistant = json!({"role":"assistant","content":null,"reasoning_content":"réfléchir 原因","tool_calls":[{"id":"call_42","type":"function","function":{"name":"lookup","arguments":"{\"city\": \"北京\"}"}}],"opaque":{"native":true}});
        if qwen {
            assistant["encrypted_content"] = json!(CIPHERTEXT);
        }
        let body = json!({"id":"test","model":"selected-model","choices":[{"index":0,"message":assistant,"finish_reason":"tool_calls"}]});
        let server = TestServer::serve(json_response("200 OK", &body.to_string())).await;
        let base_path = if qwen { "/compatible-mode/v1" } else { "/v1" };
        let client = OpenAiClient::new(
            profile(qwen, &format!("{}{base_path}", server.base_url()))
                .with_api_key("dedicated-key"),
        )
        .unwrap();
        let request = thinking_request(qwen);
        let result = client.chat(&request).await.unwrap();
        assert_eq!(result.raw, Some(body));
        let captured = server.captured();
        assert_eq!(
            captured.header("authorization"),
            Some("Bearer dedicated-key")
        );
        assert_eq!(captured.path(), format!("{base_path}/chat/completions"));
        assert_options(qwen, &captured.json());
        assert_eq!(
            replay_tool_turn(qwen, request, result.choices[0].message.clone()).await,
            assistant
        );
    }
}

#[tokio::test]
async fn schema_passthrough_is_independent_of_model_specific_thinking_options() {
    for qwen in [true, false] {
        let format = json!({"type":"json_schema","json_schema":{"name":"answer","strict":true,"schema":{"type":"object"}}});
        let request = serde_json::from_value(json!({
            "model":"fixture","messages":[{"role":"user","content":"reply"}],"response_format":format
        })).unwrap();
        let server = TestServer::serve(json_response(
            "200 OK",
            r#"{"model":"fixture","choices":[]}"#,
        ))
        .await;
        OpenAiClient::new(profile(qwen, &server.base_url()))
            .unwrap()
            .chat(&request)
            .await
            .unwrap();
        assert_eq!(server.captured().json()["response_format"], format);
    }
}

#[tokio::test]
async fn stream_reasoning_and_arguments_require_completion() {
    for qwen in [true, false] {
        for complete in [true, false] {
            let request = thinking_request(qwen);
            let mut events = vec![
                json!({"id":"stream","model":"selected-model","choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"é"}}]}),
                json!({"id":"stream","model":"selected-model","choices":[{"index":0,"delta":{"reasoning_content":"原因"}}]}),
            ];
            if qwen {
                // Qwen4-Max emits a complete value in a separate textless frame.
                events.push(json!({"id":"stream","model":"selected-model","choices":[{"index":0,"delta":{"encrypted_content":CIPHERTEXT}}]}));
            }
            events.extend([
                json!({"id":"stream","model":"selected-model","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_42","type":"function","function":{"name":"lookup","arguments":"{\"x\":"}}]}}]}),
                json!({"id":"stream","model":"selected-model","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]},"finish_reason":"tool_calls"}]}),
                json!({"id":"stream","model":"selected-model","choices":[],"usage":{"prompt_tokens":2,"completion_tokens":3,"total_tokens":5}}),
            ]);
            let mut data = events
                .iter()
                .map(|e| format!("data: {e}\n\n"))
                .collect::<String>();
            if complete {
                data.push_str("data: [DONE]\n\n");
            }
            let bytes = sse_response(&[&data]).concat();
            let split = bytes.windows(2).position(|w| w == "é".as_bytes()).unwrap() + 1;
            let server =
                TestServer::serve(vec![bytes[..split].to_vec(), bytes[split..].to_vec()]).await;
            let client = OpenAiClient::new(profile(qwen, &server.base_url())).unwrap();
            let mut stream = client.chat_stream(&request).await.unwrap();
            let mut accumulator = llmserde_client::stream::StreamAccumulator::new();
            let mut errors = 0;
            while let Some(chunk) = stream.recv().await {
                match chunk {
                    Ok(c) => accumulator.push(&c),
                    Err(_) => errors += 1,
                }
            }
            assert_eq!(errors, usize::from(!complete));
            assert_options(qwen, &server.captured().json());
            assert!(!accumulator.has_invalid_encrypted_content(0));
            let result = accumulator.finish();
            let message = &result.choices[0].message;
            assert_eq!(message.reasoning_content.as_deref(), Some("é原因"));
            assert_eq!(message.tool_calls[0].id, "call_42");
            assert_eq!(message.tool_calls[0].function.arguments, "{\"x\":1}");
            assert_eq!(
                serde_json::to_value(result.usage).unwrap()["total_tokens"],
                5
            );
            if complete {
                let sent = replay_tool_turn(qwen, request, message.clone()).await;
                assert_eq!(sent["reasoning_content"], "é原因");
                assert_eq!(sent["tool_calls"][0]["id"], "call_42");
                assert_eq!(sent["tool_calls"][0]["function"]["arguments"], r#"{"x":1}"#);
                assert_eq!(
                    sent.get("encrypted_content"),
                    qwen.then(|| json!(CIPHERTEXT)).as_ref()
                );
            }
        }
    }
}
#[tokio::test]
async fn errors_do_not_become_success_and_retain_retry_metadata() {
    for qwen in [true, false] {
        let server = TestServer::serve(vec![
            b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: 5\r\n\r\nquota"
                .to_vec(),
        ])
        .await;
        let client = OpenAiClient::new(profile(qwen, &server.base_url())).unwrap();
        let err = client.chat(&ChatRequest::default()).await.unwrap_err();
        assert!(err.should_retry());
        assert_eq!(err.retry_after(), Some(std::time::Duration::from_secs(7)));
        let server = TestServer::serve(sse_response(&[
            "data: {\"error\":{\"message\":\"failed\"}}\n\ndata: [DONE]\n\n",
        ]))
        .await;
        let client = OpenAiClient::new(profile(qwen, &server.base_url())).unwrap();
        let mut stream = client.chat_stream(&ChatRequest::default()).await.unwrap();
        assert!(stream.recv().await.unwrap().is_err());
        assert!(stream.recv().await.is_none());
    }
}

#[tokio::test]
async fn parseable_output_and_done_do_not_override_the_stop_reason() {
    use llmserde_client::types::{Content, FinishReason};
    for qwen in [true, false] {
        for (reason, expected) in [
            ("length", FinishReason::Length),
            ("content_filter", FinishReason::ContentFilter),
            ("stop", FinishReason::Stop),
        ] {
            let frame = json!({"model":"fixture","choices":[{
                "index":0,"delta":{"role":"assistant","content":"{\"ok\":true}"}
            }]});
            let end = json!({"model":"fixture","choices":[{
                "index":0,"delta":{},"finish_reason":reason
            }]});
            let body = format!("data: {frame}\n\ndata: {end}\n\ndata: [DONE]\n\n");
            let server = TestServer::serve(sse_response(&[&body])).await;
            let client = OpenAiClient::new(profile(qwen, &server.base_url())).unwrap();
            let mut stream = client.chat_stream(&thinking_request(qwen)).await.unwrap();
            let mut acc = llmserde_client::stream::StreamAccumulator::new();
            while let Some(event) = stream.recv().await {
                acc.push(&event.unwrap());
            }
            let response = acc.finish();
            let choice = &response.choices[0];
            assert_eq!(choice.message.content, Content::from(r#"{"ok":true}"#));
            assert_eq!(choice.finish_reason.as_ref(), Some(&expected));
        }
    }
}

#[tokio::test]
async fn qwen_rejects_conflicting_continuations_even_after_a_clean_stop() {
    let events = [
        json!({"model":"fixture","choices":[{"index":0,"delta":{"role":"assistant","content":"ok"}}]}),
        json!({"model":"fixture","choices":[{"index":0,"delta":{"encrypted_content":"opaque-one"}}]}),
        json!({"model":"fixture","choices":[{"index":0,"delta":{"encrypted_content":"opaque-two"},"finish_reason":"stop"}]}),
    ];
    let mut body = events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect::<String>();
    body.push_str("data: [DONE]\n\n");
    let server = TestServer::serve(sse_response(&[&body])).await;
    let client = OpenAiClient::new(profile(true, &server.base_url())).unwrap();
    let mut stream = client.chat_stream(&thinking_request(true)).await.unwrap();
    let mut acc = llmserde_client::stream::StreamAccumulator::new();
    while let Some(event) = stream.recv().await {
        acc.push(&event.unwrap());
    }
    assert!(acc.has_invalid_encrypted_content(0));
    assert!(!acc.finish().choices[0]
        .message
        .extra
        .contains_key("encrypted_content"));
}
