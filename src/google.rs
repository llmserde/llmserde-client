//! Google's Gemini / Generative Language API.
//!
//! Gemini puts the model *and* the streaming mode in the URL path
//! (`models/{model}:generateContent` against
//! `models/{model}:streamGenerateContent?alt=sse`) rather than in the body, so
//! its URL is built per call instead of once at construction. That is the whole
//! reason this is not a
//! [`ChatCompletionsClient`](crate::ChatCompletionsClient).

use std::time::Duration;

use async_trait::async_trait;
use llmserde_providers::providers::google::Google;
use llmserde_providers::types::{ChatRequest, ChatResponse};
use llmserde_providers::{IntoProviderRequest, ProviderMeta};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};

use crate::chat_completions::{decode_response, DEFAULT_TIMEOUT};
use crate::client::ProviderClient;
use crate::env::env_var;
use crate::error::ClientError;
use crate::transport::{
    build_http_client, ensure_success, extend_headers, join_url, map_reqwest_error,
    read_response_body, secret_header_value, spawn_sse_stream, ChatStream,
};

/// The header Gemini authenticates with.
const API_KEY_HEADER: &str = "x-goog-api-key";

/// The API version whose path shape this client builds.
///
/// Not taken from [`ProviderMeta::chat_completions_path`]: that value is a
/// template (`/v1beta/models/{model}:generateContent`) describing the endpoint,
/// and this client needs to substitute both the model and the verb into it.
const API_VERSION: &str = "v1beta";

/// Configuration for [`GoogleClient`].
#[derive(Clone)]
pub struct GoogleConfig {
    /// HTTP response buffering limits.
    pub response_limits: crate::ResponseLimits,
    /// The endpoint root, without the version segment.
    pub base_url: String,
    /// The `x-goog-api-key` credential.
    pub api_key: Option<String>,
    /// How long a single request may take.
    pub timeout: Duration,
    /// The name this client reports for itself.
    pub name: String,
}

impl std::fmt::Debug for GoogleConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Caller-provided URLs, names and extra headers may also contain secrets.
        f.debug_struct("GoogleConfig")
            .field("timeout", &self.timeout)
            .field("credentials", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl Default for GoogleConfig {
    fn default() -> Self {
        Self {
            response_limits: crate::ResponseLimits::default(),
            base_url: Google::default_base_url().to_owned(),
            api_key: None,
            timeout: DEFAULT_TIMEOUT,
            name: "google".to_owned(),
        }
    }
}

impl GoogleConfig {
    /// Configure separate success and error body caps.
    #[must_use]
    pub fn with_response_limits(mut self, limits: crate::ResponseLimits) -> Self {
        self.response_limits = limits;
        self
    }

    /// Configure with an API key and Google's own endpoint.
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
    /// - key: `LLMSERDE_GOOGLE_API_KEY`, else `GOOGLE_API_KEY`, else
    ///   `GEMINI_API_KEY`
    /// - base URL: `LLMSERDE_GOOGLE_BASE_URL`, else `GOOGLE_BASE_URL`
    /// - timeout: `LLMSERDE_GOOGLE_TIMEOUT_SECS`
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let api_key = env_var("LLMSERDE_GOOGLE_API_KEY")
            .or_else(|| env_var("GOOGLE_API_KEY"))
            .or_else(|| env_var("GEMINI_API_KEY"))?;
        let mut config = Self::new(api_key);
        if let Some(base_url) =
            env_var("LLMSERDE_GOOGLE_BASE_URL").or_else(|| env_var("GOOGLE_BASE_URL"))
        {
            config.base_url = base_url;
        }
        if let Some(timeout) = crate::env::timeout_from_env("LLMSERDE_GOOGLE_TIMEOUT_SECS") {
            config.timeout = timeout;
        }
        Some(config)
    }
}

/// A client for the Gemini generateContent endpoints.
#[derive(Debug, Clone)]
pub struct GoogleClient {
    http: reqwest::Client,
    config: GoogleConfig,
    headers: HeaderMap,
}

impl GoogleClient {
    /// Build a client from an explicit configuration.
    pub fn new(config: GoogleConfig) -> Result<Self, ClientError> {
        crate::validate_base_url(&config.base_url)?;
        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static(Google::content_type()),
        );
        if let Some(api_key) = &config.api_key {
            headers.insert(
                HeaderName::from_static(API_KEY_HEADER),
                secret_header_value(API_KEY_HEADER, api_key)?,
            );
        }
        extend_headers(&mut headers, Google::extra_headers())?;

