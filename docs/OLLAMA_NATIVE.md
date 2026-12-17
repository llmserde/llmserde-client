# Native Ollama /api/chat

The `ollama` feature provides `OllamaNativeClient::new(ollama_native_config())`.
This is native NDJSON, separate from `OllamaClient`'s OpenAI-compatible SSE API.
Configuration uses the same redacted headers, redirect refusal, request timeout,
bounded success/error bodies and bounded stream channel as other clients.

On the compatible route, the providers adapter maps Ollama's `reasoning` to
canonical `reasoning_content` for responses and streaming deltas, and emits
`reasoning` for assistant history. Equal aliases represent one value; conflicting
non-null aliases or non-string reasoning fail. Before editing or removing
canonical reasoning, clear the retained `extra["reasoning"]` too. The accumulator
assembles modeled reasoning, not arbitrary native metadata. See
`tests/ollama_compatible.rs` for HTTP, UTF-8 fragmentation, continuation request
encoding and failure controls. This does not turn SSE into native NDJSON.

Request conversion belongs to `llmserde-providers::providers::ollama::OllamaChat`.
Canonical temperature, top_p, stop and max_tokens move under native `options`
(max_tokens becomes num_predict). Conflicting canonical/native values are
refused. JSON response formats move to native `format`; the original schema is
forwarded, not locally validated by the client. Thinking and tool-result names
are translated for continuation; tool calls remain caller-owned data. Explicit
native options remain available. Forced tool choice and strict tool enforcement
are refused because this integration cannot promise those constraints.

The stream requires LF/CRLF records and explicit `done: true`. Unterminated final
records, invalid JSON/UTF-8, oversized records and premature EOF fail. Empty lines
are refused by this client's defensive policy. Per-record cap is
`ResponseLimits.success_bytes`; this is not a cap on cumulative streamed output.
The stream stops at the first terminal record, error or receiver cancellation.
A terminal `length` reason remains incomplete generation, not successful output.
Canonical conversion retains modeled text/thinking/tools/usage, not every native
extension; nonstreaming `ChatResponse.raw` retains the parsed native JSON value.
This is not byte preservation or universal support for every model modality.

## Evidence and local execution

`tests/ollama_native.rs` exercises real loopback sockets. CLI's
`scripts/verify-ollama-native.py` exercises an installed binary, including parser
acceptance evidence and generation failure. Its default mode is synthetic.
`--model EXACT_LOCAL_TAG` enables local inference after checking `/api/tags`;
it records `/api/version`, model metadata and the executable hash. No downloads,
cloud requests, retry loops or tool execution are performed.

Loopback and fixture tests remain distinct from the
[9 October local Qwen execution](https://github.com/llmserde/llmserde/blob/main/docs/ACCEPTANCE-VERIFICATION.md#local-qwen-deployment-check-9-october-2026).
That check used Ollama 0.33.3 with Qwen 3 8B, this client's identified revision
and a source-built CLI, covering native and compatible Chat separately. Other
models/modalities, live tool continuation and final published artifacts inherit
no result from it.

Contracts consulted:
[Chat](https://docs.ollama.com/api/chat),
[streaming](https://docs.ollama.com/api/streaming).
Tests are project-authored synthetic fixtures, not captured deployment behavior.
