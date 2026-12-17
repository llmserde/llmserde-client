//! Buffered Chat on a local zLLMi server. Native admission remains authoritative.

use std::time::{Duration, Instant};

use async_trait::async_trait;
use llmserde_providers::providers::openai::OpenAi;
use serde::Deserialize;
use serde_json::Value;

use crate::chat_completions::decode_response;
use crate::transport::{build_http_client, ensure_success, map_reqwest_error, read_response_body};
use crate::types::{Content, FinishReason, Role};
use crate::{
    ChatRequest, ChatResponse, ChatStream, ClientConfiguration, ClientError, ProviderClient,
    ResponseLimits,
};

const MAX_BODY_BYTES: usize = 64 * 1024;

/// A model and checkpoint revision bound to one IPv4 loopback server.
/// Each accepted request performs one discovery GET and at most one generation POST.
/// Successful responses carry the full native execution receipt, including generated text.
#[derive(Clone)]
pub struct ZllmiClient {
    http: reqwest::Client,
    base: String,
    model: String,
    revision: String,
    timeout: Duration,
}

#[derive(Deserialize)]
struct Discovery {
    schema_version: u32,
    #[serde(flatten)]
    scope: Scope,
    generation_available: bool,
    model: LoadedModel,
    requests: Limits,
}

#[derive(Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
enum Scope {
    LoadedServer {
        device_session: String,
    },
    LoadedDeploymentEpoch {
        session: String,
        plan_id: String,
    },
    #[serde(other)]
    Unknown,
}

impl Scope {
    fn valid(&self) -> bool {
        match self {
            Self::LoadedServer { device_session } => lowercase_hex(device_session, 32),
            Self::LoadedDeploymentEpoch { session, plan_id } => {
                lowercase_hex(session, 32) && lowercase_hex(plan_id, 64)
            }
            Self::Unknown => false,
        }
    }

    fn matches_receipt(&self, receipt: &Value, revision: &str) -> bool {
        match self {
            Self::LoadedServer { device_session } => {
                receipt["device_session"].as_str() == Some(device_session)
                    && receipt["model_revision"] == revision
            }
            Self::LoadedDeploymentEpoch { session, plan_id } => {
                receipt["session"].as_str() == Some(session)
                    && receipt["plan_id"].as_str() == Some(plan_id)
                    && receipt["revision"] == revision
                    && receipt["worker_sequences_reset"] == true
            }
            Self::Unknown => false,
        }
    }
}

#[derive(Deserialize)]
struct LoadedModel {
    id: Option<String>,
    revision: Option<String>,
}

#[derive(Deserialize)]
struct Limits {
    chat_completions: bool,
    max_body_bytes: usize,
    max_prompt_bytes: usize,
    context_tokens: u32,
    max_new_tokens: u32,
}

