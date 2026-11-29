# Removed compatibility surfaces

There are no active warning windows. Removed flags, commands, env vars, and TOML keys fail during CLI parsing or config validation.

## v0.30.0

kei stopped managing services. Supervisors start, stop, restart and monitor `kei service run`; see [Background sync](docs/background-sync.md) for examples and for removing a service an earlier release installed. Follow the [upgrade checklist](docs/upgrade.md) when moving an existing installation.

- `kei install` (`--user`, `--system`, `--dry-run`), `kei uninstall` (`--purge`) and `kei service status` fail during CLI parsing with exit status 2 and a pointer to the background-sync guide.
- `kei service run` no longer answers the Windows Service Control Manager. A Windows service that `kei install` registered fails to start (error 1053); delete it with `sc.exe delete com.rhoopr.kei` and use Task Scheduler.
- `kei status` no longer prints a `Service:` line.
- `[watch].pid_file` fails config validation with a message naming the line to remove. kei's lock on each account's session already stops a second kei for that account.

## v0.20.0

The v0.20 cleanup removed the v0.13-v0.19 compatibility aliases. Follow the [upgrade checklist](docs/upgrade.md) when moving an existing installation to the current build.

Removed examples include:

- durable sync flags such as `--download-dir`, `--album`, `--smart-folder`,
  `--library`, `--skip-videos`, `--threads`, and `--watch-with-interval`
- durable sync env mirrors such as `KEI_DOWNLOAD_DIR`, `KEI_ALBUM`,
  `KEI_LIBRARY`, `KEI_THREADS`, and `KEI_WATCH_WITH_INTERVAL`
- old TOML aliases such as `[filters].album`, `[filters].exclude_albums`,
  `[filters].library`, `[download].threads_num`, and `[metrics].port`
- hidden command aliases such as `kei setup`, `kei retry-failed`, and
  `kei reset-state`
