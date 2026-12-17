//! End-to-end transport tests against a loopback HTTP server.
//!
//! These exercise the generic `ChatCompletionsClient` through its OpenAI alias,
//! so they compile only with the `openai` feature. What they check -- framing,
//! status handling, timeouts -- is shared by every provider in the crate.
#![cfg(feature = "openai")]

mod common;

use std::time::Duration;

use common::{json_response, json_response_with_headers, sse_response, TestServer};
use llmserde_client::types::{ChatRequest, Content, Message, Role};
use llmserde_client::{ClientError, OpenAiClient, ProviderClient};

/// A minimal request. The model matters (it goes on the wire); the rest is
/// whatever makes a valid canonical request.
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

const OPENAI_RESPONSE: &str = r#"{
  "id": "chatcmpl-1",
  "object": "chat.completion",
  "created": 1234567890,
  "model": "gpt-4o-mini",
  "choices": [
    {
      "index": 0,
      "message": { "role": "assistant", "content": "pong" },
      "finish_reason": "stop"
    }
  ],
  "usage": { "prompt_tokens": 3, "completion_tokens": 1, "total_tokens": 4 }
}"#;

#[tokio::test]
async fn single_line_sse_limit_is_independent_of_success_body_limit() {
    let payload = serde_json::json!({"model":"test","choices":[{
        "index":0,"delta":{"content":"a".repeat(1024 * 1024)},"finish_reason":"stop"}]});
    let body = format!("data: {payload}\n\ndata: [DONE]\n\n");
    let server = TestServer::serve(sse_response(&[&body])).await;
    let client = OpenAiClient::new(
        llmserde_client::openai_config()
            .with_base_url(server.base_url())
            .with_response_limits(llmserde_client::ResponseLimits {
                success_bytes: 32 * 1024 * 1024,
                error_bytes: 65536,
            }),
    )
    .unwrap();
    let mut stream = client.chat_stream(&request("test")).await.unwrap();
    let error = tokio::time::timeout(Duration::from_secs(5), stream.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(matches!(error, ClientError::Stream(_)));
    assert!(error.to_string().contains("1048576-byte limit"));
    // The current coarse classifier is a hint, not proof of transience.
    assert!(error.should_retry());
    assert!(stream.recv().await.is_none());
}

#[tokio::test]
async fn refusal_only_delta_survives_transport_and_serialization() {
    let server = TestServer::serve(sse_response(&[
        "data: {\"model\":\"fixture\",\"choices\":[{\"index\":0,\"delta\":{\"refusal\":\"policy refusal\"},\"finish_reason\":null}]}\n\n",
        "data: {\"model\":\"fixture\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    ])).await;
    let client =
        OpenAiClient::new(llmserde_client::openai_config().with_base_url(server.base_url()))
            .unwrap();
    let mut stream = client.chat_stream(&request("fixture")).await.unwrap();
    let mut chunks = Vec::new();
    let mut accumulated = llmserde_client::stream::StreamAccumulator::new();
    while let Some(chunk) = stream.recv().await {
        let chunk = chunk.unwrap();
        accumulated.push(&chunk);
        chunks.push(serde_json::to_value(chunk).unwrap());
    }
    assert_eq!(chunks.len(), 2, "metadata-only refusal must not disappear");
    assert_eq!(
        chunks[0]["choices"][0]["delta"]["refusal"],
        "policy refusal"
    );
    assert_eq!(chunks[1]["choices"][0]["finish_reason"], "stop");
    assert_eq!(
        accumulated.finish().choices[0].message.extra["refusal"],
        "policy refusal"
    );
}

#[tokio::test]
async fn chat_sends_the_request_and_decodes_the_answer() {
    let server = TestServer::serve(json_response("200 OK", OPENAI_RESPONSE)).await;
    let client = OpenAiClient::new(
        llmserde_client::openai_config()
            .with_base_url(server.base_url())
            .with_api_key("sk-test"),
    )
    .expect("builds");

    let response = client.chat(&request("gpt-4o-mini")).await.expect("chat");

    let sent = server.captured();
    assert_eq!(sent.path(), "/chat/completions");
    assert_eq!(sent.header("authorization"), Some("Bearer sk-test"));
    assert_eq!(sent.header("content-type"), Some("application/json"));
    assert_eq!(sent.json()["model"], "gpt-4o-mini");
    assert_eq!(
        sent.json()["stream"],
        false,
        "a non-streaming call must say so explicitly, or a provider that \
         defaults to streaming answers in the wrong shape"
    );

    assert_eq!(response.model, "gpt-4o-mini");
    assert_eq!(response.choices.len(), 1);
    assert_eq!(
        response.choices[0].message.content,
        Content::Text("pong".to_owned())
    );
    assert_eq!(response.usage.as_ref().expect("usage").total_tokens, 4);
}

#[tokio::test]
async fn the_raw_provider_body_survives_on_the_response() {
    let server = TestServer::serve(json_response("200 OK", OPENAI_RESPONSE)).await;
    let client =
        OpenAiClient::new(llmserde_client::openai_config().with_base_url(server.base_url()))
            .expect("builds");

    let response = client.chat(&request("gpt-4o-mini")).await.expect("chat");

    let raw = response.raw.expect("the raw body is preserved");
    assert_eq!(raw["id"], "chatcmpl-1");
    assert_eq!(
        raw["object"], "chat.completion",
        "a field with no canonical home still has to be recoverable"
    );
}

#[tokio::test]
async fn a_provider_error_carries_the_status_and_the_body() {
    let body = r#"{"error":{"message":"model not found","type":"invalid_request_error"}}"#;
    let server = TestServer::serve(json_response("404 Not Found", body)).await;
    let client =
        OpenAiClient::new(llmserde_client::openai_config().with_base_url(server.base_url()))
            .expect("builds");

    let error = client
        .chat(&request("no-such-model"))
        .await
        .expect_err("the provider refused");

    assert_eq!(error.status(), Some(404));
    assert_eq!(error.status_body(), Some(body));
    assert_eq!(error.to_string(), "provider error (status 404)");
    assert!(!format!("{error:?}").contains("model not found"));
    assert!(
        !error.should_retry(),
        "a 404 does not become a 200 on retry"
    );
}

#[tokio::test]
async fn a_rate_limit_reports_the_wait_the_provider_asked_for() {
    let server = TestServer::serve(json_response_with_headers(
        "429 Too Many Requests",
        &[("Retry-After", "42")],
        r#"{"error":{"message":"slow down"}}"#,
    ))
    .await;
    let client =
        OpenAiClient::new(llmserde_client::openai_config().with_base_url(server.base_url()))
            .expect("builds");

    let error = client.chat(&request("gpt-4o-mini")).await.expect_err("429");

    assert_eq!(error.status(), Some(429));
    assert!(error.should_retry());
    assert_eq!(error.retry_after(), Some(Duration::from_secs(42)));
}

#[tokio::test]
async fn a_body_that_is_not_json_is_a_conversion_error_not_a_panic() {
    // A gateway answering 200 with an HTML error page is a real failure mode,
    // and it must not look like a successful empty response.
    let server = TestServer::serve(json_response("200 OK", "<html>gateway timeout</html>")).await;
    let client =
        OpenAiClient::new(llmserde_client::openai_config().with_base_url(server.base_url()))
            .expect("builds");

    let error = client
        .chat(&request("gpt-4o-mini"))
        .await
        .expect_err("not JSON");

    assert!(matches!(error, ClientError::Conversion(_)), "got {error:?}");
    assert!(!error.should_retry());
}

#[tokio::test]
async fn a_stream_yields_chunks_in_order_and_ends_at_the_terminator() {
    let server = TestServer::serve(sse_response(&[
        "data: {\"id\":\"1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4o-mini\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hel\"}}]}\n\n",
        "data: {\"id\":\"1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4o-mini\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    ]))
    .await;
    let client =
        OpenAiClient::new(llmserde_client::openai_config().with_base_url(server.base_url()))
            .expect("builds");

    let mut stream = client
        .chat_stream(&request("gpt-4o-mini"))
        .await
        .expect("stream opens");

    let mut text = String::new();
    let mut chunks = 0;
    while let Some(chunk) = stream.recv().await {
        let chunk = chunk.expect("chunk decodes");
        chunks += 1;
        if let Some(choice) = chunk.choices.first() {
            if let Some(content) = &choice.delta.content {
                text.push_str(content);
            }
        }
    }

    assert_eq!(
        chunks, 2,
        "`[DONE]` carries no canonical content and must not reach the caller"
    );
    assert_eq!(text, "Hello");
    assert_eq!(server.captured().json()["stream"], true);
}

#[tokio::test]
async fn an_event_split_across_packets_is_reassembled() {
    // The whole reason the SSE parser is a streaming parser. Splitting mid-JSON
    // and again mid-terminator is what a real socket does under load, and a
    // per-packet parse would produce a decode error on both halves.
    let server = TestServer::serve(sse_response(&[
        "data: {\"id\":\"1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"con",
        "tent\":\"split\"}}]}\n",
        "\ndata: [DONE]\n\n",
    ]))
    .await;
    let client =
        OpenAiClient::new(llmserde_client::openai_config().with_base_url(server.base_url()))
            .expect("builds");

    let mut stream = client
        .chat_stream(&request("m"))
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
    assert_eq!(text, "split");
}

#[tokio::test]
async fn a_frame_the_decoder_rejects_reaches_the_caller_as_an_error() {
    let server = TestServer::serve(sse_response(&[
        "data: {\"id\":\"1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"}}]}\n\n",
        "data: {\"choices\": \"this is not a list\"}\n\n",
    ]))
    .await;
    let client =
        OpenAiClient::new(llmserde_client::openai_config().with_base_url(server.base_url()))
            .expect("builds");

    let mut stream = client
        .chat_stream(&request("m"))
        .await
        .expect("stream opens");

    let first = stream.recv().await.expect("a chunk").expect("decodes");
    assert_eq!(
        first.choices[0].delta.content.as_deref(),
        Some("ok"),
        "content decoded before the bad frame still has to be delivered"
    );

    let second = stream.recv().await.expect("a second item");
    let error = second.expect_err("the malformed frame is reported");
    assert!(matches!(error, ClientError::Stream(_)), "got {error:?}");
    assert!(error.should_retry());

    assert!(
        stream.recv().await.is_none(),
        "the stream stops after an error rather than decoding a body it has lost track of"
    );
}

#[tokio::test]
async fn a_timeout_is_reported_as_a_timeout() {
    // The server accepts the request and never answers, keeping the connection
    // open so that the timeout is the only thing that can end the call.
    let server = TestServer::serve_hanging().await;
    let client = OpenAiClient::new(
        llmserde_client::openai_config()
            .with_base_url(server.base_url())
            .with_timeout(Duration::from_millis(150)),
    )
    .expect("builds");

    let error = client.chat(&request("m")).await.expect_err("times out");

    assert!(matches!(error, ClientError::Timeout), "got {error:?}");
    assert!(error.should_retry());
}

#[tokio::test]
async fn oversized_http_bodies_are_rejected_without_content_length() {
    let body = format!("{{\"padding\":\"{}\"}}", "x".repeat(16 * 1024 * 1024));
    let server = TestServer::serve(vec![
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n".to_vec(),
        body.into_bytes(),
    ])
    .await;
    let client = OpenAiClient::openai_compatible(server.base_url()).unwrap();
    let error = client.chat(&request("test")).await.unwrap_err();
    assert!(error.to_string().contains("body exceeds"), "{error}");
}

#[tokio::test]
async fn oversized_sse_events_are_errors_instead_of_disappearing() {
    // Separate short data lines exceed the assembler cap without exceeding
    // the parser's per-read cap. A following DONE must not hide the loss.
    let line = format!("data: {}\n", "x".repeat(65536));
    let mut pieces = vec![line.as_str(); 130];
    pieces.push("\ndata: [DONE]\n\n");
    let server = TestServer::serve(sse_response(&pieces)).await;
    let client = OpenAiClient::openai_compatible(server.base_url()).unwrap();
    let mut stream = client.chat_stream(&request("test")).await.unwrap();
    assert!(matches!(
        stream.recv().await,
        Some(Err(ClientError::Stream(_)))
    ));
    assert!(stream.recv().await.is_none());
}

#[tokio::test]
async fn oversized_error_body_keeps_status_and_retry_after() {
    let server = TestServer::serve(vec![
        b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: 16777217\r\n\r\n"
            .to_vec(),
    ])
    .await;
    let client = OpenAiClient::openai_compatible(server.base_url()).unwrap();
    let error = client.chat(&request("test")).await.unwrap_err();
    assert_eq!(error.status(), Some(429));
    assert_eq!(error.retry_after(), Some(Duration::from_secs(7)));
    assert!(error.status_body().unwrap().contains("body unavailable"));
    assert!(error.status_body().unwrap().contains("body exceeds"));
}

#[tokio::test]
async fn clean_http_eof_without_openai_done_is_an_error() {
    let server = TestServer::serve(sse_response(&["data: {\"id\":\"x\",\"model\":\"test\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n"])).await;
    let client = OpenAiClient::openai_compatible(server.base_url()).unwrap();
    let mut stream = client.chat_stream(&request("test")).await.unwrap();
    assert!(stream.recv().await.unwrap().is_ok());
    assert!(matches!(
        stream.recv().await,
        Some(Err(ClientError::Stream(_)))
    ));
}

#[tokio::test]
async fn eof_finalizes_cr_but_rejects_incomplete_bytes_and_events() {
    for (wire, valid) in [
        (b"data: [DONE]\r\r".as_slice(), true),
        (b"data: [DONE]\n".as_slice(), false),
        (b"data: \xf0\x9f".as_slice(), false),
    ] {
        let server = TestServer::serve(vec![
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n".to_vec(),
            wire.to_vec(),
        ])
        .await;
        let client = OpenAiClient::openai_compatible(server.base_url()).unwrap();
        let mut stream = client.chat_stream(&request("test")).await.unwrap();
        let result = stream.recv().await;
        if valid {
            assert!(result.is_none());
        } else {
            assert!(matches!(result, Some(Err(ClientError::Stream(_)))));
        }
    }
}

#[tokio::test]
async fn configured_success_and_error_caps_are_independent() {
    let limits = llmserde_client::ResponseLimits {
        success_bytes: 16,
        error_bytes: 8,
    };
    for (status, expected_status) in [("200 OK", None), ("429 Too Many Requests", Some(429))] {
        let server =
            TestServer::serve(json_response(status, "{\"padding\":\"abcdefghijklmnop\"}")).await;
        let config = llmserde_client::openai_config()
            .with_base_url(server.base_url())
            .with_response_limits(limits);
        let client = OpenAiClient::new(config).unwrap();
        let error = client.chat(&request("test")).await.unwrap_err();
        assert_eq!(error.status(), expected_status);
        if expected_status.is_some() {
            assert!(error.status_body().unwrap().contains("exceeds 8 bytes"));
        } else {
            assert!(error.to_string().contains("exceeds 16 bytes"));
        }
    }
}

/// Unlike a sleep-only cancellation check, this observes the peer closing.
#[tokio::test]
async fn dropping_an_idle_or_backpressured_receiver_closes_the_socket() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for events in [1, 96] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            common::read_request(&mut socket).await;
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
                .await
                .unwrap();
            let event = "data: {\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"}}]}\n\n";
            socket
                .write_all(event.repeat(events).as_bytes())
                .await
                .unwrap();
            // No EOF or terminal event from this server: only client
            // cancellation can release the open response before the timeout.
            let mut byte = [0];
            matches!(socket.read(&mut byte).await, Ok(0) | Err(_))
        });
        let client = OpenAiClient::openai_compatible(format!("http://{address}")).unwrap();
        let mut stream = client.chat_stream(&request("m")).await.unwrap();
        assert!(stream.recv().await.unwrap().is_ok());
        if events > 32 {
            tokio::time::timeout(Duration::from_secs(2), async {
                while stream.len() < 32 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("bounded queue fills while the consumer is paused");
            assert_eq!(stream.max_capacity(), 32);
            assert_eq!(stream.len(), 32);
        }
        drop(stream);
        assert!(tokio::time::timeout(Duration::from_secs(2), peer)
            .await
            .expect("peer observes cancellation")
            .unwrap());
    }
}

