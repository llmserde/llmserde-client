//! OpenAI, the endpoints that speak its surface, and `llama.cpp`.
//!
//! These are [`ChatCompletionsClient`] with a different marker type and a
//! different default base URL, so this module is aliases and constructors
//! rather than implementations.
//!
//! `llama.cpp` lives here because `llmserde-providers` gates its adapter behind
//! the same `openai` feature: its server speaks the OpenAI surface with a few
//! extra fields, and it has no adapter feature of its own upstream.

use llmserde_providers::providers::llama_cpp::LlamaCpp;
use llmserde_providers::providers::openai::OpenAi;

use crate::chat_completions::{ChatCompletionsClient, ChatCompletionsConfig};
use crate::env::{env_var, timeout_from_env};
use crate::error::ClientError;

/// A client for OpenAI and endpoints implementing the supported Chat surface.
///
/// The base URL is what distinguishes them: `https://api.openai.com/v1`,
/// `https://openrouter.ai/api/v1`, `https://api.deepseek.com/v1`,
/// `http://localhost:8000/v1`. All of them report `openai` as their wire
/// surface, because that is the contract their bytes are held to. Endpoint,
/// model and optional-feature compatibility require their own verification.
/// Use [`crate::VllmClient`] for vLLM's named reasoning-field conversion.
pub type OpenAiClient = ChatCompletionsClient<OpenAi>;

/// A client for a `llama.cpp` server.
pub type LlamaCppClient = ChatCompletionsClient<LlamaCpp>;

/// The base configuration every OpenAI-surface client starts from.
#[must_use]
pub fn openai_config() -> ChatCompletionsConfig {
    ChatCompletionsConfig::new::<OpenAi>("openai", "openai")
}

/// oMLX Chat configuration for an explicit deployment URL, including `/v1`.
///
/// Reuses the OpenAI Chat codec, including `reasoning_content`. No environment
/// lookup, model selection or oMLX server dependency is introduced. Add
/// `.with_api_key(...)` when the deployment requires Bearer authentication.
/// This profile does not cover oMLX's other APIs or verify model capabilities.
#[must_use]
pub fn omlx_config(base_url: impl Into<String>) -> ChatCompletionsConfig {
    openai_config().with_name("omlx").with_base_url(base_url)
}

/// Hugging Face Inference Providers' Chat Completions router configuration.
///
/// Uses the existing OpenAI adapter. Pass a served `owner/model:provider`
/// model identifier unchanged to select an explicit upstream provider.
/// Availability and tool/schema support depend on that model/provider pair.
#[must_use]
pub fn hugging_face_config() -> ChatCompletionsConfig {
    openai_config()
        .with_name("hugging-face")
        .with_base_url("https://router.huggingface.co/v1")
}

/// Alibaba Model Studio Chat profile. The caller selects the region/workspace
/// endpoint from its console; keys are region-bound, so there is no global default.
#[must_use]
pub fn qwen_config(base_url: impl Into<String>) -> ChatCompletionsConfig {
    openai_config().with_name("qwen").with_base_url(base_url)
}

/// Moonshot's international Chat endpoint. Override for another deployment.
#[must_use]
pub fn kimi_config() -> ChatCompletionsConfig {
    openai_config()
        .with_name("kimi")
        .with_base_url("https://api.moonshot.ai/v1")
}

/// The base configuration for a `llama.cpp` server.
#[must_use]
pub fn llama_cpp_config() -> ChatCompletionsConfig {
    ChatCompletionsConfig::new::<LlamaCpp>("llama.cpp", "llama_cpp")
}

impl OpenAiClient {
    /// Configure Hugging Face Inference Providers with a bearer token.
    ///
    /// The caller conventionally reads `HF_TOKEN`; this constructor does not
    /// read environment variables or choose a model/upstream provider.
    pub fn hugging_face(token: impl Into<String>) -> Result<Self, ClientError> {
        Self::new(hugging_face_config().with_api_key(token))
    }

