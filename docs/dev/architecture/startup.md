# Startup and local state

Follow the process from its entry point to the account-owned database. For operator instructions, see [account state migration](../../account-state-migration.md).

## Container startup

`docker/entrypoint.sh` decides whether the arguments are a kei command or an external program, and drops privileges to PUID/PGID. Its explicit command list mirrors the visible clap commands and is checked before external executables.

- Without PUID and PGID, it runs as root and repairs no ownership.
- With both, it recursively repairs the UID and GID of `/config` and `/photos` on every start. It changes symlinks themselves, not their targets. Failures warn before the privilege drop.
- `KEI_CHOWN_PHOTOS=0` skips `/photos` when host permissions are already managed. `/config` is still repaired.

The image's healthcheck defaults to port 9090 and does not parse the TOML. A deployment with a custom `[server].port` must set `KEI_HEALTHCHECK_PORT` to the same port. See [Docker](../../docker.md) for runtime examples.

## Command dispatch

```text
src/main.rs
  -> kei::main_inner
  -> src/lib.rs::run
  -> src/cli.rs
  -> command owner, service owner, or src/startup.rs
```

`run` composes private phases: `load_startup_config` and `dispatch_command`
in `src/lib.rs`, and `resolve_startup_output` and `initialize_logging` in
`src/logging.rs`.
Config loading retains the Docker fallback and passes parse errors to
`doctor` without blocking its diagnostic report. Output resolution keeps the
friendly-mode request separate from the mode allowed by the environment.
The log-writer guard stays in `run` until dispatch returns. Startup injects
the captured environment password before dispatch. Command dispatch retains
the setup wizard's one-shot sync path and the service owner's entry point.

`config/paths.rs` discovers one application root for default config, cookies, credentials and state. An absolute `XDG_CONFIG_HOME` selects its `kei` subdirectory on a fresh install; a lone existing `~/.config/kei` wins for compatibility. Discovery fails if both roots exist and resolve to different directories. An explicit config path bypasses config discovery only. An explicit data directory bypasses state discovery.

kei does not install or query services. `kei service run` is the same sync owner with service-mode defaults; a supervisor starts it with an absolute `--config` and the environment it should resolve paths from ([background sync](../../background-sync.md)). `kei install`, `kei uninstall` and `kei service status` are refused while parsing, before any config or state is read.

The CLI requires a subcommand. `kei sync` enters the sync path. Commands such
as `status`, `doctor`, and `manifest` read local state without entering the
normal iCloud sync loop.

`main_inner` records whether stdin is interactive before it starts the async
runtime. Command owners use that single input mode for password and 2FA
prompts. A foreground command returns `TwoFactorRequired` to the exit
classifier, which reports auth exit code 3 and the `login get-code` and
`login submit-code` recovery flow. Only the sync owner may convert that error
into a durable wait, and only when the resolved configuration is in watch or
service mode.

## Resetting a session

Interactive login and `login get-code` may retry once from clean local auth state when Apple rejects verification-code delivery with HTTP 403 and the attempt loaded a persisted cookie jar or session. The failed session removes only its cookie jar, session and validation cache while it still holds the per-account lock. The shared auth owner then creates one clean replacement session. Passwords and SQLite state are unchanged. `reset session` exposes the same locked cleanup.

A cleanup must also stop another kei from writing the old session back:

- Cleanup advances a generation in the existing lock file. A watch process that released its lock for idle sleep sees the change when it wakes and stops. Reauthentication handoffs carry their pre-release generation into the replacement session, so a reset in that gap also wins.
- The session guard unlocks explicitly on drop, including after a failed generation check or a rejected principal. Closing only its own descriptor would leave a forked child's copy holding the shared lock until exec or exit. A guard that was already released does not unlock again.
- Blocking generation writes keep the shared guard until they finish, even if their caller is canceled, so cleanup cannot unlock while one is pending.

## Account ownership and state files

Each account's sync state is one SQLite file, `<account>.sync.db`, opened through `src/sync_core/access.rs`. The file records the configured account and, after the first signed-in run, the authenticated provider identity. Offline commands check the configured account; `sync` and `import-existing` also check, or first record, the provider identity. A mismatch refuses before anything is read or changed.

A first sync builds the file under its own name and puts it in place only once it records the account, so a stop at any point leaves no state or owned state. A file with no account and no records, which a first sync of a v0.30 beta or release candidate left when it stopped early, counts as no state: reading commands leave it alone and the next sync replaces it.

State reset checks ownership before confirmation and requires `--yes` when the process cannot prompt. An absent state file is a successful no-op.

Configured login and realm determine collision-resistant names for state, auth artifacts and encrypted credentials. Watch validation, replacement sessions and initialization retries keep the authenticated principal pinned. A changed or missing identity stops before further provider or state work.

A previous release's `<account>.db` is read only to upgrade. `src/sync_core/legacy.rs` opens it read-only after checking its account owner; the sync core carries verified copies into a scratch file, checks its integrity and renames it into place. The previous file is never written. After the first cycle in which every zone listed to the end without error, it is removed with its `-wal`, `-shm` and `-journal` companions and the `.kei-schema-backup-*` bundles whose manifest names it. See [the sync core](../sync-core.md#upgrade).

### State from before account binding

Legacy discovery fails closed rather than creating fresh state over an unowned file. It applies only while the account has neither `<account>.db` nor `<account>.sync.db`. Once either exists, a pre-namespace file beside it is stale and is neither read nor changed.

`kei migrate-state` requires the operator to confirm ownership and sign in again under the account lock. It then:

1. copies the database with SQLite backup, which keeps rows, unknown tables and committed WAL content;
2. binds and integrity-checks the copy in a private stage;
3. publishes it in the same directory without replacing anything, and fsyncs the file and its parent.

The legacy database, its companions, and old session and credential files stay and are ignored. Keyring identity does not change. See [account migration](../../account-state-migration.md) for operator steps and compatibility limits.
