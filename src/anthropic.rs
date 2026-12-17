//! Anthropic's Messages API.
//!
//! Not a [`ChatCompletionsClient`](crate::ChatCompletionsClient) because the
//! credential goes in `x-api-key` rather than `Authorization: Bearer`. The
//! bodies, the events and the version header all come from the
//! `llmserde-providers` adapter.

use std::time::Duration;

use async_trait::async_trait;
use llmserde_providers::providers::anthropic::Anthropic;
use llmserde_providers::types::{ChatRequest, ChatResponse};
use llmserde_providers::{IntoProviderRequest, ProviderMeta};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};

use crate::chat_completions::{decode_response, DEFAULT_TIMEOUT};
use crate::client::{with_stream_flag, ProviderClient};
use crate::env::env_var;
use crate::error::ClientError;
use crate::transport::{
    build_http_client, ensure_success, extend_headers, join_url, map_reqwest_error,
    read_response_body, secret_header_value, spawn_sse_stream, ChatStream,
};

/// The header Anthropic authenticates with.
const API_KEY_HEADER: &str = "x-api-key";

/// Configuration for [`AnthropicClient`].
#[derive(Clone)]
pub struct AnthropicConfig {
    /// HTTP response buffering limits.
    pub response_limits: crate::ResponseLimits,
    /// The endpoint root. The `/v1/messages` path comes from the adapter.
    pub base_url: String,
    /// The `x-api-key` credential.
    pub api_key: Option<String>,
    /// How long a single request may take.
    pub timeout: Duration,
    /// The name this client reports for itself.
    pub name: String,
}

impl std::fmt::Debug for AnthropicConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Caller-provided URLs, names and extra headers may also contain secrets.
        f.debug_struct("AnthropicConfig")
            .field("timeout", &self.timeout)
            .field("credentials", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl Default for AnthropicConfig {
    fn default() -> Self {
        Self {
            response_limits: crate::ResponseLimits::default(),
            base_url: Anthropic::default_base_url().to_owned(),
            api_key: None,
            timeout: DEFAULT_TIMEOUT,
            name: "anthropic".to_owned(),
        }
    }
}

impl AnthropicConfig {
    /// Configure separate success and error body caps.
    #[must_use]
    pub fn with_response_limits(mut self, limits: crate::ResponseLimits) -> Self {
        self.response_limits = limits;
        self
    }

    /// Configure with an API key and Anthropic's own endpoint.
    #[must_use]
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: Some(api_key.into()),
            ..Self::default()
        }
    }

    /// Set the API key.
    #[must_use]
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    /// Point the client at a proxy or gateway.
    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// Override the request timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Override the name this client reports.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Read configuration from the environment.
    ///
    /// - key: `LLMSERDE_ANTHROPIC_API_KEY`, else `ANTHROPIC_API_KEY`
    /// - base URL: `LLMSERDE_ANTHROPIC_BASE_URL`, else `ANTHROPIC_BASE_URL`
    /// - timeout: `LLMSERDE_ANTHROPIC_TIMEOUT_SECS`
    ///
    /// `None` when no key is set, which is the signal that this provider was
    /// not configured at all -- distinct from configured wrongly.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let api_key =
            env_var("LLMSERDE_ANTHROPIC_API_KEY").or_else(|| env_var("ANTHROPIC_API_KEY"))?;
        let mut config = Self::new(api_key);
        if let Some(base_url) =
            env_var("LLMSERDE_ANTHROPIC_BASE_URL").or_else(|| env_var("ANTHROPIC_BASE_URL"))
        {
            config.base_url = base_url;
        }
        if let Some(timeout) = crate::env::timeout_from_env("LLMSERDE_ANTHROPIC_TIMEOUT_SECS") {
            config.timeout = timeout;
        }
        Some(config)
    }
}

/// A client for Anthropic's Messages API.
#[derive(Clone)]
pub struct AnthropicClient {
    http: reqwest::Client,
    config: AnthropicConfig,
    chat_url: reqwest::Url,
    headers: HeaderMap,
}

