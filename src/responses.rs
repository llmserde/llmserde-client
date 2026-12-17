//! Native OpenAI Responses execution. This surface preserves ordered output
//! items and lifecycle events instead of projecting them into Chat types.

//!
//! ```no_run
//! use llmserde_client::{ResponsesClient, responses::ResponseRequest};
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let client = ResponsesClient::openai(std::env::var("OPENAI_API_KEY")?)?;
//! let mut request = ResponseRequest::new("YOUR_MODEL_ID", "Say hello.");
//! request.store = Some(false);
//! let response = client.respond(&request).await?;
//! let mut stream = client.respond_stream(&request).await?;
//! while let Some(event) = stream.recv().await {
//!     let event = event?;
//! }
//! # Ok(())
//! # }
//! ```

use std::time::Duration;

pub use llmserde_providers::responses::*;
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};

use crate::env::{env_var, timeout_from_env};
use crate::transport::{
    bearer_header, build_http_client, ensure_success, join_url, map_reqwest_error,
    read_response_body, spawn_decoded_sse_stream,
};
use crate::ClientError;

/// Configuration for `POST /responses`; the base URL includes `/v1`.
#[derive(Clone)]
pub struct ResponsesConfig {
    response_limits: crate::ResponseLimits,
    base_url: String,
    api_key: String,
    timeout: Duration,
}

impl ResponsesConfig {
    /// Non-credential settings for offline inspection.
    pub fn configuration(&self) -> crate::ClientConfiguration {
        crate::ClientConfiguration {
            base_url: self.base_url.clone(),
            credential_present: !self.api_key.is_empty(),
            timeout_secs: self.timeout.as_secs_f64(),
            success_body_bytes: self.response_limits.success_bytes,
            error_body_bytes: self.response_limits.error_bytes,
        }
    }

    /// Configure separate success and error response caps.
    #[must_use]
    pub fn with_response_limits(mut self, limits: crate::ResponseLimits) -> Self {
        self.response_limits = limits;
        self
    }

    /// Configure OpenAI's endpoint with a bearer credential.
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            response_limits: crate::ResponseLimits::default(),
            base_url: "https://api.openai.com/v1".into(),
            api_key: api_key.into(),
            timeout: crate::chat_completions::DEFAULT_TIMEOUT,
        }
    }

    /// Override the endpoint root, retaining any gateway path prefix.
    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// Override the timeout for the entire HTTP interaction.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

/// A bounded stream of native events. A premature EOF is a stream error.
pub type ResponseStream = tokio::sync::mpsc::Receiver<Result<ResponseStreamEvent, ClientError>>;

/// Executes the Responses protocol. Does not implement the Chat-only
/// [`ProviderClient`](crate::ProviderClient) trait.
#[derive(Clone)]
pub struct ResponsesClient {
    response_limits: crate::ResponseLimits,
    http: reqwest::Client,
    url: reqwest::Url,
    headers: HeaderMap,
    binding: Option<crate::WireBinding>,
}

impl ResponsesClient {
    /// Resolve the endpoint and validate credentials before the first call.
    pub fn new(config: ResponsesConfig) -> Result<Self, ClientError> {
        Self::from_config(config, None)
    }

    /// Bind every Responses call to the configured endpoint, model and controls.
    pub fn new_checked(
        config: ResponsesConfig,
        binding: crate::WireBinding,
    ) -> Result<Self, ClientError> {
        binding.check_endpoint(&config.base_url, "/responses")?;
        Self::from_config(config, Some(binding))
    }

    fn from_config(
        config: ResponsesConfig,
        binding: Option<crate::WireBinding>,
    ) -> Result<Self, ClientError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            AUTHORIZATION,
            bearer_header(&config.api_key, binding.is_some())?,
        );
        Ok(Self {
            response_limits: config.response_limits,
            http: build_http_client(config.timeout, binding.is_some())?,
            binding,
            url: join_url(&config.base_url, "/responses")?,
            headers,
        })
    }

    /// Configure OpenAI's endpoint with a key.
    pub fn openai(api_key: impl Into<String>) -> Result<Self, ClientError> {
        Self::new(ResponsesConfig::new(api_key))
    }

    /// Read the same key, base URL and timeout variables as the OpenAI Chat
    /// client. Returns `None` when no key is configured.
    pub fn from_env() -> Result<Option<Self>, ClientError> {
        let Some(key) = env_var("LLMSERDE_OPENAI_API_KEY").or_else(|| env_var("OPENAI_API_KEY"))
        else {
            return Ok(None);
        };
        let mut config = ResponsesConfig::new(key);
        if let Some(url) =
            env_var("LLMSERDE_OPENAI_BASE_URL").or_else(|| env_var("OPENAI_BASE_URL"))
        {
            config = config.with_base_url(url);
        }
        if let Some(timeout) = timeout_from_env("LLMSERDE_OPENAI_TIMEOUT_SECS") {
            config = config.with_timeout(timeout);
        }
        Self::new(config).map(Some)
    }

    async fn send(
        &self,
        request: &ResponseRequest,
        streaming: bool,
    ) -> Result<reqwest::Response, ClientError> {
        let mut request = request.clone();
        request.stream = Some(streaming);
        let post = self
            .http
            .post(self.url.clone())
            .headers(self.headers.clone());
        let post = if let Some(binding) = &self.binding {
            let bytes = binding
                .surface
                .checked_response_body(request, binding.controls, Some(&binding.model))
                .map_err(|_| ClientError::PolicyRefused)?;
            post.body(bytes)
        } else {
            // Legacy passthrough gives the method's stream mode precedence.
            request.extra.remove("stream");
            post.json(&request)
        };
        let response = post.send().await.map_err(map_reqwest_error)?;
        ensure_success(response, self.response_limits).await
    }

    /// Execute one request, preserving status, output items and unknown fields.
    /// A failed or incomplete provider response remains a native response.
    pub async fn respond(&self, request: &ResponseRequest) -> Result<Response, ClientError> {
        let body = read_response_body(
            self.send(request, false).await?,
            self.response_limits.success_bytes,
        )
        .await?;
        serde_json::from_slice(&body)
            .map_err(|error| ClientError::response_decode(error, self.binding.is_some()))
    }

    /// Stream native events. Provider terminal events (including `error`) are
    /// delivered intact, then the stream closes. Dropping the receiver cancels
    /// the transfer; ending without a terminal event reports truncation.
    pub async fn respond_stream(
        &self,
        request: &ResponseRequest,
    ) -> Result<ResponseStream, ClientError> {
        let response = self.send(request, true).await?;
        let protected = self.binding.is_some();
        Ok(spawn_decoded_sse_stream(response, move |data, _, eof| {
            if eof {
                return Ok((None, false));
            }
            let event: ResponseStreamEvent = serde_json::from_str(data)
                .map_err(|error| ClientError::stream_decode(error, protected))?;
            let done = event.is_terminal();
            Ok((Some(event), done))
        }))
    }
}

#[cfg(all(test, feature = "openai-responses"))]
#[path = "../tests/checked/responses.rs"]
mod checked_tests;
