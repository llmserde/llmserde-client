# Changelog

All notable changes to `llmserde-client` are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0](https://crates.io/crates/llmserde-client/0.1.0)

The HTTP transport layer for the `llmserde` family: everything up to
`llmserde-providers` can turn a canonical request into a provider's wire
shape, and this crate sends it.

### Fixed

- Pins providers `2b5c793952a294a9c5aa6d6fb3ef34d513e113e6` for Ollama
  compatible reasoning conversion. Loopback tests cover response retention,
  assistant-history encoding, split UTF-8 and terminal failures; transport
  implementation and the separate native Ollama route are unchanged.

### Added

- OpenRouter HTTP-200 in-band error regression coverage through the existing
  OpenAI codec and transport: partial/error-first output, split UTF-8 and
  trailing terminal/success events. Initially verified with providers
  `9f439ca267f6532981e15f48ba28ae37ba29c4da` for its bounded diagnostic fix;
  no transport or new provider profile is introduced. Live routes remain untested.
- `omlx_config(base_url)`: explicit oMLX Chat deployment profile using the
  existing OpenAI codec and HTTP/SSE transport. Covered by synthetic loopback
  tests; no live oMLX/model verification or coverage of its other APIs. See
  [docs/OMLX.md](docs/OMLX.md).

- `ProviderClient` trait (`chat`, `chat_stream`, `name`, `wire_surface`) and
  `ChatCompletionsClient<P>`, one generic client for every provider whose chat
  endpoint is a single POST URL, parameterised by the `llmserde-providers`
  adapter that speaks its dialect. Aliased as `OpenAiClient`, `MistralClient`,
  `OllamaClient` and `LlamaCppClient`.
- `AnthropicClient` and `GoogleClient`, which need their own clients because
  Anthropic authenticates with `x-api-key` and Gemini encodes the model and
  the streaming mode in the URL path.
- `OpenAiClient::openai_compatible` for gateways that reimplement the OpenAI
  API, reporting `openai` as their wire surface since that names the contract
  their bytes are held to rather than who is hosting them.
- Named deployment profiles: `OpenAiClient::hugging_face` for the Hugging
  Face Inference Providers Chat Completions router (see
  [docs/HUGGING_FACE.md](docs/HUGGING_FACE.md)), and `OpenAiClient::qwen` /
  `OpenAiClient::kimi` for Alibaba Model Studio and Moonshot's Chat endpoints
  (see [docs/QWEN_KIMI.md](docs/QWEN_KIMI.md)). All three reuse the `openai`
  feature and add no codec, routing or retry logic of their own.
- Native `OllamaNativeClient` for Ollama's `/api/chat` NDJSON endpoint,
  independent of the OpenAI-compatible SSE `OllamaClient` (see
  [docs/OLLAMA_NATIVE.md](docs/OLLAMA_NATIVE.md)).
- Native OpenAI Responses support behind the independent `openai-responses`
  feature: `ResponsesClient`, `ResponsesConfig`, `ResponseStream`, native
  request/response/event types, and premature-EOF errors. This surface does
  not implement the Chat-only `ProviderClient` trait.
- Anthropic server-tool declarations (`set_anthropic_tools`) alongside a
  canonical request, native block retention in `anthropic_content`, streaming
  block events in `anthropic_event`, and `StreamAccumulator` reconstruction
  with `clear_anthropic_content` for replaying canonical edits instead of a
  captured snapshot.
- `ClientError` with `should_retry`, `retry_after` and `status`. It
  classifies; it does not retry or wait. `ChatResponse::raw` carries the
  exact JSON value a non-streaming call decoded from.
- Configuration from the environment: an `LLMSERDE_`-prefixed name is read
  before the vendor's conventional one, and an exported-but-empty variable
  counts as unset.
- Per-provider features, `default = ["openai"]`.

### Streaming and transport

- SSE streaming over `llmserde`'s frame parser and each provider's own
  decoder, so the bounds the parser enforces against a truncated or hostile
  stream apply to every provider. The stream channel is bounded, and
  dropping the receiver stops the transfer; the shared SSE pump also cancels
  idle transfers when the receiver is dropped and reports oversized
  assembled events instead of silently discarding them.
- Configurable `ResponseLimits`: non-streaming success bodies default to
  16 MiB and error bodies to 64 KiB, with HTTP status and retry metadata
  retained even when capture fails.
- Clean HTTP EOF finalizes SSE framing and enforces provider-specific
  completion: `[DONE]` for OpenAI-compatible chat, `message_stop` for
  Anthropic, and finish reasons for all observed Google candidates. Native
  Responses requires a terminal event, which may represent failed or
  incomplete model execution; receipt is not success. Partial UTF-8 and
  unfinished SSE events produce errors, not silent drops.

### Configuration and security

- Credential headers are marked sensitive for formatters that honor that
  flag, and a key that cannot go in a header is rejected at construction
  without being echoed into the error.
- Client `Debug` output and endpoint/transport error messages redact
  configured URLs and caller-supplied strings, including extra headers.
- HTTP redirects are disabled for every client, so custom credential headers
  cannot follow a redirected endpoint.

### Tooling

- Pinned workflow actions and the release SBOM generator; CI rejects movable
  action references.
- OpenAI documentation examples compile correctly with provider features
  disabled.
- [`examples/acceptance_chain.rs`](examples/acceptance_chain.rs): an offline
  synthetic recipe keeping native Responses representation, complete parser
  acceptance/rejection envelopes and a separate original-schema check
  distinct from one another.

### Recipes: `recipes/mcp-host`

- One Rust MCP host recipe, exercised offline with `rmcp 3.13.0`, protocol
  revision `2026-07-28`, in-process transport. A standalone package, excluded
  from this workspace and asserted out of the library graph by
  `tests/layering.rs`. Ten fixture cases and three policy-flip negative
  controls, all offline.
- Projects tool schemas with `llmserde-jsonschema`'s
  `normalize_for_constrained_output_with_report` and records the issues
  alongside the digest of the schema actually shown to the model, keeping
  that projection distinct from validation against the original
  `inputSchema`.
- Enforces RFC 0005's whole-input strict JSON for native argument text with
  `HostPolicy::argument_profile` (`ArgumentProfile::NativeStrict` by default,
  `TextAdmission` for model prose), read from the parser's own acceptance
  report since the core parser has no strict profile of its own.
- `NativeStrict` accepts the JSON whitespace RFC 8259 section 2 allows around
  a value, measuring the prefix and suffix either side of the parser's
  selected span rather than demanding the whole input; pins
  `contract_version` to `acceptance-report/0.1`; and allowlists
  `extract_candidate` as the only permitted transformation operation rather
  than denylisting known codes, so an unfamiliar operation is never assumed
  harmless.
- Validates the accepted, uncoerced value against the original `inputSchema`
  before typed deserialization, then revalidates the typed value against the
  same schema, and checks the proposed tool name and schema digests against
  the binding recorded at `tools/list` time.

### Not included, deliberately

Retry loops, backoff, model aliases, conversation state, tools, and any form
of orchestration. See the boundary section of `README.md`;
`tests/layering.rs` asserts it in both directions.
