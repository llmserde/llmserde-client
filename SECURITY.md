# Security Policy

## Reporting a vulnerability

Report suspected vulnerabilities privately to [security@llmserde.org](mailto:security@llmserde.org).
Please keep sensitive details out of public issues. For general questions, use
[hello@llmserde.org](mailto:hello@llmserde.org).

We aim to acknowledge a report within **3 working days** and to provide an
assessment within **10 working days**. If a fix is warranted we will agree a
disclosure date with you, defaulting to publication once a fixed release is
available.

## Threat model

These crates parse **untrusted input**. Model output is attacker-influenceable
in any system exposed to user prompts, and provider responses arrive over the
network. The following are treated as vulnerabilities:

- a panic reachable from `parse_llm_json`, the SSE parser, a provider adapter,
  or schema normalization;
- unbounded CPU or memory consumption driven by input within the configured
  limits;
- any bypass of `max_raw_input_bytes`, `max_json_bytes`, `max_nesting_depth`,
  the stream index ceilings, or the schema normalization budget;
- a parse that silently yields a value not present in the input.

The following are **not** vulnerabilities:

- resource use proportional to input above the configured limits, when the
  caller has raised those limits;
- approximations that are explicitly opted into and reported —
  `repair_truncated` and `salvage_nested` are documented as lossy, and set
  `ParseOutcome::was_repaired` / `was_salvaged`;
- behaviour of a provider's own API.

## Scope

All crates in the `llmserde` family: `llmserde`, `llmserde-providers`,
`llmserde-jsonschema`, `llmserde-typed`, `llmserde-client`, `llmserde-cli`, and the Python and
Node bindings.

## Supported versions

For the initial source release, include the repository and commit in your report.
Once packages are published, only the latest pre-1.0 release receives security fixes.
