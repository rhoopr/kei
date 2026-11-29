# v0.30 sync core

This is the design for the v0.30 sync engine. It replaces the selection-generation, replay and checkpoint-debt engine with one loop over a small local catalog. It supersedes `implementation_plan.md` for engine work.

## Product decisions

These were decided on 2026-11-26 and are not reopened by implementation work.

1. **Paths are stable.** An album folder keeps the name it was created with, keyed by album ID. An iCloud rename never moves files.
2. **Sync never deletes.** A copy in an album the photo has left stays on disk and stops receiving updates. The catalog records the departure so status can report stale copies. Pruning, if added, is a separate explicit command.
3. **Replace only untouched files.** When iCloud publishes a new version of a rendition, kei replaces the local file only if it still matches the SHA-256 kei recorded when it wrote it. A file that differs is kept and reported as locally modified. No timestamp comparison. A file sync adopted on its own, and a read-only file, are never replaced or rewritten in place (#1048, below).
4. **Metadata writing is opt-in and separate.** Off by default. When enabled, a pass after downloads writes metadata to kei-owned files from the catalog. It never affects the sync position or download completion.

## Engine rule

A zone's sync position advances in the same SQLite transaction that stores the records it covers. It does not wait for downloads. Unfinished downloads are pending rows in `files` and retry on later cycles. Backup completeness is a query over `files`, reported separately from the sync position.

## State

The state lives in `<account>.sync.db` next to the account's old state file.

| Table | Holds |
|---|---|
| `zones` | One row per library zone: sync position, and whether a full listing has finished since the last reset. |
| `assets` | One row per `CPLAsset`: its master, the stored record, the deleted, hidden and purged flags, and for a Shared Library stand-in, the photo it links to. A mark says it needs planning. |
| `masters` | One row per `CPLMaster`: the stored record. |
| `albums` | Album ID, current name, parent, whether it is a folder, deleted, and the folder fixed at first use. |
| `memberships` | One row per album relation: album, asset, present or departed. |
| `smart_members` | Members of the queried smart folders, replaced each cycle. |
| `imported` | Copies carried over from the previous engine, or by `reset state`, that no row has taken over yet, with each path's key. Emptied when the upgrade or reset finishes. |
| `leftovers` | Carried-over copies no row took over, still on disk when the upgrade or reset finished. Report only; dismissed by `reset leftovers`. |
| `files` | One row per local copy: asset, rendition, album or unfiled, the primary-naming slot it fills, relative path and its key (`path_key`, indexed and not unique), iCloud checksum and size, recorded SHA-256, state (pending, adopt, done, failed, modified), whether it is still wanted, attempts, last error and when a failed copy is next tried. A receipt holds the bytes kei is about to publish over the copy, so a restart can tell kei's own replacement or metadata write from a local edit. Metadata bookkeeping: the downloaded bytes' SHA-256, whether metadata needs a check, the last payload hash, and the embedded fields kei owns. Whether kei may replace or rewrite the copy in place (`may_replace`), and why kei last kept it as it was (`held`: not written by kei, or read-only). |
| `runs` | One row per cycle for status and reports. |
| `kv` | Small settings: the bound account, the download folder, the planning and metadata config fingerprints, which queried smart folders have been read, and which zones owe a listing after indexing. |

Stored records keep only the fields kei reads. Download URLs and wrapping keys are dropped; they expire, and the download step fetches current records instead.

Existing account-owner, temp-file ownership and migration-backup behavior is kept.

## Cycle

1. **Observe.** Read `changes/zone` pages from the saved position. Without one, `changes/zone` enumerates the whole zone, so a full listing uses the same path. When iCloud rejects the saved position, the zone forgets it and lists again in the same cycle. The request names every field kei reads, for photos, albums and Shared Library stand-ins, since iCloud returns only the fields asked for. Each page is parsed in `src/icloud/photos/feed.rs`, then its records and the position after it are committed together. A page that fails validation stops that zone's observation and leaves the old position; owed downloads still run. A single malformed record, such as an album membership missing its album or photo, is skipped and counted instead, so it cannot stall the library; a membership whose fields are missing is read from its `<photo>-IN-<album>` record name first.
2. **Plan.** Once a zone has finished a full listing, compute the wanted copies of each marked asset from `assets`, `memberships`, the selection and the date range, and upsert `files`. A path is chosen once and stored. A new path is compared with the paths already taken, in the batch and in `files` and `imported`, by its key: the path in Unicode NFC, then lower-cased. This holds on every platform, because APFS, NTFS and SMB shares treat names that differ only by case or Unicode form as one file. Paths already chosen keep their names, even when two share a key. On a collision, the default file-match policy tries `<stem>-<size><ext>` first, as icloudpd and earlier kei did, then the asset ID, then numbered asset-ID suffixes; Live Photo videos and `name-id7` start at the asset ID. A file already at a new copy's free path with the expected size is adopted after hashing; anything else there is left alone. A photo iCloud sent without a capture date is planned in an `unknown-date` folder in place of its date folders, kept by any date range, saved with its download time and given no capture date by the metadata pass; each cycle logs how many were planned. An asset whose master or album is not known yet stays marked. A named album in `[filters].albums` that matches no album once every selected library has been listed stops the cycle before planning, naming it, so a typo cannot quietly leave an album out; while some album's name is still unknown the check waits. A config change marks every asset; it never forgets the sync position. Planning writes its rows in one transaction per batch of 256 photos, tracking the paths it chose earlier in the batch. With `edited_as_primary`, the plain filename is a slot rather than a rendition: when a photo is edited, the copy there is replaced with the edit (only while untouched) and the original gets an `_original` copy; a revert puts the original back at the plain filename. See [edited filenames](edited-primary.md).
3. **Download.** Drain owed `files` through one queue with `[download] threads` slots. Owed copies are grouped into batches of 50 photos, and each batch looks up its current records for download URLs while the batch before it downloads, so no slot waits for a lookup or for another batch's slowest file; at most one looked-up batch waits ahead, so URLs stay fresh. Files already at their planned paths are hashed and adopted in the same slots; see [adopted and read-only copies](#adopted-and-read-only-copies). Each download goes through the existing publication path: `.part`, size and content checks, no-overwrite publish, parent-directory fsync, then the SHA-256 is recorded. A URL iCloud refuses gets one fresh lookup in the same cycle. Failures stay owed: a failed copy is tried again on each of the next three cycles, then after one hour, doubling to at most once a day. A new version from iCloud resets the wait. Replacing a copy first settles any replacement a crash interrupted at that path. The configured bandwidth limit is one budget shared by every download.
4. **Metadata.** If a writer is enabled, update saved copies whose metadata may be stale, up to `[download] threads` copies at a time; see [metadata write boundaries](architecture/metadata.md).
5. **Report.** Record the run, completeness and failures, and update the health file, metrics, notifications, the JSON report and support history. A cycle counts against health when a library could not be read or downloads stopped early, or when copies failed for the first time and nothing was saved alongside them. A copy that keeps failing is reported every cycle but does not count again, so one bad file cannot keep `/healthz` failing.

Saved copies are recorded relative to the download folder. When the folder setting changes, every saved copy missing from the new folder is owed again, so the new folder ends up complete. The old folder is left as it is.

Long steps log progress at most every 30 seconds: pages and records listed (each page is already saved, so a restart resumes there), copies planned, copies downloaded, adopted or failed with bytes and the number still owed, and metadata written. A quiet cycle logs only its summary.

When iCloud refuses the session, the runner signs in again, with the existing attempt limit and the 2FA wait in watch mode, and repeats the cycle from the saved positions. Between watch cycles it releases the session lock and checks the session again on waking.

**Indexing.** Each cycle reads iCloud's indexing state for every zone. `changes/zone` is read whatever the state is, so a library is always listed and downloaded. While iCloud reports that it is still indexing (`RUNNING`), only the queried smart folders wait, since they come from iCloud's search index; their stored members stay as they were. Apple does not say whether a listing taken during indexing is complete, so a zone observed then is listed once more from the start on the first cycle that sees indexing stop running. That listing resumes from its saved position after a restart, the catalog stays planned in the meantime, and nothing is downloaded again. Until it finishes the cycle is reported incomplete and an upgrade's old state is kept. Some accounts report `FAILED` or no state indefinitely while the library reads normally. kei logs a warning and otherwise treats that like a finished index: the queried smart folders are read, the cycle is not held incomplete, and a listing owed from an earlier `RUNNING` state is taken once. If the check itself fails, nothing about the zone's listing changes that cycle. When a queried smart folder is selected, new photos in that zone are not placed until the folder has been read once, because a photo placed as unfiled before its folder was known would keep that copy.

A missing master, an unknown identity or an absent record keeps the row pending. Absence from a listing never deletes anything, on disk or in the catalog.

## Adopted and read-only copies

A file sync adopts on its own matched only by name and size, since iCloud's checksum is not a content hash, so kei records its bytes but does not treat it as its own. Until the user hands it over, kei never replaces it with a new iCloud version, including the plain filename with `edited_as_primary`, and never rewrites it in place with embedded metadata. Its sidecar is still written. `kei import-existing` hands over the files it adopts and the files an earlier sync adopted in the selected libraries that are still selected and not locally modified; `kei reconcile --confirm-damage` hands over one copy, even while it holds its recorded bytes. Copies kei downloaded, and copies carried over from an earlier release or by `kei reset state`, keep the permission they had. A state file from schema 4 or earlier cannot tell which of its copies sync adopted on its own, so all of them keep the permission they had.

A read-only copy (no owner write bit, or the Windows read-only attribute) is never replaced or rewritten in place, whoever wrote it.

When kei would replace such a copy with a new version, the copy keeps its bytes and leaves the work queue as a locally modified copy does: nothing is downloaded for it, then or on later cycles, and it is not a failure. When kei would embed metadata into it, the media is left alone, the sidecar is written, and the pass does not try again until the values change. Either way the reason is recorded, and `kei status` and the JSON report count the copy as "not written by kei; needs you" or "read-only; needs you". Each cycle checks the kept copies: one whose file is gone is owed again and downloaded to its path, and one kept for being read-only is owed again once it is writable. Read-only is checked again just before a new version is published; a download that finds the copy read-only then is discarded. `kei verify`, `kei reconcile` and a change of download folder treat kept copies as saved. Metrics report copies kept from a new version under the `needs_you` status. A copy handed over is still replaced only while it holds the bytes kei recorded.

A hardlinked copy is replaced like any other copy. The replacement puts a new file at the path, so other links to the old file keep the old bytes.

## Libraries and folders

**Shared Library.** A `SharedSync-*` zone uses the same feed on the private database. When a photo moves from the personal library to the Shared Library, the personal library keeps a stand-in record that links to it. The stand-in has no copy of its own; its album memberships place the linked photo. Every selected zone is observed before any is planned, so those memberships are known first. If the Shared Library is not selected, photos that live there are not saved, and each cycle warns with their count and the `[filters] libraries` setting that adds it.

**Album folders.** An album's folder is fixed when its first copy is planned, and no two live albums hold the same folder, compared as written to disk by the same key as paths, so case and Unicode form do not count. An album takes its name's folder unless another album holds it; albums with the same name share out that folder and its ` (1)`, ` (2)` variants, skipping a variant that another unfixed album has as its own name. While carried-over copies wait to be taken over, each album takes the variant most of its copies are in, read from each copy's path where `folder_structure_albums` puts album folders, so a nested album of the same name does not count; the rest take the lowest free variant in album record-name order. An album no free variant is left for is held back with a warning, and its photos wait. Folders already fixed are never changed, so albums an earlier build fixed to one folder keep it, and each cycle reports them.

**Smart folders.** Favorites, Hidden, Recently Deleted, Videos and Live are derived from stored fields, so quiet cycles stay quiet. Screenshots, Panoramas, Slo-mo, Time-lapse and Bursts are read from iCloud's index for each selected folder every cycle, because the subtype fields behind them are not verified. Hidden and recently deleted photos are saved only to their own smart folders when selected. A photo in a selected album or a selected smart folder gets no unfiled copy. A photo whose albums are all unselected or excluded, including every album photo when `albums = ["none"]`, is saved as unfiled.

**Merged duplicates and burst frames.** `changes/zone` returns records the Photos app does not show: copies left behind by Duplicates → Merge, which carry `remappedRef`, and burst frames nobody picked. Earlier releases never saw them on a full listing, because iCloud's library index (`CPLAssetAndMasterByAssetDateWithoutHiddenOrDeleted`) leaves them out. When a marked photo carries `remappedRef` or `burstId`, the cycle reads that index for the zone before planning and checks the read against the index's own count. A merged or burst photo the index lists is planned as usual. One it leaves out gets no copies only when another saved record holds its photo: the record its `remappedRef` names, in a selected library planned this cycle, or another frame of its burst that the index lists. A stand-in that is itself a merged or burst record counts only while the index lists it. The index can leave out photos the Photos app shows, such as the only frame left of a burst, so a record nothing else stands for is saved. A burst frame with no `burstFlags`, or with the bit of a frame the user kept (8) or of the key frame (16), is never left out because of another frame of its burst; it can still be left out as a merged copy whose `remappedRef` names a saved record. Those flag meanings come from comparing libraries with the Photos app. Every library plans its ordinary photos before any library plans its merged and burst records, so the records they depend on are settled first. A merged copy whose record is in a selected library that could not be planned this cycle, for example while its smart folders cannot be read, waits for it. Whether a photo is saved is read from its rows before and after each plan, in the same transaction:

- When a photo stops being saved, for example moved to Recently Deleted or hidden, or stays saved but drops out of the index, the records left out because of it are planned again and saved.
- When a photo starts being saved, for example once its master arrives, the saved merged copies and unpicked burst frames it may stand for are planned again and left out.

Changing which libraries are selected plans every merged and burst record again, since a record in an unselected library no longer stands for anything. If indexing is still running, the count does not match or the read fails, every such photo is saved, so missing information never leaves a photo out; an expired session holds the zone's merged and burst records until the cycle repeats. Ordinary photos never depend on the index, and a quiet cycle does not read it. Copies saved before this check stay on disk and stop being wanted; a cycle after the rule changes plans every merged and burst photo once more.

**Date range.** The fixed capture-date range filters planning. Widening it plans the newly included photos from the catalog without a new listing.

## Invariants

- Never overwrite a file kei did not write, or one that no longer matches its recorded SHA-256. A file sync found in place is kei's only once the user hands it over; a read-only file is never overwritten.
- Publish only verified bytes, sync the parent directory, then record the outcome.
- Advance a sync position only with the records it covers.
- Keep every unfinished copy as a pending row until it completes.
- Never delete local files during sync.

## Kept

Auth and session, CloudKit transport, record parsing and validation in `src/icloud/`, file publication in `src/download/file/` and `src/fs_util.rs`, path rendering, import and adoption, metadata writers, config, CLI, service and watch mode, health, reports and support export.

## Removed

The provider inbox and catalog, selection generations and decisions, rank pages, replay and accepted-replay coverage, checkpoint holds and bridges, provider work obligations, sparse identity tracking (replaced by pending rows), legacy trust and preservation, layout journals and album-directory moves, and the schema migrations they need.

## Commands

Every command that reads state uses `src/sync_core/access.rs`. It resolves `<account>.sync.db`, upgrades a previous-engine file first if one exists, and refuses state bound to another account before reading or changing anything. Offline commands check the configured account; signed-in commands also check, or first record, the provider identity.

| Command | Behavior on the sync core |
|---|---|
| `status` | Saved, owed, failed and locally modified copies (a copy counts as locally modified once kei needed its bytes, for a new version or a metadata write, and found them changed; `verify --checksums` checks every copy), copies kept as "not written by kei; needs you" or "read-only; needs you", copies carried over from the previous state, files the upgrade left over (`--leftovers` lists them), albums that share a folder, each library's resume point, and the last run. `--failed`, `--pending` and `--downloaded` list paths. |
| `verify` | Checks every saved copy exists; `--checksums` compares it with its recorded SHA-256. Paths are under the configured download folder, or without a config the folder the last sync recorded. |
| `manifest` | Exports every copy row as JSON or CSV: library, photo, version, relative path, album, size, SHA-256, state, whether it is still selected, whether the photo was deleted in iCloud, and when iCloud says it was deleted. |
| `reconcile` | Uses the configured download folder, or without one the folder the last sync recorded, as `verify` does. Owes again every saved, selected copy whose file is missing (`--dry-run` only lists them). `--inspect-path` prints a copy's fingerprint; `--confirm-damage` owes it again so the next sync replaces exactly those bytes, and hands a file sync found in place to kei. |
| `reset state` | Starts the state over after checking ownership of the previous and current state files. The new state keeps the account binding, the download folder, the leftover list (less any path a copy claimed) and every copy whose bytes kei recorded, carried over as after an upgrade with the embedded fields kei wrote; everything iCloud reported, every position and every album folder is forgotten. Each saved copy is carried with its file's size in the download folder, since a metadata write changes it, and one whose file is gone is not carried; a publication kei finished without recording it is recorded first. A saved copy is taken over as saved while iCloud serves the same version; an owed, failed or locally modified copy comes back owed, so a new version replaces it only while it holds the recorded bytes. The next sync takes over a carried-over copy in its photo's planned folder whatever its name, and once a cycle lists every library the rest become leftovers and an unfinished upgrade's schema backups are removed. When only a previous release's state exists, its copies are read against `[download].directory`; without one, nothing changes. The new state is built under its own name and renamed over the current file. |
| `reset leftovers` | Forgets the leftover list. The files stay. |
| `reset sync-token` | Forgets every library's position, so the next sync lists each again. Saved copies stay. |
| `import-existing` | Runs one cycle that adopts local files at planned paths with the expected size and downloads nothing. Afterwards kei may replace or rewrite the files it adopted and the selected, still wanted, unmodified files an earlier sync adopted; a copy kept back from a new version for that reason is owed again. `--dry-run` plans into a scratch copy of the current state, as `sync --dry-run` does, and reports matches without writing state. |
| `doctor` | Reports whether the state opens and its saved, owed and failed counts. |

## Upgrade

The upgrade establishes the new state, validates it, then removes the old history. Users report oversized state databases, so the upgrade must end with a compact database, not only a new schema. It is implemented in `src/sync_core/upgrade.rs` and runs before the first cycle when `<account>.sync.db` does not exist yet but the old `<account>.db` does.

1. **Verify ownership.** The old file is opened read-only and its account owner is checked against the authenticated account. A mismatch refuses the sync with the existing ownership error, and nothing is written.
2. **Build.** Create `<account>.sync.db.importing`, replacing any earlier unfinished one. Carry over each verified local copy the old state recorded (`assets`, `asset_metadata_paths` and verified `provider_active_destinations` rows) under the photo identity those tables share, the asset record name (older rows may hold the master record name): path, size, recorded SHA-256 and iCloud checksum, and the downloaded bytes' SHA-256 only where the old row's `source_checksum` matches the recorded SHA-256 (older checksums may describe bytes a metadata write changed). A copy whose path is outside the download directory is dropped. When several records name one path, records of the same photo and rendition count once; if they name different photos, the file is hashed and only the record whose SHA-256 matches keeps it, so a stale record cannot credit its photo with another photo's file. Destination paths the old engine stored as JSON naming their encoding are decoded. A row whose values cannot be read, such as a size stored with a fraction or a path that is not valid Unicode, is skipped and counted instead of stopping the upgrade. A copy whose file is missing or changed size is still carried over, so `verify` and `status` can report it, but the planner never takes it over. Nothing else is carried over: no inbox, catalog, generations, journals or legacy evidence. The old file is never written.
3. **Validate and switch.** Check the new file's integrity, fold its write-ahead log into it, and rename it to `<account>.sync.db`. The old file stays where it was as the rollback point.
4. **First cycle.** Run a full listing. When the planner creates a copy, it takes over a carried-over copy of the same photo (matched by its asset or master record name) and rendition at the planned path, or in the same folder under an older name ([#1119](https://github.com/rhoopr/kei/issues/1119)), without hashing or downloading; a copy taken over under an older name keeps that name. The zone the old row recorded is not compared, since older rows can name another zone than the photo's ([#1146](https://github.com/rhoopr/kei/issues/1146)). Albums that share a name keep the folders their carried-over copies are in. A path a carried-over copy still holds is never given to another photo, even when a file of the right size is there. If iCloud now serves a different version, the copy is replaced only while it still matches its recorded hash. A photo deleted in iCloud is placed nowhere, so its carried-over copies are matched against the places it would have if it were not deleted, and the ones found become rows that are not wanted: nothing is downloaded for them, and they stay in the catalog and the manifest ([#1166](https://github.com/rhoopr/kei/issues/1166)). When one of those places needs an album name iCloud has not sent yet, the photo's other copies still stop being wanted at once, and the photo is planned again next cycle while carried-over copies remain. Files nothing takes over stay on disk.
5. **Clean up.** After a cycle in which every zone finished its listing without an error, delete the old file and its `-wal`, `-shm` and `-journal` companions, and the `.kei-schema-backup-*` bundles whose manifest names that file. Bundles for other databases, or with unexpected contents, stay. The freed bytes are logged. Carried-over copies nothing took over whose file is still there move to `leftovers`, and their count is logged. Until then, the previous release can still use the old file. After cleanup it cannot.
6. **Repair after beta.4.** beta.4 did not keep the carried-over copies of photos deleted in iCloud and moved them to `leftovers`, which record no photo. Once every zone has been planned in a cycle and there are leftovers, kei gives a leftover back to a deleted photo when the file is at the exact path that photo's copy would have if it were not deleted, with the same rendition and size, and no other deleted photo in any zone claims that path. The zone the leftover recorded is not compared, as in step 4. The leftover becomes a row of the photo's zone that is not wanted and waits to be hashed, since only its path and size were matched. Anything else stays a leftover, and no file is touched. While a deleted photo cannot be placed yet, for example because its master record or an album's name has not arrived, nothing is linked and the check runs again next cycle. It is marked done once it has run with every deleted photo placed. A beta.4 state whose upgrade had not finished plans its deleted photos once more, so their carried-over copies are kept as in step 4.

Because the new state lives in a fresh file, no `VACUUM` of the old database is needed, and the upgrade never needs more free space than the old file plus the new, smaller one.

## Budget

The sync core (state, cycle, plan, download driver) stays under 15,000 lines including its tests. One sync path, nine tables.

## Delivery

1. This design.
2. New state and cycle for the primary library: unfiled and albums, full and incremental, restart after a kill, a rejected sync position, an expired URL.
3. Shared libraries, smart folders, date range.
4. Upgrade from schema 49: build, validate, switch, first cycle and history cleanup, plus adoption of existing files.
5. Metadata pass.
6. Delete the old engine and its tests, and update `docs/architecture.md`.

Acceptance tests in `src/sync_core/tests.rs` drive whole cycles against a fake zone feed and a local HTTP server, reopen the state file between runs, and check files on disk, catalog rows and quiet later cycles.

## Open items

- **Live verification.** A run against a real library needs the owner's machine and credentials.
- **Previous field ownership.** Copies carried over from a previous release start with no owned embedded fields, so kei does not clear values the old engine wrote.
- **Missing files.** Normal sync checks that a saved copy's file exists when the download folder changes, and when a copy that was not wanted (its photo hidden, deleted, out of an album or folded away) is wanted again. Otherwise `kei reconcile` owes missing ones again.
- **Sibling naming.** Earlier releases named extra assets of one master with the asset's ID under `name-id7`; the core names them by the master and resolves the collision with a suffix.
- **Progress display.** The friendly progress bars and album dividers went with the old engine; the core logs a per-library summary.
- **Strict import.** `import-existing --strict` and `[import].strict`, which checked a cloud prefix before adopting a same-name, same-size file, are removed. `--recent` is retired.
- **Process-level kill test.** Restart is covered by reopening state between cycles; a test that kills the process mid-download is still to come.
