# The sync core

The design of the sync engine, which v0.30 introduced: one loop over a small local catalog. [Architecture](architecture.md) maps the code owners and lists the safety contracts; [How a sync works](../how-sync-works.md) is the user's view.

## Product decisions

1. **Paths are stable.** An album folder keeps the name it was created with, keyed by album ID. An iCloud rename never moves files.
2. **Sync never deletes.** A copy in an album the photo has left stays on disk and stops receiving updates. The catalog records the departure. Pruning, if added, is a separate explicit command.
3. **Replace only untouched files.** kei replaces a local file with a new iCloud version only while the file still matches the SHA-256 kei recorded when it wrote it. It compares no timestamps. A file that differs is kept and reported as locally modified. A file sync adopted on its own, and a read-only file, are never replaced or rewritten in place ([#1048](https://github.com/rhoopr/kei/issues/1048), [below](#adopted-and-read-only-copies)).
4. **Metadata writing is opt-in and separate.** When enabled, a pass after downloads writes metadata from the catalog into kei-owned files. It never affects the sync position or download completion.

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
| `imported` | Copies carried over from the previous engine, or by `reset state`, that no row has taken over yet, with each path's key. Emptied when the upgrade or reset finishes, except for copies of photos still waiting to be planned. |
| `leftovers` | Carried-over copies no row took over, still on disk when the upgrade or reset finished, and metadata rewrites' temporary files kei kept because the photo or the file changed after kei was stopped (rendition `metadata-temp`). Report only; dismissed by `reset leftovers`. |
| `files` | One row per local copy: asset, rendition, album or unfiled, the primary-naming slot it fills, relative path and its key (`path_key`, indexed and not unique), iCloud checksum and size, recorded SHA-256, state (pending, adopt, done, failed, modified), whether it is still wanted, attempts, last error and when a failed copy is next tried. A receipt holds the bytes kei is about to publish over the copy, so a restart can tell kei's own replacement or metadata write from a local edit. Metadata bookkeeping: the downloaded bytes' SHA-256, whether metadata needs a check, the last payload hash, and the embedded fields kei owns. Whether kei may replace or rewrite the copy in place (`may_replace`), and why kei last kept it as it was (`held`: not written by kei, or read-only). |
| `runs` | One row per cycle for status and reports. |
| `kv` | Small settings: the bound account, the download folder, the planning and metadata config fingerprints, the path key version, which queried smart folders have been read, which zones owe a listing after indexing, and for each zone the last failed library view read. |

Stored records keep only the fields kei reads. Download URLs and wrapping keys are dropped; they expire, and the download step fetches current records instead.

Existing account-owner, temp-file ownership and migration-backup behavior is kept.

## Cycle

Each cycle observes every selected zone, plans, downloads, writes metadata and reports.

A missing master, an unknown identity or an absent record keeps the row pending. Absence from a listing never deletes anything, on disk or in the catalog.

When iCloud refuses the session, the runner signs in again, with the existing attempt limit and the 2FA wait in watch mode, and repeats the cycle from the saved positions. Between watch cycles it releases the session lock and checks the session again on waking.

Long steps log progress at most every 30 seconds. A quiet cycle logs only its summary.

### Observe

Read `changes/zone` pages from the saved position. Without one, `changes/zone` enumerates the whole zone, so a full listing uses the same path. When iCloud rejects the saved position, the zone forgets it and lists again in the same cycle.

- The request names every field kei reads, for photos, albums and Shared Library stand-ins, since iCloud returns only the fields asked for.
- Each page is parsed in `src/icloud/photos/feed.rs`, then its records and the position after it are committed together.
- A page that fails validation stops that zone's observation and leaves the old position. Owed downloads still run.
- A single malformed record, such as an album membership missing its album or photo, is skipped and counted, so it cannot stall the library. A membership whose fields are missing is read from its `<photo>-IN-<album>` record name first.

### Indexing

Each cycle reads iCloud's indexing state for every zone. `changes/zone` is read whatever the state is, so a library is always listed and downloaded.

| iCloud reports | What waits | Listing |
|---|---|---|
| `RUNNING` | The queried smart folders, since they come from iCloud's search index. Their stored members stay as they were. | Apple does not say whether a listing taken now is complete, so the zone is listed once more from the start on the first cycle that sees indexing stop. |
| `FAILED`, or no state | Nothing. Some accounts report this indefinitely while the library reads normally, so kei logs a warning and treats it like a finished index. | A listing owed from an earlier `RUNNING` is taken once. |
| The check itself fails | The queried smart folders. | A full listing is owed when this listing reads changes, unless one is owed or under way. A cycle that reads no changes owes nothing. |

The extra listing resumes from its saved position after a restart, the catalog stays planned in the meantime, and nothing is downloaded again. Until it finishes, the cycle is reported incomplete and an upgrade's old state is kept. A marker written before the first page keeps the listing owed when the run stops before it can record it.

When a queried smart folder is selected, new photos in that zone are not placed until the folder has been read once. A photo placed as unfiled before its folder was known would keep that copy.

### Plan

Once a zone has finished a full listing, compute the wanted copies of each marked asset from `assets`, `memberships`, the selection and the date range, and upsert `files`. Rows are written in one transaction per batch of 256 photos, tracking the paths chosen earlier in the batch.

- An asset whose master is not known yet stays marked. Every wait has a named reason (`Wait` in `src/sync_core/plan.rs`), which the backup reports and, once the zone was read to the end, a warning explains.
- An asset without a version kei can download, such as one whose original has no size or checksum, stays marked too ([#1491](https://github.com/rhoopr/kei/issues/1491)). `expected_files` says whether the settings left an asset out or iCloud sent no version of it, so an empty list never means both. The first cycle of a build with this rule marks every photo without a copy once, except merged duplicates and burst frames.
- iCloud may never send an album a membership names, the album's name, or a folder above it, for example after one was deleted for good ([#1485](https://github.com/rhoopr/kei/issues/1485)). While the album's zone is still being read or indexed, the photo waits. After that it is planned without the album, usually as unfiled. If the missing part arrives later, the photo gets its album copy and the earlier copy stays on disk. With `unfiled = false`, a photo with no other place keeps waiting while the album may be a selected one, so the backup does not read as complete without it.
- `[filters].albums` can match an album by its path, so a folder that arrives, is renamed or moves marks the photos of every album below it ([#1488](https://github.com/rhoopr/kei/issues/1488)). A record without a parent keeps the stored one; only the top-level folder as the parent clears it ([#1489](https://github.com/rhoopr/kei/issues/1489)). Earlier builds missed that move, so the first cycle of a build with this rule lists each zone with nested albums again from the start.
- iCloud sends no type with a record deleted for good, so a purged name is looked up among photos, masters and albums. A purged album is treated like any deleted album.
- A photo iCloud sent without a capture date is planned in an `unknown-date` folder in place of its date folders, kept by any date range, saved with its download time, and given no capture date by the metadata pass. Each cycle logs how many were planned.
- A named album in `[filters].albums` that matches no album once every selected library has been listed stops the cycle before planning, naming it, so a typo cannot quietly leave an album out. While some album's name is still unknown the check waits. A name that matches only an album deleted in iCloud, softly or for good, is warned about each cycle and the rest is synced. `kei reset state` forgets deleted albums, so the name of one iCloud no longer lists stops the cycle again.
- A config change marks every asset. It never forgets the sync position. Widening the capture-date range plans the newly included photos from the catalog without a new listing.
- With `edited_as_primary`, the plain filename is a slot rather than a rendition. When a photo is edited, the copy there is replaced with the edit (only while untouched) and the original gets an `_original` copy. A revert puts the original back at the plain filename. See [edited filenames](../edited-primary.md).

**Path keys.** A path is chosen once and stored. A new path is compared with the paths already taken, in the batch and in `files` and `imported`, by its key: the path in Unicode NFC, lower-cased, then folded with the simple Unicode case folds that lower case leaves apart, such as final sigma. This approximates full case folding; folds that change a name's length, such as `ß` to `ss`, are not applied. It holds on every platform, because APFS, NTFS and SMB shares treat names that differ only by case or Unicode form as one file. Paths already chosen keep their names, even when two share a key. `kv` records the key version, and a new version computes every stored key again.

**Collision names.** The default file-match policy tries `<stem>-<size><ext>` first, as icloudpd and earlier kei did, then the asset ID, then numbered asset-ID suffixes. Live Photo videos and `name-id7` start at the asset ID.

**Files already there.** A file already at a new copy's free path with the expected size is adopted after hashing, but only when the download folder lists it under that exact spelling. On storage that ignores case or Unicode form, a file found under another spelling belongs to another path, such as a leftover, and the next suffix is tried. During hashing, kei compares the file's bytes with iCloud's `0x01` checksum. When they match, kei records `source_sha` and `may_replace = 1` and treats the copy as its own. When the bytes do not match, or iCloud's checksum is in an unknown format, kei still adopts the file by name and size with `may_replace = 0` and `source_sha = NULL`. Anything else at the path is left alone.

**A file two photos could own** (`ADOPTION_NEEDS_ONE_CLAIMANT`, [#1321](https://github.com/rhoopr/kei/issues/1321), [#1452](https://github.com/rhoopr/kei/issues/1452)). Suppose another photo holds the candidate path only because an unproven file with that name and size was found there, and the two photos have the same size and different iCloud checksums. Planning reads the file below the download folder (refusing links) and compares it with iCloud's `0x01` checksum:

- if the file matches the holder's checksum, the holder keeps the path and the newcomer moves to a collision name;
- if the file matches the newcomer's checksum, the holder's row moves to a name with its photo's ID and is owed in the same transaction, and the newcomer adopts the file at the candidate path (provided its exact spelling is listed);
- if the file matches neither checksum, or the checksum format is unknown, or the file cannot be verified, neither photo adopts it: the holder's row moves to a name with its photo's ID and is owed, the file stays as it is with no row, and the newcomer adopts nothing on the rest of its way;
- a photo planned later while another photo's copy with the same size and a different checksum sits at one of the path's collision names adopts the file only when the file matches its own `0x01` checksum; otherwise it leaves the file alone and downloads to a collision name.

### Download

Drain owed `files` through one queue with `[download].threads` slots.

- **Batches.** Owed copies are grouped into batches of 50 photos. Each batch looks up its current records for download URLs while the batch before it downloads, so no slot waits for a lookup or for another batch's slowest file. At most one looked-up batch waits ahead, so URLs stay fresh. A URL iCloud refuses gets one fresh lookup in the same cycle.
- **Publication.** Each download is written to a `.kei-tmp` file beside its destination, checked for size, content and [iCloud's checksum](architecture.md#download_checked_against_icloud_checksum), and published without overwriting. The parent directory is synced, then the SHA-256 is recorded. Files already at their planned paths are hashed and adopted in the same slots, comparing against iCloud's checksum in the same read.
- **Replacement.** Replacing a copy first settles any replacement a crash interrupted at that path.
- **Failures** stay owed. A failed copy is tried again on each of the next three cycles, then after one hour, doubling to at most once a day. A new version from iCloud resets the wait.
- **Bandwidth.** The configured limit is one budget shared by every download.

Saved copies are recorded relative to the download folder. When the folder setting changes, every saved copy missing from the new folder is owed again, so the new folder ends up complete. The old folder is left as it is. See [`DOWNLOAD_FOLDER_MUST_HOLD_SAVED_COPIES`](architecture.md#download_folder_must_hold_saved_copies) for the checks before that.

### Metadata

If a writer is enabled, update saved copies whose metadata may be stale, up to `[download].threads` copies at a time; see [metadata write boundaries](architecture/metadata.md).

### Report

Record the run, completeness and failures, and update the health file, metrics, notifications, the JSON report and support history.

A cycle counts against health when:

- a library could not be read;
- downloads or the metadata pass stopped early; or
- copies failed for the first time and nothing was saved alongside them.

A copy that keeps failing is reported every cycle but does not count again, so one bad file cannot keep `/healthz` failing. A failed metadata write does not count either.

Failed downloads and failed metadata writes make the cycle a partial failure and a one-time sync exit 5. A metadata write refused for the file's layout, or waiting on a temporary file, does not.

## Adopted and read-only copies

When a sync adopts a file it found at a planned path, it checks the file against iCloud's `0x01` checksum in the same read that hashes it ([#1452](https://github.com/rhoopr/kei/issues/1452)). If the checksum matches, kei records `source_sha` and `may_replace = 1` and treats the copy as its own: future iCloud versions can replace it and opt-in metadata embedding can rewrite it while it still holds the recorded bytes. If the bytes do not match, or iCloud's checksum is in an unknown format, or a new version arrived before the found file was hashed, kei records its bytes (`may_replace = 0`, `source_sha = NULL`) and does not treat it as its own. A read-only copy (no owner write bit, or the Windows read-only attribute) is treated the same way, whoever wrote it.

**What is held back.** kei does not replace such a copy with a new iCloud version, including the plain filename with `edited_as_primary`, and does not embed metadata into it. Its sidecar is still written.

| Held back | Row | Backup |
|---|---|---|
| A new version, or an edit that would take the plain filename | `modified`, with `held` set. It leaves the work queue, nothing is downloaded for it, and it is not a failure. | Incomplete, with the reason `needs_you`, until the user acts and a sync saves that version. The exit code does not change. Metrics report it as `needs_you`. |
| Only an embedded metadata write | `done`, with `held` set. The pass does not try again until the values change. | Complete, as metadata never affects completeness. |

`kei status` and the JSON report count both as "not written by kei; needs you" or "read-only; needs you". `kei verify`, `kei reconcile` and a change of download folder treat kept copies as saved.

**When it is checked.** Each cycle checks the kept copies. One whose file is gone is owed again and downloaded to its path. One kept for being read-only is owed again once it is writable. Read-only is checked when a batch is prepared and again just before a new version is published; a download that finds the copy read-only then is discarded. An embedded metadata write checks only when the pass reaches the copy. A copy that turns read-only after its last check is replaced.

**Handing a copy over.** `kei import-existing` hands over the files it adopts, and the files an earlier sync adopted in the selected libraries that are still selected and not locally modified. `kei reconcile --confirm-damage` hands over one copy, even while it holds its recorded bytes. A copy proven by iCloud's checksum or handed over in an earlier run is not contested by a second photo with the same path and size. A copy handed over is still replaced only while it holds the bytes kei recorded.

Copies kei downloaded, copies proven against iCloud's checksum during adoption, and copies carried over from an earlier release or by `kei reset state`, keep the permission they had. A state file from schema 4 or earlier cannot tell which of its copies sync adopted on its own, so all of them keep the permission they had.

A hardlinked copy is replaced like any other. The replacement puts a new file at the path, so other links to the old file keep the old bytes.

## Libraries and folders

### Shared Library

A `SharedSync-*` zone uses the same feed on the private database. The personal library holds stand-in records that link to photos in the Shared Library, such as photos moved there from the personal library. The stand-in has no copy of its own; its album memberships place the linked photo. Every selected zone is observed before any is planned, so those memberships are known first.

If the Shared Library is not selected, that config does not save photos that live there. Each cycle warns with the number of stand-ins that link to them and the `[filters].libraries` setting that adds it. kei cannot tell whether another config saves that library. A stand-in whose link kei cannot read names no library, so it is not counted against one; each cycle warns with their number instead.

### Album folders

An album's folder is fixed when its first copy is planned, and no two live albums hold the same folder, compared by the same key as paths.

- An album takes its name's folder unless another album holds it. Albums with the same name share out that folder and its ` (1)`, ` (2)` variants, skipping a variant that another unfixed album has as its own name. A name too long to take the ` (N)` is shortened to make room.
- While carried-over copies wait to be taken over, each album takes the variant most of its copies are in, read from each copy's path where `folder_structure_albums` puts album folders, so a nested album of the same name does not count. The rest take the lowest free variant in album record-name order.
- On an upgrade, an album whose carried-over copies are in a folder spelled exactly as its own name's variant keeps that folder even when another album's folder differs from it only by case or Unicode form, as long as the download folder lists both spellings, since they are then separate folders.
- Folders already fixed never change, so albums an earlier build fixed to one folder keep it, and each cycle reports them. That report ignores case only: folders that differ only by Unicode form are separate on most storage, so they are not reported. Folders that differ by case are reported only when the disk opens one of them without listing it under that spelling, so both names are one folder there ([#1469](https://github.com/rhoopr/kei/issues/1469)).

### Smart folders

Favorites, Hidden, Recently Deleted, Videos and Live are derived from stored fields, so quiet cycles stay quiet. Screenshots, Panoramas, Slo-mo, Time-lapse and Bursts are read from iCloud's index for each selected folder every cycle, because the subtype fields behind them are not verified. The latter are the queried smart folders. Hidden and recently deleted photos are saved only to their own smart folders when selected. A photo in a selected album or a selected smart folder gets no unfiled copy. A photo whose albums are all unselected or excluded, including every album photo when `albums = ["none"]`, is saved as unfiled.

### Merged duplicates and burst frames

`changes/zone` returns records the Photos app does not show: copies left behind by Duplicates → Merge, which carry `remappedRef`, and burst frames nobody picked. iCloud's library index (`CPLAssetAndMasterByAssetDateWithoutHiddenOrDeleted`) leaves them out. When a marked photo carries `remappedRef` or `burstId`, the cycle reads that index for the zone before planning and checks the read against the index's own count.

**When the index counts more than it lists.** Some iCloud indexes count more photos than they list, on every read ([what iCloud returns then](synctoken-reference.md#index-counts)). Nobody has reported it for the library index yet. A list that ends before its count is taken as read in full only when all of these hold:

- every position before the end listed a photo of its own, and there is at least one;
- the pages requested past the end, the position right after it, and the last counted position are empty or start again from the first photo; and
- a second read lists exactly the same photos. A photo deleted during a read can hide another one from it, and the second read shows that.

**What is left out.** A merged or burst photo the index lists is planned as usual. One it leaves out gets no copies only when another saved record holds its photo:

- the record its `remappedRef` names, in a selected library planned this cycle; or
- another frame of its burst that the index lists.

A stand-in that is itself a merged or burst record counts only while the index lists it. The index can leave out photos the Photos app shows, such as the only frame left of a burst, so a record nothing else stands for is saved.

A burst frame with no `burstFlags`, or with the bit of a frame the user kept (8) or of the key frame (16), is never left out because of another frame of its burst. It can still be left out as a merged copy whose `remappedRef` names a saved record. Those flag meanings come from comparing libraries with the Photos app.

**Order.** Every library plans its ordinary photos before any library plans its merged and burst records, so the records they depend on are settled first. A merged copy whose record is in a selected library that could not be planned this cycle, for example while its smart folders cannot be read, is saved, so that photo can be in the backup twice.

**When the answer changes.** Whether a photo is saved is read from its rows before and after each plan, in the same transaction:

- When a photo stops being saved, for example moved to Recently Deleted or hidden, or stays saved but drops out of the index, the records left out because of it are planned again and saved.
- When a photo starts being saved, for example once its master arrives, the saved merged copies and unpicked burst frames it may stand for are planned again and left out.
- Changing which libraries are selected plans every merged and burst record again, since a record in an unselected library no longer stands for anything.

**When the index cannot be read in full.** If indexing is still running, the indexing check fails, the list ends before its count without the proof above, or the read fails, a merged copy or an unpicked burst frame waits, still marked, for a cycle that reads the index in full, and the zone counts as waiting on the index (`indexing`). Other burst frames are saved. A saved copy stays on disk, so saving on missing information could not be undone ([#1372](https://github.com/rhoopr/kei/issues/1372)), and waiting never leaves a photo out. After a failed or short read, the view is read again a day later, or sooner once more such records wait. An expired session holds the zone's merged and burst records until the cycle repeats.

Ordinary photos never depend on the index, and a quiet cycle does not read it. Copies saved before this check stay on disk and stop being wanted. A cycle after the rule changes plans every merged and burst photo once more.

## Invariants

- Never overwrite a file kei did not write, or one that no longer matches its recorded SHA-256. A file sync found in place is kei's only once the user hands it over; a read-only file is never overwritten.
- Publish only verified bytes, sync the parent directory, then record the outcome.
- Advance a sync position only with the records it covers.
- Keep every unfinished copy as a pending row until it completes.
- Never delete local files during sync.

## Commands

Every command that reads state uses `src/sync_core/access.rs`. It resolves `<account>.sync.db`, upgrades a previous-engine file first if one exists, and refuses state bound to another account before reading or changing anything. New state is built and bound under its own name, then renamed into place. Offline commands check the configured account; signed-in commands also check, or first record, the provider identity.

| Command | Behavior on the sync core |
|---|---|
| `status` | Saved, owed, failed and locally modified copies (a copy counts as locally modified once kei needed its bytes, for a new version or a metadata write, and found them changed, until a cycle finds the recorded bytes there again; `verify --checksums` checks every copy), copies kept as "not written by kei; needs you" or "read-only; needs you", copies carried over from the previous state, files the upgrade left over and metadata rewrites' temporary files kei kept, each on its own line (`--leftovers` lists them), albums that share a folder, each library's resume point, and the last run. `--failed`, `--pending` and `--downloaded` list paths. |
| `verify` | Checks every saved copy exists; `--checksums` compares each file in one read with both its recorded SHA-256 and the stored iCloud checksum offline. Untouched original copies (`state = 'done'`, `source_sha = sha256`) that fail iCloud's `0x01` checksum are reported as `ICLOUD MISMATCH` and fail the check; copies with embedded metadata, copies without `source_sha`, copies held back from a newer version, and unknown checksum formats are reported as "cannot be checked against iCloud" and pass. Copies no longer wanted because their photo was deleted in iCloud are checked and counted apart: a damaged or unreadable one fails the check, a missing one does not, and none is listed for removal. Other copies no longer wanted are listed for removal and never fail it. Paths are under the configured download folder, or without a config the folder the last sync recorded. |
| `manifest` | Exports every copy row as JSON or CSV: library, photo, version, relative path, album, size, SHA-256, state, whether it is still selected, whether the photo was deleted in iCloud, and when iCloud says it was deleted. |
| `reconcile` | Uses the configured download folder, or without one the folder the last sync recorded, as `verify` does. Owes again every saved, selected copy whose file is missing (`--dry-run` only lists them). `--inspect-path` prints a copy's fingerprint and notes when an untouched original fails iCloud's stored checksum; `--confirm-damage` owes it again so the next sync replaces exactly those bytes, hands a file sync found in place to kei, or queues replacement for a confirmed iCloud checksum mismatch. |
| `reset state` | Starts the state over after checking ownership of the previous and current state files. The new state keeps the account binding, the download folder, the leftover list (less any path a copy claimed) and every copy whose bytes kei recorded, carried over as after an upgrade with the embedded fields kei wrote; everything else iCloud reported, every position and every album folder is forgotten. Each saved copy is carried with its file's size in the download folder, since a metadata write changes it, and one whose file is gone is not carried; a replacement a stopped run left is settled first, and one it finished without recording is recorded. A saved copy is taken over as saved while iCloud serves the same version; an owed, failed or locally modified copy comes back owed, so a new version replaces it only while it holds the recorded bytes. A copy whose photo kei recorded as deleted is not carried over: its row, its photo's records and, for a Shared Library stand-in, the linked photo's records are copied, because iCloud never lists a photo again once it removed it for good ([#1479](https://github.com/rhoopr/kei/issues/1479)). Only a recorded deletion counts. The photo is marked as removed for good, so no copy of it stays wanted, and a new listing overwrites the records of a photo iCloud still has, such as one in Recently Deleted. The next sync takes over a carried-over copy in its photo's planned folder whatever its name, and once a cycle lists every library the rest become leftovers and an unfinished upgrade's schema backups are removed. When only a previous release's state exists, its copies are read against `[download].directory`; without one, nothing changes. The new state is built under its own name and renamed over the current file. The account lock is held throughout, so a reset refuses while a sync runs; a watch-mode sync closes the state while it waits between cycles. |
| `reset leftovers` | Forgets the leftover list, temporary metadata files included. The files stay. |
| `reset sync-token` | Forgets every library's position, so the next sync lists each again. Saved copies stay. |
| `import-existing` | Runs one cycle that adopts local files at planned paths with the expected size and downloads nothing. Afterwards kei may replace or rewrite the files it adopted and the selected, still wanted, unmodified files an earlier sync adopted; a copy kept back from a new version for that reason is owed again. `--dry-run` plans into a scratch copy of the current state, as `sync --dry-run` does, and reports matches without writing state. With `--match-adjacent-days`, kei also checks pending copies against untracked files in their planned folder and `other_day_dirs`, verifying each against iCloud's checksum and recording unique matches in place (`sha256`, `source_sha`, `may_replace = 1`). With `--match-content`, kei scans the entire download folder recursively for untracked size-matched files, verifies them against iCloud's checksum, adopts unique matches in place (choosing one copy when a single file matches multiple wanted copies, and leaving duplicates pending as ambiguous). Adding `--offline` runs either pass directly against the existing state database without signing in. |
| `doctor` | Reports whether the state opens and its saved, owed and failed counts. |

## Upgrade

The upgrade builds the new state, validates it, then removes the old history, so it ends with a compact database and not only a new schema. It is implemented in `src/sync_core/upgrade.rs` and runs before the first cycle when `<account>.sync.db` does not exist yet but the old `<account>.db` does. The old file is never written. Because the new state lives in a fresh file, the old one needs no `VACUUM`.

### 1. Verify ownership

The old file is opened read-only and its account owner is checked against the authenticated account. A mismatch refuses the sync with the existing ownership error, and nothing is written.

### 2. Build

Create `<account>.sync.db.importing`, replacing any earlier unfinished one, and carry over each verified local copy the old state recorded (`assets`, `asset_metadata_paths` and verified `provider_active_destinations` rows). Nothing else is carried over: no inbox, catalog, generations, journals or legacy evidence.

- **Identity.** Copies are stored under the photo identity those tables share, the asset record name. Older rows may hold the master record name.
- **Contents.** Path, size, recorded SHA-256 and iCloud checksum. The downloaded bytes' SHA-256 is carried only where the old row's `source_checksum` matches the recorded SHA-256, since older checksums may describe bytes a metadata write changed.
- **Dropped.** A copy whose path is outside the download directory.
- **Several records for one path.** Records of the same photo and rendition count once. If they name different photos, the file is hashed and only the record whose SHA-256 matches keeps it, so a stale record cannot credit its photo with another photo's file.
- **Unreadable rows**, such as a size stored with a fraction or a path that is not valid Unicode, are skipped and counted. Destination paths the old engine stored as JSON naming their encoding are decoded.
- **Missing or resized files** are still carried over, so `verify` and `status` can report them. A resized file is taken over only when it still holds the recorded SHA-256, as a copy the old engine wrote metadata into does ([below](#4-first-cycle)).

The download folder is recorded too, so the first cycle stops when the folder looks unmounted.

### 3. Validate and switch

Check the new file's integrity, fold its write-ahead log into it, and rename it to `<account>.sync.db`. The old file stays where it was as the rollback point.

### 4. First cycle

Run a full listing. Before planning, hash each carried-over file whose size is not the recorded one, and correct the size when the recorded SHA-256 matches. The old state recorded iCloud's size, also for a file it then wrote metadata into. Corrections are saved in batches, and nothing is planned until every file is checked. A photo whose file cannot be read waits for a later cycle, and a download folder that went away stops the cycle before planning.

When the planner creates a copy, it takes over a carried-over copy of the same photo (matched by its asset or master record name) and rendition without hashing or downloading. It looks:

1. at the planned path;
2. in the same folder under an older name ([#1119](https://github.com/rhoopr/kei/issues/1119)), which the copy keeps;
3. in a folder the date template gives the capture time at a whole-hour UTC offset from −12:00 to +14:00, since releases before 0.24 dated folders by the machine's clock ([#1220](https://github.com/rhoopr/kei/issues/1220)).

The rules around that:

- The zone the old row recorded is not compared, since older rows can name another zone than the photo's ([#1146](https://github.com/rhoopr/kei/issues/1146)).
- Albums that share a name keep the folders their carried-over copies are in.
- A path a carried-over copy still holds is never given to another photo, even when a file of the right size is there.
- If iCloud now serves a different version, the copy is replaced only while it still matches its recorded hash.
- Files nothing takes over stay on disk.
- A copy saved in the folder of an album iCloud no longer sends is not taken over, because the photo is planned without that album ([#1485](https://github.com/rhoopr/kei/issues/1485)). The photo is downloaded once more when it has no copy at its other place, and the clean-up lists the album copy as a leftover. With `unfiled = false`, a photo with no other place waits, and its copy stays carried over.

**Photos deleted in iCloud** are placed nowhere, so their carried-over copies are matched against the places they would have if they were not deleted. The ones found become rows that are not wanted: nothing is downloaded for them, and they stay in the catalog and the manifest ([#1166](https://github.com/rhoopr/kei/issues/1166)). When one of those places needs an album name iCloud has not sent yet, the photo's other copies still stop being wanted at once, and the photo is planned again next cycle while carried-over copies remain. A v0.30.0-beta.4 state whose upgrade had not finished plans its deleted photos once more, so their carried-over copies are kept the same way.

### 5. Clean up

This runs after a cycle in which every zone finished its listing without an error and the cycle did not stop, and while the download folder passes the same unmounted-folder check a cycle starts with. Until then, the previous release can still use the old file.

- Delete the old file, its `-wal`, `-shm` and `-journal` companions, and the `.kei-schema-backup-*` bundles whose manifest names that file. Bundles for other databases, or with unexpected contents, stay. The freed bytes are logged.
- Move carried-over copies nothing took over, and whose file is still there, to `leftovers`, and log their count.
- Keep a copy whose photo is still marked for planning in a selected library, such as one waiting for its master record. It is taken over once the photo is planned. A later cycle that lists every zone moves it to `leftovers` if its photo is purged first or its library is no longer selected.

## Metadata temporary files

An embedded metadata rewrite is prepared in a full-size copy of the photo beside it, named `kei-metadata-<process id>-<number>.kei-tmp`. A stopped run can leave that file behind, and it can hold the last good version of the photo, so it is removed only on proof (`TEMP_FILE_DELETE_REQUIRES_DURABLE_OWNERSHIP`).

**The name.** It has no leading dot because Samba marks files created under a dot name as hidden, and the mark stays when the file takes the photo's name ([#1403](https://github.com/rhoopr/kei/issues/1403)). Receipts from v0.30 that name `.kei-metadata-…` are still settled. The number continues from the time kei started, in milliseconds, so a later run with the same process id, as in Docker, never reuses a recorded name for another photo.

**The receipt.** Before kei creates the file it records its path on the copy's row (`files.meta_temp`). Once the rewrite is prepared, and before publishing, it adds the SHA-256 of the bytes it wrote. Nothing is recorded when the plan writes nothing.

**Settling.** The next metadata pass visit to that copy, or a new iCloud version replacing it, first settles any interrupted replacement and then the file, before comparing the copy's own bytes. With R the bytes the row recorded before the rewrite and W the bytes kei wrote:

| kei stopped | Copy | Temporary name | Next visit |
|---|---|---|---|
| before it created the file | R | nothing | forgets the name |
| while it wrote the file, or before it recorded W | R | part of W, or W | removes the file |
| before the swap, or before the old version was moved aside | R | W | removes the file |
| after the old version was moved aside | nothing; R is at `.kei-moved-aside-…` | W | puts R back, then removes the file |
| after the swap | W | R | removes the file and records W |
| after a hard link put the new file in place (no exchange or no-replace rename) | W | W | removes the file and records W |
| after the new file was in place and the old one was gone, or still moved aside | W | nothing | forgets the name and records W |

The file is kept when:

- the copy holds other bytes, because the user edited it; after a swap the file can then be the last good version;
- the file holds bytes that are neither R nor W, unless W was never recorded;
- the copy is missing, in which case its record stays too.

When kei forgets a receipt and leaves a regular file at its path, it records the path and size in `leftovers` (rendition `metadata-temp`) in the same transaction, so `status` counts the file and `status --leftovers` lists it until it is deleted or the list is dismissed ([#1296](https://github.com/rhoopr/kei/issues/1296)).

A receipt that cannot be settled, such as one for a file kei cannot read or remove, stays. The copy's sidecar is still written, and its embedded write waits for a later cycle.

kei never looks for these files by name or scans folders for them. So some stay without being listed: a file beside a copy that is no longer wanted or already set aside as locally modified, until the next visit; files whose receipt `kei reset state` dropped; and files left by earlier releases, which recorded none.

## Size

Keep the sync core small: one sync path, and only the tables listed under [State](#state). Prefer removing code to adding it. A change that adds a table, a second way to sync, or state kept only for one old release says in its pull request why the design needs it. `sync_core_tables_match_the_documented_state` in `tests/branch_static.rs` fails when the tables `src/sync_core/state.rs` creates differ from that list, so a new table is documented there first. Create sync core tables only in that file.

This applies to the code, not its tests. A state-transition proof that runs real cycles is as long as the behavior it proves needs.

## Tests

[The test guide](../../tests/README.md) describes the suites. Two prove whole cycles:

- `src/sync_core/tests.rs` and `src/sync_core/tests/` drive cycles against a fake zone feed and a local HTTP server, reopen the state file between runs, and check files on disk, catalog rows and quiet later cycles.
- `tests/kill_recovery.rs` runs the real binary against a local fake iCloud, kills the process at named points (`src/kill_point.rs`), and runs it again. See [process-kill recovery](../../tests/README.md#process-kill-recovery).

## Known limits

- **Previous field ownership.** Copies carried over from a previous release start with no owned embedded fields, so kei does not clear values the old engine wrote.
- **Missing files.** A normal sync checks that a saved copy's file exists only when the download folder changes, and when a copy that was not wanted is wanted again. Otherwise `kei reconcile` owes missing ones again. A folder that is missing or empty stops the cycle; see [storage support](../storage.md#an-unmounted-or-emptied-download-folder).
- **Sibling naming.** Earlier releases named extra assets of one master with the asset's ID under `name-id7`. kei now names them by the master and resolves the collision with a suffix.
