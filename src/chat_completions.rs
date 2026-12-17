//! The generic client for providers whose chat endpoint is one POST URL.
//!
//! OpenAI and everything shaped like it -- Mistral, llama.cpp's server,
//! Ollama's compatibility surface, and compatible gateways -- can share the
//! transport with a base URL, headers and the adapter that converts the bodies.
//! That configuration does not establish every endpoint's feature support.
//! All three are already declared: the first
//! two by [`ProviderMeta`], the third by the `P` marker type. So there is one
//! client here rather than one per vendor.

use std::time::Duration;

use async_trait::async_trait;
use llmserde_providers::types::{ChatRequest, ChatResponse};
use llmserde_providers::{
    FromProviderResponse, FromProviderStreamEvent, IntoProviderRequest, ProviderMeta,
};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::client::{with_stream_flag, ProviderClient};
use crate::error::ClientError;
use crate::transport::{
    bearer_header, build_http_client, ensure_success, extend_headers, join_url, map_reqwest_error,
    read_response_body, spawn_sse_stream, ChatStream,
};

/// The default request timeout.
///
/// Long, because a reasoning model working through a hard prompt legitimately
/// takes minutes and a timeout that fires first is a bug that looks like a
/// model failure. Callers who know their own latency budget should set it.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// Configuration for a [`ChatCompletionsClient`].
///
/// Built with [`ChatCompletionsConfig::new`], which takes the defaults the
/// provider adapter declares, then narrowed with the `with_*` methods.
#[derive(Clone)]
pub struct ChatCompletionsConfig {
    /// HTTP response buffering limits.
    pub response_limits: crate::ResponseLimits,
    /// The endpoint root, including any version prefix the provider expects in
    /// it -- `https://api.openai.com/v1`, `http://localhost:11434/v1`.
    pub base_url: String,
    /// The bearer credential, when the endpoint wants one. A local llama.cpp
    /// or Ollama server usually does not.
    pub api_key: Option<String>,
    /// The path appended to `base_url`, from the adapter unless overridden.
    pub chat_completions_path: String,
    /// How long a single request may take, body included.
    pub timeout: Duration,
    /// The name this client reports for itself.
    pub name: String,
    /// Static headers added to every request.
    pub extra_headers: Vec<(String, String)>,
    /// The vendor surface this endpoint speaks.
    pub wire_surface: String,
}

impl std::fmt::Debug for ChatCompletionsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Caller-provided URLs, names and extra headers may also contain secrets.
        f.debug_struct("ChatCompletionsConfig")
            .field("timeout", &self.timeout)
            .field("credentials", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl ChatCompletionsConfig {
    /// Configure separate success and error body caps.
    #[must_use]
    pub fn with_response_limits(mut self, limits: crate::ResponseLimits) -> Self {
        self.response_limits = limits;
        self
    }

    /// Start from the defaults provider `P` declares.
    #[must_use]
    pub fn new<P: ProviderMeta>(name: impl Into<String>, wire_surface: impl Into<String>) -> Self {
        Self {
            response_limits: crate::ResponseLimits::default(),
            base_url: P::default_base_url().to_owned(),
            api_key: None,
            chat_completions_path: P::chat_completions_path().to_owned(),
            timeout: DEFAULT_TIMEOUT,
            name: name.into(),
            extra_headers: P::extra_headers()
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect(),
            wire_surface: wire_surface.into(),
        }
    }

    /// Point the client at a different deployment: a proxy, a gateway, a
    /// self-hosted server.
    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// Set the bearer credential.
    #[must_use]
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    /// Override the path appended to the base URL.
    #[must_use]
    pub fn with_chat_completions_path(mut self, path: impl Into<String>) -> Self {
        self.chat_completions_path = path.into();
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

    /// Add a static header to every request.
    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    /// Declare a different wire surface.
    ///
    /// Rarely needed: a gateway reimplementing `/chat/completions` still speaks
    /// `openai`, whatever it calls itself.
    #[must_use]
    pub fn with_wire_surface(mut self, wire_surface: impl Into<String>) -> Self {
        self.wire_surface = wire_surface.into();
        self
    }
}

/// A client for one chat-completions endpoint, parameterised by the
/// `llmserde-providers` adapter that speaks its dialect.
#[derive(Clone)]
pub struct ChatCompletionsClient<P> {
    http: reqwest::Client,
    pub(crate) config: ChatCompletionsConfig,
    chat_url: reqwest::Url,
    headers: HeaderMap,
    binding: Option<crate::WireBinding>,
    _adapter: std::marker::PhantomData<P>,
}

impl<P> std::fmt::Debug for ChatCompletionsClient<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Endpoint userinfo, paths and query parameters may contain credentials.
        // Include only the configuration's deliberately redacted representation.
        f.debug_struct("ChatCompletionsClient")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl<P: ProviderMeta> ChatCompletionsClient<P> {
    /// Build a client, resolving the URL and headers once.
    ///
    /// Everything that can be rejected is rejected here rather than on the
    /// first call: a bad base URL or an unusable key is a configuration
    /// mistake, and it should surface where it was made.
    pub fn new(config: ChatCompletionsConfig) -> Result<Self, ClientError> {
        Self::from_config(config, None)
    }

    /// Bind all Chat calls (including streaming and caller-initiated retries)
    /// to this endpoint, exact model and set of native wire controls.
    pub fn new_checked(
        config: ChatCompletionsConfig,
        binding: crate::WireBinding,
    ) -> Result<Self, ClientError> {
        binding.check_endpoint(&config.base_url, &config.chat_completions_path)?;
        if config.chat_completions_path != "/chat/completions"
            || !P::serves_surface(binding.surface)
            || !config.extra_headers.is_empty()
            || P::content_type() != "application/json"
        {
            return Err(ClientError::PolicyRefused);
        }
        Self::from_config(config, Some(binding))
    }

    fn from_config(
        config: ChatCompletionsConfig,
        binding: Option<crate::WireBinding>,
    ) -> Result<Self, ClientError> {
        let chat_url = join_url(&config.base_url, &config.chat_completions_path)?;

        let mut headers = HeaderMap::new();
        let content_type = if binding.is_some() {
            "application/json"
        } else {
            P::content_type()
        };
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        if let Some(api_key) = &config.api_key {
            let value = bearer_header(api_key, binding.is_some())?;
            headers.insert(AUTHORIZATION, value);
        }
        extend_headers(
            &mut headers,
            config
                .extra_headers
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str())),
        )?;

        Ok(Self {
            http: build_http_client(config.timeout, binding.is_some())?,
            binding,
            config,
            chat_url,
            headers,
            _adapter: std::marker::PhantomData,
        })
    }

    /// The resolved chat URL. Useful in a log line, and in a test that has to
    /// prove the base URL was honoured.
    #[must_use]
    pub fn chat_url(&self) -> &reqwest::Url {
        &self.chat_url
    }
}

