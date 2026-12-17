//! Mistral's chat-completions API.

use llmserde_providers::providers::mistral::Mistral;

use crate::chat_completions::{ChatCompletionsClient, ChatCompletionsConfig};
use crate::env::{env_var, timeout_from_env};
use crate::error::ClientError;

/// A client for Mistral's chat-completions API.
pub type MistralClient = ChatCompletionsClient<Mistral>;

/// The base configuration for Mistral.
#[must_use]
pub fn mistral_config() -> ChatCompletionsConfig {
    ChatCompletionsConfig::new::<Mistral>("mistral", "mistral")
}

impl MistralClient {
    /// Configure Mistral's endpoint with a key.
    pub fn mistral(api_key: impl Into<String>) -> Result<Self, ClientError> {
        Self::new(mistral_config().with_api_key(api_key))
    }

    /// Configure from the environment.
    ///
    /// - key: `LLMSERDE_MISTRAL_API_KEY`, else `MISTRAL_API_KEY`
    /// - base URL: `LLMSERDE_MISTRAL_BASE_URL`
    /// - timeout: `LLMSERDE_MISTRAL_TIMEOUT_SECS`
    ///
    /// `Ok(None)` when no key is set.
    pub fn mistral_from_env() -> Result<Option<Self>, ClientError> {
        let Some(api_key) =
            env_var("LLMSERDE_MISTRAL_API_KEY").or_else(|| env_var("MISTRAL_API_KEY"))
        else {
            return Ok(None);
        };
        let mut config = mistral_config().with_api_key(api_key);
        if let Some(base_url) = env_var("LLMSERDE_MISTRAL_BASE_URL") {
            config = config.with_base_url(base_url);
        }
        if let Some(timeout) = timeout_from_env("LLMSERDE_MISTRAL_TIMEOUT_SECS") {
            config = config.with_timeout(timeout);
        }
        Self::new(config).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProviderClient;

    #[test]
    fn mistral_defaults_to_its_own_endpoint() {
        let client = MistralClient::mistral("m-key").expect("builds");
        assert_eq!(
            client.chat_url().as_str(),
            "https://api.mistral.ai/v1/chat/completions"
        );
        assert_eq!(client.wire_surface(), "mistral");
    }
}
