//! The plumbing every provider client shares: URL assembly, header assembly,
//! status handling, and the SSE pump.
//!
//! Nothing here is provider-specific. What varies between providers -- where
//! the model name goes, which header carries the key, what an event means --
//! is either declared by `llmserde-providers` through
//! [`ProviderMeta`](llmserde_providers::ProviderMeta) or lives in the
//! per-provider module.

use std::time::Duration;

use futures_util::StreamExt;
use llmserde::{SseEventAssembler, SseFrameParser};
use llmserde_providers::stream::{GenericStreamDecoder, StreamDecoder};
use llmserde_providers::types::ChatStreamChunk;
use llmserde_providers::FromProviderStreamEvent;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RETRY_AFTER};

use crate::error::ClientError;

/// A stream of canonical chunks, in arrival order.
///
/// The channel closes when the provider's stream ends, when the decoder reports
/// the terminator, or after the first error -- an errored stream has no
/// meaningful continuation, so the pump stops rather than emitting chunks
/// decoded from a body it has already lost track of.
pub type ChatStream = tokio::sync::mpsc::Receiver<Result<ChatStreamChunk, ClientError>>;

/// How many chunks may sit between the pump and the consumer.
///
/// Bounded on purpose: an unbounded channel turns a consumer that reads slower
/// than the model generates into unbounded memory growth, and backpressure onto
/// the socket is the correct response to that.
const STREAM_CHANNEL_CAPACITY: usize = 32;

/// Buffer limits for HTTP success and error responses.
#[derive(Debug, Clone, Copy)]
pub struct ResponseLimits {
    /// Maximum success body bytes before decoding. Default: 16 MiB.
    pub success_bytes: usize,
    /// Maximum captured error body bytes. Default: 64 KiB.
    pub error_bytes: usize,
}

impl Default for ResponseLimits {
    fn default() -> Self {
        Self {
            success_bytes: 16 * 1024 * 1024,
            error_bytes: 64 * 1024,
        }
    }
}

/// Validate an HTTP(S) endpoint root without resolving DNS or sending a request.
/// Query, fragment, user-info and control characters are refused. Diagnostics
/// intentionally omit the supplied URL because it may contain credentials.
pub fn validate_base_url(base: &str) -> Result<(), ClientError> {
    let invalid = || {
        ClientError::Config("endpoint must be an absolute HTTP(S) URL without user-info, query, fragment or whitespace".into())
    };
    if base.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid());
    }
    let url = reqwest::Url::parse(base).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || base
            .split("://")
            .nth(1)
            .is_some_and(|s| s.split('/').next().unwrap_or("").contains('@'))
    {
        return Err(invalid());
    }
    Ok(())
}

/// Join a base URL and a path with exactly one separating slash.
pub(crate) fn join_url(base: &str, path: &str) -> Result<reqwest::Url, ClientError> {
    validate_base_url(base)?;
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    let url = format!("{}{}", base.trim_end_matches('/'), path);
    reqwest::Url::parse(&url)
        .map_err(|error| ClientError::Config(format!("invalid endpoint URL: {error}")))
}

/// Append caller-supplied static headers to `headers`.
pub(crate) fn extend_headers<'a>(
    headers: &mut HeaderMap,
    extra: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<(), ClientError> {
    for (name, value) in extra {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|error| {
            ClientError::Config(format!("invalid header name `{name}`: {error}"))
        })?;
        let mut value = HeaderValue::from_str(value).map_err(|error| {
            ClientError::Config(format!("invalid header value for `{name}`: {error}"))
        })?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    Ok(())
}

/// Build a header value that carries a credential.
///
/// The error deliberately does not quote the offending value: a malformed key
/// is still a key, and the family's own logs are not a safe place to put one.
pub(crate) fn secret_header_value(header: &str, secret: &str) -> Result<HeaderValue, ClientError> {
    let mut value = HeaderValue::from_str(secret)
        .map_err(|_| ClientError::Config(format!("`{header}` cannot carry this API key: it has characters that are not valid in an HTTP header")))?;
    value.set_sensitive(true);
    Ok(value)
}

/// Bearer credentials on checked routes must be a single token (RFC 6750 §2.1).
pub(crate) fn bearer_header(key: &str, protected: bool) -> Result<HeaderValue, ClientError> {
    if protected {
        let token = key.trim_end_matches('=');
        if token.is_empty()
            || !token.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
            })
        {
            return Err(ClientError::PolicyRefused);
        }
    }
    secret_header_value("authorization", &format!("Bearer {key}"))
}

