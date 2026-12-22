#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]
//! # llmserde-client
//!
//! Send a [`ChatRequest`] over HTTP and receive a [`ChatResponse`] or stream
//! of [`ChatStreamChunk`](llmserde_providers::types::ChatStreamChunk) values.
//! [`llmserde-providers`](https://docs.rs/llmserde-providers) handles wire formats.
//! To parse text from the reply, use [`llmserde`](https://docs.rs/llmserde).
//!
//! This example uses the default `openai` feature and a Tokio runtime.
//!
//! ```no_run
//! # #[cfg(feature = "openai")]
//! # mod example {
//! use llmserde_client::{OpenAiClient, ProviderClient};
//! use llmserde_client::types::{ChatRequest, Content, Message, Role};
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let client = OpenAiClient::openai(std::env::var("OPENAI_API_KEY")?)?;
//!
//! let request = ChatRequest {
//!     model: std::env::var("OPENAI_MODEL")?,
//!     messages: vec![Message {
//!         role: Role::User,
//!         content: Content::Text("Say hello.".into()),
//!         ..Default::default()
//!     }],
//!     ..Default::default()
//! };
//!
//! let response = client.chat(&request).await?;
//! # Ok(())
//! # }
//! # }
//! ```
//!
//! For streaming, call `chat_stream` instead of `chat` and read each chunk in order.
//!
//! ```no_run
//! # #[cfg(feature = "openai")]
//! # mod example {
//! # use llmserde_client::{OpenAiClient, ProviderClient};
//! # use llmserde_client::types::ChatRequest;
//! # async fn example(client: OpenAiClient, request: ChatRequest) -> Result<(), Box<dyn std::error::Error>> {
//! let mut stream = client.chat_stream(&request).await?;
//! while let Some(chunk) = stream.recv().await {
//!     let chunk = chunk?;
//!     // ...
//! }
//! # Ok(())
//! # }
//! # }
//! ```
//!
//! ## Application responsibilities
//!
//! The caller selects the model, manages conversation state and tools, and
//! decides when a retry is safe. [`ClientError::should_retry`] classifies errors.
//! [`ClientError::retry_after`] exposes the server's suggested delay.
//!
//! For ordinary buffered Chat calls, [`ChatResponse::raw`] holds decoded JSON.
//! It cannot preserve the original bytes. Checked Chat leaves it empty.
//!
//! ## Providers
//!
//! Cargo enables `openai` by default.
//!
//! | Feature | Clients | Protocol |
//! |---|---|---|
//! | `openai` | `OpenAiClient`, `LlamaCppClient`, `VllmClient`, `ZllmiClient` | Chat Completions, buffered only for zLLMi |
//! | `openai-responses` | `ResponsesClient` | Native Responses requests and events |
//! | `mistral` | `MistralClient` | Chat Completions |
//! | `ollama` | `OllamaClient`, `OllamaNativeClient` | Compatible Chat or native NDJSON |
//! | `anthropic` | `AnthropicClient` | Messages |
//! | `google` | `GoogleClient` | Gemini generateContent and streamGenerateContent |
//!
//! [`OpenAiClient::openai_compatible`] configures gateways and self-hosted
//! endpoints implementing the supported Chat Completions surface. They report
//! `openai` as their [`wire_surface`](ProviderClient::wire_surface): it names
//! the wire contract, not the host. Endpoint, model and optional-feature support
//! require separate verification. [`VllmClient`] selects the providers crate's
//! named vLLM codec, including its reasoning-field mapping, through the same
//! transport. The `vllm_chat` example has synthetic loopback coverage; it does
//! not establish live vLLM behavior.
//!
//! ## Transport
//!
//! HTTP requests use `reqwest` with `rustls`. The core SSE parser bounds
//! event framing before the provider adapter decodes each event. Native
//! Ollama uses bounded NDJSON records and requires a final `done: true`.

mod chat_completions;
mod client;
mod env;
mod error;
mod transport;

