---
paths:
  - "src/sync_core/**"
  - "src/download/**"
  - "src/account.rs"
  - "src/account/**"
  - "src/startup/**"
  - "src/icloud/photos/**"
  - "src/fs_util.rs"
---

# Photo library safety

These files own sync, state and file writes. Before changing behavior here, find the decision's owner in the architecture guide below, read that module and its direct callers, and check the safety contracts it names. A change that weakens a contract needs the user's agreement first (see AGENTS.md).

When a change affects a contract, keep its `CONTRACT:` marker in the owner, its `contract_…` test, and the entry for each changed sentence of its contract details in `docs/dev/contract-clauses.toml` in step: `scripts/check-contracts` checks the chain. Update the guide when an owner, flow or invariant changes.

@../../docs/dev/architecture.md
