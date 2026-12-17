# Compatibility and deprecation policy

## Versioning

Semantic versioning, with the pre-1.0 caveat spelled out below.

**While `0.x`:** the API is not stable. Breaking changes may land in a minor
release. Each one is called out in the changelog with a migration note. This
period exists because an audit found defects across extraction, streaming,
schema handling and every provider's wire contract — fixing those properly
required breaking changes, and freezing the API before the conformance evidence
exists would have been the wrong trade.

**From 1.0:** breaking changes require a major release. What counts as breaking:

- removing or renaming anything public;
- adding a required field to a type callers construct;
- adding a variant to an enum that is not `#[non_exhaustive]`;
- changing the value produced from a given input, other than to correct a
  defect against a vendor's documented contract;
- raising the MSRV (see below).

What does *not* count:

- adding a field to a `#[non_exhaustive]` type, or a variant to a
  `#[non_exhaustive]` enum;
- adding a new provider, feature flag, or method;
- correcting a decode to match a vendor's documented contract — that is a bug
  fix, and the old behaviour was wrong. Such fixes are called out prominently.

## `#[non_exhaustive]`

Types are marked by direction of use. Received types — responses, streaming
chunks, usage, provider-native bodies — and error enums are `#[non_exhaustive]`,
so providers adding fields is not a breaking change. Types you construct are
not, so struct literals keep working. The full table is in the
`llmserde-providers` README.

## MSRV

The minimum supported Rust version is **1.88**, stated in each crate's
`Cargo.toml` and enforced in CI. Raising it is a minor-version change with a
changelog entry, never a patch.

The floor is one number across the whole family, deliberately. Cargo cannot
express a per-feature MSRV, so declaring a lower floor while an optional feature
needs a higher one would be a promise the crate does not keep — which is exactly
the defect an audit found here previously. 1.88 is what `json5` 1.x and `napi` 3
require; it was released in June 2025 and is comfortably behind current stable.

## Deprecation

1. Mark with `#[deprecated(since = "...", note = "use X instead")]`. The note
   must name the replacement.
2. The item keeps working for at least one minor release.
3. Removal happens in the next major release.

Nothing is removed without having been deprecated in a released version first.

## Provider contracts

Provider adapters track vendors' documented contracts. When a vendor changes
theirs:

- **Additive change** — modelled in a minor release.
- **Breaking change on the vendor's side** — modelled in a minor release while
  `0.x`, or behind a version-selecting adapter from 1.0, so an application
  pinned to an older API version keeps working.
- **We were decoding it wrongly** — fixed as a bug, since the previous
  behaviour was rejecting or corrupting valid responses.

The vendor canary (`scripts/check-vendor-contracts.py`, run on a schedule)
exists to find these before users do.

## Security

Security fixes may break API if there is no other way to make the code correct.
That is stated up front so it is not a surprise. See `SECURITY.md`.