impl std::fmt::Debug for AnthropicClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Endpoint userinfo, paths and query parameters may contain credentials.
        // Include only the configuration's deliberately redacted representation.
        f.debug_struct("AnthropicClient")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl AnthropicClient {
    /// Build a client from an explicit configuration.
    pub fn new(config: AnthropicConfig) -> Result<Self, ClientError> {
        let chat_url = join_url(&config.base_url, Anthropic::chat_completions_path())?;

        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static(Anthropic::content_type()),
        );
        if let Some(api_key) = &config.api_key {
            headers.insert(
                HeaderName::from_static(API_KEY_HEADER),
                secret_header_value(API_KEY_HEADER, api_key)?,
            );
        }
        // `anthropic-version`, and whatever else the adapter declares it needs.
        // Sourcing it from the adapter is what keeps the pinned API version in
        // the crate that models the API rather than in the crate that calls it.
        extend_headers(&mut headers, Anthropic::extra_headers())?;

        Ok(Self {
            http: build_http_client(config.timeout, false)?,
            config,
            chat_url,
            headers,
        })
    }

    /// Build a client from the environment, if it is configured there.
    ///
    /// See [`AnthropicConfig::from_env`] for the variables read.
    pub fn from_env() -> Result<Option<Self>, ClientError> {
        AnthropicConfig::from_env().map(Self::new).transpose()
    }

    /// The resolved messages URL.
    #[must_use]
    pub fn chat_url(&self) -> &reqwest::Url {
        &self.chat_url
    }

    async fn send(
        &self,
        request: &ChatRequest,
        streaming: bool,
    ) -> Result<reqwest::Response, ClientError> {
        let native = Anthropic::into_provider_request_owned(with_stream_flag(request, streaming))?;
        let response = self
            .http
            .post(self.chat_url.clone())
            .headers(self.headers.clone())
            .json(&native)
            .send()
            .await
            .map_err(map_reqwest_error)?;
        ensure_success(response, self.config.response_limits).await
    }
}

#[async_trait]
impl ProviderClient for AnthropicClient {
    async fn chat(&self, request: &ChatRequest) -> Result<ChatResponse, ClientError> {
        let response = self.send(request, false).await?;
        let body = read_response_body(response, self.config.response_limits.success_bytes).await?;
        decode_response::<Anthropic>(&body, false)
    }

    async fn chat_stream(&self, request: &ChatRequest) -> Result<ChatStream, ClientError> {
        let response = self.send(request, true).await?;
        Ok(spawn_sse_stream::<Anthropic>(response, false))
    }

    fn configuration(&self) -> Option<crate::ClientConfiguration> {
        Some(crate::ClientConfiguration {
            base_url: self.config.base_url.clone(),
            credential_present: self
                .config
                .api_key
                .as_ref()
                .is_some_and(|key| !key.is_empty()),
            timeout_secs: self.config.timeout.as_secs_f64(),
            success_body_bytes: self.config.response_limits.success_bytes,
            error_body_bytes: self.config.response_limits.error_bytes,
        })
    }

    fn name(&self) -> &str {
        &self.config.name
    }

    fn wire_surface(&self) -> &str {
        "anthropic"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_target_the_messages_api() {
        let client = AnthropicClient::new(AnthropicConfig::new("sk-ant-test")).expect("builds");
        assert_eq!(
            client.chat_url().as_str(),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(client.name(), "anthropic");
        assert_eq!(client.wire_surface(), "anthropic");
    }

    #[test]
    fn headers_carry_the_key_and_the_pinned_api_version() {
        let client = AnthropicClient::new(AnthropicConfig::new("sk-ant-test")).expect("builds");
        assert_eq!(client.headers.get(API_KEY_HEADER).unwrap(), "sk-ant-test");
        assert_eq!(
            client.headers.get("anthropic-version").unwrap(),
            "2023-06-01"
        );
        assert_eq!(
            client.headers.get(CONTENT_TYPE).unwrap(),
            "application/json"
        );
        assert!(client.headers.get(API_KEY_HEADER).unwrap().is_sensitive());
    }

    #[test]
    fn a_gateway_base_url_keeps_its_prefix() {
        let client = AnthropicClient::new(
            AnthropicConfig::new("k").with_base_url("https://proxy.internal/anthropic"),
        )
        .expect("builds");
        assert_eq!(
            client.chat_url().as_str(),
            "https://proxy.internal/anthropic/v1/messages"
        );
    }

    #[test]
    fn no_key_is_no_authorization_header_rather_than_an_empty_one() {
        let client = AnthropicClient::new(AnthropicConfig::default()).expect("builds");
        assert!(client.headers.get(API_KEY_HEADER).is_none());
    }
}