fn lowercase_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl ZllmiClient {
    /// Bind an explicit local port and immutable checkpoint. Construction is offline.
    /// The timeout covers discovery, generation and response transfer together.
    pub fn new(
        port: u16,
        model: impl Into<String>,
        revision: impl Into<String>,
        timeout: Duration,
    ) -> Result<Self, ClientError> {
        let model = model.into();
        let revision = revision.into();
        if port == 0
            || model.trim().is_empty()
            || !lowercase_hex(&revision, 40)
            || !(1..=u128::from(u32::MAX)).contains(&timeout.as_millis())
        {
            return Err(ClientError::Config("expected a local port, model, 40-digit checkpoint revision and positive millisecond timeout within u32".into()));
        }
        Ok(Self {
            http: build_http_client(timeout, true)?,
            base: format!("http://127.0.0.1:{port}/v1"),
            model,
            revision,
            timeout,
        })
    }

    /// Attach an application-supplied 32-character lowercase hex attempt ID and verify its echo.
    /// It supplies correlation only. A caller issuing another attempt should supply a fresh ID.
    pub async fn chat_with_id(
        &self,
        request: &ChatRequest,
        id: &str,
    ) -> Result<ChatResponse, ClientError> {
        if !lowercase_hex(id, 32) {
            return Err(ClientError::PolicyRefused);
        }
        self.execute(request, Some(id)).await
    }

    async fn execute(
        &self,
        request: &ChatRequest,
        caller_id: Option<&str>,
    ) -> Result<ChatResponse, ClientError> {
        let start = Instant::now();
        if request.model != self.model {
            return Err(ClientError::PolicyRefused);
        }
        let (prompt_bytes, requested_output) = request_limits(request)?;
        let body = serde_json::to_vec(request).map_err(|_| ClientError::PolicyRefused)?;
        if body.len() > MAX_BODY_BYTES {
            return Err(ClientError::PolicyRefused);
        }
        let limits = ResponseLimits::default();
        let response = self
            .http
            .get(format!("{}/capabilities", self.base))
            .send()
            .await
            .map_err(map_reqwest_error)?;
        let bytes = native_body(response, limits).await?;
        let caps: Discovery = serde_json::from_slice(&bytes)
            .map_err(|_| ClientError::Conversion("invalid zLLMi capabilities".into()))?;
        let ceiling = requested_output.unwrap_or(caps.requests.max_new_tokens);
        if caps.schema_version != 1
            || !caps.scope.valid()
            || !caps.generation_available
            || !caps.requests.chat_completions
            || caps.model.id.as_ref() != Some(&self.model)
            || caps.model.revision.as_ref() != Some(&self.revision)
            || body.len() > caps.requests.max_body_bytes
            || prompt_bytes > caps.requests.max_prompt_bytes
            || ceiling == 0
            || ceiling > caps.requests.max_new_tokens
            || ceiling > caps.requests.context_tokens
        {
            return Err(ClientError::PolicyRefused);
        }
        let remaining = self
            .timeout
            .checked_sub(start.elapsed())
            .ok_or(ClientError::Timeout)?;
        let ms = u32::try_from(remaining.as_millis()).map_err(|_| ClientError::Timeout)?;
        if ms == 0 {
            return Err(ClientError::Timeout);
        }
        let mut post = self
            .http
            .post(format!("{}/chat/completions", self.base))
            .timeout(remaining)
            .header("content-type", "application/json")
            .header("x-zllmi-receipt", "full")
            .header("x-zllmi-timeout-ms", ms.to_string());
        if let Some(id) = caller_id {
            post = post.header("x-zllmi-request-id", id);
        }
        let response = post.body(body).send().await.map_err(map_reqwest_error)?;
        let bytes = native_body(response, limits).await?;
        let response = decode_response::<OpenAi>(&bytes, true)?;
        check_receipt(&response, &caps, caller_id, ms, ceiling)?;
        Ok(response)
    }
}

// A complete native JSON frame has an explicit length. Receipt truncation is an error
// even when the remaining bytes could be parsed as a stand-alone JSON value.
async fn native_body(
    response: reqwest::Response,
    limits: ResponseLimits,
) -> Result<Vec<u8>, ClientError> {
    let response = ensure_success(response, limits).await?;
    let declared = response
        .content_length()
        .ok_or_else(|| ClientError::Conversion("missing zLLMi response length".into()))?;
    let bytes = read_response_body(response, limits.success_bytes).await?;
    if bytes.len() as u64 != declared {
        return Err(ClientError::Conversion("incomplete zLLMi response".into()));
    }
    Ok(bytes)
}

// Refuse any canonical field that the native single-turn Chat route cannot preserve.
fn request_limits(request: &ChatRequest) -> Result<(usize, Option<u32>), ClientError> {
    if request.stream == Some(true)
        || request.temperature.is_some_and(|t| t != 0.0)
        || request.top_p.is_some()
        || request.stop.is_some()
        || request.response_format.is_some()
        || !request.tools.is_empty()
        || request.tool_choice.is_some()
        || !(1..=2).contains(&request.messages.len())
    {
        return Err(ClientError::PolicyRefused);
    }
    let mut max = request.max_tokens;
    for (name, value) in &request.extra {
        match name.as_str() {
            "n" if value.as_u64() == Some(1) => (),
            "max_completion_tokens" if max.is_none() => {
                max = Some(
                    value
                        .as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or(ClientError::PolicyRefused)?,
                );
            }
            _ => return Err(ClientError::PolicyRefused),
        }
    }
    if max == Some(0) {
        return Err(ClientError::PolicyRefused);
    }
    let mut total = 0;
    for (i, message) in request.messages.iter().enumerate() {
        let role = if i + 1 == request.messages.len() {
            Role::User
        } else {
            Role::System
        };
        let Content::Text(text) = &message.content else {
            return Err(ClientError::PolicyRefused);
        };
        if message.role != role
            || text.is_empty()
            || text.len() > MAX_BODY_BYTES
            || text.contains("<|")
            || message.name.is_some()
            || !message.tool_calls.is_empty()
            || message.tool_call_id.is_some()
            || message.reasoning_content.is_some()
            || message.cache_control.is_some()
            || !message.extra.is_empty()
        {
            return Err(ClientError::PolicyRefused);
        }
        total += text.len();
    }
    Ok((total, max))
}

