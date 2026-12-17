# vLLM through Chat Completions

Use `llmserde-client` with a vLLM deployment through the existing `openai`
feature. The server runs the model. `llmserde-providers::providers::vllm::Vllm`
owns request conversion and response interpretation; `VllmClient` supplies the
endpoint, authentication and existing generic HTTP transport. Streaming
transport delegates event interpretation to the providers crate's
`GenericStreamDecoder<Vllm>`.
Parsing, your original JSON Schema and application decisions remain separate.
No vLLM dependency or server-specific behavior enters the core parser, typed
crate or language bindings.

This path has synthetic loopback HTTP coverage and a separate
[identified local Qwen deployment result](TRANSPORT-VERIFICATION.md#local-qwen-matrix-13-october-2026).
Neither establishes support for every server/model configuration.
The runnable example handles completed, non-streaming text
Chat responses. Separate tests cover selected SSE shapes and the
[field-retention limits](#provider-codec-and-streaming-limits) below. Responses,
embeddings and other vLLM APIs are outside this example.

## Configure an existing server

The [official server documentation](https://docs.vllm.ai/en/stable/serving/online_serving/openai_compatible_server/)
describes `/v1/chat/completions`, its `/v1` client base URL and API-key setup.
Chat requires a model with a suitable chat template. Record the deployed vLLM
version, served model identifier, tokenizer/template and any relevant server
flags when verifying your deployment. Model names pass through unchanged.

The executable [example](../examples/vllm_chat.rs) reads:

| Variable | Meaning |
|---|---|
| `VLLM_BASE_URL` | Required endpoint root including `/v1`, for example `http://127.0.0.1:8000/v1` |
| `VLLM_MODEL` | Required model name served by that deployment |
| `VLLM_API_KEY` | Optional Bearer credential; omitted or empty sends no Authorization header |

These are this example's environment inputs. The library's generic environment
configuration remains documented in the [README](../README.md#configuration).
The example builds `VllmClient::new(vllm_config(base_url))` and adds
`.with_api_key(...)` to the config only when supplied. Both `name()` and
`wire_surface()` are `vllm`, identifying the named codec. This uses the existing
transport, with its timeout, response bounds and redirect policy.

Against a server you have already configured, this command performs one model
request. Set `VLLM_API_KEY` separately if the server requires it:

```sh
VLLM_BASE_URL=http://127.0.0.1:8000/v1 VLLM_MODEL=YOUR_SERVED_MODEL cargo run --locked --example vllm_chat --features openai
```

No default server or model is selected. Missing required environment variables
fail before HTTP. Server startup, model acquisition and GPU provisioning are
outside LLMSERDE.

## Keep the original contract beside the response

The example requests forecast JSON using `response_format: json_schema`, a
[documented vLLM structured-output field](https://docs.vllm.ai/en/stable/features/structured_outputs/).
It sends a clone of its original schema without projecting it. `strict: true`
is a generation request, not evidence that local validation happened.

For current servers, use `response_format.json_schema` as shown here or the
documented top-level `structured_outputs` extension through `ChatRequest.extra`.
The providers crate's legacy `attach_guided_json` and `attach_guided_grammar` helpers
emit older fields: vLLM removed `guided_*` request fields in v0.12.0. Those
helpers are not a current-server integration path and do not validate returned
instances. This example neither calls them nor rewrites the original schema.

The application then requires exactly one completed assistant text response
with `finish_reason: stop`, no non-null refusal and no tool calls. Length limits,
content filtering, missing or unknown finish reasons and refusals remain
recorded responses but do not reach parsing.

After parsing, a separate local Draft 2020-12 validator checks the original
schema. Only then does Serde construct `ForecastArgs`; the example revalidates
its serialized object too. `days: 30` is parser-accepted but schema-rejected.
The parser envelope stays unchanged with `schema: not_run` and preservation
`unknown`; the application records its own checks alongside it. The validator
is an existing development dependency, not a client-library dependency.

If you choose a provider-facing projection for another schema, retain the
original, identify both schemas and the projection's changes, and validate the
actual parsed and converted objects against the original. See
[schema projection and validation](https://github.com/llmserde/llmserde/blob/main/docs/SCHEMA-GUARANTEES.md).
The client does not silently normalize schemas or validate application rules.

The example prints its application record for inspection and performs no
dispatch. `provider_response_json` is parsed JSON, not original wire bytes.
Choose confidential storage and a payload-retention policy in an application.
The record does not prove factual
truth, preservation, authorization or honest execution.

## Provider codec and streaming limits

The vLLM provider codec reuses the canonical Chat types and explicitly maps
the native reasoning field. Top-level request extensions such as
`chat_template_kwargs` can round-trip through `ChatRequest.extra`; that establishes forwarding, not server
support. Arbitrary unknown members inside typed `JsonSchemaSpec` and
`FunctionDef` wrappers are not retained. The schema document itself is a JSON
value and is retained by this example. Do not infer universal field preservation
from the transport accepting a base URL.

Current [vLLM reasoning documentation](https://docs.vllm.ai/en/stable/features/reasoning_outputs/)
uses `reasoning`, renamed from `reasoning_content`. The named codec maps
`message.reasoning` and `delta.reasoning` into canonical `reasoning_content`.
It retains native fields in `extra` and the client's parsed raw response.
Legacy `reasoning_content` is also accepted; conflicting dual spellings or
malformed reasoning types are rejected. On outbound assistant history, canonical
reasoning is sent under native `reasoning`; conflicting retained native content
is rejected rather than silently overriding an edited value.
When editing or removing received reasoning, clear the retained native
`message.extra["reasoning"]` as well as updating `reasoning_content`; otherwise
that retained field still participates in request conversion.

This mapping lets the existing `StreamAccumulator` concatenate reasoning,
text, tool arguments and string refusal fragments without vendor-specific
transport logic. The accumulator still does not reconstruct arbitrary unknown
extras or original wire bytes; retain decoded chunks when those observations
matter. The runnable example keeps its application policy non-streaming, while
the transport tests exercise streamed reasoning and tool proposals separately.

The focused stream tests check `[DONE]` termination, finish reasons, string
refusal handling and fragmented tool arguments. A complete JSON prefix still
fails when transport terminates early. An application needing streaming evidence
must retain the decoded chunks and define its own acceptance policy; a finished
accumulator alone is not a lossless capture or a guarantee about malformed,
unknown fields. Wire normalization belongs in `llmserde-providers`, with codec
evidence; endpoint configuration and HTTP remain in `llmserde-client`.

## Tool calls need a host decision

The [official tool-calling guide](https://docs.vllm.ai/en/stable/features/tool_calling/)
describes model/parser/template requirements, auto-tool-choice flags and how
schema-constrained generation depends on tool mode and server configuration.
Follow the documentation matching your deployed version; setting a tool schema
in the client does not install a parser or template on the server.

The tests forward a named tool schema and `tool_choice: required`, assemble
fragmented argument strings and retain the tool-call ID and finish reason.
The example's text-only policy refuses those proposals; nothing executes them.
A tool host must check completed call identity, arguments, original schema,
converted dispatch object, application rules and authorization. The existing
[MCP host recipe](../recipes/mcp-host/README.md) demonstrates that boundary with
its own pinned SDK and synthetic fixtures; these vLLM transport tests do not
establish live MCP integration with vLLM.

## Run the local checks

These checks need the locked dependencies but no model server, credentials or GPU:

```sh
cargo test --offline --locked --example vllm_chat --features openai
cargo check --offline --locked --example vllm_chat --features openai
```

Seven loopback tests exercise the example's configuration, request and application
checks, plus the existing streaming transport. Two direct codec tests check the
named provider separately from HTTP, including extension-field limits. They
cover URL/model/auth forwarding, unchanged schema transmission, local schema
rejection, native/legacy reasoning conversion,
conflict refusal, request continuation, completion/refusal states, stream
truncation, fragmented tool proposals and HTTP errors. These client tests do not
change the provider corpus's counts. The payloads are authored synthetic
fixtures, not captures from vLLM. Official documentation was consulted on
22 September 2026; the linked stable pages can change. A live deployment still needs its own
versioned checks before claiming its model or optional features are supported.
