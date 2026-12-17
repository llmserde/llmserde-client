// Each test binary compiles this module separately, so a helper used by one of
// them is dead code in the other. The alternative is splitting the harness by
// consumer, which would duplicate the server.
#![allow(dead_code)]

//! A loopback HTTP server for the transport tests.
//!
//! The tests drive real sockets rather than a mocked `reqwest`, because what
//! they are checking *is* the socket behaviour: whether an SSE event split
//! across two packets reassembles, whether a body is read to the end, whether
//! `Retry-After` survives. A mock that returns whole responses cannot fail any
//! of those.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// What the client sent, as the server saw it.
#[derive(Debug, Clone, Default)]
pub struct CapturedRequest {
    /// The request line, e.g. `POST /v1/chat/completions HTTP/1.1`.
    pub request_line: String,
    /// Header names lowercased, values verbatim.
    pub headers: Vec<(String, String)>,
    /// The request body.
    pub body: String,
}

impl CapturedRequest {
    /// The value of one header, if present.
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The request target, e.g. `/v1/chat/completions`.
    pub fn path(&self) -> &str {
        self.request_line.split(' ').nth(1).unwrap_or_default()
    }

    /// The body parsed as JSON.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).expect("request body is JSON")
    }
}

/// A one-shot HTTP server.
pub struct TestServer {
    addr: SocketAddr,
    captured: Arc<Mutex<Option<CapturedRequest>>>,
}

impl TestServer {
    /// Serve `response_bytes` verbatim to the first request, then close.
    ///
    /// The response is written in `chunks` pieces with a pause between them, so
    /// a test can put an SSE event boundary in the middle of a packet and find
    /// out whether the frame parser survives it.
    pub async fn serve(response_bytes: Vec<Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let captured = Arc::new(Mutex::new(None));

        let sink = Arc::clone(&captured);
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");

            let request = read_request(&mut socket).await;
            *sink.lock().expect("lock") = Some(request);

            for piece in response_bytes {
                if socket.write_all(&piece).await.is_err() {
                    return;
                }
                let _ = socket.flush().await;
                // Long enough that the pieces land in separate reads on the
                // client side, which is the condition being tested.
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            let _ = socket.shutdown().await;
        });

        Self { addr, captured }
    }

    /// Accept a request and then never answer, holding the connection open.
    ///
    /// Distinct from serving an empty response: closing the socket produces a
    /// transport error, and a test for the timeout has to keep the connection
    /// alive so that the timeout is the only thing that can end the call.
    pub async fn serve_hanging() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let captured = Arc::new(Mutex::new(None));

        let sink = Arc::clone(&captured);
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let request = read_request(&mut socket).await;
            *sink.lock().expect("lock") = Some(request);
            // Hold `socket` so the connection stays open for longer than any
            // timeout under test.
            tokio::time::sleep(Duration::from_secs(30)).await;
            drop(socket);
        });

        Self { addr, captured }
    }

    /// The base URL to point a client at.
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn received_request(&self) -> bool {
        self.captured.lock().expect("lock").is_some()
    }

    /// What the client sent. Panics if no request arrived.
    pub fn captured(&self) -> CapturedRequest {
        self.captured
            .lock()
            .expect("lock")
            .clone()
            .expect("the client sent a request")
    }
}

/// Read one HTTP/1.1 request: the head, then exactly `Content-Length` bytes.
pub async fn read_request(socket: &mut (impl tokio::io::AsyncRead + Unpin)) -> CapturedRequest {
    let mut buffer = Vec::new();
    let head_end = loop {
        let mut byte = [0_u8; 1];
        let read = socket.read(&mut byte).await.expect("read");
        assert!(read != 0, "connection closed before the request head ended");
        buffer.push(byte[0]);
        if buffer.ends_with(b"\r\n\r\n") {
            break buffer.len();
        }
    };

    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default().to_owned();

    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }

    let content_length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);

    let mut body = vec![0_u8; content_length];
    if content_length > 0 {
        socket.read_exact(&mut body).await.expect("read body");
    }

    CapturedRequest {
        request_line,
        headers,
        body: String::from_utf8(body).expect("request body is UTF-8"),
    }
}

/// A complete JSON response, ready to serve as one piece.
pub fn json_response(status: &str, body: &str) -> Vec<Vec<u8>> {
    vec![format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()]
}

/// A JSON response carrying extra headers, for the ones the client reads back.
pub fn json_response_with_headers(
    status: &str,
    extra: &[(&str, &str)],
    body: &str,
) -> Vec<Vec<u8>> {
    let mut head = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\n");
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    head.push_str(body);
    vec![head.into_bytes()]
}

/// An SSE response head, followed by `pieces` written one packet at a time.
///
/// The body is delimited by the connection closing, which is what the server
/// does after the last piece.
pub fn sse_response(pieces: &[&str]) -> Vec<Vec<u8>> {
    let mut out = vec![
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n"
            .to_vec(),
    ];
    out.extend(pieces.iter().map(|piece| piece.as_bytes().to_vec()));
    out
}
