# llmserde-client

LLMSerde parses untrusted LLM output into typed objects with an audit report.

Send canonical requests to model providers over HTTP. The example inspects local configuration without sending a request or using an API key.

## Install

In a Rust project, add the [published crate](https://crates.io/crates/llmserde-client/0.1.0).

```sh
cargo add 'llmserde-client@=0.1.0'
```

Save this as `src/main.rs` and run `cargo run`.

```rust
use llmserde_client::{OpenAiClient, ProviderClient};

fn main() {
    let url = "http://127.0.0.1:8080/v1";
    let client = OpenAiClient::openai_compatible(url).unwrap();
    let config = client.configuration().unwrap();
    assert!(!config.credential_present);
    println!("{} at {}", client.wire_surface(), config.base_url);
}
```

[API documentation](https://docs.rs/llmserde-client/0.1.0/llmserde_client/) · [LLMSerde quickstarts](https://llmserde.org/getting-started.html)

## Calling a model

The rest of the family stops one step short of a model call. [`llmserde`] makes
JSON acceptance and SSE framing inspectable. [`llmserde-providers`] turns a canonical
`ChatRequest` into whatever a given vendor wants to receive, and turns the
answer back into a canonical `ChatResponse`. Neither of them speaks HTTP, and
that is deliberate — a format layer that reaches for a socket cannot be
audited, embedded, or compiled for a target that has no network.

So anyone who reached the end of `llmserde-providers` and wanted to actually
send the request had to write the HTTP layer themselves. This crate is that
layer, and nothing more.

```rust,no_run
use llmserde_client::{OpenAiClient, ProviderClient};
use llmserde_client::types::{ChatRequest, Content, Message, Role};

let client = OpenAiClient::openai(std::env::var("OPENAI_API_KEY")?)?;

let request = ChatRequest {
    model: std::env::var("OPENAI_MODEL")?,
    messages: vec![Message {
        role: Role::User,
        content: Content::Text("Say hello.".into()),
        ..Default::default()
    }],
    ..Default::default()
};

let response = client.chat(&request).await?;
```

Streaming is the same call with a different name:

```rust,no_run
let mut stream = client.chat_stream(&request).await?;
while let Some(chunk) = stream.recv().await {
    let chunk = chunk?;
    // canonical ChatStreamChunk, in arrival order
}
```

Those are the two methods of the canonical Chat API. Native Responses has its
own methods and types, described below.

## What is deliberately not here

The boundary is the point of the crate, so it is worth stating as a list rather
than leaving to be discovered.

**Retry loops and backoff.** `ClientError::should_retry` classifies a failure
and `ClientError::retry_after` reports the wait the provider asked for. Neither
waits. How many times to retry, how long to wait, and whether the operation is
safe to repeat at all depend on what the call was part of, and this crate does
not know that.

**Model aliases.** The model string is sent as given. Resolving `"audit"` to a
particular model is an application deciding which judgment it wants, not a
transport concern.

**Conversation state, tools, agents, graphs, routing, approval, scheduling.**
Composing model calls into application behaviour is a layer above this one.
Mixing the two is exactly what makes an HTTP client impossible to embed.

**Trace and payload capture.** `ChatResponse::raw` retains the parsed JSON value a
non-streaming call decoded from (not original wire bytes), which is what makes a surprising answer
diagnosable. There is no general observer hook for streaming frames: abstraction
is earned by the second structurally different implementation, and the client exposes native Responses events directly.

Native response types are decoded from the original response bytes before a
`raw` JSON value is retained. This preserves their duplicate-known-field
checks; it is not a universal duplicate-key check for all native objects or
unknown metadata. Chat argument strings retain the supplied argument text.
Native object-valued arguments (for example Gemini `args` or Anthropic `input`)
are decoded and re-encoded during conversion: parsing that string cannot
recover original argument bytes, duplicate members, whitespace or key order.
Validate an already decoded value directly when source text is unavailable.

The line, in one sentence: **this crate knows how to execute one model
interaction correctly. It does not know why, when, or as part of what.**

## Providers

Each is behind a feature, and `default = ["openai"]` — a caller who only talks
to Anthropic should not be compiling the OpenAI adapter.

| Feature | Clients | Why it is shaped that way |
|---|---|---|
| `openai` | `OpenAiClient`, `LlamaCppClient`, `VllmClient` | one POST URL; provider-owned codecs |
| `mistral` | `MistralClient` | one POST URL |
| `ollama` | `OllamaClient` | one POST URL |
| `anthropic` | `AnthropicClient` | authenticates with `x-api-key` |
| `google` | `GoogleClient` | model and streaming mode live in the URL path |

The first three are the same generic `ChatCompletionsClient<P>` with a different
adapter and base URL. Only the last two need their own client, and the table
says why.

`OpenAiClient::openai_compatible` configures an endpoint implementing the
supported OpenAI Chat Completions surface, such as a gateway or self-hosted
server. Compatibility still depends on that endpoint's fields and behavior:

```rust,no_run
let client = OpenAiClient::openai_compatible("https://openrouter.ai/api/v1")?;
```

Endpoints configured through `OpenAiClient::openai_compatible` report `openai`
from `wire_surface()`. That method names the contract the bytes are held to,
not who is hosting them, which is what lets a captured payload be checked
against the [conformance corpus].

### Local zLLMi

`ZllmiClient::new(port, model, revision, timeout)` implements `ProviderClient` for zLLMi's buffered loopback Chat endpoint. The default `openai` feature supplies the wire codec. Each call checks that the loaded checkpoint matches the configured model and revision and advertises Chat. The client sends one greedy text request and checks the receipt's text, token counts, termination and applied deadline. On a single-device server it checks the device session. On a deployment it checks the epoch, plan ID and worker sequence reset. The full receipt is available in `ChatResponse.extra["zllmi_receipt"]`. A token-limit exit is returned as `FinishReason::Length`. The caller decides whether the reply satisfies its schema and application policy.

The example emits one checked receipt on standard output. It accepts a port, model ID, 40-character checkpoint revision, output-token limit, timeout in milliseconds and user text. [Runnable example](examples/zllmi_chat.rs)

### vLLM through the existing Chat transport

Build `VllmClient::new(vllm_config(base_url))` with your server's `/v1` base URL,
supply its served model name, and add a Bearer key if required. The `openai`
feature includes this named codec: `llmserde-providers` converts vLLM's native
reasoning field; `llmserde-client` supplies the existing HTTP transport. The
[vLLM integration guide](docs/VLLM.md) and [runnable example](examples/vllm_chat.rs)
keep server configuration separate from original-schema validation and typed
objects. Focused loopback tests cover request forwarding, completion/refusal,
stream truncation, reasoning and tool-argument assembly. The
[13 October local matrix](docs/TRANSPORT-VERIFICATION.md#local-qwen-matrix-13-october-2026)
also exercised one identified vLLM/Qwen deployment alongside Ollama and upstream
llama.cpp. This is scoped Chat Completions compatibility, not coverage of every
vLLM API, model or deployment.

### oMLX through the existing Chat transport

`OpenAiClient::new(omlx_config(base_url))` selects an explicit oMLX `/v1` endpoint;
add `.with_api_key(...)` when required. The profile reuses OpenAI Chat conversion,
including `reasoning_content` and absent-content tool replies. It adds no server
dependency or core feature. See the [oMLX guide](docs/OMLX.md) for source-derived
wire cases, loopback tests and the distinction between decoded replies and
application acceptance. Live oMLX/model verification is **NOT RUN**; other oMLX
APIs are outside this profile.

## Native OpenAI Responses

Enable `openai-responses` independently of the default `openai` Chat feature.
This surface uses native request, response and event types; it does not
implement the Chat-only `ProviderClient` trait.

```rust,no_run
use llmserde_client::{ResponsesClient, responses::ResponseRequest};

let client = ResponsesClient::openai(std::env::var("OPENAI_API_KEY")?)?;
let mut request = ResponseRequest::new("YOUR_MODEL_ID", "Say hello.");
request.store = Some(false);
let response = client.respond(&request).await?;
let mut events = client.respond_stream(&request).await?;
while let Some(event) = events.recv().await {
    let event = event?; // native lifecycle, tool, reasoning or unknown event
}
```

`ResponsesConfig` configures a base URL (including `/v1`) and timeout.
`ResponsesClient::from_env` uses the OpenAI environment variables below.
`respond` forces `stream: false`; `respond_stream` forces `true`, without
mutating the supplied request. Failed/incomplete responses and terminal error
events remain native values for the caller to inspect. A stream that closes
before a terminal event returns `ClientError::Stream`.

### Keep generation, parsing and schema checks separate

The [offline synthetic acceptance-chain example](examples/acceptance_chain.rs)
retains the native Responses representation alongside the **complete** parser
acceptance or rejection envelope and a separate check against the **original**
application schema. Run it without credentials or a model endpoint:

```sh
cargo run --locked --example acceptance_chain --features openai-responses
cargo test --locked --example acceptance_chain --features openai-responses
```

This application recipe requires a completed generation without refusal/error,
then exactly one completed assistant message containing one text part. Multiple
JSON candidates are explicitly rejected; separate messages are never silently
concatenated. Reasoning, caller-function calls and provider-executed tool items
remain distinct native protocol data. The example executes no tools.

Parser acceptance does not establish schema conformance. The separate local
Draft 2020-12 validator checks the original bounded schema, with format assertion
disabled and no remote reference retrieval. Provider-oriented schema generation
or constraints sent in a request do not replace this check. The validator is a
dev dependency, not part of the client's production dependency graph.

A consumer refusing recovery keeps the parser's original `recovered`
disposition. The offline parser report still says provider evidence is
unavailable, schema checks were not run **by the parser**, and preservation is
unknown; the surrounding application record carries the distinct evidence.
Native JSON re-serialization is not original wire-byte preservation. This
synthetic example prints payloads for inspection; applications must choose their
own confidential evidence storage and logging policy.

This is an integration recipe, not a fix to any agent runtime. It demonstrates
neither live provider support nor application authorization or business
correctness.

The priority launch surfaces are OpenAI Chat, OpenAI Responses and Anthropic.

### Anthropic server tools and response replay

With the `anthropic` feature, native server-tool declarations can accompany a
canonical request without turning server execution into a caller tool call:

```rust,ignore
use llmserde_client::providers::anthropic::set_anthropic_tools;

set_anthropic_tools(&mut request, vec![serde_json::json!({
    "type": "web_search_20250305", "name": "web_search", "max_uses": 1
})])?;
let response = client.chat(&request).await?;
let native_blocks = &response.choices[0].message.extra["anthropic_content"];
```

These versioned declarations are sent to Anthropic; endpoint availability,
model support and any provider charges remain the caller's responsibility.
Only caller-executed `tool_use` blocks appear in `message.tool_calls`.
Server-tool calls, results, citations and unknown block fields remain in the
ordered `anthropic_content` JSON value, including when the response is serialized.
This is JSON-value retention, not preservation of original wire bytes.

Streaming chunks carry native block events in
`choice.delta.extra["anthropic_event"]`. An explicitly used
`llmserde_client::stream::StreamAccumulator` reconstructs native content;
the streaming decoder itself does not retain the full text or argument history.
An accumulator necessarily retains the response that the caller asks it to build.
Incomplete inputs or unrecognized delta effects remain visible through
`anthropic_content_incomplete`, `anthropic_partial_blocks` or
`anthropic_unapplied_events`; an incomplete reconstruction is refused for replay.

When replaying an assistant message to Anthropic, its `anthropic_content`
snapshot takes precedence over reconstructed canonical text and tool calls.
To send canonical edits instead, first call
`clear_anthropic_content(&mut message)` from the same provider module.
Generation status still needs inspection: receipt of a terminal event does not
turn a refusal, token limit or `pause_turn` into completed application work.
llmserde does not execute tools or automatically continue a paused generation.

The server-tool path is exercised with synthetic loopback HTTP responses,
fragmented stream arguments and replay assertions. These tests do not claim
live availability or provider enforcement of tool settings.
Other available adapters have limited evidence; see the
[family support policy](https://github.com/llmserde/llmserde/blob/main/docs/SUPPORT.md).

## Configuration

Every client takes an explicit config, and most also read the environment:

```rust,no_run
// Explicit.
let client = AnthropicClient::new(
    AnthropicConfig::new(key)
        .with_base_url("https://gateway.internal/anthropic")
        .with_timeout(Duration::from_secs(30)),
)?;

// From the environment, `Ok(None)` when this provider is not configured there.
let client = AnthropicClient::from_env()?;
```

Each `from_env` reads an `LLMSERDE_`-prefixed name first and the vendor's own
conventional name second — `LLMSERDE_ANTHROPIC_API_KEY`, then
`ANTHROPIC_API_KEY`. The prefix is what lets a process point this crate at a
gateway without moving the `ANTHROPIC_API_KEY` that some other tool in the same
shell is also reading.

| Provider | Key | Base URL | Timeout |
|---|---|---|---|
| OpenAI | `LLMSERDE_OPENAI_API_KEY`, `OPENAI_API_KEY` | `LLMSERDE_OPENAI_BASE_URL`, `OPENAI_BASE_URL` | `LLMSERDE_OPENAI_TIMEOUT_SECS` |
| Anthropic | `LLMSERDE_ANTHROPIC_API_KEY`, `ANTHROPIC_API_KEY` | `LLMSERDE_ANTHROPIC_BASE_URL`, `ANTHROPIC_BASE_URL` | `LLMSERDE_ANTHROPIC_TIMEOUT_SECS` |
| Google | `LLMSERDE_GOOGLE_API_KEY`, `GOOGLE_API_KEY`, `GEMINI_API_KEY` | `LLMSERDE_GOOGLE_BASE_URL`, `GOOGLE_BASE_URL` | `LLMSERDE_GOOGLE_TIMEOUT_SECS` |
| Mistral | `LLMSERDE_MISTRAL_API_KEY`, `MISTRAL_API_KEY` | `LLMSERDE_MISTRAL_BASE_URL` | `LLMSERDE_MISTRAL_TIMEOUT_SECS` |
| Ollama | none | `LLMSERDE_OLLAMA_BASE_URL`, `OLLAMA_BASE_URL` | `LLMSERDE_OLLAMA_TIMEOUT_SECS` |
| llama.cpp | none | `LLMSERDE_LLAMA_CPP_BASE_URL` | — |

An exported-but-empty variable counts as unset: that is how a shell says "I
tried to unset this", and reading it as an empty API key produces a 401 that
looks like a revoked credential rather than a missing one.

## Checked model dispatch

Pass the deployment binding's model, surface and controls to `new_checked`.
Every call to this client checks the serialized native body after setting the
stream mode. The same buffer becomes the POST body.

```rust
use llmserde_client::{openai_config, OpenAiClient, WireBinding};
use llmserde_client::wire_controls::{WireControls, WireSurface};

let binding = WireBinding {
    surface: WireSurface::OpenAiChat,
    model: "gpt-4o".into(),
    controls: WireControls::default().with_store(false),
};
let client = OpenAiClient::new_checked(openai_config().with_api_key("fixture"), binding)?;
# Ok::<(), llmserde_client::ClientError>(())
```

| Configured base URL | Allowed route | Binding surface |
|---|---|---|
| `https://api.openai.com/v1` | `/chat/completions` | `OpenAiChat` |
| `https://api.openai.com/v1` | `/responses` | `OpenAiResponses` |
| `https://openrouter.ai/api/v1` | `/chat/completions` | `OpenRouterChat` |

`ResponsesClient::new_checked` takes a `ResponsesConfig` and the same
`WireBinding`. One trailing slash on the base URL is accepted. The checked
transport supplies JSON content type and configured bearer credentials when supplied (one RFC 6750 token).
HTTP supplies the authority, framing and default Accept header. Caller headers,
including attribution and routing overrides, are refused. Proxies, redirects,
automatic compression negotiation and transport retries are disabled.

The host's `ProviderClient` wrapper checks its current session, grants, consent
and binding terms immediately before each call, including a caller's retry.
Return `ClientError::PolicyRefused` to stop dispatch. An unsupported or
mismatched destination, header, model or control also refuses before sending.
Locality and hosted account terms require evidence from the deployment owner.
Checked Chat leaves `ChatResponse::raw` empty. Treat returned messages and
native Responses events as transient application data.

## Transport

HTTP is `reqwest` over `rustls`. Credential headers are marked sensitive for
formatters that honor that flag; the flag does not prevent an endpoint or proxy
from reading transmitted credentials. A key containing a newline is rejected
without being echoed. Client `Debug` and endpoint/transport error messages omit
configured URLs because their userinfo, paths or query parameters may contain
secrets. HTTP status errors display only the status. Explicitly call
`ClientError::status_body()` to read the bounded, potentially sensitive diagnostic.

Streaming is server-sent events, framed by `llmserde`'s own SSE parser and
decoded by the provider's adapter. That means the bounds the parser enforces
against a hostile or truncated stream apply to every provider here, and one pump
serves all of them — the differences between OpenAI's `[DONE]`, Anthropic's
typed events and Gemini's `alt=sse` are all in `llmserde-providers`, where the
conformance corpus can check them.

Non-streaming HTTP bodies default to a 16 MiB success limit and a 64 KiB error
limit. Configure these independently with `ResponseLimits` and
`with_response_limits` on each client configuration. An
oversized success body is a conversion error; an oversized error body retains
HTTP status and Retry-After with an explicit body-unavailable marker. SSE events
that exceed the assembler limit are errors, not silently skipped.

SSE has separate fixed defaults: a 1 MiB undrained frame buffer and an 8 MiB
assembled event-data limit. A single long `data:` line can hit the former well
before the latter. `ResponseLimits` does not raise these SSE limits. Current
`ClientError::Stream` classification returns `should_retry() == true` even for
a deterministic framing/size refusal. Treat that as a coarse hint, not proof
that repeating the same request will help; this client performs no retry.

HTTP redirects are disabled for every client, preventing custom credentials from
being forwarded to a redirected endpoint. Configuration and client `Debug`
output redact credentials and caller-supplied strings, including extra headers.

Clean HTTP EOF finalizes framing and must also satisfy the provider completion
contract: `[DONE]` for OpenAI-compatible chat, `message_stop` for Anthropic, and
finish reasons for all observed Google candidates. Native Responses requires a
terminal event, which may represent failed or incomplete model execution. The
low-level native client returns those states as data; receipt is not success.
Canonical Chat likewise retains finish reasons for the caller to assess. Partial UTF-8 and unfinished SSE events produce errors.
These transport properties are tested with HTTP fixtures separately from the
corpus of extracted provider payloads.

The stream channel is bounded. A consumer slower than the model becomes
backpressure on the socket rather than unbounded memory, and dropping the
receiver stops the transfer.

Native `/api/chat` is available through `OllamaNativeClient` and
`ollama_native_config()`. It uses NDJSON, with a per-record limit equal to
`ResponseLimits.success_bytes` (default 16 MiB, excluding LF). The final record
must end in LF and contain `done: true`; CRLF is accepted. Empty records, invalid
UTF-8/JSON, premature EOF and provider errors are failures. Receipt of `done`
is not a guarantee of successful generation: inspect `done_reason`/finish reason.
`OllamaClient` remains the separate OpenAI-compatible SSE surface.
See [the native journey](docs/OLLAMA_NATIVE.md) for scope and execution status.

## The family

| Crate | Repository | Role |
|---|---|---|
| [`llmserde`](https://github.com/llmserde/llmserde) | [llmserde/llmserde](https://github.com/llmserde/llmserde) | sanitization, truncation repair, SSE parsing |
| [`llmserde-typed`](https://github.com/llmserde/llmserde-typed) | [llmserde/llmserde-typed](https://github.com/llmserde/llmserde-typed) | smallest ergonomic typed API over `llmserde` |
| [`llmserde-providers`](https://github.com/llmserde/llmserde-providers) | [llmserde/llmserde-providers](https://github.com/llmserde/llmserde-providers) | canonical chat types and provider adapters |
| [`llmserde-client`](https://github.com/llmserde/llmserde-client) | [llmserde/llmserde-client](https://github.com/llmserde/llmserde-client) | HTTP transport and streaming |
| [`llmserde-jsonschema`](https://github.com/llmserde/llmserde-jsonschema) | [llmserde/llmserde-jsonschema](https://github.com/llmserde/llmserde-jsonschema) | JSON Schema generation helpers |
| [`llmserde-cli`](https://github.com/llmserde/llmserde-cli) | [llmserde/llmserde-cli](https://github.com/llmserde/llmserde-cli) | the shell surface: model calls, repair and extraction |
| `llmserde` (Python / Node) | [llmserde/llmserde-bindings](https://github.com/llmserde/llmserde-bindings) | PyO3 and NAPI native bindings |

With this crate the family is a complete model-I/O stack:

```text
llmserde-client      transport: send it, stream it back
      |
llmserde-providers   canonical types, provider conversion
      |
llmserde             JSON and SSE that survive a hostile response
```

An application can be built on those three and nothing else.

### Working on the family locally

The crates depend on each other through sibling `path` dependencies, so clone
them next to one another:

```bash
mkdir llmserde-family && cd llmserde-family
for repo in llmserde llmserde-providers llmserde-jsonschema \
            llmserde-typed llmserde-client llmserde-cli llmserde-bindings; do
  git clone "https://github.com/llmserde/$repo.git"
done
```

For a build pinned to a reviewed revision, check out the client at the full
commit SHA recorded by the consumer. Use that checkout's `release/manifest.json`
to select the SHAs for the adjacent `llmserde`, `llmserde-providers` and
`llmserde-jsonschema` directories. In a clean checkout, run
`python3 scripts/ci-siblings.py --check-siblings` from `llmserde-client`
before building the consumer with `cargo build --locked`. Cargo records the
versions of path dependencies in the lockfile. The checkout pins their source.

## Licence

MIT OR Apache-2.0.

[`llmserde`]: https://github.com/llmserde/llmserde
[`llmserde-providers`]: https://github.com/llmserde/llmserde-providers
[conformance corpus]: https://github.com/llmserde/llmserde-providers/tree/main/conformance


## Release verification scope

The manifest version identifies source intent, not registry availability. See
[launch status](https://github.com/llmserde/llmserde/blob/main/docs/LAUNCH.md)
for current publication evidence. The first-release priority is
OpenAI Chat, native Responses and Anthropic Messages. Configurable compatible
endpoints do not independently verify Qwen, Kimi or a gateway implementation.

The real loopback HTTP tests include fragmented UTF-8/CRLF, event and body
limits, clean premature EOF, timeout before and after headers, status/retry
metadata, disabled redirects, redaction, and socket-observed cancellation with
an idle or full bounded receiver. Native unsuccessful terminal events are
retained as protocol data. These synthetic tests make no live-provider claim.

### Hugging Face Inference Providers

`OpenAiClient::hugging_face(token)` and `hugging_face_config()` configure the
HF Chat Completions router using the existing `openai` feature. See the
[HF guide](docs/HUGGING_FACE.md) for explicit upstream selection, HF_TOKEN,
CLI usage and tested limits. Loopback evidence is available; live deployment
checks are **NOT RUN**. Model-specific tool/schema enforcement is not implied.

### Qwen, Kimi and offline configuration

`qwen_config(base_url)` / `OpenAiClient::qwen(base_url, key)` require the chosen
Model Studio region/workspace endpoint. `kimi_config()` / `OpenAiClient::kimi(key)`
use Moonshot's international Chat endpoint. Both reuse the `openai` feature.
See [profile scope and loopback evidence](docs/QWEN_KIMI.md); live checks remain
NOT RUN. Client constructors reject endpoint user-info, queries, fragments,
non-HTTP schemes and whitespace without echoing the URL in errors.

`ProviderClient::configuration()` exposes optional non-header configuration
metadata without invocation; external implementations default to unknown. It
reports credential presence, never its value or validity. Keep secrets out of
endpoint paths. `ResponsesConfig::configuration()` provides the native equivalent.

## Contact

General questions go to [hello@llmserde.org](mailto:hello@llmserde.org).
Report suspected vulnerabilities privately to [security@llmserde.org](mailto:security@llmserde.org).
