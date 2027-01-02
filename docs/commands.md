# Commands

This page lists every kei command, its main options, and what it changes. Run `kei <command> --help` for the full option list of the version you have installed. Running `kei` with no command prints the help.

| Command | What it does | Contacts iCloud |
|---|---|---|
| [`sync`](#sync) | Download photos and videos | Yes |
| [`login`](#login) | Sign in and save the session, or handle a two-factor code | Yes |
| [`list`](#list) | List albums or libraries | Yes |
| [`password`](#password) | Save, remove or locate the saved iCloud password | No |
| [`reset`](#reset) | Start over the state database, library listing or saved session | No |
| [`migrate-state`](#migrate-state) | Use a state database from kei v0.24 or older | Yes |
| [`config`](#config) | Show the settings kei will use, or create a config file | No |
| [`status`](#status) | Show what is saved, owed and failed | No |
| [`doctor`](#doctor) | Check the local setup for common problems | Only with `--live` |
| [`support-export`](#support-export) | Save a support file for a bug report | No |
| [`manifest`](#manifest) | List every file kei tracks, as JSON or CSV | No |
| [`import-existing`](#import-existing) | Adopt photos already in your download folder | Only without `--offline` |
| [`verify`](#verify) | Check that saved files exist and match their checksums | No |
| [`reconcile`](#reconcile) | Queue missing or damaged files to download again | No |
| [`service`](#service) | Keep syncing in the background (`service run`) | Yes |

## Options, environment variables and the config file

The config file holds the settings you want to keep: account, download folder, albums, metadata and schedule. Command-line flags change one run. Environment variables point kei at its config and data folders, name the Apple ID, and supply a password file or command, which suits Docker and service managers. See [Configuration](configuration.md) and [`example.config.toml`](../example.config.toml) for every config key.

### Options for every command

| Option | What it does |
|---|---|
| `--config <PATH>` | Config file to use. Same as `KEI_CONFIG`; `--config` wins when both are set. |
| `--log-level <LEVEL>` | `debug`, `info`, `warn` or `error`. Same as `KEI_LOG_LEVEL`. Overrides `log_level` in the config file. The default is `info`. |
| `-v`, `--verbose` | Plain `info` log lines instead of the friendly display. Same as `--log-level info`. |

These options work before or after the command name: `kei --config /path/config.toml status` and `kei status --config /path/config.toml` are the same. Options that belong to a command, such as `--password-file` or `--library`, go after the command name and before any subcommand, for example `kei password --password-file /run/secrets/icloud_password set` or `kei list --library shared albums`.

Without `--config`, kei uses `~/.config/kei/config.toml`, or `/config/config.toml` in the Docker image. [Configuration](configuration.md) has the full lookup order. If the file does not exist, commands run with the defaults, but `sync` and `import-existing` stop because `[download].directory` is not set. A `--config` path in a folder that does not exist is an error.

### How settings combine

A flag wins over its environment variable, and both win over the config file. Most settings exist only in the config file. [Configuration](configuration.md#how-flags-environment-variables-and-the-file-combine) lists which flags and environment variables override which settings. [Sign in](sign-in.md) explains the password sources.

`RUST_LOG`, when set, replaces the log filter and turns off the friendly display. Environment variables that older releases read for sync settings, such as `KEI_DOWNLOAD_DIR`, are ignored; see [removed settings](removed-settings.md). kei refuses retired flags and config keys before signing in, and says what replaces them.

`kei config show` prints the settings kei will use. Use it to check a config before a sync.

### Before you run a command

Run one kei per account at a time. Stop a background service before running a command that changes state, such as `sync`, `reset` or `reconcile`; see [Background sync](background-sync.md#who-does-what).

The first command that opens the state database of an older kei release upgrades it, even `kei status`. Follow the [upgrade checklist](upgrade.md) first.

Exit codes are listed in [Backup maintenance](backup-maintenance.md#exit-codes).

## sync

Downloads the selected photos and videos from iCloud into `[download].directory`, then writes the metadata the config asks for. Without `[watch].interval`, kei syncs once and exits. With it, kei keeps syncing at that interval until you stop it.

```sh
kei sync
kei sync --config /path/to/config.toml --dry-run
kei sync --skip-created-before 2025-01-01 --skip-created-after 2025-01-07
```

| Option | What it does |
|---|---|
| `--dry-run` | Signs in and lists the library, then logs how many files and bytes a sync would download. Nothing is downloaded, and your files and what kei has recorded are not changed. Runs once even when `[watch].interval` is set. |
| `--only-print-filenames` | Like `--dry-run`, but prints the path of each file a sync would download. |
| `--skip-created-before <DATE>`, `--skip-created-after <DATE>` | Limit this run to photos taken in a date range, such as `2025-01-02`. Both dates are inclusive. Replaces `[filters].skip_created_before` and `[filters].skip_created_after` for this run. Add a time, such as `2025-01-02T14:30:00`, to compare in this computer's time zone. |
| `--no-progress-bar` | Show plain log lines instead of the friendly progress display. |
| `--friendly`, `--no-friendly` | Turn the friendly progress display on or off. It is on by default in a terminal, and off when output is not a terminal, in a container, under `kei service run`, or with `--log-level`, `-v`, `--no-progress-bar`, `--only-print-filenames` or `[report].json`. |
| `-p`, `--password`, `--password-file`, `--password-command` | Password for this run. See [Sign in](sign-in.md). |
| `--save-password` | After signing in, save the `--password` value in the system keyring or an encrypted file. `kei password set` is the usual way. |
| `--refresh-metadata` | Rewrite the metadata of every saved photo without downloading again. Runs once. Needs the whole library selected. |
| `--repair-capture-timestamps` | With `--refresh-metadata`, replace the date taken stored in each file with the one iCloud has. This can overwrite what the camera recorded. |

What it changes: downloads new files, writes the metadata set in `[metadata]`, and updates the state database, the saved session, `health.json` in the data folder and, when set, the `[report].json` file. With `[watch].interval` set, it also serves `/healthz` and `/metrics` on `[server].port`. It never deletes files, and it replaces a file only while the file still holds the bytes kei recorded for it. `--refresh-metadata` and `--repair-capture-timestamps` are described in [Backup maintenance](backup-maintenance.md#refresh-catalogue-and-configured-outputs). `--repair-truncated` is retired; use [`reconcile --inspect-path`](#reconcile).

## login

Signs in to iCloud and saves the session in the data folder, so later commands do not need a two-factor code. It downloads nothing. If the saved session is still valid, it just confirms that.

```sh
kei login
kei login get-code
kei login submit-code 123456
```

| Subcommand or option | What it does |
|---|---|
| (none) | Sign in, and ask for a two-factor code if Apple wants one. |
| `get-code` | Ask Apple to send a two-factor code to your trusted devices. |
| `submit-code <CODE>` | Enter the 6-digit code without a prompt. Spaces and dashes are ignored, so `123-456` works. Leave `<CODE>` out, or use `-`, to read it from standard input; `KEI_TWO_FACTOR_CODE` also works. A set `KEI_TWO_FACTOR_CODE` is used instead of standard input unless you pass `-`. |
| `-p`, `--password`, `--password-file`, `--password-command` | Password for this sign-in. Put them before `get-code` or `submit-code`. |

Use `get-code` and `submit-code` when kei runs without a terminal, such as in Docker or under a service manager. Run them as the same user and with the same `--config` as the service. A waiting `kei service run` continues with the new session. See [Sign in](sign-in.md) and [Docker](docker.md).

What it changes: the saved session in the data folder. Nothing else.

## list

Lists the albums or libraries on the account. Use the names in `[filters].albums` and `[filters].libraries`.

```sh
kei list libraries
kei list albums
kei list --library primary albums
```

| Subcommand or option | What it does |
|---|---|
| `libraries` | List every library on the account, such as `PrimarySync (primary)` and each Shared Library. |
| `albums` | List the albums kei found in the last sync, grouped by library. Run `kei sync` once first. |
| `--library <NAME>` | Only list albums in this library. Repeat for more. Takes `primary`, `shared`, a name from `kei list libraries`, or `!name` to leave one out. Same as `KEI_LIBRARY`. `list libraries` ignores it. |
| `-p`, `--password`, `--password-file`, `--password-command` | Password for the sign-in. |

Both subcommands sign in first. What it changes: the saved session, if signing in refreshes it.

## password

Saves, removes or locates the iCloud password kei uses to sign in. It does not contact iCloud, so `set` does not check that the password is right.

```sh
kei password set
kei password --password-file /run/secrets/icloud_password set
kei password backend
```

| Subcommand | What it does |
|---|---|
| `set` | Save the password from `--password`, then a password command, then a password file, then a prompt. The command and file come from the flags, `KEI_PASSWORD_COMMAND` and `KEI_PASSWORD_FILE`, or `[auth].password_command` and `[auth].password_file` in the config. Without a terminal, give a file or command. |
| `clear` | Remove the saved password. |
| `backend` | Print where the password is saved: `keyring`, `encrypted-file` or `none`. |

The password flags go before the subcommand. The Apple ID comes from `[auth].username` or `ICLOUD_USERNAME`. [Sign in](sign-in.md) explains where the password is saved and when to use a password file or command instead.

What it changes: the saved password in the system keyring or kei's encrypted file. Nothing else.

## reset

Starts over one part of kei's saved data. None of these subcommands contacts iCloud or deletes photos.

```sh
kei reset session
kei reset sync-token --yes
kei status --leftovers
kei reset leftovers
```

| Subcommand | What it does |
|---|---|
| `session` | Delete the saved iCloud session. The next sign-in needs your password and a two-factor code again. The saved password and the state database are kept. Try this when two-factor codes keep failing. |
| `sync-token` | Make the next sync list the whole library again instead of only what changed. This can take a long time on a large library. Saved files and their records are kept. |
| `state` | Start the state database over. The list of saved files is kept, so the next sync lists every library again and takes those files over instead of downloading them. kei also keeps its record of copies whose photos were deleted in iCloud. Files it does not take over are listed by `kei status --leftovers`. |
| `leftovers` | Forget the list of files kei saved before an upgrade or `kei reset state` and did not take over, and of [temporary metadata files](backup-maintenance.md#temporary-metadata-files) kei kept. The files stay on disk. |

`session`, `sync-token` and `state` ask first. Add `-y` or `--yes` to skip the question; without a terminal, they stop with an error unless `--yes` is given. `reset state` on a state database from an older release needs `[download].directory` set.

Use `reset state` only when told to by a guide or an issue. It is not a fix for sign-in problems; use `reset session` for those.

## migrate-state

Copies a state database from kei v0.24 or older, which does not record which Apple ID it belongs to, into the state of the account in your config. Follow [account-state migration](account-state-migration.md) before you run it.

```sh
kei migrate-state --config /path/to/config.toml --legacy-db /path/to/legacy.db --confirm-ownership
```

| Option | What it does |
|---|---|
| `--legacy-db <PATH>` | The older database file. Required. |
| `--confirm-ownership` | Confirms the database belongs to the Apple ID in your config. Required. Check this yourself first. |
| `--code <CODE>` | Two-factor code for the sign-in, when kei cannot ask for one. |
| `-p`, `--password`, `--password-file`, `--password-command` | Password for the sign-in. |

kei signs in from scratch to check the account, even with a saved session. It refuses when the account already has a state database, and never overwrites or merges one. What it changes: creates the account's state database, and saves the new session from the sign-in. The old database and its files are left in place. A password saved in the old encrypted file is not copied; save it again with `kei password set`.

## config

Shows the settings kei will use, or creates a config file.

```sh
kei config show
kei config setup
kei config setup -o /path/to/config.toml
```

| Subcommand | What it does |
|---|---|
| `show` | Print the settings kei will use as TOML. Most settings left at their default are not printed; [example.config.toml](../example.config.toml) lists every default. A config kei cannot use is refused with what to change, so this is a safe way to check a config. |
| `setup` | Create a config file by answering questions. Needs a terminal. |
| `setup -o <PATH>`, `--output <PATH>` | Write the file here instead of the `--config` path. |

`setup` asks before overwriting an existing file, and saves nothing if you quit before the last step. It can save your password in the system keyring or an encrypted file, or record a password file or command in the config. It does not sign in. Its last question offers to start a sync; the default is no. To set up a new backup, see the [README](../README.md#quick-start-on-your-computer).

What it changes: `show` changes nothing. `setup` writes the config file and, if you choose, the saved password.

## status

Shows whether the recorded backup is complete, then when the last sync ran, in this computer's time zone, and what the state database records: copies saved, owed (still to download), failed, locally modified, and copies kept until you act. With a metadata output enabled, it also shows metadata writes still owed. Its `Scope:` line says whether the selection covers the whole library or only part of it.

```sh
kei status
kei status --failed
```

| Option | What it does |
|---|---|
| `--failed` | List files that failed to download, with the error. |
| `--pending` | List files the next sync still has to download. The list comes from the last sync, so it can include files your current settings no longer select. |
| `--downloaded` | List downloaded files. |
| `--leftovers` | List files kei saved before an upgrade or `kei reset state` and did not take over, and [temporary metadata files](backup-maintenance.md#temporary-metadata-files) kei kept after it was stopped during a metadata write. kei no longer tracks them. A file can be the only copy of a photo, so check it before you delete it. |

Lists stop after 200 entries. `status` reads the state database only; it does not check the files on disk. Use [`verify`](#verify) for that. Without a config file, it cannot tell which libraries and albums you select, so the scope is unknown. [Backup maintenance](backup-maintenance.md#unfinished-work-and-health) explains each count.

What it changes: nothing, apart from upgrading an older release's state database on first use.

## doctor

Checks the local setup and prints the result with your Apple ID and password settings removed. It checks that the config file can be read, the password source, the download folder, the state database, the saved session, `health.json` and the `[report].json` file. It runs even when the config file has an error, and reports that error.

```sh
kei doctor
kei doctor --json
```

| Option | What it does |
|---|---|
| `--json` | Print the report as JSON. |
| `--live` | Also ask iCloud whether the saved session is still valid. This is the only check that contacts iCloud. It does not sign in. |

`doctor` exits with an error when any check reports an error. For a bug report, use [`support-export`](#support-export) instead.

What it changes: nothing, apart from upgrading an older release's state database on first use.

## support-export

Saves a support file for a bug report, with names, paths and iCloud IDs left out. It works offline: it does not sign in, list the library or repair anything, and you do not need to run a sync first. kei never uploads the file. Read it before you attach it to an issue.

```sh
kei support-export
kei support-export --output /tmp/kei-support.json
```

| Option | What it does |
|---|---|
| `--output <PATH>` | File to write. The default is `kei-support.json` in the current folder. kei never overwrites an existing file. |

Run it with the same config and data folder as your sync. [Support export](support-export.md) covers Docker and what the file contains.

What it changes: writes the support file only.

## manifest

Prints every file kei tracks, from the state database, as JSON or CSV. It does not contact iCloud or need a password. Use it for your own inventory or scripts.

```sh
kei manifest > manifest.json
kei manifest --format csv > manifest.csv
```

| Option | What it does |
|---|---|
| `--format <FORMAT>` | `json` (the default, a JSON array) or `csv` (one row per file). |

The output includes file paths, checksums, album names and iCloud IDs, so keep it private. [Manifest export](manifest.md) describes every field.

What it changes: nothing, apart from upgrading an older release's state database on first use.

## import-existing

Adopts photos already in your download folder, such as an icloudpd archive, so the next sync does not download them again. kei signs in, lists the selected libraries, works out where each photo would be saved with your current settings, and adopts the file at that path when its size matches. It downloads nothing.

```sh
kei import-existing --dry-run
kei import-existing
kei import-existing --match-adjacent-days --offline --dry-run
kei import-existing --match-content --offline --dry-run
```

| Option | What it does |
|---|---|
| `--dry-run` | Show how many files would be adopted, without changing what kei has recorded. Shows per-library counts when more than one library is selected, breaks down unmatched copies by size and kind, and prints up to 20 sample unmatched planned paths so you can spot folder or filename mismatches. |
| `--match-adjacent-days` | Also search adjacent-day folders and the planned folder (in the same library and album layout) for existing files whose contents match iCloud's checksum, and adopt unique matches where they are. In `--dry-run`, prints up to 200 verified matches and ambiguous duplicates without changing state. |
| `--match-content` | Scan the entire download folder for existing files whose contents match iCloud's checksum, whatever their name or folder, and adopt unique matches where they are. Only files whose size matches a needed photo are read. Cannot be combined with `--match-adjacent-days`. |
| `--offline` | With `--match-adjacent-days` or `--match-content`, check unmatched copies already recorded in the state database without signing in to iCloud. |
| `--library <NAME>` | Library to import; repeat for more. Takes `primary`, `shared`, `all`, a name from `kei list libraries`, or `!name`. Replaces `[filters].libraries` for this run. |
| `--no-progress-bar` | Show plain log lines instead of the friendly progress display. |
| `-p`, `--password`, `--password-file`, `--password-command` | Password for the sign-in. |

`[download].directory` must be set and must exist. Use the same config for the import and later syncs. A file with the wrong name, folder or size is left alone and counted as unmatched, and the next sync may download another copy. When more than one library is selected, kei prints per-library counts. When copies are unmatched, kei also prints their total size and kind (originals, edits, RAW/JPEG pairs, Live Photo videos) and up to 20 sample unmatched planned paths. After a non-dry-run import, run `kei manifest` to export every recorded and unmatched copy as JSON or CSV. When iCloud lists no photos and kei has no record of any, the import stops, because that is often a temporary iCloud or sign-in problem. Running the import also lets kei update files that an earlier sync found in place; see [copies that need you](backup-maintenance.md#copies-that-need-you). [Migrating from icloudpd](migration-from-icloudpd.md) walks through matching an existing archive.

What it changes: the state database and, unless `--offline` is set, the saved session. It does not change, move or delete your files. `--strict`, `--recent` and `--force-empty` are no longer accepted.

## verify

Checks that each file the state database records as saved is still on disk. With `--checksums`, it also compares each file's contents in one read with both the SHA-256 kei recorded and the iCloud checksum stored in the state database, without signing in.

```sh
kei verify
kei verify --checksums
```

| Option | What it does |
|---|---|
| `--checksums` | Also compare each file with kei's recorded SHA-256 and iCloud's stored checksum offline. Copies without a recorded checksum or whose bytes changed after download (such as copies with embedded metadata) are counted separately. This reads every file, so it takes a while on a large library. |

Copies that still hold the untouched bytes kei downloaded fail the check if they do not match iCloud's stored checksum; copies with embedded metadata, older or adopted copies without recorded original bytes, copies waiting on a newer iCloud version, and unknown checksum formats are reported as "cannot be checked against iCloud" and do not fail. A different SHA-256 can mean you edited the file. Locally modified copies are counted on their own line and never fail the check. Copies your selection no longer wants are counted separately, and the files still on disk for them are listed. Copies of photos deleted in iCloud may be the only ones left, so they have their own line and are never listed for removal; a damaged or unreadable one fails the check, a missing one does not. `verify` exits with an error when files are missing, different, mismatched against iCloud or unreadable. To download missing files again or replace a damaged file, run [`reconcile`](#reconcile). [Backup maintenance](backup-maintenance.md#unfinished-work-and-health) has the details.

What it changes: nothing, apart from upgrading an older release's state database on first use.

## reconcile

Finds saved files that are missing from the download folder and queues them, so the next sync downloads them again to the same paths. It can also mark one damaged file to be replaced. It never deletes or changes files.

After you change `[download].directory`, it also makes the new folder the download folder, as it is. Files there that differ from the copies kei saved are listed as `DIFFERENT:` and counted as locally modified; kei does not replace them. See [A changed download folder](storage.md#a-changed-download-folder).

```sh
kei reconcile --dry-run
kei reconcile
kei reconcile --inspect-path /photos/2024/06/01/IMG_0001.HEIC
kei reconcile --inspect-path /photos/2024/06/01/IMG_0001.HEIC --confirm-damage SHA256:SIZE
```

| Option | What it does |
|---|---|
| `--dry-run` | List missing files without changing anything. |
| `--inspect-path <PATH>` | Print the fingerprint of one saved file in the download folder. Changes nothing. |
| `--confirm-damage <FINGERPRINT>` | With `--inspect-path`, mark that file as damaged. The next sync downloads it again and replaces it, but only if it still has that fingerprint. |

Confirm damage only when you are sure the file is damaged and not an edit you made. If the file changes before the next sync, kei refuses to replace it; inspect it again. `[download].directory` must be set, unless a sync has recorded the folder. `kei reconcile trust-legacy-files` is retired and changes nothing; run `kei sync` instead. See [Backup maintenance](backup-maintenance.md#repair-a-confirmed-damaged-copy).

What it changes: the state database only. The next `kei sync` does the downloading.

## service

`kei service run` keeps kei running and syncing on a schedule. It works like `kei sync` with two differences: it keeps running, and when `[watch].interval` is not set it syncs once a day. kei does not install or start itself. Start `kei service run` from systemd, launchd, Task Scheduler or Docker, or run it in a terminal to test. [Background sync](background-sync.md) has examples for each, and the [Docker guide](docker.md) covers containers.

```sh
kei service run --config /path/to/config.toml
```

| Option | What it does |
|---|---|
| `-p`, `--password`, `--password-file`, `--password-command` | Password for signing in. |
| `--skip-created-before <DATE>`, `--skip-created-after <DATE>` | Limit the date range, as for `kei sync`. Keep lasting settings in the config file instead. |
| `--dry-run`, `--only-print-filenames` | Run one preview cycle, as for `kei sync`, and exit. |
| `--no-progress-bar`, `--save-password` | As for `kei sync`. |

`service run` always writes plain log lines; it has no friendly display. It refuses `--refresh-metadata`; run that with `kei sync`. When Apple asks for a new two-factor code, the service waits; run `kei login get-code` and `kei login submit-code <CODE>` as the same user with the same `--config`.

What it changes: the same as [`sync`](#sync), every cycle. It also serves `/healthz` and `/metrics` on `[server].port` (9090 by default); see [Monitoring](monitoring.md).

`kei install`, `kei uninstall` and `kei service status` were removed in v0.30.0. To remove a service an older kei set up, see [Background sync](background-sync.md#remove-a-service-an-earlier-kei-install-set-up).
