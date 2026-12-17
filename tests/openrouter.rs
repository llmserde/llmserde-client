//! Contract-derived synthetic HTTP-200 SSE, never a live routed model.
//! Source: https://openrouter.ai/docs/api_reference/streaming, 2026-10-09.
//! Independent expectations: fail with the provider diagnostic, preserve prior
//! text only as partial output, and never turn a trailing DONE into success.
#![cfg(feature = "openai")]

mod common;
use common::{sse_response, TestServer};
use llmserde_client::{types::ChatRequest, ClientError, OpenAiClient, ProviderClient};
use std::time::Duration;

const PARTIAL: &str = "data: {\"model\":\"fixture\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\r\n\r\n";
const ERROR: &str = "data: {\"model\":\"fixture\",\"error\":{\"code\":\"server_error\",\"message\":\"disconnected 雪\"},\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\"},\"finish_reason\":\"error\"}]}\r\n\r\n";

#[tokio::test]
async fn fragmented_in_band_error_is_not_replaced_by_eof_or_trailing_success() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for partial in [false, true] {
            for suffix in ["", "data: [DONE]\r\n\r\n", PARTIAL] {
                let body = format!(
                    ": keepalive\r\n\r\n{}{ERROR}{suffix}",
                    if partial { PARTIAL } else { "" }
                );
                let split = body.find('雪').unwrap() + 1;
                let mut pieces = sse_response(&[]);
                // Split a codepoint and a CRLF boundary across writes. Other
                // events are coalesced in the final piece.
                pieces.push(body.as_bytes()[..split].to_vec());
                pieces.push(body.as_bytes()[split..body.len() - 1].to_vec());
                pieces.push(body.as_bytes()[body.len() - 1..].to_vec());
                let server = TestServer::serve(pieces).await;
                let client = OpenAiClient::new(
                    llmserde_client::openai_config().with_base_url(server.base_url()),
                )
                .unwrap();
                let mut stream = client
                    .chat_stream(&ChatRequest {
                        model: "fixture".into(),
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                if partial {
                    let chunk = stream.recv().await.unwrap().unwrap();
                    assert_eq!(chunk.choices[0].delta.content.as_deref(), Some("partial"));
                }
                let error = stream.recv().await.unwrap().unwrap_err();
                assert!(matches!(error, ClientError::Stream(_)));
                assert!(
                    error.to_string().contains("server_error: disconnected 雪"),
                    "{error}"
                );
                assert!(stream.recv().await.is_none());
                assert_eq!(server.captured().path(), "/chat/completions");
            }
        }
    })
    .await
    .expect("bounded loopback test");
}

#[tokio::test]
async fn repeated_finish_usage_frame_is_accounting_not_duplicate_text() {
    let server = TestServer::serve(sse_response(&[
        "data: {\"model\":\"fixture\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"answer\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"model\":\"fixture\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\",\"role\":\"assistant\"},\"finish_reason\":\"stop\",\"native_finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\ndata: [DONE]\n\n",
    ])).await;
    let client =
        OpenAiClient::new(llmserde_client::openai_config().with_base_url(server.base_url()))
            .unwrap();
    let mut stream = client
        .chat_stream(&ChatRequest {
            model: "fixture".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut acc = llmserde_client::stream::StreamAccumulator::new();
    while let Some(chunk) = stream.recv().await {
        acc.push(&chunk.unwrap());
    }
    let result = serde_json::to_value(acc.finish()).unwrap();
    assert_eq!(result["choices"][0]["message"]["content"], "answer");
    assert_eq!(result["usage"]["total_tokens"], 5);
}
