# Architecture

kei syncs iCloud Photos media and metadata to local storage. Use this map to find the owner of a decision and the conditions that protect user data. Read that module and its direct callers before changing behavior. The sync engine's design and its product decisions are in [the sync core](sync-core.md).

## Owners

| Decision | Start here | Boundary |
|----------|------------|----------|
| Which command runs, with which settings and local state? | `src/lib.rs`, `src/config/`, `src/service/` | Dispatch selects the command. Config resolves policy and paths. Services enter the same sync runner as the CLI. |
| Which session and libraries does a sync use? | `src/sync_loop/`, `src/commands/service.rs` | Startup signs in, resolves libraries and hands them to the core runner. Re-authentication after an expired session lives here too. |
| Which collections are in scope? | `src/selection.rs`, `src/sync_core/plan.rs` | Selection parses selectors; planning applies them to the local catalog. Sync and import share the plan. |
| What did iCloud report? | `src/icloud/photos/feed.rs`, `src/icloud/photos/asset.rs` | The adapter turns `changes/zone` pages and record lookups into observations. It cannot authorize local replacement. |
| What survives interruption? | `src/sync_core/state.rs` | One SQLite file per account. A zone's position commits with the records it covers; owed downloads are rows that retry on later cycles. |
| Which local copies should exist, and where? | `src/sync_core/plan.rs`, `src/download/filter/` | Planning derives paths with the shared path rules. Chosen paths are stable and never move; with `edited_as_primary` the plain filename's contents follow edits and reverts. A new path never shares a case-folded, NFC key with a path already taken, and no two live albums are given one folder by that key. |
| Can this file be published, adopted or replaced? | `src/sync_core/drain.rs`, `src/download/core_io.rs`, `src/download/file/` | Downloads are verified before publication. Replacement needs the bytes kei recorded, and a copy kei may replace: not a file sync found in place on its own, and not a read-only file. Import adopts only verified matches and hands them to kei. |
| How does a previous release's state become this one? | `src/sync_core/upgrade.rs`, `src/sync_core/access.rs`, `src/state/db/account.rs` | The old file is read without changes, verified copies are carried over, and the old file is removed only after a complete cycle. |
| Can metadata change? | `src/sync_core/metadata.rs`, `src/download/metadata_pass/`, `src/download/metadata/` | The pass runs only when a field is listed for an output, on copies that still hold kei's recorded bytes. Embedded writes also need a copy kei may rewrite; sidecars do not. Writers preserve concurrent edits. |
| What can an operator observe? | `src/commands/status.rs`, `src/report.rs`, `src/metrics.rs`, `src/support/` | Reports project recorded state. Counters and diagnostic labels cannot grant publication authority. |

## Main flows

**Startup.** Dispatch resolves configuration before opening account-owned state. `src/config/paths.rs` discovers one application root so a new XDG setting cannot silently split existing credentials and state. Ambiguous roots fail closed. See [startup and account ownership](architecture/startup.md).

**Offline inspection.** Doctor distinguishes a loaded config, an absent file, and a load error. Status reports recorded copies, the last run and, when it can read the config, the selection scope; verify compares local bytes with recorded checksums only when asked.

**Sync.** Each cycle observes every selected zone, then plans, then downloads. Observation reads `changes/zone` from the saved position; without one it lists the zone from the start. A rejected position is forgotten and the zone is listed again in the same cycle. A malformed record is skipped and counted. While iCloud is still indexing, the zone is listed anyway, the queried smart folders wait, and the zone is listed once more after indexing finishes. Planning starts only when every selected zone has finished a full listing, because a photo in one library can be placed by albums in another. A merged duplicate or burst frame is left out only when iCloud's library index, read in full that cycle, leaves it out and another saved record holds its photo; otherwise, and without a complete read, it is saved. A change in whether a photo is saved, or in which libraries are selected, plans the records that depend on it again. Downloads look up current records in batches for fresh URLs, looking up the next batch while earlier downloads run. An expired URL is refreshed once in the same cycle. When iCloud refuses the session, the runner signs in again and repeats the cycle from the saved positions.

