//! The one error type this crate returns.

use std::time::Duration;

/// A captured HTTP error body. Its debug representation omits the contents.
/// Read the diagnostic explicitly through [`ClientError::status_body`].
pub struct StatusBody(String);

impl std::fmt::Debug for StatusBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl From<String> for StatusBody {
    fn from(body: String) -> Self {
        Self(body)
    }
}

impl From<&str> for StatusBody {
    fn from(body: &str) -> Self {
        Self(body.to_owned())
    }
}

/// A failure executing a chat request against a provider.
///
/// The variants divide by *who* has to do something about it: [`Config`] and
/// [`Conversion`] are the caller's program being wrong and will fail again
/// identically, [`Http`] and [`Timeout`] concern transport, [`Stream`] includes
/// framing, bounds and provider decoding, and
/// [`Status`] is the provider answering.
///
/// [`Config`]: ClientError::Config
/// [`Conversion`]: ClientError::Conversion
/// [`Http`]: ClientError::Http
/// [`Timeout`]: ClientError::Timeout
/// [`Stream`]: ClientError::Stream
/// [`Status`]: ClientError::Status
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ClientError {
    /// The deployment host or checked wire path refused this attempt before sending.
    #[error("model dispatch refused by policy")]
    PolicyRefused,

    /// The client was configured with something unusable: an unparseable base
    /// URL, a header name or API key that cannot go in an HTTP header, a
    /// request missing a field the endpoint encodes in its path.
    #[error("client configuration error: {0}")]
    Config(String),

    /// The request never completed: DNS, TLS, a refused connection, a socket
    /// that died mid-body.
    #[error("http error: {0}")]
    Http(String),

    /// The provider answered with a non-success status.
    #[error("provider error (status {status})")]
    Status {
        /// The HTTP status code.
        status: u16,
        /// The response body, verbatim when readable and within the configured error-body limit.
        /// Otherwise an explicit body-unavailable marker. Providers put the actionable part of a
        /// failure here -- which parameter was rejected, which quota ran out --
        /// and a summary would throw exactly that away.
        body: StatusBody,
        /// The `Retry-After` header, parsed, when the provider sent one.
        ///
        /// Reported rather than acted on. Waiting is a policy decision that
        /// belongs to the caller; what belongs here is the fact that the
        /// provider stated a wait, because a caller that has to guess one will
        /// guess it wrong against a rate limit.
        retry_after: Option<Duration>,
    },

    /// The canonical request could not be expressed in the provider's shape, or
    /// the provider's answer could not be read back into the canonical shape.
    #[error("conversion error: {0}")]
    Conversion(String),

    /// The response stream broke: invalid UTF-8, a frame the provider's decoder
    /// rejected, a body that ended mid-event.
    #[error("stream error: {0}")]
    Stream(String),

    /// The request exceeded the configured timeout.
    #[error("request timed out")]
    Timeout,
}

impl ClientError {
    pub(crate) fn response_decode(error: impl std::fmt::Display, protected: bool) -> Self {
        Self::Conversion(if protected {
            "provider response refused".into()
        } else {
            error.to_string()
        })
    }

    pub(crate) fn stream_decode(error: impl std::fmt::Display, protected: bool) -> Self {
        Self::Stream(if protected {
            "provider event refused".into()
        } else {
            error.to_string()
        })
    }

    /// Whether the same request could plausibly succeed if sent again.
    ///
    /// This classifies; it does not retry. How many times, how long to wait and
    /// whether the operation is safe to repeat at all are the caller's to
    /// decide -- this crate executes one interaction and reports what happened
    /// to it.
    ///
    /// Transport failures, timeouts, broken streams, 429 and 5xx are marked
    /// retryable. This is a coarse hint: Stream also includes deterministic
    /// size/framing refusals, so true does not establish transience.
    /// Configuration and conversion errors are the program, and a
    /// 4xx other than 429 is the request: repeating either just spends the
    /// quota again.
    #[must_use]
    pub fn should_retry(&self) -> bool {
        match self {
            Self::Http(_) | Self::Stream(_) | Self::Timeout => true,
            Self::Status { status, .. } => *status == 429 || *status >= 500,
            Self::Config(_) | Self::Conversion(_) | Self::PolicyRefused => false,
        }
    }

    /// How long the provider asked the caller to wait, when it said so.
    ///
    /// Only ever `Some` on a [`ClientError::Status`] carrying a `Retry-After`.
    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Status { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// Read the bounded HTTP error body or its unavailable marker.
    /// It may contain private request or response content.
    #[must_use]
    pub fn status_body(&self) -> Option<&str> {
        match self {
            Self::Status { body, .. } => Some(&body.0),
            _ => None,
        }
    }

    /// The HTTP status, when the failure was one.
    #[must_use]
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Status { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl From<llmserde_providers::ConvertError> for ClientError {
    fn from(error: llmserde_providers::ConvertError) -> Self {
        Self::Conversion(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(status: u16) -> ClientError {
        ClientError::Status {
            status,
            body: String::new().into(),
            retry_after: None,
        }
    }

    #[test]
    fn transient_failures_are_retryable() {
        assert!(ClientError::Http("connection reset".into()).should_retry());
        assert!(ClientError::Stream("truncated event".into()).should_retry());
        assert!(ClientError::Timeout.should_retry());
        assert!(status(429).should_retry());
        assert!(status(500).should_retry());
        assert!(status(503).should_retry());
    }

    #[test]
    fn caller_errors_are_not_retryable() {
        assert!(!ClientError::Config("bad url".into()).should_retry());
        assert!(!ClientError::Conversion("no such field".into()).should_retry());
        assert!(!status(400).should_retry());
        assert!(!status(401).should_retry());
        // 404 is the caller pointing at an endpoint that is not there. Retrying
        // it is the loop that hides a typo'd base URL behind a timeout.
        assert!(!status(404).should_retry());
    }

    #[test]
    fn retry_after_is_reported_only_where_a_provider_can_state_it() {
        let stated = ClientError::Status {
            status: 429,
            body: String::new().into(),
            retry_after: Some(Duration::from_secs(30)),
        };
        assert_eq!(stated.retry_after(), Some(Duration::from_secs(30)));
        assert_eq!(stated.status(), Some(429));

        assert_eq!(ClientError::Timeout.retry_after(), None);
        assert_eq!(ClientError::Timeout.status(), None);
    }
}