    /// Connect to a caller-selected Model Studio region/workspace using its key.
    pub fn qwen(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Result<Self, ClientError> {
        Self::new(qwen_config(base_url).with_api_key(api_key))
    }

    /// Connect to Moonshot's international Chat endpoint; no environment lookup.
    pub fn kimi(api_key: impl Into<String>) -> Result<Self, ClientError> {
        Self::new(kimi_config().with_api_key(api_key))
    }

    /// Configure OpenAI's own endpoint with a key.
    pub fn openai(api_key: impl Into<String>) -> Result<Self, ClientError> {
        Self::new(openai_config().with_api_key(api_key))
    }

    /// Configure an OpenAI-compatible endpoint at `base_url`.
    ///
    /// The base URL must include whatever version prefix the host expects --
    /// `https://openrouter.ai/api/v1`, not `https://openrouter.ai`.
    pub fn openai_compatible(base_url: impl Into<String>) -> Result<Self, ClientError> {
        Self::new(
            openai_config()
                .with_name("openai-compatible")
                .with_base_url(base_url),
        )
    }

    /// Configure from the environment, if it is configured there.
    ///
    /// - key: `LLMSERDE_OPENAI_API_KEY`, else `OPENAI_API_KEY`
    /// - base URL: `LLMSERDE_OPENAI_BASE_URL`, else `OPENAI_BASE_URL`
    /// - timeout: `LLMSERDE_OPENAI_TIMEOUT_SECS`
    ///
    /// `Ok(None)` when none of them is set. A base URL alone is enough: a local
    /// server behind an OpenAI-compatible endpoint needs no key.
    pub fn openai_from_env() -> Result<Option<Self>, ClientError> {
        let api_key = env_var("LLMSERDE_OPENAI_API_KEY").or_else(|| env_var("OPENAI_API_KEY"));
        let base_url = env_var("LLMSERDE_OPENAI_BASE_URL").or_else(|| env_var("OPENAI_BASE_URL"));
        let timeout = timeout_from_env("LLMSERDE_OPENAI_TIMEOUT_SECS");

        if api_key.is_none() && base_url.is_none() && timeout.is_none() {
            return Ok(None);
        }

        let mut config = openai_config();
        if let Some(api_key) = api_key {
            config = config.with_api_key(api_key);
        }
        if let Some(base_url) = base_url {
            config = config
                .with_name("openai-compatible")
                .with_base_url(base_url);
        }
        if let Some(timeout) = timeout {
            config = config.with_timeout(timeout);
        }
        Self::new(config).map(Some)
    }
}

impl LlamaCppClient {
    /// Configure a local `llama.cpp` server, or one named by
    /// `LLMSERDE_LLAMA_CPP_BASE_URL`.
    pub fn llama_cpp() -> Result<Self, ClientError> {
        let mut config = llama_cpp_config();
        if let Some(base_url) = env_var("LLMSERDE_LLAMA_CPP_BASE_URL") {
            config = config.with_base_url(base_url);
        }
        Self::new(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProviderClient;

    #[test]
    fn openai_defaults_target_the_chat_completions_endpoint() {
        let client = OpenAiClient::openai("sk-test").expect("builds");
        assert_eq!(
            client.chat_url().as_str(),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(client.name(), "openai");
        assert_eq!(client.wire_surface(), "openai");
    }

    #[test]
    fn a_compatible_gateway_keeps_the_openai_wire_surface() {
        // The surface names the contract the bytes are held to, not the host.
        // A gateway reporting `openrouter` could not be checked against any
        // corpus, because no corpus describes `openrouter`.
        let client =
            OpenAiClient::openai_compatible("https://openrouter.ai/api/v1").expect("builds");
        assert_eq!(
            client.chat_url().as_str(),
            "https://openrouter.ai/api/v1/chat/completions"
        );
        assert_eq!(client.wire_surface(), "openai");
        assert_eq!(client.name(), "openai-compatible");
    }

    #[test]
    fn llama_cpp_defaults_to_the_local_server() {
        let client = LlamaCppClient::llama_cpp().expect("builds");
        assert_eq!(
            client.chat_url().as_str(),
            "http://localhost:8080/v1/chat/completions"
        );
        assert_eq!(client.wire_surface(), "llama_cpp");
    }
}
