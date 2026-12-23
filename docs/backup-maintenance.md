# Backup maintenance

Keep an independent backup before local repairs. Do not delete conflicting files, temporary siblings or the state database to make a warning go away. Sync never deletes files, and it replaces a file only while the file still holds the bytes kei recorded for it. It never replaces a file it found in place on its own, or a read-only file; see [copies that need you](#copies-that-need-you).

## Choose the operation

| Need | Operation | What can change |
| --- | --- | --- |
| See saved, owed, failed and locally modified copies | `kei status` | Nothing |
| Check every copy's bytes against its recorded SHA-256 | `kei verify --checksums` | Nothing; differences are reported, not repaired |
| List saved copies whose file is missing | `kei reconcile --dry-run` | Nothing |
| List files kei left behind, such as [temporary metadata files](#temporary-metadata-files) | `kei status --leftovers` | Nothing |
| Download missing copies again | `kei reconcile`, then `kei sync` | State only; the next sync downloads them |
| Inspect one changed copy | `kei reconcile --inspect-path /absolute/path` | Nothing; prints its fingerprint |
| Replace that copy | Repeat inspection with `--confirm-damage SHA256:SIZE`, then `kei sync` | That one file, if it still has the inspected bytes |
| Let kei update files sync found in place | `kei import-existing`, then `kei sync` | Those files, while they hold the bytes kei recorded |
| Rewrite metadata for every saved copy | `kei sync --refresh-metadata` | Configured metadata outputs |
| Replace embedded capture timestamps | `kei sync --refresh-metadata --repair-capture-timestamps` | Embedded timestamps, including camera values |
| Move the backup | Move the files, change `[download].directory`, then `kei sync` | Missing copies are downloaded into the new folder |
| Start over in a new, empty folder | Change `[download].directory`, run `kei reconcile`, then `kei sync` | State only; the next sync downloads everything into the new folder |

Opening state with a newer binary can upgrade it, even for `kei status`. Follow the [upgrade checklist](upgrade.md) first.

## Refresh catalogue and configured outputs

Use a separate repair configuration that keeps your existing `data_dir`, credentials and download directory. Select every album and no smart folders: omit `albums` or set it to `["all"]` with no exclusions, and omit `smart_folders` or set it to `["none"]`. Keep `unfiled = true`, and remove `exclude` entries and date bounds: the refresh requires a complete sweep of the selected libraries. This selection covers all visible libraries:

```toml
[filters]
libraries = ["all"]
unfiled = true
exclude = []
```

Then run:

```sh
kei sync --config /path/to/repair.toml --refresh-metadata
```

The refresh forgets what the metadata pass last wrote, so every saved copy is checked against the catalog and rewritten where its configured outputs differ. It does not download media again. Only copies that still hold the bytes kei recorded are written; locally modified copies are left alone and counted. Embedded writes change media bytes and record the new checksum; disable embedded outputs if media bytes must stay unchanged. See [Metadata output](metadata.md).

The refresh runs once even when the configuration sets a watch interval. It rejects `--dry-run`, `--only-print-filenames`, a narrowed selection and `service run`.

### Replace capture timestamps

List `"capture-date"` in `[metadata].embed` in the repair configuration, then authorize replacement explicitly:

```sh
kei sync --config /path/to/repair.toml --refresh-metadata --repair-capture-timestamps
```

This can overwrite camera-supplied timestamps with Apple's capture-local time and its offset. Ordinary metadata writes keep existing timestamps.

## Repair a confirmed damaged copy

Inspect before changing state:

```sh
kei reconcile --inspect-path /photos/Album/photo.jpg
kei reconcile --inspect-path /photos/Album/photo.jpg --confirm-damage SHA256:SIZE
kei sync
```

Replace `SHA256:SIZE` with the fingerprint the first command printed. Confirm only after establishing that this copy is damaged: a changed checksum or a shorter file may be an intentional edit. Confirmation covers that one copy and those bytes. If the file changes again before the next sync, the replacement is refused; inspect it again and confirm the new fingerprint. A copy reported as locally modified can be handed back to kei the same way. If you put back the bytes kei saved instead, for example from a backup, no confirmation is needed: the next sync sees that the file matches and updates it again.

The next sync downloads the current version from iCloud and publishes it over the confirmed bytes. If the download fails, the damaged file stays and the copy stays owed.

`kei verify --checksums` hashes every copy and reports differences without treating them as damage. Ordinary sync hashes a copy only when it needs the copy's bytes, for a new version or a metadata write; a copy that changed is then kept and reported as locally modified. Each sync also hashes the locally modified copies again, and takes back any that hold the bytes kei saved. `--repair-truncated` is retired because file size cannot tell damage from a local edit.

## Copies that need you

`kei status` and the JSON report's `needs_you` count copies kei keeps as they are:

- **Not written by kei; needs you.** A sync found the file already at its planned path with the expected size and adopted it. Name and size can match a different photo or a file you edited, so kei does not replace it with a new iCloud version, give its plain filename to an edit with `edited_as_primary`, or embed metadata into it. Its sidecar is still written. Files adopted by `kei import-existing` are not affected. To hand the files over, run `kei import-existing` with the same configuration: kei may then update the files it adopts and the files an earlier sync adopted in the selected libraries, except copies no longer selected or locally modified, and the next sync downloads any new version kept back. To hand over one copy, inspect it and confirm it with `kei reconcile --inspect-path` and `--confirm-damage`, as above; the confirmation is accepted even while the file holds the bytes kei recorded.
- **Read-only; needs you.** The file has no owner write permission, or the Windows read-only attribute. kei never replaces it or rewrites it in place, even if kei wrote it. Make it writable if kei should update it; the next sync checks it again.

If two photos in iCloud have the same name and size and a file with that name and size is already in the folder, kei cannot tell which photo it is. kei adopts it for neither, leaves the file as it is and downloads both photos under other names, such as `IMG_0001-2048576.JPG`. `kei import-existing` adopts it for neither as well, and the next sync downloads both. The file left alone then duplicates one of the two downloads; kei does not track it, and you can compare and remove it.

A kept copy is not a failure, does not make a cycle unhealthy and does not change the exit code. A copy kept from an iCloud update (a newer version, or an edit that would take over its plain filename with `edited_as_primary`) makes the backup incomplete, with the reason `needs_you`, until you hand it over or make it writable and the next sync saves that version or edit. A copy whose only held change is an embedded metadata write does not: metadata never makes the backup incomplete. Nothing is downloaded for a kept copy until you act, except that a kept file you delete is downloaded again to its path. A copy you hand over is still replaced only while it holds the bytes kei recorded.

A hardlinked copy is replaced like any other copy. The new version is a new file at the path, so other links to the old file keep the old bytes.

## Missing files

`kei reconcile` lists saved, selected copies whose file is missing and owes them again; the next sync downloads them to the same paths. `--dry-run` only lists them. Copies carried over from an earlier release that nothing has taken over yet are listed too; the next sync downloads those as new copies.

After you change `[download].directory`, `kei reconcile` also makes the new folder the download folder, as it is. Files there that differ from the copies kei saved are listed as `DIFFERENT:`. kei keeps them and counts them as locally modified. See [A changed download folder](storage.md#a-changed-download-folder).

## Temporary metadata files

With `[metadata].embed` set, kei writes metadata into a full-size copy of the photo beside it, named like `kei-metadata-<number>-<number>.kei-tmp`, and then swaps it in. Before v0.31 the name began with a dot. Normally the copy is gone when the write finishes. If kei is stopped while it writes that copy, by a crash, a power cut, an out-of-memory kill or `docker kill`, the next sync removes it when it can prove the file is the one kei wrote. If kei stopped right after swapping the new version in, the file holds the photo's previous version, and the next sync removes that too.

kei cannot prove that for a copy it was still writing when it stopped, and it never deletes a file it cannot prove is its own. It keeps the file and logs a warning. `kei status` counts these files as `Temporary files:`, and `kei status --leftovers` lists them. The photo itself is correct and recorded.

These files are safe to delete while kei is not running. Once you delete one, `kei status` stops listing it. A file an earlier release left may not be listed, and is safe to delete the same way. `kei reset leftovers` dismisses the list and leaves the files on disk.

## Photos hidden on a Samba share

Before v0.31, photos kei wrote metadata into with `[metadata].embed` could be marked hidden on a Samba share. The photos are complete, but Windows and other programs may not show them. kei does not change the mark on photos it already saved.

To show them again, clear the mark from Windows, with your own drive letter and folder. This also shows any other file marked hidden there:

```bat
attrib -h "Z:\Photos\*" /s
```

## Move the backup or change its layout

When `[download].directory` changes, the next sync looks for each saved copy in the new folder and downloads again the ones it cannot find. Move the files first; kei does not move or delete anything in the old folder.

If the new folder is missing, empty or holds none of the saved copies, the sync stops instead, so a mistyped path or an unmounted drive does not start a download of the whole library. A file at a saved copy's path counts only when it is the copy kei saved, so another photo folder with the same layout stops the sync too. Nothing changes until you fix the path or set the old folder back. To use the new folder anyway, or to start over in an empty folder on purpose, run `kei reconcile` after changing the setting, then `kei sync`. See [A changed download folder](storage.md#a-changed-download-folder).

Changing `folder_structure`, naming or `edited_as_primary` does not rename existing files. A copy keeps the path it was given, and new copies use the new settings. Copies that stop being selected keep their files.

## Unfinished work and health

A failed download stays owed. It is retried on each of the next three cycles, then after an hour, doubling to at most once a day; a new version from iCloud resets the wait. `kei status --failed` lists them with their last error. Failed downloads make `/healthz` report a problem only when a cycle saved nothing else.

While iCloud reports that a library is still indexing, it is listed and downloaded anyway, but queried smart folders such as Screenshots wait and the library is listed once more from the start after indexing stops. Until that listing finishes, the cycle is reported incomplete. A library whose indexing state iCloud reports as failed or missing is logged with a warning and otherwise synced normally. Merged duplicates and burst frames nobody picked wait until iCloud's index can be read in full, so kei does not save frames the Photos app hides; until then the cycle is reported incomplete. If they wait more than a week, kei logs a warning once a day.

`kei status` says which unfinished copies kei retries on its own (owed and failed) and which need you (locally modified, and copies kept as they are). Its backup record names copies kept until you act while iCloud has a newer version or edit of them. With a metadata output enabled, it also lists metadata writes still owed, which the next sync retries, and writes the writer refused for a file's layout, which kei tries again only after the file, its iCloud values, the settings or kei change. Metadata never makes the backup incomplete. Under the backup record, `Scope:` says whether the selection covers the whole library or only part of it, and why: named albums, album exclusions, `unfiled = false`, selected smart folders, `exclude` entries, a date range, the personal library or a library kei synced before no longer being selected, or a Shared Library that is not selected with the number of its photos the personal library links to. kei cannot tell whether another config backs that library up. kei learns of a Shared Library it never synced only from those links, so an exclusion that matches no library kei knows changes nothing. Owed metadata counts only copies in the selected libraries that the metadata pass visits. Without a config file, `kei status` cannot see the selection and says the scope is unknown.

`kei verify` checks saved, carried-over and locally modified copies. `--checksums` compares each file with the SHA-256 kei recorded when it saved the file, not with iCloud. Locally modified copies are counted on their own line and never fail the check. Copies the selection no longer wants, such as album copies of a photo that left the album or duplicates and burst frames kei no longer saves, are not part of the backup and never fail it either: verify counts them on their own line and lists the files still on disk, which kei keeps and you can remove with their `.xmp` sidecars. The list stops at 200; [`kei manifest`](manifest.md) has every copy, with `selected` false for these. A file that is, or may be, the file of a copy kei keeps (a selected copy in any state, a locally modified copy, or a file waiting to be taken over) is not listed: on most Mac and Windows disks, two paths that differ only by case or Unicode form are one file. Locally modified copies the selection no longer wants are checked with the other locally modified copies and counted on both lines. kei keeps the record of a copy whose file you removed; if the selection wants that copy again, the next sync downloads it again.

When reporting a problem, include `kei --version`, the Docker image ID if you use one, `kei status`, health output and the warnings from one cycle. Redact account details and local paths. Do not upload the state database, session files or raw provider responses.

## Check a run's result

### Exit codes

| Code | Meaning |
| --- | --- |
| 0 | The cycle ran and is healthy. Owed copies, and copies kept until you act, may remain; `backup` in the report says whether the backup is complete. A requested stop in watch mode or `kei service run` also exits 0. |
| 1 | kei could not run the cycle: a config, state or startup problem, a full data folder, a download folder that [looks unmounted or emptied](storage.md#an-unmounted-or-emptied-download-folder), a name in `[filters].albums` that matches no album, or another kei run for the same Apple ID that is still running. |
| 2 | The command line was not valid. |
| 3 | Authentication failed or needs a two-factor code. |
| 4 | Apple refused the account in a way that needs you, such as a locked account. |
| 5 | The cycle ran, but some copies or metadata writes failed, or a library could not be read. Saved progress is kept and the next run continues from it. |
| 6 | iCloud was busy and kei gave up for now: signing in got HTTP 429 or 5xx, iCloud refused kei as busy (HTTP 429 or 503) while it opened your library, or a one-time sync failed only for that reason. Nothing needs you: run kei again later. Saved progress is kept. |
| 130, 143, 129 | A one-shot run was stopped by SIGINT, SIGTERM or SIGHUP (128 plus the signal number). A second signal forces an exit with 130. |

### Report and notifications

With `[report].json` set, each cycle writes the report (schema version 9). `status` is the cycle's outcome: `success`, `partial_failure` or `interrupted`. `backup` is `complete` or `incomplete`. It is complete when the cycle ran to the end, every library finished its listing and is not waiting on iCloud's index, no photo waits for details iCloud has not sent yet, no item iCloud sent was skipped as unreadable, and no copy is owed, failed or kept from an iCloud update. `backup_reasons` lists what is left, each with a count: `owed`, `failed` and `needs_you` count copies, `listing_unfinished` and `indexing` count libraries (`indexing` includes a library whose merged duplicates and burst frames wait for iCloud's index), `waiting` counts photos kei cannot place yet, such as one whose original iCloud has not sent or one whose path is blocked in the download folder, `skipped_records` counts items iCloud sent that kei could not read and has not received in a readable form since, and `interrupted` is 1. `scope` is `whole_library` or `partial`, and `scope_reasons` names each reason, from `named_albums`, `album_exclusions`, `unfiled_off`, `smart_folders`, `excludes`, `date_range`, `library_not_selected` and `unselected_shared_library` (with `photos`). With a metadata output enabled, `metadata` holds `owed` and `refused` counts. A metadata write that failed makes the cycle `partial_failure`, sends `sync_failed` to the notification script and makes a one-time sync exit 5, as a failed download does, every cycle until the write succeeds. A write refused for the file's layout, one waiting for an earlier rewrite's temporary file to be settled, and a copy kept until you act do not. Metadata never makes the backup incomplete. A failed metadata write does not count against `/healthz`; a metadata pass that stopped early does. Two fields share the name `needs_you`. The top-level `needs_you` object counts every [copy kept until you act](#copies-that-need-you), as `not_written_by_kei` and `read_only`, including copies whose only held change is a metadata write. The `backup_reasons` entry `needs_you` counts only kept copies that an iCloud update is waiting for: a newer version, or an edit that would take over the plain filename with `edited_as_primary`. Only those make the backup incomplete. The `Backup status` line in the sync log carries the same `backup`, reasons and scope.

The report is a private file for the person who runs kei, not something to share as-is: `options.download_dir` is your download folder, and `failed_assets` lists up to 200 iCloud photo IDs with their error messages. On Linux and macOS kei creates it readable by its owner only (mode 0600), whatever the umask, and each cycle's report replaces the last one with the same mode. On Windows it gets the folder's default permissions, so keep it in a folder only you can read. For a bug report, use [`kei support-export`](support-export.md) instead, which leaves out names, paths and iCloud IDs.

The notification script receives `KEI_EVENT`, `KEI_MESSAGE` and `KEI_ICLOUD_USERNAME`. After a cycle it also receives `KEI_ASSETS_SEEN`, `KEI_DOWNLOADED`, `KEI_FAILED`, `KEI_BYTES_DOWNLOADED`, `KEI_EXIF_FAILURES`, `KEI_ELAPSED_SECS`, `KEI_INTERRUPTED`, `KEI_BACKUP` (`complete` or `incomplete`) and `KEI_BACKUP_REASONS` (such as `owed=3,failed=1` or `needs_you=1`, empty when complete), and `KEI_REPORT_JSON` when `[report].json` is set.

Prometheus metrics in watch mode count copies in `kei_db_assets_total` and `kei_db_assets_size_bytes` with `status` set to `saved`, `owed`, `failed`, `locally_modified` or `needs_you` (copies kept from a new version until you act).

## Retired maintenance

The v0.30 sync engine does not keep the earlier engine's provider inbox, checkpoints, selection generations, legacy coverage certificates or preservation evidence. These no longer apply:

- `kei reconcile trust-legacy-files plan` and `apply` refuse and point to `kei sync`. Trust records from earlier releases were not carried over by the upgrade.
- `kei doctor --missing-reference-inventory` refuses.
- `[download].legacy_preservation_allow_hardlinks` is refused. Remove it from your config.
- `[watch].reconcile_every_n_cycles` is refused. Run `kei reconcile` on your own schedule instead.
- The `unattributed_legacy_assets` and `unattributed_legacy_pending` fields are no longer written to health output. `asset_delta_hydration_incomplete` holds and sparse-identity retry schedules no longer exist; a photo whose details iCloud has not sent yet stays owed until it does.
- `--retry-failed` is rejected; ordinary sync retries unfinished work.
