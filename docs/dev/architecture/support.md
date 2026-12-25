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
credentials or provider initialization. `src/support/collect.rs` reads fixed
local files; `src/sync_core/support.rs` reads the state file through an
immutable SQLite connection without upgrading it, and reports counts only. A
previous release's file is reported as waiting for upgrade. A nonempty WAL or
journal, or another account's file, degrades explicitly. Export output uses
exclusive creation.

Normal sync, import and service operations publish typed evidence from their existing
owners straight to an optional worker, through a queue of 256 events that never
makes a sync wait: an event that does not fit is dropped and counted. The worker
groups only allowlisted fields, persists account-scoped history with private
atomic writes and a single-writer lock, and never feeds decisions back to
provider, sync position, state or publication policy. Recording is independent
of log verbosity; a DEBUG line shows the same allowlisted fields.

`src/support/privacy.rs` holds the contract: the four diagnostic kinds current
producers write (`support_discovery_v1`, `support_metadata_v1`,
`support_task_error_v1` and `support_startup_v1`), the fields each may carry
and a closed set of values for every label field. The `SyncStats` fields are
allowlisted the same way. The settings projection in
`src/support/configuration.rs` is a type that can hold only numbers, flags and
fixed words, so its fields are the allowlist; keep user text out of it. Unknown
fields, labels, arbitrary errors and provider identifiers cannot broaden it. The
Photos owner projects only fixed owner morphology and JSON types. Owner
categories are revalidated as strings, so a malformed numeric owner cannot escape
through a numeric allowance. Missing older fields remain missing.

Stored history passes the same contract once when it is read, for export and
before the worker writes it again: settings, counts and evidence fields this
release does not write are dropped. IDs, times, outcomes and build details are
kept as saved, because only kei writes them, and so are the values of settings
this release still records. A kind no current producer writes, such as the
inventory, lookup, token and checkpoint records the sync engine before v0.30
wrote, is dropped too, and the next save leaves those rows out of the file. kei
keeps no code to interpret them: history holds at most 16 records, so dropping
old rows only narrows what one export shows. A file kei cannot read is replaced
by the next run.

One settings projection serves both records. A cycle's record projects the
resolved `Config`, command-line overrides included; the startup record and the
export's current view project the config file through the same resolvers
without building a `Config`. A setting enters the export only while kei has it,
so retired options and fixed values are not reported.
