#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]
//! # llmserde-client
//!
//! **`llmserde-client` executes canonical `llmserde` requests against model
//! providers. It owns transport, not orchestration.**
//!
//! The rest of the family stops one step short of a model call:
//! [`llmserde`](https://docs.rs/llmserde) makes JSON acceptance and SSE framing
//! inspectable, and
//! [`llmserde-providers`](https://docs.rs/llmserde-providers) turns a canonical
//! [`ChatRequest`] into whatever a given vendor wants to receive and turns the
//! answer back. Neither of them speaks HTTP, deliberately. This crate is the
//! step between: it takes the native body the adapter produced, sends it, and
//! hands back a canonical [`ChatResponse`] or a stream of
//! [`ChatStreamChunk`](llmserde_providers::types::ChatStreamChunk).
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
//!     model: "gpt-4o-mini".into(),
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
//! Streaming is the same call with a different name, and yields canonical
//! chunks in arrival order:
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
//! ## What this crate does not do
//!
//! The boundary is the point of the crate, so it is worth stating as a list.
//! None of the following is here, and none of it is planned:
//!
//! - **Retry loops and backoff.** [`ClientError::should_retry`] classifies a
//!   failure and [`ClientError::retry_after`] reports what the provider asked
//!   for. Deciding how long to wait, how many times, and whether the operation
//!   is safe to repeat is the caller's, because only the caller knows what the
//!   call was part of.
//! - **Model aliases.** This crate sends the model string it is given. Mapping
//!   `"audit"` onto a particular model is an application's decision about which
//!   judgment it wants, not a transport concern.
//! - **Conversation state, tools, agents, graphs, routing, approval,
//!   scheduling.** Composing model calls into application behaviour is a layer
//!   above this one, and mixing the two is what makes an HTTP client
//!   un-embeddable.
//! - **Trace and payload capture.** [`ChatResponse::raw`] carries the exact
//!   JSON a non-streaming call decoded from, which is what makes a surprising
//!   answer diagnosable. A general observer hook for streaming frames is not
//!   here. Native Responses streaming exposes its own full events.
//!
//! ## Providers
//!
//! Each is behind a feature, and `default = ["openai"]`. Which client a
//! provider gets depends only on whether its endpoint fits the common shape.
//!
//! | Feature | Clients | Shape |
//! |---|---|---|
//! | `openai` | [`OpenAiClient`], [`LlamaCppClient`], [`VllmClient`], [`ZllmiClient`] | Chat Completions |
//! | `mistral` | [`MistralClient`] | one POST URL |
//! | `ollama` | [`OllamaClient`] | one POST URL |
//! | `anthropic` | [`AnthropicClient`] | `x-api-key` auth |
//! | `google` | [`GoogleClient`] | model and mode in the URL |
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
//! HTTP is `reqwest` with `rustls`. Streaming is server-sent events, framed by
//! `llmserde`'s own SSE parser and decoded by the provider's adapter, so the
//! bounds that parser enforces against a hostile or broken stream apply to
//! SSE provider here. Native Ollama uses bounded NDJSON records and requires
//! an explicit `done: true` record.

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

/// The canonical request, response and stream types, re-exported.
///
/// Re-exported rather than only documented: a caller of this crate needs
/// [`ChatRequest`] to say anything at all, and making them add
/// `llmserde-providers` to their manifest to name the type they are already
/// holding is friction with nothing behind it.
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

/// Accumulate received chunks without requiring a second dependency to name
/// the accumulator for this client's stream values.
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
