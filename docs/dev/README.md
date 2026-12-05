# Contributor documentation

These pages are for people changing kei. User guides are in the [parent folder](../README.md). Start with [CONTRIBUTING.md](../../CONTRIBUTING.md) and [AGENTS.md](../../AGENTS.md).

- [Architecture](architecture.md): who owns each decision, the main flows, data-safety invariants and the safety contract catalog. Details:
  - [Startup and local state](architecture/startup.md)
  - [Metadata write boundaries](architecture/metadata.md)
  - [Diagnostic evidence](architecture/support.md)
- [v0.30 sync core](sync-core.md): the sync engine's design, state tables and line budget.
- [CI qualification](ci.md): the PR baseline, broader checks, nightly runs and releases.
- [OpenCode advisory reviews](opencode-review.md): the review bot and issue intake.
- [Product charter](product-charter.md): what kei is for, its principles and non-goals.
- [CloudKit syncToken reference](synctoken-reference.md): how iCloud Photos reports changes, and the record fields kei reads.

Elsewhere in the repository:

- [Tests](../../tests/README.md), including the state-transition proof
- [Media fixtures](../../tests/data/README.md)
- [Fuzzing](../../fuzz/README.md)
- [Unsafe code audit](../../UNSAFE.md)