**Local delivery.** A download is written beside its destination, checked against the size iCloud reported, rejected if it is empty, an error page or no media type kei recognizes, given its capture time, published without replacing anything, and its parent directory is synced before the row is marked done. Folders created for it are synced into their parents. iCloud's checksum identifies a version, not the bytes, so kei cannot check a download's bytes against iCloud; the SHA-256 it records is of the bytes it published. A file already at the planned path with the expected size is adopted after hashing. A new iCloud version replaces a copy only while it still has the bytes kei recorded; otherwise the copy is kept and reported as locally modified. A file sync adopted on its own is never replaced or rewritten in place until `kei import-existing` or `kei reconcile --confirm-damage` hands it to kei, and a read-only file is never replaced or rewritten in place; both are kept, leave the work queue and are reported as needing the user. A hardlinked copy is replaced like any other: the new file takes the path and the other links keep the old bytes. Which filesystems these guarantees cover is in [storage support](storage.md).

**Upgrade.** A previous release's state file is opened read-only and its ownership checked. Verified copies inside the download directory are imported into a scratch file, which is integrity-checked and renamed into place. Planning takes over a carried-over copy of the same photo and rendition at the same path or in the same folder when its size matches, also when the path or folder is spelled differently only by case or Unicode form; a path the old state gave to several photos goes to the one whose recorded bytes the file holds. Albums that share a name keep the folders their carried-over copies are in. A photo deleted in iCloud keeps the carried-over copies found where it would be placed if it were not deleted, as copies that are not wanted. After the first cycle in which every zone listed to the end without error, the old file, its SQLite companions and its schema backups are removed, and carried-over copies nothing took over are kept as a report of leftover files. `kei reset state` hands the saved copies it recorded and its leftover list to the new state the same way, so they are taken over or reported rather than downloaded again.

**Metadata.** Metadata writing is opt-in. After downloads, the pass updates saved copies whose metadata may be stale, but only while they still hold the bytes kei recorded. It does not embed into a file sync found in place on its own or a read-only file; their sidecars are still written. An embedded write records its output as kei's bytes, with a receipt written first so a restart can tell it from a local edit. Movie layout validation accepts both FullBox and bare QuickTime `meta` atoms while rejecting malformed bounds; the patched XMP Toolkit is pinned in `Cargo.toml`. It never affects a sync position or download completion. See [metadata write boundaries](architecture/metadata.md).

## Data-safety invariants

Sync never deletes local files. A copy whose photo left an album, or whose photo was deleted in iCloud, stays on disk; its row stops being wanted. When a saved copy is wanted again, planning checks that its path still holds a file and owes the copy again if the path is empty.

A cycle stops before reading iCloud or writing media when the download folder looks unmounted or emptied: the state records saved copies there, but the folder is missing, unreadable, has nothing in it, or is on another filesystem without the saved copies. Startup does not create that folder, and downloads create folders only below an existing download folder.

A zone's position advances only in the transaction that records the page it covers. Owed work is a row that survives restarts, so a position can move ahead of downloads without losing them.

A photo without its master record stays dirty and is planned when the master arrives. Absence from a page is not deletion.

File publication preserves existing media unless replacement is authorized by the recorded SHA-256. A no-replace collision succeeds only when the verified download and the existing file are identical.

A file sync finds at a planned path is matched by name and size only, since iCloud's checksum is not a content hash. kei records its bytes but does not replace or rewrite it in place until the user hands it over with `kei import-existing` or `kei reconcile --confirm-damage`. Each copy's row records that permission (`files.may_replace`), and `kei reset state` carries it. A read-only copy is never replaced or rewritten in place, whoever wrote it. A copy kept for either reason keeps its bytes, leaves the work queue as a locally modified copy does, records why (`files.held`), and is reported as "not written by kei; needs you" or "read-only; needs you". It is not a failure. Each cycle owes a kept copy again once its file is gone, or once a read-only file is writable. `kei verify`, `kei reconcile` and a change of download folder treat kept copies as saved.