impl<P> ChatCompletionsClient<P>
where
    P: ProviderMeta + IntoProviderRequest,
    <P as IntoProviderRequest>::Native: Serialize + Send + Sync,
{
    pub(crate) async fn send(
        &self,
        request: &ChatRequest,
        streaming: bool,
    ) -> Result<reqwest::Response, ClientError> {
        let native = P::into_provider_request_owned(with_stream_flag(request, streaming));
        let post = self
            .http
            .post(self.chat_url.clone())
            .headers(self.headers.clone());
        let post = if let Some(binding) = &self.binding {
            let native = native.map_err(|_| ClientError::PolicyRefused)?;
            let bytes = binding
                .surface
                .checked_chat_body::<P>(&native, binding.controls, Some(&binding.model))
                .map_err(|_| ClientError::PolicyRefused)?;
            post.body(bytes)
        } else {
            post.json(&native?)
        };
        let response = post.send().await.map_err(map_reqwest_error)?;
        ensure_success(response, self.config.response_limits).await
    }
}

#[async_trait]
impl<P> ProviderClient for ChatCompletionsClient<P>
where
    P: ProviderMeta
        + IntoProviderRequest
        + FromProviderResponse
        + FromProviderStreamEvent
        + Send
        + Sync
        + 'static,
    <P as IntoProviderRequest>::Native: Serialize + Send + Sync,
    <P as FromProviderResponse>::Native: DeserializeOwned + Send,
{
    async fn chat(&self, request: &ChatRequest) -> Result<ChatResponse, ClientError> {
        let response = self.send(request, false).await?;
        let body = read_response_body(response, self.config.response_limits.success_bytes).await?;
        decode_response::<P>(&body, self.binding.is_some())
    }

    async fn chat_stream(&self, request: &ChatRequest) -> Result<ChatStream, ClientError> {
        let response = self.send(request, true).await?;
        Ok(spawn_sse_stream::<P>(response, self.binding.is_some()))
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
        &self.config.wire_surface
    }
}

/// Read a non-streaming body into the canonical response.
///
/// Preserve the raw JSON only for the ordinary client. Protected calls also
/// discard provider-controlled decoder diagnostics.
pub(crate) fn decode_response<P>(body: &[u8], protected: bool) -> Result<ChatResponse, ClientError>
where
    P: FromProviderResponse,
    <P as FromProviderResponse>::Native: DeserializeOwned,
{
    // Let the native deserializer see original members before Value can
    // collapse duplicates such as contradictory finish_reason fields.
    // This preserves native validation; it is not a universal duplicate-key
    // policy for opaque extras or object-valued tool arguments.
    let native = serde_json::from_slice(body)
        .map_err(|error| ClientError::response_decode(error, protected))?;
    let mut canonical = P::from_provider_response(native)
        .map_err(|error| ClientError::response_decode(error, protected))?;
    canonical.raw = if protected {
        None
    } else {
        Some(serde_json::from_slice::<Value>(body).map_err(|error| {
            ClientError::Conversion(format!("provider response is not JSON: {error}"))
        })?)
    };
    Ok(canonical)
}

#[cfg(all(test, feature = "openai"))]
#[path = "../tests/checked/chat.rs"]
mod checked_tests;
