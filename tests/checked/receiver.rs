use std::net::SocketAddr;
use std::process::Command;
use std::sync::{Arc, Mutex};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio_rustls::rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    ServerConfig,
};
use tokio_rustls::TlsAcceptor;

#[path = "../common/mod.rs"]
mod common;
use common::CapturedRequest;

#[path = "transport.rs"]
mod transport_tests;

struct Loopback(SocketAddr);

impl Resolve for Loopback {
    fn resolve(&self, _: Name) -> Resolving {
        let addrs: Addrs = Box::new(std::iter::once(self.0));
        Box::pin(std::future::ready(Ok(addrs)))
    }
}

#[derive(Clone)]
pub(crate) struct Peer {
    addr: SocketAddr,
    cert: reqwest::Certificate,
}

tokio::task_local! {
    static PEER: Peer;
}

// Only DNS and the test trust root change. The public constructor still builds
// and owns the transport, including proxy, retry and content-coding policies.
pub(crate) fn route_to_loopback(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    match PEER.try_with(Clone::clone) {
        Ok(peer) => builder
            .dns_resolver(Arc::new(Loopback(peer.addr)))
            .tls_built_in_root_certs(false)
            .add_root_certificate(peer.cert),
        Err(_) => builder,
    }
}

impl Peer {
    async fn listen(alpn: &[u8]) -> (Self, TcpListener, TlsAcceptor) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Create a one-test identity in memory. Both ends authenticate the real
        // URL hostname while every DNS lookup resolves to this socket.
        let pem = Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:P-256",
                "-nodes",
                "-keyout",
                "-",
                "-out",
                "-",
                "-days",
                "1",
                "-subj",
                "/CN=fixture",
                "-addext",
                "subjectAltName=DNS:api.openai.com,DNS:openrouter.ai",
                "-addext",
                "basicConstraints=critical,CA:FALSE",
            ])
            .output()
            .expect("OpenSSL for the ephemeral loopback TLS fixture");
        assert!(pem.status.success());
        let cert = CertificateDer::from_pem_slice(&pem.stdout).unwrap();
        let peer = Self {
            addr,
            cert: reqwest::Certificate::from_der(cert.as_ref()).unwrap(),
        };
        let mut tls = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert],
                PrivateKeyDer::from_pem_slice(&pem.stdout).unwrap(),
            )
            .unwrap();
        tls.alpn_protocols.push(alpn.to_vec());
        (peer, listener, TlsAcceptor::from(Arc::new(tls)))
    }

    pub fn construct<T>(&self, new_client: impl FnOnce() -> T) -> T {
        PEER.sync_scope(self.clone(), new_client)
    }
}

pub(crate) struct Receiver {
    pub peer: Peer,
    seen: Arc<Mutex<Vec<CapturedRequest>>>,
}

impl Receiver {
    pub async fn start(success: &'static str, stream_event: &'static str) -> Self {
        let (peer, listener, acceptor) = Peer::listen(b"http/1.1").await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut tls = acceptor.accept(tcp).await.unwrap();
                let request = common::read_request(&mut tls).await;
                let count = {
                    let mut captured = captured.lock().unwrap();
                    captured.push(request);
                    captured.len()
                };
                let (status, body) = match count {
                    1 => ("503 Service Unavailable", "PRIVATE_STATUS_FIXTURE"),
                    2 => ("200 OK", success),
                    _ => ("200 OK", stream_event),
                };
                let response =
                    common::json_response_with_headers(status, &[("Connection", "close")], body);
                tls.write_all(&response[0]).await.unwrap();
                tls.shutdown().await.unwrap();
            }
        });
        Self { peer, seen }
    }

    pub fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    pub fn assert_wire(&self, host: &str, path: &str, bodies: &[&[u8]]) {
        let seen = self.seen.lock().unwrap();
        assert_eq!(seen.len(), bodies.len());
        for (request, expected) in seen.iter().zip(bodies) {
            assert_eq!(request.request_line, format!("POST {path} HTTP/1.1"));
            assert_eq!(request.body.as_bytes(), *expected);
            let mut headers = request.headers.clone();
            headers.sort();
            assert_eq!(
                headers,
                vec![
                    ("accept".into(), "*/*".into()),
                    ("authorization".into(), "Bearer fixture".into()),
                    ("content-length".into(), expected.len().to_string()),
                    ("content-type".into(), "application/json".into()),
                    ("host".into(), host.into()),
                ]
            );
        }
    }
}