#[cfg(all(test, any(feature = "openai", feature = "openai-responses")))]
#[path = "../tests/checked/receiver.rs"]
mod checked_receiver;

#[cfg(feature = "anthropic")]
#[cfg_attr(docsrs, doc(cfg(feature = "anthropic")))]
mod anthropic;
#[cfg(feature = "google")]
#[cfg_attr(docsrs, doc(cfg(feature = "google")))]
mod google;
#[cfg(feature = "mistral")]
#[cfg_attr(docsrs, doc(cfg(feature = "mistral")))]
mod mistral;
#[cfg(feature = "ollama")]
#[cfg_attr(docsrs, doc(cfg(feature = "ollama")))]
mod ollama;
#[cfg(feature = "openai")]
#[cfg_attr(docsrs, doc(cfg(feature = "openai")))]
mod openai;
#[cfg(feature = "openai")]
#[cfg_attr(docsrs, doc(cfg(feature = "openai")))]
mod vllm;
#[cfg(feature = "openai")]
mod zllmi;

pub use chat_completions::{ChatCompletionsClient, ChatCompletionsConfig, DEFAULT_TIMEOUT};
pub use client::ProviderClient;
pub use error::{ClientError, StatusBody};
pub use transport::ChatStream;

#[cfg(feature = "anthropic")]
#[cfg_attr(docsrs, doc(cfg(feature = "anthropic")))]
pub use anthropic::{AnthropicClient, AnthropicConfig};
#[cfg(feature = "google")]
#[cfg_attr(docsrs, doc(cfg(feature = "google")))]
pub use google::{GoogleClient, GoogleConfig};
#[cfg(feature = "mistral")]
#[cfg_attr(docsrs, doc(cfg(feature = "mistral")))]
pub use mistral::{mistral_config, MistralClient};
#[cfg(feature = "ollama")]
#[cfg_attr(docsrs, doc(cfg(feature = "ollama")))]
pub use ollama::{ollama_config, ollama_native_config, OllamaClient, OllamaNativeClient};
#[cfg(feature = "openai")]
#[cfg_attr(docsrs, doc(cfg(feature = "openai")))]
pub use openai::{
    hugging_face_config, kimi_config, llama_cpp_config, omlx_config, openai_config, qwen_config,
    LlamaCppClient, OpenAiClient,
};
#[cfg(feature = "openai")]
#[cfg_attr(docsrs, doc(cfg(feature = "openai")))]
pub use vllm::{vllm_config, VllmClient};
#[cfg(feature = "openai")]
#[cfg_attr(docsrs, doc(cfg(feature = "openai")))]
pub use zllmi::ZllmiClient;

/// Request, response and stream types shared with the provider adapters.
pub use llmserde_providers::types;

pub use llmserde_providers::types::{ChatRequest, ChatResponse};

pub use llmserde_providers::wire_controls;
/// The conversion traits and adapters this crate builds on.
///
/// Reach for these to configure a [`ChatCompletionsClient`] for a provider that
/// has an adapter but no alias here.
pub use llmserde_providers::{convert, providers};

/// Wire requirements from the deployment's selected binding revision.
#[derive(Clone)]
pub struct WireBinding {
    /// Destination and API expected by this binding.
    pub surface: wire_controls::WireSurface,
    /// Exact model identifier selected by the binding owner.
    pub model: String,
    /// Provider-owned requirements for the serialized native request.
    pub controls: wire_controls::WireControls,
}

/// Assemble an ordered stream of Chat chunks.
pub use llmserde_providers::stream;

#[cfg(feature = "openai-responses")]
#[cfg_attr(docsrs, doc(cfg(feature = "openai-responses")))]
pub mod responses;

#[cfg(feature = "openai-responses")]
pub use responses::{ResponseStream, ResponsesClient, ResponsesConfig};

/// Configurable HTTP buffering limits.
pub use transport::ResponseLimits;

pub use client::ClientConfiguration;
/// Validate a caller-supplied HTTP endpoint root without connecting.
pub use transport::validate_base_url;