/// Build the shared HTTP transport for one request.
pub(crate) fn build_http_client(
    timeout: Duration,
    protected: bool,
) -> Result<reqwest::Client, ClientError> {
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout);
    #[cfg(all(test, any(feature = "openai", feature = "openai-responses")))]
    let builder = crate::checked_receiver::route_to_loopback(builder);
    let builder = if protected {
        // Cargo can unify proxy or compression features from other consumers.
        // Host-owned retries must re-enter the wrapper.
        builder
            .no_proxy()
            .no_gzip()
            .no_brotli()
            .no_zstd()
            .no_deflate()
            .retry(reqwest::retry::never())
    } else {
        builder
    };
    builder.build().map_err(map_reqwest_error)
}

impl crate::WireBinding {
    pub(crate) fn check_endpoint(&self, base: &str, path: &str) -> Result<(), ClientError> {
        use crate::wire_controls::WireSurface;
        // Compare the configured root and route before URL parsing can normalize
        // userinfo, dot segments, backslashes, or an explicit alternate port.
        let surface = match (base.strip_suffix('/').unwrap_or(base), path) {
            ("https://api.openai.com/v1", "/chat/completions") => WireSurface::OpenAiChat,
            ("https://api.openai.com/v1", "/responses") => WireSurface::OpenAiResponses,
            ("https://openrouter.ai/api/v1", "/chat/completions") => WireSurface::OpenRouterChat,
            _ => return Err(ClientError::PolicyRefused),
        };
        if self.surface != surface {
            return Err(ClientError::PolicyRefused);
        }
        Ok(())
    }
}

/// Classify a reqwest failure.
pub(crate) fn map_reqwest_error(error: reqwest::Error) -> ClientError {
    if error.is_timeout() {
        ClientError::Timeout
    } else {
        ClientError::Http(error.without_url().to_string())
    }
}

/// Pass a successful response through; turn anything else into
/// [`ClientError::Status`], body and `Retry-After` included.
pub(crate) async fn ensure_success(
    response: reqwest::Response,
    limits: ResponseLimits,
) -> Result<reqwest::Response, ClientError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }

    let retry_after = parse_retry_after(response.headers());
    // A body that cannot be read is not a reason to lose the status: the status
    // alone is often the whole diagnosis (401, 404), so an unreadable body
    // is marked unavailable rather than replacing the status error.
    let body = match read_response_body(response, limits.error_bytes).await {
        Ok(body) => String::from_utf8_lossy(&body).into_owned(),
        Err(error) => format!("[response body unavailable: {error}]"),
    };
    Err(ClientError::Status {
        status: status.as_u16(),
        body: body.into(),
        retry_after,
    })
}

