#!/usr/bin/env bash
# Lint every GitHub Actions workflow in this repository.
#
# GitHub *declines* a workflow it cannot parse rather than failing it, so a
# malformed expression removes every gate inside that file and reports nothing
# where anyone is looking. Loading the YAML is not enough to catch it:
#
#     ref: ${{ vars.SIBLING_REF || \'main\' }}
#
# is a well-formed YAML document and a malformed GitHub expression, and it
# disabled CI across five of these repositories undetected. actionlint checks
# the expression grammar, action inputs and outputs, and — via shellcheck —
# the `run:` scripts.
#
# Run this before pushing any workflow change. CI runs it from two separate
# files (`ci.yml` and `workflow-lint.yml`) so that breaking either one leaves
# the other still watching.
set -euo pipefail

ACTIONLINT_VERSION=1.7.7

case "$(uname -s)/$(uname -m)" in
  Linux/x86_64)   asset=linux_amd64;  sha=023070a287cd8cccd71515fedc843f1985bf96c436b7effaecce67290e7e0757 ;;
  Linux/aarch64)  asset=linux_arm64;  sha=401942f9c24ed71e4fe71b76c7d638f66d8633575c4016efd2977ce7c28317d0 ;;
  Darwin/x86_64)  asset=darwin_amd64; sha=28e5de5a05fc558474f638323d736d822fff183d2d492f0aecb2b73cc44584f5 ;;
  Darwin/arm64)   asset=darwin_arm64; sha=2693315b9093aeacb4ebd91a993fea54fc215057bf0da2659056b4bc033873db ;;
  *)
    echo "no pinned actionlint build for $(uname -s)/$(uname -m)" >&2
    echo "install actionlint ${ACTIONLINT_VERSION} yourself and run: actionlint" >&2
    exit 2
    ;;
esac

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT

archive="$workdir/actionlint.tar.gz"
curl --fail --silent --show-error --location --retry 3 --output "$archive" \
  "https://github.com/rhysd/actionlint/releases/download/v${ACTIONLINT_VERSION}/actionlint_${ACTIONLINT_VERSION}_${asset}.tar.gz"
# Pinned by digest, not by tag: a release asset can be replaced, a hash cannot.
# `sha256sum` is coreutils (Linux); macOS ships `shasum` instead.
if command -v sha256sum >/dev/null 2>&1; then
  checksum=(sha256sum --check --status)
else
  checksum=(shasum --algorithm 256 --check --status)
fi
echo "${sha}  ${archive}" | "${checksum[@]}" \
  || { echo "actionlint download did not match its pinned digest" >&2; exit 1; }
tar -xzf "$archive" -C "$workdir" actionlint

cd "$repo_root"

# A tag can move after review. Every external action must be bound to the exact
# commit that was reviewed, especially release jobs carrying OIDC or write
# permissions. Keep the human-readable version in a trailing comment instead.
while IFS= read -r action_use; do
  ref="${action_use##*@}"
  if [[ ! "$ref" =~ ^[0-9a-f]{40}$ ]]; then
    echo "workflow action is not pinned to a full commit: $action_use" >&2
    exit 1
  fi
done < <(grep -RhoE 'uses:[[:space:]]*[^[:space:]#]+@[^[:space:]#]+' .github/workflows || true)

exec "$workdir/actionlint" -color
