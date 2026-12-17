use super::*;
use crate::checked_receiver::Receiver;
use crate::providers::openai::OpenAi;
use crate::wire_controls::{DataCollection, WireControls, WireSurface};
use crate::{openai_config, OpenAiClient, WireBinding};
use serde_json::json;

#[derive(serde::Deserialize)]
struct Fixture {
    model: String,
    base_url: String,
    path: String,
    store: bool,
    allowed_request_model: String,
    refused_request_model: String,
}

fn fixture() -> Fixture {
    serde_json::from_str(include_str!("../fixtures/checked_chat.json")).unwrap()
}

#[tokio::test]
async fn checked_chat_initial_send_retry_stream_and_refusals() {
    let fixture = fixture();
    let openai = WireBinding {
        model: fixture.model,
        surface: WireSurface::OpenAiChat,
        controls: WireControls::default().with_store(fixture.store),
    };
    let router = WireBinding {
        model: "fixture/model".into(),
        surface: WireSurface::OpenRouterChat,
        controls: WireControls::default()
            .with_zdr(true)
            .with_data_collection(DataCollection::Deny),
    };
    for (binding, base, model, host, path) in [
        (
            openai,
            fixture.base_url.as_str(),
            fixture.allowed_request_model.as_str(),
            "api.openai.com",
            "/v1/chat/completions",
        ),
        (
            router,
            "https://openrouter.ai/api/v1",
            "fixture/model",
            "openrouter.ai",
            "/api/v1/chat/completions",
        ),
    ] {
        let config = openai_config()
            .with_base_url(base)
            .with_chat_completions_path(&fixture.path)
            .with_api_key("fixture");
        let receiver = Receiver::start(
            r#"{"model":"fixture","choices":[]}"#,
            "data: {\"model\":\"fixture\",\"error\":{\"message\":\"PRIVATE_STREAM_FIXTURE\"},\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"error\"}]}\n\n",
        ).await;
        let client = receiver
            .peer
            .construct(|| OpenAiClient::new_checked(config.clone(), binding.clone()))
            .unwrap();
        let request: ChatRequest = serde_json::from_value(json!({
            "model":model, "messages":[{"role":"user","content":"hello 雪"}]
        }))
        .unwrap();
        let mut wrong = request.clone();
        wrong.model.clone_from(&fixture.refused_request_model);
        assert!(matches!(
            client.chat(&wrong).await,
            Err(ClientError::PolicyRefused)
        ));
        for (key, value) in [
            ("metadata", json!({"PRIVATE":"FIXTURE"})),
            ("store", json!(true)),
            ("provider", json!({"zdr":false})),
        ] {
            let mut wrong = request.clone();
            wrong.extra.insert(key.into(), value);
            assert!(matches!(
                client.chat_stream(&wrong).await,
                Err(ClientError::PolicyRefused)
            ));
        }
        let unsupported = WireBinding {
            controls: if binding.surface == WireSurface::OpenAiChat {
                WireControls::default().with_zdr(true)
            } else {
                WireControls::default().with_store(false)
            },
            ..binding.clone()
        };
        let unsupported_client = receiver
            .peer
            .construct(|| OpenAiClient::new_checked(config, unsupported))
            .unwrap();
        assert!(matches!(
            unsupported_client.chat(&request).await,
            Err(ClientError::PolicyRefused)
        ));
        assert_eq!(receiver.count(), 0);

        let checked = |streaming| {
            let mut request = request.clone();
            request.stream = Some(streaming);
            let native = OpenAi::into_provider_request(&request).unwrap();
            binding
                .surface
                .checked_chat_body::<OpenAi>(&native, binding.controls, Some(&binding.model))
                .unwrap()
        };
        let expected = checked(false);
        let first = client.chat(&request).await.unwrap_err();
        assert_eq!(first.status(), Some(503));
        assert!(first.should_retry());
        let response = client.chat(&request).await.unwrap();
        assert!(response.raw.is_none());
        let mut stream = client.chat_stream(&request).await.unwrap();
        let stream_error = stream.recv().await.unwrap().unwrap_err();
        assert!(matches!(stream_error, ClientError::Stream(_)));
        assert!(!format!("{stream_error:?}").contains("PRIVATE_STREAM_FIXTURE"));
        receiver.assert_wire(host, path, &[&expected, &expected, &checked(true)]);
    }
}

#[test]
fn checked_chat_requires_the_configured_origin_route_codec_and_headers_to_agree() {
    let binding = WireBinding {
        surface: WireSurface::OpenAiChat,
        model: "fixture".into(),
        controls: WireControls::default(),
    };
    for base in [
        "https://openrouter.ai/api/v1",
        "http://api.openai.com/v1",
        "https://api.openai.com:8443/v1",
        "https://api.openai.com.example/v1",
        "https://user@api.openai.com/v1",
        "https://api.openai.com/v1?x",
        "https://api.openai.com/v1#x",
        "https://api.openai.com/other/../v1",
        "http://127.0.0.1/v1",
    ] {
        assert!(matches!(
            OpenAiClient::new_checked(openai_config().with_base_url(base), binding.clone()),
            Err(ClientError::PolicyRefused)
        ));
    }
    for key in ["", "=a", "two tokens", "a,b", "line\nbreak"] {
        assert!(matches!(
            OpenAiClient::new_checked(openai_config().with_api_key(key), binding.clone()),
            Err(ClientError::PolicyRefused)
        ));
    }
    for header in [
        "HTTP-Referer",
        "X-Title",
        "Content-Type",
        "Authorization",
        "Host",
        "Cookie",
    ] {
        assert!(matches!(
            OpenAiClient::new_checked(
                openai_config().with_header(header, "fixture"),
                binding.clone()
            ),
            Err(ClientError::PolicyRefused)
        ));
    }
    for path in [
        "/responses",
        "/chat/completions?x",
        "/chat/../chat/completions",
    ] {
        assert!(matches!(
            OpenAiClient::new_checked(
                openai_config().with_chat_completions_path(path),
                binding.clone()
            ),
            Err(ClientError::PolicyRefused)
        ));
    }
    assert!(matches!(
        crate::LlamaCppClient::new_checked(openai_config(), binding),
        Err(ClientError::PolicyRefused)
    ));
}