fn check_receipt(
    response: &ChatResponse,
    caps: &Discovery,
    caller_id: Option<&str>,
    timeout_ms: u32,
    ceiling: u32,
) -> Result<(), ClientError> {
    let invalid =
        || ClientError::Conversion("zLLMi completion and execution receipt disagree".into());
    let [choice] = response.choices.as_slice() else {
        return Err(invalid());
    };
    let (Some(usage), Content::Text(text)) = (&response.usage, &choice.message.content) else {
        return Err(invalid());
    };
    let stop = match choice.finish_reason {
        Some(FinishReason::Stop) => "eos",
        Some(FinishReason::Length) => "max_new_tokens",
        _ => return Err(invalid()),
    };
    let receipt = response.extra.get("zllmi_receipt").ok_or_else(invalid)?;
    let revision = caps.model.revision.as_deref().ok_or_else(invalid)?;
    let caller_matches = match caller_id {
        Some(id) => receipt["caller_request_id"].as_str() == Some(id),
        None => receipt.get("caller_request_id") == Some(&Value::Null),
    };
    let matches_ids = |name: &str, expected: u32| {
        receipt[name].as_array().is_some_and(|ids| {
            ids.len() == expected as usize
                && ids
                    .iter()
                    .all(|id| id.as_u64().is_some_and(|n| u32::try_from(n).is_ok()))
        })
    };
    if response
        .id
        .as_ref()
        .and_then(|id| id.strip_prefix("chatcmpl-"))
        .is_none_or(|id| !lowercase_hex(id, 32))
        || response.extra.get("object").and_then(Value::as_str) != Some("chat.completion")
        || Some(&response.model) != caps.model.id.as_ref()
        || choice.index != 0
        || choice.message.role != Role::Assistant
        || !choice.message.tool_calls.is_empty()
        || choice.message.reasoning_content.is_some()
        || choice.reasoning_content.is_some()
        || choice
            .message
            .extra
            .get("refusal")
            .is_some_and(|v| !v.is_null())
        || receipt["event"] != "receipt"
        || !caps.scope.matches_receipt(receipt, revision)
        || receipt["model_id"] != response.model
        || receipt["request_timeout_ms"].as_u64() != Some(u64::from(timeout_ms))
        || !caller_matches
        || receipt["text"].as_str() != Some(text)
        || receipt["stop_reason"] != stop
        || usage.prompt_tokens == 0
        || usage.completion_tokens == 0
        || usage.completion_tokens > ceiling
        || (stop == "max_new_tokens" && usage.completion_tokens != ceiling)
        || usage.prompt_tokens.checked_add(usage.completion_tokens) != Some(usage.total_tokens)
        || usage.total_tokens - 1 > caps.requests.context_tokens
        || !matches_ids("prompt_ids", usage.prompt_tokens)
        || !matches_ids("generated_ids", usage.completion_tokens)
    {
        return Err(invalid());
    }
    Ok(())
}

#[async_trait]
impl ProviderClient for ZllmiClient {
    async fn chat(&self, request: &ChatRequest) -> Result<ChatResponse, ClientError> {
        self.execute(request, None).await
    }
    async fn chat_stream(&self, _: &ChatRequest) -> Result<ChatStream, ClientError> {
        Err(ClientError::PolicyRefused)
    }
    fn name(&self) -> &str {
        "zllmi"
    }
    fn wire_surface(&self) -> &str {
        "openai"
    }
    fn configuration(&self) -> Option<ClientConfiguration> {
        let limits = ResponseLimits::default();
        Some(ClientConfiguration {
            base_url: self.base.clone(),
            credential_present: false,
            timeout_secs: self.timeout.as_secs_f64(),
            success_body_bytes: limits.success_bytes,
            error_body_bytes: limits.error_bytes,
        })
    }
}
