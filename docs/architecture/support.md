# Diagnostic evidence

Use these boundaries to interpret local evidence and decide what can appear in a support export.

## Secrets and diagnostics

Passwords stay behind `SecretString` and password-source boundaries. Logging
uses a redacting writer as a backstop, but code must not send Apple IDs,
passwords, session cookies, bearer tokens, or unredacted provider identifiers
to logs or machine output. Preserve process hardening that limits credential
exposure through core dumps.

`password set` prompts only in interactive input mode. Headless callers must
use a password file or password command. The command resolves the secret and
passes it directly to the credential store without printing it.

## Support evidence boundary

`support-export` dispatches before startup configuration construction, logging,
credentials or provider initialization. `src/support/collect.rs` reads bounded
local files; `src/sync_core/support.rs` reads the state file through an
immutable SQLite connection without upgrading it, and reports counts only. A
previous release's file is reported as waiting for upgrade. A nonempty WAL or
journal, another account's file, or a change during the read degrades
explicitly. Export output uses exclusive creation.

Normal sync, import and service operations publish typed evidence from their existing
owners through a bounded optional worker. The worker groups only allowlisted
fields, persists account-scoped history with private atomic writes and a
single-writer lock, and never feeds decisions back to provider, sync position,
state or publication policy. Its tracing layer is independent of log verbosity.

`src/support/privacy.rs` holds the contract: the four diagnostic kinds current
producers write (`support_discovery_v1`, `support_metadata_v1`,
`support_task_error_v1` and `support_startup_v1`), the fields each may carry
and a closed set of values for every label field. The `SyncStats` fields and
the settings projection in `src/support/configuration.rs` are allowlisted the
same way. Unknown fields, labels, arbitrary errors and provider identifiers
cannot broaden it. The Photos owner projects only fixed owner morphology and
JSON types. Owner categories are revalidated as strings, so a malformed numeric
owner cannot escape through a numeric allowance. Missing older fields remain
missing.

Stored history is revalidated against the same contract when it is read, for
export and before the worker writes it again. A kind no current producer
writes, such as the inventory, lookup, token and checkpoint records the sync
engine before v0.30 wrote, is dropped there and counted in that record's
`observations_omitted`, so the export reports partial evidence while the record
is retained. The next save leaves those rows out of the file. kei keeps no code
to interpret them: history holds at most 16 records, so dropping old rows only
narrows what one export shows.

One settings projection serves both records. A cycle's record projects the
resolved `Config`, command-line overrides included; the startup record and the
export's current view project the config file through the same resolvers
without building a `Config`. A setting enters the export only while kei has it,
so retired options and fixed values are not reported.

<a id="explicit-trusted-local-bytes-for-legacy-migration"></a>

### Retired legacy local-trust commands

`reconcile trust-legacy-files plan/apply` remains parseable and documented in CLI help only to refuse early with guidance to run `kei sync`. `commands/reconcile.rs::run_reconcile` refuses the nested action before resolving the database path; no authentication, state opening, plan creation or media work follows. It adds no declaration and leaves existing trust records, plans and media unchanged. No useful sync consumer of new local-trust declarations remains after coverage certification retires.

Earlier `trusted_legacy_file:v1:` records stay in the previous release's state file, which is read only for the upgrade. They are not carried into the sync core and grant nothing.

