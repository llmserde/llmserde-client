# One Rust type, both ends of an MCP tool call

An executable recipe, not a library and not a product. It shows llmserde at the
model boundary inside an MCP host: `ForecastArgs` is the tool contract, the
server advertises `json_schema_for::<ForecastArgs>()` as that tool's
`inputSchema`, and the host admits the model's proposed arguments into
`ForecastArgs` through a boundary whose stages are recorded separately. Only a
value that survived all of them reaches `tools/call`.

This recipe is the "Minimal recipe" stage of
[RFC 0005](../../../llmserde/docs/rfcs/0005-mcp-acceptance-boundary.md).
The claim it supports is exactly this and nothing wider:

> One Rust MCP host recipe, exercised offline with `rmcp 3.13.0`, protocol
> revision `2026-07-28`.

It is not an MCP adapter, a gateway, a sidecar, a proxy, a tool executor, an
`llmserde-mcp` package, an MCP conformance result, or evidence about any other
SDK, revision, provider or transport.

## Running it

```
cargo test                  # original fixture/policy tests plus admission mutations
cargo clippy --all-targets -- -D warnings
```

`cargo fetch` needs the network once. After that `cargo test --offline` passes:
nothing here opens a socket, starts a server, spawns a child process or calls a
model. `Cargo.lock` is committed, and the pin is the evidence.

