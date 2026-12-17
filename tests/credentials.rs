#![cfg(feature = "all-providers")]
use llmserde_client::*;

#[test]
fn debug_redacts_credentials_in_configs_and_clients() {
    let secret = "SENTINEL-PRIVATE-KEY";
    let config = openai_config()
        .with_api_key(secret)
        .with_header("x-private", secret);
    assert!(!format!("{config:?}").contains(secret));
    assert!(!format!("{:?}", OpenAiClient::new(config).unwrap()).contains(secret));
    let config = GoogleConfig::new(secret);
    assert!(!format!("{config:?}").contains(secret));
    assert!(!format!("{:?}", GoogleClient::new(config).unwrap()).contains(secret));
    let config = AnthropicConfig::new(secret);
    assert!(!format!("{config:?}").contains(secret));
    assert!(!format!("{:?}", AnthropicClient::new(config).unwrap()).contains(secret));
}

mod common;
#[tokio::test]
async fn redirects_never_receive_custom_credentials() {
    use common::TestServer;
    let destination = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    for status in ["307 Temporary Redirect", "308 Permanent Redirect"] {
        let redirect = format!(
            "HTTP/1.1 {status}\r\nLocation: http://{}/stolen\r\nContent-Length: 0\r\n\r\n",
            destination.local_addr().unwrap()
        );
        let source = TestServer::serve(vec![redirect.into_bytes()]).await;
        let client =
            GoogleClient::new(GoogleConfig::new("private").with_base_url(source.base_url()))
                .unwrap();
        let request = ChatRequest {
            model: "test".into(),
            ..Default::default()
        };
        let call = client.chat(&request);
        tokio::select! {
            result = call => assert!(matches!(result, Err(ClientError::Status { status: 307 | 308, .. }))),
            result = destination.accept() => panic!("credential-bearing redirect followed: {}", result.unwrap().1),
        }
    }
}

#[test]
fn rejected_urls_and_allowed_paths_are_redacted() {
    let url =
        "https://user:URL_PASSWORD_SECRET@example.invalid/URL_PATH_SECRET?token=URL_QUERY_SECRET";
    let rejected = [
        OpenAiClient::new(openai_config().with_base_url(url)).unwrap_err(),
        AnthropicClient::new(AnthropicConfig::new("key").with_base_url(url)).unwrap_err(),
        GoogleClient::new(GoogleConfig::new("key").with_base_url(url)).unwrap_err(),
    ];
    for error in rejected {
        assert!(!format!("{error:?}").contains("SECRET"));
    }
    let url = "https://example.invalid/URL_PATH_SECRET";
    let clients = [
        format!(
            "{:?}",
            OpenAiClient::new(openai_config().with_base_url(url)).unwrap()
        ),
        format!(
            "{:?}",
            AnthropicClient::new(AnthropicConfig::new("key").with_base_url(url)).unwrap()
        ),
        format!(
            "{:?}",
            GoogleClient::new(GoogleConfig::new("key").with_base_url(url)).unwrap()
        ),
    ];
    for output in clients {
        for secret in ["URL_PASSWORD_SECRET", "URL_PATH_SECRET", "URL_QUERY_SECRET"] {
            assert!(
                !output.contains(secret),
                "client Debug exposed URL credentials"
            );
        }
    }
}

#[tokio::test]
async fn url_errors_do_not_expose_password_path_or_query() {
    for url in [
        "http://user:URL_PASSWORD_SECRET@[invalid/URL_PATH_SECRET?token=URL_QUERY_SECRET",
        "http://127.0.0.1:0/URL_PATH_SECRET?token=URL_QUERY_SECRET",
    ] {
        let error = match OpenAiClient::new(openai_config().with_base_url(url)) {
            Err(error) => error,
            Ok(client) => client
                .chat(&ChatRequest {
                    model: "test".into(),
                    ..Default::default()
                })
                .await
                .unwrap_err(),
        };
        for output in [error.to_string(), format!("{error:?}")] {
            for secret in ["URL_PASSWORD_SECRET", "URL_PATH_SECRET", "URL_QUERY_SECRET"] {
                assert!(!output.contains(secret), "error exposed URL credentials");
            }
        }
    }
}
