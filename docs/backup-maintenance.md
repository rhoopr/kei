# Backup maintenance

Keep an independent backup before local repairs. Do not delete conflicting files, temporary siblings or the state database to make a warning go away. Sync never deletes files, and it replaces a file only while the file still holds the bytes kei recorded for it. It never replaces a file it found in place on its own, or a read-only file; see [copies that need you](#copies-that-need-you).

## Choose the operation

| Need | Operation | What can change |
| --- | --- | --- |
| See saved, owed, failed and locally modified copies | `kei status` | Nothing |
| Check every copy's bytes against its recorded SHA-256 | `kei verify --checksums` | Nothing; differences are reported, not repaired |
| List saved copies whose file is missing | `kei reconcile --dry-run` | Nothing |
| Download missing copies again | `kei reconcile`, then `kei sync` | State only; the next sync downloads them |
| Inspect one changed copy | `kei reconcile --inspect-path /absolute/path` | Nothing; prints its fingerprint |
| Replace that copy | Repeat inspection with `--confirm-damage SHA256:SIZE`, then `kei sync` | That one file, if it still has the inspected bytes |
| Let kei update files sync found in place | `kei import-existing`, then `kei sync` | Those files, while they hold the bytes kei recorded |
| Rewrite metadata for every saved copy | `kei sync --refresh-metadata` | Configured metadata outputs |
| Replace embedded capture timestamps | `kei sync --refresh-metadata --repair-capture-timestamps` | Embedded timestamps, including camera values |
| Move the backup | Change `[download].directory`, then `kei sync` | Missing copies are downloaded into the new folder |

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

List `"capture-date"` in `[metadata].embed` in the repair configuration (`metadata.set_exif_datetime = true` in a `config_version = 1` file), then authorize replacement explicitly:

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

Replace `SHA256:SIZE` with the fingerprint the first command printed. Confirm only after establishing that this copy is damaged: a changed checksum or a shorter file may be an intentional edit. Confirmation covers that one copy and those bytes. If the file changes again before the next sync, the replacement is refused; inspect it again and confirm the new fingerprint. A copy reported as locally modified can be handed back to kei the same way.

The next sync downloads the current version from iCloud and publishes it over the confirmed bytes. If the download fails, the damaged file stays and the copy stays owed.

`kei verify --checksums` hashes every copy and reports differences without treating them as damage. Ordinary sync hashes a copy only when it needs the copy's bytes, for a new version or a metadata write; a copy that changed is then kept and reported as locally modified. `--repair-truncated` is retired because file size cannot tell damage from a local edit.

## Copies that need you

`kei status` and the JSON report's `needs_you` count copies kei keeps as they are:

- **Not written by kei; needs you.** A sync found the file already at its planned path with the expected size and adopted it. Name and size can match a different photo or a file you edited, so kei does not replace it with a new iCloud version, give its plain filename to an edit with `edited_as_primary`, or embed metadata into it. Its sidecar is still written. Files adopted by `kei import-existing` are not affected. To hand the files over, run `kei import-existing` with the same configuration: kei may then update the files it adopts and the files an earlier sync adopted in the selected libraries, except copies no longer selected or locally modified, and the next sync downloads any new version kept back. To hand over one copy, inspect it and confirm it with `kei reconcile --inspect-path` and `--confirm-damage`, as above; the confirmation is accepted even while the file holds the bytes kei recorded.
- **Read-only; needs you.** The file has no owner write permission, or the Windows read-only attribute. kei never replaces it or rewrites it in place, even if kei wrote it. Make it writable if kei should update it; the next sync checks it again.

A kept copy is not a failure and does not make a cycle unhealthy. Nothing is downloaded for it until you act, except that a kept file you delete is downloaded again to its path. A copy you hand over is still replaced only while it holds the bytes kei recorded.

A hardlinked copy is replaced like any other copy. The new version is a new file at the path, so other links to the old file keep the old bytes.

## Missing files

`kei reconcile` lists saved, selected copies whose file is missing and owes them again; the next sync downloads them to the same paths. `--dry-run` only lists them. Copies carried over from an earlier release that nothing has taken over yet are listed too; the next sync downloads those as new copies.

## Move the backup or change its layout

When `[download].directory` changes, the next sync looks for each saved copy in the new folder and downloads again the ones it cannot find. Move the files first if you want to keep them; kei does not move or delete anything in the old folder.

Changing `folder_structure`, naming or `edited_as_primary` does not rename existing files. A copy keeps the path it was given, and new copies use the new settings. Copies that stop being selected keep their files.

## Unfinished work and health

A failed download stays owed. It is retried on each of the next three cycles, then after an hour, doubling to at most once a day; a new version from iCloud resets the wait. `kei status --failed` lists them with their last error. Failed downloads make `/healthz` report a problem only when a cycle saved nothing else.

While iCloud reports that a library is still indexing, it is listed and downloaded anyway, but queried smart folders such as Screenshots wait and the library is listed once more from the start after indexing stops. Until that listing finishes, the cycle is reported incomplete. A library whose indexing state iCloud reports as failed or missing is logged with a warning and otherwise synced normally.

When reporting a problem, include `kei --version`, the Docker image ID if you use one, `kei status`, health output and the warnings from one cycle. Redact account details and local paths. Do not upload the state database, session files or raw provider responses.

## Retired maintenance

The v0.30 sync engine does not keep the earlier engine's provider inbox, checkpoints, selection generations, legacy coverage certificates or preservation evidence. These no longer apply:

- `kei reconcile trust-legacy-files plan` and `apply` refuse and point to `kei sync`. Existing trust records were not carried over; see [trusted legacy files](trusted-legacy-files.md) for the earlier behaviour.
- `kei doctor --missing-reference-inventory` refuses.
- `[download].legacy_preservation_allow_hardlinks` is refused. Remove it from your config.
- `[watch].reconcile_every_n_cycles` is refused. Run `kei reconcile` on your own schedule instead.
- The `unattributed_legacy_assets` and `unattributed_legacy_pending` fields stay in health and report output for compatibility and are always zero. `asset_delta_hydration_incomplete` holds and sparse-identity retry schedules no longer exist; a photo whose details iCloud has not sent yet stays owed until it does.
- `--retry-failed` is rejected; ordinary sync retries unfinished work.
