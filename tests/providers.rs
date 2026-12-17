//! Per-provider transport tests: the parts that differ from the OpenAI shape.
//!
//! Each module is gated on its own provider feature, so this file is empty
//! rather than broken in a build that enables none of them.
#![cfg(any(feature = "anthropic", feature = "google"))]

mod common;

use common::{json_response, sse_response, TestServer};
use llmserde_client::types::{ChatRequest, Content, Message, Role};
use llmserde_client::ProviderClient;

fn request(model: &str) -> ChatRequest {
    ChatRequest {
        model: model.to_owned(),
        messages: vec![Message {
            role: Role::User,
            content: Content::Text("ping".to_owned()),
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[cfg(feature = "anthropic")]
mod anthropic {
    use super::*;
    use llmserde_client::{AnthropicClient, AnthropicConfig};

    const RESPONSE: &str = r#"{
      "id": "msg_1",
      "type": "message",
      "role": "assistant",
      "model": "claude-sonnet-4-5",
      "content": [{"type": "text", "text": "pong"}],
      "stop_reason": "end_turn",
      "usage": {"input_tokens": 3, "output_tokens": 1}
    }"#;

    #[tokio::test]
    async fn server_tools_survive_http_response_serialization_and_replay() {
        use llmserde_client::providers::anthropic::set_anthropic_tools;
        use serde_json::json;
        let content = json!([
            {"type":"server_tool_use","id":"srv_1","name":"web_search","input":{"query":"Rust"},"future_field":{"kept":true}},
            {"type":"web_search_tool_result","tool_use_id":"srv_1","content":[{"type":"web_search_result","url":"https://example.test/reference","title":"Reference","encrypted_content":"opaque"}]},
            {"type":"text","text":"Answer","citations":[{"type":"web_search_result_location","url":"https://example.test/reference","title":"Reference","encrypted_index":"opaque","cited_text":"source"}],"future_text_field":42}
        ]);
        let tools = vec![json!({"type":"web_search_20250305","name":"web_search","max_uses":1})];
        let mut body: serde_json::Value = serde_json::from_str(RESPONSE).unwrap();
        body["content"] = content.clone();
        let server = TestServer::serve(json_response("200 OK", &body.to_string())).await;
        let client =
            AnthropicClient::new(AnthropicConfig::new("test").with_base_url(server.base_url()))
                .unwrap();
        let mut input = request("synthetic");
        set_anthropic_tools(&mut input, tools.clone()).unwrap();
        let response = client.chat(&input).await.unwrap();
        assert_eq!(server.captured().json()["tools"], json!(tools));
        assert!(server.captured().json().get("anthropic_tools").is_none());
        let message = &response.choices[0].message;
        assert!(
            message.tool_calls.is_empty(),
            "server work is not caller tool execution"
        );
        assert_eq!(message.extra["anthropic_content"], content);
        let serialized = serde_json::to_value(&response).unwrap();
        assert_eq!(
            serialized["choices"][0]["message"]["anthropic_content"],
            content
        );
        let replay_server = TestServer::serve(json_response("200 OK", RESPONSE)).await;
        let replay_client = AnthropicClient::new(
            AnthropicConfig::new("test").with_base_url(replay_server.base_url()),
        )
        .unwrap();
        let mut replay = request("synthetic");
        replay.messages = vec![message.clone()];
        replay_client.chat(&replay).await.unwrap();
        assert_eq!(
            replay_server.captured().json()["messages"][0]["content"],
            content
        );
    }

    #[tokio::test]
    async fn server_tool_stream_keeps_native_blocks_and_only_exposes_caller_tools() {
        use serde_json::json;
        let server_start = json!({"type":"server_tool_use","id":"srv_1","name":"web_search","input":{},"future_field":true});
        let result = json!({"type":"web_search_tool_result","tool_use_id":"srv_1","content":[{"type":"web_search_result","url":"https://example.test/","title":"Reference","encrypted_content":"opaque"}]});
        let events = vec![
            json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"synthetic","content":[]}}),
            json!({"type":"content_block_start","index":0,"content_block":server_start}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"query\":"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"\"Rust\"}"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":result}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"Answer"}}),
            json!({"type":"content_block_stop","index":2}),
            json!({"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"call_1","name":"lookup","input":{}}}),
            json!({"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"{\"id\":1}"}}),
            json!({"type":"content_block_stop","index":3}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
            json!({"type":"message_stop"}),
        ];
        let frames: Vec<_> = events
            .iter()
            .map(|event| {
                format!(
                    "event: {}\ndata: {}\n\n",
                    event["type"].as_str().unwrap(),
                    event
                )
            })
            .collect();
        let refs: Vec<_> = frames.iter().map(String::as_str).collect();
        let server = TestServer::serve(sse_response(&refs)).await;
        let client =
            AnthropicClient::new(AnthropicConfig::new("test").with_base_url(server.base_url()))
                .unwrap();
        let mut stream = client.chat_stream(&request("synthetic")).await.unwrap();
        let mut accumulated = llmserde_client::stream::StreamAccumulator::new();
        let mut observed = Vec::new();
        while let Some(chunk) = stream.recv().await {
            let chunk = chunk.unwrap();
            for choice in &chunk.choices {
                if let Some(event) = choice.delta.extra.get("anthropic_event") {
                    observed.push(event.clone());
                }
                for call in &choice.delta.tool_calls {
                    assert_ne!(call.id.as_deref(), Some("srv_1"));
                }
            }
            accumulated.push(&chunk);
        }
        for event in &events {
            if event["type"]
                .as_str()
                .unwrap()
                .starts_with("content_block_")
            {
                assert!(observed.contains(event), "native event lost: {event}");
            }
        }
        let response = accumulated.finish();
        let message = &response.choices[0].message;
        assert_eq!(message.tool_calls.len(), 1);
        assert_eq!(message.tool_calls[0].id, "call_1");
        assert_eq!(message.tool_calls[0].function.arguments, r#"{"id":1}"#);
        let mut final_server = server_start;
        final_server["input"] = json!({"query":"Rust"});
        assert_eq!(
            message.extra["anthropic_content"],
            json!([
                final_server, result, {"type":"text","text":"Answer"},
                {"type":"tool_use","id":"call_1","name":"lookup","input":{"id":1}}
            ])
        );
    }

    #[tokio::test]
    async fn chat_authenticates_with_x_api_key_and_hits_v1_messages() {
        let server = TestServer::serve(json_response("200 OK", RESPONSE)).await;
        let client = AnthropicClient::new(
            AnthropicConfig::new("sk-ant-test").with_base_url(server.base_url()),
        )
        .expect("builds");

        let response = client
            .chat(&request("claude-sonnet-4-5"))
            .await
            .expect("chat");

        let sent = server.captured();
        assert_eq!(sent.path(), "/v1/messages");
        assert_eq!(sent.header("x-api-key"), Some("sk-ant-test"));
        assert_eq!(sent.header("anthropic-version"), Some("2023-06-01"));
        assert!(
            sent.header("authorization").is_none(),
            "Anthropic does not use bearer auth, and sending one leaks the key \
             to any proxy that logs the header"
        );

        assert_eq!(response.model, "claude-sonnet-4-5");
        assert_eq!(
            response.choices[0].message.content,
            Content::Text("pong".to_owned())
        );
    }

    #[tokio::test]
    async fn a_stream_dispatches_on_the_sse_event_type() {
        // Anthropic is the reason the pump forwards `event:` alongside `data:`:
        // its payloads are only interpretable together with the event name.
        let server = TestServer::serve(sse_response(&[
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-5\",\"content\":[],\"usage\":{\"input_tokens\":3,\"output_tokens\":0}}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"He\"}}\n\n",
            "event: ping\ndata: {\"type\":\"ping\"}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"llo\"}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ]))
        .await;
        let client =
            AnthropicClient::new(AnthropicConfig::new("k").with_base_url(server.base_url()))
                .expect("builds");

        let mut stream = client
            .chat_stream(&request("claude-sonnet-4-5"))
            .await
            .expect("stream opens");

        let mut text = String::new();
        while let Some(chunk) = stream.recv().await {
            let chunk = chunk.expect("chunk decodes");
            if let Some(content) = chunk
                .choices
                .first()
                .and_then(|choice| choice.delta.content.as_ref())
            {
                text.push_str(content);
            }
        }

        assert_eq!(text, "Hello", "a `ping` must not interrupt accumulation");
        assert_eq!(
            server.captured().json()["stream"],
            true,
            "the streaming flag is set on the canonical request and carried by the adapter"
        );
    }
}

#[cfg(feature = "google")]
mod google {
    use super::*;
    use llmserde_client::{GoogleClient, GoogleConfig};

    const RESPONSE: &str = r#"{
      "candidates": [
        {
          "content": {"role": "model", "parts": [{"text": "pong"}]},
          "finishReason": "STOP"
        }
      ],
      "usageMetadata": {"promptTokenCount": 3, "candidatesTokenCount": 1, "totalTokenCount": 4}
    }"#;

    #[tokio::test]
    async fn the_model_travels_in_the_url_not_the_body() {
        let server = TestServer::serve(json_response("200 OK", RESPONSE)).await;
        let client = GoogleClient::new(GoogleConfig::new("g-key").with_base_url(server.base_url()))
            .expect("builds");

        let response = client
            .chat(&request("gemini-2.5-flash"))
            .await
            .expect("chat");

        let sent = server.captured();
        assert_eq!(
            sent.path(),
            "/v1beta/models/gemini-2.5-flash:generateContent"
        );
        assert_eq!(sent.header("x-goog-api-key"), Some("g-key"));
        assert!(
            sent.json().get("model").is_none(),
            "Gemini rejects a model in the body; it belongs in the path"
        );

        assert_eq!(
            response.choices[0].message.content,
            Content::Text("pong".to_owned())
        );
    }

    #[tokio::test]
    async fn streaming_switches_the_verb_and_asks_for_sse() {
        let server = TestServer::serve(sse_response(&[
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hi\"}]},\"finishReason\":\"STOP\"}]}\n\n",
        ]))
        .await;
        let client = GoogleClient::new(GoogleConfig::new("g-key").with_base_url(server.base_url()))
            .expect("builds");

        let mut stream = client
            .chat_stream(&request("gemini-2.5-flash"))
            .await
            .expect("stream opens");

        let mut text = String::new();
        while let Some(chunk) = stream.recv().await {
            let chunk = chunk.expect("chunk decodes");
            if let Some(content) = chunk
                .choices
                .first()
                .and_then(|choice| choice.delta.content.as_ref())
            {
                text.push_str(content);
            }
        }
        assert_eq!(text, "Hi");

        // Without `alt=sse` this endpoint answers with a chunked JSON array,
        // which the SSE pump cannot frame -- so the query string is part of the
        // contract, not a hint.
        assert_eq!(
            server.captured().path(),
            "/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
    }

    #[tokio::test]
    async fn signed_stream_replays_the_call_and_native_result_id_on_the_next_request() {
        use serde_json::json;
        let call = json!({
            "functionCall":{"id":"native-7","name":"lookup","args":{"city":"Paris"}},
            "thoughtSignature":"c2lnbmVk"
        });
        let final_frame = json!({"candidates":[{"content":{"role":"model","parts":[call]},"finishReason":"STOP"}]});
        let server = TestServer::serve(sse_response(&[
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Checking.\"}]}}]}\n\n",
            &format!("data: {final_frame}\n\n"),
        ]))
        .await;
        let client =
            GoogleClient::new(GoogleConfig::new("g-key").with_base_url(server.base_url())).unwrap();
        let mut input = request("synthetic");
        input.tools.push(
            serde_json::from_value(json!({
                "type":"function", "function":{"name":"lookup","parameters":{
                    "type":"object","properties":{"city":{"type":"string"}}
                }}
            }))
            .unwrap(),
        );
        let mut stream = client.chat_stream(&input).await.unwrap();
        let mut acc = llmserde_client::stream::StreamAccumulator::new();
        while let Some(chunk) = stream.recv().await {
            acc.push(&chunk.unwrap());
        }
        assert_eq!(
            server.captured().path(),
            "/v1beta/models/synthetic:streamGenerateContent?alt=sse"
        );
        let message = acc.finish().choices.remove(0).message;
        let proposed = &message.tool_calls[0];
        let result = Message {
            role: Role::Tool,
            name: Some(proposed.function.name.clone()),
            tool_call_id: Some(proposed.id.clone()),
            content: Content::Text("sunny".into()),
            ..Default::default()
        };
        input.messages.extend([message, result]);

        let next = TestServer::serve(json_response("200 OK", RESPONSE)).await;
        let client =
            GoogleClient::new(GoogleConfig::new("g-key").with_base_url(next.base_url())).unwrap();
        client.chat(&input).await.unwrap();
        let sent = next.captured();
        assert_eq!(sent.path(), "/v1beta/models/synthetic:generateContent");
        assert_eq!(
            sent.json()["contents"],
            json!([
                {"role":"user","parts":[{"text":"ping"}]},
                {"role":"model","parts":[{"text":"Checking."},call]},
                {"role":"user","parts":[{"functionResponse":{
                    "id":"native-7","name":"lookup","response":{"output":"sunny"}
                }}]}
            ])
        );
    }

    #[tokio::test]
    async fn a_request_with_no_model_never_reaches_the_network() {
        let client = GoogleClient::new(GoogleConfig::new("g-key")).expect("builds");
        let error = client
            .chat(&request(""))
            .await
            .expect_err("rejected before sending");
        assert!(
            matches!(error, llmserde_client::ClientError::Config(_)),
            "got {error:?}"
        );
    }
}

#[tokio::test]
async fn clean_eof_requires_each_providers_completion_contract() {
    #[cfg(feature = "anthropic")]
    {
        let server = TestServer::serve(sse_response(&["data: {\"type\":\"ping\"}\n\n"])).await;
        let client = llmserde_client::AnthropicClient::new(
            llmserde_client::AnthropicConfig::new("k").with_base_url(server.base_url()),
        )
        .unwrap();
        let mut stream = client.chat_stream(&request("test")).await.unwrap();
        let ping = stream.recv().await.unwrap().unwrap();
        assert_eq!(
            ping.choices[0].delta.extra["anthropic_event"],
            serde_json::json!({"type":"ping"})
        );
        assert!(matches!(
            stream.recv().await,
            Some(Err(llmserde_client::ClientError::Stream(_)))
        ));
        assert!(stream.recv().await.is_none());
    }
    #[cfg(feature = "google")]
    {
        let server = TestServer::serve(sse_response(&["data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"partial\"}]}}]}\n\n"])).await;
        let client = llmserde_client::GoogleClient::new(
            llmserde_client::GoogleConfig::new("k").with_base_url(server.base_url()),
        )
        .unwrap();
        let mut stream = client.chat_stream(&request("test")).await.unwrap();
        assert!(stream.recv().await.unwrap().is_ok());
        assert!(matches!(
            stream.recv().await,
            Some(Err(llmserde_client::ClientError::Stream(_)))
        ));
    }
}

#[cfg(feature = "anthropic")]
#[tokio::test]
async fn anthropic_error_survives_eof_or_later_stop() {
    use llmserde_client::{AnthropicClient, AnthropicConfig, ClientError};
    for stop in [false, true] {
        let mut frames = vec!["event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"audit overload\"}}\n\n"];
        if stop {
            frames.push("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n");
        }
        let server = TestServer::serve(sse_response(&frames)).await;
        let client =
            AnthropicClient::new(AnthropicConfig::new("key").with_base_url(server.base_url()))
                .unwrap();
        let mut stream = client.chat_stream(&request("synthetic")).await.unwrap();
        let error = stream
            .recv()
            .await
            .expect("provider failure must be delivered")
            .unwrap_err();
        assert!(matches!(error, ClientError::Stream(_)));
        assert!(
            error.to_string().contains("overloaded_error"),
            "provider type must survive instead of generic EOF: {error}"
        );
        assert!(error.to_string().contains("audit overload"));
        assert!(
            stream.recv().await.is_none(),
            "error terminates transport delivery"
        );
    }
}
