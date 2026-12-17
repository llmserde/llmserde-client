# Contributing

Thanks for considering a contribution.

## The family layout

Each crate lives in its own repository under
[llmserde](https://github.com/llmserde), and they depend on each other
through sibling `path` dependencies. Clone them next to one another:

```bash
mkdir llmserde-family && cd llmserde-family
for repo in llmserde llmserde-providers llmserde-jsonschema \
            llmserde-typed llmserde-client llmserde-cli llmserde-bindings; do
  git clone "https://github.com/llmserde/$repo.git"
done
```

CI reproduces this layout by checking out the siblings alongside the repo under
test. A change spanning crates needs a PR per repository; link them to each
other in the descriptions.

## What CI enforces

Run these before opening a PR:

```bash
cargo test --all-features
cargo clippy --all-features --all-targets -- -D warnings
cargo fmt --all --check
cargo doc --no-deps --all-features
cargo build --all-features            # on the crate's MSRV toolchain
```

`llmserde` additionally must pass `cargo test --no-default-features --all-targets`.

The checked transport tests use a local TLS receiver and ephemeral certificates
generated with OpenSSL. The following command exercises the compression features
a downstream reqwest consumer can enable through Cargo feature unification.

```bash
cargo test --all-features --features reqwest/gzip,reqwest/brotli,reqwest/zstd,reqwest/deflate \
  --lib checked_constructors_neither_negotiate_nor_decode_content_codings
```

## What we look for

**Tests must be able to fail for the right reason.** An earlier audit found the
suite green while real OpenAI, Gemini and Anthropic payloads were being rejected
or silently stripped, because the fixtures encoded the implementation's
assumptions instead of the vendors' contracts. Similarly, GBNF tests searched
for substrings and so passed against a grammar that could not parse anything.

Concretely:

- Vendor behaviour is proven with payloads copied from vendor documentation, in
  the providers repository's `tests/vendor_wire_contract_tests.rs` and the
  conformance corpus it feeds. Do not derive a fixture from what the code
  currently produces.
- Assert structural properties, not substring presence.
- A performance fix needs a test that pins the complexity class, not the
  wall-clock time.

**Untrusted input.** Model output and provider responses are attacker-
influenceable. New parsing paths need bounds, and anything reachable from a
parse must not panic. See `SECURITY.md` for the threat model.

**Approximations are explicit.** Anything that guesses is opt-in, defaults to
off, and is reported through the outcome type. Do not add silent recovery.

## Commit messages

Explain why the change is correct, not only what changed. If you are fixing a
defect, state how it manifested — a reproduction in the message is worth more
than a description.

## Licence

By contributing you agree that your contributions are dual-licensed under
MIT OR Apache-2.0, matching the project.
