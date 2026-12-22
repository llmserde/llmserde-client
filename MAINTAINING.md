# Maintaining llmserde-client

[Contributor setup](CONTRIBUTING.md) · [Project governance](GOVERNANCE.md) · [Security](SECURITY.md)

## Reviewing transport changes

- Check the [dependency boundary](tests/layering.rs). The client owns HTTP.
  Provider adapters must work without network dependencies. The MCP SDK stays
  in the [standalone host recipe](recipes/mcp-host/).
- Verify request paths, headers, body and termination against the provider
  contract. Exercise fragmented frames, malformed replies, backpressure and
  cancellation with loopback tests where relevant.
- Keep diagnostic data bounded and credentials out of errors. Preserve the
  distinction between a completed transfer and a successful generation.
- Check feature combinations in [CI](.github/workflows/ci.yml), including the
  build with no provider enabled. Build all features on Rust 1.88.
- Record exactly which endpoint, model and options a live test covered in
  [transport verification](docs/TRANSPORT-VERIFICATION.md). Separate synthetic
  fixtures from deployed behavior.

## Release

Review the [compatibility policy](COMPATIBILITY_POLICY.md) and update the
[changelog](CHANGELOG.md). Check that the selected core, providers and schema
versions are available before publishing the client. The CLI depends on this
crate and follows it in the release order.

Follow the [frozen input checks](release/README.md) and run
`python3 scripts/test_release.py`. Inspect the [release workflow](.github/workflows/release.yml)
for the tagged commit, registry checks and assets. The
[0.1.0 verification workflow](.github/workflows/verify-registry.yml)
checks the published archive separately from sibling source checkouts.
