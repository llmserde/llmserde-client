# Governance

## Why this document exists

An audit of this project noted that its governance depended on one maintainer.
That is a real risk for anything positioned as infrastructure: a crate other
projects depend on should not become unmaintainable because one person stops.
This document is the start of addressing that, not the end of it. `MAINTAINING.md`
is the companion: everything a new maintainer needs, so that taking this over is
a matter of reading rather than archaeology.

## Current state, stated plainly

The project has **one maintainer**. Until that changes, treat the bus factor as
one and plan accordingly. The mechanisms below exist so that the project is
*recoverable* — decisions are written down, the corpus is independently
runnable, and releases are reproducible from a tag — rather than because a
committee exists.

## Roles

**Maintainer.** Merges changes, cuts releases, and is accountable for the
compatibility policy. Listed in `.github/CODEOWNERS`.

**Reviewer.** May approve changes in an area. Contributors who land several
substantive changes will be invited.

**Contributor.** Anyone who opens a pull request or an issue.

## Decisions

Ordinary changes go through pull request review.

Changes that alter the public API, the approximation policy, provider contracts,
or the security model go through an RFC (`docs/rfcs/`). An RFC is a document,
not a meeting: it states the problem, the proposal, the alternatives, and what
it would break. This exists so that a future maintainer can find out *why*
something is the way it is.

Decisions already recorded this way include: approximations are opt-in and
reported; provider wire contracts are proven against captured vendor payloads,
never against our own output; and unknown provider values are preserved rather
than collapsed.

## Adding maintainers

An existing maintainer proposes, and the change is announced in an issue open
for at least seven days. The bar is sustained, careful contribution — someone
who has demonstrated they will check whether a fixture is measuring anything
before trusting it.

## If the project becomes unmaintained

If no maintainer responds to a security report within 90 days, or to any issue
within 180 days, the project should be considered unmaintained. In that case:

- the licence (MIT OR Apache-2.0) permits anyone to fork and continue it;
- the conformance corpus is plain JSON with no dependency on this
  implementation, so a fork inherits the evidence, not just the code;
- please open an issue announcing a fork so users can find it.

This is written down deliberately. A project that cannot be picked up is not
infrastructure.
