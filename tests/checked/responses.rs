use super::*;
use crate::checked_receiver::Receiver;
use crate::wire_controls::{WireControls, WireSurface};
use crate::WireBinding;

#[tokio::test]
async fn checked_responses_initial_send_retry_stream_and_refusals() {
    let binding = WireBinding {
        surface: WireSurface::OpenAiResponses,
        model: "fixture".into(),
        controls: WireControls::default().with_store(false),
    };
    let config = ResponsesConfig::new("fixture");
    assert!(matches!(
        ResponsesClient::new_checked(
            config.clone().with_base_url("https://openrouter.ai/api/v1"),
            binding.clone()
        ),
        Err(ClientError::PolicyRefused)
    ));
    assert!(matches!(
        ResponsesClient::new_checked(
            config.clone(),
            WireBinding {
                surface: WireSurface::OpenAiChat,
                ..binding.clone()
            }
        ),
        Err(ClientError::PolicyRefused)
    ));
    let receiver = Receiver::start(
        r#"{"id":"fixture","output":[]}"#,
        "data: {\"type\":\"PRIVATE_STREAM_FIXTURE\",}\n\n",
    )
    .await;
    let client = receiver
        .peer
        .construct(|| ResponsesClient::new_checked(config, binding.clone()))
        .unwrap();
    let request = ResponseRequest::new("fixture", "hello 雪");
    let mut wrong = request.clone();
    wrong.model = "other".into();
    assert!(matches!(
        client.respond(&wrong).await,
        Err(ClientError::PolicyRefused)
    ));
    let mut conflicting = request.clone();
    conflicting.store = Some(true);
    assert!(matches!(
        client.respond(&conflicting).await,
        Err(ClientError::PolicyRefused)
    ));
    let mut duplicate = request.clone();
    duplicate.extra.insert("stream".into(), false.into());
    assert!(matches!(
        client.respond_stream(&duplicate).await,
        Err(ClientError::PolicyRefused)
    ));
    assert_eq!(receiver.count(), 0);

    let checked = |streaming| {
        let mut request = request.clone();
        request.stream = Some(streaming);
        binding
            .surface
            .checked_response_body(request, binding.controls, Some(&binding.model))
            .unwrap()
    };
    let expected = checked(false);
    let first = client.respond(&request).await.unwrap_err();
    assert_eq!(first.status(), Some(503));
    assert!(first.should_retry());
    client.respond(&request).await.unwrap();
    let mut stream = client.respond_stream(&request).await.unwrap();
    let stream_error = stream.recv().await.unwrap().unwrap_err();
    assert_eq!(
        stream_error.to_string(),
        "stream error: provider event refused"
    );
    assert!(!format!("{stream_error:?}").contains("PRIVATE_STREAM_FIXTURE"));
    receiver.assert_wire(
        "api.openai.com",
        "/v1/responses",
        &[&expected, &expected, &checked(true)],
    );
}
