//! The contract every provider client satisfies.

use async_trait::async_trait;
use llmserde_providers::types::{ChatRequest, ChatResponse};

use crate::error::ClientError;
use crate::transport::ChatStream;

/// Explicit configuration metadata, available without model invocation.
/// The endpoint is caller-supplied; do not place secrets in its path.
#[derive(Clone, serde::Serialize)]
pub struct ClientConfiguration {
    /// Validated endpoint root, without credential headers.
    pub base_url: String,
    /// Whether a credential was supplied; does not prove validity.
    pub credential_present: bool,
    /// Configured request timeout in seconds.
    pub timeout_secs: f64,
    /// Maximum buffered success body size.
    pub success_body_bytes: usize,
    /// Maximum captured error body size.
    pub error_body_bytes: usize,
}

/// Execute canonical chat requests against a model provider.
///
/// The caller controls model selection, retry policy and subsequent actions.
#[async_trait]
pub trait ProviderClient: Send + Sync {
    /// Send a request and wait for the complete response.
    async fn chat(&self, request: &ChatRequest) -> Result<ChatResponse, ClientError>;

    /// Send a request and receive canonical chunks as they arrive.
    ///
    /// The returned stream is driven by a background task, so dropping the
    /// receiver stops the transfer.
    async fn chat_stream(&self, request: &ChatRequest) -> Result<ChatStream, ClientError>;

    /// Deployment name for logs. Different endpoints can use the same codec.
    fn name(&self) -> &str;

    /// The provider codec this client selects: `openai`, `anthropic`, `google`,
    /// `mistral`, `llama_cpp`, `ollama`, `ollama_native`, or `vllm`.
    ///
    /// It names the conversion surface, not merely the deployment host.
    /// Generic compatible endpoints use `openai`; the named vLLM client uses
    /// `vllm` for its explicit reasoning-field conversion.
    fn wire_surface(&self) -> &str;

    /// Optional offline configuration evidence. Unknown for external clients
    /// unless they implement it; never inferred from the wire surface.
    fn configuration(&self) -> Option<ClientConfiguration> {
        None
    }
}

/// Set the streaming flag on a copy of the request.
///
/// Body-based adapters read this flag during conversion. Gemini encodes
/// the mode in its URL instead.
pub(crate) fn with_stream_flag(request: &ChatRequest, streaming: bool) -> ChatRequest {
    let mut request = request.clone();
    request.stream = Some(streaming);
    request
}