This is a standalone package. It is not a member of `llmserde-client`'s
workspace (it carries its own `[workspace]` table and is named in that
workspace's `exclude` list), it is never published, and no llmserde library
depends on it. `llmserde-client/tests/layering.rs::the_mcp_host_recipe_stays_out_of_this_crate_s_graph`
asserts both halves of that.

## Pins

| | |
|---|---|
| MCP SDK | `rmcp 3.13.0`, `default-features = false, features = ["client", "server"]` |
| Negotiated protocol revision | `2026-07-28` |
| Runtime validator | `jsonschema 0.49.9`, Draft 2020-12, format assertion off |
| Schema generation and projection | `schemars 1.2.2` and `normalize_for_constrained_output_with_report`, both via `llmserde-jsonschema 0.1.0` |
| Parser | `llmserde 0.1.0`, `ParseConfig::new()`, plus this recipe's `NativeStrict` argument profile over the report it returns |
| Stream decoding | `llmserde-providers 0.1.0`, `openai` feature |
| Toolchain | built and tested on `rustc 1.98.1`; also passes on `1.88.0` |

`rmcp 3.13.0` declares Rust 1.88 as its minimum supported version. The recipe
enables only `client` and `server`, leaving the SDK's optional `chrono`
feature disabled.

### About the protocol revision

The host explicitly requests RFC 0005's `2026-07-28` baseline through
`ClientLifecycleMode::Discover`. This revision uses `server/discover` and
self-contained per-request metadata. In `rmcp 3.13.0`, `ProtocolVersion::LATEST`
also names `2026-07-28`. The newest revision that supports the legacy
`initialize` handshake remains `2025-11-25`.

The table reports the peer's negotiated version.
`tests/cases.rs::the_recipe_records_the_protocol_revision_it_actually_negotiated`
checks both the requested revision and the wire result against the baseline.

## The flow

Eleven steps, marked in `src/lib.rs`:

1. `tools/list`; retain the original `inputSchema` and hash it — that is the
   binding identity.
2. Project the original schema with `llmserde-jsonschema`'s
   `normalize_for_constrained_output_with_report`, and build
   `ToolDefinition { parameters: <normalized schema>, strict: true }` from
   the result. The **original** schema is untouched and is what step 7
   validates against; the projection's `issues` are recorded verbatim as
   `HostRecord::projection_issues`, alongside `projected_schema_sha256`, the
   digest of the schema actually shown to the model. `strict: true` describes
   the projected schema, not the original MCP one, and the issue list is not
   proof that a provider's strict mode enforces everything that survives
   projection unflagged — see "What the projection report does and does not
   say" below.
3. Decode the fixture's SSE frames with `GenericStreamDecoder<OpenAi>` and push
   the chunks into `StreamAccumulator`.
4. After each chunk, `find_incomplete_reason` over the arguments assembled so
   far. That trace is display state. It is not a completion signal.
5. `finish()`; select the lowest observed choice index, preserving the recipe's
   existing selection policy. Refuse with `competing_tool_proposals` if any
   other choice also carries tool calls: selection must not silently discard a
   proposed action. Require exactly one tool call, a nonblank assembled
   provider call ID and function name, and `finish_reason == tool_calls` without
   contradictory finish observations. Any non-null refusal in that choice's
   decoded chunks blocks admission, including an empty string or malformed value.
   Retain these observations before generic assembly can discard them. A changed
   nonempty tool name also refuses; a wrong but consistent name still fails the
   exact binding check in step 9. All these refusals precede parsing.
6. `parse_with_report::<Value>(arguments, ParseConfig::new())`; require the
   disposition `accepted`. Then apply the **argument profile**. Under the
   default `ArgumentProfile::NativeStrict`, the report must also say that the
   accepted candidate was one JSON value, valid exactly as written, normalized
   in no way, with nothing outside it but JSON whitespace, and that every
   transformation it lists is on the allowlist; a violation refuses with the
   condition that failed. Under `ArgumentProfile::TextAdmission` those
   requirements are skipped and the same fields are recorded as evidence
   instead. See "The argument profile" below. The parser envelope is read,
   never edited.
7. Validate the accepted, uncoerced value against the **original**
   `inputSchema`, collecting errors by instance pointer — before any decoder
   can drop a field, supply a default or coerce a type.
8. `serde_json::from_value::<ForecastArgs>`. This step is why the recipe
   exists. The re-serialized typed value is then revalidated against the same
   original schema and recorded, because the value that executes is that one,
   not the one validated in step 7.
9. Check the proposal against the retained binding: the proposed name against
   the bound tool name; the original schema step 7 validated against, against
   the digest the binding was established with in step 1; and the projected
   schema the model was actually shown, against the projection step 2
   recorded. Only the first pair is expected to match the binding's original
   digest — the model-visible schema is a separate projection now, by design.
10. `tools/call` with the typed value. The result is recorded untouched.
11. Emit `HostRecord { completion, proposal, projected_schema_sha256,
    projection_issues, trace, parser_envelope, argument_profile,
    schema_validation, typed_admission, binding_check, dispatch,
    mcp_result }`.

`parser_envelope` is the parser's own envelope, serialized verbatim and never
edited. Its `checks.schema` stays `not_run` and its `preservation.status` stays
`unknown`, because the parser ran neither; the host's own schema result lives in
`schema_validation`, and the application decision lives in `dispatch`. A
consumer's refusal never rewrites an upstream disposition.

Nothing in the host path repairs, salvages or JSON5-parses anything.
`ParseConfig::new()` is the whole parser configuration: repair off, nested
salvage off, JSON5 off, duplicate keys rejected, competing candidates rejected.
It is not a whole-input strict mode, and this page no longer says it is:
`ParseConfig::new()` still extracts a JSON candidate out of surrounding prose or
a fence, and still normalizes syntax such as a trailing comma. The core has no
strict profile to ask for — `report.policy.profile` is always `normalized` — so
the whole-input strictness RFC 0005 section 4 requires for native argument text
is enforced by this recipe's `NativeStrict` argument profile, out of the
report's own evidence. `TextAdmission` exists for model prose.

Completion evidence names the selection policy, selected index and choice count,
assembled refusal presence/value, observed refusal values, tool names and finish
reasons. Observations come from decoded canonical chunks, not original wire
bytes. They cover the selected choice; they are not a complete response archive.
An absent refusal and explicit `null` permit further checks; a later `null` cannot
erase an earlier refusal. Nonblank IDs remain opaque and are not trimmed or
rewritten. Name matching against the bound tool remains exact.

This does not add a new `[DONE]` requirement: the recipe still gates on the
terminal tool-call finish, while recording `decoder_saw_terminator` separately.
It is not the client's transport EOF contract. The unsupported
`without_terminal_check()` negative control skips terminal checks only;
refusal and identity checks remain active.

### The argument profile

`HostPolicy::argument_profile` defaults to `ArgumentProfile::NativeStrict`. It
configures nothing in the parser. It reads the envelope the parser already
returned, measures the argument text either side of the span that envelope
selected, and requires, in this order:

| # | report field | requirement | refuses with |
|---|---|---|---|
| 1 | `contract_version` | `acceptance-report/0.1`, the one version this profile knows how to read | `unsupported_report_version:<version>` |
| 2 | `checks.original_syntax` | `passed` — the candidate was valid JSON exactly as the model wrote it | `checks.original_syntax` |
| 3 | `selection.input_span` | observed, and in bounds of the argument text | `selection.input_span` |
| 4 | `arguments[..span.start]` | JSON whitespace and nothing else | `non_whitespace_prefix` |
| 5 | `arguments[span.end..]` | JSON whitespace and nothing else | `non_whitespace_suffix` |
| 6 | `transformations.operations` | observed, and every operation is `extract_candidate` over exactly the selected span | `unknown_operation:<code>`, `operation_span_mismatch:<code>` |

The first unsatisfied condition names the refusal — case 9 refuses with
`argument_profile:checks.original_syntax`, case 11 with
`argument_profile:non_whitespace_prefix` — and every result, with the values it
was read from, lands in `HostRecord::argument_profile`. The evidence records
the prefix and suffix byte counts and whether each was JSON whitespace, so the
decision can be re-derived from the record alone.

**JSON whitespace, and nothing else.** RFC 8259 section 2 defines a JSON text
as a value that may be preceded and followed by whitespace, and defines that
whitespace as exactly four bytes: space `0x20`, horizontal tab `0x09`, line
feed `0x0A`, carriage return `0x0D`. So `"\n  {\"location\":\"Paris\",\"days\":2}\n"`
*is* strict JSON, and case 10 is admitted. Nothing wider qualifies: not
`char::is_whitespace`, not U+00A0, not U+2028, not a form feed, not prose, not
a code fence. This profile is stricter than nothing and exactly as strict as
JSON text: the value plus JSON whitespace, and nothing else outside it.

That is why requirement 6 can permit `extract_candidate` at all. The core emits
that operation whenever the selected span is not `[0, len)`, which is true of a
prose wrapper *and* of a leading newline; the span alone cannot tell them
apart. Requirements 4 and 5 measure what was actually outside the value, and
only when both say "whitespace" is the extraction of that whitespace permitted
— and only over exactly the selected span.

**An allowlist, not a denylist.** Requirement 6 refuses every operation code
that is not `extract_candidate`, whether or not this recipe has heard of it:
`syntax_normalization`, `truncation_repair` and `nested_salvage` in
`llmserde 0.1.0`, and equally a code a future core release adds. The earlier
version of this profile named four known-bad codes, which meant an
unfamiliar transformation would have been treated as harmless — precisely
the assumption a strict profile exists to refuse. Requirement 1 is the
other half of that: the profile reads another
crate's evidence field by field, so it refuses a report version whose fields it
cannot vouch for rather than interpreting them under the old meanings.

`outcome.was_extracted` is recorded in the evidence and is deliberately **not**
a requirement. In `llmserde 0.1.0` it is set from `candidate_is_from_fence`: it
reports extraction from a **fenced block**, so argument text wrapped in bare
prose leaves it `false` while the candidate still starts 24 bytes into a
53-byte input — case 11 — which requirement 4 catches instead. Making it a
requirement would also mean that a future core setting it for whitespace
framing would make this profile refuse valid JSON text.

`ArgumentProfile::TextAdmission` is the separately enabled
text-extraction/normalization policy RFC 0005 section 4 allows for model prose.
It skips those requirements, records the same fields with `enforced: false` and
`status: "skipped"`, and lets the rest of the boundary — original-schema
validation, typed admission, revalidation, the binding check — run in full.
Parser acceptance alone never selects it; only an explicit application policy
does.

### What the projection report does and does not say

`ForecastArgs`'s original `inputSchema` has `additionalProperties: false`
already — schemars honours `#[serde(deny_unknown_fields)]` — and every
property is already required, so
`normalize_for_constrained_output_with_report` has nothing to seal or make
required here. Run against this exact schema, it reports exactly two
issues, in this order:

| scope | pointer | code | effect |
|---|---|---|---|
| `input_schema` | `/$schema` | `normalizer_keyword_removed` | `omitted` |
| `input_schema` | `/title` | `normalizer_keyword_removed` | `annotation_omitted` |

Normalization re-sorts `required` (`["days", "location"]`) while schemars
emits it in field-declaration order (`["location", "days"]`), but both list
the same two properties and the report compares `required` as a set, so no
`required_set_changed` issue is reported. No `object_sealed` issue appears
either, because `additionalProperties` was `false` on both sides already.

Nothing here reports `days`'s `minimum: 1` / `maximum: 14` or `location`'s
`minLength: 1`. Normalization does not remove or alter these keywords — they
are not in `UNSUPPORTED_STRICT_KEYS` — so they are present, byte-identical,
in the projected schema `record.projected_schema_sha256` was computed from.
The projection report only diffs the **schemas**; it says nothing about
whether a provider's strict-mode grammar compiler enforces every keyword that
survives. `llmserde-jsonschema`'s own docs are explicit that
`GrammarMode::Approximate` compilation "can omit numeric bounds, string
patterns/lengths" — an omission this crate reports only as
`GrammarIssueScope::NormalizedSchema` evidence from `gbnf_for`, which
`normalize_for_constrained_output_with_report` never produces, because no
grammar is compiled here. So: the projection kept `maximum: 14`, and a
provider that claims `strict: true` may still accept `days: 30` anyway. That
gap is exactly why step 7 validates the **original** schema before
deserialization — case 4 is the demonstration, and it does not change
between v1 and v1.1: see below.

## The cases

Fixtures are JSON arrays of SSE frame lines in OpenAI Chat Completions shape
(`data: {…}` chunks whose `choices[0].delta.tool_calls[]` carry argument
fragments). They are **synthetic**, authored for this recipe, split mid-token so
that no single fragment is parseable on its own — `tests/cases.rs` asserts that
too. They are not vendor captures.

| # | Fixture | Outcome |
|---|---|---|
| 1 | `case1_accepted.json` | accepted, schema passed, `ForecastArgs` built, `tools/call` once, result recorded |
| 2 | `case2_no_terminal.json` | refused `no_terminal_completion` |
| 3 | `case3_duplicate_key.json` | parser rejected `duplicate_key`; nothing downstream runs |
| 4 | `case4_schema_violation.json` | parser accepted, schema failed at `/days`, refused |
| 5 | `case5_ambiguous_candidates.json` | parser rejected `ambiguous_candidates` |
| 9 | `case9_prose_wrapped_trailing_comma.json` | parser **accepted** it — extracted from prose, trailing comma normalized — and `NativeStrict` refused it at `checks.original_syntax` |
| 10 | `case10_json_whitespace_around_value.json` | `"\n  {…}\n"` — JSON whitespace around a valid value, so still strict JSON text: profile passed, `tools/call` once |
| 11 | `case11_prose_only_wrapper.json` | valid JSON inside a prose wrapper, no trailing comma: refused `argument_profile:non_whitespace_prefix` |
| 12 | `case12_trailing_comma_no_wrapper.json` | trailing comma, nothing outside the value: refused `argument_profile:checks.original_syntax` |
| 13 | `case13_two_values.json` | two complete values: the **parser** rejects `ambiguous_candidates`, and the profile is `not_run` |
| C1 | case 4, `validate_original_schema = false` | dispatched — the check was load-bearing |
| C2 | case 2, `require_terminal = false` | dispatched — the check was load-bearing |
| C3 | case 9, `argument_profile = TextAdmission` | dispatched — the profile was the only difference |

Across the ten cases, `tools/call` reaches the server exactly twice — case 1
and case 10, the only two whose argument text is a strict JSON text — and the
test asserts a per-case expected disposition alongside that count, so a wrong
dispatch cannot be absorbed by a right one elsewhere.

Cases 10 to 13 each isolate one variable, and each has its own fixture and its
own test for the same reason: case 9 fails three of the six conditions at once,
so on its evidence alone a broken check could hide behind a working one. Case
10 is whitespace with no wrapper and no normalization; case 11 is a wrapper
with valid syntax and no normalization; case 12 is normalization with nothing
outside the value; case 13 never reaches the profile at all.

Case 9 is the one the parser cannot refuse for you. Its argument text is
`Here are the arguments: {"location":"Paris","days":2,}`, and
`ParseConfig::new()` accepts it: `disposition: accepted`, a `value` of
`{"location":"Paris","days":2}`, `repair_truncated`, `salvage_nested` and
`json5_fallback` all `false`. The envelope is not hiding any of that —
`checks.original_syntax` is `failed`, `transformations.operations` lists
`extract_candidate` and `syntax_normalization`, and `selection.input_span` is
`[24, 54]` — it simply is not the parser's job to decide that a prose-wrapped,
comma-normalized proposal must not reach a tool. C3 runs the identical fixture
under `TextAdmission` and dispatches, on a structurally equal parser envelope; the
test asserts that equality, so the profile is demonstrably the only difference.
Unlike C1 and C2, C3 does not switch a check off: `TextAdmission` is a
supported policy for model prose, and everything after step 6 still runs.

Case 4 is the one to read. `30` is valid JSON, `u8` holds it happily, and
`serde` admits it without complaint — the test demonstrates that directly. The
projection report does not flag it either: `maximum` is not among the two
issues `normalize_for_constrained_output_with_report` returns for this schema
(see "What the projection report does and does not say" above), so a provider
told `strict: true` is not shown to have dropped the bound, and is not shown
to enforce it either. Only validation against the original schema, before
deserialization, knows that the contract said fourteen.

Cases 1 and 2 carry byte-identical argument fragments; the only difference is
the terminal chunk. Case 2's arguments are therefore complete JSON that is not a
completed generation, which is the distinction the terminal check exists to
make, and C2 flipping that one flag is what shows the check is doing the work.

> Case 2's trace passes through `unclosed_string` and `unclosed_delimiters` as
> the fragments arrive, and the test asserts both, but the trace does not end
> in `unclosed_delimiters`: ending there would require the stream to be cut
> mid-arguments, and a cut stream cannot also satisfy control C2, because the
> parser would refuse the truncated text whatever the terminal policy said,
> proving nothing. Keeping C2 load-bearing is why the fixture's trace runs
> through both codes instead of stopping at the first.

## The server side, and the decoded-value rule

The server registers one tool and deserializes the arguments with `serde`
directly. llmserde's parser is deliberately **not** used there.

By the time `call_tool` runs, the SDK has already decoded the JSON-RPC params
into a value. Re-serializing that value to reparse its text would fabricate a
source history it does not have: re-serialization cannot recover original
duplicate keys, number spelling, source spans or fields the decode dropped, and
an acceptance report produced from it would describe a string the peer never
sent. RFC 0005's rule is to validate the decoded value directly and record that
source evidence is unavailable. Where a genuine raw argument string exists — the
host side, step 6 — the parser is exactly the right tool, and that asymmetry is
the point.

The server also does not implement rmcp's optional `get_tool` hook, so the SDK
runs no schema validation of its own. That is deliberate: the recipe is about
the host-side boundary, and delegating the check to the SDK would make the
negative controls prove nothing.

## Limits

- Ten fixtures and three policy-flip runs are not MCP conformance, not complete
  schema support, not live-provider verification and not whole-payload
  preservation.
- One server, one tool, one transport, one provider wire shape, one revision.
  Nothing here is evidence about Streamable HTTP, authentication,
  subscriptions, cancellation, pagination, resources, prompts, or multi-server
  name collisions beyond the single binding check.
- The binding check compares retained schema digests — the original against
  the digest the binding was established with, and the projected schema
  against the projection this run recorded — not against a second, independent
  discovery. It does not implement discovery-change, cache-expiry or
  authorization-context invalidation.
- The record explains a decision. It does not prevent prompt injection,
  authenticate anyone, prove anything factual, or authorize an action. Tool
  descriptions and results stay untrusted even when their JSON is valid.
- `HostPolicy`'s two boolean flags exist for the negative controls. Turning
  either off is not a supported way to run a host. `argument_profile` is not
  one of those flags: `TextAdmission` is a supported policy, but it admits
  wrappers and normalized syntax and is the wrong choice for native provider
  argument text, which is why `NativeStrict` is the default.
- `NativeStrict` is enforced from the report's evidence, not from a strict
  mode in the parser: there is none to ask for. It is therefore only as strong
  as the fields it reads and the span it measures against. A future
  `acceptance-report` version could change what `transformations.operations`
  or `selection.input_span` mean; the profile refuses any version other than
  `acceptance-report/0.1` rather than reading it under the old meanings, so
  that change would surface as a refusal rather than as silent drift.
- `sha2` is a dependency here for two narrow reasons: schema identity for the
  binding, and the fixture manifest. It is not part of any llmserde library.

## Evidence

`cargo test` prints a fixture manifest — sha256 per fixture plus the sha256 of
the advertised `inputSchema` — and writes it to `target/fixture-manifest.json`.
That, the test output and the committed `Cargo.lock` are what "exercised offline
with pinned versions" means here.

The 17 original tests remain, with 14 additional mutation-based admission tests
in `tests/admission.rs`. These derive adversarial variants and positive controls
from case 1; they do not replace or change the ten hashed fixture files. Tests
assert actual server invocation counts and that early refusals leave parsing,
schema validation and typed admission unrun. Late identity completion, repeated
consistent metadata, sparse choice indices and null refusal are acceptance
controls alongside refusal/name/finish conflicts and missing identity.

Remote CI is not the verification path for this recipe; local execution is.
