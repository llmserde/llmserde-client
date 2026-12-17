# Qwen and Kimi Chat profiles

These named configurations reuse OpenAI Chat conversion, bounded HTTP/SSE
transport, cancellation and error classification. They add no codec, model
catalog, routing, retries or tool execution. Feature: `openai`.

```rust
use llmserde_client::{OpenAiClient, ProviderClient};
fn main() -> Result<(), Box<dyn std::error::Error>> {
let qwen = OpenAiClient::qwen(
    std::env::var("LLMSERDE_QWEN_BASE_URL")?,
    std::env::var("DASHSCOPE_API_KEY")?,
)?;
let kimi = OpenAiClient::kimi(std::env::var("MOONSHOT_API_KEY")?)?;
assert_eq!(qwen.wire_surface(), "openai");
assert_eq!(kimi.name(), "kimi");
// Supply the exact model and messages in a ChatRequest; these constructors do
// not invoke a model. Keep the returned assistant Message for continuation.
Ok(())
}
```

Qwen requires the complete **region/workspace base URL**, including
`/compatible-mode/v1`. Obtain it from the same console region as the key. There
is deliberately no global Qwen default or guess from a model name. The upstream
page currently has differing Beijing entries between its table and migration
note; this profile avoids encoding that discrepancy as an endpoint builder.
Kimi defaults to `https://api.moonshot.ai/v1`; use
`OpenAiClient::new(kimi_config().with_base_url(...).with_api_key(...))` for a
separately identified deployment. No OpenAI environment lookup occurs in these
constructors. Neither profile implements native Responses or other vendor APIs.

## Continuing a Chat turn

The client forwards the caller's model-specific options in `ChatRequest.extra`.
Use only the options for the selected deployment. Preserve the assistant
message, reasoning, tool IDs and argument strings when continuing. The caller
supplies tool results. Check stream completion and errors before replaying a
turn, even if the arguments look complete.

For [Qwen4-Max summarized thinking](https://www.alibabacloud.com/help/en/model-studio/cot-summary),
set `enable_thinking: true`, `thinking_display: "summarized"` and
`preserve_thinking: true` on each request. The summary arrives in
`reasoning_content`. A separate delta can carry one complete opaque
`encrypted_content` string, even when the frame has no text. Keep this value
unchanged on the corresponding assistant message, including tool-call turns.
It can be absent, for example when no thinking was generated.

For both ordinary Chat replies and accumulated streams the string is in
`message.extra["encrypted_content"]`. The shared Chat accumulator retains one
value per choice, ignores nulls and tolerates identical repeats. Conflicting
strings or other non-null types suppress that field. Check
`accumulator.has_invalid_encrypted_content(choice_index)` before consuming
the accumulator to distinguish these cases from absence. The index is the wire
choice index. If the check reports a conflict, stop and inspect the original
frames before continuing. This rule does not merge fragments or interpret the
contents.

For [Kimi K3.1 Pro](https://platform.kimi.ai/docs/guide/use-thinking-models),
omit `thinking`. Reasoning is always on. Select `reasoning_effort` if needed
(`low`, `high` or `max`). K3.1 Pro and K3 require the complete assistant
message with returned `reasoning_content` for continuation. Model-specific
settings differ on earlier generations. Keep the original response or frames
if exact wire shape matters. Canonical serialization can change field presence,
and the accumulator does not retain every extension.

Tests in `tests/qwen_kimi.rs` use project-authored synthetic loopback responses:
profile identity, region path, dedicated authorization, separate model options,
schema forwarding, assistant-message continuation, a textless encrypted frame,
fragmented UTF-8/reasoning/tool arguments, usage, incomplete streams and provider
errors. These are client-path
tests, not new canonical corpus cases or live-provider observations. Arbitrary
stream metadata preservation and universal strict schema enforcement are not
claimed. Native response JSON remains available in the client's in-memory `raw`.

**Live Qwen/Kimi checks: NOT RUN.** Record endpoint/region/workspace, model, date,
request options and observed completion before promoting deployment claims.

Primary contracts:
[Alibaba Chat compatibility](https://www.alibabacloud.com/help/en/model-studio/compatibility-of-openai-with-dashscope)
and [Kimi thinking/continuation](https://platform.kimi.ai/docs/guide/use-thinking-models).