The previous release's state is never modified. It is removed only after the new state was integrity-checked and a cycle listed every zone completely.

Keep secrets and provider identifiers out of logs and reports. See [diagnostic evidence](architecture/support.md) for redaction, offline collection, and interpretation limits.

## Safety contract catalog

Stable IDs connect safety rules to production owners and focused tests.
`scripts/check-contracts` rejects missing links in that chain.

| Contract | Owner | Required behavior |
|----------|-------|-------------------|
| `FILE_PUBLISH_NO_OVERWRITE` | `src/download/file/publication.rs`, `src/download/core_io.rs` | Publication never replaces an existing file unless replacement is authorized by exact recorded bytes. A no-replace collision succeeds only when the verified download and destination bytes are identical. |
| `REPLACE_REQUIRES_RECORDED_BYTES` | `src/sync_core/drain.rs` | A new iCloud version replaces a local copy only while the copy hashes to the SHA-256 kei recorded. A changed copy is kept and marked locally modified. |
| `ADOPTED_COPY_REPLACE_REQUIRES_EXPLICIT_IMPORT` | `src/sync_core/drain.rs`, `src/sync_core/metadata.rs` | A file sync adopted on its own is never replaced by a new iCloud version or rewritten in place by an embedded metadata write until `kei import-existing` or `kei reconcile --confirm-damage` hands it to kei. It is kept, downloads nothing, and is reported as not written by kei. Copies kei downloaded, adopted through `import-existing` or carried over from an earlier release keep their permission. |
| `READ_ONLY_COPY_IS_NEVER_REPLACED` | `src/sync_core/drain.rs`, `src/sync_core/metadata.rs`, `src/download/core_io.rs` | A copy without the owner write bit, or with the Windows read-only attribute, is never replaced or rewritten in place, whoever wrote it. It is checked when its batch is prepared and again just before a replacement is published, when a download that finds it read-only is discarded. It is kept, is reported as read-only, and is owed again once it is writable. |
| `NEW_PATHS_NEVER_SHARE_A_FOLDED_NAME` | `src/sync_core/plan.rs` | On every platform, a new path is chosen only when no path taken earlier in the batch, no copy row and no carried-over copy has the same key: the path in Unicode NFC, lower-cased and simply case-folded. A clash takes the next collision suffix, and a file on disk is adopted only when it is listed under the candidate's exact spelling. Paths already chosen keep their names, even when two share a key. |
| `POSITION_COMMITS_WITH_OBSERVATIONS` | `src/sync_core/state.rs` | A zone's sync position is written in the same transaction as the records of the page it covers. |
| `DOWNLOAD_FOLDER_MUST_HOLD_SAVED_COPIES` | `src/sync_core/mod.rs` | While the state records saved copies in the configured download folder, a cycle stops before reading iCloud or touching the folder when the folder is missing, unreadable or has no entries at all, or (on Unix) is on another filesystem than the last cycle saw and holds none of a sample of saved copies. Startup does not create or probe that folder. Downloads create folders only below an existing download folder on the filesystem the cycle started on, so a folder unmounted mid-cycle is not recreated and the cycle stops. The check is skipped when the folder setting changed. |
| `SYNC_NEVER_DELETES` | `src/sync_core/state.rs` | Replanning marks departed copies as no longer wanted; it never removes their rows or files. |
| `UNKNOWN_PROVIDER_IDENTITY_REMAINS_PENDING` | `src/sync_core/plan.rs` | A photo whose master record is unknown stays pending and is planned once the master arrives. |
| `UPGRADE_CLEANUP_REQUIRES_VALIDATED_STATE` | `src/sync_core/upgrade.rs` | The previous state file and its backups are removed only after the new state was integrity-checked and a cycle listed every zone without error. `kei reset state` removes the previous state file once its new state passed the integrity check; the backups still wait for that cycle. |
| `TEMP_FILE_DELETE_REQUIRES_DURABLE_OWNERSHIP` | `src/download/file/replacement_recovery.rs` | A prepared file is removed only while it is the exact inode kei created and still holds the bytes kei wrote; its folder is synced afterwards. |
| `METADATA_WRITES_REQUIRE_OPT_IN` | `src/download/metadata_pass/mod.rs` | The metadata pass runs only when `[metadata].embed` or `[metadata].sidecar` lists a field, and each output writes only the fields it lists. In a `config_version = 1` file, a writer switch must be on: album names and people enrich a writer and do not enable one. |
| `METADATA_EMBED_REWRITE_REQUIRES_STABLE_INPUT` | `src/download/metadata/prepared.rs` | Every embedded metadata rewrite prepares a uniquely owned sibling and replaces the media only while both the destination and prepared bytes match their approved fingerprints. |
| `HEIF_EMBED_REWRITE_REQUIRES_STABLE_INPUT` | `src/download/metadata/heif_writer.rs` | A HEIF-family embedded rewrite accepts tone-map insertion only when `dimg` and primary Exif `cdsc` relationships prove the exact target and no existing XMP owns that tone map, and replaces the media only while both files match their approved fingerprints. |
| `MOVIE_EMBED_REWRITE_PRESERVES_MEDIA` | `src/download/metadata/movie_layout.rs` | An XMP Toolkit movie rewrite is published only when every box outside the XMP packet, padding and the toolkit's `Cr8r` and `cprt` user data keeps its bytes, and every top-level box its offset. Any other change leaves the original and is recorded as a lasting refusal. |
| `XMP_GPS_ACCURACY_REQUIRES_MATCHING_LOCATION` | `src/download/metadata_pass/mod.rs` | A sidecar carries native horizontal accuracy only when the file's coordinates equal iCloud's and the file still holds the bytes kei downloaded. |
| `XMP_SIDECAR_REWRITE_REQUIRES_STABLE_INPUT` | `src/download/metadata/sidecar.rs` | An existing XMP sidecar is replaced only when it parses and its bytes still match the writer's initial read. |