        Ok(Self {
            http: build_http_client(config.timeout, false)?,
            config,
            headers,
        })
    }

    /// Build a client from the environment, if it is configured there.
    ///
    /// See [`GoogleConfig::from_env`] for the variables read.
    pub fn from_env() -> Result<Option<Self>, ClientError> {
        GoogleConfig::from_env().map(Self::new).transpose()
    }

    /// Build the URL for one call.
    ///
    /// The model is rejected here when absent rather than sent as an empty path
    /// segment: Gemini would answer that with a 404 whose body says nothing
    /// about the actual mistake.
    pub(crate) fn build_url(
        &self,
        model: &str,
        streaming: bool,
    ) -> Result<reqwest::Url, ClientError> {
        if model.trim().is_empty() {
            return Err(ClientError::Config(
                "the google endpoint encodes the model in the URL, so the request must name one"
                    .to_owned(),
            ));
        }
        let verb = if streaming {
            "streamGenerateContent"
        } else {
            "generateContent"
        };
        let mut url = join_url(
            &self.config.base_url,
            &format!("/{API_VERSION}/models/{model}:{verb}"),
        )?;
        if streaming {
            // Without `alt=sse` this endpoint answers with a JSON array
            // delivered in chunks, which the SSE pump cannot frame.
            url.set_query(Some("alt=sse"));
        }
        Ok(url)
    }

    async fn send(
        &self,
        request: &ChatRequest,
        streaming: bool,
    ) -> Result<reqwest::Response, ClientError> {
        // The model rides in the URL, so unlike every other provider here the
        // request body is converted from the request as given.
        let native = Google::into_provider_request(request)?;
        let url = self.build_url(&request.model, streaming)?;
        let response = self
            .http
            .post(url)
            .headers(self.headers.clone())
            .json(&native)
            .send()
            .await
            .map_err(map_reqwest_error)?;
        ensure_success(response, self.config.response_limits).await
    }
}

#[async_trait]
impl ProviderClient for GoogleClient {
    async fn chat(&self, request: &ChatRequest) -> Result<ChatResponse, ClientError> {
        let response = self.send(request, false).await?;
        let body = read_response_body(response, self.config.response_limits.success_bytes).await?;
        decode_response::<Google>(&body, false)
    }

    async fn chat_stream(&self, request: &ChatRequest) -> Result<ChatStream, ClientError> {
        let response = self.send(request, true).await?;
        Ok(spawn_sse_stream::<Google>(response, false))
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
        "google"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_use_the_goog_api_key() {
        let client = GoogleClient::new(GoogleConfig::new("g-key")).expect("builds");
        assert_eq!(client.headers.get(API_KEY_HEADER).unwrap(), "g-key");
        assert_eq!(
            client.headers.get(CONTENT_TYPE).unwrap(),
            "application/json"
        );
        assert!(client.headers.get(API_KEY_HEADER).unwrap().is_sensitive());
    }

    #[test]
    fn the_url_encodes_the_model_and_the_mode() {
        let client = GoogleClient::new(GoogleConfig::new("g-key")).expect("builds");
        assert_eq!(
            client.build_url("gemini-2.5-pro", false).expect("url").as_str(),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:generateContent"
        );
        assert_eq!(
            client.build_url("gemini-2.5-pro", true).expect("url").as_str(),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn a_missing_model_is_rejected_before_the_request_leaves() {
        let client = GoogleClient::new(GoogleConfig::new("g-key")).expect("builds");
        for model in ["", "   "] {
            let error = client.build_url(model, false).expect_err("rejected");
            assert!(matches!(error, ClientError::Config(_)));
        }
    }

    #[test]
    fn a_gateway_base_url_keeps_its_prefix() {
        let client =
            GoogleClient::new(GoogleConfig::new("k").with_base_url("https://gw.internal/gemini"))
                .expect("builds");
        assert_eq!(
            client
                .build_url("gemini-2.5-flash", false)
                .expect("url")
                .as_str(),
            "https://gw.internal/gemini/v1beta/models/gemini-2.5-flash:generateContent"
        );
    }
}
