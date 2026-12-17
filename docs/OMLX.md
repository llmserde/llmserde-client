# oMLX Chat Completions

Use `OpenAiClient::new(omlx_config(base_url))` with the `openai` feature. The base
URL is explicit and includes `/v1` (typically `http://localhost:8000/v1`). Add
`.with_api_key(...)` when your server requires Bearer authentication. Pass the
served model identifier in `ChatRequest::model`; the client does not choose one,
read credentials from the environment, install oMLX or start a server.

`omlx_config` names the deployment profile `omlx`; `wire_surface()` remains
`openai`. It reuses the existing Chat codec and bounded HTTP/SSE transport.
There is no new provider feature, inference dependency or parsing policy.
Unlike vLLM's native `reasoning` spelling, oMLX's `reasoning_content` already
matches the canonical field. Do not select the vLLM codec just because both
servers may listen on port 8000.

## Contract and evidence

The synthetic protocol tests derive from oMLX source revision
`5dcfe2430b73a86e871de13019c93e047f0aba9a`:

- [Request/response models](https://github.com/jundot/omlx/blob/5dcfe2430b73a86e871de13019c93e047f0aba9a/omlx/api/openai_models.py).
- [Non-streaming response serialization](https://github.com/jundot/omlx/blob/5dcfe2430b73a86e871de13019c93e047f0aba9a/omlx/server.py#L4562).
- [Streaming reasoning, tool calls, usage and termination](https://github.com/jundot/omlx/blob/5dcfe2430b73a86e871de13019c93e047f0aba9a/omlx/server.py#L5529).

oMLX omits null fields when serializing these replies. An omitted message
`content` and explicit null both become `Content::None`, not an empty string.
Canonical re-serialization emits null, so it does not preserve field presence.
For non-streaming calls, `ChatResponse::raw` retains the decoded response JSON,
including that distinction; it is not original wire bytes. Streaming capture
remains caller-owned. Malformed content, reasoning and tool-argument types
remain errors.

Run the profile checks from a source checkout with its identified siblings:

```sh
cargo test --locked --test omlx --features openai
```

These tests use loopback HTTP, not an inference server. They cover profile/auth
configuration, request forwarding, absent content, tool continuation, reasoning,
usage, UTF-8 framing, terminal errors and premature EOF. Provider-only cases
live in `llmserde-providers/tests/omlx_wire_tests.rs` and need no sockets.

## Keep the application contract

`response_format`, tool schemas and `ChatRequest::extra` controls such as
`chat_template_kwargs`, `thinking_budget` and `structured_outputs` are forwarded;
forwarding is not a claim that every model/server configuration honors them.
Keep the original application schema. Inspect finish/refusal state, choose the
intended content or tool call, then apply parsing policy, original-schema
validation and application checks before dispatch. `chat()` does not perform
those admission steps or execute tools. The [MCP host recipe](../recipes/mcp-host/README.md)
demonstrates that separate boundary.

### Constraint downgrade in the identified server source

In the pinned server revision above, `response_format` JSON constraints can
fall back to prompt instructions when grammar compilation is unavailable or
fails, including when `strict: true` was requested. The server emits an HTTP
`Warning` header, but the current client does not expose successful-response
headers; neither canonical values nor `raw` JSON contain that header.

The existing `structured_outputs.json` extension takes the explicit grammar
path: unavailable compilation or compilation failure raises HTTP 400 in that
source. This is a narrower configuration choice, not proof that every schema
keyword is enforced. Original-schema validation remains necessary either way.
See the pinned server's `_compile_grammar_for_request` and the fallback at
[the Chat request path](https://github.com/jundot/omlx/blob/5dcfe2430b73a86e871de13019c93e047f0aba9a/omlx/server.py#L4199).
This is source inspection, not executed oMLX generation.

No live oMLX server, Apple Silicon hardware, model or constrained-generation
enforcement was tested for this profile. This is scoped Chat wire/transport
evidence, not full oMLX API compatibility. Its Anthropic, Responses, embeddings,
audio, reranking, administration and server-side MCP APIs are outside this
profile. No dedicated CLI `omlx` selector is introduced; Python/Node remain
standalone parsers of supplied text, not provider clients.
