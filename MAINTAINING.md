# Maintaining llmserde

Everything a new maintainer needs. This exists because the project has one
maintainer and that is the largest risk to anyone depending on it — see
`GOVERNANCE.md`. The goal is that picking this up requires reading, not
archaeology.

## The shape of the family

Seven repositories under [llmserde](https://github.com/llmserde), depending
on each other through sibling `path` dependencies:

```
llmserde-jsonschema   ← no llmserde dependencies
      ↑
llmserde-providers    ← + schemars, via the `schema` feature
      ↑
llmserde              ← core sanitizer and SSE; providers are optional
      ↑
llmserde-typed · llmserde-client · llmserde-bindings
                          ↑
                    llmserde-cli
```

Clone them as siblings; CI reproduces that layout. `CONTRIBUTING.md` has the
loop.

## What each crate owns

| Crate | Owns | Does not own |
|---|---|---|
| `llmserde` | JSON extraction, normalization, repair, SSE parsing | HTTP, async, provider semantics |
| `llmserde-providers` | Canonical chat types, provider adapters, stream decoding | HTTP, retries, transcript state |
| `llmserde-jsonschema` | Schema generation, constrained-output normalization, GBNF | Providers, transport |
| `llmserde-typed` | The minimal typed API over `llmserde` | Everything else |
| `llmserde-client` | HTTP transport, auth headers, SSE pumping | Retry policy, model aliases, orchestration |
| `llmserde-cli` | The shell surface for the whole stack: parsing commands over the core, model calls over the client | Its own parsing policy, its own transport, any orchestration |
| `llmserde-bindings` | PyO3 and NAPI wrappers | Its own parsing policy |

The last two matter: the CLI and bindings previously reimplemented the pipeline
and so bypassed the core's size limits. They now delegate. Keep it that way.

`llmserde-client` is the only crate here that may depend on an HTTP stack. That
is the point of it: keeping `reqwest` out of `llmserde-providers` is what lets
the conversion layer be audited and embedded on its own, and
`llmserde-client/tests/layering.rs` asserts the boundary in both directions.

`llmserde-cli` is the client's human surface, and the pairing to hold: **the
client is the programmatic execution surface, the CLI is the shell one.** The
CLI depends on both `llmserde-client` and `llmserde` — a diamond, and a correct
one, because `sanitize` and `validate` need no network and must not start a
reactor to run. The line the CLI must not cross is orchestration: `chat` yes,
`agent` / `graph` / `workflow` / `tool-loop` no. Those belong to an
orchestration layer built on top of this family, not to the CLI itself.

## The three principles

Everything else follows from these. They are recorded as RFCs in
`llmserde/docs/rfcs/`.

1. **Approximations are opt-in and reported.** Anything that guesses defaults to
   off and sets a flag on `ParseOutcome`. Never add silent recovery.
2. **Fixtures come from vendors, never from our output.** A fixture written to
   match the code cannot detect that the code is wrong. This is not theoretical:
   it is how genuine OpenAI, Gemini and Anthropic payloads came to be rejected
   while the suite was fully green.
3. **Every externally controlled allocation is bounded.** Model output and
   provider responses are attacker-influenceable. See `SECURITY.md`.

## Reviewing a change

Ask, in order:

- **Can this test fail?** If a test cannot distinguish correct from incorrect
  behaviour, it is not evidence. Three separate defects here survived tests that
  could not fail — substring searches over GBNF, snake_case Gemini fixtures, and
  gates nothing ran.
- **Where did this expectation come from?** Vendor documentation or a captured
  response, not a test run.
- **What is the growth curve?** Three quadratic paths have been found in this
  codebase. Two were denial of service at the default input cap.
- **Does it guess?** If so, is it opt-in and reported?

## Release

Dependency order, on a `v*` tag per repository:

```
llmserde-jsonschema → llmserde-providers → llmserde → llmserde-typed
                                                    → llmserde-client → llmserde-cli
                                                    → llmserde-bindings
```

Publishing uses trusted publishing — crates.io, npm with provenance, PyPI — so
there are no long-lived registry tokens. `llmserde-providers`' dev-dependency on
`llmserde` is version-less on purpose: cargo omits version-less dev-dependencies
from the published manifest, which is what breaks the publish-time cycle.

## Scheduled jobs to watch

| Job | Cadence | If it fails |
|---|---|---|
| `vendor-canary` | daily | A vendor dropped a field the decode depends on. It opens an issue. Treat as urgent — responses are about to stop decoding. |
| `registry-consumer` | weekly | The published crate does not build for a fresh consumer. Almost always a packaging mistake. |
| fuzz (in CI) | every push | A crash. `scripts/promote-fuzz-crashes.py` turns it into a corpus vector; commit that. |

## The history worth knowing

Defects across extraction, streaming, schema handling and every provider's
wire contract are retained as regression vectors in the Chaos Corpus, tagged
with the version that fixed each one, so the record is executable rather than
anecdotal.

The lesson worth carrying forward is not any individual bug. It is that the test
suite reported green throughout, because the fixtures had been written to agree
with the implementation.
