# Transport verification

## Initial transport gate (historical)

Executed locally on Linux x86_64 with Rust 1.98.1; minimum-toolchain checks
used Rust 1.88.0. These are synthetic loopback HTTP checks, not live provider
calls or public package installation evidence. Each family repository's
release manifest identifies the exact source revisions used for release;
changing dependencies requires repeating affected checks.

Commands from this repository:

```sh
cargo test --locked --all-features
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo +1.88.0 check --locked --all-targets --all-features
```

All passed: 58 unit/integration tests and 3 documentation tests. Transport tests
cover 18 cases, including independent success/error body caps, bounded SSE
events, malformed frames, incomplete UTF-8, CR-only EOF, missing terminators,
HTTP status and Retry-After metadata, and request timeouts. Credentials tests
cover redacted configuration/client formatting and 307/308 custom-header
redirect refusal.

The previous receiver-drop test merely waited without observing cancellation.
Its replacement keeps the HTTP response open and requires the server to observe
socket closure after the receiver is dropped. It runs both with an idle pump
and a full 32-item channel. A timeout fails the test if the producer remains
blocked on either network input or channel capacity. This proves observable
cancellation and the queue bound, not an operating-system socket-buffer bound.

Additional tests split a four-byte Unicode character at each interior byte and
split CRLF, report timeout after SSE headers, and retain failed/incomplete
native Responses terminal events as data. A native terminal event terminates
the protocol stream; it does not certify successful model execution. Assessing
that state remains the caller's responsibility. The CLI separately enforces its
final-output policy.

No HTTP/TLS transport implementation was changed by these checks. No
credentials, settings, remote workflows, registry publication, or paid calls
were used by these tests. Existing provider source mappings and their corpus
remain separate protocol evidence.

## Local Qwen matrix: 13 October 2026

Real local inference, separate from the synthetic tests above, exercised four
routes on a Ryzen 9 7900 / Radeon RX 9070 XT (16 GiB VRAM):

| Engine and route | Model | Execution |
|---|---|---|
| Ollama 0.33.3 native `/api/chat` | Existing Qwen3:8b Q4_K_M | Vulkan, NDJSON |
| Ollama 0.33.3 compatible `/v1/chat/completions` | Same GGUF | Vulkan, SSE |
| vLLM 0.31.0+rocm723 Chat | Qwen/Qwen3-4B BF16 | ROCm 7.2.3, SSE |
| Upstream llama.cpp `411d548515017ca75c2a12c39659b6e7e1551dd7` Chat | Same 8B GGUF | Vulkan, SSE |

The common tested source-built CLI was
`5334bf98e0da7ba68c780e419df8cc5cb50025ac`, with client
`0de86604d525fc34cc8db89168bbca0f0e2730c5`, providers
`2b5c793952a294a9c5aa6d6fb3ef34d513e113e6`, parser
`3b0b47d096e7013406812896c49b925f6f540643`, and jsonschema
`a9d5d13bc50ac0505efa0cd68fc7a712f8d58106`. These are identified source
artifacts, not registry-install results or an assertion that repository heads
form the same dependency graph.

All four routes passed the defined matrix: nonstream/stream structured JSON,
separate original-schema acceptance and rejection, captured-text replay,
one-token truncation rejection, reasoning/answer separation, reasoning-history
continuation, tool proposal and synthetic tool-result continuation, streamed
tool arguments, and offline ambiguity/duplicate/malformed-input controls.
Authentication rejection was tested on keyed vLLM and llama.cpp. No actual
tool action was executed. The 24 captured objects also passed Rust Serde and
Python/Node runtime decoding, with wrong-type and extra-field negative controls.

The compatible Ollama route originally retained `reasoning` only in extras;
accumulation dropped it. The identified provider fix maps the channel and
assistant history explicitly. Fresh live captures now accumulate the native
reasoning exactly once. Committed regression coverage lives in providers'
`tests/ollama_compatible_reasoning.rs` and this repository's
`tests/ollama_compatible.rs`; generic OpenAI and native Ollama are unchanged.

Qwen3-4B files were verified against official revision
`1cfa9a7208912126459214e8b04321603b3df60c`; the shared GGUF SHA-256 is
`a3de86cd1c132c822487ededd47a324c50491393e6565cd14bafa40d0b8e686f`.
vLLM used its Qwen3 reasoning parser, Hermes tool parser, TRITON_ATTN, eager
execution, a 2048-token context and the model's pinned tokenizer/template.
Ollama and llama.cpp used 4096-token contexts. This does not establish Ollama
ROCm execution, performance superiority, load/soak behavior or other models.

Unconstrained digit-only prompts sometimes produced extra prose; those
observations remain separate from field-conversion checks. The tested
single-model llama.cpp server serves its loaded alias even for an unknown
requested model name: callers must not treat that server as a model allowlist.
vLLM startup required explicit ROCm paths, render-group access and matching
Python development headers, extracted locally without changing system packages.

The project retained requests, parsed responses, canonical stream captures,
startup flags, hashes, logs and replay scripts separately. The public source
does not include the full live record. The captures represent parsed events
and do not preserve the original wire bytes.
Temporary servers were stopped after testing. No hosted inference or public
release was performed; other endpoints still need their own evidence.
