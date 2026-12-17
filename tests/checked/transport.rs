use super::{common, Peer};
use crate::wire_controls::WireSurface;
use crate::{ClientError, WireBinding};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

const SURFACES: &[WireSurface] = &[
    #[cfg(feature = "openai")]
    WireSurface::OpenAiChat,
    #[cfg(feature = "openai-responses")]
    WireSurface::OpenAiResponses,
];

async fn checked_post(peer: &Peer, surface: WireSurface) -> ClientError {
    let timeout = Duration::from_secs(5);
    let binding = WireBinding {
        surface,
        model: "fixture".into(),
        controls: Default::default(),
    };
    match surface {
        #[cfg(feature = "openai")]
        WireSurface::OpenAiChat => {
            use crate::{openai_config, OpenAiClient, ProviderClient};
            let config = openai_config().with_timeout(timeout);
            let client = peer
                .construct(|| OpenAiClient::new_checked(config, binding))
                .unwrap();
            let request = serde_json::from_value(serde_json::json!({
                "model": "fixture", "messages": [{"role":"user","content":"fixture"}]
            }))
            .unwrap();
            client.chat(&request).await.unwrap_err()
        }
        #[cfg(feature = "openai-responses")]
        WireSurface::OpenAiResponses => {
            use crate::responses::{ResponseRequest, ResponsesClient, ResponsesConfig};
            let config = ResponsesConfig::new("fixture").with_timeout(timeout);
            let client = peer
                .construct(|| ResponsesClient::new_checked(config, binding))
                .unwrap();
            client
                .respond(&ResponseRequest::new("fixture", "fixture"))
                .await
                .unwrap_err()
        }
        _ => unreachable!("unexpected fixture surface"),
    }
}

#[tokio::test]
async fn checked_constructors_ignore_environment_proxy() {
    // Proxy discovery is process-wide. Run the existing wire captures in a
    // child so parallel tests keep their own environment.
    let proxy = common::TestServer::serve(common::json_response("502 Bad Gateway", "")).await;
    let url = proxy.base_url();
    let output = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(std::env::current_exe().unwrap());
        for name in [
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            child.env(name, &url);
        }
        child
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .arg("initial_send_retry_stream_and_refusals")
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        !proxy.received_request(),
        "checked transport contacted the proxy"
    );
    let results = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{results}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        results.contains(&format!("{} passed;", SURFACES.len())),
        "{results}"
    );
}

#[tokio::test]
async fn checked_constructors_do_not_retry_refused_http2_streams() {
    for &surface in SURFACES {
        let (peer, listener, tls) = Peer::listen(b"h2").await;
        let streams = Arc::new(AtomicUsize::new(0));
        let seen = streams.clone();
        let server = tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.unwrap();
                let connection = tls.accept(tcp).await.unwrap();
                let mut h2 = h2::server::handshake(connection).await.unwrap();
                let seen = seen.clone();
                tokio::spawn(async move {
                    while let Some(Ok((_request, mut response))) = h2.accept().await {
                        seen.fetch_add(1, Ordering::SeqCst);
                        response.send_reset(h2::Reason::REFUSED_STREAM);
                    }
                });
            }
        });
        let error = checked_post(&peer, surface).await;
        assert!(
            matches!(error, ClientError::Http(_)),
            "{surface:?}: {error}"
        );
        assert_eq!(
            streams.load(Ordering::SeqCst),
            1,
            "{surface:?} replayed the POST"
        );
        server.abort();
    }
}

#[tokio::test]
async fn checked_constructors_neither_negotiate_nor_decode_content_codings() {
    for &surface in SURFACES {
        let (peer, listener, tls) = Peer::listen(b"http/1.1").await;
        for coding in ["gzip", "br", "zstd", "deflate"] {
            let serve = async {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut conn = tls.accept(tcp).await.unwrap();
                let request = common::read_request(&mut conn).await;
                // These bytes are deliberately invalid for every codec. Any
                // decoder would replace the status body with a read failure.
                let response = common::json_response_with_headers(
                    "400 Bad Request",
                    &[("Content-Encoding", coding), ("Connection", "close")],
                    "opaque fixture",
                );
                conn.write_all(&response[0]).await.unwrap();
                conn.shutdown().await.unwrap();
                request
            };
            let (error, request) = tokio::time::timeout(Duration::from_secs(10), async {
                tokio::join!(checked_post(&peer, surface), serve)
            })
            .await
            .expect("content-coding probe did not complete");
            assert_eq!(
                request.header("accept-encoding"),
                None,
                "{surface:?} {coding}"
            );
            assert_eq!(
                error.status_body(),
                Some("opaque fixture"),
                "{surface:?} {coding}"
            );
        }
    }
}
