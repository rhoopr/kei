# Backup maintenance

Make a separate backup before you repair anything. Do not delete conflicting files, temporary files or the state database to make a warning go away. Sync never deletes files, and it replaces a file only while the file still holds the bytes kei recorded for it. It never replaces a file it found in place on its own, or a read-only file; see [copies that need you](#copies-that-need-you).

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

The refresh needs a selection that covers all of each selected library. Copy your configuration, keep `data_dir`, credentials and download folder as they are, and in the copy:

- omit `albums` or set it to `["all"]`, with no exclusions;
- omit `smart_folders` or set it to `["none"]`;
- keep `unfiled = true`;
- remove `exclude` entries and date bounds.

This selection covers all visible libraries:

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

Replace `SHA256:SIZE` with the fingerprint the first command printed. Confirm only when you are sure this copy is damaged: a changed checksum or a shorter file may be an edit you made.

Confirmation covers that one copy and those bytes. If the file changes again before the next sync, the replacement is refused; inspect it again and confirm the new fingerprint. A locally modified copy can be handed back to kei the same way. If you put back the bytes kei saved instead, for example from a backup, no confirmation is needed.

The next sync downloads the current version from iCloud and puts it in place of the damaged file. If the download fails, the damaged file stays and the copy stays owed.

`kei verify --checksums` hashes every copy and reports local SHA-256 differences and untouched iCloud checksum mismatches without changing files or state. You can confirm either one here so the next sync replaces it. An ordinary sync hashes a copy only when it needs the copy's bytes, for a new version or a metadata write. It also hashes locally modified copies again, and takes back any that hold the bytes kei saved.

## Copies that need you

kei keeps two kinds of files exactly as they are until you act. `kei status` and the JSON report count them.

**Not written by kei; needs you.** A sync found the file already at its planned path with the expected size, but could not prove from iCloud's checksum that it is the exact copy from iCloud (for example, its contents differ or its checksum format is unknown). Because name and size alone can match a different photo or a file you edited, kei keeps the file as it is: it does not replace it with a new iCloud version, does not give its plain filename to an edit with `edited_as_primary`, and does not embed metadata into it. Its sidecar is still written. A found file whose contents do match iCloud's checksum is recognized as kei's copy automatically and is not held back.

- To hand over all held files, run `kei import-existing` with the same configuration. This covers the selected libraries, except copies no longer selected or locally modified. The next sync downloads any new version kept back.
- To hand over one file, use [`kei reconcile --inspect-path` and `--confirm-damage`](#repair-a-confirmed-damaged-copy). This works even while the file holds the bytes kei recorded.

**Read-only; needs you.** The file has no owner write permission, or has the Windows read-only attribute. kei never changes it, even if kei wrote it. Make it writable if kei should update it, and the next sync checks it again.

What a kept copy means for the backup:

- It is not a failure. It does not make a cycle unhealthy or change the exit code.
- It makes the backup incomplete, with the reason `needs_you`, only while iCloud has a newer version of it, or an edit that would take over its plain filename. A waiting metadata write does not.
- Nothing is downloaded for it until you act. If you delete the file, the next sync downloads it again to its path.
- Once handed over, it is still replaced only while it holds the bytes kei recorded.

### A file two photos could own

If two photos in iCloud have the same name and size, and a file with that name and size is already in the folder, kei checks the file against iCloud's checksum. If it matches one of the photos, kei adopts the file for that photo and downloads the other photo under a collision name, such as `IMG_0001-2048576.JPG`. If the file matches neither photo, or its checksum format is unknown, neither `kei sync` nor `kei import-existing` adopts it: kei leaves the file as it is and downloads both photos under other names. The file may then duplicate one of the two downloads; kei does not track it, so you can compare and remove it.

### Hard-linked files

kei replaces a hard-linked copy like any other. The new version is a new file at the path, so other links to the old file keep the old bytes.

## Missing files

`kei reconcile` lists saved, selected copies whose file is missing and owes them again; the next sync downloads them to the same paths. `--dry-run` only lists them. Copies carried over from an earlier release that nothing has taken over yet are listed too; the next sync downloads those as new copies.

After you change `[download].directory`, `kei reconcile` also makes the new folder the download folder, as it is. Files there that differ from the copies kei saved are listed as `DIFFERENT:`. kei keeps them and counts them as locally modified. See [A changed download folder](storage.md#a-changed-download-folder).

## Temporary metadata files

With `[metadata].embed` set, kei writes metadata into a full-size copy of the photo beside it, named like `kei-metadata-<number>-<number>.kei-tmp`, and then swaps it in. Before v0.31 the name began with a dot. Normally the copy is gone when the write finishes. If kei is stopped while it writes that copy, by a crash, a power cut, an out-of-memory kill or `docker kill`, the next sync that writes metadata removes it, also when it is only partly written. If kei stopped right after swapping the new version in, the file holds the photo's previous version, and that is removed too.

A stop can also leave a small file named like `kei-metadata-<number>-<number>.kei-tmp._00_`, or a hidden `.kei-xmp-….kei-tmp` file from a sidecar. kei does not remove or list these. They are safe to delete while kei is not running.

kei keeps the file when you edited the photo, or the file, after kei was stopped, because the file may then hold the last version kei saved. While the photo is missing, kei keeps the file as well. For an edit it logs a warning, `kei status` counts the file under `Temporary files:`, and `kei status --leftovers` lists it.

Check a listed file, then delete it while kei is not running. Once you delete one, `kei status` stops listing it. A file an earlier release left, or one that was still there when you ran `kei reset state`, may not be listed; check it the same way. `kei reset leftovers` dismisses the list and leaves the files on disk.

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

**Failed downloads** stay owed. kei tries them again on each of the next three cycles, then after an hour, doubling to at most once a day. A new version from iCloud resets the wait. `kei status --failed` lists them with their last error. They make `/healthz` report a problem only when a cycle saved nothing else.

**Libraries iCloud is still indexing** are listed and downloaded anyway. Queried smart folders such as Screenshots wait, and kei lists the library once more after indexing stops. Until then the backup is reported incomplete. When iCloud reports the indexing state as failed or missing, kei logs a warning and syncs the library normally.

**Merged duplicates and burst frames nobody picked** wait until kei can read iCloud's index in full, so kei does not save frames the Photos app hides. Until then the backup is reported incomplete.

**Metadata writes** never make the backup incomplete. `kei status` lists the ones still owed, which the next sync retries, and the ones refused for a file's layout. kei tries a refused write again only after the file, its iCloud values, the settings or kei change.

### What `kei status` says about the backup

`kei status` separates copies kei retries on its own (owed and failed) from copies that need you (locally modified, and [kept as they are](#copies-that-need-you)). Under the backup record, `Scope:` says whether the selection covers the whole library or only part of it, and why. [Monitor kei](monitoring.md#scope-and-scope_reasons) lists the reasons. Without a config file, `kei status` cannot see the selection and says the scope is unknown.

### What `kei verify` checks

`kei verify` checks that saved, carried-over and locally modified copies still have a file. `--checksums` also compares each file in one read with both the SHA-256 kei recorded and the iCloud checksum stored in the state database, without signing in.

- **Matched iCloud:** the file's bytes match iCloud's stored checksum for that version.
- **Cannot be checked against iCloud:** copies whose bytes changed after download (for example because kei embedded metadata), older or unproven adopted copies without recorded original bytes, read-only copies waiting on a newer iCloud version, or unknown checksum formats. These are counted separately and never fail the check.
- **Did not match iCloud's checksum (`ICLOUD MISMATCH`):** an untouched original copy whose file matches kei's recorded SHA-256 but does not match iCloud's stored checksum, such as a download damaged before v0.31.2. This fails `kei verify --checksums` (exit code 1). You can inspect and replace it with [`kei reconcile --inspect-path` and `--confirm-damage`](#repair-a-confirmed-damaged-copy).

These are counted on their own lines and never fail the check:

- **Locally modified copies.**
- **Copies the selection no longer wants**, such as album copies of a photo that left the album. They are not part of the backup. kei lists up to 200 that are still on disk; you can remove them with their `.xmp` sidecars. [`kei manifest`](manifest.md) has every one, with `selected` and `is_deleted` both false.

**Copies of photos deleted in iCloud** are counted on their own line. iCloud removes a deleted photo for good after about 30 days, and then kei's file may be the only one left. kei never lists these for removal. The extra photo left after you merge duplicates in Photos can be one of them.

- A copy that is damaged (with `--checksums`, either local SHA-256 or an untouched iCloud mismatch) or cannot be read fails the check.
- A missing one does not, because you may have removed it on purpose.

kei cannot download a photo again while it is deleted. If one of these copies is damaged:

1. If the photo is still in Recently Deleted, recover it in the Photos app and run `kei sync`. Then follow [Repair a confirmed damaged copy](#repair-a-confirmed-damaged-copy).
2. Otherwise, restore the file from another backup.

A file is not listed for removal when a copy kei keeps, or a copy of a photo deleted in iCloud, has the same path, or one that differs only by case or Unicode form, because on most Mac and Windows disks those are one file. kei keeps the record of a copy whose file you removed. If the selection wants that copy again, the next sync downloads it.

### Reporting a problem

Include `kei --version`, the Docker image ID if you use one, `kei status`, health output and the warnings from one cycle. Redact account details and local paths. Do not upload the state database, session files or raw iCloud responses. [`kei support-export`](support-export.md) collects a file that is safe to review and share.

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

[Monitor kei](monitoring.md) describes the [JSON report](monitoring.md#json-report), the [notification script](monitoring.md#notification-scripts), the [Prometheus metrics](monitoring.md#prometheus-metrics) and the [health endpoint](monitoring.md#health), and how to tell a healthy cycle from a [complete backup](monitoring.md#backup-and-backup_reasons).
