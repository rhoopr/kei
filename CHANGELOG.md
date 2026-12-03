# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [Unreleased]

### Changed

- `kei sync --dry-run` logs the total size of what the sync would download (`would_download_bytes`, and `size` such as `61.8 GB`), with separate counts of originals, edits, RAW/JPEG alternatives, Live Photo videos and other files. Before, it gave only the number of files. The upgrade guide now says that the first sync after upgrading from a release that did not save edits downloads one more file for each edited photo, possibly tens of GB, and suggests a dry run first ([#1262](https://github.com/rhoopr/kei/issues/1262)).

### Fixed

- When Apple refused a saved session with HTTP 421, kei logged Apple's whole response at WARN, including the `trustTokens` value that lets a device skip two-factor sign-in. `kei login` logged it again. Sign-in errors now give the HTTP status, Apple's numeric error code and the response size, never the response itself. This covers every sign-in, two-factor and session-check error, and the message for a response kei could not read. Apple's error messages for you, such as "Check the account information you entered and try again", are still shown. If you collected logs from an earlier release, delete the lines that contain `trustTokens` ([#1262](https://github.com/rhoopr/kei/issues/1262)).
- A correct password could fail with `-20283` ("Check the account information you entered and try again") after Apple refused an old saved session: the password sign-in still sent that session's cookies, session headers and trust token. Moving the session files out of the config folder was the only fix. Now, when a password sign-in fails after kei loaded a saved session, and Apple's answer points at the session rather than the password, kei deletes the saved session files and signs in once more from a clean state. `kei login` asks for the password once, not twice. Apple may then ask for a two-factor code, as it does after any fresh sign-in. A wrong password (`-20101`), a locked account (`-20209`), rate limits and Apple server errors are not retried ([#1262](https://github.com/rhoopr/kei/issues/1262)).
- The `iCloud Password:` and 2FA code prompts could appear in the middle of a log line, because log lines are written by a background thread. A prompt now waits up to a quarter of a second for earlier log lines to be written first ([#1262](https://github.com/rhoopr/kei/issues/1262)).

## [0.30.0-rc.1] - 2026-12-03

The first v0.30 release candidate. It reads the same `config_version = 2` config and schema 7 state file as beta.5, so a beta.5 backup opens unchanged. For a backup from an earlier beta, or from v0.26 and before, read the [v0.30 upgrade checklist](docs/upgrade.md) first.

### Changed

- `kei setup` builds its config as the settings kei reads and checks it the way `kei sync` will before showing it, so it can no longer write a config that sync refuses. The download folder, the app data folder and a custom folder pattern are checked when you enter them, with the message sync would give, instead of failing on the first sync. The written file uses the same serializer as `kei config show`, so any name or path is quoted correctly. Each setting you did not choose is listed as a comment with its default: `log_level` now shows `info`, which is the default, and `[server]`, `[photos]` and `[ui]` list `bind`, `edited_as_primary` and `progress_bar`. The empty "Quality" step is gone ([#1193](https://github.com/rhoopr/kei/issues/1193)).
- kei saves a fingerprint of the metadata settings so it knows when every copy needs checking again, and each copy's record is keyed by it. Settings the pre-v0.30 switches could describe were saved in the switches' old encoding, which kei rebuilt on every metadata pass. kei now builds every fingerprint in one form and only reads the old one: a saved fingerprint in the old form that names the current settings is kept as it is, so no copy is checked again or rewritten. When the settings change, or with `--refresh-metadata`, the new form replaces it ([#1192](https://github.com/rhoopr/kei/issues/1192)).
- Writing embedded metadata reads the media file once fewer. kei hashed the whole file before preparing a rewrite only to check it against the hash the metadata pass had just taken, and then the writer checked it again. The writer's check is now the only one before it writes, and an interrupted replacement is settled once per copy instead of twice. A copy changed after the pass hashed it is still left as it is and counted as changed locally ([#1192](https://github.com/rhoopr/kei/issues/1192)).
- kei read a HEIC's source GPS for sidecars with a second HEIF parser of its own, apart from the one that probes and writes the file. Both now use the same reader, so the GPS time, speed and accuracy in a sidecar come from the same Exif item the writer repairs. On damaged or unusual item maps the two parsers had accepted different files: GPS is now read from an Exif item stored in several pieces, and not read from files the writer would refuse, such as a box with no size or a duplicate `iloc` entry. A file whose primary item is missing from `iinf` is now refused by the probe and writer too. The fuzz targets `heif_atoms` and `heif_xmp_probe` drive this reader, and the test-only HEIF writer and Exif and preservation copies were removed ([#1192](https://github.com/rhoopr/kei/issues/1192)).
- `kei support-export` wrote version 2 of its file. It kept the four kinds of diagnostic the v0.30 sync records (library discovery, metadata writes, task errors, and process startup and shutdown), the cycle counters `SyncStats` has, and the settings kei still has. The inventory, lookup, sync-token, checkpoint, transfer-pass, import, publication and recovery records, the storage and compaction counters, and fixed values for retired settings such as `per_asset`, `strict`, `recent_limit_present` and the rendition policy, were gone. Records an earlier release saved were dropped when history was read and counted in their record's `observations_omitted`, so an export marked itself partial until they rotated out; the next sync left them out of the history file. Cycle records and the export's view of the config file came from one projection, so both carried `metadata_embed_fields` and `metadata_sidecar_fields`, and the file view reported the thread count kei uses (10, or 1 with a bandwidth limit) instead of 3 ([#1190](https://github.com/rhoopr/kei/issues/1190)).
- `report.json` moved to schema 8: `options.file_match_policy` and `options.live_photo_mode` used the config file's spelling, such as `name-size-dedup-with-suffix` and `image-only`, instead of `namesizededupwithsuffix` and `imageonly` ([#1190](https://github.com/rhoopr/kei/issues/1190)).
- Checking merged duplicates and burst frames against the Photos library view reads iCloud's library index up to 8 pages at a time instead of one. A 64k-photo library took about 12 minutes one page at a time, and every new burst or merge reads the whole index again. The read still has to list every photo the index counts: a page that comes back short is read again from where it stopped, and a read that ends early or fails still saves every merged duplicate and burst frame, except that an expired session makes them wait for a new one, as before. Queried smart folders are read one page at a time as before, and now log `Reading a smart folder` progress at most every 30 seconds ([#1163](https://github.com/rhoopr/kei/issues/1163)).
- When iCloud refuses the session, kei signs in again the same way at startup, during a cycle and after a watch-mode wait: it checks the saved session with Apple, and only if that fails clears the session's routing state and signs in with the password. A cycle iCloud refused used to try only the saved session. Library discovery at startup now treats an HTTP 401, 403 or 421 from any CloudKit request as a refused session and signs in again once, as a cycle already did; before, only some requests counted. When signing in again needs a 2FA code, one-shot runs also send the `2fa_required` notification, and a watch-mode wake that finds the session invalid waits for the code before the cycle instead of during it ([#1191](https://github.com/rhoopr/kei/issues/1191)).
- `kei login`, `list`, `import-existing`, `migrate-state` and `password set` now refuse the same password settings `kei sync` refuses: `[auth].password` in the config file, both `password_file` and `password_command` in `[auth]`, both a password file and a password command on the command line or in the environment, and a password command on Windows. Before, they ignored `[auth].password` and used the stored password or a prompt, ran the command when both sources were set, and on Windows failed when the command could not start. `kei doctor` reports these with the same rules; commands that never read a password, such as `reset`, `status` and `password backend`, still run ([#1193](https://github.com/rhoopr/kei/issues/1193)).
- A password, password file or password command given on the command line or in the environment now replaces every password source in the config file. `kei password set` also stores a password given with `--password` or `ICLOUD_PASSWORD` instead of ignoring it ([#1193](https://github.com/rhoopr/kei/issues/1193)).
- `kei doctor --missing-reference-inventory`, retired in v0.30, no longer appears in `kei doctor --help`. Without `--live --json` it used to fail with a usage error (exit 2) saying those flags were required; it now prints why the command is gone and exits 1, as it did with them ([#1194](https://github.com/rhoopr/kei/issues/1194)).

### Fixed

- `kei setup` wrote its config file in place and then restricted its permissions, so an interrupted write could leave a partial config, and the file was briefly readable by other users. Setup and the config kei saves on a first sync now write a temporary file readable only by you, sync it, move it into place and sync the folder. Setup replaces the file a link points to, creating it if it does not exist yet, keeps the link, and keeps the file's owner. A file that cannot be swapped, such as a single-file Docker bind mount, is written in place as before. The first-run config never replaces anything at the config path, and no longer writes through a link to a missing file there. `kei config show` uses the same serializer, and its output is unchanged ([#1193](https://github.com/rhoopr/kei/issues/1193)).
- With `--password-file` or `KEI_PASSWORD_FILE` and `[auth].password_command` in the config file, kei ran the config file's command and never read the file ([#1193](https://github.com/rhoopr/kei/issues/1193)).
- The warning each cycle logs when a Shared Library is not selected, and the [`kei status` docs](docs/backup-maintenance.md) for that scope reason, said its photos were moved there. The count covers every photo in that library the personal library links to, however it got there. The warning also said the photos were not backed up and told you to set `libraries = ["all"]`, although another config may back that library up. It now says this config does not save them and suggests adding the library to the current list, for example `libraries = ["primary", "shared"]` ([#1231](https://github.com/rhoopr/kei/issues/1231)).
- A personal-library stand-in whose link to the Shared Library kei could not read was counted as a photo in an unselected Shared Library, so the warning and `Scope:` could report a library as not selected when every library was. kei now counts these apart and logs a separate warning with their number; they no longer make the scope partial ([#1231](https://github.com/rhoopr/kei/issues/1231)).
- `kei verify` no longer fails on copies the selection no longer wants, such as merged duplicates and burst frames left out since [#1178](https://github.com/rhoopr/kei/issues/1178) or album copies of a photo that left the album. Before, removing such a file counted it as missing and made verify exit 1 while `kei status` reported the backup complete, and `kei reconcile`, which it suggested, did nothing for it. These copies are now counted on their own line as still on disk, removed or unreadable, and the files still on disk are listed so you can remove them; a file that is, or may be, the file of a copy kei keeps, such as a selected or locally modified copy whose path differs only by case, is left off the list ([#1229](https://github.com/rhoopr/kei/issues/1229)).
- After a resumed download, `bytes_downloaded` in `report.json`, `KEI_BYTES_DOWNLOADED` and the cycle's byte count included the bytes an earlier, interrupted run had already fetched, so a video resumed at 900 MB of 1 GB counted 1 GB again. They now count only the bytes received in the run that reports them ([#1194](https://github.com/rhoopr/kei/issues/1194)).
- Errors for folder patterns and selections set in the config file named `kei sync` flags that no longer exist, such as `--folder-structure-albums` and `--album`. They now name the config key: `[download].folder_structure`, `folder_structure_albums` and `folder_structure_smart_folders`, and `[filters].albums`, `smart_folders` and `libraries`. A library error from `kei import-existing --library` still names the flag. When two selected shared libraries share a `{library}` folder name, the error told you to use a longer `--library` prefix, which matches no library; it now tells you to select one by its full zone name ([#1250](https://github.com/rhoopr/kei/issues/1250)).

### Removed

- The friendly-mode lines for per-file download retries (`Retrying after iCloud error in Ns.` and `Skipping this item; it will retry on the next sync.`) are gone. The v0.30 sync never printed them, and the per-file `Back on track.` after a retry went with them; the `Retryable error, retrying` log line still records each retry ([#1194](https://github.com/rhoopr/kei/issues/1194)).
- `/metrics` no longer lists five series nothing has updated since the v0.30 sync replaced the previous engine, so they always read 0: `kei_state_mark_downloaded_zero_rows_total`, `kei_state_mark_failed_zero_rows_total`, `kei_sync_checkpoint_decisions_total`, `kei_sync_targeted_record_lookups_total` and `kei_sync_transfers_deferred_after_checkpoint_total` ([#1194](https://github.com/rhoopr/kei/issues/1194)).

## [0.30.0-beta.5] - 2026-11-30

Read the [v0.30 upgrade checklist](docs/upgrade.md) before opening an existing backup with this beta. It reads only `config_version = 2`, so a config from an earlier v0.30 beta is refused until you [move it](docs/upgrade.md#coming-from-a-v030-beta), and it moves the state file to schema 7, which earlier betas refuse to open.

### Added

- `kei manifest` gained `imported_by_name` and `imported_by_bundle_id`, the app that added each photo to the library as iCloud reports it (for example `WhatsApp` and `net.whatsapp.WhatsApp`), so scripts could sort photos into albums by source. kei began requesting `importedByDisplayNameEnc` and `importedByBundleIdentifierEnc` for them. Earlier releases did not, and iCloud sends a photo again only when it changes, so photos saved before upgrading showed `null` until `kei reset sync-token` and a sync listed every library again ([#941](https://github.com/rhoopr/kei/discussions/941)).
- The first sync after an upgrade warned, with their count, when copies the previous state recorded were not in the libraries `[filters].libraries` selected. Earlier releases saved selected albums and smart folders from every library, so those copies stopped syncing while the cycle still reported complete. Copies of photos in a selected library, copies whose file was gone or had changed size, and every copy until each selected library had been listed were not counted. The files stayed on disk and were listed as leftovers. Adding the library later adopted the files still at their planned paths and downloaded the others again ([#1074](https://github.com/rhoopr/kei/issues/1074)).
- The [safety contract catalog](docs/architecture.md#user-guarantees) listed five user guarantees, each with an owner and a test that runs real sync cycles: an upgrade keeps saved copies, a restart finishes owed work, a failing copy never holds up others, an unchanged cycle is quiet, and metadata finishes after a restart. A new test killed the real `kei sync` process at five named points (mid-download, after publishing a copy before recording it, after a metadata receipt, after an embedded rewrite before recording it, and between listing pages) and checked that the next run recovered and the one after downloaded nothing. The kill points exist only with the private, test-only `__test_kill_points` Cargo feature, which also accepts plain-HTTP download URLs on the local machine. Release archives and the Docker image do not enable it, and no build that is installed or shipped should. Every pull request ran these tests on Linux ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- Pull requests that change platform-sensitive code (file publication and replacement, `fs_util`, the download driver, metadata writers, code with platform `cfg` attributes, Cargo files and workflows) ran the macOS and Windows test jobs before merge, where before those ran only after merge. Pull requests that changed only documentation skipped the build jobs. The rule lives in `scripts/ci/routing.py`. A nightly job ran the publication, replacement and sync-core tests on loop-mounted ext4, xfs, btrfs and case-folded ext4, with a real full disk, a permission failure and a lazy unmount between syncs; exFAT, NFS and SMB ran as a reported, non-blocking tier. Release qualification downloaded pinned earlier releases, checked them against their published checksums, compared the schema each one creates with the checked-in copy, and ran the candidate's upgrade, first sync and an unchanged repeat sync ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- The Windows test job ran the Task Scheduler commands from the [background sync guide](docs/background-sync.md#windows) as written, in Windows PowerShell and PowerShell 7, with a stand-in program and task name. It read the task back, checked the logon trigger, the 5-minute repetition with no end, "Do not start a new instance", the time limit and the `service run --config` action, and removed the task without starting it. Pull requests that changed the guide ran that job. A Windows test removed the download folder's drive letter (`subst /d`) while downloads ran and a file on the drive was open, and checked that the cycle stopped, nothing was created, and the next cycle finished once the drive was back ([#1048](https://github.com/rhoopr/kei/issues/1048)).

### Changed

- kei stopped requesting 58 of the 107 photo fields it asked iCloud for, the ones nothing in kei read: every resource's width, height and fingerprint, the large-JPEG and Apple sidecar resources no download option used, `duration`, `orientation`, `isExpunged`, the Live Photo duration and key-frame fields, and edit, HDR, burst and album-order fields such as `adjustmentType`, `adjustmentSimpleDataEnc`, `adjustedMediaMetaDataEnc`, `assetHDRType`, `burstFlagsExt`, `position` and `isKeyAsset`. Most came from icloudpd's list. The catalog stores only the fields kei requests, so a photo's stored record drops them the next time iCloud sends it; no file is downloaded or rewritten for that. kei also stopped copying 23 raw iCloud fields into its metadata, where nothing read them. What kei writes into files and sidecars did not change ([#942](https://github.com/rhoopr/kei/issues/942)).
- Logs and error messages no longer carried iCloud URLs in full, response bodies or photo record names. A CloudKit or sign-in URL appeared without its query string, which holds the account's `dsid` and client ID; a download URL, whose path is a token for one file, appeared as its host only, and request errors left the URL out. This also kept download URLs out of a failed copy's saved error, and so out of `kei status` and `report.json`. An HTTP 421 from CloudKit was still logged at WARN, now with the endpoint and a reason (`missing_web_auth_cookie`, `no_auth_method`, `service_not_activated`, `session_rejected`) in place of the response body; other error bodies were no longer logged at DEBUG. Photo record names in logs became an 8-character alias, the start of the name's SHA-256, so lines about one photo still match across runs. The password redaction in logs was unchanged ([#942](https://github.com/rhoopr/kei/issues/942)).
- `report.json` was created readable by its owner only (mode 0600) on Linux and macOS, whatever the umask, including when it replaced an existing report; before, it got the umask's mode, often readable by everyone. The [report docs](docs/backup-maintenance.md) now say it is a private file: it names your Apple ID and download folder and lists failed photo IDs ([#942](https://github.com/rhoopr/kei/issues/942)).
- `just test PATTERN`, `just test scenario NAME`, `just test scenarios` and the source-package check failed with exit status 2 when they ran no test, through the new `scripts/require-tests.sh`. Before, a filter that matched nothing passed silently; the source-package check had matched no test since the previous engine was removed, and now runs the HEIF and metadata library tests ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- `just release-local` stopped before running anything unless `KEI_RELEASE_LOCAL_AUTHORIZED=1` was set, since it runs live checks with real credentials. It replaced `KEI_FULL_TEST_REAL_SERVICE=1`, which authorized the host-service phase that was removed with the service commands ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- A sync stopped before reading iCloud or writing anything when the download folder looked unmounted or emptied: the state recorded saved copies there, the folder setting had not changed, and the folder was missing, could not be read, or had nothing in it at all, as an unmounted mount point or an empty bind mount has. On Unix it also stopped when the folder was on another filesystem than the last cycle saw and held none of a sample of the saved copies. A folder an importer had emptied of photos but not of its year or album folders kept syncing as before. A folder that went away while downloads ran, or was replaced by an empty mount point, got no new folders; its copies stayed owed and the cycle stopped. Before, kei created the folder again, or wrote into an empty mount point, on the local disk and downloaded new photos there. The message named the folder and said to check the drive or share, to set `[download].directory` for a backup moved on purpose, or to run `kei reconcile` for one deleted on purpose. The cycle counted against `/healthz`, `report.json` recorded it as a failure, and a one-time sync or dry run exited with status 1, a one-time sync before signing in; watch mode checked again each cycle and carried on once the folder was back. Startup no longer created, probed or measured such a folder. A new backup's folder was created as before ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- kei warned at startup, and kept running, when its data directory was on NFS, SMB/CIFS, a FUSE mount, another network or cluster filesystem, or a VM file share such as Docker Desktop's, naming the filesystem type. On Windows only a UNC path was recognized, not a mapped network drive. The new [storage support](docs/storage.md) page listed which filesystems were supported, unverified or unsupported, and what kei guaranteed on each ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- A file a sync found already at its planned path with the expected size, and adopted on its own, was no longer replaced or rewritten in place. Name and size could match a different photo or a file the user had edited, since iCloud's checksum is not a content hash. kei kept such a file when iCloud had a new version, when an edit took over its plain filename with `edited_as_primary`, and when embedded metadata was due; its sidecar was still written. Nothing was downloaded for it, it was not counted as a failure, and `kei status` and the JSON report's `needs_you.not_written_by_kei` counted it as "not written by kei; needs you". `kei import-existing` handed kei the files it adopted and the files an earlier sync had adopted in the selected libraries that were still selected and not locally modified, and `kei reconcile --confirm-damage` handed over one copy, even while it held its recorded bytes; the next sync then replaced them while they held those bytes. A kept file that was then deleted was downloaded again by the next sync, and `kei verify`, `kei reconcile` and a change of download folder treated kept files as saved. Copies kei downloaded, copies `import-existing` adopted and copies carried over from an earlier release were updated as before; `kei reset state` kept whether kei could update each copy. The metrics `kei_db_assets_total` and `kei_db_assets_size_bytes`, and the `kei manifest` `status` column, gained the `needs_you` status for copies kept from a new version. A state file from before this change could not tell which copies a sync had adopted on its own, so all of its copies kept being updated as before. ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- A read-only copy, with no owner write permission or with the Windows read-only attribute, was never replaced or rewritten in place, whoever wrote it. Before, kei replaced it with a new version, and an embedded metadata write either replaced it or failed every cycle, depending on the format. The check was repeated just before publishing a new version, so a copy made read-only during its download was kept and the download discarded. kei kept it, downloaded nothing for it, and `kei status` and the JSON report's `needs_you.read_only` counted it as "read-only; needs you"; once it was writable, the next sync updated it while it held the bytes kei recorded. A hardlinked copy was still replaced: the new version was a new file at the path, and other links kept the old bytes ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- A copy kei kept from an iCloud update, because a sync had found the file in place or it was read-only, made the backup incomplete until the user handed it over or made it writable and a sync saved the update. An update was a newer version, or an edit that would take over the plain filename with `edited_as_primary`. `runs.outcome`, `report.json` (`backup_reasons`), `KEI_BACKUP_REASONS` and the `Backup status` log line gave the reason `needs_you` with its count, and the `kei status` backup record counted them as kept until you act while iCloud has a newer version or edit of them. A copy whose only held change was an embedded metadata write left the backup complete, and neither kind of kept copy changed the exit code or counted as a failure. The top-level `needs_you` object in `report.json` still counted every kept copy, metadata-only holds included ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- Since beta.4, albums and smart folders were saved only from the libraries `[filters].libraries` selected. Earlier releases looked for named albums and smart folders in every library, so `libraries = ["shared"]` with `smart_folders = ["Hidden"]` also saved the personal library's Hidden photos; beta.4 stopped saving them, and the cycle still reported complete. The [upgrade checklist](docs/upgrade.md), the [icloudpd migration guide](docs/migration-from-icloudpd.md) and `example.config.toml` now say so. Set `libraries = ["all"]` to keep both libraries.
- With `config_version = 2`, two field lists chose metadata output in place of the nine `[metadata]` switches: `embed` for the media file and `sidecar` for the `.xmp` sidecar, from `capture-date`, `orientation` (embedded only), `rating`, `location`, `description`, `title`, `keywords`, `albums` and `people`. Each output wrote only the fields it listed, so a sidecar carried GPS only when `sidecar` listed `location`. Removing a field stopped new writes of it; values already written stayed in both media files and sidecars. The exception was `keywords` and `albums`, which share one XMP property: while either was listed, kei wrote it with only the listed values, so removing one of the two dropped what kei had written for it. Setup wrote `config_version = 2`. A config with a switch was refused, with the `embed` and `sidecar` lines that write the same output; with those lines, no saved copy was checked again. `report.json` gained `metadata_embed` and `metadata_sidecar`, and its nine switch fields showed the output kei writes: `include_albums` and `include_people` read `false` unless `embed_xmp` or `xmp_sidecar` was on, and the support export gained `config_version` and the two field sets as numbers ([#1047](https://github.com/rhoopr/kei/issues/1047)).
- Metrics, `kei manifest` and `kei status` used the same words for a copy: saved, owed, failed and locally modified. The `status` label of `kei_db_assets_total` and `kei_db_assets_size_bytes` changed from `downloaded` and `pending` to `saved` and `owed`. The manifest `status` changed from `done`, `pending`, `adopt` and `modified` to `saved`, `owed` (both `pending` and `adopt`), `failed` and `locally_modified`; `carried_over` stayed. `kei status` said for each unfinished count whether kei retries it on its own (owed, failed) or it needs you (locally modified), and its listings were headed `Owed copies:`, `Failed copies:` and `Saved copies:` ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- `report.json` moved to schema version 6. `status` kept its meaning (`success`, `partial_failure` or `interrupted`); `session_expired` was never written and is no longer documented. The new `backup` field read `complete` or `incomplete`, with `backup_reasons` listing `owed`, `failed`, `needs_you`, `listing_unfinished`, `indexing` or `interrupted` with counts. It was complete exactly when the run was recorded complete, so a cycle with copies still owed reported `success` and `incomplete`. Notification scripts received the same value as `KEI_BACKUP` and `KEI_BACKUP_REASONS` ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- `kei status`, the `Backup status` log line and `report.json` (`scope`, `scope_reasons`) said whether the selection covered the whole library or only part of it, and why: named albums, album exclusions, `unfiled = false`, selected smart folders, `exclude` entries, a date range, a library not selected, or a Shared Library not selected with the number of photos moved to it. The check was the one `--refresh-metadata` uses. Without a config file, `kei status` said the scope was unknown ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- With a metadata output enabled, `kei status` and `report.json` (`metadata`) counted metadata writes still owed, which the next sync retries, and writes refused for a file's layout, which need you. They did not affect `backup` ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- Exit codes followed common conventions, listed in [backup maintenance](docs/backup-maintenance.md#exit-codes). A one-shot sync whose copies failed or whose library could not be read exited 5 instead of 1; copies still owed exited 0. A one-shot sync stopped by a signal exited 128 plus the signal number (130 for SIGINT, 143 for SIGTERM) instead of 0, without an error line. Watch mode and `kei service run` stopped on request still exited 0. Usage errors kept 2 and authentication kept 3 and 4. The partial code had been defined as 2 and never raised ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- `kei verify` also checked locally modified copies, on their own line that never fails the check, and labelled copies the selection no longer wants. Its output said it compares files with the SHA-256 kei recorded, not with iCloud ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- Help for `--password` no longer recommended the `ICLOUD_PASSWORD` environment variable or showed it. It said that other users can see the password in process listings and that the shell keeps it in history, and pointed to `kei password set`, `--password-file` and `--password-command`. The error kei printed when it had no password and could not prompt stopped listing `ICLOUD_PASSWORD`. `--password` and `ICLOUD_PASSWORD` still worked as before ([#678](https://github.com/rhoopr/kei/issues/678)).
- `report.json` no longer named the Apple ID: schema version 7 dropped `options.username`. Scripts that read it can take the account from their own config. The report still names the download folder and failed photo IDs, so it stays readable by its owner only ([#1195](https://github.com/rhoopr/kei/issues/1195)).

### Removed

- kei read only `config_version = 2`. `config_version = 1`, which earlier v0.30 betas required, was refused as not supported, like any other version, and so were the nine `[metadata]` switches. A config without a version, such as one from v0.26, was refused with the rendition-policy migration, now pointing to `config_version = 2`, and when it had switches, the `embed` and `sidecar` lines that write the same output. Setup, the config saved on first run and `config show` wrote only version 2, with both lists ([#1193](https://github.com/rhoopr/kei/issues/1193)).
- `kei install`, `kei uninstall` and `kei service status` were removed. kei no longer installs or queries services: systemd, launchd, Task Scheduler or Docker starts `kei service run`, and the new [background sync guide](docs/background-sync.md) has a systemd unit, a LaunchAgent, a Task Scheduler task and Compose steps, plus the commands that remove a service an earlier `kei install` set up and the files `kei uninstall --purge` deleted. Running a removed command, with any of its old flags, printed that guide and exited with status 2, like a removed flag, without reading the config. Services that `kei install` set up on Linux and macOS kept working. Setup pointed to the guide instead of suggesting `kei install` ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- `kei service run` no longer started the Windows Service Control Manager dispatcher. On Windows it ran like on other platforms and stopped cleanly on Ctrl-C. A Windows service that `kei install` registered failed to start after the upgrade, with error 1053; the [upgrade checklist](docs/upgrade.md) says to run `sc.exe delete com.rhoopr.kei` before upgrading and set up a scheduled task. Ending the task in Task Scheduler stopped kei without a clean stop, and the next run picked up the owed work. The `windows-service` dependency was dropped ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- `kei status` no longer printed a `Service:` line or suggested `kei install` ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- `[watch].pid_file` stopped kei from starting, with a message naming the line to remove; the config file was left unchanged. The PID file never stopped a second kei from running (kei's lock on each account's session does that), and on Windows an old PID was always treated as dead. Setup no longer offered a PID file. `[watch].notify_systemd` and the `NOTIFY_SOCKET` auto-detect stayed ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- Three settings that had no effect in the v0.30 engine stopped kei from starting, with a message naming the line to remove: `[watch].reconcile_every_n_cycles`, `[download].legacy_preservation_allow_hardlinks` and the `[import]` section (`strict`). This includes configs copied from the beta.4 `example.config.toml`, which set all three to their defaults. `import-existing --strict` was refused the same way. Setup no longer asked for a reconcile interval; run `kei reconcile` on your own schedule if you want that check ([#1047](https://github.com/rhoopr/kei/issues/1047)).
- `[download.retry]` (`per_transfer`) and `[download].temp_suffix` stopped kei from starting, with a message naming the line to remove. A failed download was retried 3 times in a row with the previous default delays, then again on later syncs, and partial downloads always ended in `.kei-tmp`. Tools that watch the download folder can exclude `*.kei-tmp`. Partial files left with another suffix were not used again and are safe to delete while kei is not running. Setup no longer asked for a retry count ([#1047](https://github.com/rhoopr/kei/issues/1047)).
- `report.json` `stats`, the notification script and `/metrics` stopped carrying counters the v0.30 engine never set, which always read zero or false. Removed from `stats`: `api_total_at_start`, `api_total_at_start_partial`, `skipped`, `disk_bytes_written`, `metadata_capture_revision`, `metadata_capture_refreshed`, `metadata_capture_failures`, `metadata_capture_remaining`, `metadata_capture_unresolved`, `metadata_capture_deferred`, `unattributed_legacy_assets`, `unattributed_legacy_pending`, `state_write_failures`, `enumeration_errors`, `count_probe_failures`, `stale_pending_pruned`, `pagination_shortfall_warnings`, `pagination_shortfall_assets`, `tail_probes`, `count_undercount_assets`, `enumeration_incomplete`, the `inventory_drop_*` fields, the `sync_token_*` fields, `same_cycle_recovery_attempts`, `same_cycle_recovery_successes`, `rate_limited`, `photos_downloaded` and `videos_downloaded`. Removed notification variables: `KEI_SKIPPED` and the `KEI_SKIPPED_*` breakdown, `KEI_DISK_BYTES`, `KEI_STATE_WRITE_FAILURES`, `KEI_ENUMERATION_ERRORS`, `KEI_PAGINATION_SHORTFALL_WARNINGS`, `KEI_PAGINATION_SHORTFALL_ASSETS`, `KEI_SYNC_TOKEN_BLOCKED` and `KEI_SYNC_TOKEN_BLOCK_REASON`. Removed metrics: `kei_sync_skipped`, `kei_sync_disk_bytes_written`, `kei_sync_state_write_failures`, `kei_sync_enumeration_errors`, `kei_sync_pagination_shortfall_warnings`, `kei_sync_pagination_shortfall_assets`, `kei_sync_token_blocked_cycles`, `kei_sync_tail_probes`, `kei_sync_count_undercount_assets`, `kei_sync_same_cycle_recovery_attempts` and `kei_sync_same_cycle_recovery_successes`. `health.json` and `/healthz` dropped `unattributed_legacy_assets` and `unattributed_legacy_pending` ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- `kei config setup` no longer offered to write the password to a `.env` file next to the config. Without the credential store it offered a password file or a password command, which keep the password out of kei's files. kei never read a `.env` file itself; a shell that sourced one an earlier setup wrote still worked, since kei still reads `ICLOUD_PASSWORD` ([#678](https://github.com/rhoopr/kei/issues/678)).

### Fixed

- kei read the GPS date from source EXIF when GPSDateStamp was stored with extra NUL padding after the `YYYY:MM:DD` date, as some writers do (count 12 rather than 11). Before, it dropped the GPS date from the metadata it wrote for those files and logged `Source EXIF GPS tag has an unexpected type or count` each time it read one. Media files were not changed. Any other type or count, or data after the date, was still rejected ([#1179](https://github.com/rhoopr/kei/issues/1179)).
- A run stopped right after replacing a copy with a new iCloud version, before it removed the old bytes, left a full-size copy of the old version beside the photo under a `kei-v1-…` staging name (with `.repair-backup` on Windows), and nothing removed it. The next cycle now removes it, only while it holds the bytes kei recorded for the old version. On Windows such a leftover backup also made every later replacement of that photo to the same iCloud version fail; kei now keeps a leftover backup and uses the next free name ([#1195](https://github.com/rhoopr/kei/issues/1195)).
- kei no longer created folders or saved copies through a symlink inside the download folder. With a year or album folder linked to another disk, a sync could create folders there and save copies outside the download folder; with the link as the copy's own folder it already failed, with an unclear error. Now every such copy failed with a message naming the link and was retried like any failed copy; nothing was written through the link. Every other read, write and removal below the download folder (metadata and sidecar writes, temporary file cleanup and the Linux replacement journal) also refused links inside it. A download folder that is itself a symlink kept working, now also with no folder structure, and on Linux also when a replacement fell back to the journal. Windows already refused junctions at publication but created folders through them first. See [linked folders](docs/storage.md#linked-folders) ([#1195](https://github.com/rhoopr/kei/issues/1195)).
- `health.json` was written beside its old copy and renamed into place, so a reader such as a container health check saw the previous status or the new one, never a partly written file. Before, it was rewritten in place ([#1195](https://github.com/rhoopr/kei/issues/1195)).
- `kei support-export` classified a download refused with HTTP 401, 403, 404 or 410 as `expired_url`, the rule the sync acts on when it asks iCloud for a fresh URL. Before, it called a 401 or 403 from the download server an authentication failure and a 404 a plain request failure, though the iCloud session was fine ([#1195](https://github.com/rhoopr/kei/issues/1195)).
- A metadata write that failed after its copy was saved, such as a sidecar kei could not read or replace, made the cycle `partial_failure` in `report.json` and support history, sent `sync_failed` to the notification script, and made a one-time sync exit 5, as a failed download does, every cycle until the write succeeded. Before, the cycle reported `success` and exited 0 while the write stayed owed. A metadata pass that stopped early, as when the state could not be written, also counted against `/healthz`; a failed write of one copy did not, so one bad file could not keep health failing. A write refused for the file's layout, which needs you, and one waiting for an earlier rewrite's temporary file to be settled did not change the status or exit code: the sync log's `Metadata updated` line counted them as `refused` and `waiting` instead of `failed`. `KEI_EXIF_FAILURES` and `kei_sync_exif_failures` still counted all three. Metadata still never made the backup incomplete ([#1117](https://github.com/rhoopr/kei/issues/1117)).
- The check that records a location removed in iCloud, so that kei can clear GPS it wrote into a file or sidecar earlier, looked for fields named `latitude` and `longitude`, which kei never requests, so it never matched. It now looks for `locationLatitude` and `locationLongitude` along with the two encoded location fields ([#942](https://github.com/rhoopr/kei/issues/942)).
- `kei manifest` wrote each row as it read it from the state database instead of building the whole catalog and the whole document in memory first. With one million copies its peak memory fell from about 680 MiB (CSV) and 890 MiB (JSON) to about 21 MiB, the same as `kei status`; the output was unchanged byte for byte. When the output could not be written, because the reading program exited (`kei manifest | head`) or the disk was full, kei stopped writing, printed `Could not write the manifest output` with the reason, and exited with status 1. Before, it panicked with exit status 101 and a stack trace ([#748](https://github.com/rhoopr/kei/issues/748)).
- A sync whose download folder was on an exFAT or FAT drive on macOS stopped before signing in, with exit status 1, instead of downloading every photo and failing each copy. Those filesystems support neither hard links nor a rename that refuses to replace a file, so kei could not publish a download there without risking replacing a file already at its name. Before signing in, kei published an empty test file in the folder through the route downloads use and removed it, and watch mode repeated the test on its first cycle, after a cycle it stopped, and when another drive was mounted at the folder. When the filesystem refused it as unsupported, the message named the filesystem type, said why, and said to format the drive as APFS or Mac OS Extended or choose a folder on another disk. The folder and the state were not created. In watch mode each cycle stopped the same way and counted against `/healthz`. The same check stopped a sync on any other filesystem that refused both routes; other errors in the test were logged and left to the writability check and each copy. [Storage support](docs/storage.md) listed exFAT and FAT on macOS as unsupported. Elsewhere on macOS, kei published downloads with `renamex_np` and `RENAME_EXCL`, which never replaces a file, in one step, and used the hard link only where a filesystem refused that flag ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- Two photos whose names differed only by case or Unicode form, such as `IMG_0001.JPG` and `img_0001.jpg`, or `Café.jpg` written with a combined or a separate accent, were given different files. On case- or normalisation-insensitive storage (macOS, Windows, SMB shares) both names were one file, so the second photo was taken over with the first one's bytes, or failed on every cycle. A new path was compared with the paths already taken by its name in Unicode NFC, lower case and the simple Unicode case folds, such as final sigma, on every platform, and a clash took the next collision suffix, as a same-named photo did. A file already on disk was adopted for a new path only when the download folder listed it under that exact spelling. Album folders compared the same way, so two albums whose names differed only by Unicode form got their own folders, as albums differing only by case already did. Paths saved before kept their names, even where two of them now clashed: after an upgrade, a copy in a folder spelled differently from its album only by case or Unicode form was taken over where it was, and two such albums the previous release saved in separate folders kept both. Albums fixed to folders that differed only by Unicode form were not reported as sharing a folder. This change and the protection of files a sync adopted on its own, under Changed, moved the state file to schema 6, which earlier v0.30 betas refuse to open ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- A run killed or stopped between preparing an embedded metadata rewrite and publishing it left a full-size `.kei-metadata-<number>-<number>.kei-tmp` copy of the photo beside it, and repeated crashes collected more. kei recorded each such file on its copy's row before creating it, with the size, SHA-256 and inode (file id on Windows) of what it wrote before publishing. The next sync that visited the copy removed the file only while it was still exactly that file, then synced the folder; another file or changed bytes at that path were kept and logged. kei never searched folders or matched these files by name, so files left by earlier releases, or by a run stopped while still writing one, stayed and were safe to delete while kei was not running. This moved the state file to schema 7, which earlier v0.30 betas refuse to open ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- `kei manifest` exported `is_deleted` and `deleted_at` again, as in beta.3: `is_deleted` was true for a copy of a photo deleted in iCloud, and `deleted_at` was when iCloud said it was deleted, or `null` when iCloud did not say. In CSV they were the last two columns. Beta.4 dropped both fields. The beta.4 upgrade also left out of its catalog the copies the previous release saved of photos already deleted in iCloud, so they disappeared from the manifest. beta.4 kept no leftover list, so once its upgrade finished nothing recorded them; `main` builds with [#1159](https://github.com/rhoopr/kei/pull/1159) but not this fix listed them as leftovers. The upgrade kept such a copy, not selected, when it was where the photo would be placed if it were not deleted; nothing was downloaded for it, and restoring the photo in iCloud wanted it again without downloading it. On a state from one of those `main` builds, the first sync with every deleted photo placed gave each leftover back to a deleted photo when the file was at the exact path that photo's copy would have, with the same size, and no other deleted photo matched it, in any library. Such a copy was hashed before it counted as saved again. The rest stayed leftovers. No file was moved or changed ([#1166](https://github.com/rhoopr/kei/issues/1166)).
- A folder kei created for a download, such as a new album or date folder, was not synced into its parent folder, so after a power loss the folder could be missing although the file inside it had been synced and recorded as saved. On Unix a folder kei created was synced into its parent every time, and each existing folder a download used once per run, including one another download had just created, and the download folder kei created at startup was synced too ([#1048](https://github.com/rhoopr/kei/issues/1048)).
- `kei sync --refresh-metadata` refused to run when the config wrote `albums = ["all"]` or `smart_folders = ["none"]`, though leaving them out ran it with the same selection. `kei config show` also dropped `albums = ["all"]` from the config it wrote, which changed whether the refresh was allowed. Only the selection itself was checked: named albums, album exclusions, `albums = ["none"]`, selected smart folders, `unfiled = false`, `exclude` entries and date limits still refused the refresh. Excluding only one half of Live Photos, such as `exclude = ["live-photo-videos"]`, also refused it; before, the refresh ran and left those copies out ([#1047](https://github.com/rhoopr/kei/issues/1047)).
- A photo iCloud sent without a capture date was dated 1 January 1970: it was saved under `1970/01/01` date folders with that modification time, and `set_exif_datetime` and XMP sidecars wrote 1970 as its capture date. It was saved in an `unknown-date` folder in place of its date folders instead, kept its download time, and had no capture date written; its other metadata was written as before. `skip_created_before` and `skip_created_after` always kept such photos, where a lower limit had dropped them. The sync log counted them for each library. Copies saved earlier kept their paths and were not rewritten. A copy that the previous engine saved under `1970` and that the first sync had not yet taken over was downloaded again into `unknown-date` and the old file reported as left over ([#1047](https://github.com/rhoopr/kei/issues/1047)).
- A photo in an album that was not selected, such as every album photo with `albums = ["none"]` or a photo in an excluded album, was saved with the photos outside albums again, as before beta.4. Beta.4 saved no copy of it. The first sync after updating re-planned every photo, took over files already at their date-folder paths after checking them, and downloaded the rest ([#1150](https://github.com/rhoopr/kei/issues/1150)).
- `kei reset state` forgot which files kei had saved. The next sync then downloaded a photo again when its copy had a collision suffix, such as `IMG_0001-1234567.JPG`, and the photo that had taken the plain name was gone, and the copies a reset left behind, such as those of an album that moved to its own folder, were not listed anywhere. The reset kept the files kei had saved, with their current size and the metadata kei had written into them, along with the leftover list, the account and the download folder, and forgot everything iCloud reported. The next sync took over a saved copy in its photo's planned folder whatever its name, as after an upgrade, and once a sync listed every library, `kei status --leftovers` listed the copies nothing took over. A copy that was owed a new version or locally modified stayed owed: the new version replaced it only while it held the bytes kei recorded, and a changed file was kept and reported as locally modified again. Same-named albums in one folder were still split: the album with more copies there kept it. When only a previous release's state existed, the reset needed `[download].directory` to keep its copies and changed nothing without it; its schema backups were removed after the first sync that listed every library ([#1168](https://github.com/rhoopr/kei/issues/1168)).
- After the first complete sync removed the previous state file, the next run refused to start, asking for `kei migrate-state`, when a `<name>.db` from a release before account-bound filenames was still in the data directory. kei now uses `<account>.sync.db` and leaves the older file untouched. `kei migrate-state` refuses when `<account>.sync.db` exists, so stale state is not adopted beside it. `--config` with a missing file no longer creates a first-run config while `<account>.sync.db` exists, as it already did not while `<account>.db` existed ([#1161](https://github.com/rhoopr/kei/issues/1161)).
- The first sync after an upgrade took over a copy the old state recorded in the folder for the day before or after the photo's capture date, instead of downloading it again into the capture date's folder and leaving the old file as a leftover. Releases before 0.24 dated folders by the clock of the machine kei ran on, such as UTC in a container without `TZ`, while later releases date them where the photo was taken, so evening and early-morning photos could be one folder apart. The planner now also looks in the folders `folder_structure` gives the capture time at any UTC offset from −12:00 to +14:00, and takes over only a copy the old state recorded for the same photo and rendition, with the same size ([#1220](https://github.com/rhoopr/kei/issues/1220)).

## [0.30.0-beta.4] - 2026-11-27

Read the [v0.30 upgrade checklist](docs/upgrade.md) before opening an existing backup with this beta. It replaces the sync engine and moves state to a new file.

### Changed

- Replaced the sync engine. State moved to `<account>.sync.db`. A library's sync position was saved with each page of changes it covered, and owed downloads became rows that every cycle retried. The first sync built the new file from the previous one, carried over the copies it recorded and listed every library from the start without downloading those copies again. After a cycle in which every library finished its listing, the old state file and its schema backups were removed.
- Sync never deleted files. It replaced a file, for a new version or a metadata write, only while the file still held the bytes kei recorded. A file changed locally was kept and reported as locally modified.
- Downloads kept every slot busy: each batch of photos looked up its download URLs while the previous batch downloaded, and planning writes were batched. In local benchmarks this was about 4 times faster than the previous engine, and a live run saved about 74,800 files per hour.
- Metadata writing became a separate pass after downloads. It stayed off unless a writer was enabled and never held back the sync position. A sidecar that already held its packet was left untouched.
- Failed downloads were retried on each of the next three cycles, then after an hour, doubling to at most once a day. Failed downloads alone no longer made `/healthz` unhealthy while other downloads succeeded.
- With `edited_as_primary = true`, the plain filename followed the current rendition: an edit replaced it and the original was saved with `_original`, and a revert put the original back. `.kei-history` was no longer written.
- A library that iCloud reported as still indexing was listed and downloaded anyway. Queried smart folders such as Screenshots waited, and the library was listed once more after indexing finished. A library whose indexing state was reported as failed or missing synced normally, with a warning.
- Changing the download folder downloaded again the copies missing from the new folder. Changing the folder layout or naming applied to new copies; existing copies kept their paths.
- `kei manifest` exported one row per local copy, with its album, status and whether it was still selected.
- `verify` and `reconcile` worked without a config file, using the download folder the last sync recorded.
- `import-existing --dry-run` previewed against a copy of the current state, as `sync --dry-run` did, so it read only the changes since the last listing. It also reported how many copies were already recorded.
- Rewrote the [upgrade checklist](docs/upgrade.md) and [backup maintenance](docs/backup-maintenance.md) guides, and ported the release qualification suites to the new engine.

### Removed

- The previous engine's provider inbox, checkpoints, selection generations, legacy coverage certificates, preservation evidence and layout journals. `reconcile trust-legacy-files` and `doctor --missing-reference-inventory` refused. `[download].legacy_preservation_allow_hardlinks` was accepted and had no effect.
- `import-existing --strict` and `import-existing --recent` were refused. `[filters].filename_exclude` was rejected.

### Fixed

- A file the previous release saved under a shorter name in the same folder ([#1119](https://github.com/rhoopr/kei/issues/1119)) was taken over under that name instead of being downloaded again under the current name.
- After an upgrade, only copies whose downloaded bytes the previous state proved counted as original for orientation filling and sidecar GPS accuracy. This update created the new state database at schema 4.
- A library whose index iCloud reported as `FAILED` no longer stayed incomplete or skipped its queried smart folders ([#1126](https://github.com/rhoopr/kei/issues/1126)).
- A malformed record from iCloud was skipped and counted instead of stopping the library's sync.
- A sync position iCloud refused was dropped and the library listed again, instead of the library stopping on every run.
- A name in `[filters].albums` that matched no album stopped the sync with `Album "…" not found` before downloading, as beta.3 did, instead of quietly leaving that album out.

## [0.30.0-beta.3] - 2026-11-23

See the [v0.30 upgrade checklist](docs/upgrade.md) before opening an existing backup with this beta.

### Changed

- Sped up first-time sync of large unfiled collections by checking photos in batches. Resumed syncs also did less repeated work when checking selections and writing missing sidecars.
- Sync saved eligible iCloud checkpoints before finishing local metadata writes. After a restart, it could finish pending sidecars without scanning the library again.
- Added GitHub build attestations for release archives, checksums, and container images. See the [verification commands](docs/ci.md).

### Fixed

- Stale album or people metadata no longer blocked downloads of missing media. This update upgraded the state database to schema 49.
- Fixed a missing-copy case where sync found a photo under its old, shorter filename and skipped the selected destination. The original file stayed in place.

## [0.30.0-beta.2] - 2026-11-21

See the [v0.30 upgrade checklist](docs/upgrade.md) before opening an existing backup with this beta.

### Changed

- `verify` distinguished checksum matches from unchecked, missing, changed, and unreadable files. `status` clarified what recorded sync progress proves.
- Setup made the first sync opt-in after saving the config. Cancelling setup discarded the answers.
- Sync reported progress while scanning unfiled photos and preserved metadata verification across syncs.
- Schema 46 let large selections resume past the former 512 MiB limit and reclaimed stored enumeration data after work completed.

### Fixed

- Fixed album sync planning for fractional capture dates and recovery when album tokens disagreed after indexing.
- Resolved sparse Shared Library changes and Hidden-only selections using the selected library scan.
- Fixed Nikon NRW filenames and fallback names for MPEG-4 files.
- Honored `XDG_CONFIG_HOME` without splitting existing state across directories.

Thanks to @zyl71 for removing an obsolete dependency audit exception (#1100).

## [0.30.0-beta.1] - 2026-11-18

See the [v0.30 upgrade checklist](docs/upgrade.md) before opening an existing backup with this beta.

### Changed

- Retired `sync --retry-failed`. The flag now fails before startup with guidance to run ordinary `kei sync`, which retries unfinished destinations alongside current selected work. Pending state and files remain untouched by the refusal.
- Removed sync/service count selection (`--recent`, `--recent-scope` and `[filters].recent` / `recent_scope`). Retired settings fail before authentication or state/media changes with removal and fixed-date guidance. Relative `Nd` date bounds are also rejected. Import-only `import-existing --recent N` retains positive-count sampling.
- Advanced SQLite state to schema 44. Upgrades from count-limited sync request a current inventory. Sync also checks eligible historical downloads for provider-confirmed deletions and records the result without removing local files. These checks do not block current downloads.
- Required existing configs to opt into the new rendition selection with `config_version = 1`. Selected items now include available originals, current edits and RAW/JPEG renditions. See the [config migration steps](docs/rendition-policy-migration.md) before changing the version marker.
- Added `kei reconcile --inspect-path` and `--confirm-damage` to queue replacement of one inspected destination on the next selected sync. Other copies remain intact.
- Retired legacy coverage certification as a sync, checkpoint and health requirement. Preserved records, paths, certificates and trust declarations remain stored; certificate gaps no longer force repeated inventories or fail otherwise successful current cycles. Historical counters remain visible, but `unattributed_legacy_pending` now counts records without a stored certificate at their recorded generation rather than pending sync work. `Backup status: unsafe` still distinguishes unproven historical completeness from process health. Current identity, retry, metadata and publication guards remain in force; this retirement adds no schema migration or file rewrite.
- Retired `reconcile trust-legacy-files plan/apply` through early refusal with guidance to run `kei sync`. The command spellings remain in help, but create no plans or declarations and leave existing state and media unchanged.

## [0.26.0] - 2026-10-22

### Added

- Added explicit offline Trusted Legacy File acceptance for eligible preserved migrations. Acceptance records a user's local-file decision; it does not establish provider identity, source coverage or checkpoint authority. ([#998](https://github.com/rhoopr/kei/pull/998))
- Added bounded support-history summaries for upgrade compaction, retained evidence, logical storage budgets, reused observations and capacity stops. Normal sync records these without extra debug flags; support export preserves available summaries when SQLite cannot be opened. Logical budget reclaim does not imply physical database shrinkage. ([#1028](https://github.com/rhoopr/kei/pull/1028))

### Fixed

- Recover eligible historical paths and selected sparse targets during normal sync when exact independent receipts or authenticated scoped evidence permit it. Preserve ambiguous legacy originals and use independent recovery destinations instead of overwriting protected paths. Unknown identity, ownership and incomplete source coverage remain held. ([#1012](https://github.com/rhoopr/kei/pull/1012), [#1020](https://github.com/rhoopr/kei/pull/1020), [#1022](https://github.com/rhoopr/kei/pull/1022); thanks [@1cu](https://github.com/1cu))
- Recover moved asset pairs after an old master is not found only when scoped current confirmation establishes the new pair. A returned child alone does not establish ownership. ([#1015](https://github.com/rhoopr/kei/pull/1015))
- Prevent eligible responses that differ only in refreshed asset download URLs from repeatedly growing retained pages, selections and confirmation receipts. Automatically consolidate qualifying retained duplicates before admission, preserving provenance and recovery obligations. Unknown shapes or changes to version, scope or other evidence remain separate. This includes guarded compute-state asset descriptors. ([#1027](https://github.com/rhoopr/kei/pull/1027))
- Resolve album relation targets with bounded lookups and shared fallback scans, and retain missing-reference observations with clearer lookup-scope diagnostics. ([#980](https://github.com/rhoopr/kei/pull/980), [#989](https://github.com/rhoopr/kei/pull/989), [#995](https://github.com/rhoopr/kei/pull/995), [#1005](https://github.com/rhoopr/kei/pull/1005))
- Preserve media modification times after metadata rewrites and stream supported HEIF metadata writes with bounded retained data. ([#978](https://github.com/rhoopr/kei/pull/978), [#986](https://github.com/rhoopr/kei/pull/986); thanks [@te&#104;-hippo](https://github.com/teh-hippo))
- Fix session-lock lifetime across fork and cancellation, and require explicit confirmation for non-interactive state reset. ([#988](https://github.com/rhoopr/kei/pull/988), [#985](https://github.com/rhoopr/kei/pull/985))
- Update rustls-webpki to 0.103.16 and webpki-root-certs to 1.0.10 for certificate-trust advisories. ([#1021](https://github.com/rhoopr/kei/pull/1021))

### Changed

- SQLite schema advances from 35 to 36. Eligible compaction retains recovery-relevant evidence and provenance, but no longer retains every superseded URL or reconstructible redundant response body. Stop all writers and preserve a matched cold backup before upgrading. Older binaries cannot read schema 36; rollback requires the complete matched pre-upgrade state and media. See [v0.26.0 upgrade guidance](https://github.com/rhoopr/kei/blob/v0.26.0/docs/v0.26.0-upgrade.md).

### Known limitations

- Eligible recovery can progress while unrelated identity, metadata, readiness or checkpoint obligations remain held. Missing proof is not inferred from filenames, dates or local acceptance. This release does not establish complete recovery of every reported account.
- URL-variant compaction addresses qualifying duplicate evidence, not unlimited distinct or unknown provider responses. An inbox without enough reclaimable eligible duplication can still refuse new evidence at its budget.
- Existing duplicates, damaged media and unknown historical ownership are not automatically repaired. Safely held work remains visible; do not reset state or discard obligations to force completion.

## [0.25.3] - 2026-10-16

### Fixed

- Included v0.25.2 provisional indexing recovery on main: ordinary downloads can proceed during `RUNNING` while trusted checkpoints and reconciliation obligations survive restarts. Managed layouts wait for `FINISHED`, complete inventory and protected materialization before retained-cursor replay. Missing or unknown readiness still fails closed. ([#969](https://github.com/rhoopr/kei/pull/969))
- Preserved explicit private-primary discovery ownership and replayed the zone delta alongside selected smart-folder queries. Pending legacy certification is reported as incomplete work; verified source receipts can certify eligible current downloads without mistaking provider generation signatures for file hashes. Unknown historical ownership remains held. ([#961](https://github.com/rhoopr/kei/pull/961), [#962](https://github.com/rhoopr/kei/pull/962), [#970](https://github.com/rhoopr/kei/pull/970))
- Revalidated stale child-to-master mappings with one bounded additional lookup when a complete current pair is available in the same scope. Sparse, missing, malformed, foreign or changing pairs retain their checkpoint hold. ([#972](https://github.com/rhoopr/kei/pull/972))
- Made incremental identity and album hydration waits cancellable. This does not add a universal shutdown deadline. ([#971](https://github.com/rhoopr/kei/pull/971))
- Rejected demonstrated unsafe MOV metadata layouts before embedded rewrites can damage their existing structures. Supported layouts retain embedding; rejected writes remain pending. Existing damage is not repaired, and support for every MOV layout is not established. ([#948](https://github.com/rhoopr/kei/pull/948), thanks [@te&#104;-hippo](https://github.com/teh-hippo))
- Preserved exact floating-point metadata when reopening primary-layout journals, avoiding the demonstrated `planned member identity cannot change` failure without weakening identity or receipt checks. ([#974](https://github.com/rhoopr/kei/pull/974))
- Retained the locked Rustls 0.23.46 security update from v0.25.2 for RUSTSEC-2026-0346 through RUSTSEC-2026-0349.

### Changed

- Added bounded, privacy-safe token-equivalence and missing-parent-reference evidence to support history and `support-export`. Diagnostics preserve existing refusals; they do not select a trusted token or establish missing ownership. ([#967](https://github.com/rhoopr/kei/pull/967), [#973](https://github.com/rhoopr/kei/pull/973))
- SQLite schema remains 35. This does not guarantee downgrade compatibility: older binaries can ignore indexing recovery obligations or decode journal floats differently. Stop all writers and retain a matched cold backup of configuration/state, SQLite companions and media/sidecars. See [v0.25.3 upgrade guidance](https://github.com/rhoopr/kei/blob/v0.25.3/docs/v0.25.3-upgrade.md).

### Known limitations

- Sparse former-library references, token agreement/proof, missing-parent attribution and metadata ownership remain unresolved in [#953](https://github.com/rhoopr/kei/issues/953) and [#954](https://github.com/rhoopr/kei/issues/954). These fixes do not establish complete recovery of either account or every Shared Photo Library identity case.
- The separate session-lock test issue [#968](https://github.com/rhoopr/kei/issues/968) remains unresolved. Physical NFS/NAS behavior, representative HEIF memory bounds, historical completeness and downstream media-library pairing remain separately unqualified. Existing duplicates and damaged files are not automatically repaired.

## [0.25.2] - 2026-10-15

### Fixed

- Downloads can progress when iCloud Photos reports `RUNNING` indexing. These runs remain provisional: kei preserves trusted sync tokens, retains a per-library reconciliation requirement across restarts, and suppresses deletion and membership decisions from provisional listings. After `FINISHED`, a complete inventory and final readiness check qualify recovery without moving the trusted cursor; the next trusted cycle replays that retained cursor before advancing it. Existing verified downloads are reused. ([#951](https://github.com/rhoopr/kei/issues/951#issuecomment-6173266761))

- Managed layouts retain the RUNNING guard, qualify FINISHED inventory without local writes, then require full protected materialization and retained-cursor replay across restarts.
- Updated locked Rustls to 0.23.46 for RUSTSEC-2026-0346 through RUSTSEC-2026-0349. Existing audit policy is unchanged.

### Known limitations

- Missing or unknown indexing responses fail closed. Bounded, interrupted, failed, or uncommitted reconciliation keeps the hold. Managed layouts wait during RUNNING; full selected coverage and successful protected materialization are required after FINISHED. See [v0.25.2 upgrade guidance](https://github.com/rhoopr/kei/blob/v0.25.2/docs/v0.25.2-upgrade.md).

## [0.25.1] - 2026-10-13

### Added

- Added opt-in `photos.edited_naming = "primary"` to keep selected edited media at its ordinary filename while independently preserving original and previous media/sidecars. History is retained; see [edited-primary guidance](docs/edited-primary.md).
- Added offline `kei support-export` for bounded, privacy-safe diagnostic evidence, including owner-scope and checkpoint history. Docker support export does not repair mounted-volume ownership. ([#938](https://github.com/rhoopr/kei/pull/938), [#940](https://github.com/rhoopr/kei/pull/940), [#944](https://github.com/rhoopr/kei/pull/944))

### Changed

- SQLite schema advances from 34 to 35 for managed layout and history receipts. Stop all writers and take a matched cold backup of configuration/state and media/sidecars before upgrading. v0.25.0 cannot read schema 35; rollback requires the matched old set and old binary. See [v0.25.1 upgrade guidance](https://github.com/rhoopr/kei/blob/v0.25.1/docs/v0.25.1-upgrade.md).

### Fixed

- Pending downloads resume at their reserved destinations and can adopt verified current publications after an interrupted finalization. ([#920](https://github.com/rhoopr/kei/pull/920), [#923](https://github.com/rhoopr/kei/pull/923))
- Smart-folder path and bounded-selection reconciliation can complete while preserving prior media and durable recovery evidence. ([#921](https://github.com/rhoopr/kei/pull/921), [#934](https://github.com/rhoopr/kei/pull/934))
- Retained-checkpoint recovery preserves incomplete replay, and inventory comparisons require matching selection and coverage. These changes do not establish recovery for every Shared Photo Library case. ([#928](https://github.com/rhoopr/kei/pull/928), [#949](https://github.com/rhoopr/kei/pull/949))
- Shutdown cancels incremental provider and channel waits while allowing already-started durable writes to finish. ([#952](https://github.com/rhoopr/kei/pull/952))
- Embedded capture timestamps preserve supported fractional seconds; Docker ownership and packaging checks cover the updated entrypoint and image. ([#931](https://github.com/rhoopr/kei/pull/931), [#932](https://github.com/rhoopr/kei/pull/932))
- Updated locked `quinn-proto` to 0.11.18 for RUSTSEC-2026-0338 through RUSTSEC-2026-0342. HTTP/3 remains disabled. ([#959](https://github.com/rhoopr/kei/pull/959))

### Known limitations

- Embedded metadata rewriting can damage existing metadata structures in some MOV files. [#947](https://github.com/rhoopr/kei/issues/947) remains open; [#948](https://github.com/rhoopr/kei/pull/948) is not included. For libraries containing MOV files, disable all in-file metadata write options; sidecars remain available. See the [verified configuration workaround](https://github.com/rhoopr/kei/blob/v0.25.1/docs/v0.25.1-upgrade.md#mov-metadata-workaround). Existing damage is not automatically repaired.
- Provider indexing/restart behavior, unsupported identity and checkpoint recovery, legacy attribution, physical NFS/NAS behavior, and representative HEIF memory bounds remain scoped limitations. Passing source tests does not establish every private-library recovery or downstream Immich pairing behavior.

## [0.25.0] - 2026-10-07

### Added

- Added `kei migrate-state --legacy-db PATH --confirm-ownership` for explicit adoption of a legacy database after a fresh login. It preserves the source and copies committed SQLite WAL content into a validated account-bound destination without overwriting existing state. ([#900](https://github.com/rhoopr/kei/pull/900), [#901](https://github.com/rhoopr/kei/pull/901))

### Changed

- State, session, cache, lock and encrypted-credential filenames now bind to the exact username and iCloud realm. Existing users must independently verify legacy database ownership and run `migrate-state`, even without a known filename collision. Legacy auth files remain preserved but unused; encrypted-backend passwords must be saved again. State schema advances from 28 to 34. Stop all writers and take a matched cold backup of configuration/state and media/sidecars before upgrading. Older binaries cannot read the upgraded database; rollback requires the matched old set and old binary. See [upgrade guidance](https://github.com/rhoopr/kei/blob/v0.25.0/docs/v0.25-upgrade.md). ([#900](https://github.com/rhoopr/kei/pull/900), [#903](https://github.com/rhoopr/kei/pull/903), [#904](https://github.com/rhoopr/kei/pull/904), [#906](https://github.com/rhoopr/kei/pull/906), [#911](https://github.com/rhoopr/kei/pull/911), [#912](https://github.com/rhoopr/kei/pull/912))
- Supported private-library selections retain destination-specific recovery work across restarts and configuration changes. Eligible observed provider work can enter existing queues in bounded batches, and quiet watch cycles resume unfinished work. Shared, mixed and unsupported selections retain their existing execution paths; this does not establish a complete or atomic provider snapshot. ([#903](https://github.com/rhoopr/kei/pull/903), [#904](https://github.com/rhoopr/kei/pull/904), [#905](https://github.com/rhoopr/kei/pull/905), [#906](https://github.com/rhoopr/kei/pull/906), [#908](https://github.com/rhoopr/kei/pull/908), [#911](https://github.com/rhoopr/kei/pull/911), [#912](https://github.com/rhoopr/kei/pull/912))

### Fixed

- Rejected partial or malformed scoped provider pages before accepting their records or checkpoint tokens. ([#899](https://github.com/rhoopr/kei/pull/899))
- Bounded expired-URL refresh and isolated affected tasks instead of replaying unrelated work. Primary ownership discovery no longer depends on unrelated library indexing, and recent selection recovers eligible records outside delta arrival order. ([#902](https://github.com/rhoopr/kei/pull/902), [#907](https://github.com/rhoopr/kei/pull/907), [#909](https://github.com/rhoopr/kei/pull/909))
- `import-existing` records sync-compatible asset identities and refuses ambiguous same-path adoption. Reopened sync can retain the imported files rather than downloading them again. ([#915](https://github.com/rhoopr/kei/pull/915), addresses [#913](https://github.com/rhoopr/kei/issues/913))
- Concurrent assets with identical download content no longer compete for one staging-file ownership claim. Distinct asset destinations retain independent state, including after reopening sync. ([#916](https://github.com/rhoopr/kei/pull/916), addresses [#914](https://github.com/rhoopr/kei/issues/914))
- Closed replacement-manifest handles before terminal cleanup, and added distinct refresh/preservation rejection diagnostics. ([#893](https://github.com/rhoopr/kei/pull/893), [#910](https://github.com/rhoopr/kei/pull/910))

### Known limitations

- Legacy hard-link preservation remains blocked by [#853](https://github.com/rhoopr/kei/issues/853) and [#884](https://github.com/rhoopr/kei/issues/884). Existing duplicates, unknown historical ownership and damaged media are not automatically repaired.
- The affected-library Windows/NTFS reporter accepted the qualified main build containing #915/#916. Those results identify that exact development build; release archive verification is separate. Physical NFS/NAS behavior, general HEIF memory bounds and historical archive completeness remain unqualified by this release.

## [0.24.1] - 2026-10-03

### Changed

- State databases now use schema 28 to retain unresolved sparse identities, bounded metadata-capture retries, and protected unattributed legacy evidence. Even `kei status` can migrate the database. Stop all writers and take a matched cold backup of the complete state/configuration directory and media/sidecars before upgrading; older binaries cannot open the upgraded database. Rollback requires that matched set and the old binary.
- Status, reports, and health now retain evidence of incomplete identity recovery across restarts and successful work in other libraries. Unresolved/deferred retries and unattributed legacy records are visible separately. An unchanged unresolved lookup backs off from one hour to 24 hours without completing capture or bypassing checkpoint holds. ([#829](https://github.com/rhoopr/kei/pull/829), [#834](https://github.com/rhoopr/kei/pull/834), [#835](https://github.com/rhoopr/kei/pull/835), [#856](https://github.com/rhoopr/kei/pull/856), [#869](https://github.com/rhoopr/kei/pull/869))

### Fixed

- Sync and metadata repair recover usable saved sessions before restarting authentication. ([#826](https://github.com/rhoopr/kei/pull/826))
- Live Photo companions and assets selected through multiple album folders no longer create the demonstrated repeated copies. Pending downloads refresh expired URLs without replaying stale work, and metadata backfill avoids redundant enumeration. Existing duplicates remain untouched. ([#847](https://github.com/rhoopr/kei/pull/847))
- Legacy identity recovery retains hidden children, rejects invalid capture dates, and guards historical ownership with rendition dates and family history. Eligible ambiguous legacy records retain their original files and evidence while independently identified current children are stored; historical ownership remains unresolved. Preservation inventory bounds retained evidence rather than cumulative page bytes. ([#855](https://github.com/rhoopr/kei/pull/855), [#857](https://github.com/rhoopr/kei/pull/857), [#863](https://github.com/rhoopr/kei/pull/863), [#869](https://github.com/rhoopr/kei/pull/869), [#870](https://github.com/rhoopr/kei/pull/870), [#881](https://github.com/rhoopr/kei/pull/881), [#882](https://github.com/rhoopr/kei/pull/882))
- Guarded metadata replacements on Linux have a recoverable fallback when an NFS filesystem rejects exchange renames. The fallback requires hard-link support. Actual NFS/NAS mount validation remains pending. ([#859](https://github.com/rhoopr/kei/pull/859))
- Retained downloads resume through metadata recovery, transfer waits respond promptly to cancellation, and transfer failure handling settles pending writes before returning. ([#879](https://github.com/rhoopr/kei/pull/879), [#889](https://github.com/rhoopr/kei/pull/889))
- Invalid provider GPS coordinates no longer displace valid fallback metadata. ([#880](https://github.com/rhoopr/kei/pull/880))
- Streaming sync reports and metrics correctly aggregate transferred bytes and photo/video totals. ([#887](https://github.com/rhoopr/kei/pull/887), fixes [#818](https://github.com/rhoopr/kei/issues/818))

### Known limitations

- Files shared through hard links still block legacy preservation and keep the checkpoint held. The reason is now visible; [#853](https://github.com/rhoopr/kei/issues/853) remains open pending [#884](https://github.com/rhoopr/kei/issues/884). Historical owners, overwritten dates, and existing duplicates are not automatically repaired.
- Reporter validation for sparse shared-library recovery, duplicate downloads, and NFS replacements remains pending in [#765](https://github.com/rhoopr/kei/issues/765), [#845](https://github.com/rhoopr/kei/issues/845), and [#858](https://github.com/rhoopr/kei/issues/858). Synthetic and bounded live tests do not establish recovery on those private libraries or filesystems.
- Smart-folder reconciliation, companion naming after enabling Live Photo movies, untouched-sidecar catch-up, full timestamp precision, and HEIF memory limits remain separate work. No general memory ceiling is established.

See [upgrade guidance](https://github.com/rhoopr/kei/blob/v0.24.1/docs/v0.24.1-upgrade.md) for compatibility, rollback and validation limits.

## [0.24.0] - 2026-09-16

### Added

- Added `kei sync --repair-truncated` to replace an existing recorded truncated file only after `kei reconcile` marks it and the replacement passes validation. Ordinary sync kept no-overwrite publication. ([#730](https://github.com/rhoopr/kei/pull/730))
- Added explicit capture-timestamp repair with `kei sync --refresh-metadata --repair-capture-timestamps`. It requires enabled datetime output and usable offset/checksum evidence, can overwrite camera timestamps, and retains interrupted repair receipts for retry. ([#726](https://github.com/rhoopr/kei/issues/726))
- Added `kei reset session` to clear cookies, session caches, and trust material without deleting the stored password or state database. Active account locks block reset; sleeping workers stop on reset-generation drift. ([#717](https://github.com/rhoopr/kei/pull/717), fixes [#716](https://github.com/rhoopr/kei/issues/716))

### Changed

- State databases now use schema 25, including per-path metadata evidence, verified source provenance, and content-specific reconciliation reservations. Older binaries reject newer schemas. Capture/addition dates also retain milliseconds in a representation older readers cannot decode. Back up before upgrading; a database restore does not roll back media or sidecars. See [upgrade guidance](https://github.com/rhoopr/kei/blob/v0.24.0/docs/v0.24-upgrade.md). ([#805](https://github.com/rhoopr/kei/pull/805), [#812](https://github.com/rhoopr/kei/pull/812), thanks [@te&#104;-hippo](https://github.com/teh-hippo))
- Automatic metadata-capture repair now processes up to 500 stale assets per selected library per cycle. Watch/service follows up after at most 60 seconds when clean progress leaves work remaining; stalled or failed batches use normal cadence. One-shot sync remains bounded. Status and report version `"3"` expose capture progress. ([#733](https://github.com/rhoopr/kei/pull/733), [#742](https://github.com/rhoopr/kei/issues/742))
- Sidecars gained source EXIF GPS time and speed facts and retained provider altitude precision. Native horizontal accuracy now requires matching provider/native coordinates and verified original-source bytes; historical or rewritten files can conservatively omit it. Existing native/unowned fields remain. Untouched-sidecar catch-up is deferred. ([#725](https://github.com/rhoopr/kei/issues/725), [#768](https://github.com/rhoopr/kei/pull/768), [#807](https://github.com/rhoopr/kei/pull/807), thanks [@te&#104;-hippo](https://github.com/teh-hippo))

### Fixed

- Path changes now use verified local copying with retained directory handles and durable destinations across libraries, renditions, and content generations. Old sources remain. Copies receive capture mtime and configured sidecars; valid source packets retain their custom properties. Unsafe leaves/parents, symlinks, `..`, hard-link aliases, and conflicting bytes block completion without changing the old catalogue path. Retries reuse reserved destinations. ([#810](https://github.com/rhoopr/kei/pull/810), [#811](https://github.com/rhoopr/kei/pull/811), [#812](https://github.com/rhoopr/kei/pull/812))
- Date-bound-only changes stopped creating unnecessary identity-suffixed copies. Newly selected renditions no longer count as failed moves before they are downloaded. Existing duplicate files remain untouched. ([#794](https://github.com/rhoopr/kei/pull/794), [#795](https://github.com/rhoopr/kei/issues/795), thanks [@te&#104;-hippo](https://github.com/teh-hippo))
- HEIC/HEIF/AVIF embedded XMP switched to a byte-preserving primary-image item-map writer. It preserves encoded media and auxiliary content, refuses unsupported or ambiguous layouts, and keeps file permissions. This does not repair historically damaged containers or bound whole-file memory use. ([#558](https://github.com/rhoopr/kei/issues/558), thanks [@te&#104;-hippo](https://github.com/teh-hippo))
- Sidecar updates now preserve unreadable, malformed, concurrently changed, and unowned content. Supported rewrites update or clear kei-owned fields, converge album/people membership, and retry recorded output paths independently. First-write album membership and per-rendition Live Photo catalogue facts were corrected. ([#724](https://github.com/rhoopr/kei/pull/724), [#731](https://github.com/rhoopr/kei/pull/731), [#752](https://github.com/rhoopr/kei/pull/752), [#806](https://github.com/rhoopr/kei/pull/806), [#809](https://github.com/rhoopr/kei/pull/809), thanks [@te&#104;-hippo](https://github.com/teh-hippo))
- Provider metadata edits now refresh skipped downloaded versions without another media download. Catalogue and rewrite evidence commit together. Metadata failures remain visible even in zero-download cycles; recorded local hashes distinguish intentional rewrites from damage. ([#709](https://github.com/rhoopr/kei/pull/709), [#723](https://github.com/rhoopr/kei/pull/723), thanks [@te&#104;-hippo](https://github.com/teh-hippo))
- Capture dates now use Apple's usable per-asset offset, with host-local fallback. Date-only filters compare the capture calendar date; instant-based filters retain instant semantics. Ordinary writes preserve native timestamps. Explicit refresh can recover historical capture/addition fractions and configured sidecars without moving media. ([#703](https://github.com/rhoopr/kei/issues/703), [#805](https://github.com/rhoopr/kei/pull/805), thanks [@te&#104;-hippo](https://github.com/teh-hippo))
- Stable asset identity and durable legacy ownership prevent sibling/page order from displacing a recorded owner. Malformed required provider fields and failed grouping writes preserve affected checkpoints. Policy exclusions retain targeted provider-deletion checks instead of becoming deletion evidence themselves. ([#721](https://github.com/rhoopr/kei/pull/721), [#737](https://github.com/rhoopr/kei/pull/737), [#751](https://github.com/rhoopr/kei/pull/751), [#777](https://github.com/rhoopr/kei/pull/777))
- Different-byte destination races now fail before sidecar/state finalization. Stale temporary cleanup requires durable ownership evidence rather than suffix and age alone. ([#750](https://github.com/rhoopr/kei/pull/750), [#764](https://github.com/rhoopr/kei/pull/764))
- Headless foreground login and one-shot sync now exit 3 when 2FA needs action; watch/service still waits and resumes. Password setting accepts file/command sources without a terminal. A 403 rejection of persisted state during 2FA delivery gets one clean-session retry. ([#698](https://github.com/rhoopr/kei/issues/698), [#767](https://github.com/rhoopr/kei/pull/767), thanks [@te&#104;-hippo](https://github.com/teh-hippo))
- Updated rustls to address [RUSTSEC-2026-0285](https://rustsec.org/advisories/RUSTSEC-2026-0285).

### Known limitations

- Selected smart-folder reconciliation can repeat; enabling Live Photo movies after still-only downloads can leave inconsistent stems. Untouched sidecars have no automatic output-revision sweep, and timestamp precision work remains incomplete.
- Concurrent full-enumeration passes can exceed the worker budget. Streaming reports/metrics can undercount transfer bytes and media types. HEIF embedding still amplifies memory use; no general memory ceiling is established.

See [the issue-linked limitations](https://github.com/rhoopr/kei/blob/v0.24.0/docs/v0.24-upgrade.md#known-limitations) and [validation record](https://github.com/rhoopr/kei/blob/v0.24.0/docs/v0.24-validation.md) for the accepted limitations and validation scope.

[#698]: https://github.com/rhoopr/kei/issues/698
[#703]: https://github.com/rhoopr/kei/issues/703
[#716]: https://github.com/rhoopr/kei/issues/716
[#717]: https://github.com/rhoopr/kei/pull/717
[#726]: https://github.com/rhoopr/kei/issues/726
[#795]: https://github.com/rhoopr/kei/issues/795

## [0.23.1] - 2026-08-16

### Fixed

- Edited Live Photos now download their adjusted motion video. Existing libraries need one `kei reset sync-token --yes` to revisit already-synced assets. ([#714], fixes [#713], thanks [@mmenanno])
- Incremental sync now recovers asset-only changes that arrive without a master identity. kei keeps the previous provider checkpoint when identity recovery or paired hydration is incomplete. ([#720], fixes [#719])
- Pending retries now preserve their recorded destination across multi-album planning and use the recorded post-write checksum to distinguish an intact metadata rewrite from a truncated file. Recorded destinations outside the configured download directory are ignored. ([#718], fixes [#711])

[#711]: https://github.com/rhoopr/kei/issues/711
[#713]: https://github.com/rhoopr/kei/issues/713
[#714]: https://github.com/rhoopr/kei/pull/714
[#718]: https://github.com/rhoopr/kei/pull/718
[#719]: https://github.com/rhoopr/kei/issues/719
[#720]: https://github.com/rhoopr/kei/pull/720
[#721]: https://github.com/rhoopr/kei/pull/721
[#725]: https://github.com/rhoopr/kei/issues/725
[#742]: https://github.com/rhoopr/kei/issues/742
[#769]: https://github.com/rhoopr/kei/issues/769
[#558]: https://github.com/rhoopr/kei/issues/558
[#691]: https://github.com/rhoopr/kei/issues/691
[@mmenanno]: https://github.com/mmenanno

## [0.23.0] - 2026-08-01

### Added

- `kei sync --refresh-metadata` is a one-shot recovery tool that fully re-enumerates the selected libraries, refreshes catalogue metadata for every downloaded version encountered, and rewrites embedded and sidecar metadata per the configured outputs without re-downloading media. It requires a complete library sweep, does not run under `kei service run`, and is a manual recovery step; the permanent automatic fix is tracked in [#687]. ([#686], refs [#673], thanks [@te&#104;-hippo])

### Changed

- CLI help now links to the documentation and command-specific wiki pages, and generic runtime failures point to `kei doctor --json` and the issue tracker. ([#683])

### Fixed

- Incremental sync now captures asset-only iCloud metadata edits, persists them before checkpoint advancement, and applies configured embedded and sidecar rewrites without downloading duplicate media. ([#706])
- iCloud location decoding now reads longitude from Apple's `lon` field, restoring GPS capture in the catalogue and XMP sidecars. ([#671], thanks [@te&#104;-hippo])
- Zone discovery now selects photo libraries by matching `PrimarySync` and `SharedSync-{UUID}` instead of skipping only `CMM-{UUID}`. Accounts holding a shared album surface `SharedCollection-{UUID}` zones, which carry no `CPLAlbumByPositionLive` index, so listing their albums returned `BAD_REQUEST` / "Index has invalid data" and aborted the sync for every library. Such an account could not back up at all unless albums were disabled. ([#705], thanks [@te&#104;-hippo])
- Already-downloaded assets are now tagged for metadata rewrite on the state-confirmed on-disk skip path, so corrected metadata reaches both the catalogue and the sidecar when an asset is revisited during a full enumeration. Previously that skip path refreshed the catalogue row but never re-applied the sidecar. ([#673])
- Bounded and fallback full syncs now run targeted pending-asset revalidation after source enumeration, so provider-confirmed deletions clear stale pending rows without requiring an incremental checkpoint. ([#663])
- Legacy pending rows with a live iCloud master now recover their missing asset identity and retry, so bounded syncs can finish old downloads without a wide photo enumeration. ([#663])
- Targeted pending retries now adopt verified on-disk files before applying current filters, validate recovered child records against saved version, size, and checksum evidence, and defer policy-excluded live rows without reporting a failed sync. ([#663])
- Live pending assets excluded by the current filters now remain cataloged as policy-excluded without retrying or making backup status unsafe, and return to pending when a later sync selects them. ([#663])

[#673]: https://github.com/rhoopr/kei/issues/673
[#671]: https://github.com/rhoopr/kei/pull/671
[#674]: https://github.com/rhoopr/kei/issues/674
[#683]: https://github.com/rhoopr/kei/pull/683
[#686]: https://github.com/rhoopr/kei/pull/686
[#687]: https://github.com/rhoopr/kei/issues/687
[#705]: https://github.com/rhoopr/kei/pull/705
[#706]: https://github.com/rhoopr/kei/pull/706
[#707]: https://github.com/rhoopr/kei/issues/707
[@te&#104;-hippo]: https://github.com/teh-hippo

## [0.22.12] - 2026-07-13

### Changed

- State databases now use schema version 16 to track inconclusive provider verification. Older kei versions reject a version 16 database instead of opening it. To downgrade, restore a state DB backup made before the upgrade; downloaded media files are unchanged. ([#667])

### Fixed

- Full sync now proves natural EOF past iCloud count hints and repairs missing, blank, dropped, or incomplete pass-token evidence once in the same cycle. The previous provider checkpoint stays active when repair doesn't complete. ([#667], [#668])
- Pending retries now revalidate stored record identities directly. Confirmed source deletions remain in catalog history but leave actionable pending totals, while omitted or transient lookup results stay pending with a verification reason. ([#668], fixes [#663])
- Provider checkpoints can advance after transfer failures when retry work is durable, without marking the local backup complete. Eligibility config reconciliation preserves the prior token through inventory and delta bridging, and path-only config drift keeps source tracking incremental. ([#667], [#668])

[#667]: https://github.com/rhoopr/kei/pull/667
[#668]: https://github.com/rhoopr/kei/pull/668

## [0.22.11] - 2026-07-06

### Fixed

- Incremental source deletes now prune pending/failed retry rows while preserving downloaded files as source-deleted catalog entries. Normal sync startup also clears already-tombstoned pending/failed rows, so stale pending counts from older runs self-heal without a wide full sync. ([#666], fixes [#663])

[#663]: https://github.com/rhoopr/kei/issues/663
[#666]: https://github.com/rhoopr/kei/pull/666

## [0.22.10] - 2026-07-02

### Fixed

- Pending incremental retries now hydrate current iCloud records before rebuilding download tasks, so retry queues with expired download URLs can refresh and finish instead of replaying stale URLs. ([#662])
- Reauth now treats a successfully validated saved session as authenticated even when Apple still reports 2FA account flags, avoiding unnecessary live validation prompts for persisted sessions. ([#664], fixes [#655])
- `kei login get-code` now reports that the existing session is already authenticated when the saved session or fresh validation cache is valid, instead of falling through to SRP and requesting another 2FA push. ([#665], fixes [#655])

[#655]: https://github.com/rhoopr/kei/issues/655
[#662]: https://github.com/rhoopr/kei/pull/662
[#664]: https://github.com/rhoopr/kei/pull/664
[#665]: https://github.com/rhoopr/kei/pull/665

## [0.22.9] - 2026-06-30

### Added

- `example.config.toml` now documents every config option with defaults, valid values, and short descriptions, and the README and migration docs point to it as the full config reference. ([#660], fixes [#657])

### Fixed

- Session-error recovery now retries with the saved iCloud session before stripping routing state and forcing SRP login, avoiding unnecessary reauth loops when the persisted session is still usable. ([#656], fixes [#655])
- Incremental sync now refreshes aged iCloud download URLs before the first transfer when planning has taken long enough for the original URLs to go stale. ([#659])
- `/healthz` now returns HTTP 200 before the first completed sync cycle while still reporting in JSON that no cycle has completed, and keeps HTTP 503 for known unhealthy states after health is established. ([#661], fixes [#658])

[#655]: https://github.com/rhoopr/kei/issues/655
[#656]: https://github.com/rhoopr/kei/pull/656
[#657]: https://github.com/rhoopr/kei/issues/657
[#658]: https://github.com/rhoopr/kei/issues/658
[#659]: https://github.com/rhoopr/kei/pull/659
[#660]: https://github.com/rhoopr/kei/pull/660
[#661]: https://github.com/rhoopr/kei/pull/661

## [0.22.8] - 2026-06-29

### Fixed

- Bounded recent/date full syncs now save zone sync tokens when iCloud proves the bound didn't truncate enumeration, while still blocking token advancement when the bound actually cuts the stream short. ([#652])
- Incremental sync now hydrates current asset records before retrying expired download URLs, so the retry pass doesn't replay the same stale delta URLs that just returned HTTP 410. ([#653], fixes [#647])

[#647]: https://github.com/rhoopr/kei/issues/647
[#652]: https://github.com/rhoopr/kei/pull/652
[#653]: https://github.com/rhoopr/kei/pull/653

## [0.22.7] - 2026-06-26

### Fixed

- Incremental sync now refreshes expired download URLs for selected-album assets that are discovered through relation hydration, so the retry pass can recover all unfinished work after HTTP 410 responses and advance sync tokens once the cycle is clean. ([#651], fixes [#647])

[#651]: https://github.com/rhoopr/kei/pull/651

## [0.22.6] - 2026-06-25

### Fixed

- Incremental sync now refreshes aged iCloud download URLs and retries unfinished work in the same cycle after Apple returns HTTP 410. This covers transfers that failed plus queued tasks that were cancelled before they started, so recovered cycles can still advance their sync token. ([#650], fixes [#647])

[#650]: https://github.com/rhoopr/kei/pull/650

## [0.22.5] - 2026-06-24

### Fixed

- Incremental sync for assets that belong to multiple selected albums now routes changed assets from stored membership instead of refreshing every album before planning downloads. This keeps iCloud download URLs fresh enough for the transfer workers while preserving the existing full-sync and retry enumeration paths. ([#648], fixes [#647])

[#647]: https://github.com/rhoopr/kei/issues/647
[#648]: https://github.com/rhoopr/kei/pull/648

## [0.22.4] - 2026-06-23

### Fixed

- Selected-album incremental sync now recovers relation deltas that arrive before the matching asset record. kei hydrates the bounded missing relation, records the asset-to-master mapping, and keeps retry state scoped to the right iCloud library so safe cycles can advance their sync token. ([#646], fixes [#640], fixes [#645])

[#640]: https://github.com/rhoopr/kei/issues/640
[#645]: https://github.com/rhoopr/kei/issues/645
[#646]: https://github.com/rhoopr/kei/pull/646

## [0.22.3] - 2026-06-23

### Fixed

- Unmatched iCloud hard-delete tombstones for assets kei never tracked now leave local catalog state unchanged and still advance the incremental sync token. Real state write failures and mapped asset-to-master deletes still keep their safety checks. ([#642], fixes [#640])
- Sibling `CPLAsset` records that share one `CPLMaster` are now paired and processed during full and incremental enumeration instead of being dropped as duplicates. ([#644], fixes [#643])

[#640]: https://github.com/rhoopr/kei/issues/640
[#642]: https://github.com/rhoopr/kei/pull/642
[#643]: https://github.com/rhoopr/kei/issues/643
[#644]: https://github.com/rhoopr/kei/pull/644

## [0.22.2] - 2026-06-23

### Fixed

- Live Photo collision paths now also recognize generated suffixes when the CloudKit asset ID itself contains characters that must be sanitized for local filenames. This prevents repeat duplicate MOV downloads after the first sanitized collision-family path is created. ([#641], fixes [#638])

[#638]: https://github.com/rhoopr/kei/issues/638
[#641]: https://github.com/rhoopr/kei/pull/641

## [0.22.1] - 2026-06-22

### Fixed

- Live Photo collision paths now stay stable across sync and import. kei now recognizes MOV companions derived from collision-suffixed still filenames, avoids adopting another asset's same-size bare file for pending rows, and imports kei-generated collision-family Live Photo MOV paths. ([#639], fixes [#638])
- Updated the locked QUIC dependency used by the HTTP stack so release audit clears `RUSTSEC-2026-0185`.

[#638]: https://github.com/rhoopr/kei/issues/638
[#639]: https://github.com/rhoopr/kei/pull/639

## [0.22.0] - 2026-06-20

### Added

- Added `kei doctor` with redacted text and JSON diagnostics for config parsing, local paths, state DB access, session presence, and recent health/report files. ([#600], fixes [#588])
- Added `kei manifest --format json|csv` to export the local state catalog without iCloud auth or file writes. The export includes paths, asset IDs, versions, checksums, sizes, dates, libraries, albums, and status. ([#604], fixes [#590])

### Changed

- `kei sync` is now required for syncing. Running bare `kei` shows top-level command help instead of starting a sync, and sync-only flags are rejected outside sync-capable commands. ([#624], fixes [#605])
- `kei status` now shows running sync work and full-enumeration progress markers before completed-run timestamps, so active work doesn't look finished just because a newer pass row completed. ([#600], fixes [#530])
- `kei reconcile` now reports missing and truncated local files and can mark them failed so the next sync redownloads them through the normal path. ([#600], fixes [#550])
- Count shortfalls from iCloud are now diagnostic when the records that were returned are otherwise complete; true pagination shortfalls still block token advancement. ([#625], fixes [#602])
- Refactored password source handling, download config cloning, and import path derivation to reduce duplicated sync and import code. ([#618], [#619], [#620])

### Fixed

- Normal incremental sync now retries known pending or failed asset-version rows with a targeted refresh pass instead of forcing full-library enumeration, and keeps sync-token advancement blocked when retry work is incomplete. ([#600], fixes [#506])
- Published files left behind by a failed state write now keep the sync cycle partial when kei retries from the pending row, so zone and database sync tokens stay blocked until the file is recorded in state. ([#600], fixes [#515])
- Incremental and watch syncs now probe a bounded page of downloaded rows for missing or truncated local files, mark drifted rows failed, and force the cycle to retry them through the normal download path. ([#600], fixes [#550])
- Deferred-unfiled pagination accounting no longer treats unrelated album-side counts as missing records, while real unexplained shortfalls still block sync tokens. ([#603], fixes [#602])
- Hard-delete tombstones that only include an asset record name can now resolve through durable per-library asset-to-master mappings, with sync-token advancement blocked when a mapping is missing or ambiguous. ([#632], fixes [#626])
- Clean full retry enumerations now prune stale pending retry rows for assets that no longer exist, while dry-run, print-only, recent/date-limited, and canceled retry runs keep the conservative token block. ([#636], fixes [#626])
- Docker images now route every current kei subcommand through the entrypoint before falling back to system commands, and a static test guards future subcommand drift. ([#637])
- Notification scripts keep the existing `KEI_ICLOUD_USERNAME` and per-cycle `KEI_*` stat variables, and now also receive `KEI_REPORT_JSON` when `[report].json` is configured. ([#600])
- Loopback-bound wiremock and metrics tests now return early with an explicit skip line when a restricted sandbox forbids `127.0.0.1` binds, while normal CI hosts still run the tests strictly. ([#600], fixes [#479])
- Added lightweight `CONTRACT:` marker checks for sync-token advancement and `.part` no-overwrite publish invariants, each tied to regression tests. ([#600], fixes [#580])
- Continued typed-error boundary cleanup for CLI parse exits, auth, service retry, sync-loop auth handling, download workers, incremental fallback, and CloudKit library initialization. ([#600], [#615], fixes [#587])
- CI, release, local full-test, workflow, script-lint, and contributor-surface checks now cover more release-readiness and data-safety regressions. ([#600], fixes [#583], fixes [#585])
- Cargo audit ignores now carry removal triggers, including the `paste` and transient `rand` advisory entries. ([#600], fixes [#585])
- URL query building for iCloud photo requests now uses the `url` serializer instead of a separate encoding dependency. ([#617])

### Removed

- Encrypted-file credentials now use `.kei-state` directly. The old `.credential-key` auto-rename path was removed; users who still have that pre-0.6.2 key file must rename it to `.kei-state` manually before using the encrypted-file backend. ([#616], fixes [#613])
- Startup no longer auto-copies config, cookies, or state from the old `icloudpd-rs` paths. Users with those pre-rename files should copy the needed files into `~/.config/kei` manually. ([#623], fixes [#606])
- Removed the legacy session cookie parser, the global string interner, stale full-enumeration cleanup code, and low-value wrapper code and dependencies. ([#622], [#621], [#633], [#635])

[#479]: https://github.com/rhoopr/kei/issues/479
[#506]: https://github.com/rhoopr/kei/issues/506
[#515]: https://github.com/rhoopr/kei/issues/515
[#530]: https://github.com/rhoopr/kei/issues/530
[#550]: https://github.com/rhoopr/kei/issues/550
[#580]: https://github.com/rhoopr/kei/issues/580
[#583]: https://github.com/rhoopr/kei/issues/583
[#585]: https://github.com/rhoopr/kei/issues/585
[#587]: https://github.com/rhoopr/kei/issues/587
[#588]: https://github.com/rhoopr/kei/issues/588
[#590]: https://github.com/rhoopr/kei/issues/590
[#600]: https://github.com/rhoopr/kei/pull/600
[#602]: https://github.com/rhoopr/kei/issues/602
[#603]: https://github.com/rhoopr/kei/pull/603
[#604]: https://github.com/rhoopr/kei/pull/604
[#605]: https://github.com/rhoopr/kei/issues/605
[#606]: https://github.com/rhoopr/kei/issues/606
[#613]: https://github.com/rhoopr/kei/issues/613
[#615]: https://github.com/rhoopr/kei/pull/615
[#616]: https://github.com/rhoopr/kei/pull/616
[#617]: https://github.com/rhoopr/kei/pull/617
[#618]: https://github.com/rhoopr/kei/pull/618
[#619]: https://github.com/rhoopr/kei/pull/619
[#620]: https://github.com/rhoopr/kei/pull/620
[#621]: https://github.com/rhoopr/kei/pull/621
[#622]: https://github.com/rhoopr/kei/pull/622
[#623]: https://github.com/rhoopr/kei/pull/623
[#624]: https://github.com/rhoopr/kei/pull/624
[#625]: https://github.com/rhoopr/kei/pull/625
[#626]: https://github.com/rhoopr/kei/issues/626
[#632]: https://github.com/rhoopr/kei/pull/632
[#633]: https://github.com/rhoopr/kei/pull/633
[#635]: https://github.com/rhoopr/kei/pull/635
[#636]: https://github.com/rhoopr/kei/pull/636
[#637]: https://github.com/rhoopr/kei/pull/637

## [0.21.8] - 2026-06-10

### Fixed

- Docker and service-mode 2FA waits now resume when `kei login submit-code` updates only the validation cache or cookie jar. This covers Apple's valid-code HTTP 409 flow where the daemon kept waiting after the code was accepted. ([#599], fixes [#598])

[#598]: https://github.com/rhoopr/kei/issues/598
[#599]: https://github.com/rhoopr/kei/pull/599

## [0.21.7] - 2026-06-10

### Fixed

- Fresh iCloud logins now continue when Apple returns HTTP 409 after accepting a valid 2FA code, including the `X-Apple-Edp` response shape reported by affected accounts. Other 409 responses still fail unless the body confirms `securityCode.valid == true`. ([#597], fixes [#596])

[#596]: https://github.com/rhoopr/kei/issues/596
[#597]: https://github.com/rhoopr/kei/pull/597

---

## [0.21.6] - 2026-06-08

### Added

- Added a public product charter and roadmap, linked from the README, to describe kei's product promise, target users, non-goals, and v0.22 stability priorities. ([#579])

### Fixed

- Files already downloaded at identity-suffixed collision paths are now recognized on later syncs, including AM/PM whitespace variants, so `name-size-dedup-with-suffix` no longer redownloads them as new duplicates. Truncated recorded files still redownload instead of being trusted. ([#595], fixes [#594])

[#579]: https://github.com/rhoopr/kei/pull/579
[#594]: https://github.com/rhoopr/kei/issues/594
[#595]: https://github.com/rhoopr/kei/pull/595

---

## [0.21.5] - 2026-06-07

### Fixed

- `kei service run` now keeps sending systemd watchdog heartbeats through long sync cycles and watch sleeps after readiness, so systemd no longer restarts healthy services with `WatchdogSec=` enabled. ([#576], fixes [#574])
- Replayed incremental source-state deletes and hidden updates for records kei never tracked no longer block zone-token advancement, while real state-write failures still do. ([#577], fixes [#575])
- Live import and auth tests now expect the current `import-existing` error text for missing download directories and duration-form `--recent` rejection. ([#578])

[#574]: https://github.com/rhoopr/kei/issues/574
[#575]: https://github.com/rhoopr/kei/issues/575
[#576]: https://github.com/rhoopr/kei/pull/576
[#577]: https://github.com/rhoopr/kei/pull/577
[#578]: https://github.com/rhoopr/kei/pull/578

---

## [0.21.4] - 2026-06-04

### Changed

- Error messages across auth, config, selection, download, iCloud, service, state, setup, and sync paths now use plainer, more actionable wording. CLI flags, config keys, schema, and runtime behavior are unchanged. ([#572])
- Expected token-suppression notices for `--recent` and lower-date-bounded runs now log at `INFO` instead of `WARN`. True unsafe token conditions still warn. ([#566], fixes [#556])

### Fixed

- Live Photo MOV companions now reuse an existing size-deduped primary photo stem instead of planning an asset-id-suffixed duplicate. ([#560])
- Same-name, same-size path collisions now use deterministic asset-id suffixes instead of skipping the second asset. ([#561], fixes [#546])
- Incomplete producer enumeration now fails the cycle partially, reports `enumeration_incomplete`, and blocks sync-token advancement instead of treating a canceled stream as complete. ([#562], fixes [#547])
- Missing or malformed iCloud album count responses now report a count-probe failure instead of a false zero, while clean full enumerations can still advance zone tokens when only that count side channel failed. ([#563], [#571], fixes [#548])
- Known media extensions with unsupported response content types now fail before kei records a download or advances sync tokens, while valid media bytes with mismatched extensions still save. ([#564], fixes [#551])
- State-backed files that are smaller than iCloud's reported size are now redownloaded instead of being skipped as already present. ([#568])
- Incremental soft-deletes for untracked `CPLMaster` records no longer force the same zone changes to replay forever. Asset deletes and real state-write failures still block token advancement. ([#569], fixes [#567])
- Clean library-scoped full enumerations now prune stale pending rows left behind by older runs and report the pruned count. ([#571])

[#546]: https://github.com/rhoopr/kei/issues/546
[#547]: https://github.com/rhoopr/kei/issues/547
[#548]: https://github.com/rhoopr/kei/issues/548
[#551]: https://github.com/rhoopr/kei/issues/551
[#556]: https://github.com/rhoopr/kei/issues/556
[#560]: https://github.com/rhoopr/kei/pull/560
[#561]: https://github.com/rhoopr/kei/pull/561
[#562]: https://github.com/rhoopr/kei/pull/562
[#563]: https://github.com/rhoopr/kei/pull/563
[#564]: https://github.com/rhoopr/kei/pull/564
[#566]: https://github.com/rhoopr/kei/pull/566
[#567]: https://github.com/rhoopr/kei/issues/567
[#568]: https://github.com/rhoopr/kei/pull/568
[#569]: https://github.com/rhoopr/kei/pull/569
[#571]: https://github.com/rhoopr/kei/pull/571
[#572]: https://github.com/rhoopr/kei/pull/572

---

## [0.21.3] - 2026-06-03

### Fixed

- Full-enumeration sync tokens now advance when a CloudKit count gap is fully explained by duplicate asset IDs already seen in the API stream. Real pagination shortfalls still block token advancement. ([#557])
- Pending and failed retry fallback is now scoped by library, so retry work in one CloudKit zone no longer forces unrelated libraries back to full enumeration. ([#557])

[#557]: https://github.com/rhoopr/kei/pull/557

---

## [0.21.2] - 2026-06-02

### Fixed

- Disabled embedded HEIC/HEIF/AVIF metadata rewrites because the current `mp4-atom`-backed path can corrupt Apple HEIC item graphs. JPEG/TIFF embedded writes and XMP sidecars remain supported. ([#555], fixes [#552])

[#552]: https://github.com/rhoopr/kei/issues/552
[#555]: https://github.com/rhoopr/kei/pull/555

---

## [0.21.1] - 2026-06-02

### Changed

- README now leads with the current install paths, sync workflow, Docker example, and day-to-day usage. ([#545])

### Fixed

- Files changed by EXIF/XMP metadata embedding no longer get redownloaded as `-<size>` duplicates when iCloud still reports the same asset checksum. kei now confirms the DB-recorded destination path before treating a size mismatch as a filename collision. ([#554], fixes [#553])

[#545]: https://github.com/rhoopr/kei/pull/545
[#553]: https://github.com/rhoopr/kei/issues/553
[#554]: https://github.com/rhoopr/kei/pull/554

---

## [0.21.0] - 2026-06-01

### Added

- `sync_report.json`, logs, notifications, and Prometheus metrics now include `full_enumeration_reason` when kei has to run a full enumeration, so operators can tell whether a full scan came from missing or invalid sync tokens, retry or pending rows, metadata backfill, config drift, explicit retry-failed mode, or a requested full sync. ([#511])
- `--recent-scope` and `[filters].recent_scope` let count-form recent syncs choose either one library-wide recent frontier (`global`, the default) or a separate recent window for each selected album, smart folder, or unfiled pass (`per-filter`). ([#519])
- Album-filtered incremental syncs can now use trusted album membership snapshots and targeted backfill instead of falling back to full enumeration for every selected-album run. ([#520], [#523], [#525], [#526], [#531])
- Deferred unfiled full-sync passes now emit periodic progress logs with the library, pass type, enumerated asset count, expected count, and elapsed time. ([#540])

### Changed

- Count-form `recent` limits now default to a single library-wide recent window before album, smart-folder, unfiled, media, filename, and date filters narrow that set. Set `recent_scope = "per-filter"` to keep the old per-filter window shape. ([#519])
- Incremental sync can now split selected smart-folder refreshes from album and unfiled work, letting unfiled changes use `/changes/zone` when the smart-folder pass needs its own refresh. ([#528])
- Path-affecting download config drift now forces a full reconciliation and clears stored zone tokens so known assets are planned into the new directory or filename template. ([#533])

### Fixed

- Watch mode now stops before the next sync cycle if it cannot reacquire the iCloud session lock after idle sleep, instead of continuing toward another sync without the lock. ([#544])
- Resumed downloads now validate `Content-Range` before appending to an existing `.part` file, and XMP Toolkit metadata rewrites now use the same durable write path as downloaded media. ([#543])
- Full-enumeration sync tokens are now blocked when iCloud count results exceed the records kei actually enumerated, when full-query asset/master records cannot be paired safely, or when an empty-page termination is ambiguous. ([#541])
- Incremental zone tokens are now blocked when source delete or hidden-state writes fail, including zero-row updates that would otherwise look successful. ([#542])
- Deferred unfiled streams are reopened after album passes finish, keeping signed iCloud URLs fresher and avoiding zero-download expired-URL outcomes. The same fix stops per-pass album templates from causing repeated "verifying all files" runs. ([#539])
- Watch-mode `/changes/database` prechecks no longer advance `db_sync_token` when Apple returns an empty complete page. kei still skips that wakeup, but the next wakeup rechecks from the previous token instead of treating the empty response as a confirmed checkpoint. ([#503])
- JSON CDN error responses identified by content type are rejected before `.part` writes, matching the existing HTML error-page rejection. Valid or unknown media bytes still save when size checks pass. ([#512])
- Password redaction now catches secrets split across adjacent log writes, so passwords passed by CLI or env are not exposed when a writer chunks the log line. ([#516])
- HEIF XMP extraction now converts unsupported `infe` v1 metadata entries into normal metadata rewrite failures instead of panicking on malformed or unusual HEIC files. ([#516])
- Password-file permission warnings now fire after a file first becomes readable or permissive; an earlier missing or secure file state no longer suppresses a later warning. ([#516])
- Recent and lower-date-bounded full syncs now keep their enumeration bounded without advancing normal full-enumeration zone tokens. `skip_created_after` still drains past the newer prefix so older matching assets are not missed. ([#519])
- Full-enumeration and count-form recent token diagnostics now report more precise blocked-token and fallback reasons, including incomplete album relation hydration. ([#518], [#510])
- Password commands that emit invalid UTF-8 are rejected cleanly, CloudKit `/changes/database` responses with missing `zones` default to an empty zone list, and downloaded rows now persist the verified download checksum. ([#535])
- The live import rehearsal now seeds its test album with `--recent-scope per-filter`, so the selected album contributes files even when the account-wide newest assets are elsewhere. ([#534])

[#503]: https://github.com/rhoopr/kei/pull/503
[#510]: https://github.com/rhoopr/kei/pull/510
[#511]: https://github.com/rhoopr/kei/pull/511
[#512]: https://github.com/rhoopr/kei/pull/512
[#516]: https://github.com/rhoopr/kei/pull/516
[#518]: https://github.com/rhoopr/kei/pull/518
[#519]: https://github.com/rhoopr/kei/pull/519
[#520]: https://github.com/rhoopr/kei/pull/520
[#523]: https://github.com/rhoopr/kei/pull/523
[#525]: https://github.com/rhoopr/kei/pull/525
[#526]: https://github.com/rhoopr/kei/pull/526
[#528]: https://github.com/rhoopr/kei/pull/528
[#531]: https://github.com/rhoopr/kei/pull/531
[#533]: https://github.com/rhoopr/kei/pull/533
[#534]: https://github.com/rhoopr/kei/pull/534
[#535]: https://github.com/rhoopr/kei/pull/535
[#539]: https://github.com/rhoopr/kei/pull/539
[#540]: https://github.com/rhoopr/kei/pull/540
[#541]: https://github.com/rhoopr/kei/pull/541
[#542]: https://github.com/rhoopr/kei/pull/542
[#543]: https://github.com/rhoopr/kei/pull/543
[#544]: https://github.com/rhoopr/kei/pull/544

---

## [0.20.4] - 2026-05-27

### Fixed

- Failed and pending retry rows now resolve cleanly when the expected same-size file is already on disk. kei marks the row downloaded with a fresh local SHA-256 instead of looping it back to failed after the on-disk skip, and backfills missing metadata hashes for downloaded rows that use that path. ([#505])
- Incremental sync no longer falls back to full enumeration just because inactive album or smart-folder path templates differ during an unfiled-only run. Failed or pending retry state still forces full enumeration, but kei now logs that reason explicitly. ([#505])
- Old malformed Windows default data directories such as `C:\Users\name.config\kei` are repaired to `C:\Users\name\.config\kei` at runtime. Setup, migration, credential storage, and service purge paths now use the same default `~/.config/kei` construction. ([#505])
- Media downloads with valid bytes but a mismatched extension now warn and save instead of failing the asset. Positive bad-content signals such as empty files, HTML or JSON error bodies, rejected content types, and size mismatches still fail before promotion. ([#508])

[#505]: https://github.com/rhoopr/kei/pull/505
[#508]: https://github.com/rhoopr/kei/pull/508

---

## [0.20.3] - 2026-05-27

### Fixed

- **sync_report.json now keeps sync-token receiver observations even when token advancement is not blocked.** Token telemetry fields (`sync_token_expected_receivers`, `sync_token_receivers_with_token`, `sync_token_receivers_missing`, `sync_token_receivers_blank`, `sync_token_receivers_dropped`, `sync_token_unique_values`) are now emitted whenever observation data exists, so operators can inspect iCloud-side token behavior on successful runs instead of seeing an empty diagnostics block unless `sync_token_blocked` is true. ([#504])

[#504]: https://github.com/rhoopr/kei/pull/504

---

## [0.20.2] - 2026-05-27

### Fixed

- **Sync-token diagnostics now explain non-advance causes in plain language.** Retry-failed runs now state that they always enumerate fully, and JSON/terminal reporting now includes explicit reasons when token collection is unavailable so users can separate kei behavior from upstream iCloud token availability. ([#502])

[#502]: https://github.com/rhoopr/kei/pull/502

---

## [0.20.1] - 2026-05-27

### Fixed

- **Count-only pagination shortfalls are no longer reported as sync failures.** Full-sync pagination gaps are now split from hard enumeration and download failures, so small count mismatches can be tolerated without marking a cycle partial-failure while still gating sync-token advancement when unsafe. Added explicit shortfall/token-safety reporting fields and metrics for monitoring. ([#499])

[#499]: https://github.com/rhoopr/kei/pull/499

---

## [0.20.0] - 2026-05-26

### Added

- **v0.20 migration guide and example config.** Added `docs/v0.20-migration.md` and `example.config.toml` to show every supported TOML key, default, and allowed value. README, Docker Compose, and migration docs now describe the v0.20 source model: TOML for persistent settings, CLI flags for one-run actions, and env vars for secrets or runtime glue. ([#411])
- **Keyring-first setup wizard.** `kei config setup` now stores accepted passwords through the same credential path as `kei password set`, keeps `.env` as an explicit fallback, and shows which credential backend was used. Generated TOML stays password-free. ([#410])
- **Strict import adoption.** `import-existing --strict` and `[import].strict = true` verify a small iCloud prefix before adopting same-name, same-size local files. Strict refusals are counted in the import summary. ([#408])
- **Upgrade hints for v0.20 config failures.** Removed sync flags now print a direct v0.20 migration note, unknown TOML fields point at the migration guide, and stale removed env vars are named when `[download].directory` is missing. The Docker entrypoint also fails early when a sync-like command still relies on removed durable env config and `/config/config.toml` is absent. ([#496])

### Changed

- **TOML is now the durable config surface.** Persistent sync, path, photo, media, retry, metadata, UI, and import settings resolve from `config.toml`. CLI flags are for one-run behavior, and env vars remain for secrets and runtime/container glue. Docker now starts `kei service run --config /config/config.toml`, keeps state under `/config`, and takes the download location from `[download].directory`. ([#403], [#405], [#406], [#408], [#409], [#411])
- **Config names were tightened for v0.20.** Durable media filtering moved to `[filters].media`; selector literals can escape sentinels with `=`; photo resolution settings split into `resolution`, `live_resolution`, `edited`, `alternative`, `raw_policy`, and `force_resolution`; retry settings moved to `[download.retry].per_transfer` and `[download.retry].per_asset`; progress moved to `[ui].progress_bar`; metadata settings moved to `[metadata]`. ([#405], [#406], [#409])
- **JPEG/TIFF EXIF writes no longer require the `xmp` feature.** Native EXIF updates now work in default builds. XMP sidecars and HEIC metadata writes still require the `xmp` feature. ([#409])
- **Watch and full-sync runs make fewer Apple and SQLite calls.** Idle watch cycles can skip album refresh when `/changes/database` reports no selected-library changes. Multi-pass full syncs preload download state once, batch same-library album counts, bound known-count streams, and run independent album streams concurrently. ([#416], [#464], [#465], [#466], [#467], [#468])
- **Download scheduling now keeps iCloud URLs fresher.** Full download enumeration stays close to the worker pool so signed URLs spend less time waiting before transfer. Cleanup retries target the exact failed asset/version/path entries instead of retrying the whole library. ([#473])
- **Explicit album and smart-folder selection is collection-scoped.** When users ask for albums or smart folders by config, sync and `import-existing` resolve those passes across every visible library. Unfiled photos still follow `[filters].libraries`, so a primary-only unfiled pass does not unexpectedly widen to shared libraries. Named sensitive smart folders such as `Hidden` and `Recently Deleted` follow the same collection scope. ([#492], [#493])
- **Setup and listing guide multi-library users more clearly.** `kei config setup` still defaults to all visible libraries, but now writes library-scoped unfiled templates by default when that choice would otherwise mix primary and shared files. `kei list libraries` now labels primary/shared zones and prints the selector values users can paste into `[filters].libraries`. `--recent` help now says the cap is per selected library, album, or smart-folder pass. ([#495])
- **Service behavior is safer to preview and easier to operate.** `kei install --dry-run` on Linux and macOS prints the service artifact without writing unit/plist files or log directories. Linux system install previews work without root. `kei status` gives clearer background-sync guidance, Docker and generated Linux systemd units set `MALLOC_ARENA_MAX=2`, and Linux uninstall restores the pre-install linger state when kei recorded it. ([#413], [#417], [#451], [#471], [#472])

### Removed

- **Old v0.13-v0.19 compatibility names were removed.** v0.20 rejects the deprecated durable flags, env mirrors, TOML keys, and hidden command aliases from the warning window. Removed names include `--directory` / `KEI_DIRECTORY`, `--threads-num`, `--cookie-directory`, `[auth].cookie_directory`, `[download].threads_num`, `[metrics].port`, `--exclude-album` / `KEI_EXCLUDE_ALBUM`, `{album}` in the base folder template, implicit `--album all` from that token, `[filters].album`, `[filters].exclude_albums`, `[filters].library`, and the legacy `kei setup` / `kei retry-failed` / `kei reset-state` aliases. Use the v0.20 TOML keys and current subcommands instead. ([#402], [#403], [#405], [#406], [#409], [#485])
- **Import-only durable flags and env mirrors were removed.** `import-existing` now reads durable matching settings from TOML, like sync. `--library`, `--recent`, `--dry-run`, `--force-empty`, `--no-progress-bar`, and `--strict` remain one-off import controls. ([#408])
- **Stale v0.13 migration guidance was removed.** Current migration guidance now lives in `docs/v0.20-migration.md`, and the CloudKit synctoken reference remains in `docs/synctoken-reference.md`. ([#494])

### Fixed

- **Existing media files are no longer replaced by duplicate `.part` promotion.** If another writer already created the final path, kei removes only its redundant `.part` file and leaves the existing file untouched. ([#407])
- **Interrupted downloads remain resumable.** Shutdown during a response body now leaves the `.part` file in place, skips downloaded/failed state updates for interrupted in-flight assets, and resumes with byte-range validation on the next run. ([#421])
- **Expired iCloud CDN URLs no longer poison sync tokens.** HTTP 410 is treated as an expired signed URL. The current URL batch aborts with an interrupted partial result so tokens don't advance past work that must be re-enumerated. ([#473])
- **Cross-zone album members are downloaded from their source library.** Album relations that point outside the selected owner zone now fetch the referenced member from its source CloudKit zone. Stale or orphaned relation records warn instead of failing the album. ([#474])
- **Sync-token and state-write failures are safer.** Config-hash purge failures force a full enumeration without persisting the unsafe hash; `complete_sync_run` failures count as state-write failures even on zero-download runs; full-enumeration fetchers and pass streams must agree on the token before it advances; repeated deferred state-write failures stop more downloads from streaming. Incomplete CloudKit pagination, per-record errors, non-finished indexing, failed zone discovery, and malformed advertised resources now block token advancement. ([#444], [#445], [#446], [#447], [#454], [#480])
- **Recent-limited syncs no longer look like incomplete enumeration.** Sparse `--recent` windows don't trip the pagination-undercount failure path, recent-limited full syncs don't advance zone sync tokens, and smaller signed-URL download pages no longer narrow the requested recent window. ([#483], [#484])
- **Media validation rejects known extension/content mismatches.** Downloads now check common magic-byte mismatches before promotion so HTML or otherwise wrong content can't land as a selected media file. ([#480])
- **Suspicious successful syncs are louder.** Deferred state-write retries log at info level with retry metadata, and a completed full sync that enumerates zero assets warns without changing the exit code. `sync --retry-failed` no-op runs stay quiet. ([#419])
- **Terminal Apple auth failures get their own exit path.** Apple `/signin/complete` responses with `serviceErrors[].code = "-20209"` or `"-20101"` now surface as terminal auth errors with account recovery or stored-password update steps, and kei exits 4 instead of the generic auth exit. ([#420])
- **Credential deletion reports partial failures.** Clearing saved credentials now reports when one backend fails instead of presenting the cleanup as wholly successful. ([#480])
- **Session files survive permission-denied reads.** kei no longer deletes session files when reading them fails with `PermissionDenied`, and the log includes a `PUID`/`PGID` hint for Docker users. ([#400])
- **`import-existing` handles Ctrl+C cleanly.** SIGINT now cancels the import scan through kei's shutdown path so the next run resumes from the last committed database state. ([#487])
- **Unicode-stripped filenames no longer collapse to extension-only paths.** When stripping Unicode leaves an empty stem, sync and import fall back to fingerprint filenames for primary files, extras, size variants, and live-photo MOV paths. ([#462])
- **Malformed HEIF `iloc` data no longer panics in the pinned parser.** `mp4-atom` is pinned to the crates.io `0.11.0` release with the HEIF fixes kei depends on. ([#412], [#461], [#470])
- **Narrow CloudKit and Windows service panic paths now return errors.** CloudKit enumeration/cache failures and Windows SCM mutex failures now surface as errors instead of panics. ([#448])

### Security

- **GitHub Actions workflows were hardened.** Workflow `uses:` references are pinned to full commit SHAs, CI rejects mutable action refs and risky Docker publishing settings, Docker publishing is split from arbitrary-ref manual builds, coverage-comment artifacts are size-limited and sanitized before privileged posting, and release workflows default to read-only permissions. ([#399])

[#399]: https://github.com/rhoopr/kei/pull/399
[#400]: https://github.com/rhoopr/kei/pull/400
[#402]: https://github.com/rhoopr/kei/pull/402
[#403]: https://github.com/rhoopr/kei/pull/403
[#405]: https://github.com/rhoopr/kei/pull/405
[#406]: https://github.com/rhoopr/kei/pull/406
[#407]: https://github.com/rhoopr/kei/pull/407
[#408]: https://github.com/rhoopr/kei/pull/408
[#409]: https://github.com/rhoopr/kei/pull/409
[#410]: https://github.com/rhoopr/kei/pull/410
[#411]: https://github.com/rhoopr/kei/pull/411
[#412]: https://github.com/rhoopr/kei/pull/412
[#413]: https://github.com/rhoopr/kei/pull/413
[#416]: https://github.com/rhoopr/kei/pull/416
[#417]: https://github.com/rhoopr/kei/pull/417
[#418]: https://github.com/rhoopr/kei/pull/418
[#419]: https://github.com/rhoopr/kei/pull/419
[#420]: https://github.com/rhoopr/kei/pull/420
[#421]: https://github.com/rhoopr/kei/pull/421
[#444]: https://github.com/rhoopr/kei/pull/444
[#445]: https://github.com/rhoopr/kei/pull/445
[#446]: https://github.com/rhoopr/kei/pull/446
[#447]: https://github.com/rhoopr/kei/pull/447
[#448]: https://github.com/rhoopr/kei/pull/448
[#449]: https://github.com/rhoopr/kei/pull/449
[#450]: https://github.com/rhoopr/kei/pull/450
[#451]: https://github.com/rhoopr/kei/pull/451
[#452]: https://github.com/rhoopr/kei/pull/452
[#453]: https://github.com/rhoopr/kei/pull/453
[#454]: https://github.com/rhoopr/kei/pull/454
[#455]: https://github.com/rhoopr/kei/pull/455
[#456]: https://github.com/rhoopr/kei/pull/456
[#457]: https://github.com/rhoopr/kei/pull/457
[#459]: https://github.com/rhoopr/kei/pull/459
[#460]: https://github.com/rhoopr/kei/pull/460
[#461]: https://github.com/rhoopr/kei/pull/461
[#462]: https://github.com/rhoopr/kei/pull/462
[#464]: https://github.com/rhoopr/kei/pull/464
[#465]: https://github.com/rhoopr/kei/pull/465
[#466]: https://github.com/rhoopr/kei/pull/466
[#467]: https://github.com/rhoopr/kei/pull/467
[#468]: https://github.com/rhoopr/kei/pull/468
[#470]: https://github.com/rhoopr/kei/pull/470
[#471]: https://github.com/rhoopr/kei/pull/471
[#472]: https://github.com/rhoopr/kei/pull/472
[#473]: https://github.com/rhoopr/kei/pull/473
[#474]: https://github.com/rhoopr/kei/pull/474
[#480]: https://github.com/rhoopr/kei/pull/480
[#483]: https://github.com/rhoopr/kei/pull/483
[#484]: https://github.com/rhoopr/kei/pull/484
[#485]: https://github.com/rhoopr/kei/pull/485
[#487]: https://github.com/rhoopr/kei/pull/487
[#488]: https://github.com/rhoopr/kei/pull/488
[#489]: https://github.com/rhoopr/kei/pull/489
[#490]: https://github.com/rhoopr/kei/pull/490
[#492]: https://github.com/rhoopr/kei/pull/492
[#493]: https://github.com/rhoopr/kei/pull/493
[#494]: https://github.com/rhoopr/kei/pull/494
[#495]: https://github.com/rhoopr/kei/pull/495
[#496]: https://github.com/rhoopr/kei/pull/496

---

## [0.14.2] - 2026-05-14

### Fixed

- **Sync-only env vars no longer block non-sync subcommands.** `Cli::validate()` previously rejected any invocation where a non-sync subcommand (e.g. `kei reset state`) was combined with a sync-only top-level flag, but it checked the parsed `SyncArgs` struct fields without knowing whether the value came from the CLI or from an environment variable. Because clap's `env = "..."` attributes populate the same fields, setting `KEI_DOWNLOAD_DIR`, `KEI_ALBUM`, `KEI_LIVE_PHOTO_MODE`, or any other sync env var in Docker Compose caused commands like `kei reset` to error with "the following sync-only flags cannot be combined with `kei reset`". Now the validator inspects `clap::parser::ValueSource` to distinguish between CLI-provided and env-provided values: only explicitly typed flags are rejected. ([#385])
- **`kei service run` missing from the validator allowlist.** `service run` carries `SyncArgs` and legitimately merges top-level sync flags into the service worker, but `validate()` only allowed `sync` and `retry-failed`. A top-level sync flag followed by `service run` was incorrectly rejected; now it passes. ([#385])

[#385]: https://github.com/rhoopr/kei/issues/385

---

## [0.14.1] - 2026-05-13

### Fixed

- **HEIC corruption from Chinese iCloud with `set_exif_datetime` enabled.** `insert_xmp` iloc remapping in `src/download/heif.rs` used `encoded_size` to estimate the original extent of each HEIC atom. When Apple QuickTime format inputs (no version+flags prefix) were re-encoded to ISO format, Meta grew 4 bytes, inflating its range past its actual original extent. An iloc entry pointing to mdat fell in this overshoot zone and was remapped to the wrong offset, making downloaded HEICs unopenable. It now uses the next atom's actual original start as `old_end` (falling back to total for the last atom), immune to encode/decode size mismatches. Same fix applied to `locate_stale_kei_mdat()`. ([#376])

[#375]: https://github.com/rhoopr/kei/issues/375
[#376]: https://github.com/rhoopr/kei/pull/376

---

## [0.14.0] - 2026-05-12

### Added

- **Friendly progress UI, on by default on plain TTYs.** `kei sync` on an interactive terminal now shows a smoothed multi-pass card in place of the plain progress bar: a source-aware top rule (`kei · downloading from iCloud`), bandwidth sparkline (B/s through GB/s), smart ETA, album-or-unfiled prefix on the active filename, color-tiered rules (bright cyan → cyan → green as progress climbs), and a moon-phase spinner. A stripped tracing format drops the `target+timestamp` prefix so on-screen lines stay compact. Friendly mode auto-disables when output isn't a TTY, when `--report-json` / `--only-print-filenames` / `--no-progress-bar` is set, under `kei service run` / Docker / systemd, when `TERM=dumb`, or when `--log-level` / `RUST_LOG` is set explicitly - journals and pipes keep the v0.13 structured format byte-for-byte. Opt out with `--no-friendly` per invocation or `[ui] friendly = false` in `config.toml`. Resolution order is CLI > TOML > default-on, with hard-off contexts winning over everything. `--friendly` still works as a force-on (subject to the auto-off rules above). `--verbose` / `-v` aliases `--log-level info` and restores the structured log format. ([#362], [#363], [#364], [#365], [#366], [#367], [#370])
- **Friendly-mode lifecycle narration.** While the bar reads `scanning…`, it cycles through a phase-aware verb pool ("looking around", "counting albums", "asking iCloud what is new") every ~600ms. Smart-ETA wording escalates from `calculating…` to `still calculating…` after 5 seconds of indeterminate ETA. Four phase ✓ lines print alongside the bar: `✓ Authenticated as you@example.com`, `✓ Listed N library/libraries`, `✓ Downloaded N new files (412 GB → 412.3 GB)` (with library size delta from the state DB), and `✓ Verified N files (N of N matched)`. All four no-op on no-op cycles. After the cycle, a summary card replaces the plain `── Summary ──` block with photos/videos split, skipped/failed counts, elapsed time, speed (bytes/elapsed), and library totals. A "what's new" recap (`Biggest grab`, `Oldest find`, `Newest album`) prints below the card when anything was downloaded. Multi-album syncs get per-album column-aligned `✓` lines (`✓ Family  1,204 / 1,204  2m 04s`). ([#363], [#364], [#374])
- **Friendly-mode narration during transient errors.** 2FA prompts get a context line above the code input (`Sent a code to your trusted devices. Approve the push and enter the 6-digit code below.`). CloudKit 421 Misdirected Request resets print `iCloud connection wobbled. Resetting…` / `Back on track.` Per-file download retries print `iCloud hiccup. Retrying in 4s…` / `Back on track.` / `That one is being stubborn. Skipping for now, will retry next sync.` Watch-mode idle prints `Sleeping until 14:32 (local time). Press Ctrl+C to stop.` Graceful exit prints `Done. See you next time.` Ctrl+C prints `Stopping. Finishing in-flight downloads. Press Ctrl+C again to exit immediately.` All narration is friendly-mode-only; off mode keeps its existing `tracing` events for journals. ([#364], [#365], [#366], [#367])
- **`kei install` registers kei as a long-running service on Linux, macOS, and Windows.** Renders the platform-native artifact (systemd unit, launchd plist, or Service Control Manager entry) and hands it to the platform's service manager. Defaults to per-user on Linux and macOS; Windows is per-user only and needs an elevated prompt. Inside Docker / Kubernetes / Podman the command is a no-op so existing compose workflows are unchanged. The service runs `kei service run`, which is `kei sync` with a once-per-day watch interval default. ([#351], [#352], [#355], [#356], [#358])
- **`kei uninstall` removes the service.** Reverses `kei install` on every platform. Pass `--purge` to also delete the state database, configuration, and stored credentials; default keeps your data. Double-uninstall prints "already removed" instead of a path-not-found diagnostic. `kei install` prints the `kei uninstall` counterpart hint. ([#352], [#355], [#356], [#358], [#374])
- **`kei service status` reports per-platform service state.** Surfaces the systemd `SubState`, launchd lifecycle, or SCM `current_state` in the platform's own terms. ([#352], [#355], [#356], [#358])
- **`kei status` leads with a `Service:` summary line.** Cross-platform one-liner (`Service: running (systemd user, pid 12345, since 2026-05-08 14:32 UTC)`, `Service: not installed`, `Service: running in container (process supervisor: docker)`, etc.) so you can script against a single output regardless of host. ([#359])
- **Per-platform install and service guides.** New Install and Service wiki pages cover Linux systemd, macOS launchd, Windows SCM, Docker supervisor behavior, troubleshooting, and service runtime inspection. The README links to both guides from its service section. ([#360])
- **Docker image now honors `PUID` and `PGID` environment variables.** When both are set, the container's entrypoint chowns ownership-mismatched files in `/config` and `/photos` to that UID:GID and drops privileges via `gosu` before running kei. Setting only one is rejected; setting neither preserves the prior root-default. The chown uses `find -not -uid` so a multi-TB volume only pays for stragglers, not the full tree, on every restart. Unblocks NAS deployments (Synology Container Manager, Unraid, TrueNAS Scale) where downstream indexers like Synology Photos can't see root-owned files. ([#346], [Synology wiki](https://github.com/rhoopr/kei/wiki/Synology), [Docker wiki](https://github.com/rhoopr/kei/wiki/Docker))
- **Setup wizard visual polish.** The `kei config setup` wizard now has dimmed section banners between steps, green-bold ✓ checkmarks on step completions, brief spinners during TOML generation and config write, and a styled TOML preview with dimmed comments and cyan section headers. Prompts use warmer, more conversational language throughout. No new dependencies. ([#373])

### Changed

- **rpassword bumped to 7.5.2.** Supersedes stale dependabot PRs #353 and #354. No user-visible change. ([#357])

### Fixed

- **Ghost top rule after Ctrl+C in friendly mode.** Indicatif filled the last bar row with spaces to the terminal's right edge; when the tty driver echoed `^C` there it overflowed to a new line, throwing `cursor_up` off by one and leaving the prior top rule as a stale frame. Narration now routes through `MultiProgress::println` (atomic draw), and the friendly bar clears the `ECHOCTL` termios flag on stdin while active so `^C` never echoes (Unix only - Windows console doesn't echo `^C`). Restored on Drop and on both `process::exit` paths.
- **100 MiB free-space floor before enumeration.** kei now requires at least 100 MiB of free space on the download filesystem before starting iCloud enumeration, preventing a cycle that enumerates thousands of assets then fails every download with "no space left". ([#372])
- **State-write failures now produce a non-zero exit code.** `complete_sync_run` failure was silently swallowed, so a full disk at the "commit sync results" stage looked like a clean exit. Now bumps `state_write_failures` and propagates through the exit-code logic. ([#372])
- **Help text polish.** `--friendly`/`--no-friendly` show short help in `-h`; top-level `--help` footer groups commands logically (Getting started / Common / Advanced). ([#374])

[#346]: https://github.com/rhoopr/kei/pull/346
[#351]: https://github.com/rhoopr/kei/pull/351
[#352]: https://github.com/rhoopr/kei/pull/352
[#355]: https://github.com/rhoopr/kei/pull/355
[#356]: https://github.com/rhoopr/kei/pull/356
[#357]: https://github.com/rhoopr/kei/pull/357
[#358]: https://github.com/rhoopr/kei/pull/358
[#359]: https://github.com/rhoopr/kei/pull/359
[#360]: https://github.com/rhoopr/kei/pull/360
[#362]: https://github.com/rhoopr/kei/pull/362
[#363]: https://github.com/rhoopr/kei/pull/363
[#364]: https://github.com/rhoopr/kei/pull/364
[#365]: https://github.com/rhoopr/kei/pull/365
[#366]: https://github.com/rhoopr/kei/pull/366
[#367]: https://github.com/rhoopr/kei/pull/367
[#370]: https://github.com/rhoopr/kei/pull/370
[#371]: https://github.com/rhoopr/kei/pull/371
[#372]: https://github.com/rhoopr/kei/pull/372
[#373]: https://github.com/rhoopr/kei/pull/373
[#374]: https://github.com/rhoopr/kei/pull/374

---

## [0.13.3] - 2026-05-06

### Added

- **`import-existing` 30-second heartbeat log line.** The existing `Matched N files so far...` progress only ticked every 100 *matches*, so a long ExcludedAlbum or filtered run left INFO-level output silent for many minutes and users (#347) read silence as a hang. The heartbeat prints total scanned, matched, skipped-re-hash, filtered, unmatched, hash errors, and the last-seen asset id. ([#348])

### Changed

- **`import-existing` skips the SHA-256 re-read on files already adopted at the same path with unchanged size + mtime.** Previously every restart paid the full hash cost on every already-adopted file (there's no resume checkpoint), which turned into hours per restart on HDD-backed photo trees. The check is mtime-keyed, so any size or mtime change still forces a real re-hash and silent content drift stays caught. ([#348])
- **State DB schema migrates v10 -> v11 on first run.** Adds nullable `imported_size INTEGER` and `imported_mtime INTEGER` columns to `assets`. Pre-v11 rows survive with NULL values (the import path treats those as "no snapshot, re-hash" on the first post-upgrade pass), so the upgrade is one-way and idempotent on re-entry. ([#348])

### Fixed

- **Tracing writer no longer back-pressures the runtime under heavy log volume.** When the consumer of stderr (Docker stdout pipe, screen PTY, journald) drained slower than events were emitted, every `tracing::info!` / `tracing::debug!` call parked on the writer mutex behind a synchronous `Stderr::write_all`. The `import-existing` heartbeat task and the scan loop both wedged while spawn-blocking workers continued churning -- the failure signature reporters saw in #347 (heartbeats fired twice then stopped, but file-read counters kept growing). Wraps the writer with `tracing_appender::non_blocking` in lossy mode so events drop instead of stall under saturation. ([#349])
- **`RedactingWriter::write` no longer allocates a `String` per event when the password is unset or absent from the buffer.** Under trace-level logging the previous implementation triggered `String::from_utf8_lossy` on every event whose buffer was at least the password length, which compounded with the back-pressure above as the dominant heap churn for `import-existing`. Adds a byte-level pre-scan that short-circuits when no match is possible. ([#349])
- **`import-existing` per-page `Fetcher response` log line no longer pretty-prints the full CloudKit JSON at DEBUG.** Tracing field expressions are evaluated eagerly, so `serde_json::to_string_pretty(&response)` allocated ~500 KB - 1 MB every page even when DEBUG was not actually being emitted. Now logs the metadata at DEBUG and gates the raw body behind TRACE. ([#349])

[#348]: https://github.com/rhoopr/kei/pull/348
[#349]: https://github.com/rhoopr/kei/pull/349

---

## [0.13.2] - 2026-05-03

### Added

- **`[download.retry] max_download_attempts` TOML key.** Mirrors the existing `--max-download-attempts` CLI flag (default `10`, lifetime cap across syncs). `0` disables the cap. Resolution order matches every other config key: CLI > TOML > default. ([#344])
- **`kei list --library` is now repeatable and accepts the v0.13 selector grammar.** `kei sync --library` already took multi-value `primary` / `shared` / `all` / raw zone names / `!name` exclusions; `kei list --library` was typed `Option<String>`, so a second flag silently won and users couldn't list across multiple libraries. Both `kei list albums` and `kei list libraries` accept the same grammar. ([#344])

### Changed

- **`kei status --failed` and `kei status --pending` now stream pages instead of loading every matching row.** `kei status --downloaded` already paginated; the inconsistency approached OOM on libraries with 100k pending or failed assets. On-screen output is unchanged. ([#344])
- **State DB schema migrates v9 -> v10 on first sync.** Adds `enumeration_errors INTEGER NOT NULL DEFAULT 0` to `sync_runs`; existing rows backfill to `0` (they predate the counter). One-way, idempotent on re-entry. ([#337])

### Deprecated

- **`[metrics]` TOML section and `KEI_METRICS_PORT` env var.** Both are folded into `[server]` (TOML) and `KEI_HTTP_PORT` (env). The deprecation warning for `[metrics]` has shipped since v0.13.0; pre-fix it only fired when `[metrics] port` was actually being used to resolve `http_port`, so a config with both `[server]` and `[metrics]` set kept `[metrics]` silently around. The `KEI_METRICS_PORT` env var had the same gap. Both warnings now fire whenever the deprecated input is set, even when shadowed by a higher-precedence value (CLI / `[server]` TOML / `KEI_HTTP_PORT`). Removal target: v0.20.0; rename `[metrics]` to `[server]` and `KEI_METRICS_PORT` to `KEI_HTTP_PORT` to clear the warnings. ([#344])

### Fixed

- **`fetch_folders` now follows CloudKit's `continuationMarker` so accounts with >200 user albums no longer silently lose the tail.** CloudKit `records/query` defaults to `resultsLimit=200` and returns a `continuationMarker` when more records exist; pre-fix `fetch_folders` issued one POST and trusted the response was complete. Tail-album members routed into the unfiled pass instead of `{album}` paths, `--album all '!TailAlbum'` exclusions bailed "Excluded album not found" even when the album existed in iCloud, and the truncation replayed every cycle. The loop is capped at 64 pages (~12,800 albums) with a warn on cap-fire so a server pathology stays loud. ([#336])
- **`--smart-folder` against a shared-only library set now bails at startup instead of running silently.** CloudKit shared zones don't expose smart folders, so `--library shared --smart-folder Favorites` previously warn-and-skipped every smart-folder pass and exited 0. Users looked at primary-library Favorites and assumed shared-Favorites came along. A pre-flight in `sync_loop` now bails when the resolved library set has zero zones that support smart folders AND `--smart-folder` is set. Mixed sets (primary + shared) still pass through: primary handles smart folders, shared zones' lack of smart-folder passes is documented and expected. ([#336])
- **Atomic install now fsyncs the parent directory after rename.** ext4 default `data=ordered` doesn't guarantee directory entry durability after `rename` returns Ok; a power loss between rename and the kernel committing the dir block could leave the file absent on reboot. The credentials and session-file path already did this; the data path was strictly weaker. `rename_part_to_final` now mirrors the pattern (warn-and-continue on fsync failure, since worst case is one redundant re-download next sync). ([#337])
- **`log_sync_summary` now surfaces `enumeration_errors`.** The error-counters line previously printed EXIF write failure(s) and state write failure(s) but skipped enumeration errors, so an operator chasing exit code 2 from a `PartialFailure` driven purely by enumeration errors saw no count. Line two of the summary now appends "Z enumeration error(s)" when nonzero. ([#337])
- **`kei <sync-only-flag> <non-sync-subcommand>` now errors instead of silently running the subcommand with the flag swallowed.** `kei` accepts a bare invocation as shorthand for `kei sync`, so sync flags like `--skip-videos` are wired at the top level. clap then accepted `kei --skip-videos=true status`: the flag was consumed, the status command ran, and the user thought their flag had been honored. Same trap applied to every top-level sync flag (download paths, threads, dry-run, the deprecated `--auth-only` / `--list-albums` aliases). The new validator names every offender. Bare `kei`, `kei sync`, and `kei retry-failed` continue to accept the flags. ([#343])
- **`kei reset sync-token` now requires confirmation.** A typo or muscle memory after `reset state` could clear the sync token on a 100k-asset library and force a full re-enumeration on the next sync. `reset state` shipped `--yes` plus a TTY prompt; `reset sync-token` shipped neither. Now prompts on a TTY (warning that the next sync re-enumerates every asset) and errors under non-interactive use without `--yes`. The hidden legacy alias `kei reset-sync-token` keeps its auto-confirm behavior so shell scripts and Docker callers don't break before the v0.20 removal. ([#343])

[#336]: https://github.com/rhoopr/kei/pull/336
[#337]: https://github.com/rhoopr/kei/pull/337
[#343]: https://github.com/rhoopr/kei/pull/343
[#344]: https://github.com/rhoopr/kei/pull/344

---

## [0.13.1] - 2026-05-03

### Added

- **`--reconcile-every-n-cycles N` CLI flag and `KEI_RECONCILE_EVERY_N_CYCLES` env var.** Mirror the existing `[watch] reconcile_every_n_cycles` TOML key so docker and systemd users can enable the periodic local-vs-state reconciliation walk without editing a config file. Resolution order: CLI > TOML > unset. The walk is read-only and only meaningful in watch mode; single-shot runs ignore it. ([#334])
- **`kei config setup` covers smart folders, bandwidth limit, filename excludes, XMP, and periodic reconcile.** The "additional options" branch now prompts for `[filters] smart_folders`, `[download] bandwidth_limit` (validated live), `[filters] filename_exclude`, `[download] embed_xmp` / `xmp_sidecar` (under the `xmp` feature), and `[watch] reconcile_every_n_cycles`. The Live Photos prompt is a 4-way `LivePhotoMode` select (`both` / `image-only` / `video-only` / `skip`) instead of a yes/no toggle. ([#334])

### Fixed

- **`kei config setup` no longer generates v0.13-deprecated TOML.** The wizard was emitting `[filters] library` (singular), `[filters] skip_live_photos`, and `[auth] cookie_directory`, so every fresh config tripped deprecation warnings on its first sync. It now writes `[filters] libraries = [...]` (array form), `[photos] live_photo_mode = "skip"`, and top-level `data_dir`. The "specific albums" branch asks whether to enable the unfiled pass and always emits `unfiled` explicitly, so the v0.13 implicit-unfiled warning never fires for wizard-generated configs. Album input loops per line instead of comma-splitting (an album literally named "Foo, Inc." was being silently broken into two filters). The deprecated `[metrics]` section is gone from wizard output and replaced by `[server]`. Existing configs keep working unchanged. ([#334])
- **`kei config setup` validates user input at the prompt, not on the next sync.** Numeric prompts (watch interval, threads, max retries, recent count, reconcile cycles) now reject values outside the runtime's accepted range and re-prompt instead of accepting bad input and silently failing later. Date inputs (`skip_created_before` / `skip_created_after`) parse with the same `parse_date_or_interval` the runtime uses, so a typo like `2024-13-99` is caught immediately. The password prompt asks for a confirmation re-entry to catch typos. ([#334])
- **`kei config setup` rearranges the flow for new users.** The data directory prompt moved from the "additional options" branch into Step 2 next to the photos directory, since it's a fundamental filesystem path, not an advanced setting. The TOML preview now ends with a `Write / Show again / Cancel` select (instead of a single yes/no confirm), so users on small terminals can re-read the generated config before approving. Album and smart-folder selection prompts now spell out case-sensitivity and, for smart folders, list the exact 10 names kei recognises (sourced from `icloud::photos::smart_folders` so the hint can't drift). The "load credentials" snippet at the end detects `$SHELL` and prints a fish-compatible `bash -c '... exec fish'` wrapper for fish users instead of always emitting bash-only `set -a; source ...`. ([#334])
- **`kei config setup`'s "also include unfiled photos?" prompt now matches kei's runtime default.** The post-album-selection prompt previously preselected "no" while the runtime's `[filters].unfiled` default is `true`, so a user who hit Enter at the prompt silently inverted what kei does without a config. The prompt now sources its default from `config::unfiled_default()` so the wizard stays truthful to the runtime; users picking specific albums who don't want everything else can still pick "no" explicitly. ([#334])

[#334]: https://github.com/rhoopr/kei/pull/334

---

## [0.13.0] - 2026-05-02

Selection and folder-structure flag redesign. `--exclude-album` becomes `--album '!NAME'`. New `--smart-folder` and `--unfiled` per-category flags. `--library` now repeatable. Per-category `--folder-structure-{albums,smart-folders}` templates with their own defaults. Multi-library scope with `{library}` in any template. State DB schema migrates to v9 (per-zone primary key on `assets`, `asset_albums`, and `asset_people`) on first sync. Old shapes worked with deprecation warnings through v0.19 and were removed in v0.20. Current migration guide: [docs/v0.20-migration.md](https://github.com/rhoopr/kei/blob/v0.20.0/docs/v0.20-migration.md). ([#215], [#288])

### Added

- **`--smart-folder NAME` flag for selecting Apple smart folders.** Repeatable. Accepts a literal name (`Favorites`, `Hidden`), bare sentinels (`all`, `all-with-sensitive`, `none`), or `!literal` exclusions. Default is `none` so existing setups don't gain extra passes. `all` excludes Hidden and Recently Deleted (mirroring iOS Photos UX); `all-with-sensitive` includes them. The TOML key is `[filters].smart_folders`. ([#215])
- **`--unfiled` boolean flag for the unfiled-pass toggle.** `--unfiled` (or `--unfiled true`) opts in; `--unfiled false` disables. Default is `true`, so unfiled photos land at `--folder-structure` even when album passes also run. To restrict to album passes only, pass `--unfiled false` explicitly. The TOML key is `[filters].unfiled`. The `{album}`-in-template-implies-unfiled smart default is gone; layout no longer drives selection. ([#215])
- **`--library NAME` is now repeatable and accepts new sentinels.** Pass multiple `--library` flags; bare sentinels `primary` (PrimarySync), `shared` (every SharedSync zone), and `all` (every library) compose with named zones and `!name` exclusions in one grammar. The TOML key `[filters].libraries` takes the array form. The truncated 8-char form (`SharedSync-A1B2C3D4`) round-trips between paths and the flag. Every combination executes end-to-end against a real account: e.g. `--library primary --library SharedSync-AB12CD34`, `--library all '!SharedSync-Photos'`, or `--library shared` (every shared zone, primary excluded). A `--library` value that doesn't match any live zone bails at startup with the available zone list. ([#215])
- **`--folder-structure-albums` and `--folder-structure-smart-folders` per-category templates.** Album passes default to `{album}` (flat), smart-folder passes to `{smart-folder}` (flat). The base `--folder-structure` (default `%Y/%m/%d`) now drives only the unfiled pass. Add date hierarchy inside album folders explicitly with `--folder-structure-albums '{album}/%Y/%m/%d'`. The legacy `{album}` auto-migration worked through v0.19 and was removed in v0.20. Both new flags map to TOML keys `[download].folder_structure_albums` and `[download].folder_structure_smart_folders`. ([#215])
- **`{library}` token in folder-structure templates.** Renders as `PrimarySync` or a truncated raw zone name (`SharedSync-A1B2C3D4`) so users running multi-library syncs can keep paths separate. Allowed in any template; must be the first path segment; single occurrence. Combined with `{album}` or `{smart-folder}`, the order is always `{library}/{album}/...`. The truncated form is what the flag accepts back, so a path segment can be copied directly into `--library`. ([#215])
- **Per-zone primary key in the state DB (schema v9).** The `assets`, `asset_albums`, and `asset_people` tables all key on `(library, ...)` so an asset present in both PrimarySync and a shared library tracks distinct rows -- including its album and person memberships -- instead of silently sharing them. Existing rows backfill to `library = "PrimarySync"` on first sync after upgrade. Single-library users see no behavior change. ([#215])
- **Multi-library commingle warning at startup.** When more than one library is in scope and none of the active templates includes `{library}`, kei warns that paths share a namespace and the state DB will dedup cross-library matches by ID. Informational; the run continues. Users who want intentional merge see the warning and ignore it; users who wanted separation get pointed at `{library}`. ([#215])

### Changed

- **`kei sync` with no flags now enumerates each user album and runs an unfiled pass.** Previously it ran one library-wide stream. The internal change is real (more API calls, per-album knowledge); the visible change is the on-disk tree shape only when `--folder-structure-albums` is non-default -- the default `{album}` template gives flat per-album folders, while unfiled photos still land at `%Y/%m/%d/`. Aligns the no-flags experience with woutervanwijk's #215 ask without requiring opt-in configuration. ([#215])
- **`--folder-structure` now drives only the unfiled pass.** Album passes consume `--folder-structure-albums`; smart-folder passes consume `--folder-structure-smart-folders`. The legacy `{album}`-in-base auto-migration worked through v0.19 and was removed in v0.20. ([#215])
- **`--library` now matches album names across every library in scope.** `--album Family` resolves to an album named "Family" in every selected library. To get distinct paths per library, add `{library}` to the relevant template; otherwise paths commingle and the state DB dedups by asset ID (same rule the multi-library warning surfaces at startup). ([#215])
- **First sync after upgrade triggers a full enumeration.** The sync-token invalidation hash now folds in the new library selector shape (and the per-zone state DB key), so existing sync tokens hash differently and kei refetches the full asset list once before resuming incremental syncs. Subsequent runs return to incremental performance. No data loss; idempotent. ([#215])
- **`kei import-existing` accepts repeatable `--library` and previously accepted the deprecated TOML album keys.** `--library` was single-value before, so a second `--library` flag silently overrode the first. It now takes the same repeatable v0.13 grammar as `kei sync --library` (`primary` / `shared` / `all` / raw zone names / `!name` exclusions). Deprecated TOML keys `[filters].album` (singular) and `[filters].exclude_albums` were accepted through v0.19 and removed in v0.20. ([#215])

### Deprecated

- **`--exclude-album NAME` CLI flag and `KEI_EXCLUDE_ALBUM` env var.** Use `--album '!NAME'` (the new inline-exclusion grammar). Bare `!Foo` operates on the category default (`all` for albums), so `--album '!Family'` means "every album except Family". Worked through v0.19; removed in v0.20.0. ([#215])
- **`{album}` in `--folder-structure` (CLI / TOML / `KEI_FOLDER_STRUCTURE` env).** Use `--folder-structure-albums "{album}/..."` and keep `--folder-structure` for the unfiled pass. Worked through v0.19 via startup auto-migration; removed in v0.20.0. ([#215])
- **`[filters].album` (singular string) TOML key.** Use `[filters].albums = ["name"]` (array). Worked through v0.19; removed in v0.20.0. ([#215])
- **`[filters].exclude_albums` TOML key.** Merge into `[filters].albums` as `"!name"` entries. Worked through v0.19; removed in v0.20.0. ([#215])
- **`[filters].library` (single-string) TOML key.** Use `[filters].libraries = ["name"]` (array). Worked through v0.19; removed in v0.20.0. ([#215])
- **Implicit `--album all` from `{album}` token in template.** v0.12 promoted the legacy template-driven shape to "every album" when `--album` was unset; v0.13's new `--album all` default made the promotion redundant. Worked through v0.19; removed in v0.20.0. ([#215])

[#288]: https://github.com/rhoopr/kei/pull/288

---

## [0.12.2] - 2026-05-01

### Fixed

- **`[watch] interval` in TOML now actually overrides the docker image's 24-hour default.** The published image's `CMD` hardcoded `--watch-with-interval 86400`, and the equivalent `KEI_WATCH_WITH_INTERVAL` env var was read by clap with the same precedence as a CLI flag, so a user who set `[watch] interval = 3600` in their mounted `config.toml` kept seeing 24-hour cycles in the logs after a `docker compose down/up -d`. The Dockerfile now bakes the 24-hour default as `ENV KEI_WATCH_WITH_INTERVAL=86400` instead of a CMD argument, and `Config::build` reads the env directly with precedence `--watch-with-interval` > `[watch] interval` > env > unset. Docker users who set nothing still get the 24-hour default; users who set TOML now get what TOML says. Note: this is a behavior change for anyone who deliberately set `KEI_WATCH_WITH_INTERVAL` to override a TOML value, TOML wins now. ([#293], [#319])
- **Deleted local files are now always re-downloaded on the next sync.** The full-sync and incremental-sync paths had a "trust-state" optimization that skipped the per-asset filesystem check when the state DB said an asset was downloaded. A 5-path random sample-check at sync start was supposed to disable the optimization if files had gone missing, but with a large DB the sample reliably missed individual deletions, so a `rm` against a synced photo was permanent until the user ran `kei reconcile` by hand. The fix removes the fast-skip on both paths; every asset now goes through the cached `dir_cache` lookup that already powered the on-disk skip, and the unreliable sample-check is gone. A deleted file is now detected and re-downloaded on the next sync, restoring the data-sacred invariant. ([#318])
- **`KEI_WATCH_WITH_INTERVAL=` (empty value) is now treated as unset.** Lets users force a one-shot from the published docker image with `docker run -e KEI_WATCH_WITH_INTERVAL= ... kei sync ...`; previously the parser rejected the empty string and there was no other way to disable the image's baked-in 24h watch default without rebuilding. ([#320])
- **HDR / wide-gamut HEICs now embed XMP metadata correctly.** iOS HDR captures (iPhone 12 Pro and newer in HDR mode) carry an ICC profile in the HEIC `colr` atom under `colour_type = "prof"` (Display P3 / Display P3 Linear); a smaller share use `rICC`. The pinned mp4-atom rev decoded the profile bytes via `Buf::slice` without advancing the cursor, so the parent atom's strict end-check rejected every such file with `under decode: colr` and `--embed-xmp` / `--set-exif-rating` / `--set-exif-datetime` left the image without metadata. The kei-side retry marker would then loop forever. Fixed by bumping the mp4-atom pin past the upstream cursor-advance fix. Image bytes (`mdat`) were never affected. Closes #276; addresses #269. ([#317])
- **Sync no longer advances the sync token when enumeration errored and zero assets downloaded.** `build_download_outcome` was returning `Success` whenever the consumer count was zero, regardless of whether the producer had logged enumeration errors against malformed CloudKit pages. The next sync would resume from the advanced token and silently skip every asset on the errored pages. The zero-download path now mirrors the with-downloads branch and surfaces `partial_failure` whenever `enumeration_errors > 0`, so the sync token is preserved and the affected pages are re-scanned. ([#322])
- **`kei import-existing` no longer drops `[photos] file_match_policy = "name-id7"`.** The matcher always derived expected paths via the default `NameSizeDedupWithSuffix` policy, ignoring the TOML `file_match_policy` value (and there was no CLI flag for it). Users migrating a tree previously synced by `icloudpd --file-match-policy name-id7` saw every file land in the unmatched bucket because the on-disk filenames carried the `_<id7>` suffix while kei looked for the bare stem. Both the TOML key and a new `--file-match-policy` flag are now plumbed end-to-end through import. ([#294], thanks @basdp)
- **`kei import-existing` matches AM/PM siblings across NBSP and regular space.** macOS 13+ writes `12:34 PM` with U+202F (NARROW NO-BREAK SPACE) between the time and the meridian; trees previously synced through tools that normalize to a regular space (or vice-versa) saw every AM/PM-named file come up unmatched even though the bytes were identical. After the existing primary and dedup-suffix probes miss, `resolve_match_path` consults a per-import `DirCache` for a sibling that differs only in the AM/PM whitespace character and adopts it (logged at `INFO` naming both paths). One `read_dir` per parent across all probes; no extra cost on miss. ([#301])
- **Adopted asset rows are now committed atomically.** `kei import-existing` previously wrote a row in two stages (`upsert_seen`, then `mark_downloaded`); a crash or interrupt between the two left a `pending` row with `local_path = NULL`, and the next sync treated the asset as never-seen and re-downloaded it. The new `StateDb::import_adopt` performs both steps inside one rusqlite transaction, so each row either lands as `downloaded` with `local_path` set or rolls back for a clean re-adopt on the next run. ([#305])
- **`kei import-existing` exits non-zero when the iCloud fetch errors mid-scan.** A fetcher `Err` was logged-and-continued, downgrading a partial scan to a clean exit and letting cron / Docker move on; the next sync would re-download files import should have adopted. The walk now bails with a message naming the library and the fetcher error, so operators see a non-zero exit and can re-run after the upstream condition clears. ([#299])
- **`kei import-existing` rejects the same system directories `kei sync` rejects.** `--download-dir /etc` (and the rest of the `/bin`, `/usr`, `/sbin`, `/proc`, `/sys`, `/dev`, `/var/run` deny list) now bail at config build for both subcommands with the same error string. The TOCTOU `directory.exists()` precondition was also replaced with a single `tokio::fs::metadata` round-trip so a missing or non-directory path surfaces as `Cannot read download directory <path>: <io error>` instead of the previous silent zero-match. Empty-filename fallbacks (non-UTF-8 segments, trailing slashes, paths ending in `..`) now log a `WARN` with the asset id instead of writing an empty `filename` row in silence. ([#308])
- **HEIF XMP probe walks top-level boxes by header rather than dispatching every box through mp4-atom.** `extract_xmp_bytes` was using `Any::decode_maybe`, which routes into the full FourCC parser table; two of those parsers (`Dfla`, `Avcc`) call `Vec::with_capacity` with a `u32` read straight from the file and OOM on malformed input. The probe now reads each top-level box header, descends into `meta` directly, and skips every other kind without touching the parser table. Removes a class of crash and OOM repros surfaced by the new fuzz harnesses. ([#286])
- **Live recovery tests now print kei's stderr on failure.** `sync_recovers_deleted_file` and `sync_truncated_file_does_not_cause_data_loss` previously panicked with just "deleted file should be re-downloaded" or "correctly-sized photo must be on disk". kei had exited 0, so `assert().success()` discarded stderr before the disk-state check ran, leaving nothing actionable when the tests failed intermittently. Both now run with `RUST_LOG=kei=debug` and include the captured stderr plus a post-sync walkdir in the panic message.

### Security

- **`paste 1.0.15` (RUSTSEC-2024-0436, unmaintained) is no longer in the dependency graph.** Reached kei transitively through mp4-atom; the new pin uses upstream's `pastey` replacement. The `cargo audit` ignore for the advisory was removed from `.cargo/audit.toml`. Closes #310. ([#311], [#317])

### Added

- **`kei import-existing --force-empty` overrides the new empty-library guard.** When a selected library returns zero assets but the state DB already holds prior rows, import now bails before scanning with a message naming the empty zone and the prior DB total. The most likely cause is a transient permissions glitch or stale auth, not that the user emptied the library, and the previous behavior printed `matched: 0` and exited 0 with no signal. First-run users (fresh DB) skip the network round-trip entirely; populated DBs pay one extra `HyperionIndexCountLookup` per library. `--force-empty` (or `KEI_FORCE_EMPTY=1`) is the escape hatch for users who genuinely emptied the library. ([#312])
- **`kei import-existing` reads sync's full path-derivation chain.** The matcher previously consumed only a subset of `DownloadConfig`, so any sync option not explicitly threaded through silently produced unmatched files. Import now derives expected paths via `expected_paths_for(asset, &DownloadConfig)` against the same CLI > env > TOML > default chain `kei sync` uses, and the `ImportArgs` flag set was extended to cover `--size`, `--live-photo-mode`, `--live-photo-size`, `--live-photo-mov-filename-policy`, `--align-raw`, `--force-size`, `--file-match-policy`, and `KEI_KEEP_UNICODE_IN_FILENAMES`. A new dedup-suffix fallback also matches the size-disambiguated filenames icloudpd writes when two iCloud assets collide on filename - kei wrote the bare path, but the matcher now retries with `<stem>-<size><ext>` before declaring unmatched. ([#296])
- **icloudpd compatibility baseline for `kei import-existing`.** 15 wiremock scenarios stage on-disk layouts using fixture data copied verbatim from `icloud_photos_downloader`'s own test suite, run import end-to-end against synthetic CloudKit pages, and assert every file matches. Acts as a regression guard against accidental layout divergence (default policy, `name-id7`, raw DNG, JPEG+MOV / HEIC+_HEVC.MOV live-photo pairs, multi-asset live photos, plain MOV/MP4 video, year-only and `none` folder structures, Unicode strip/keep, pre-1970 dates, invalid filename chars). ([#296])
- **Fuzz harnesses for 10 parser entry points.** New `fuzz/` directory with cargo-fuzz targets covering CloudKit JSON deserializers, auth responses (SRP init, account login, 2FA challenge), TOML config, the `*Enc` field decoders, path sanitization, HEIF atom walking, the HEIF XMP probe pipeline, Adobe XMP Toolkit (run via FFI so ASan can see C++ memory bugs), `PhotoAsset::from_records`, and the state enum `from_str` parsers. Checked-in seeds under `fuzz/seeds/` include two OOM regression repros for an upstream `mp4-atom` bug that kei calls synchronously during the EXIF probe. `just fuzz run TARGET` replays them on every invocation. ([#287])

### Changed

- **`kei import-existing` summary lists `Filtered (no path)` and `Hash errors`.** Previously the completion banner only reported total / matched / unmatched. Assets dropped before path derivation (no versions, content/date filter, `--live-photo-mode skip`, `--force-size` with a missing size) and files whose SHA256 read failed (permissions, vanished mid-scan, I/O error) silently disappeared from the tally. Operators can now reconcile against the on-disk tree, and empty-expected-paths assets are logged at `WARN` with the id and relevant config. ([#300])
- **kei now compiles as a library plus a thin binary shim.** `src/main.rs` is a 7-line entry point that calls `kei::main_inner()`; the module tree moved verbatim into `src/lib.rs`. Behavior is identical: `cargo install kei`, the docker image, and `cargo run` all build and run the same binary. The crate has a lib target now, which lets the in-tree fuzz harnesses depend on it directly instead of re-inlining source files via `#[path]`. A new `__fuzz_internals` Cargo feature gates `pub mod __fuzz` containing wrappers around `pub(crate)` parser entry points; default builds don't include it. ([#287])
- **`kei import-existing` emits a `stage="scan_started"` tracing marker.** Once authentication, library resolution, and the iCloud scan have all returned and the first asset is dequeued for path derivation, kei logs an INFO event tagged `stage="scan_started"`. Operators tailing stderr (or piping through a log shipper) can now distinguish "still authenticating / fetching the album list" from "actually walking assets" without watching the progress bar. Used by the SIGINT recovery test to wait for a deterministic point before sending the signal. ([#313])

[#286]: https://github.com/rhoopr/kei/pull/286
[#287]: https://github.com/rhoopr/kei/pull/287
[#293]: https://github.com/rhoopr/kei/issues/293
[#294]: https://github.com/rhoopr/kei/pull/294
[#296]: https://github.com/rhoopr/kei/pull/296
[#299]: https://github.com/rhoopr/kei/pull/299
[#300]: https://github.com/rhoopr/kei/pull/300
[#301]: https://github.com/rhoopr/kei/pull/301
[#305]: https://github.com/rhoopr/kei/pull/305
[#308]: https://github.com/rhoopr/kei/pull/308
[#311]: https://github.com/rhoopr/kei/pull/311
[#312]: https://github.com/rhoopr/kei/pull/312
[#313]: https://github.com/rhoopr/kei/pull/313
[#317]: https://github.com/rhoopr/kei/pull/317
[#318]: https://github.com/rhoopr/kei/pull/318
[#319]: https://github.com/rhoopr/kei/pull/319
[#320]: https://github.com/rhoopr/kei/pull/320
[#322]: https://github.com/rhoopr/kei/pull/322

---

## [0.12.1] - 2026-04-29

### Fixed

- **`CMM-{UUID}` share-link zones are no longer treated as Shared Photo Libraries.** Accounts that have ever received an iCloud share link surface one or more `CMM-{UUID}` zones in the shared CloudKit database. These are "Cloud Master Moment Share Asset" containers, not iCloud Shared Photo Libraries (which use the `SharedSync-{UUID}` zone naming). kei previously enumerated them alongside real shared libraries and ran a `CheckIndexingState` probe per zone, which produced spurious `ERROR ... Failed to load library zone zone=CMM-...` lines whenever Apple's CloudKit gateway transiently 502'd, and inflated the "Detected N iCloud shared libraries" notice. CMM zones are now skipped entirely with a debug-level log; only `SharedSync-*` zones count as shared libraries. No download behavior changes — primary-library syncs were never affected. (#289)

---

## [0.12.0] - 2026-04-26

### Added

- **Shared-library discovery notice on first sync.** Users on the default `--library PrimarySync` who also have iCloud shared libraries on their account now see a one-time warning at sync time naming how many shared libraries exist and how to opt in (`[filters] library = "all"` or `--library all`). The notice fires at most once per account via a marker in the state DB's `metadata` table. Accounts without shared libraries re-probe on every sync so the notice still fires if a library is added later. Users who've set `--library` explicitly see nothing. The notice never auto-changes sync behavior.
- **`--bandwidth-limit` accepts decimal values.** `1.5M`, `.5K`, and `2.5Gi` all parse now. Previously kei rejected decimals with a confusing error about the unit suffix (the parser was splitting `1.5M` at the first non-digit, leaving `.5m` as the unit). Values that round to less than 1 byte/sec (e.g. `0.0001K`) are rejected with a clear "rounds to zero" message; negative values and NaN/infinity stay rejected. Existing integer forms (`10M`, `500K`, `1Mi`) are unchanged.
- **`--recent` accepts a days-based form.** `--recent 100` still means "the 100 most-recent assets" (unchanged). `--recent 30d` now means "assets created in the last 30 days" and translates internally to `--skip-created-before 30d`. TOML `[filters] recent` accepts both `100` (integer) and `"30d"` (string). Passing both `--recent Nd` and `--skip-created-before` on the same invocation errors with a "pick one" message since they're equivalent controls. `import-existing` only accepts the count form (it scans files on disk, not iCloud creation dates) and errors on the days form.
- **`--notification-script` fires a new `sync_started` event.** The script is now invoked with `KEI_EVENT=sync_started` immediately before each sync cycle begins (after the watch-mode skip check, so skipped cycles don't fire). Useful for sending "sync running" pings to Slack or push notifications. Payload env vars match the other non-terminal events (`KEI_MESSAGE`, `KEI_ICLOUD_USERNAME`); per-cycle stats aren't available yet at start, so the extended `KEI_DOWNLOADED`/`KEI_FAILED`/etc. vars are omitted - they're set on `sync_complete` and `sync_failed` as before.
- **`--report-json` gains a TOML key.** Users can now set `[report] json = "/path/to/run.json"` in the config file instead of carrying `KEI_REPORT_JSON` separately. Resolution order is CLI > TOML > unset; `kei config show` round-trips the setting through the `[report]` section.
- **`sync_report.json` has a new `"interrupted"` status.** A cycle cut short by SIGINT/SIGTERM/SIGHUP now reports `status = "interrupted"` instead of `"success"` (when no failures) or `"partial_failure"` (when there were mid-flight recorded failures). Priority: `session_expired` > `interrupted` > `partial_failure` > `success`. Operators who alert on `status != "success"` should add `"interrupted"` to their benign-status allowlist unless they want to page on every graceful shutdown.
- **`--http-bind` / `KEI_HTTP_BIND` / `[server] bind`.** New flag to control which interface the `/healthz` + `/metrics` server listens on. Default stays `0.0.0.0` so Docker's `-p 9090:9090` keeps working out of the box, but desktop users who don't want kei's stats reachable from the local network can set `127.0.0.1` to restrict to loopback. Accepts any IPv4 or IPv6 literal; invalid values fail at startup.
- **`kei import-existing --dry-run`.** Scans the tree, runs filename + size matching, and reports the match/unmatched counts without writing to the state DB and without the SHA256 compute a real import would do. Useful before committing: a user with 50k existing photos can verify that `--folder-structure` and `--keep-unicode-in-filenames` match the tree layout without locking in bad results, and the preview finishes in seconds rather than hours. The completion banner reads "Import complete (DRY RUN - no changes written to state DB)" so operators can't accidentally miss that nothing was persisted.
- **`kei reconcile` caps its per-issue listing at 200 lines.** Same treatment as `kei verify` and `kei status` — a library with thousands of missing files previously printed one `MISSING: ...` line per asset with no cap. The `Marked failed:` count in the summary still reflects every re-queued row; only the per-line listing is capped. A tail line reads `... and N more issue(s) not listed (listing capped at 200)`.
- **`kei verify` caps its per-issue listing at 200 lines.** Previously the command printed one `MISSING: ...` / `CORRUPTED: ...` line per affected file with no cap — a library with thousands of missing files produced a wall of output. The summary section still shows the true totals; listings beyond the cap print a tail line (`... and N more issue(s) not listed (listing capped at 200)`). Same cap used by `kei status` and `sync_report.json` so operators see consistent detail levels across the three surfaces. Follow-ups (`--fix`, `--sample`, `--format json`, `--since <DATE>`) tracked in a scratch design note.
- **`kei status --failed / --pending / --downloaded` now caps the per-section listing at 200 rows.** Previously the three listings printed every matching row from the state DB — a library with 100k+ downloaded assets or thousands of failures produced a wall of output. Listings beyond the cap print a tail line (`... and N more (listing capped at 200)`) with the omitted count. Summary counts (at the top of the output) are unchanged and always show the full totals. The cap matches the `failed_assets` cap used by `sync_report.json` so operators see consistent detail levels across the two surfaces. A `--limit N` override is tracked in a follow-up design note.
- **`--save-password` now explains itself instead of silently no-op'ing.** The flag saves the password to the credential store after successful auth, but only for ephemeral sources (`--password` / `ICLOUD_PASSWORD`). Previously, pairing `--save-password` with `--password-file`, `--password-command`, an already-saved credential, or a fresh interactive prompt would quietly do nothing - the user had no signal the flag was ineffective. kei now emits a targeted warning for each case naming the actual persistent source, pointing at `kei password set` for interactive bootstrap, or calling out that a rotating secret-manager password shouldn't be snapshotted into the store.

### Changed

- **`--password-command` / `[auth] password_command` now has a 30-second timeout per invocation.** If the command hasn't exited by then, kei kills the child and fails the auth attempt with `password command timed out after 30s: <cmd>`. This matters most in watch mode, where a hung secret manager (network-stalled Vault, sleepy gpg-agent) would otherwise freeze the sync indefinitely. Commands that finish in milliseconds are unaffected.
- **`--password-command` / `[auth] password_command` is now rejected on Windows at startup.** kei runs the command via `sh -c`, which isn't on a stock Windows PATH, so previously the flag failed at auth time with a cryptic "No such file or directory". The new error fires at config load and points at `--password-file` or WSL. Unix behavior is unchanged.
- **`--notification-script` is now a no-op with a one-time warning on Windows.** kei invokes scripts via `/bin/sh`, which isn't available on a stock Windows PATH, so the flag previously failed silently at spawn time on every event. kei now logs a single warning at startup when the flag is set on Windows and skips script invocation for the rest of the run. Unix behavior is unchanged.
- **`--notify-systemd` auto-detects under systemd.** When neither the CLI flag, env var, nor TOML key is set, kei now enables sd_notify messages automatically if `NOTIFY_SOCKET` is present (which systemd publishes for `Type=notify` units). Users who set up a `kei.service` no longer have to remember the flag. An explicit `--notify-systemd=false` still suppresses even under systemd. Zero false positives: only systemd's `Type=notify` sets `NOTIFY_SOCKET`.
- **Initial retry delay now derives from `--max-retries`.** kei picks the initial exponential-backoff delay based on how patient the user asked to be: max 1-2 gets 2s, max 3 stays at 5s (today's default), max 4-6 gets 10s, max 7+ gets 30s. Higher max means "give the failing service time to recover", not "hammer faster" - Apple's 429 and 5xx failures both benefit from longer breathing room, and fast retry-storms make rate limiting worse. Explicit `--retry-delay` still wins during the deprecation window.
- **`--threads-num` CLI flag renamed to `--threads`.** `KEI_THREADS_NUM` becomes `KEI_THREADS`; the TOML key `[download] threads_num` becomes `[download] threads`. Worked through v0.19; removed in v0.20.0. Passing `--threads` and `--threads-num` together (or both TOML keys) errored with "pick one". No short flag was added; `--threads-num` never had one.
- **`--skip-videos` + `--skip-photos` with a live-photo-mode that drops everything now errors at startup.** Previously a soft `tracing::warn!` would fire when `--skip-videos`, `--skip-photos`, and `--live-photo-mode skip` were all set and then the sync would silently complete with zero downloads. The validation now lives in `Config::build` and rejects the combination with a clear error explaining the outcome. The obscure legitimate case - `--live-photo-mode video-only` to download only Live Photo MOV companions - is still allowed.
- **`--directory` CLI flag renamed to `--download-dir`.** The short form `-d` keeps working, and `KEI_DIRECTORY` becomes `KEI_DOWNLOAD_DIR`. The TOML key `[download] directory` is unchanged. The old flag was generic sitting next to `--config`, `--data-dir`, and `--folder-structure`; the new name echoes the TOML section and makes Docker and systemd samples self-documenting.
- **Minimum supported Rust version (MSRV) is now 1.91.** `src/download/paths.rs` calls `str::floor_char_boundary`, which was stabilized in 1.91, so older toolchains never compiled cleanly anyway — they failed with a cryptic `E0658`. `Cargo.toml` now sets `rust-version = "1.91"`, so users on `< 1.91` get Cargo's `package requires rustc 1.91 or newer` error at the start of the build. The `clippy::incompatible_msrv` lint is enabled in CI to catch future MSRV regressions at PR time. Users on stable Rust ≥ 1.91 see no change. ([#263])

### Fixed

- **`kei import-existing` no longer fails on a fresh install.** On a brand-new machine (no prior `kei sync` or `kei login` run), the command bailed out with `Failed to open database at ...: unable to open database file: Error code 14` because the `~/.config/kei/cookies/` parent directory didn't exist yet, and SQLite won't `mkdir -p` for you. `SqliteStateDb::open` now creates the parent directory before opening the DB, so `import-existing` works without the previously-required `kei login` workaround. ([#264])
- **iOS 17+ HEICs with Apple `uri ` item references now embed XMP cleanly.** From iOS 17, Apple-shot HEICs carry an extra `infe` entry with `item_type = "uri "` pointing at `tag:apple.com,2023:photos/<id>`. The `mp4-atom` 0.10.1 release didn't read the trailing `item_uri_type` cstr and rejected every such file with `under decode: infe`, so kei's metadata-embed pass failed on every iOS 17+ HEIC and the file landed without XMP. kei now pins `mp4-atom` to a post-fix git rev (PR kixelated/mp4-atom#123, awaiting upstream v0.11.0 release) and adds a regression test that round-trips a synthetic `uri `-bearing HEIC. The HEIF writer surfaces a typed `HeifError` enum (`Decode { offset, total }`, `UnparsableTail`, `MissingMeta`, `Encode`, `Io`) so future failures land with byte-offset context instead of opaque anyhow strings. ([#274])
- **First-pass HEIC metadata writes no longer fail with a spurious "Opening … for XMP update" warning.** When `--set-exif-datetime` (or any other embed flag) was set, every HEIC asset logged a `Failed to write metadata` warning during its first download cycle, set a retry marker, and got rewritten correctly on the next sync. The metadata writer dispatched between the in-tree HEIF writer and Adobe XMP Toolkit by file-extension, but the embed step runs on the `<base32>.kei-tmp` part file before the atomic rename — so HEIC bytes routed to XMP Toolkit, which has no HEIF handler. Dispatch now sniffs the first 12 bytes for an ISO-BMFF `ftyp` HEIF brand, so part files dispatch correctly on the first attempt. No on-disk format change; existing pending markers from before the fix get cleared by the next sync as before. ([#269])
- **HEIC metadata reads no longer redundantly rewrite already-correct fields.** The read-side mirror of [#269]: `probe_exif` always routed through Adobe's XMP Toolkit, which has no HEIF handler, so every HEIC silently came back as `ExifProbe::default()`. The "field already present, skip" gate in `plan_metadata_write` had nothing to compare against, so kei rewrote `DateTimeOriginal` / GPS / rating / description on every iPhone HEIC even when the file already carried the same value. No data corruption (the HEIF writer reads existing XMP before mutating), but every embed-flag run produced unnecessary writes. `probe_exif` now content-sniffs the first 12 bytes and parses HEIC files via the in-tree HEIF reader, matching the dispatch fix in #271. ([#272])
- **Default Docker image now starts cleanly out of the box.** The v0.11.0 default `CMD` passed `--watch 24h`, but no such flag exists — running the published image with no overrides errored at startup with `unexpected argument '--watch' found`. Regression from the always-on-server work in #237; CI does not exercise the default `CMD`, so it slipped past review. The image's `CMD` now uses `--watch-with-interval 86400` (and `--download-dir` per the rename below), so `docker run ghcr.io/rhoopr/kei` works without a custom `CMD`.
- **`--file-match-policy name-id7` no longer risks producing a path separator inside a filename.** The 7-char asset-ID suffix baked into every filename was generated via standard base64, whose alphabet includes `/` and `+`. A CloudKit asset ID containing certain bytes (e.g. a `?` early in the ID) would produce `/` as the 4th base64 character, causing kei to drop that asset into a surprise subdirectory instead of the expected filename. kei now uses URL-safe base64 (`-` / `_`) for the suffix. Files that previously got the bug land at a new path on next sync and may re-download once. Added a fuzz test that walks every single-byte input and asserts the suffix only contains `[A-Za-z0-9_-]`.

### Security

- **Permissive-mode warning for `--password-file`.** kei now logs a warning at startup when `--password-file` or `[auth] password_file` points to a file that's readable by group or other users (any of the `0o077` permission bits set). The warning names the path, reports the current mode, and suggests `chmod 600 <path>`. Container-secret mount points (`/run/secrets/` and `/var/run/secrets/`) are exempted since Docker and Kubernetes publish those files as world-readable by design and enforce isolation at the mount layer. Unix only - no-op on Windows. Warns once per path per process, so watch mode doesn't spam.

### Removed

- **BREAKING: `[auth] password` TOML key.** Plaintext passwords in config files are a standing security risk, and the credential store plus file/command sources already cover the use case. Config files that still set it now error on startup with a migration message. Move to `kei password set` (OS keyring or encrypted file), `[auth] password_file`, or `[auth] password_command`.

### Deprecated

- **`--cookie-directory` CLI flag and `[auth] cookie_directory` TOML key.** Use `--data-dir` and top-level `data_dir` instead. Worked through v0.19; removed in v0.20.0.
- **`--directory` CLI flag and `KEI_DIRECTORY` env var.** Use `--download-dir` and `KEI_DOWNLOAD_DIR` instead. Worked through v0.19; removed in v0.20.0. Passing both forms together (CLI or env var) errored with "pick one" instead of silently picking a winner - docker-compose users upgrading from a pre-0.12 file should drop `KEI_DIRECTORY` before rolling out.
- **`--skip-live-photos` CLI flag, `KEI_SKIP_LIVE_PHOTOS` env var, and `[filters] skip_live_photos` TOML key.** Use `--live-photo-mode skip` and `[photos] live_photo_mode = "skip"` instead. Worked through v0.19; removed in v0.20.0.
- **`--no-incremental` CLI flag.** Use `kei reset sync-token` before the sync for the same effect. Worked through v0.19; removed in v0.20.0. A narrow failure-path difference (a failed `--no-incremental` run preserved the prior token; a failed `reset + sync` did not) wasn't worth the flag's ongoing cost.
- **`--retry-delay` CLI flag, `KEI_RETRY_DELAY` env var, and `[download.retry] delay` TOML key.** The initial retry delay is now derived from `--max-retries` via a smart table; the explicit setting became redundant for almost every use case. Worked through v0.19; removed in v0.20.0.
- **`KEI_METRICS_PORT` env var and `[metrics] port` TOML section now name v0.20.0 as the removal target.** Both were deprecated in 0.11.0 in favor of `KEI_HTTP_PORT` / `[server] port`, but the deprecation messages said "a future release" without a concrete deadline. They now say v0.20.0.
- **Hidden compat flags on `kei sync` now name v0.20.0 as the removal target.** `--auth-only`, `--list-albums` / `-l`, `--list-libraries`, and `--reset-sync-token` have been hidden compat aliases since the subcommand refactor; each now emits a deprecation warning naming v0.20.0 and pointing at the replacement (`kei login`, `kei list albums`, `kei list libraries`, `kei reset sync-token`). `--reset-sync-token` previously emitted no warning at all; that's fixed. The shared `deprecation_warning()` helper used across the CLI was updated to always include the v0.20.0 target, so every flag-rename warning in the codebase is now consistent.

[#263]: https://github.com/rhoopr/kei/pull/263
[#264]: https://github.com/rhoopr/kei/issues/264
[#269]: https://github.com/rhoopr/kei/issues/269
[#272]: https://github.com/rhoopr/kei/issues/272
[#274]: https://github.com/rhoopr/kei/issues/274
[#287]: https://github.com/rhoopr/kei/pull/287

---

## [0.11.0] - 2026-04-22

### Added

- **Always-on `/healthz` and `/metrics` HTTP server in watch mode.** Running with `--watch` now starts an HTTP server on port 9090 (default) exposing both `/healthz` (JSON health status) and `/metrics` (Prometheus text format) with no extra flag. One-shot syncs skip the server since the process exits before anything could scrape it. The Docker image's `HEALTHCHECK` now uses `curl -f http://localhost:9090/healthz` instead of parsing `health.json` with `jq`, and `jq` has been removed from the runtime image. The default `CMD` gains `--watch 24h` so the healthcheck has something to probe out of the box; override `CMD` to run a one-shot. ([#237], thanks @billimek)

### Changed

- **`--metrics-port` renamed to `--http-port`.** The flag now sets the server port rather than gating whether the server runs. Default is 9090. ([#237], thanks @billimek)

### Deprecated

- **`KEI_METRICS_PORT` env var and `[metrics] port` TOML section.** Use `KEI_HTTP_PORT` and `[server] port` instead. The old spellings are still accepted and log a deprecation warning; they will be removed in a future release. ([#237], thanks @billimek)

### Added

- **`xmp` Cargo feature (default-on) to support builds without Adobe's XMP Toolkit.** `xmp_toolkit` vendors Adobe's C++ XMP Toolkit, which doesn't build on FreeBSD. Building with `cargo build --no-default-features` now compiles cleanly: it drops the `--embed-xmp`, `--xmp-sidecar`, `--set-exif-datetime`, `--set-exif-rating`, `--set-exif-gps`, and `--set-exif-description` flags (and the corresponding `[download]` TOML keys), and disables HEIC metadata writes. Download, auth, state tracking, magic-byte validation, and sidecar reads from other tools are unaffected. Default feature set is unchanged for every existing user. Also adds a FreeBSD target block for the `keyring` crate so the build doesn't fall through the OS-specific dependency matrix. ([#256], thanks @jan666)

[#256]: https://github.com/rhoopr/kei/issues/256

### Fixed

- **Spurious `File header does not match expected format` warning on live-photo MOVs.** The magic-byte check only accepted the ISO-BMFF `ftyp` box at offset 4 and warned on everything else. Apple serves live-photo and HEVC videos as classic QuickTime, which commonly begins with a `wide` padding atom (`00 00 00 08 77 69 64 65`) or an `mdat` data atom instead. The `.mov` branch now accepts `ftyp`, `wide`, `mdat`, `moov`, `free`, `skip`, and `pnot` - all valid QuickTime top-level atoms. `.heic`, `.heif`, `.mp4`, and `.m4v` remain strict ISO-BMFF (`ftyp` only). `.dng` now runs the TIFF magic check. Files were already being saved correctly; only the warning is gone. ([#247], thanks @woutervanwijk)

[#237]: https://github.com/rhoopr/kei/pull/237
[#247]: https://github.com/rhoopr/kei/issues/247

---

## [0.10.1] - 2026-04-21

### Fixed

- **Startup panic when `--metrics-port` is set.** Launching kei with `--metrics-port` (or `KEI_METRICS_PORT` / `[metrics] port` in TOML) crashed at startup with a `blocking_lock()` panic. Regression from 0.10.0: the `/healthz` staleness threshold was applied to the mutex-wrapped metrics handle after construction, and `blocking_lock()` panics unconditionally when called from inside a tokio runtime. The threshold is now passed into `MetricsHandle::new()` before the mutex wraps the inner state, so no locking is needed. ([#248], [#249], thanks @billimek)

[#248]: https://github.com/rhoopr/kei/issues/248
[#249]: https://github.com/rhoopr/kei/pull/249

---

## [0.10.0] - 2026-04-20

### Added

- **Provider-agnostic metadata capture.** Every asset now stores a full `AssetMetadata` record alongside the binary: favorite, rating, GPS (latitude/longitude/altitude), orientation, keywords, title, description, duration, dimensions, timezone offset, is_hidden, is_deleted, modified_at, plus a `provider_data` JSON column for fields without a neutral slot. iCloud fields decode through `src/icloud/photos/metadata.rs`, which handles Apple's plist-encoded location, keywords, and caption fields. Stored via a v5 schema migration with a `metadata_hash` column for drift detection. CloudKit `SoftDeleted` / `HardDeleted` events from `changes/zone` flip `is_deleted` and stamp `deleted_at`; local files are left alone. ([#239], [#19], [#83])

- **EXIF and XMP write-through (opt-in, default false).** New flags embed captured metadata after the file lands on disk:
  - `--set-exif-rating` maps iCloud's favorite flag to rating=5, otherwise writes the explicit rating.
  - `--set-exif-gps` embeds latitude / longitude / altitude.
  - `--set-exif-description` writes `dc:description`.
  - `--embed-xmp` writes a full XMP packet. JPEG / PNG / TIFF / MP4 / MOV go through Adobe's XMP Toolkit (vendored C++). HEIC / HEIF / AVIF go through a pure-Rust `mp4-atom` writer that inserts the packet as a MIME item inside the `meta` box without touching the encoded image bytes.
  - `--xmp-sidecar` writes a `.xmp` sidecar next to each media file. Existing sidecars from Darktable, digiKam, or Lightroom are parsed and kei's fields are layered on top rather than overwriting.

  Metadata-only drift on the server (rating change, keyword edit) is detected via `metadata_hash` comparison and queues a rewrite pass that patches EXIF/XMP on the already-downloaded file without re-fetching bytes. ([#239], [#84], [#85])

- **`kei reconcile` subcommand.** Scans the state DB for `downloaded` rows whose `local_path` no longer exists and marks them failed so the next sync re-downloads. `--dry-run` previews without writing. Never deletes files or DB rows. ([#239], [#230])

- **`--bandwidth-limit` flag to cap total download throughput.** Accepts human-readable values (`10M`, `500K`, `2Mi`, bare integer = bytes/sec). The cap is global across all concurrent downloads, so total throughput stays within budget regardless of `--threads-num`. Also configurable via `[download] bandwidth_limit` in the TOML config and `KEI_BANDWIDTH_LIMIT` env var. When set without an explicit `--threads-num`, concurrency defaults to 1 so the capped budget isn't fragmented across many starved connections. ([#53])

- **`-a all` to sync every user-created album in one run.** Case-insensitive, works as a CLI flag, `KEI_ALBUM` env var, or `filters.albums = ["all"]` in TOML. Apple's smart folders (Favorites, Screenshots, Videos, Hidden, Recently Deleted, etc.) are skipped - list them explicitly with `-a Favorites` if you want them. Combining `-a all` with specific names is rejected with "cannot combine 'all' with specific album names". ([#215])

- **Smart `{album}` auto-expansion in `--folder-structure`.** When the template contains `{album}` and no `-a` flag is passed, kei implicitly runs `-a all`. In either mode (explicit `-a all` or implicit via template), using `{album}` in the template adds a library-wide pass for photos that aren't in any user-created album - `{album}` collapses to empty for those, so `{album}/%Y/%m/%d` puts unfiled photos at `%Y/%m/%d/`. Without `{album}` in the template, `-a all` skips unfiled photos entirely. Photos that belong to multiple albums are copied into each album folder. ([#215])

- **`{album}` placement validation.** `{album}` must be the first path segment in `--folder-structure` and may only appear once. `{album}/%Y/%m` is fine; `Photos/{album}/%Y`, `%Y/{album}/%m`, and `{album}/%Y/{album}` are rejected at startup with a quoted error message. The restriction keeps unfiled-photo paths stable - without it, collapsing `{album}` shifts segments around and the unfiled tree no longer matches the album tree. ([#215])

- **DB-backed asset gauges on `/metrics`.** Three new Prometheus gauges updated once per real sync cycle: `kei_db_assets_total{status="downloaded|pending|failed"}`, `kei_db_assets_size_bytes{status="downloaded"}`, and `kei_db_last_sync_assets_seen`. The gap between `last_sync_assets_seen` and the `downloaded` count is the most actionable derived metric for "how far behind is the local copy?". No-op when `--metrics-port` is not set. ([#234])

### Changed

- **CLI and TOML bounds validation.** `--threads-num` clamped to 1..=64, `--watch-with-interval` to 60..=86400, `--max-retries` to 0..=100, `--retry-delay` to 1..=3600. Validation runs on both CLI and TOML paths so hand-written configs can't bypass the bounds. ([#239])

- **`/healthz` flips to 503 when sync is stale.** Returns 503 when `last_success_at` exceeds `watch-interval * 2`. Orchestrators and Docker healthchecks can now catch stuck syncs. ([#239])

- **Structured `failed_assets[]` in `sync_report.json`.** Each entry has `id`, `version_size`, and `error_message`. Capped at 200 entries with `failed_assets_truncated` carrying the tail count. ([#239])

### Fixed

- **CloudKit pagination EOF now requires two consecutive empty pages.** A single empty `/records/query` page no longer cuts enumeration short. ([#239])

- **`.part` resume window tightened to 1h with server-byte reconciliation on 206 responses.** Splicing bytes from pre- and post-rotation versions of the same asset is no longer possible. `.part` creation uses `OpenOptions::create_new` to reject concurrent writers. ([#239])

- **CDN allowlist on download URLs.** CloudKit-returned URLs are validated against a narrow allowlist (`.icloud-content.com[.cn]`, `.cdn-apple.com`) before any byte hits disk. ([#239])

- **JSON error envelopes no longer written as images.** Known CloudKit error envelope shapes are rejected during content validation, so an error page can't be saved out as `IMG_001.JPG`. ([#239])

- **Disk-space forecast before enqueueing a batch.** Batch-size estimate against free disk space warns at 90% and bails at 100%. ([#239])

- **State DB unwritable at startup bails the sync.** Previously accumulated progress that could not be saved. ([#239])

- **PID file liveness check before overwrite.** A second kei no longer clobbers a live process's PID file. ([#239])

- **Atomic EXIF/XMP/sidecar writes.** EXIF/XMP embeds write into a `.part` copy, patch in place, atomic rename. A RAII guard removes the `.meta-tmp` on any exit path including FFI panic from xmp_toolkit. Sidecar and sync-report writers share one `fs_util::atomic_install` helper that prefers rename and falls back to copy-to-sibling-then-rename under EXDEV. ([#239])

### Dependencies

- Added: `xmp_toolkit` (Adobe XMP Toolkit, vendored C++), `mp4-atom` (pure-Rust ISO-BMFF atom editing), `plist` (binary plist decoding for Apple's `Enc` fields), `async-speed-limit` (bandwidth throttle).
- Removed: `kamadak-exif`, `little_exif`.
- Bumped: `dialoguer` 0.11 -> 0.12.

### Known limitations

- The state DB tracks a single download path per asset. A photo copied to multiple album folders under `{album}/...` has all copies on disk, but the DB records only the most recently written path. Re-running sync stays idempotent because kei's filesystem-exists check is path-aware - it won't re-download files it already put on disk, regardless of which path the DB currently holds.

[#19]: https://github.com/rhoopr/kei/issues/19
[#53]: https://github.com/rhoopr/kei/issues/53
[#83]: https://github.com/rhoopr/kei/issues/83
[#84]: https://github.com/rhoopr/kei/issues/84
[#85]: https://github.com/rhoopr/kei/issues/85
[#215]: https://github.com/rhoopr/kei/issues/215
[#230]: https://github.com/rhoopr/kei/issues/230
[#234]: https://github.com/rhoopr/kei/pull/234
[#239]: https://github.com/rhoopr/kei/pull/239

---

## [0.9.2] - 2026-04-18

### Fixed

- **Ghost asset loop on filter / album-scope changes.** Assets the DB knew about but the current sync didn't re-enumerate (filter excluded, album scope changed, upstream record deleted) were promoted to `failed` at sync end. `prepare_for_retry` then reset them to `pending` on the next sync, and the cycle repeated. `kei status --failed` filled with `Not resolved during sync` entries that weren't failures. `promote_pending_to_failed` now promotes only pending assets the producer dispatched this sync (`last_seen_at >= sync_started_at`) that the consumer never finalized. Filtered or out-of-scope assets keep their stale `last_seen_at` and are left alone. ([#211])

### Added

- **`kei status --pending` and `--downloaded`.** Parallel to the existing `--failed` flag, these list assets in the requested state with filename, ID, and last-seen time (pending) or local path (downloaded). ([#211])

[#211]: https://github.com/rhoopr/kei/issues/211

---

## [0.9.1] - 2026-04-18

### Fixed

- **Apple IDs with FIDO/WebAuthn security keys fail fast with a clear error.** Accounts with a YubiKey or other hardware security key registered could sign in through SRP + 2FA, then hit an opaque CloudKit `HTTP 401 AUTHENTICATION_FAILED "no auth method found"` on the first API call and loop through re-auth until `AUTH_ERROR_THRESHOLD` stopped the sync. SRP now inspects the `/signin/complete` 409 body for `fsaChallenge` / `keyNames` and bails with `AuthError::FidoNotSupported { key_names }` before prompting for a 2FA code. The message names the registered keys and points to Settings > Apple ID & iCloud > Sign-In & Security > Security Keys. As a defense-in-depth, `HttpStatusError` now preserves a truncated copy of the CloudKit error body, and a 401 carrying "no auth method found" logs a WARN with the security-key hint and a link to the tracking issue. ([#221])

[#221]: https://github.com/rhoopr/kei/issues/221

---

## [0.9.0] - 2026-04-18

### Added

- **Prometheus metrics and `/healthz` HTTP endpoint.** New `--metrics-port <PORT>` flag (also `KEI_METRICS_PORT` env var and `[metrics] port` TOML key) opts in to an HTTP server that exposes `/metrics` in Prometheus text format and `/healthz` as a JSON health snapshot matching `health.json`. Metrics include cumulative counters (assets seen, downloaded, failed, per-reason skipped, bytes downloaded, bytes written, EXIF/state-write/enumeration failures, session expirations, interrupted cycles) and gauges (cycle duration, consecutive failures, last-success timestamp). When the flag is unset, no server starts and behavior is unchanged. ([#225])

[#225]: https://github.com/rhoopr/kei/pull/225

---

## [0.8.2] - 2026-04-17

### Fixed

- **Apple rate limits and auth-CDN flakes no longer surface as "wrong password".** SRP `/signin/complete` had a catch-all 4xx branch that mapped every non-409/412 status to `FailedLogin("Invalid email/password combination")`. Transient 429 rate limits and 403s from rotated routing cookies looked identical to a credential failure. Complete now distinguishes 401 (the real M1 rejection, the one code that actually means wrong password), 429 (`ApiError` with "Apple is rate limiting authentication"), 400 (`ApiError` with a kei-bug-or-protocol-change message), and other 4xx (`ApiError` with the raw status). `/signin/init` 401 is also no longer `FailedLogin` - init runs before the M1 proof is sent, so a 401 there is a stale auth context (cookies/scnt), not a bad password. ([#226])
- **Bare CloudKit 403 re-authenticates instead of falsely claiming ADP.** HTTP 403 at library init unconditionally mapped to `ServiceNotActivated` with Advanced Data Protection guidance. Real ADP is already caught upstream by `i_cdp_enabled` in the auth response and by CloudKit body errors (ZONE_NOT_FOUND, ACCESS_DENIED, AUTHENTICATION_FAILED); bare 403 has other causes (rate limits, rotated routing cookies, stale sessions). It now maps to `ICloudError::SessionExpired { status: 403 }` so the sync loop re-auths once, and `AUTH_ERROR_THRESHOLD = 3` in the download pipeline stops the loop if the 403 really is persistent ADP. `SessionExpired` now carries the actual HTTP status, so its Display renders "HTTP 403 from CloudKit" instead of always hardcoding "HTTP 401". ([#226])
- **Transient 5xx/429 on SRP and 2FA endpoints retry instead of failing hard.** `/signin/init`, `/signin/complete`, `/repair/complete`, `trigger_push_notification`, and `submit_2fa_code` all retry transient responses up to a shared `AUTH_RETRY_CONFIG` (2 retries, 2s base, 30s max) and honor `Retry-After` when Apple supplies one. Persistent 5xx after the budget is exhausted surfaces as `ApiError` with the actual status, not `FailedLogin`. ([#226])
- **SRP now detects `X-Apple-I-Rscd` session rejections.** Apple sometimes returns HTTP 200 with this header set to 401 or 403 to signal a hidden session rejection. The check was already wired into `/validate` and `/accountLogin`, but SRP init and complete used to treat the 200 as a valid handshake. Both now surface `AuthError::ServiceError` with code `rscd_401` / `rscd_403`. ([#226])
- **CloudKit retry loop honors `Retry-After`.** `HttpStatusError` captures the header (delta-seconds only, capped at 120s), `classify_api_error` returns a new `RetryAfter(Duration)` action on 429/5xx, and `retry_with_backoff` uses the server-provided delay in place of the exponential schedule for that attempt. ([#226])

### Changed

- **`AuthError::is_rate_limited` renamed to `is_transient_apple_failure`** and broadened from HTTP 503 only to 429 + all 5xx. After retries exhaust, the auth layer surfaces "Apple's auth service is returning transient errors (HTTP 429/5xx). Wait a few minutes and retry" context; previously only 503 got the back-off hint. Internal to the binary, no external API impact. ([#226])

[#226]: https://github.com/rhoopr/kei/pull/226

---

## [0.8.1] - 2026-04-17

### Fixed

- **CloudKit 401 / persistent 421 no longer loops under Docker restart.** Removed the 0.8.0 cache-fallback that accepted cached session data when `/validate` and `/accountLogin` both returned 421 — stale cached tokens would then produce a CloudKit 401, the process exited, and Docker restarted with the same cache forever. Auth now falls through to SRP in every stale-session case (trust_token is preserved, so 2FA is skipped in the common path). CloudKit 401 maps to `ICloudError::SessionExpired` and CloudKit 421 (after one pool reset) maps to `ICloudError::MisdirectedRequest`; the sync loop handles both by invalidating the validation cache, forcing SRP, and retrying init. A second failure surfaces cleanly. ([#217], [#199])
- **Final error output carries a timestamp.** The top-level `anyhow::Error` is now routed through `tracing::error!` in addition to stderr, so crash messages in `docker logs` / `journalctl` carry the same `YYYY-MM-DDTHH:MM:SS INFO kei::...` prefix as the rest of the output. Makes the log timeline correlate cleanly instead of jumping from "kei::sync_loop: ..." lines to an unprefixed "Error: ..." line.
- **Duplicate `--album` names no longer error** - `sync --album X --album X` previously failed with "Album 'X' not found" because the album map was drained on first match. Duplicate names are now deduplicated before resolution. ([#219])

### Added

- **Live download-integrity tests** - end-to-end coverage for data-sacred invariants: deleted files get re-downloaded on next sync, and truncated files don't cause data loss. ([#220])
- **Live gap tests** - `sync_watch_runs_multiple_cycles` verifies watch mode completes 2+ cycles, `sync_report_json_writes_valid_schema` parses `--report-json` output against the schema, and new password subcommand edge cases cover clear-without-stored-credential and backend-with-empty-data-dir. ([#219])

### Changed

- **Simplified 421 recovery.** `init_photos_service` no longer ladders through pool reset → 10/30/60s backoff → full re-auth (~150 lines). It resets the HTTP pool once and, on a second 421, surfaces the typed error through the same SRP re-auth path that handles 401. Per-endpoint pool-reset retries in `validate_token` / `authenticate_with_token` were hoisted to a single reset at `auth::authenticate` level, removing duplication.
- **Typed `ICloudError::MisdirectedRequest`.** Replaces the `Connection(String).contains("421")` stringly-typed check in `is_misdirected_request`. `check_apple_rscd` no longer treats `X-Apple-I-Rscd: 421` as an auth failure (never observed in the wild; only fed the removed cache-fallback).
- **CloudKit 421 response body logged at WARN.** Issue #199's breakthrough was seeing `Missing X-APPLE-WEBAUTH-USER cookie` in the 421 body — the single most useful signal for distinguishing ADP-class 421 from session-class 421. Surfaced by default so the next reporter doesn't need `RUST_LOG=debug`.
- **Live tests portable across accounts** - test setup reads `ICLOUD_USERNAME`, `ICLOUD_PASSWORD`, and `KEI_TEST_ALBUM` from env with sane defaults, no code edits needed. Shared bash helpers in `tests/lib.sh`; `run-gap-tests.sh`, `run-deep-validation.sh`, and `run-docker-live.sh` are now committed. ([#222])
- **Consolidated 9 deprecation tests** behind an `assert_deprecated(args, should_succeed, hint)` helper. Test names preserved so CI output still pinpoints the failing case. ([#219])

[#199]: https://github.com/rhoopr/kei/issues/199
[#217]: https://github.com/rhoopr/kei/issues/217
[#219]: https://github.com/rhoopr/kei/pull/219
[#220]: https://github.com/rhoopr/kei/pull/220
[#222]: https://github.com/rhoopr/kei/pull/222

---

## [0.8.0] - 2026-04-16

### Added

- **`--report-json <path>`** - writes a JSON summary after each sync cycle with schema version, CLI options, stats, and per-reason skip breakdown. In watch mode, each cycle overwrites the file. ([#195])
- **Bandwidth and disk usage tracking** - bytes downloaded and bytes written to disk are tracked through the download pipeline and shown in the sync summary. ([#196], [#197])
- **Per-reason skip breakdown** - sync summary now shows why assets were skipped: already downloaded, on disk, filtered by media type / date range / live photo / filename, excluded by album, live photo variants, retries exhausted. ([#198])
- **Extended notification env vars** - 21 new `KEI_*` variables passed to notification scripts: core counts (`KEI_DOWNLOADED`, `KEI_FAILED`, `KEI_SKIPPED`, ...), transfer stats (`KEI_BYTES_DOWNLOADED`, `KEI_DISK_BYTES`), error details, and the full skip breakdown. Absent for non-sync events, so existing scripts don't break. ([#212])

### Changed

- **Default log level restored to `info`** - was changed to `warn` in v0.7.11. Internal implementation messages (service init, token management, library resolution, schema migration) moved to `debug` so the default output is clean. ([#216])
- **Sync summary in plain English** - replaces the old `downloaded=N skipped=N failed=N` structured format with readable output like `50 downloaded, 350 skipped, 0 failed (400 total)`. ([#216])
- **`FilterReason` enum** - `is_asset_filtered` returns `Option<FilterReason>` instead of `bool`, enabling per-reason skip accounting in both full and incremental sync paths. ([#216])

### Fixed

- **Cookie domain loss on restart** - `reqwest::Jar::cookies()` strips `Domain=` attributes when persisting. On reload, cookies were host-scoped (e.g. `setup.icloud.com`) instead of broad domain (`.icloud.com`), so they weren't sent to `ckdatabasews.icloud.com` - causing 401 errors after container restarts. ([#217])
- **421 recovery triggered unnecessary 2FA** - the recovery order was pool reset -> re-auth -> backoff. A transient routing issue would nuke a valid session and force SRP + 2FA. Reordered to pool reset -> backoff with fresh pools (10s/30s/60s) -> re-auth as last resort. ([#217])
- **Auth 421 cache fallback** - when both `/validate` and `/accountLogin` return 421, cached auth data is now used instead of falling through to SRP. Prevents unnecessary 2FA prompts when Apple's auth CDN has a routing issue. ([#217])
- **CloudKit `HttpStatusError` not retried** - HTTP 5xx and 429 responses wrapped in `HttpStatusError` fell through to `Abort` instead of `Retry` in `classify_api_error`. ([#217])
- **Stale validation cache after 2FA** - the cache file is now deleted before retrying auth after a 2FA code submission, preventing `authenticate()` from returning pre-2FA cached data. ([#216])

[#195]: https://github.com/rhoopr/kei/issues/195
[#196]: https://github.com/rhoopr/kei/issues/196
[#197]: https://github.com/rhoopr/kei/issues/197
[#198]: https://github.com/rhoopr/kei/issues/198
[#212]: https://github.com/rhoopr/kei/issues/212
[#216]: https://github.com/rhoopr/kei/pull/216
[#217]: https://github.com/rhoopr/kei/issues/217

## [0.7.12] - 2026-04-15

### Fixed

- **On-disk assets falsely promoted to failed** - assets found on disk during sync were skipped without updating state, so `promote_pending_to_failed` marked them as failed at sync end. Fixed by tracking `last_seen_at` for on-disk assets. ([#206])
- **Skip counters inflated by per-version counting** - reported skip numbers were per-version instead of per-asset, overstating actual skips. Now counted per-asset. ([#206])
- **503 from Apple auth cascaded through all strategies** - a rate-limited response cascaded through validate, accountLogin, and SRP, each getting 503'd and extending the rate-limit window. Now bails on first 503. ([#206])
- **421 Misdirected Request in auth endpoints** - now triggers connection pool reset before escalating to full re-auth. ([#206])
- **Watch-mode reauth ignored CloudKit partition changes** - if the `ckdatabasews` URL changed between auth calls, kei continued with the stale endpoint. Now detects the change and forces full service re-init. ([#206])
- **Duplicate error log in Phase 2 download pass** - collapsed to a single message. ([#206])
- **rustls-webpki security update** - 0.103.10 to 0.103.12 (RUSTSEC-2026-0098, RUSTSEC-2026-0099). ([#206])

### Changed

- **Session reuse via accountLogin** - kei now tries `accountLogin` before falling through to SRP, cutting SRP handshakes from N-per-run to 1. Avoids Apple's SRP rate limit in watch mode and test suites. ([#206])
- **Validation cache** - skips the `/validate` call when the session was validated recently. ([#206])
- **AssetDisposition enum replaces boolean skip flags** - explicit state tracking (OnDisk, AmpmVariant, Filtered, RetryExhausted, Forwarded) with an invariant check at sync end: total = downloaded + failed + skipped. ([#206])
- **Codebase restructured** - extracted `src/commands/`, `src/sync_loop.rs`, `download/pipeline.rs`, `download/filter.rs` from monolithic `main.rs` and `download/mod.rs`. ([#206])
- **Typed auth errors** - string-based HTTP status detection replaced with `AuthError` variants (`is_rate_limited()`, `is_misdirected_request()`). ([#206])
- **Config hashing stabilized** - deterministic cross-platform hashing. ([#206])

### Added

- 39 new tests covering sync decisions, API error handling, and state edge cases. ([#206])
- SECURITY.md, CONTRIBUTING.md, PR template, and credential storage docs. ([#206])

[#206]: https://github.com/rhoopr/kei/pull/206

## [0.7.11] - 2026-04-14

### Fixed

- **Pending assets promoted to failed at end of sync** - assets still pending when a sync run finishes (not re-enumerated by the API or silently failed) are now promoted to `failed` with a descriptive error. Makes stuck assets visible in `kei status --failed` and unblocks incremental sync from being forced into full enumeration indefinitely. ([#208])

### Changed

- **Default log level changed from `info` to `warn`** - reduces output noise for typical usage. Set `log_level = "info"` in config or pass `--log-level info` for verbose output. ([#208])

[#208]: https://github.com/rhoopr/kei/pull/208

## [0.7.10] - 2026-04-14

### Fixed

- **Assets stuck in pending after exceeding retry limit** - assets that hit `max_download_attempts` were silently skipped in the producer loop, stuck as "pending" forever. They didn't appear in `kei status --failed` and `kei reset failed` couldn't touch them. Now marked as `failed` with a descriptive error so they're visible and recoverable. ([#207])

### Changed

- **Failed assets auto-retry on sync start** - all previously failed assets are reset to pending and have their attempt counts cleared before each sync via `prepare_for_retry()`. No need to manually `--retry-failed`. ([#207])
- **Incremental sync falls back to full when pending assets exist** - the `changes/zone` API only returns new modifications and can't re-enumerate pending assets from prior syncs. kei now detects leftover pending assets and falls back to full enumeration until everything is downloaded, then resumes incremental. ([#207])

[#207]: https://github.com/rhoopr/kei/pull/207

## [0.7.9] - 2026-04-13

### Fixed

- **421 re-auth no longer triggers 2FA** - strategy 2 was deleting the entire session file, which nuked `trust_token`. Apple treated every re-auth as a new device and demanded 2FA. Now rewrites the session file keeping only `trust_token` and `client_id`, clearing routing state (`session_token`, `session_id`, `scnt`). SRP still runs fresh but sends the preserved token in `trustTokens` so Apple can skip 2FA for recognised devices. Session file writes are now atomic. ([#204])

[#204]: https://github.com/rhoopr/kei/pull/204

## [0.7.8] - 2026-04-13

### Fixed

- **HTTP 403 on CloudKit now shows ADP guidance** - a 403 Forbidden after successful authentication was reported as a generic "Connection error" with no hint about ADP. Now detected and surfaced with the same actionable message as other service-not-activated errors. ([#199])

### Changed

- **ADP detection restored to hard stop** - v0.7.7 softened the `iCDPEnabled` check to a warning, but testing confirms ADP must be off for web API access to work. Restored to an immediate bail with a clear message. ([#199])
- **ADP messaging requires both settings** - all error messages now tell users to disable ADP *and* enable "Access iCloud Data on the Web". Previous wording implied either alone was enough. ([#199])

[#199]: https://github.com/rhoopr/kei/issues/199

## [0.7.7] - 2026-04-13

### Changed

- **ADP detection softened to warning** - `iCDPEnabled` only indicates ADP is active on the account, not whether web access is blocked. Users with ADP enabled and "Access iCloud Data on the Web" turned on have a valid config. The hard bail is now a warning log, allowing the sync to proceed. ([#99])

[#99]: https://github.com/rhoopr/kei/issues/99

## [0.7.6] - 2026-04-13

### Added

- **ADP detection** - kei now detects Advanced Data Protection (ADP) on the account at login and bails early with an actionable error message, instead of failing later with a cryptic CloudKit error. ([#203], [#99])
- ADP incompatibility documented in README and bug report template. ([#202])
- Bug report issues automatically labeled `user-reported`. ([#202])

[#99]: https://github.com/rhoopr/kei/issues/99
[#202]: https://github.com/rhoopr/kei/issues/202
[#203]: https://github.com/rhoopr/kei/issues/203

## [0.7.5] - 2026-04-13

### Fixed

- **421 recovery retries with exponential backoff** - After both recovery strategies fail (connection pool reset and full re-auth), kei now retries 3 more times with 10s/30s/60s backoff and fresh connection pools on each attempt. Handles transient Apple-side partition routing issues that resolve on their own. ([#199])
- CloudKit error responses (including 421) now have their response body captured and logged at DEBUG level for diagnostics, instead of being silently discarded.

## [0.7.4] - 2026-04-13

### Fixed

- **421 recovery still returned stale partition URL** - Strategy 2 ("full re-auth") called `authenticate()`, which found the persisted session token, validated it (token was fine), and returned the same `ckdatabasews` URL without ever performing SRP. Now deletes the session file before re-authenticating so a fresh SRP login is forced, giving Apple's `/accountLogin` a clean session context to return an updated partition URL. ([#199])

## [0.7.3] - 2026-04-13

### Fixed

- **421 Misdirected Request recovery** - v0.7.2's fix forced full SRP re-auth on every 421, then bailed if Apple returned the same partition URL. Now tries two strategies in order: reset the HTTP connection pool first (no password or 2FA prompt needed), then fall back to full re-auth only if the 421 persists. ([#199], [#201])

### Changed

- Move `AssetItemType`, `AssetVersionSize`, `ChangeReason` from `icloud/photos/types.rs` to `types.rs` (provider-agnostic).
- Extract `build_clients()` to deduplicate HTTP client construction between `Session::build()` and `reset_http_clients()`.
- `acquire_lock()` helper replacing repeated lock patterns in state DB.
- Pre-allocate bulk DB loads with `COUNT(*)` + `with_capacity`.
- `rename_part_to_final()` for handling concurrent download rename races.
- Increase state-write retry from 3 to 6 attempts with exponential backoff.
- `Box<str>` for CloudKit error fields, deferred clone in record filtering.
- Tighten `pub` to `pub(crate)` on internal types.
- Add `// SAFETY:` comments on all unsafe blocks.
- Const assertion guarding shift overflow in retry backoff.

[#201]: https://github.com/rhoopr/kei/pull/201

## [0.7.2] - 2026-04-13

### Fixed

- **421 Misdirected Request recovery** - The recovery path reused the existing session (same HTTP/2 connection pool, cookie jar, and session headers), so Apple returned the same stale partition URL on re-auth. Now tears down the session completely, clears persisted session/cookie files, and creates a fresh session via `auth::authenticate()`. Also adds a same-URL guard to bail early if Apple returns the same partition after clean re-auth. ([#199], [#200])

[#199]: https://github.com/rhoopr/kei/issues/199
[#200]: https://github.com/rhoopr/kei/pull/200

## [0.7.1] - 2026-04-12

### Fixed

- **Session lock held during watch idle sleep** - The exclusive file lock was held for the entire watch cycle including idle sleep, preventing `login get-code` / `login submit-code` from acquiring the lock for 2FA. Lock is now released before sleep and reacquired after. ([#191], [#192])
- **`--library` ignored by `import-existing` and `list albums`** - Users with shared libraries couldn't import or list albums for those libraries. ([#190])
- **Error message referenced deprecated `kei credential set`** - Updated to `kei password set`. ([#190])
- Replace blocking `std::fs::metadata` with `tokio::fs::metadata` in 2FA polling loop.
- Log `touch_last_seen` database errors instead of silently discarding them.

### Added

- `Session::reacquire_lock()` for re-locking after release in watch mode. ([#192])
- `AuthError::LockContention` typed variant, replacing fragile string matching. ([#192])
- `retry_on_lock_contention()` so `login` subcommands wait briefly instead of failing when sync is mid-auth. ([#192])

### Changed

- Return `Option<&str>` from `Session::client_id` instead of `Option<&String>`.
- Remove unnecessary `async` from `run_password` and `run_config_show`.
- Narrow 12 `pub` items to `pub(crate)` for tighter internal visibility.
- Add `const fn` on 10 predicate/constructor functions.
- Extract `TWO_FA_POLL_SECS` and `STALE_PART_FILE_SECS` named constants.
- Apply clippy pedantic/nursery fixes across 30 files (redundant closures, `Self` usage, idiomatic bindings, structured tracing, thiserror on `PartialSyncError`, `let-else`, lazy `or_else`).

[#190]: https://github.com/rhoopr/kei/pull/190
[#191]: https://github.com/rhoopr/kei/issues/191
[#192]: https://github.com/rhoopr/kei/pull/192

## [0.7.0] - 2026-04-11

### Added

- **Subcommand hierarchy** - `login` (get-code, submit-code), `list` (albums, libraries), `password` (set, clear, backend), `reset` (state, sync-token), `config` (show, setup). Cleaner `--help` with grouped commands. ([#170])
- **`config show`** - Dump resolved configuration as TOML with password redacted. ([#117])
- **`reset sync-token`** - Clear stored sync tokens so the next sync does a full enumeration. ([#168])
- **`KEI_*` environment variables** - Every CLI flag has an env var (`KEI_DIRECTORY`, `KEI_DATA_DIR`, `KEI_SIZE`, etc.). Useful for Docker. ([#118])
- **`--data-dir`** - Global flag replacing `--cookie-directory` for session/state/credential storage.
- **`sync --retry-failed`** - Flag on sync replacing the `retry-failed` subcommand.
- **`--live-photo-mode`** - Control live photo handling: `both` (default), `image-only`, `video-only`, `skip`. Replaces `--skip-live-photos`.
- **`--exclude-album`** - Exclude specific albums from sync. Multi-value, comma-separated. [env: `KEI_EXCLUDE_ALBUM`]
- **`--filename-exclude`** - Exclude files matching glob patterns (e.g., `*.AAE`, `Screenshot*`). Case-insensitive, multi-value. [env: `KEI_FILENAME_EXCLUDE`]
- **`{album}` token in `--folder-structure`** - Organize downloads by album name (e.g., `{album}/%Y/%m`).
- **Full strftime support in `--folder-structure`** - All standard strftime specifiers now work (`%B`, `%A`, `%j`, etc.), not just the six previously supported.
- **Auto-config on first run** - When no config file exists, kei creates a minimal `~/.config/kei/config.toml` from CLI arguments. Opt out with `KEI_NO_AUTO_CONFIG=1`.

### Fixed

- **421 Misdirected Request recovery** - When Apple migrates an account to a different CloudKit partition, the cached service URL stops working (HTTP 421). kei now performs a full SRP re-authentication to obtain fresh service URLs, recovering automatically. Previously, recovery attempted token validation which returned the same stale URLs. ([#175], [#177])

### Changed

- **`--username`, `--domain` are now global** - Accepted on all subcommands, not just sync.
- **Docker CMD** - Uses `--data-dir` instead of `--cookie-directory`.
- **`password` replaces `credential`** - `kei password set|clear|backend`. Old `credential` subcommand still works as hidden alias.
- **Folder structure token expansion** uses `chrono::strftime` instead of manual parsing. Behavior is unchanged for existing templates.
- **Filename exclude patterns** are compiled once at config build time for performance.

### Deprecated

- `--cookie-directory` (use `--data-dir`)
- `--auth-only` (use `kei login`)
- `--list-albums` / `--list-libraries` (use `kei list albums` / `kei list libraries`)
- `--reset-sync-token` flag on sync (use `kei reset sync-token`)
- `--skip-live-photos` (use `--live-photo-mode skip`)
- Top-level `get-code`, `submit-code`, `credential`, `retry-failed`, `reset-state`, `reset-sync-token`, `setup` subcommands (use new grouped equivalents)

All deprecated syntax continues to work and prints a one-line warning to stderr.

[#117]: https://github.com/rhoopr/kei/issues/117
[#118]: https://github.com/rhoopr/kei/issues/118
[#168]: https://github.com/rhoopr/kei/issues/168
[#170]: https://github.com/rhoopr/kei/pull/170
[#175]: https://github.com/rhoopr/kei/issues/175
[#177]: https://github.com/rhoopr/kei/pull/177

## [0.6.2] - 2026-04-08

### Fixed

- **Live photo MOV download failures** - Content validation no longer rejects live photo MOV files served in classic QuickTime format (without `ftyp` box). Magic byte mismatches are now logged as warnings instead of errors. HTML error pages from Apple's CDN remain a hard error. ([#166])

### Changed

- **Credential key file renamed** - The encrypted credential key file was renamed from `.credential-key` to `.session-state`. Current releases use `.kei-state` and no longer auto-migrate `.credential-key`; rename it to `.kei-state` manually if you're upgrading from that old file name.

[#166]: https://github.com/rhoopr/kei/issues/166

## [0.6.1] - 2026-04-08

### Fixed

- **Apple iOS 26.4 2FA push change** - Apple changed the 2FA push mechanism around iOS 26.4. The old `bridge/step/0` endpoint no longer reliably delivers codes to trusted devices. Switched to PUT `/verify/trusteddevice/securitycode`, which works on both old and new iOS versions. ([#164])
- **Docker first-run crash loop** - When no password was configured and stdin wasn't a terminal (Docker, cron), kei exited with the cryptic "Password provider returned no data". Now shows an actionable error listing all password options. ([#163])

### Added

- **2FA retry loop** - Interactive 2FA prompt now allows up to 3 wrong code attempts instead of exiting on the first failure. Press Enter without a code to request a new push notification.
- **2FA code normalization** - Codes with spaces or dashes ("123 456", "123-456") are accepted in both the interactive prompt and `submit-code` CLI arg.

[#163]: https://github.com/rhoopr/kei/issues/163
[#164]: https://github.com/rhoopr/kei/issues/164

## [0.6.0] - 2026-04-06

### Added

- **Credential management** - New `credential` subcommand with `set`, `clear`, and `backend` actions. Passwords are stored in the OS keyring (macOS Keychain, Linux Secret Service, Windows Credential Manager) when available, with an AES-256-GCM encrypted file fallback for headless environments like Docker.
- **`--password-file`** - Read password from a file on each auth attempt. Supports Docker secrets (`/run/secrets/icloud_password`). Trailing newline is stripped. Conflicts with `--password`.
- **`--password-command`** - Execute a shell command to obtain the password on each auth attempt. Supports external secret managers like 1Password, Vault, and pass. Example: `--password-command "op read 'op://vault/icloud/password'"`. Conflicts with `--password` and `--password-file`.
- **`--save-password`** - After successful auth, persist the password to the credential store. On subsequent runs (including watch mode re-auth), the stored password is used automatically.
- **Adjusted video downloads** - `--size adjusted` and `--live-photo-size adjusted` download Apple's edited versions of videos and live photo MOVs. Falls back to original when no adjusted version exists (unless `--force-size` is set). ([#93])
- **Docker HEALTHCHECK** - The container now writes a `health.json` file to `/config` with `last_sync_at`, `last_success_at`, `consecutive_failures`, and `last_error`. The Dockerfile includes a HEALTHCHECK that marks the container unhealthy after 5 consecutive failures or 2 hours without a sync.
- **Hard shutdown timeout** - 30 seconds after the first shutdown signal (Ctrl+C, SIGTERM, SIGHUP), in-flight downloads are cancelled and the process exits. A second signal still force-exits immediately.
- **Low disk space warning** - Logs a warning before downloads if the target filesystem has less than 1 GiB free.
- **Structured exit codes** - `0` success, `1` failure, `2` partial sync (some downloads failed), `3` auth failure. Useful for scripting and monitoring.
- **HTTP status validation on CloudKit API responses** - Catches non-2xx responses that were previously ignored.
- **Config hash includes filter fields** - Changing `--skip-videos`, `--skip-photos`, `--recent`, date ranges, or album filters now automatically clears stored sync tokens, forcing a full re-scan so the filter change takes effect.
- **Password security** - Passwords use `SecretString` (auto-zeroized on drop, redacted from `Debug`/`Display`). The `ICLOUD_PASSWORD` environment variable is cleared from the process after reading.

### Changed

- **`--watch-with-interval` minimum raised to 60 seconds.** Values below 60 are rejected. Previously accepted down to 1 second. ([#125])
- **`--max-retries` capped at 100.** Previously unbounded.
- **`--retry-delay` range restricted to 1-3600 seconds.** Previously unbounded.
- **Mutually exclusive flags enforced** - `--auth-only` now conflicts with `--watch-with-interval`, `--list-albums`, and `--list-libraries`. `--list-albums` and `--list-libraries` conflict with `--watch-with-interval`.
- **Empty `--username` and `--password` rejected at parse time.** Passing `--password ""` is now an error instead of silently proceeding with an empty string.
- **`submit-code` validates 6-digit format.** Non-numeric or wrong-length codes are rejected before any network call.
- **Invalid filename characters replaced with `_`** instead of silently removed. `photo:/name` becomes `photo__name` rather than `photoname`. Matches Python icloudpd behavior. ([#139])
- **Cookie and session files written atomically** (write to temp, then rename). Prevents corruption if the process is killed mid-write.
- **State flushed to SQLite after each download** instead of at the end. Eliminates a crash window where completed downloads weren't recorded.
- **EXIF writes applied to `.kei-tmp` file** before renaming to the final path. EXIF failures no longer leave a file in the download directory with incorrect metadata.
- **Content validated before rename** - SHA256 checksum and size are verified while the file is still `.kei-tmp`. Failed verification doesn't pollute the download directory.
- **`verify` streams results** through paginated queries instead of loading all records into memory.
- **`docker-compose.yml` updated** with credential options (encrypted store, Docker secrets, password-command) and commented examples. Default `ICLOUD_PASSWORD` env var removed in favor of more secure alternatives.
- **Docker `stop_grace_period` set to 30 seconds** to allow in-flight downloads to finish before SIGKILL.
- Config files containing a password now warn if group/world-readable.
- Shared immutable data (`zone_id`, CloudKit params) uses `Arc<str>` / `Arc<Value>` to reduce cloning.
- Blocking filesystem I/O (stat calls, directory cache) moved off tokio worker threads.
- Schema migrations wrapped in SAVEPOINTs to prevent partial application on failure.
- Four separate COUNT queries in `get_summary` consolidated into a single table scan.
- Added `secrecy`, `keyring`, `aes-gcm`, `libc`, `bytes`, `http` dependencies. Added `wiremock` and `tracing-test` dev dependencies. Removed unused `uuid` v1 feature.

### Fixed

- **Pagination terminated on zero masters instead of zero records**, causing premature stop when a page contained only companion assets (like MOV files without their parent photo). ([#140])
- **Apple auth endpoints returning HTTP 200 with error payloads went undetected.** Auth errors embedded in successful HTTP responses are now parsed and surfaced. ([#140])
- **`--folder-structure` accepted path traversal sequences** like `../../etc`. Traversal components are now stripped. ([#126])
- **Non-existent `--cookie-directory` silently ignored until deep in auth setup.** The directory is now validated (and created if possible) at config build time. ([#126])
- **Long usernames caused OS "file name too long" errors** when creating lock/session/DB files. Usernames longer than 64 characters are now truncated with an FNV hash suffix. ([#126])
- **Filenames exceeding 255-byte filesystem limit** caused write failures. Long filenames are now truncated while preserving the extension.
- **Filename truncation with oversized extensions** dropped the extension entirely instead of truncating the stem.
- **Multi-byte UTF-8 in auth response body preview** could panic when truncated mid-character.
- **SRP PBKDF2 iteration count unbounded** - a malicious server response could request billions of iterations, hanging the client. Now capped.
- **Sync token not preserved on `changes_stream` error**, forcing a full library re-enumeration on the next run instead of resuming from the last good token.
- **`DeltaRecordBuffer` not flushed on `changes_stream` error**, losing already-buffered records.
- **Failed state DB writes silently dropped.** Now retried up to 3 times before reporting failure.
- **Spawned-task panics silently dropped.** Panics in download and enumeration tasks are now propagated to the parent.
- **Legacy cookie parser didn't recover from corruption.** Corrupt cookie files are now detected and the session re-authenticates.
- **Retry attempt counter could overflow** on pathological retry counts. Uses saturating arithmetic.
- **`--set-exif-datetime` silently failed on every JPEG** because `little_exif` determines file type from the extension, and the `.kei-tmp` temp file extension was unrecognized. Switched to in-memory EXIF writing with explicit JPEG type.
- **Post-download checksum verification warned on 100% of files.** Apple's `fileChecksum` is an MMCS compound signature, not a content hash - the comparison could never succeed. Removed in favor of size and content-type validation.
- **Config hash changed on every run with relative date intervals** (e.g., `--skip-created-before 20d`). The resolved timestamp included seconds, producing different hashes seconds apart. Now truncated to day precision.
- **Changing `--recent` forced full library re-enumeration.** The incremental path already applies the recent cap post-fetch, so sync token invalidation was unnecessary. `--recent` is now excluded from the enumeration config hash.
- **`--dry-run` and `--only-print-filenames` could be combined with `--watch-with-interval`**, creating an infinite no-op loop. Now rejected as conflicts.
- **`--recent 0` accepted on CLI and in TOML**, producing a no-op sync. Now requires >= 1.
- **TOML config allowed `password` + `password_file` simultaneously** without error. CLI enforced mutual exclusivity but TOML did not. Now validated at config build time.
- **Apple HTTP 503 errors dumped raw HTML** into error messages. Server errors now show a clean status message; client errors (4xx) are distinguished with different guidance.
- **Docker HEALTHCHECK failed on fresh containers** because `date -d "null"` is invalid when `last_sync_at` is null before the first sync. Staleness check is now skipped when no sync has occurred.
- **Docker HEALTHCHECK `start-period` increased from 10 to 15 minutes** to accommodate first-sync enumeration of large libraries.
- **`import-existing --no-progress-bar` suppressed the final summary**, leaving Docker users with zero output. Summary now always prints.

[#93]: https://github.com/rhoopr/kei/issues/93
[#125]: https://github.com/rhoopr/kei/issues/125
[#126]: https://github.com/rhoopr/kei/issues/126
[#139]: https://github.com/rhoopr/kei/issues/139
[#140]: https://github.com/rhoopr/kei/issues/140

---

## [0.5.3] - 2026-04-03

### Added

- **`get-code` subcommand** - Triggers Apple to send a 2FA code to your trusted devices. In Docker, run `docker exec kei kei get-code` when you're ready to receive a code, then `docker exec kei kei submit-code <CODE>` to submit it.

### Fixed

- **Docker 2FA flow reworked** - v0.5.2 never triggered the push notification in headless mode, so users were told to submit a code that was never sent. The container now detects 2FA, logs what to do, and waits. `get-code` and `submit-code` are separate manual steps - no surprise notifications from unattended restarts. `submit-code` no longer fires a new push notification, which was invalidating the code being submitted. ([#153])
- **False wakeups during 2FA wait** - `get-code` writes to the session file during SRP auth, which woke the waiting container before the session was actually trusted. The wait loop now retries on `TwoFactorRequired` instead of exiting.
- **Lock contention with `submit-code`** - If `submit-code` was still running when the container woke up, the lock error crashed the process. The retry now backs off and retries up to 3 times.
- **Push notification errors swallowed** - `get-code` now reports when Apple's bridge endpoint rejects the push request instead of telling you a code was sent.

[#153]: https://github.com/rhoopr/kei/pull/153

---

## [0.5.2] - 2026-04-02

### Fixed

- **Docker restart loop during 2FA** - v0.5.1's push notification bridge call fired before checking whether a code could be collected, causing repeated Apple API hits in a non-TTY restart loop until `securityCodeLocked`. kei now bails before the bridge call in headless mode and stays running while waiting for `submit-code` instead of exiting. ([#152])

[#152]: https://github.com/rhoopr/kei/pull/152

---

## [0.5.1] - 2026-04-02

### Added

- **Push notification to trusted devices during 2FA** — Apple requires a POST to `/auth/bridge/step/0` to initiate push notifications for 2FA codes. Without this, some accounts only receive a "website login" email instead of a code on their trusted devices. ([#151])

[#151]: https://github.com/rhoopr/kei/pull/151

---

## [0.5.0] - 2026-04-01

### Changed
- **Renamed project from icloudpd-rs to kei.** Binary, crate, Docker image, Homebrew formula, and default paths have all changed. See migration guide.
- Default cookie directory: `~/.icloudpd-rs` → `~/.config/kei/cookies`
- Default config path: `~/.config/icloudpd-rs/config.toml` → `~/.config/kei/config.toml`
- Default temp suffix: `.icloudpd-tmp` → `.kei-tmp`
- Notification env vars: `ICLOUDPD_EVENT` → `KEI_EVENT`, `ICLOUDPD_MESSAGE` → `KEI_MESSAGE`, `ICLOUDPD_USERNAME` → `KEI_ICLOUD_USERNAME`
- Docker image: `ghcr.io/rhoopr/icloudpd-rs` → `ghcr.io/rhoopr/kei`
- Auto-migration: existing `~/.icloudpd-rs/` and `~/.config/icloudpd-rs/` data is automatically copied to new paths on first run.

---

## [0.4.2] - 2026-03-30

### Fixed

- **"Photo library not finished indexing" blocking all operations** - The `CheckIndexingState` gate has been downgraded from a fatal error to a warning. The iCloud API serves photos normally regardless of this field, but stale or freshly-created sessions often return a non-`FINISHED` state, permanently blocking downloads, album listings, and all other photo operations. Users now see a log warning and proceed as normal ([#144])

[#144]: https://github.com/rhoopr/icloudpd-rs/issues/144

---

## [0.4.1] - 2026-03-28

### Added

- **`--only-print-filenames` flag** - Prints the paths of files that would be downloaded, one per line to stdout, without actually downloading them. Progress bar is suppressed. Respects state DB filtering so only undownloaded files are listed. Doesn't advance the sync token - safe to run before a real sync ([#17])
- **`--version` flag** - Standard `-V` / `--version` support ([#127])
- **`--no-progress-bar` for `import-existing`** - Suppresses all progress output (header, periodic counter, summary), matching the behavior of `sync` and `retry-failed` ([#127])

### Fixed

- **Progress bar overshoot with companion files** - Live photos produce two download tasks (image + MOV), but the progress bar total is the photo count. The bar now increments once per photo in the producer instead of once per task in the consumer, so it no longer shows "53/50" ([#47])
- **Confusing cookiejar warning on first run** - Changed the cookiejar existence check from `.exists()` to `.is_file()`, preventing the misleading "Failed to read cookiejar: Is a directory" warning when the cookie path isn't a regular file ([#127])

### Changed

- Updated `aws-lc-sys` to 0.39.1 and `rustls-webpki` to 0.103.10 (RUSTSEC-2026-0044, RUSTSEC-2026-0048, RUSTSEC-2026-0049)
- Bumped `rand` 0.9→0.10, `rusqlite` 0.38→0.39, `sd-notify` 0.4→0.5, `toml` 0.8→1.0, `clap` 4.5→4.6
- Narrowed `tokio` features from `"full"` to minimal set; removed unused direct `time` dependency

[#17]: https://github.com/rhoopr/icloudpd-rs/issues/17
[#47]: https://github.com/rhoopr/icloudpd-rs/issues/47
[#127]: https://github.com/rhoopr/icloudpd-rs/issues/127

---

## [0.4.0] - 2026-03-11

### Added

- **Incremental sync via CloudKit syncToken** - After the first full sync, subsequent runs use Apple's `changes/database` and `changes/zone` APIs to fetch only new/changed/deleted photos instead of re-enumerating the entire library. A no-change cycle completes in 1-2 API calls (~75 fewer than a full scan). Tokens are persisted per-zone in the state DB's metadata table and chained across paginated responses for crash-safe resume. Falls back to full enumeration automatically if a token expires or the server rejects it ([#131])
- **`--library all`** - Downloads from all available libraries (personal + shared) in a single run instead of requiring separate `--library` invocations per zone. Each library syncs with its own per-zone sync token. `--list-albums --library all` shows albums grouped by library ([#98])
- **`--no-incremental` flag** - Forces a full library enumeration even when a stored sync token exists. Available on `sync` and `retry-failed` ([#131])
- **`--reset-sync-token` flag** - Clears stored sync tokens before syncing. Useful for recovery if incremental sync gets into a bad state ([#131])
- **Early state DB skip** - During re-syncs, assets already confirmed in the state DB skip path resolution and filesystem checks entirely. Uses a config hash to detect when download settings change (invalidating trust). Eliminates ~16k path resolutions per cycle for a 16k-photo library with only a handful of new photos. Adds metadata table (schema v2 migration) ([#129])

### Fixed

- **SharedSync zone queried for unsupported album types** - Smart folder and user album queries were sent to SharedSync zones, which don't support them. These queries are now skipped for shared libraries ([#98])
- **`retry-failed` downloading entire library** - `retry-failed` now only retries assets already known to the state DB, skipping new iCloud assets that appear between runs ([#129])
- **SHA-1 checksum support** - Apple's 20-byte (raw SHA-1) and 21-byte (0x01 prefix + SHA-1) checksum formats are now handled in both downloads and verify ([#129])
- **Session cookie persistence** - All cookies from the jar (including those set by redirect responses) are now persisted, so sessions survive process restarts ([#129])
- **Docker lock contention UX** - Improved error message when the lock file is held by another instance, with Docker-specific troubleshooting guidance ([#129])
- **Large async futures** - Heap-allocate 256 KiB resume buffer and `Box::pin` deep async chains to prevent ~263 KiB stack futures per concurrent download ([#129])
- **Write lock timeout** - 30s timeout on session validation prevents a hung HTTP request from starving download tasks ([#129])
- **Schema migration logic** - `migrate_to_version` now uses a proper `match` on version instead of always applying SCHEMA_V1, which would have broken on future migrations ([#129])

### Changed

- Boxed large error enum variants (`reqwest::Error`, `io::Error`) in `DownloadError`, `AuthError`, `ICloudError` to reduce stack size ~75% with compile-time size guards ([#131])
- Converted ~70 tracing calls across 13 files from string interpolation to structured fields ([#131])
- Fused incremental sync event filtering into a single pass, removing intermediate `Vec` and two redundant iterations ([#131])
- Replaced bare `as` numeric casts with `try_from().unwrap_or()` in SQLite layer to prevent silent overflow ([#131])
- Increased auth throttle to 8s to avoid Apple SRP rate limiting during rapid re-auth
- Updated quinn-proto to 0.11.14 (RUSTSEC-2026-0037 fix) ([#131])
- Inline format args across 10 files (~40 instances) ([#129])
- Narrowed `pub` to `pub(crate)` for 14 functions and 6 structs ([#129])
- Capped mpsc channel buffer at 500, removed intermediate `.collect()` before `select_all` ([#129])
- Removed needless raw string hashes in SQL literals ([#129])
- Merged identical match arms, used `let...else` and `is_some_and` where applicable ([#129])
- Derived `PartialEq` on `CookieEntry`, flattened nested `if let`, simplified match arms ([#129])
- Replaced redundant `.to_string().into_boxed_str()` with `.clone()` / `.into()` ([#129])

[#98]: https://github.com/rhoopr/icloudpd-rs/issues/98
[#131]: https://github.com/rhoopr/icloudpd-rs/pull/131
[#129]: https://github.com/rhoopr/icloudpd-rs/pull/129

---

## [0.3.0] - 2026-03-07

### Added

#### Configuration

- **TOML config file ([#51])** - Settings can now live in a `config.toml` file instead of (or alongside) CLI flags. Loads from `~/.config/icloudpd-rs/config.toml` by default, or a custom path via `--config`. Grouped into sections: `[auth]`, `[download]`, `[filters]`, `[photos]`, `[watch]`, `[notifications]`. Layered resolution: CLI flags override TOML values, which override built-in defaults. The config file is optional - CLI flags still work exactly as before.

[#51]: https://github.com/rhoopr/icloudpd-rs/issues/51

#### Distribution

- **Docker image ([#40])** - Multi-arch images (amd64/arm64) published to `ghcr.io/rhoopr/icloudpd-rs`. Multi-stage build with `debian:bookworm-slim` runtime (includes `bash` and `curl` for notification scripts). Uses `/config` and `/photos` volumes. Supports `ICLOUD_USERNAME`, `ICLOUD_PASSWORD`, and `TZ` environment variables. Includes `docker-compose.yml` example.

[#40]: https://github.com/rhoopr/icloudpd-rs/issues/40

#### Authentication

- **Headless MFA ([#36])** - New `submit-code` subcommand for non-interactive 2FA. Run `icloudpd-rs submit-code 123456` (or `docker exec icloudpd-rs icloudpd-rs submit-code 123456`) to submit a code from outside the running process. In headless mode (non-interactive stdin), the sync returns a `TwoFactorRequired` status and fires a notification instead of blocking on a prompt.

[#36]: https://github.com/rhoopr/icloudpd-rs/issues/36

#### Notifications

- **Notification scripts ([#32])** - `--notification-script <path>` (or `[notifications] script` in TOML) runs a script on sync events. The script receives `ICLOUDPD_EVENT`, `ICLOUDPD_MESSAGE`, and `ICLOUDPD_USERNAME` as environment variables. Events: `2fa_required`, `sync_complete`, `sync_failed`, `session_expired`. Fire-and-forget execution with a 30-second timeout.

[#32]: https://github.com/rhoopr/icloudpd-rs/issues/32

---

## [0.2.1] - 2026-02-23

### Fixed

- **Parallel photo enumeration** - Library enumeration now runs across multiple parallel API fetchers (2x `--threads-num`), reducing scan time from ~10 minutes to ~30 seconds for a 16k-item library. Previously, pages were fetched sequentially at ~3-4s each ([#114])

[#114]: https://github.com/rhoopr/icloudpd-rs/pull/114

---

## [0.2.0] - 2026-02-09

### Added

- **Watch mode album refresh** - Albums are now re-resolved each watch cycle, so newly created iCloud albums are discovered without restarting the daemon ([#23])
- **`--notify-systemd` flag** - Sends sd_notify messages (`READY`, `STOPPING`, `STATUS`, `WATCHDOG`) for systemd service integration. Linux-only; no-op on other platforms ([#23])
- **`--pid-file` flag** - Writes the process PID to a file on startup and removes it on exit, for service managers and monitoring ([#23])
- **Watch mode error tolerance** - `PartialFailure` outcomes in watch mode now log a warning and continue to the next cycle instead of exiting, since transient failures are expected in long-running sessions ([#23])

[#23]: https://github.com/rhoopr/icloudpd-rs/issues/23

### Fixed

- **Epoch date fallback warnings** - `asset_date()`, `added_date()`, and file mtime now log warnings when falling back to the Unix epoch or clamping negative timestamps, making silent data loss visible
- **EXIF failure tracking** - Download summary now reports EXIF stamping failures separately (e.g., `10 downloaded (2 EXIF failures), 0 failed`) instead of only logging per-file warnings
- **Path traversal protection** - Album names from iCloud are sanitized to prevent directory traversal (`../`), Windows reserved names (`CON`, `NUL`, etc.), and leading dot attacks
- **Unknown checksum format warning** - Checksums with unrecognized formats (not 32 or 33 bytes) now log a warning instead of silently passing verification
- **Resume restart logging** - When a server ignores an HTTP Range header and returns 200 instead of 206, the restart is now logged at info level
- **Password redaction in logs** - Passwords provided via `--password` or `ICLOUD_PASSWORD` are redacted from all tracing output, replacing occurrences with `********`
- **AM/PM filename matching** - Files with whitespace variants before AM/PM (regular space, narrow no-break space U+202F, or no space) are now recognized as the same file, preventing duplicate downloads of macOS screenshots across locale configurations
- **WEBP file type recognition** - WEBP images (`org.webmproject.webp`) are now correctly classified as images instead of defaulting to movie, preventing `--skip-videos` from incorrectly excluding WEBP photos ([#90])
- **Large video download integrity** - Downloads now verify content-length against bytes received before checksum comparison, catching CDN truncation (e.g. Apple silently cutting off videos at ~1 GB) earlier and triggering automatic retry ([#91])
- **CAS Op-Lock / TRY_AGAIN_LATER retry** - CloudKit server errors (`TRY_AGAIN_LATER`, `CAS_OP_LOCK`, `RETRY_LATER`, `THROTTLED`) embedded in JSON responses are now detected and automatically retried with exponential backoff, preventing silent page loss during photo enumeration ([#94])
- **Configurable temp file suffix** - Partial downloads now use `.icloudpd-tmp` by default instead of `.part`, avoiding conflicts with Nextcloud/WebDAV sync clients that reject `.part` files. Configurable via `--temp-suffix` ([#92])
- **Live photo dedup suffix consistency** - When two live photos share the same base filename and size-based deduplication adds a suffix to the HEIC, the MOV companion now derives from the deduped HEIC name, keeping the pair visually matched on disk ([#102])
- **ADP detection and error handling** - Users with Advanced Data Protection (ADP) enabled now receive a clear, actionable error message explaining the incompatibility and how to resolve it, instead of a generic API failure. Detects `ZONE_NOT_FOUND`, `AUTHENTICATION_FAILED`, `ACCESS_DENIED`, and "private db access disabled" responses from CloudKit ([#99])

[#90]: https://github.com/rhoopr/icloudpd-rs/issues/90
[#91]: https://github.com/rhoopr/icloudpd-rs/issues/91
[#92]: https://github.com/rhoopr/icloudpd-rs/issues/92
[#94]: https://github.com/rhoopr/icloudpd-rs/issues/94
[#99]: https://github.com/rhoopr/icloudpd-rs/issues/99
[#102]: https://github.com/rhoopr/icloudpd-rs/issues/102

---

## [0.1.0] - 2026-02-08

Initial release. A ground-up Rust rewrite of [icloud-photos-downloader](https://github.com/icloud-photos-downloader/icloud_photos_downloader) with full photo/video download capabilities and SQLite state tracking.

### Added

#### State Management (New in Rust)

- **SQLite state database** tracks every asset's status (`pending`, `downloaded`, `failed`) with checksums, paths, and error messages
- **Skip-by-database** - subsequent syncs skip already-downloaded assets without filesystem checks
- **Automatic re-download** - if database says downloaded but file is missing, re-downloads automatically
- **Sync run history** - records start time, completion, and statistics for each run

#### CLI Subcommands (New in Rust)

| Command | Purpose |
|---------|---------|
| `sync` | Download photos from iCloud (default) |
| `status` | Show sync status and database summary |
| `retry-failed` | Reset failed downloads to pending and re-sync |
| `reset-state` | Delete the state database and start fresh |
| `import-existing` | Import existing local files into the state database |
| `verify` | Verify downloaded files exist and optionally check checksums |

#### Authentication

- SRP-6a with Apple's custom protocol variants (automatic `s2k`/`s2k_fo` negotiation)
- Two-factor authentication via trusted device codes
- Session persistence with cookie management
- Interactive secure password prompt (or `ICLOUD_PASSWORD` environment variable)
- Automatic SRP repair flow on HTTP 412 responses
- Domain redirect detection for region-specific endpoints (`.cn`)

#### Downloads

- Streaming pipeline with configurable concurrency (`--threads-num`, default: 10)
- Resumable `.part` files via HTTP Range; existing bytes hashed on resume for full SHA256 verification
- Exponential backoff with jitter and transient/permanent error classification
- Progress bar with download tracking (auto-hidden in non-TTY)
- Live photo MOV collision detection with asset ID suffix fallback
- File collision deduplication via `--file-match-policy`
- Two-phase cleanup pass re-fetches expired CDN URLs before final retry
- Deterministic `.part` filenames derived from checksum (base32, filesystem-safe)

#### Content & Organization

- Photo, video, and live photo MOV downloads with size variants
- Shared and private library selection (`--library`) with zone discovery (`--list-libraries`)
- Force exact size variant or skip (`--force-size`)
- RAW file alignment (`--align-raw`: as-is, original, alternative)
- Live photo MOV filename policies (`--live-photo-mov-filename-policy`: suffix, original)
- Independent live photo video size (`--live-photo-size`)
- Content filtering by media type, date range, album, and recency
- Smart album support (favorites, bursts, time-lapse, slo-mo, videos)
- Date-based folder structures (`--folder-structure %Y/%m/%d`)
- EXIF date tag read/write (`--set-exif-datetime`)
- Filename sanitization with Unicode control (`--keep-unicode-in-filenames`)
- Both plain-text and base64-encoded CloudKit filenames supported
- Fingerprint-based fallback filenames when CloudKit filename is absent

#### Operations

- Dry-run mode (`--dry-run`)
- Auth-only mode (`--auth-only`)
- List albums (`--list-albums`) and libraries (`--list-libraries`)
- Watch mode with configurable intervals (`--watch-with-interval`)
- Mid-sync session recovery (up to 3 re-auth attempts)
- Graceful shutdown (first signal finishes in-flight, second force-exits)
- Library indexing readiness check before querying
- Log level control (`--log-level`: debug, info, warn, error)
- Domain selection (`--domain`: com, cn)
- Custom cookie/session directory (`--cookie-directory`)

### Changed (vs Python icloudpd)

These are intentional improvements over the Python implementation:

| Area | Python Behavior | Rust Behavior |
|------|-----------------|---------------|
| **Concurrency** | Sequential downloads (`--threads-num` deprecated) | True parallel downloads (default: 10) |
| **State** | No persistence; re-scans filesystem every run | SQLite tracks state; near-instant subsequent syncs |
| **Startup** | Queries album counts before downloading | Downloads begin as first API page returns |
| **Resumable** | Resumes `.part` files but no checksum verification | Resumes `.part` files with SHA256 verification of full file |
| **Retry control** | Hardcoded `MAX_RETRIES = 0` (no retries) | Configurable `--max-retries` and `--retry-delay` |
| **Session safety** | No file locks; concurrent instances can corrupt | Lock files prevent concurrent corruption |
| **Cookie security** | Default file permissions | Owner-only permissions (`0600`) on Unix |
| **Expired cookies** | Loads with `ignore_expires=True` | Prunes expired cookies on load |
| **CDN expiry** | Failed downloads stay failed | Cleanup pass re-fetches URLs before retry |
| **Mid-sync auth** | Re-authenticates but doesn't retry download | Re-authenticates and retries (up to 3 times) |
| **Recent filter** | Counts albums first, then `islice` to N | Stops fetching from API after N photos |
| **API errors** | Retry loop exists but `MAX_RETRIES = 0` | Automatic retry with jitter on 5xx/429 |
| **Album fetch** | Sequential (`for album in albums`) | Concurrent (bounded by `--threads-num`) |
| **Error handling** | No error classification | Classifies transient vs permanent errors |
| **Cookie format** | LWPCookieJar format | JSON format (not compatible with Python's LWP cookies - re-auth required) |
| **Folder syntax** | Python datetime format (`{:%Y/%m/%d}`) | Both `{:%Y}` and `%Y` strftime accepted |

### Not Implemented (Planned)

The following Python icloudpd features are not yet available. Links go to tracking issues:

#### Coming in v0.5

- [#28](https://github.com/rhoopr/icloudpd-rs/issues/28) - **Auto-delete** (detect iCloud deletions, optionally remove local copies)
- [#29](https://github.com/rhoopr/icloudpd-rs/issues/29) - **Delete after download** (`--delete-after-download`)

#### Authentication & Security
- [#21](https://github.com/rhoopr/icloudpd-rs/issues/21) - SMS-based 2FA (trusted device only currently)
- [#22](https://github.com/rhoopr/icloudpd-rs/issues/22) - OS keyring integration for password storage

#### Content & Downloads
- [#19](https://github.com/rhoopr/icloudpd-rs/issues/19) - XMP sidecar export (`--xmp-sidecar`)
- [#14](https://github.com/rhoopr/icloudpd-rs/issues/14) - Multiple size downloads (`--size` accepting multiple values)
- [#52](https://github.com/rhoopr/icloudpd-rs/issues/52) - HEIC to JPEG conversion (`--convert-heic`)

#### iCloud Lifecycle
- [#30](https://github.com/rhoopr/icloudpd-rs/issues/30) - Keep iCloud recent days (`--keep-icloud-recent-days`)

#### Notifications & Monitoring
- [#31](https://github.com/rhoopr/icloudpd-rs/issues/31) - Email/SMTP notifications on 2FA expiration
- [#55](https://github.com/rhoopr/icloudpd-rs/issues/55) - Prometheus metrics export

#### Configuration
- [#33](https://github.com/rhoopr/icloudpd-rs/issues/33) - Multi-account support

### Removed (vs Python icloudpd)

- `--until-found` - Replaced by SQLite state tracking; the database knows what's already downloaded
- `--smtp-*` flags - Email notifications not yet implemented ([#31](https://github.com/rhoopr/icloudpd-rs/issues/31))

### Known Issues

- [#69](https://github.com/rhoopr/icloudpd-rs/issues/69) - Schema migration logic needs improvement before v2

---

[Unreleased]: https://github.com/rhoopr/kei/compare/v0.23.1...HEAD
[0.23.1]: https://github.com/rhoopr/kei/compare/v0.23.0...v0.23.1
[0.23.0]: https://github.com/rhoopr/kei/compare/v0.22.12...v0.23.0
[0.22.12]: https://github.com/rhoopr/kei/compare/v0.22.11...v0.22.12
[0.22.11]: https://github.com/rhoopr/kei/compare/v0.22.10...v0.22.11
[0.22.10]: https://github.com/rhoopr/kei/compare/v0.22.9...v0.22.10
[0.22.9]: https://github.com/rhoopr/kei/compare/v0.22.8...v0.22.9
[0.22.8]: https://github.com/rhoopr/kei/compare/v0.22.7...v0.22.8
[0.22.7]: https://github.com/rhoopr/kei/compare/v0.22.6...v0.22.7
[0.22.6]: https://github.com/rhoopr/kei/compare/v0.22.5...v0.22.6
[0.22.5]: https://github.com/rhoopr/kei/compare/v0.22.4...v0.22.5
[0.22.4]: https://github.com/rhoopr/kei/compare/v0.22.3...v0.22.4
[0.22.3]: https://github.com/rhoopr/kei/compare/v0.22.2...v0.22.3
[0.22.2]: https://github.com/rhoopr/kei/compare/v0.22.1...v0.22.2
[0.22.1]: https://github.com/rhoopr/kei/compare/v0.22.0...v0.22.1
[0.22.0]: https://github.com/rhoopr/kei/compare/v0.21.8...v0.22.0
[0.21.8]: https://github.com/rhoopr/kei/compare/v0.21.7...v0.21.8
[0.21.7]: https://github.com/rhoopr/kei/compare/v0.21.6...v0.21.7
[0.21.6]: https://github.com/rhoopr/kei/compare/v0.21.5...v0.21.6
[0.21.5]: https://github.com/rhoopr/kei/compare/v0.21.4...v0.21.5
[0.21.4]: https://github.com/rhoopr/kei/compare/v0.21.3...v0.21.4
[0.21.3]: https://github.com/rhoopr/kei/compare/v0.21.2...v0.21.3
[0.21.2]: https://github.com/rhoopr/kei/compare/v0.21.1...v0.21.2
[0.21.1]: https://github.com/rhoopr/kei/compare/v0.21.0...v0.21.1
[0.21.0]: https://github.com/rhoopr/kei/compare/v0.20.4...v0.21.0
[0.20.4]: https://github.com/rhoopr/kei/compare/v0.20.3...v0.20.4
[0.20.3]: https://github.com/rhoopr/kei/compare/v0.20.2...v0.20.3
[0.20.2]: https://github.com/rhoopr/kei/compare/v0.20.1...v0.20.2
[0.20.1]: https://github.com/rhoopr/kei/compare/v0.20.0...v0.20.1
[0.20.0]: https://github.com/rhoopr/kei/compare/v0.14.2...v0.20.0
[0.14.2]: https://github.com/rhoopr/kei/compare/v0.14.1...v0.14.2
[0.14.1]: https://github.com/rhoopr/kei/compare/v0.14.0...v0.14.1
[0.14.0]: https://github.com/rhoopr/kei/compare/v0.13.3...v0.14.0
[0.13.3]: https://github.com/rhoopr/kei/compare/v0.13.2...v0.13.3
[0.13.2]: https://github.com/rhoopr/kei/compare/v0.13.1...v0.13.2
[0.13.1]: https://github.com/rhoopr/kei/compare/v0.13.0...v0.13.1
[0.13.0]: https://github.com/rhoopr/kei/compare/v0.12.2...v0.13.0
[0.12.2]: https://github.com/rhoopr/kei/compare/v0.12.1...v0.12.2
[0.12.1]: https://github.com/rhoopr/kei/compare/v0.12.0...v0.12.1
[0.12.0]: https://github.com/rhoopr/kei/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/rhoopr/kei/compare/v0.10.1...v0.11.0
[0.10.1]: https://github.com/rhoopr/kei/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/rhoopr/kei/compare/v0.9.2...v0.10.0
[0.9.2]: https://github.com/rhoopr/kei/compare/v0.9.1...v0.9.2
[0.9.1]: https://github.com/rhoopr/kei/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/rhoopr/kei/compare/v0.8.2...v0.9.0
[0.8.2]: https://github.com/rhoopr/kei/compare/v0.8.1...v0.8.2
[0.8.1]: https://github.com/rhoopr/kei/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/rhoopr/kei/compare/v0.7.12...v0.8.0
[0.7.12]: https://github.com/rhoopr/kei/compare/v0.7.11...v0.7.12
[0.7.11]: https://github.com/rhoopr/kei/compare/v0.7.10...v0.7.11
[0.7.10]: https://github.com/rhoopr/kei/compare/v0.7.9...v0.7.10
[0.7.9]: https://github.com/rhoopr/kei/compare/v0.7.8...v0.7.9
[0.7.8]: https://github.com/rhoopr/kei/compare/v0.7.7...v0.7.8
[0.7.7]: https://github.com/rhoopr/kei/compare/v0.7.6...v0.7.7
[0.7.6]: https://github.com/rhoopr/kei/compare/v0.7.5...v0.7.6
[0.7.5]: https://github.com/rhoopr/kei/compare/v0.7.4...v0.7.5
[0.7.4]: https://github.com/rhoopr/kei/compare/v0.7.3...v0.7.4
[0.7.3]: https://github.com/rhoopr/kei/compare/v0.7.2...v0.7.3
[0.7.2]: https://github.com/rhoopr/kei/compare/v0.7.1...v0.7.2
[0.7.1]: https://github.com/rhoopr/kei/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/rhoopr/kei/compare/v0.6.2...v0.7.0
[0.6.2]: https://github.com/rhoopr/kei/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/rhoopr/kei/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/rhoopr/kei/compare/v0.5.3...v0.6.0
[0.5.3]: https://github.com/rhoopr/kei/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/rhoopr/kei/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/rhoopr/kei/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/rhoopr/kei/compare/v0.4.2...v0.5.0
[0.4.2]: https://github.com/rhoopr/icloudpd-rs/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/rhoopr/icloudpd-rs/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/rhoopr/icloudpd-rs/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/rhoopr/icloudpd-rs/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/rhoopr/icloudpd-rs/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/rhoopr/icloudpd-rs/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/rhoopr/icloudpd-rs/releases/tag/v0.1.0
