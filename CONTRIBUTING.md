# Contributing to llmserde-client

Client changes cover HTTP requests, buffering, timeouts and stream delivery.
For provider wire formats, start in
[llmserde-providers](https://github.com/llmserde/llmserde-providers).
Link related pull requests when a fix spans repositories.

## Local checkout

Use Rust 1.88 or later, Python 3.11 or later for the release scripts and
OpenSSL for the loopback TLS tests. The client and its three local Cargo
dependencies must sit side by side. From an empty directory, run

```sh
for repo in llmserde llmserde-providers llmserde-jsonschema llmserde-client; do
  git clone "https://github.com/llmserde/$repo.git"
done
cd llmserde-client
cargo test --locked --all-features
```

For a pinned build, check out the requested client revision and the full
commit for each sibling in [release/manifest.json](release/manifest.json).
Run `python3 scripts/ci-siblings.py --check-siblings` from the client directory
before `cargo build --locked`. The lockfile records local dependency versions.
The manifest identifies their source commits.

## Check a change

Loopback tests use local sockets and need no provider credentials. Use the
[shared test server](tests/common/mod.rs) to reproduce an HTTP response.
Include the successful case and the failure the fix must catch, such as a
missing terminal event. For vendor behavior, cite the upstream specification
or include a sanitized fixture. Keep bounds on externally supplied input and
avoid logging secrets. See [security reporting](SECURITY.md).

```sh
cargo test --locked --no-default-features
cargo test --locked --no-default-features --features openai-responses
cargo clippy --locked --all-features --all-targets -- -D warnings
cargo fmt --all --check
cargo doc --locked --no-deps --all-features
```

For changes to checked dispatch, test what happens when another crate enables
compression on the shared reqwest dependency.

```sh
cargo test --locked --all-features --features reqwest/gzip,reqwest/brotli,reqwest/zstd,reqwest/deflate \
  --lib checked_constructors_neither_negotiate_nor_decode_content_codings
```

The [MCP host recipe](recipes/mcp-host/README.md) has its own Cargo workspace
and test commands.

## Licence

Contributions are dual-licensed under MIT OR Apache-2.0.
