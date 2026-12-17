# Hugging Face Inference Providers

The `hugging-face` profile calls Hugging Face's Chat Completions router using the
existing `openai` feature and adapter. It is a named deployment configuration,
not another wire protocol. No Hugging Face SDK is required.

## Rust

```rust,no_run
use llmserde_client::{OpenAiClient, ProviderClient, ChatRequest};
use llmserde_client::types::{Message, Content, Role};
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let client = OpenAiClient::hugging_face(std::env::var("HF_TOKEN")?)?;
let request = ChatRequest {
    // Set HF_MODEL to a currently served owner/model:provider pair.
    model: std::env::var("HF_MODEL")?,
    messages: vec![Message {
        role: Role::User,
        content: Content::Text("Return a JSON object with a greeting field.".into()),
        ..Default::default()
    }],
    ..Default::default()
};
let response = client.chat(&request).await?;
// Inspect finish/refusal information before accepting content. `raw` retains
// the decoded JSON value; canonical serialization does not include `raw`.
println!("{:?}", response.choices);
# Ok(())
# }
```

The library constructor accepts the token explicitly; `HF_TOKEN` is the caller's
convention, not an implicit environment lookup. For endpoint/timeout/body-limit
overrides, use `OpenAiClient::new(hugging_face_config().with_api_key(token)...)`.
The default endpoint is `https://router.huggingface.co/v1/chat/completions`.

## CLI

With the CLI's `openai` feature installed, configure `HF_TOKEN` securely in your
environment, then choose a currently served model and explicit upstream:

```sh
export HF_MODEL='owner/served-model:provider'
llmserde-cli chat --provider hugging-face --model "$HF_MODEL" 'Return a JSON greeting.'
llmserde-cli stream --provider hugging-face --model "$HF_MODEL" 'Say hello.'
```

`owner/served-model:provider` is a placeholder, not a claimed available model.
Choose a current pair in the [HF playground](https://huggingface.co/playground).
The CLI reads `LLMSERDE_HF_TOKEN`, then `HF_TOKEN`; `--api-key-env VAR` overrides
both. It never falls back to OpenAI credentials. `--base-url` explicitly overrides
the endpoint and will receive the selected token. `--timeout` bounds the request.
The token needs Hugging Face Inference Providers permission. Calls may incur costs.

Use `--request` for canonical multi-turn messages, tools and `response_format`.
The CLI's `chat --schema` validates the answer locally; it does not request
provider-side constrained generation. Keep the original application schema for
local validation even when sending a provider constraint.

## Scope and evidence

This profile covers Chat Completions through the router, including its SSE stream.
It does not claim every Hub model, every task, dedicated Inference Endpoints,
HF's Responses API, or every upstream's schema/tool support. The caller supplies
the model identifier verbatim. Pin an explicit `:provider` suffix for attributable
observations; an unsuffixed model can leave upstream selection to the router.
Even a fixed pair does not freeze model weights or a deployment version.

Offline tests are project-authored synthetic exchanges derived from the documented
HTTP shape. `tests/hugging_face.rs` checks URL/name/wire identity, credential
redaction, explicit upstream selection, exact request schema forwarding, retained
raw JSON, and terminal-marker enforcement. The CLI's same-named test exercises
an actual subprocess and loopback server, HF credential selection, and refusal
when HF credentials are absent. These are decoder/transport evidence, not proof
that a deployed model enforces strict schemas or tools.

Live status: **NOT RUN**. No model/provider pair is live-certified by these tests.
For a live observation record endpoint, exact requested/returned model, upstream,
date, source revision, request options, completion status and scoped assertions.
Do not infer live enforcement from HTTP success.

Primary source:
[Hugging Face Chat Completion contract](https://huggingface.co/docs/inference-providers/tasks/chat-completion).
It documents the router URL, HF token, model/provider suffix, streaming, tools
and response formats. Fixtures here are synthetic; no upstream sample is copied.

## What the profile-specific regressions establish

The extended loopback suite sends the same requests through the named HF profile
and the shared transport. It checks multimodal content and generation options,
JSON mode/schema forwarding, strict function definitions and tool selection,
assistant/tool continuation with stable IDs and exact embedded arguments,
reasoning and unknown assistant metadata, fragmented UTF-8/SSE arguments, the
usage-only final chunk, refusal retention, stream errors followed by DONE, and
429/Retry-After reporting. These are synthetic fixtures derived from the linked
Chat contract; no upstream payload was copied.

Request transmission proves what llmserde sends, not what an upstream model
enforces. Unknown assistant metadata survives the tested non-streaming
continuation; arbitrary streaming metadata is not generically merged. The stream
accumulator assembles its documented fields. A native `[DONE]` marker establishes
protocol termination, not successful model completion; the installed CLI also
requires successful finish evidence. The caller still owns application policy,
original-schema validation and whether a proposed tool call should execute.

The profile uses the same configurable bounds, timeout, no-redirect policy,
backpressure and cancellation implementation as OpenAI-compatible clients; it
adds no alternative HTTP stack, retry loop or model routing logic. HF's documented
Chat surface is the scope here. Other inference tasks and native Responses are
separate integrations, not implicitly supported by a Chat profile.