### User guarantees

These IDs name what a user can rely on across cycles, restarts and upgrades. Each has a test that drives the real cycle; the `contract_…_killed_…` tests in `tests/kill_recovery.rs` also kill the real `kei sync` process at named points and run it again (see [the sync core](sync-core.md#delivery)).

| Contract | Owner | Required behavior |
|----------|-------|-------------------|
| `UPGRADE_KEEPS_SAVED_COPIES` | `src/sync_core/upgrade.rs` | An upgrade carries over every copy the previous state recorded whose file is still in place. The first cycle after it downloads none of them again and changes none of their files. |
| `RESTART_RESUMES_OWED_WORK` | `src/sync_core/state.rs` | A copy stops being owed only after its file was verified, published and its folder synced. A run that stops or is killed at any point leaves the rest owed, the next run finishes it without a partial file at a final path, and the run after that downloads nothing. A listing resumes from its last saved page. |
| `FAILED_COPY_NEVER_BLOCKS_OTHERS` | `src/sync_core/state.rs` | A copy that keeps failing never stops other copies from downloading in the same cycle. Failed copies whose retry time has come are tried in the same cycle as new work, and no copy waits behind a backlog of failures. |
| `REPEAT_CYCLE_IS_QUIET` | `src/sync_core/plan.rs` | With nothing changed in iCloud or in the settings, a cycle reads the feed from its saved position, plans nothing, looks nothing up and downloads nothing. |
| `METADATA_COMPLETES_AFTER_RESTART` | `src/sync_core/state.rs` | A copy's metadata stays owed until it is recorded as written or refused. After a restart kei recognises its own published rewrite from the receipt, never takes it for a local edit, and finishes the write. |

## Maintaining this guide

Update the existing owner, flow, or invariant when its meaning changes. Keep the contract IDs in this file: `scripts/check-contracts` checks them against production owners and tests. Put engine mechanics in [the sync core](sync-core.md), operator procedures in the relevant guide, and release history in the release notes.
