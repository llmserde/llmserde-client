# Frozen release inputs

`manifest.json` records the exact sibling commits selected for this release.
These are pinned inputs, not proof that verification has passed. A null
sibling SHA deliberately blocks publishing. After any dependency changes,
record the reviewed full 40-character commit ID and package version here and
rerun verification before tagging with `v<version>`. Do not substitute moving branches or old commits
that omit the changes being released. Mutually referencing source manifests
need not point back to one another: each records the exact dependency inputs
used for its own build, without requiring a circular set of commit hashes.

Run `python3 scripts/test_release.py` to test the validator. On the release tag,
`python3 scripts/verify-release.py --check-siblings` verifies checked-out sibling
commits and versions. Branch dispatch and incomplete plans fail. The workflow
uploads `release-resolved.json`, recording the actual tagged source commit.

Public sibling checkouts use the default read-only job token. Publishing credentials belong only to publishing jobs
in the release environment. Configure registry identities and run all
substantive CI gates before tagging. A local run is not remote CI proof.

Rust release jobs verify, package and build the extracted crate with registry
dependencies, then compare the package bytes again before publishing. Bindings
instead install the assembled wheels and npm archives before publishing those
same artifacts; host smoke tests do not exercise every cross-compiled target.
The bindings repository must be public for the configured npm provenance path.

The providers mirror uses a separate `CONFORMANCE_MIRROR_TOKEN`, restricted to
contents write on `llmserde-conformance`. The sibling checkout token needs no
write grant. Verify the first mirror archive, checksum, commit and tag after
release. No registry or mirror publication is implied by this plan.