#[tokio::test]
async fn utf8_and_crlf_can_each_split_across_http_reads() {
    let event = "data: {\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"🍋\"}}]}\r\n\r\ndata: [DONE]\r\n\r\n";
    let emoji = event.find('🍋').unwrap();
    for split in [
        emoji + 1,
        emoji + 2,
        emoji + 3,
        event.find('\r').unwrap() + 1,
    ] {
        let bytes = event.as_bytes();
        let server = TestServer::serve(vec![
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n".to_vec(),
            bytes[..split].to_vec(),
            bytes[split..].to_vec(),
        ])
        .await;
        let client = OpenAiClient::openai_compatible(server.base_url()).unwrap();
        let mut stream = client.chat_stream(&request("m")).await.unwrap();
        let chunk = stream.recv().await.unwrap().unwrap();
        assert_eq!(chunk.choices[0].delta.content.as_deref(), Some("🍋"));
        assert!(stream.recv().await.is_none());
    }
}

#[tokio::test]
async fn timeout_after_stream_headers_is_not_successful_eof() {
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let peer = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        common::read_request(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        std::future::pending::<()>().await;
    });
    let client = OpenAiClient::new(
        llmserde_client::openai_config()
            .with_base_url(format!("http://{address}"))
            .with_timeout(Duration::from_millis(150)),
    )
    .unwrap();
    let mut stream = client.chat_stream(&request("m")).await.unwrap();
    assert!(matches!(
        stream.recv().await,
        Some(Err(ClientError::Timeout))
    ));
    assert!(stream.recv().await.is_none());
    peer.abort();
}
