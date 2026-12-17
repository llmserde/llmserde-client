//! Ollama compatibility (SSE) and native `/api/chat` (NDJSON) clients.

use llmserde_providers::providers::ollama::OllamaOpenAi;

use crate::chat_completions::{ChatCompletionsClient, ChatCompletionsConfig};
use crate::env::{env_var, timeout_from_env};
use crate::error::ClientError;

/// A client for Ollama's OpenAI-compatible endpoint.
pub type OllamaClient = ChatCompletionsClient<OllamaOpenAi>;

/// The base configuration for Ollama's OpenAI-compatible endpoint.
#[must_use]
pub fn ollama_config() -> ChatCompletionsConfig {
    ChatCompletionsConfig::new::<OllamaOpenAi>("ollama", "ollama")
}

impl OllamaClient {
    /// Configure a local Ollama server, or the one the environment names.
    ///
    /// - base URL: `LLMSERDE_OLLAMA_BASE_URL`, else `OLLAMA_BASE_URL`
    /// - timeout: `LLMSERDE_OLLAMA_TIMEOUT_SECS`
    ///
    /// Unlike the hosted providers this returns a client either way: Ollama
    /// needs no credential, so there is no "not configured" state to report.
    pub fn ollama() -> Result<Self, ClientError> {
        let mut config = ollama_config();
        if let Some(base_url) =
            env_var("LLMSERDE_OLLAMA_BASE_URL").or_else(|| env_var("OLLAMA_BASE_URL"))
        {
            config = config.with_base_url(base_url);
        }
        if let Some(timeout) = timeout_from_env("LLMSERDE_OLLAMA_TIMEOUT_SECS") {
            config = config.with_timeout(timeout);
        }
        Self::new(config)
    }
}

/// Configuration for native `/api/chat`, without a required credential.
#[must_use]
pub fn ollama_native_config() -> ChatCompletionsConfig {
    ChatCompletionsConfig::new::<llmserde_providers::providers::ollama::OllamaChat>(
        "ollama-native",
        "ollama_native",
    )
}

/// Native Ollama transport. Conversion remains owned by the providers crate.
/// Streaming uses bounded NDJSON records and requires `done: true`.
#[derive(Debug)]
pub struct OllamaNativeClient {
    inner: ChatCompletionsClient<llmserde_providers::providers::ollama::OllamaChat>,
}

impl OllamaNativeClient {
    /// Build a native client using the shared timeout, redirect and header policy.
    pub fn new(config: ChatCompletionsConfig) -> Result<Self, ClientError> {
        Ok(Self {
            inner: ChatCompletionsClient::new(config)?,
        })
    }
}

#[async_trait::async_trait]
impl crate::ProviderClient for OllamaNativeClient {
    async fn chat(
        &self,
        request: &llmserde_providers::types::ChatRequest,
    ) -> Result<llmserde_providers::types::ChatResponse, ClientError> {
        use llmserde_providers::{
            providers::ollama::{OllamaChat, OllamaChatResponse},
            FromProviderResponse,
        };
        let response = self.inner.send(request, false).await?;
        let body = crate::transport::read_response_body(
            response,
            self.inner.config.response_limits.success_bytes,
        )
        .await?;
        // Deserialize original bytes before building a Value map: otherwise
        // duplicate known members (including contradictory done flags) vanish.
        let native: OllamaChatResponse =
            serde_json::from_slice(&body).map_err(|e| ClientError::Conversion(e.to_string()))?;
        let done = native.done;
        let mut response = OllamaChat::from_provider_response(native)?;
        if !done {
            return Err(ClientError::Stream(
                "Ollama response missing done: true".into(),
            ));
        }
        response.raw = Some(
            serde_json::from_slice(&body).map_err(|e| ClientError::Conversion(e.to_string()))?,
        );
        Ok(response)
    }

    async fn chat_stream(
        &self,
        request: &llmserde_providers::types::ChatRequest,
    ) -> Result<crate::ChatStream, ClientError> {
        use llmserde_providers::{
            providers::ollama::OllamaChat,
            stream::{GenericStreamDecoder, StreamDecoder},
        };
        let response = self.inner.send(request, true).await?;
        let mut decoder = GenericStreamDecoder::<OllamaChat>::new();
        Ok(crate::transport::spawn_ndjson_stream(
            response,
            self.inner.config.response_limits.success_bytes,
            move |line| {
                // Require an explicit native terminal flag, never infer completion
                // from a projected finish reason or generic [DONE] marker.
                let value: serde_json::Value = serde_json::from_str(line)
                    .map_err(|e| ClientError::Stream(format!("invalid Ollama JSON: {e}")))?;
                if value.get("error").is_some() {
                    return Err(ClientError::Stream(
                        "Ollama reported a generation error".into(),
                    ));
                }
                let done = value.get("done").and_then(serde_json::Value::as_bool);
                if done.is_none() && value.get("error").is_none() {
                    return Err(ClientError::Stream(
                        "Ollama record missing boolean done".into(),
                    ));
                }
                let chunk = decoder
                    .decode_data(line, None)
                    .map_err(|e| ClientError::Stream(e.to_string()))?;
                Ok((chunk, done == Some(true)))
            },
        ))
    }

    fn name(&self) -> &str {
        "ollama-native"
    }
    fn wire_surface(&self) -> &str {
        "ollama_native"
    }
    fn configuration(&self) -> Option<crate::ClientConfiguration> {
        self.inner.configuration()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProviderClient;

    #[test]
    fn ollama_defaults_to_the_local_server() {
        // Read through `ollama_config` rather than `ollama()`, which honours an
        // `OLLAMA_BASE_URL` that may be set in the environment running the test.
        let client = OllamaClient::new(ollama_config()).expect("builds");
        assert_eq!(
            client.chat_url().as_str(),
            "http://localhost:11434/v1/chat/completions"
        );
        assert_eq!(client.wire_surface(), "ollama");
    }
}
