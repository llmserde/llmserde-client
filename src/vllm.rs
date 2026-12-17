//! vLLM deployment configuration; wire conversion stays in llmserde-providers.

use llmserde_providers::providers::vllm::Vllm;

use crate::{ChatCompletionsClient, ChatCompletionsConfig};

/// A vLLM Chat client using the provider-owned vLLM wire codec.
///
/// HTTP, credentials, timeouts and streaming use the same generic transport as
/// the other Chat clients. Reasoning-field conversion is owned by `Vllm`.
pub type VllmClient = ChatCompletionsClient<Vllm>;

/// Configure a caller-selected vLLM endpoint, including its `/v1` prefix.
///
/// The endpoint is explicit; no environment lookup or model selection occurs.
/// Add `.with_api_key(...)` when the server requires a Bearer credential.
/// Both client name and wire surface are `vllm`, identifying the named codec.
#[must_use]
pub fn vllm_config(base_url: impl Into<String>) -> ChatCompletionsConfig {
    ChatCompletionsConfig::new::<Vllm>("vllm", "vllm").with_base_url(base_url)
}