/// Enforce the cap while reading, even without a trustworthy Content-Length.
pub(crate) async fn read_response_body(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, ClientError> {
    let too_large = || ClientError::Conversion(format!("response body exceeds {limit} bytes"));
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(map_reqwest_error)? {
        if chunk.len() > limit - body.len() {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Read `Retry-After`, which RFC 9110 allows to be either a delay in seconds or
/// an HTTP date.
///
/// Only the delay form is read. The date form needs a clock and a date parser
/// to compare against, and reporting `None` -- "the provider did not tell us a
/// wait we can use" -- is honest, where a wrong number would send a caller's
/// backoff off in a direction nothing corrects.
///
/// **This is a contract, not a gap to be filled in later.** `None` means "no
/// provider hint", and a caller is entitled to answer it with its own bounded
/// backoff. Parsing the date form would replace that with a number derived
/// from a clock this crate does not own and cannot check against the
/// provider's -- a value nobody stands behind, arriving where the caller had a
/// policy it chose. If the date form is ever supported, it belongs in a
/// separate accessor that says where its number came from, so a caller can
/// keep distinguishing "the provider said 30s" from "we inferred 30s".
fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

/// Decode an SSE response body with provider `P`'s stream adapter and forward
/// canonical chunks over a bounded channel.
///
/// This is the transport half of streaming and the only place it lives: the
/// reqwest byte stream, SSE frame parsing and assembly from `llmserde`, and the
/// send loop. Everything that knows what an event *means* is in
/// `llmserde-providers`, reached through the `P` marker, which is why one loop
/// serves OpenAI, Anthropic and Gemini alike.
///
/// Events that decode to no canonical content -- OpenAI's `[DONE]`, an
/// Anthropic `ping` -- are consumed here and not forwarded. They carry nothing
/// a caller of a canonical stream can act on.
pub(crate) fn spawn_sse_stream<P>(response: reqwest::Response, protected: bool) -> ChatStream
where
    P: FromProviderStreamEvent + Send + 'static,
{
    let mut decoder = GenericStreamDecoder::<P>::new();
    spawn_decoded_sse_stream(response, move |data, event_type, eof| {
        if eof {
            return Ok((None, decoder.is_complete()));
        }
        let chunk = decoder
            .decode_data(data, event_type)
            .map_err(|error| ClientError::stream_decode(error, protected))?;
        Ok((chunk, decoder.is_done()))
    })
}

/// Shared framing and backpressure for Chat and native Responses events.
pub(crate) fn spawn_decoded_sse_stream<T, F>(
    response: reqwest::Response,
    mut decode: F,
) -> tokio::sync::mpsc::Receiver<Result<T, ClientError>>
where
    T: Send + 'static,
    F: FnMut(&str, Option<&str>, bool) -> Result<(Option<T>, bool), ClientError> + Send + 'static,
{
    let (tx, rx) = tokio::sync::mpsc::channel(STREAM_CHANNEL_CAPACITY);

    tokio::spawn(async move {
        let mut body = response.bytes_stream();
        let mut parser = SseFrameParser::new();
        let mut assembler = SseEventAssembler::new();

        loop {
            let next = tokio::select! {
                () = tx.closed() => return,
                next = body.next() => next,
            };
            let eof = next.is_none();
            if eof {
                parser.end_of_stream();
            }
            let bytes = match next {
                Some(Ok(bytes)) => bytes,
                Some(Err(error)) => {
                    let _ = tx.send(Err(map_reqwest_error(error))).await;
                    return;
                }
                None => Default::default(),
            };

            if let Err(error) = parser.push_bytes(&bytes) {
                let _ = tx
                    .send(Err(ClientError::Stream(format!(
                        "invalid SSE input: {error}"
                    ))))
                    .await;
                return;
            }

            // `drain_fields` takes a synchronous callback, so the decoded
            // events are collected first and sent afterwards -- awaiting inside
            // the callback is not possible, and buffering one network read's
            // worth of events is bounded by the frame parser's own limits.
            let mut decoded = Vec::new();
            let mut overflow = false;
            parser.drain_fields(|field| {
                if overflow {
                    return;
                }
                let event = assembler.feed_and_take(field);
                if assembler.overflowed() {
                    overflow = true;
                    decoded.push(Err(ClientError::Stream(
                        "SSE event exceeds the assembly limit".into(),
                    )));
                } else if let Some(event) = event {
                    decoded.push(decode(&event.data, event.event_type.as_deref(), false));
                }
            });

            for outcome in decoded {
                let (chunk, done) = match outcome {
                    Ok(decoded) => decoded,
                    Err(error) => {
                        let _ = tx.send(Err(error)).await;
                        return;
                    }
                };
                if let Some(chunk) = chunk {
                    if tx.send(Ok(chunk)).await.is_err() {
                        return;
                    }
                }
                if done {
                    return;
                }
            }
            if eof {
                let complete = !parser.has_pending_utf8()
                    && parser.is_empty()
                    && !assembler.has_pending_event();
                let outcome = decode("", None, true);
                match outcome {
                    Ok((_, true)) if complete => {}
                    Err(error) => {
                        let _ = tx.send(Err(error)).await;
                    }
                    _ => {
                        let _ = tx
                            .send(Err(ClientError::Stream(
                                "stream ended before complete framing and provider terminal state"
                                    .into(),
                            )))
                            .await;
                    }
                }
                return;
            }
        }
    });

    rx
}

/// Native record transport: LF or CRLF, no unterminated final record.
/// The limit applies to each record (including CR, excluding LF). UTF-8 is
/// decoded only after framing, so arbitrary network splits are equivalent.
#[cfg(feature = "ollama")]
pub(crate) fn spawn_ndjson_stream<F>(
    response: reqwest::Response,
    limit: usize,
    mut decode: F,
) -> ChatStream
where
    F: FnMut(&str) -> Result<(Option<ChatStreamChunk>, bool), ClientError> + Send + 'static,
{
    let (tx, rx) = tokio::sync::mpsc::channel(STREAM_CHANNEL_CAPACITY);
    tokio::spawn(async move {
        let result: Result<(), ClientError> = async {
            let mut body = response.bytes_stream();
            let mut record = Vec::new();
            loop {
                let next = tokio::select! {
                    () = tx.closed() => return Ok(()),
                    next = body.next() => next,
                };
                let Some(next) = next else {
                    return Err(ClientError::Stream(
                        "NDJSON ended before complete record and done: true".into(),
                    ));
                };
                let bytes = next.map_err(map_reqwest_error)?;
                // At most one record plus the current network chunk is buffered;
                // await each send instead of collecting a network chunk's events.
                for part in bytes.split_inclusive(|b| *b == b'\n') {
                    let newline = part.last() == Some(&b'\n');
                    let data = if newline {
                        &part[..part.len() - 1]
                    } else {
                        part
                    };
                    if data.len() > limit.saturating_sub(record.len()) {
                        return Err(ClientError::Stream(format!(
                            "NDJSON record exceeds {limit} bytes"
                        )));
                    }
                    record.extend_from_slice(data);
                    if !newline {
                        continue;
                    }
                    let text = std::str::from_utf8(&record)
                        .map_err(|_| ClientError::Stream("invalid NDJSON UTF-8".into()))?;
                    let text = text.strip_suffix('\r').unwrap_or(text);
                    if text.is_empty() {
                        return Err(ClientError::Stream("empty NDJSON record".into()));
                    }
                    let (chunk, done) = decode(text)?;
                    if let Some(chunk) = chunk {
                        if tx.send(Ok(chunk)).await.is_err() {
                            return Ok(());
                        }
                    }
                    if done {
                        return Ok(());
                    }
                    record.clear();
                }
            }
        }
        .await;
        if let Err(error) = result {
            let _ = tx.send(Err(error)).await;
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_url_inserts_exactly_one_slash() {
        for (base, path) in [
            ("https://api.example.com", "/v1/messages"),
            ("https://api.example.com", "v1/messages"),
            ("https://api.example.com/", "/v1/messages"),
            ("https://api.example.com/", "v1/messages"),
        ] {
            let url = join_url(base, path).expect("joins");
            assert_eq!(url.as_str(), "https://api.example.com/v1/messages");
        }
    }

    #[test]
    fn join_url_keeps_a_base_path_prefix() {
        // Gateways are routinely mounted under a prefix, and dropping it would
        // send every request to the wrong place with no visible error.
        let url = join_url("https://gw.internal/anthropic", "/v1/messages").expect("joins");
        assert_eq!(url.as_str(), "https://gw.internal/anthropic/v1/messages");
    }

    #[test]
    fn join_url_rejects_an_unparseable_base() {
        let error = join_url("not a url", "/v1/messages").expect_err("rejected");
        assert!(matches!(error, ClientError::Config(_)));
    }

    #[test]
    fn retry_after_reads_the_delay_form() {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static("30"));
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(30)));
    }

    #[test]
    fn retry_after_declines_the_date_form_rather_than_guessing() {
        // Deliberate, and depended on downstream: `None` is the signal that
        // lets a consumer apply its own bounded backoff instead of a number
        // this crate inferred from a clock it cannot verify. Do not "fix" this
        // by adding a date parser -- see `parse_retry_after`.
        let mut headers = HeaderMap::new();
        headers.insert(
            RETRY_AFTER,
            HeaderValue::from_static("Wed, 21 Oct 2026 07:28:00 GMT"),
        );
        assert_eq!(parse_retry_after(&headers), None);
    }

    #[test]
    fn retry_after_is_absent_when_unset() {
        assert_eq!(parse_retry_after(&HeaderMap::new()), None);
    }

    #[test]
    fn api_keys_are_marked_sensitive() {
        let value = secret_header_value("x-api-key", "sk-secret").expect("valid");
        assert!(
            value.is_sensitive(),
            "a credential header must be opted out of proxy and log capture"
        );
    }

    #[test]
    fn a_key_with_a_newline_is_rejected_without_quoting_it() {
        let error = secret_header_value("x-api-key", "sk-secret\nInjected: yes")
            .expect_err("header injection rejected");
        let ClientError::Config(message) = error else {
            panic!("expected a config error");
        };
        assert!(
            !message.contains("sk-secret"),
            "the key must not be echoed into an error message: {message}"
        );
    }

    #[test]
    fn extend_headers_rejects_a_malformed_name() {
        let mut headers = HeaderMap::new();
        let error = extend_headers(&mut headers, [("not a header", "v")]).expect_err("rejected");
        assert!(matches!(error, ClientError::Config(_)));
    }
}
