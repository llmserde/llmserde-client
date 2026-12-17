//! Synthetic raw HTTP bodies: known envelope members must not be collapsed by
//! a Value intermediary before the provider's deserializer sees them.
#![cfg(feature = "openai")]
mod common;
use common::{json_response, TestServer};
use llmserde_client::types::{ChatRequest, Content, FinishReason};
use llmserde_client::{openai_config, ClientError, OpenAiClient, ProviderClient};

#[tokio::test]
async fn duplicate_known_response_members_are_conversion_errors() {
    for body in [
        r#"{"model":"test","choices":[{"index":0,"message":{"role":"assistant","content":"{}"},"finish_reason":"length","finish_reason":"stop"}]}"#,
        r#"{"model":"test","choices":[{"index":0,"message":{"role":"assistant","content":"first","content":"second"},"finish_reason":"stop"}]}"#,
        r#"{"model":"test","choices":[],"choices":[{"index":0,"message":{"role":"assistant","content":"{}"},"finish_reason":"stop"}]}"#,
    ] {
        let server = TestServer::serve(json_response("200 OK", body)).await;
        let client = OpenAiClient::new(openai_config().with_base_url(server.base_url())).unwrap();
        let error = client
            .chat(&ChatRequest {
                model: "test".into(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(matches!(error, ClientError::Conversion(_)));
        assert!(error.to_string().contains("duplicate field"));
        assert!(!error.should_retry());
    }
}

#[tokio::test]
async fn embedded_text_is_not_mistaken_for_the_provider_envelope() {
    let body = r#"{"model":"test","extra_usage":9007199254740993,"choices":[{"index":0,"message":{"role":"assistant","content":"{\"a\":1,\"a\":2}"},"finish_reason":"stop"}]}"#;
    let server = TestServer::serve(json_response("200 OK", body)).await;
    let client = OpenAiClient::new(openai_config().with_base_url(server.base_url())).unwrap();
    let response = client
        .chat(&ChatRequest {
            model: "test".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(response.choices[0].finish_reason, Some(FinishReason::Stop));
    assert_eq!(
        response.choices[0].message.content,
        Content::Text("{\"a\":1,\"a\":2}".into())
    );
    assert_eq!(
        response.raw.unwrap()["extra_usage"],
        serde_json::json!(9007199254740993_u64)
    );
}
