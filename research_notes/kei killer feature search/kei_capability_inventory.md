# kei capability inventory: the inside view for the killer-feature search

Scope: read-only study of `/home/user/kei` (branch at `0.31.0-dev`, last release v0.30.2) and of GitHub issues and milestones of `rhoopr/kei` on 2026-12-20. Paths are relative to `/home/user/kei`. Issue links are `https://github.com/rhoopr/kei/issues/N`. Nothing was built or run against an account. Size estimates are my inferences, not measured.

## 1. What do the charter, architecture, sync-core, AGENTS.md and CONTRIBUTING.md say about scope, non-goals and sign-off?

### Takeaway
kei's charter defines it as a "reliability-first local backup engine for cloud-hosted photos and videos" whose stated near-term rule is that no new product surface is prioritized until sync, recovery and reporting are "rock solid"; catalog query, provider expansion, destinations, UI and deletion are all named as "later". Any feature that adds a dependency, changes a public contract, weakens a safety contract or touches a live Apple account needs the owner's explicit agreement.

### Cited Findings
- Charter identity: "kei is a reliability-first local backup engine for cloud-hosted photos and videos. Today kei backs up iCloud Photos. The product direction is broader: source media from cloud services, keep a useful local catalog, and write files or exports that users can trust." — [docs/dev/product-charter.md:3-8](/home/user/kei/docs/dev/product-charter.md)
- "The default product promise is local backup, not photo management. kei should make a local archive safer and easier to operate before it grows into destructive cleanup, provider-to-provider sync, or downstream upload workflows." — [docs/dev/product-charter.md:15-17](/home/user/kei/docs/dev/product-charter.md)
- Principle: "Local file changes are opt-in... Rewriting, deleting, or pruning local files needs an explicit user action." — [docs/dev/product-charter.md:35-37](/home/user/kei/docs/dev/product-charter.md)
- Principle: "Provider quirks stay at provider boundaries. iCloud-specific behavior should not leak into the core model unless the risk is named and contained." — [docs/dev/product-charter.md:42-43](/home/user/kei/docs/dev/product-charter.md)
- Principle: "The local state database should become a supported catalog. It already tracks useful truth about assets, files, checksums, albums, libraries, and sync history. Future commands should expose that truth directly." — [docs/dev/product-charter.md:44-46](/home/user/kei/docs/dev/product-charter.md)
- Current focus: "No new product surface should be prioritized until normal sync, interrupted-run recovery, reporting, retry behavior, token safety, and support paths feel rock solid." and "Catalog query, provider expansion, destination work, UI, and deletion workflows are later." — [docs/dev/product-charter.md:50-52, 67-70](/home/user/kei/docs/dev/product-charter.md)
- Non-goals, verbatim: "A full photo manager UI." "Silent destructive sync." "iCloud-side deletion bundled into normal backup." "Chasing every inherited `icloudpd` flag..." "Treating private provider APIs as safe. If kei has to depend on them, the risk should be documented and guarded with tests." — [docs/dev/product-charter.md:72-80](/home/user/kei/docs/dev/product-charter.md)
- Four product decisions "decided on 2026-11-26 and are not reopened by implementation work": paths are stable; sync never deletes ("Pruning, if added, is a separate explicit command"); replace only untouched files; metadata writing is opt-in and separate. — [docs/dev/sync-core.md:5-12](/home/user/kei/docs/dev/sync-core.md)
- Size rule for the engine: "Keep the sync core small: one sync path, and only the tables listed under State. Prefer removing code to adding it. A change that adds a table, a second way to sync, or state kept only for one old release says in its pull request why the design needs it." A test fails when the tables differ from the documented list. — [docs/dev/sync-core.md:130-134](/home/user/kei/docs/dev/sync-core.md)
- Sign-off rule: "Get agreement before removing supported behavior, weakening safety coverage, changing a public contract, or adding a dependency. An explicit request from a maintainer covers the change it names." — [CONTRIBUTING.md, "Before you start"](/home/user/kei/CONTRIBUTING.md); repeated in [AGENTS.md, "Permissions"](/home/user/kei/AGENTS.md)
- "Live-provider and real host-service checks need explicit authorization and an isolated fixture." — [AGENTS.md, "Permissions"](/home/user/kei/AGENTS.md)
- Any change to a command, flag, config key, exit code, metric or output field changes `tests/data/public-surface.txt` and needs a `CHANGELOG.md` entry, or CI fails. — [AGENTS.md, "Code and docs"](/home/user/kei/AGENTS.md)
- 25 named safety contracts (20 in the catalog, 5 user guarantees) link rules to owner files and tests; `scripts/check-contracts` rejects a missing link. — [docs/dev/architecture.md, "Safety contract catalog"](/home/user/kei/docs/dev/architecture.md)
- Data-safety invariants: "Sync never deletes local files"; "Absence from a page is not deletion"; a zone position advances only in the transaction that records the page it covers. — [docs/dev/architecture.md:36-44](/home/user/kei/docs/dev/architecture.md)
- The roadmap source of truth is GitHub milestones; the charter names a `later` milestone for deferred work. — [docs/dev/product-charter.md:82-84](/home/user/kei/docs/dev/product-charter.md)

### Inferences
- The charter's long-term direction (multi-provider, catalog, exports) is friendly to candidates A, D and H. Its current-focus section is hostile to every candidate as a near-term priority. A killer feature needs an explicit owner decision to override "no new product surface".
- The cheapest candidates in governance terms are those that only read the existing catalog (D, M, parts of H, parts of F): no write to iCloud, no local file change, no new sync path.
- The most expensive in governance terms write to iCloud (C, I, K-by-upload): they collide with two non-goals at once (deletion, private APIs treated as safe) and need live-account qualification that only the owner can authorize.

### Gaps
- The charter mentions a `later` milestone; the milestone list today has no milestone with that name (open ones are numbered 1 to 6 plus `v0.31`). I did not find when it was renamed.
- GitHub Discussions (#245 local cleanup, #401 agent and catalog discovery, #134, #135, #137) hold the consolidated design threads. REST has no endpoint for repository discussions and GraphQL is refused here, so I could not read them.

## 2. What exactly is stored in the state database, and which iCloud record fields are kept?

### Takeaway
One SQLite file per account holds the trimmed CloudKit record of every photo and original (JSON, queryable with `json_extract`), albums, album memberships with a present/departed flag, queried smart-folder members, one row per local copy with two SHA-256 values, and one row per cycle. It holds current state only: no history, no times of change, no people, faces, memories or edit recipes.

### Cited Findings
- Tables (schema version 7): `kv`, `zones(zone, position, listed)`, `assets(zone, name, master, body, deleted, hidden, purged, sparse, link_zone, link_name, dirty)`, `masters(zone, name, body, purged)`, `albums(zone, name, parent, title, is_folder, deleted, folder)`, `memberships(zone, relation, album, asset, present)`, `smart_members(zone, folder, asset)`. — [src/sync_core/state.rs:37-103](/home/user/kei/src/sync_core/state.rs)
- `files` table, one row per local copy: `zone, asset, rendition, album, slot, path, size, checksum, sha256, state ('pending','adopt','done','failed','modified'), wanted, attempts, last_error, retry_at, pending_sha, pending_fields, source_sha, meta_dirty, meta_hash, meta_fields, may_replace, held ('not_written','read_only'), path_key, meta_temp`. — [src/sync_core/state.rs:123-152](/home/user/kei/src/sync_core/state.rs)
- Also `imported` (carried-over copies), `leftovers`, and `runs(id, started_at, finished_at, outcome, downloaded, failed, pending)`. — [src/sync_core/state.rs:154-191](/home/user/kei/src/sync_core/state.rs)
- "Stored records keep only the fields kei reads. Download URLs and wrapping keys are dropped; they expire, and the download step fetches current records instead." — [docs/dev/sync-core.md:36](/home/user/kei/docs/dev/sync-core.md); implemented in `stored_body` — [src/icloud/photos/feed.rs:670-692](/home/user/kei/src/icloud/photos/feed.rs)
- The complete list of requested and stored photo fields (`DESIRED_KEYS`): rendition resources and types (`resOriginalRes`, `resOriginalAltRes`, `resOriginalVidComplRes`, `resJPEGFullRes`, `resJPEGMedRes`, `resJPEGThumbRes`, `resVidFullRes`, `resVidMedRes`, `resVidSmallRes`, `resVidComplRes`, each with its `...FileType`), `itemType`, `filenameEnc`, `originalOrientation`, `isDeleted`, `dateExpunged`, `remappedRef`, `recordName`, `recordType`, `recordChangeTag`, `masterRef`, `assetDate`, `addedDate`, `isFavorite`, `isHidden`, `importedByDisplayNameEnc`, `importedByBundleIdentifierEnc`, `burstFlags`, `burstId`, `captionEnc`, `locationEnc`, `locationV2Enc`, `locationLatitude`, `locationLongitude`, `timeZoneOffset`, `keywordsEnc`, `extendedDescEnc`, `adjustmentTimestampEnc`, `containerId`, `itemId`. — [src/icloud/photos/queries.rs:17-67](/home/user/kei/src/icloud/photos/queries.rs)
- The feed additionally asks for `isSparsePrivateRecord`, `linkedShareRecordName`, `linkedShareZoneName`, `linkedShareZoneOwner`, and the album fields `albumNameEnc`, `albumName`, `albumType`, `parentId`. "iCloud returns only the fields a request names." — [src/icloud/photos/queries.rs:77-110](/home/user/kei/src/icloud/photos/queries.rs)
- Policy on what is requested: "Each one has a reader... A field with no reader is not requested; the catalog stores only these fields." — [src/icloud/photos/queries.rs:8-16](/home/user/kei/src/icloud/photos/queries.rs)
- Decoded metadata model (`AssetMetadata`): source, favorite, rating, latitude, longitude, altitude, timezone offset, title (`captionEnc`), description (`extendedDescEnc`), keywords, plus hidden and deleted flags. — [src/photo_metadata.rs:95-120](/home/user/kei/src/photo_metadata.rs), [src/icloud/photos/metadata.rs:25-53](/home/user/kei/src/icloud/photos/metadata.rs)
- The feed adapter emits five observation kinds only: `Asset`, `Master`, `Album`, `Membership`, `Purged`. — [src/icloud/photos/feed.rs:66-95](/home/user/kei/src/icloud/photos/feed.rs)
- Record types kei's own reference saw in a `changes/zone` listing of a ~7,300-photo library (42,787 records): `CPLAsset`, `CPLMaster`, `CPLAlbum`, `CPLContainerRelation`, `CPLFaceCrop` ("Face detection crop data"), `CPLLibraryInfo`, `CPLMemory` ("Memories feature data"), `CPLPerson` ("People identification data"), `CPLSuggestion`, `CPLSharedLibraryQuota`. "For photo sync, only CPLAsset and CPLMaster records need to be processed." — [docs/dev/synctoken-reference.md:346-363](/home/user/kei/docs/dev/synctoken-reference.md)
- The same reference notes that Shared Library `CPLAsset` records "lack some fields present in PrimarySync (e.g., `people` / `facesVersion` are absent)" and that a Shared Library asset carries a `deletedBy` field naming who removed it. — [docs/dev/synctoken-reference.md:1164-1168](/home/user/kei/docs/dev/synctoken-reference.md)
- `CPLLibraryInfo` carries library-wide counters including `photosCount`, `videosCount`, `albumsCount`, `memoriesCount`. — [docs/dev/synctoken-reference.md:1059-1075](/home/user/kei/docs/dev/synctoken-reference.md)
- What is not kept, stated by the maintainer in #1388: `assets.deleted` and `assets.purged` hold the current stage "with no time for either. A photo recovered from Recently Deleted leaves no trace"; `memberships.present` and `albums.deleted` hold current values only; `runs` has "Nothing about deletions". "kei sees each of these changes in the feed, but it keeps only the current picture." — [#1388](https://github.com/rhoopr/kei/issues/1388), [#1310](https://github.com/rhoopr/kei/issues/1310)
- Two hashes per saved copy: `sha256` is of the file as it is now recorded; `source_sha` is of the downloaded bytes before any embedded metadata write. `kei manifest` exports them as `local_checksum` and `download_checksum`. — [src/sync_core/state.rs:134, 142](/home/user/kei/src/sync_core/state.rs), [docs/manifest.md:28-52](/home/user/kei/docs/manifest.md)
- "iCloud does not give a content checksum that kei can compare with. The SHA-256 kei records is of the file it saved." — [docs/how-sync-works.md:52](/home/user/kei/docs/how-sync-works.md); same point in [docs/dev/architecture.md:28](/home/user/kei/docs/dev/architecture.md)

### Inferences
- Notable Apple data available per photo today without any new request: capture date and zone offset, date added to iCloud, favorite, hidden, deleted and its expunge date, caption, description, keywords, location (encrypted plist plus plain lat/long), orientation, burst ID and flags, merged-duplicate pointer (`remappedRef`), the importing app's name and bundle ID (for example WhatsApp), item type, filename, album membership and album tree, every rendition's size and iCloud checksum, edit timestamp.
- Not available without new fields and a re-listing: people and faces, memories, sharing state (`lastSharedDate`, `shareCount`), edit recipes (adjustment data), place names (unless `locationV2Enc` holds them, which the repo does not document), `deletedBy`.
- Because bodies are trimmed to `DESIRED_KEYS` at storage time, adding a field means every zone must be listed again from the start to backfill it. That costs requests but no re-download (`kei reset sync-token` already does this).
- The people records plausibly arrive in the same `changes/zone` pages kei already reads and discards (they are in the reference's record-type list), which conflicts in spirit with the user doc's statement below. See Gaps.

### Gaps
- `docs/metadata.md:104` says "`people`... Currently always empty: iCloud's person names are not in the change feed", while `docs/dev/synctoken-reference.md:360` lists `CPLPerson` as a record type seen in `changes/zone`. The repo does not document the fields of `CPLPerson` or `CPLFaceCrop`, or how a face links to an asset, so I cannot tell whether names are recoverable. This needs a live check.
- The contents of `locationV2Enc` are not documented in the repo (reverse geocoded place names are possible but unconfirmed).
- I did not measure state database size per photo. #1388 says "Users have reported oversized state databases".

## 3. What commands, flags, outputs, metrics, notifications and report fields exist?

### Takeaway
kei has 15 top-level commands, a 20-column manifest export, a versioned JSON report, a health file, `/healthz` and `/metrics` over HTTP, and a notification script with five cycle-level events. Every output today is per cycle or per file; nothing is per change ("this photo was added to album X").

### Cited Findings
- Commands: `sync`, `login` (with `get-code`, `submit-code`), `list albums|libraries`, `password`, `reset` (`state`, `sync-token`, `session`, `leftovers`), `migrate-state`, `config setup|show`, `status` (`--downloaded --failed --pending --leftovers`), `doctor` (`--json --live`), `support-export`, `manifest --format json|csv`, `import-existing`, `verify --checksums`, `reconcile` (`--dry-run --inspect-path --confirm-damage`), `service run`. — [tests/data/public-surface.txt:7-118](/home/user/kei/tests/data/public-surface.txt), [docs/commands.md:5-21](/home/user/kei/docs/commands.md)
- Config keys (33, plus `config_version`): auth, `data_dir`, `download.*` (directory, folder structures, threads, bandwidth limit), `filters.*` (albums, exclude, libraries, date range, smart_folders, unfiled), `metadata.embed`, `metadata.sidecar`, `notifications.script`, `photos.*`, `report.json`, `server.bind`, `server.port`, `ui.*`, `watch.interval`, `watch.notify_systemd`. — [tests/data/public-surface.txt:120-154](/home/user/kei/tests/data/public-surface.txt)
- Notification script events: `2fa_required`, `sync_started`, `sync_complete`, `sync_failed`, `session_expired`, with env vars `KEI_ASSETS_SEEN`, `KEI_BACKUP`, `KEI_BACKUP_REASONS`, `KEI_BYTES_DOWNLOADED`, `KEI_DOWNLOADED`, `KEI_ELAPSED_SECS`, `KEI_EXIF_FAILURES`, `KEI_FAILED`, `KEI_ICLOUD_USERNAME`, `KEI_INTERRUPTED`, `KEI_MESSAGE`, `KEI_REPORT_JSON`. — [tests/data/public-surface.txt:167-185](/home/user/kei/tests/data/public-surface.txt), [src/notifications.rs:12-35](/home/user/kei/src/notifications.rs)
- Notifier limits: scripts run through `/bin/sh` with a 30-second timeout, at most 8 at once, and "Notification scripts do not run on Windows". — [src/notifications.rs:81, 118, 122-133](/home/user/kei/src/notifications.rs)
- Metrics: counters for downloads, failures, bytes, EXIF failures, full-enumeration reason, session expirations, interrupted cycles; gauges for cycle duration, health, and catalog counts and bytes by status (`saved`, `owed`, `failed`, `locally_modified`, `needs_you`). — [tests/data/public-surface.txt:187-220](/home/user/kei/tests/data/public-surface.txt)
- `kei manifest` columns: `library, asset_id, version, local_path, album, size_bytes, local_checksum, status, selected, is_deleted, deleted_at, imported_by_name, imported_by_bundle_id, created_at, added_at, filename, download_checksum, media_type, album_name, albums`. It "reads the state database only. It doesn't contact iCloud". — [tests/data/public-surface.txt:222-250](/home/user/kei/tests/data/public-surface.txt), [docs/manifest.md:3-5](/home/user/kei/docs/manifest.md)
- `report.json` (version "8") has status, `backup` complete or incomplete with reasons, scope and scope reasons, metadata owed and refused counts, options, stats, failed assets, `needs_you` counts. `health.json` has `last_sync_at`, `last_success_at`, `consecutive_failures`, `last_error`. — [tests/data/public-surface.txt:252-360](/home/user/kei/tests/data/public-surface.txt)
- The HTTP server (axum) "serves `/healthz` and `/metrics`. It starts only in watch mode, after kei signs in, and listens on `0.0.0.0:9090` by default." — [docs/monitoring.md:75](/home/user/kei/docs/monitoring.md); axum is already a dependency — [Cargo.toml `[dependencies]`](/home/user/kei/Cargo.toml)
- Metadata output is opt-in. Fields: `capture-date`, `orientation`, `rating`, `location`, `description`, `title`, `keywords`, `albums`, `people`, written as embedded EXIF/XMP or `.xmp` sidecars. Writers: XMP Toolkit for JPEG/TIFF/PNG/MOV/MP4, kei's own byte-preserving item writer for HEIC/HEIF/AVIF, sidecar only for RAW. — [docs/metadata.md:13, 82-121](/home/user/kei/docs/metadata.md)
- "`people` | People | `iptcExt:PersonInImage` | Currently always empty: iCloud's person names are not in the change feed". — [docs/metadata.md:104](/home/user/kei/docs/metadata.md)
- Exit codes 0, 1, 2, 3 (sign-in or 2FA), 4 (Apple refused the account), 5 (some copies failed), 129, 130, 143. — [tests/data/public-surface.txt:156-165](/home/user/kei/tests/data/public-surface.txt)
- Smart folders kei knows: `Favorites`, `Videos`, `Live`, `Panoramas`, `Time-lapse`, `Slo-mo`, `Bursts`, `Screenshots`, `Hidden`, `Recently Deleted`. — [docs/configuration.md:235](/home/user/kei/docs/configuration.md)
- v0.30 removed rendition size selection: "kei saves every full-resolution original, edit and RAW/JPEG pair"; it also removed `kei install`, `kei uninstall`, `kei service status`, `--recent`, `filename_exclude`. — [docs/removed-settings.md:18-48, 113](/home/user/kei/docs/removed-settings.md)

### Inferences
- The notification script plus `KEI_REPORT_JSON` is the only extension point today. Users already chain it to MQTT and Home Assistant by hand (#634).
- kei downloads no thumbnails or medium renditions any more, so any feature that wants small images (a web gallery, embeddings on a low-power NAS) must derive them from originals or re-add a download path.

### Gaps
- None material; the public surface file is generated from the code and checked by a test.

## 4. Does kei write to iCloud today? Which endpoints does it call?

### Takeaway
No. Every CloudKit call in production code is a read (`zones/list`, `changes/zone`, `records/query`, `internal/records/query/batch`, `records/lookup`) plus media GETs; there is no `records/modify` anywhere in `src/`. A write path would be new code against an untested private endpoint.

### Cited Findings
- CloudKit endpoints in production code: `changes/zone` — [src/icloud/photos/feed.rs:165](/home/user/kei/src/icloud/photos/feed.rs); `records/query` — [feed.rs:349](/home/user/kei/src/icloud/photos/feed.rs); `internal/records/query/batch` (counts) — [feed.rs:386](/home/user/kei/src/icloud/photos/feed.rs); `records/lookup` — [feed.rs:409](/home/user/kei/src/icloud/photos/feed.rs); `zones/list` — [src/icloud/photos/mod.rs:301](/home/user/kei/src/icloud/photos/mod.rs); the service root is `{ckdatabasews}/database/1/com.apple.photos.cloud/production/{private|shared}` — [mod.rs:152](/home/user/kei/src/icloud/photos/mod.rs)
- Sign-in endpoints: `idmsa.apple.com/appleauth/auth` (`signin/init`, `signin/complete`, `verify/trusteddevice/securitycode`) and `setup.icloud.com/setup/ws/1` (`/validate`, `/accountLogin`) — [src/auth/twofa.rs:478, 530](/home/user/kei/src/auth/twofa.rs), [src/auth/endpoints.rs](/home/user/kei/src/auth/endpoints.rs)
- A search of `src/icloud` and `src/auth` for `modify` finds no production use; the string `records/modify` appears nowhere in `src/` or `docs/`. — grep over [src/](/home/user/kei/src), 2026-12-20
- The maintainer states it in #1388: "Recovery stays in Apple's Recently Deleted, on the user's device. kei writes nothing to iCloud." — [#1388](https://github.com/rhoopr/kei/issues/1388)
- The planned mechanism from the project's first month, never built: "deleted via CloudKit API call to `/records/modify` setting `isDeleted: 1` on the CPLAsset record (same mechanism as `--delete-after-download`)". — [#30](https://github.com/rhoopr/kei/issues/30)
- `recordChangeTag` is already requested and stored for every record. — [src/icloud/photos/queries.rs:44](/home/user/kei/src/icloud/photos/queries.rs)
- The auth response parser reads one web service only: `Webservices { ckdatabasews }`. — [src/auth/responses.rs:143-147](/home/user/kei/src/auth/responses.rs)
- The README credits the API knowledge: "kei's iCloud support builds on reverse-engineering from icloud-photos-downloader." — [README.md:158](/home/user/kei/README.md)

### Inferences
- A soft delete through `records/modify` would need the record's change tag, which kei already stores, so the data side of candidate C is in place; the transport, error handling, tests and live qualification are not.
- A soft delete sets `isDeleted`, which moves the photo to Recently Deleted. By the maintainer's reading in #1310, iCloud removes it for good about 30 days later, so the operation would be reversible in Apple's own UI for a window. This is the main safety argument available to candidate C.

### Gaps
- Whether Apple's web `records/modify` still accepts `isDeleted` writes for Photos in 2026, and whether it frees storage before the 30 days end, is not established anywhere in the repo.

## 5. How fast and cheap is a quiet cycle, what is the minimum watch interval, and could kei react within a minute?

### Takeaway
The minimum `[watch].interval` is 60 seconds (default under `kei service run` is 24 hours). A quiet cycle is a handful of small requests: one session validation on waking, then per library one indexing-state query and one `changes/zone` page, plus one read per selected search-index smart folder. So the code supports roughly minute-level reaction; there is no push channel, and nothing in the repo measures Apple's tolerance for 1,440 cycles a day.

### Cited Findings
- `WATCH_INTERVAL_RANGE: 60..=86_400` seconds. — [src/config/resolve.rs:202-203](/home/user/kei/src/config/resolve.rs); documented at [docs/configuration.md:157](/home/user/kei/docs/configuration.md)
- "`kei service run`... syncs, waits for `[watch].interval` (once a day when no interval is set)". — [docs/background-sync.md:3](/home/user/kei/docs/background-sync.md)
- Contract `REPEAT_CYCLE_IS_QUIET`: "With nothing changed in iCloud or in the settings, a cycle reads the feed from its saved position, plans nothing, looks up no records and downloads nothing. It still reads iCloud's indexing state and each selected smart folder that comes from iCloud's search index, such as Screenshots." — [docs/dev/architecture.md, user guarantees](/home/user/kei/docs/dev/architecture.md); test asserts one page, zero lookups, zero downloads — [src/sync_core/tests/cycle.rs:6-32](/home/user/kei/src/sync_core/tests/cycle.rs)
- A new photo costs only its own work: the test asserts exactly two record lookups (asset and master) and one download. — [src/sync_core/tests/cycle.rs:34-51](/home/user/kei/src/sync_core/tests/cycle.rs)
- Indexing state is "read once per zone per cycle" through a `records/query` for `CheckIndexingState`. — [src/sync_core/indexing.rs:1-13](/home/user/kei/src/sync_core/indexing.rs), [src/icloud/photos/library.rs:173-196](/home/user/kei/src/icloud/photos/library.rs)
- After the idle wait the session lock is re-acquired and the session validated again. — [src/startup/session.rs:438-503](/home/user/kei/src/startup/session.rs)
- Favorites, Hidden, Recently Deleted, Videos and Live "are derived from stored fields, so quiet cycles stay quiet. Screenshots, Panoramas, Slo-mo, Time-lapse and Bursts are read from iCloud's index for each selected folder every cycle". — [docs/dev/sync-core.md:74](/home/user/kei/docs/dev/sync-core.md)
- kei does not call `changes/database` (the one-call "did anything change in any zone" check its own reference describes); it reads `changes/zone` per selected zone. — grep of [src/](/home/user/kei/src) finds no production use; design described at [docs/dev/synctoken-reference.md:1360-1380](/home/user/kei/docs/dev/synctoken-reference.md)
- #1310 on precision: "A stored time would be when kei noticed, not when it happened. It can only be as precise as the sync interval. `kei service run` syncs once a day by default." — [#1310](https://github.com/rhoopr/kei/issues/1310)
- Indexing interference: some libraries report indexing as `RUNNING` "for weeks", during which search-index smart folders wait. — [#1372](https://github.com/rhoopr/kei/issues/1372), [docs/dev/sync-core.md, "Indexing"](/home/user/kei/docs/dev/sync-core.md)

### Inferences
- For an event-driven feature (candidate E) the worst-case latency with `interval = 60` is about one minute plus cycle time plus however long the phone takes to upload the change to iCloud. Album membership and favorite changes arrive as `CPLContainerRelation` and `CPLAsset` records in the same page, so they are visible in that one request.
- Triggers on user albums and favorites are derived from stored fields and stay cheap. Triggers on Screenshots or Bursts need the search-index query each cycle and stall while iCloud indexes.

### Gaps
- No wall-clock measurement of a quiet cycle exists in the repo (the metric `kei_sync_cycle_duration_seconds` exists but no published number).
- Phone-to-iCloud upload latency and Apple's rate limiting of frequent polling are not documented in the repo. Past issues show Apple-side throttling and 421 or 503 responses (#199, #654), but not a polling budget.

## 6. What performance claims can the code support?

### Takeaway
The code supports three factual claims: later syncs read only changes (one request per library when nothing changed, against a full listing of every photo for a tool that enumerates each run), downloads run in parallel (default 10, up to 64) with record lookups pipelined ahead, and every step is resumable after a kill. The README headline says "fast, parallel" but the repo holds no benchmark against icloudpd or anything else.

### Cited Findings
- Incremental feed: each cycle reads `changes/zone` from the saved position; "Without one, `changes/zone` enumerates the whole zone". — [docs/dev/sync-core.md:42](/home/user/kei/docs/dev/sync-core.md)
- kei's own measured comparison for a 7,300-photo library: full scan "~75 calls" in every scenario; incremental 1 call when nothing changed, 2 calls for 1 or 100 photos added (those incremental figures include a `changes/database` call kei does not make). — [docs/dev/synctoken-reference.md:1376-1380](/home/user/kei/docs/dev/synctoken-reference.md)
- Each `changes/zone` call returns up to 200 records; a ~7,300-photo library was 42,787 records. — [docs/dev/synctoken-reference.md:174, 346](/home/user/kei/docs/dev/synctoken-reference.md)
- Parallelism: `[download].threads` default 10 (1 when a bandwidth limit is set), range 1 to 64. — [src/config/defaults.rs:33-37](/home/user/kei/src/config/defaults.rs), [src/config/resolve.rs:199](/home/user/kei/src/config/resolve.rs)
- Pipelining: "Owed copies are grouped into batches of 50 photos, and each batch looks up its current records for download URLs while the batch before it downloads, so no slot waits for a lookup". — [docs/dev/sync-core.md:44](/home/user/kei/docs/dev/sync-core.md); `ASSETS_PER_BATCH = LOOKUP_BATCH / 2` with `LOOKUP_BATCH = 100` — [src/sync_core/drain.rs:27](/home/user/kei/src/sync_core/drain.rs), [src/icloud/photos/feed.rs:31](/home/user/kei/src/icloud/photos/feed.rs)
- Resumability: "kei saves each page and the new position together, so an interrupted listing continues where it stopped"; a partial `.kei-tmp` download resumes if the next sync starts within an hour; "after a crash or a kill the next sync finishes the owed copies, and the one after that downloads nothing". — [docs/how-sync-works.md:9, 68](/home/user/kei/docs/how-sync-works.md)
- Retry schedule: up to 3 more tries within a download, one fresh URL per cycle, then the next three cycles, then hourly doubling to daily. — [docs/how-sync-works.md:56-60](/home/user/kei/docs/how-sync-works.md)
- A first-sync cost: "On a first sync, planning waits until the whole library has been listed, so downloads start only after that." — [docs/how-sync-works.md:10](/home/user/kei/docs/how-sync-works.md)
- No benchmark: a search of `README.md` and `docs/*.md` for "benchmark", "times faster", "x faster" and "faster than" finds nothing. — grep of [README.md](/home/user/kei/README.md) and [docs/](/home/user/kei/docs)
- A known performance problem: "Embedding metadata in MOV files reads about ten times the input size". — [#1232](https://github.com/rhoopr/kei/issues/1232)

### Inferences
- The defensible headline is "a daily sync of an unchanged 100,000-photo library is one small request per library", not a throughput number.
- The first sync is not obviously faster than a tool that starts downloading while it lists, since kei lists everything before the first download.

### Gaps
- No measured throughput (photos per minute, MB/s) and no head-to-head run with icloudpd in the repo.

## 7. Which open issues and milestones already point at a candidate, and what did the maintainer or review bots say?

### Takeaway
The roadmap is 46 open issues of hardening and fidelity work. The only candidate-adjacent items are a deletion alert and change log (#1388, opened today), catalog metadata in the manifest (#708), a generic webhook (#482), ADP support (#1088, deferred), and Shared Library albums (#1089). Earlier proposals for iCloud deletion, a catalog query command, pruning, public share links and native MQTT were all closed or moved to discussions.

### Cited Findings
- Repo numbers on 2026-12-20: 167 stars, 18 forks, 46 open issues, created 2026-02-01, 92 releases; v0.30.0 (2026-12-06) has 139 release-asset downloads, v0.30.1 102, v0.30.2 87. — `gh api repos/rhoopr/kei` and `/releases`, [repo](https://github.com/rhoopr/kei)
- Open milestones: "1. Safety and maintenance" (0 open), "2. Quieter, scriptable unattended runs" (10), "3. Large-library performance" (2), "4. Metadata fidelity" (5), "5. Library management" (7; "Each issue needs a design against the owner map and safety contracts before code"), "6. Platform and sign-in expansion" (2; "Each needs a design covering provider risk before code"), "v0.31" (19). — [milestones](https://github.com/rhoopr/kei/milestones)
- #1388 "Tell the user when photos are deleted in iCloud, and keep a log of library changes": proposes a deletion alert, an append-only change log table and `kei log`. "This came out of a research spike on a 'time machine' feature. The larger parts of that idea are out of scope." Out of scope there: rewinding the library as a folder view (needs #884; "earlier edits are not kept"), restoring into iCloud by upload ("Apple documents web upload to a personal library as JPEG only... a private write API, which the charter lists as a non-goal"), kei recovering from Recently Deleted itself ("That writes to iCloud and is untested"). — [#1388](https://github.com/rhoopr/kei/issues/1388)
- #708 "Expose catalog asset metadata in `manifest --format json`" (user request, milestone 2): asks for favorite, hidden, title, description, keywords, media subtype, burst ID, lat/long/altitude, zone offset, orientation. "Reading kei's SQLite directly works today but reaches past the supported interface into a schema that's explicitly free to change." A user offered a PR; the maintainer sequenced it after #699 (JSON conventions). — [#708](https://github.com/rhoopr/kei/issues/708), [#699](https://github.com/rhoopr/kei/issues/699)
- #589 "Add first local catalog query command" closed not planned 2026-10-01: "First establish a frequent question that status and streaming manifest cannot answer adequately; no general query language or photo UI is planned." It "does not... permanently rule out a future evidence-backed proposal." — [#589](https://github.com/rhoopr/kei/issues/589)
- #368 "`kei agent-context` for machine-readable CLI shape" moved to discussion #401 "Agent and local catalog discovery". — [#368](https://github.com/rhoopr/kei/issues/368)
- #482 "Add a bounded generic webhook notification backend" (milestone 2): "Explicit non-goals: No desktop backend, native MQTT, Home Assistant discovery, or separate Discord/ntfy/Gotify adapters in this issue or release." — [#482](https://github.com/rhoopr/kei/issues/482); the MQTT request came from a user running three instances wired into Home Assistant — [#634](https://github.com/rhoopr/kei/issues/634)
- iCloud-side deletion history: #28 auto-delete closed not planned; #30 keep-icloud-recent-days moved to a discussion with the maintainer's objection: "The 'already downloaded' check depends on the state DB being accurate, which means a corrupted or reset DB could cause data loss on iCloud." — [#28](https://github.com/rhoopr/kei/issues/28), [#30](https://github.com/rhoopr/kei/issues/30). The migration guide lists `--auto-delete`, `--delete-after-download`, `--keep-icloud-recent-days` as "Not supported." — [docs/migration-from-icloudpd.md:228-230](/home/user/kei/docs/migration-from-icloudpd.md)
- Local pruning: #591 closed not planned ("no command is planned until deletion, selection and uncertainty evidence is trustworthy"); #1258 open, "Offer a supported way to release copies kei no longer selects". — [#591](https://github.com/rhoopr/kei/issues/591), [#1258](https://github.com/rhoopr/kei/issues/1258)
- Shared content: #101 "Download from public iCloud sharing links": "a fundamentally different API surface... closer to building a separate tool than extending the existing download pipeline... out of scope for the current roadmap." #1089 investigates albums in Shared Library zones and says "Legacy invite-based Shared Albums are a different feature"; it "needs authorized live accounts". — [#101](https://github.com/rhoopr/kei/issues/101), [#1089](https://github.com/rhoopr/kei/issues/1089)
- #1088 ADP support: an advisory review bot (labelled "Advisory · DeepSeek V4.1 Flash") posted "Product Review: Defer... it is a new authentication flow, not a current-focus reliability repair" and "Code Validation: Not confirmed". The same bot on #1089: "Product Review: Address... as a bounded, evidence-only investigation." — [#1088](https://github.com/rhoopr/kei/issues/1088), [#1089](https://github.com/rhoopr/kei/issues/1089)
- Metadata fidelity backlog: #797 (sidecars omit available standard metadata), #799 (stale sidecars), #801 (native movie metadata), #803, #804. — [#797](https://github.com/rhoopr/kei/issues/797)
- Other library-management items: #884 hardlink design, #559 cross-library dedup (opt-in, "should not dedup by filename alone"), #1310 deletion stage in the manifest. — [#884](https://github.com/rhoopr/kei/issues/884), [#559](https://github.com/rhoopr/kei/issues/559), [#1310](https://github.com/rhoopr/kei/issues/1310)
- Keyword searches of all issues for "MCP" (only #368), "FUSE", "S3", "memories", "sharedstreams", "Home Assistant add-on", "people faces" return no feature request for those candidates. — `gh api search/issues?q=repo:rhoopr/kei+...`, 2026-12-20

### Inferences
- User pull is visible for exactly three candidate-adjacent things: catalog metadata as data (#708, two users), notifications into home automation (#634, #212), and correct handling of duplicates and bursts for Immich users (#1372, #1148). No user has asked in issues for iCloud deletion since the discussions were opened, for other providers, for a GUI, or for other iCloud services.
- The maintainer's recorded objection to iCloud deletion is specific and answerable: it is about trusting the state DB as proof of a local copy. A design that re-hashes the file on disk at delete time, rather than trusting a row, addresses that exact point.

### Gaps
- Discussion threads were unreadable (see section 1), so reaction counts and user demand expressed there are missing.
- All open issues show zero thumbs-up reactions, so issues give no ranking signal.

## 8. What current weaknesses would a launch expose?

### Takeaway
A wave of new users would hit the Apple account requirements first (ADP off, device-based 2FA, no security keys), then the pre-release churn (92 releases in under 11 months, v0.30 removed settings and commands), then unverified storage on the NFS and SMB shares NAS users commonly use. Two data-correctness bugs are fixed only on the unreleased 0.31 branch.

### Cited Findings
- "kei is pre-release software, and a new minor version can change how it works." — [README.md:18-19](/home/user/kei/README.md)
- Account requirements: ADP off ("Turning it off removes end-to-end encryption for Photos and the other data ADP protects"), iCloud web access on, 2FA codes to a trusted Apple device (SMS-only not supported), no FIDO security keys, Apple ID password required (no app-specific passwords). — [docs/sign-in.md:11-17](/home/user/kei/docs/sign-in.md), [README.md:23-24](/home/user/kei/README.md)
- ADP support is open and bot-reviewed "Defer". — [#1088](https://github.com/rhoopr/kei/issues/1088)
- Apple periodically requires a new 2FA code; unattended runs stop or wait until the user supplies one (`kei login get-code` / `submit-code`). A browser page for codes is an open low-priority idea. — [docs/sign-in.md:61-92](/home/user/kei/docs/sign-in.md), [#481](https://github.com/rhoopr/kei/issues/481)
- Private API dependence, by the charter's own words a risk ("Treating private provider APIs as safe" is a non-goal), with a history of Apple-side breakage: #704 (a shared album zone made every sync fail with HTTP 400 until patched), #199 (421 Misdirected Request, 49 comments), #951 (frequent indexing responses in October 2026). — [#704](https://github.com/rhoopr/kei/issues/704), [#199](https://github.com/rhoopr/kei/issues/199), [#951](https://github.com/rhoopr/kei/issues/951)
- Open data-safety issues in the `v0.31` milestone (described as "Issues whose fixes have merged into dev/0.31"): #1321 "Sync and import-existing can match a file to the wrong photo by name and size, so a photo goes missing or is overwritten"; #1372 merged duplicates and burst frames saved whenever iCloud's index is not ready ("in some libraries is most of the time"); #1307 an upgrade downloading copies again; #1325, #1260 download-folder mix-ups. — [#1321](https://github.com/rhoopr/kei/issues/1321), [#1372](https://github.com/rhoopr/kei/issues/1372), [#1307](https://github.com/rhoopr/kei/issues/1307)
- Storage: only local filesystems are supported for the download folder; "NFS, SMB/CIFS or FUSE mount... may work; nobody has tested them"; the data directory on a network filesystem is unsupported; exFAT/FAT on macOS is refused. — [docs/storage.md:12-16](/home/user/kei/docs/storage.md)
- "kei's support for Synology is not tested on a real NAS." — [docs/docker.md:215](/home/user/kei/docs/docker.md)
- Platform gaps: macOS binaries "are not signed by Apple"; Linux binaries are glibc only (no Alpine/musl); no 32-bit ARM image; notification scripts do not run on Windows. — [docs/install.md:51, 59, 67](/home/user/kei/docs/install.md), [src/notifications.rs:122-133](/home/user/kei/src/notifications.rs)
- Churn: v0.30 replaced the sync engine, removed size selection, `kei install`, `--recent`, and nine metadata switches; upgrade support from v0.26 and earlier is to be dropped in v0.32. — [docs/removed-settings.md:9-48](/home/user/kei/docs/removed-settings.md), [#1373](https://github.com/rhoopr/kei/issues/1373)
- By default a photo in three albums is saved three times. — [README.md:119](/home/user/kei/README.md)
- The HTTP server listens on `0.0.0.0:9090` by default. — [docs/monitoring.md:75](/home/user/kei/docs/monitoring.md)
- 36 of the 46 open issues were filed by the maintainer (`rhoopr`); the other 10 come from 6 users. The repo has 2 watchers. — open-issue list and `gh api repos/rhoopr/kei`, [issues](https://github.com/rhoopr/kei/issues)

### Inferences
- The ADP requirement is the single largest adoption ceiling for a privacy-minded self-hosting audience, and it is also the precondition of every candidate, since all of them ride the same web session.
- A star spike before v0.31 ships would send new users to a release (v0.30.2) with a known wrong-match bug (#1321). Sequencing a launch after 0.31 is the obvious mitigation.
- One maintainer plus a strict contract regime means throughput for a large new surface is limited; candidates measured in months compete directly with the hardening backlog.

### Gaps
- I did not verify which v0.31 fixes are merged on this branch beyond the milestone description and the `[Unreleased]` changelog.
- Number of affected users for the ADP requirement is unknown from the repo.

## 9. What would each candidate (A to O) require?

### Takeaway
Cheap (days to about two weeks) and within the charter's direction: D-lite (MCP or query over the catalog), M (duplicate and clutter report), F (hash manifest with an external timestamp), N-lite (Unraid template, Home Assistant add-on, a status page), E built on #1388's change log. Medium (weeks) and needing live-account research: H (people, memories), G (Shared Albums), C (verified iCloud deletion, which also needs a charter decision). Expensive (months) or against the charter: A, B, I, J, K, L, O, a GUI.

### Cited Findings

**A. Other cloud providers**
- Has: the charter's stated direction ("source media from cloud services"), a `source` label on `AssetMetadata` ("Currently \"icloud\""), provider-agnostic file publication, metadata writers and reports. — [docs/dev/product-charter.md:6-8](/home/user/kei/docs/dev/product-charter.md), [src/photo_metadata.rs:101](/home/user/kei/src/photo_metadata.rs)
- Missing: a provider abstraction. The only traits are `PhotosSession` (HTTP transport), `DownloadClient`, `SrpTransport` and a manifest row writer. Nine non-test files in `src/sync_core/` import `crate::icloud`; the engine takes a concrete `PhotoLibrary`; the schema's `assets`/`masters` rows hold raw CloudKit JSON and indexes read `$.fields.burstId.value` and `$.fields.remappedRef.value.recordName`. — [src/sync_core/mod.rs:32-33](/home/user/kei/src/sync_core/mod.rs), [src/sync_core/state.rs:68-69](/home/user/kei/src/sync_core/state.rs), grep of `src/` for `trait`
- Touches: charter "provider expansion... later"; `UNKNOWN_PROVIDER_IDENTITY_REMAINS_PENDING`, `POSITION_COMMITS_WITH_OBSERVATIONS` would need provider-neutral restatement; the sync-core size rule.

**B. Other iCloud services (Drive, Notes, Contacts)**
- Has: full Apple sign-in (SRP, trusted-device 2FA, saved session, re-auth), CloudKit transport with retry, the service/watch/health/notification shell. — [src/auth/](/home/user/kei/src/auth), [docs/dev/sync-core.md:93-95](/home/user/kei/docs/dev/sync-core.md)
- Missing: everything service-specific. Only `ckdatabasews` is parsed from the web-services map; the container is hard-coded to `com.apple.photos.cloud`; the catalog is photo-shaped (assets, masters, renditions, albums). — [src/auth/responses.rs:143-147](/home/user/kei/src/auth/responses.rs), [src/icloud/photos/mod.rs:152](/home/user/kei/src/icloud/photos/mod.rs)
- Touches: the charter's scope sentence ("photos and videos"), private-API non-goal, public contract (new commands and config).

**C. Explicit iCloud deletion after a verified local copy**
- Has: per-file recorded SHA-256 and `kei verify --checksums`; `files.state`, `wanted`, `held`, `may_replace`; `recordChangeTag` stored per record; date filters; album and smart-folder selection; `--dry-run` conventions; a 30-day Recently Deleted window on Apple's side per #1310. — [src/sync_core/state.rs:123-152](/home/user/kei/src/sync_core/state.rs), [docs/how-sync-works.md:52](/home/user/kei/docs/how-sync-works.md)
- Missing: any write to iCloud (section 4); a content proof against iCloud ("iCloud's checksum identifies a version, not the bytes, so kei cannot check a download's bytes against iCloud"); live qualification. — [docs/dev/architecture.md:28](/home/user/kei/docs/dev/architecture.md)
- Touches: non-goal "iCloud-side deletion bundled into normal backup" (an explicit, separate command is not literally excluded, but "deletion workflows are later"); non-goal on private APIs; the maintainer's state-DB objection in #30; AGENTS.md live-provider authorization; #1388's line "kei writes nothing to iCloud". — [docs/dev/product-charter.md:70, 76](/home/user/kei/docs/dev/product-charter.md), [#30](https://github.com/rhoopr/kei/issues/30)

**D. MCP server, query interface, semantic search**
- Has: a SQLite catalog with full trimmed records, albums and memberships; `kei manifest` (offline, streaming, JSON/CSV); an axum HTTP server already in the binary; the charter principle that the DB "should become a supported catalog". — [docs/manifest.md:3-5](/home/user/kei/docs/manifest.md), [docs/dev/product-charter.md:44-46](/home/user/kei/docs/dev/product-charter.md)
- Missing: a stable read schema (today "explicitly free to change" per #708's reporter), any MCP or query code, any image analysis, embeddings or thumbnails (only full-size originals are saved since v0.30). — [#708](https://github.com/rhoopr/kei/issues/708), [docs/removed-settings.md:113](/home/user/kei/docs/removed-settings.md)
- Touches: #589 was closed not planned pending "a frequent question that status and streaming manifest cannot answer"; a new public surface; semantic search needs an ML dependency (sign-off) and CPU on NAS hardware.

**E. Automation hooks and webhooks**
- Has: notification script with 5 cycle-level events; `memberships.present`; `isFavorite` in the stored body; a 60-second minimum interval and a quiet cycle of a few requests; #482 (generic webhook) and #1388 (change log, deletion event) already filed. — sections 3 and 5
- Missing: per-change events. "kei... keeps only the current picture. It cannot say what changed". The observation commit would need to compare old and new rows and record durable events. — [#1388](https://github.com/rhoopr/kei/issues/1388)
- Touches: `POSITION_COMMITS_WITH_OBSERVATIONS` (events must commit with the page), `REPEAT_CYCLE_IS_QUIET`, redaction rules, the sync-core "new table" rule, #482's explicit non-goals (no MQTT, no Home Assistant discovery), notifier limits (30 s timeout, 8 concurrent, no Windows).

**F. Cryptographic timestamp proofs**
- Has: `sha256` and `source_sha` per saved copy, exported as `local_checksum` and `download_checksum`; `kei verify --checksums`; `runs` rows per cycle. — [docs/manifest.md:28-52](/home/user/kei/docs/manifest.md)
- Missing: any timestamping client or Merkle aggregation; an outbound call to a non-Apple service (kei contacts only Apple today). — [Cargo.toml `[dependencies]`](/home/user/kei/Cargo.toml)
- Touches: dependency sign-off; the limit that the hash proves the bytes kei saved, not bytes Apple attests; an embedded metadata write changes `sha256` (the pre-write hash survives as `source_sha`). — [docs/dev/architecture.md:28](/home/user/kei/docs/dev/architecture.md)

**G. iCloud Shared Albums**
- Has: nothing that reads them. `zones/list` "also returns share-link bundles (`CMM-{UUID}`) and shared-album zones (`SharedCollection-{UUID}`), which carry no album index", and kei filters both out. — [src/icloud/photos/mod.rs:95-101](/home/user/kei/src/icloud/photos/mod.rs)
- Evidence the data is near: in mid-2026 a `SharedCollection-<uuid>` zone appeared in the private database and an album query against it returned HTTP 400 "Index has invalid data"; adding a photo to a shared album marks the personal `CPLAsset` with `lastSharedDate`, `sharedSyncSharingStateEnc`, `shareCount`. — [#704](https://github.com/rhoopr/kei/issues/704), [docs/dev/synctoken-reference.md:1037-1057](/home/user/kei/docs/dev/synctoken-reference.md)
- Touches: live-account research with authorization; #101's verdict on public links ("closer to building a separate tool"); Shared Library (which kei does support through `SharedSync-*` zones) is a different feature. — [docs/dev/sync-core.md:70](/home/user/kei/docs/dev/sync-core.md)

**H. More Apple metadata (people, faces, captions, keywords, Memories, places)**
- Has: captions, descriptions, keywords, location, favorite, dates, albums captured and written to XMP or sidecars; a `people` field wired through the config, the writer (`iptcExt:PersonInImage`) and ownership tracking, but always empty. — [docs/metadata.md:95-105](/home/user/kei/docs/metadata.md), [src/photo_metadata.rs:14, 36](/home/user/kei/src/photo_metadata.rs)
- Missing: parsing of `CPLPerson`, `CPLFaceCrop`, `CPLMemory` records (seen in the feed, discarded); a table for them; a re-listing to backfill. — [docs/dev/synctoken-reference.md:357-361](/home/user/kei/docs/dev/synctoken-reference.md)
- Touches: the "field with no reader is not requested" minimization policy and #942; privacy of face data; metadata contracts (`METADATA_WRITES_REQUIRE_OPT_IN`); #708 and #797 are the adjacent open requests.

**I. Moving a library between Apple IDs**
- Has: one state DB per account; complete originals, edits, Live Photo pairs and album data for the source side.
- Missing: any upload. #1388 records that "Apple documents web upload to a personal library as JPEG only". — [#1388](https://github.com/rhoopr/kei/issues/1388)
- Touches: the charter's "provider-to-provider sync, or downstream upload workflows" come after backup; private write API non-goal.

**J. FUSE or on-demand mount**
- Has: a planned path, size and rendition for every copy before it is downloaded (`files` rows in `pending`), and fetch-on-demand plumbing (`records/lookup` for fresh URLs, then download). — [docs/dev/sync-core.md:42-44](/home/user/kei/docs/dev/sync-core.md)
- Missing: a filesystem layer (new dependency, different on Linux, macOS, Windows), a cache, read-path semantics. kei's own storage doc lists FUSE mounts as unverified for its download folder. — [docs/storage.md:13](/home/user/kei/docs/storage.md)
- Touches: the product promise ("local backup"); dependency sign-off; platform gaps.

**K. Full-fidelity restore into Photos.app**
- Has: originals, rendered edits, RAW pairs, Live Photo pairs, albums, favorites, captions, keywords, hidden flag, capture and added dates.
- Missing: edit recipes (only `adjustmentTimestampEnc` is requested; "earlier edits are not kept"), people, memories, any macOS-specific code (no PhotoKit or AppleScript). — [src/icloud/photos/queries.rs:63](/home/user/kei/src/icloud/photos/queries.rs), [#1388](https://github.com/rhoopr/kei/issues/1388)
- Touches: "downstream upload workflows" later; macOS only.

**L. Built-in offsite replication**
- Has: `sync_complete` notification with `KEI_REPORT_JSON`, so users can chain restic or rclone today; checksums for verification.
- Missing: any destination other than a local folder. The safety contracts rest on local filesystem behavior (no-replace publish, directory fsync), and network filesystems are unverified or unsupported. — [docs/storage.md:12-16](/home/user/kei/docs/storage.md)
- Touches: charter "destination work... later"; dependency sign-off.

**M. Duplicate and clutter reports**
- Has: `remappedRef` (duplicates Apple merged) and `burstId`/`burstFlags` with indexes; the count `merged_or_burst_left_out` logged per zone; smart folders Screenshots, Bursts, Panoramas and others read from iCloud's index into `smart_members`; the importing app per photo (`imported_by_bundle_id`); size per rendition; SHA-256 per file (exact duplicates are a `GROUP BY`); `kei verify` lists "No longer selected, still on disk". — [src/sync_core/state.rs:66-69](/home/user/kei/src/sync_core/state.rs), [src/sync_core/runner.rs:626](/home/user/kei/src/sync_core/runner.rs), [#1258](https://github.com/rhoopr/kei/issues/1258)
- Missing: a report command; perceptual similarity (new dependency); any action on the result (local release is #1258, iCloud deletion is candidate C).
- Touches: read-only if it stays a report; #1372 is an open bug in the same area.

**N. Packaging (GUI, NAS packages, add-ons)**
- Has: Homebrew tap; release archives for macOS arm64 and x86_64, Linux x86_64 and aarch64, Windows x86_64 with checksums and GitHub build attestations; Docker image for amd64 and arm64 with a healthcheck; a setup wizard (`kei config setup`); Synology Container Manager docs. — [docs/install.md:5-49](/home/user/kei/docs/install.md), [docs/docker.md:3, 211-282](/home/user/kei/docs/docker.md)
- Missing: any GUI or web UI; Synology SPK, Unraid template, TrueNAS app, Home Assistant add-on (none in the repo or issues); Apple code signing; `kei install` was removed in v0.30.
- Touches: non-goal "A full photo manager UI" (a setup and status page is not a photo manager, but "UI... later"); #481 (browser page for 2FA codes) is open, low priority.

**O. Digital legacy handover**
- Has: a plain-file archive, manifest, verify, support export.
- Missing: everything specific (no handover packaging, encryption for a recipient, or dead-man trigger). No issue mentions it.
- Touches: outside the charter's stated audience and promise.

### Inferences
Rough sizes, assuming the owner approves scope and that work meets the repo's contract-and-test bar (which roughly doubles naive estimates):

| Candidate | What exists | Rough size | Main blockers |
|---|---|---|---|
| A. Other providers | Charter direction only; core is CloudKit-shaped | Months (core refactor plus one provider) | "Provider expansion later"; engine size rule |
| B. Other iCloud services | Sign-in and transport | Weeks per service for a plain export; months with kei's guarantees | Outside "photos and videos"; private APIs |
| C. Verified iCloud delete | Hashes, change tags, verify, selection | 2 to 4 weeks of code, plus live qualification | Charter non-goal wording; first write to iCloud; owner-only live tests |
| D. MCP or query over catalog | Catalog, manifest, HTTP server | Days to 2 weeks (read-only); semantic search adds weeks and a dependency | #589 "not planned"; schema becomes a public contract |
| E. Per-change hooks | 60 s interval, quiet cycle, script events, #1388, #482 | 1 to 3 weeks on top of #1388's change log | New table; event durability contract; no push |
| F. Timestamp proofs | SHA-256 per file, manifest | Days to 2 weeks | New dependency and third-party network call; proves local bytes only |
| G. Shared Albums | Nothing; zones filtered out | Weeks to months, research first | Unknown API; live accounts |
| H. People, memories, places | Field plumbing for `people`; records seen in feed | 2 to 6 weeks, research first | Undocumented record formats; privacy; re-listing |
| I. Move between Apple IDs | Source side only | Months; may be infeasible | No upload path; JPEG-only web upload |
| J. FUSE mount | Planned paths, on-demand URL lookup | Weeks to months | New dependency per OS; not a backup |
| K. Restore to Photos.app | Media and most metadata | Weeks (import kit) to months (fidelity) | No edit recipes; macOS only |
| L. Offsite replication | Hook to chain tools | Weeks | "Destination work later"; duplicates restic and rclone |
| M. Duplicate and clutter report | Merged, burst, screenshot, app, size, hash data | Days to 1 week (exact and Apple-flagged); weeks with perceptual hashing | Report only unless paired with C or #1258 |
| N. Packaging | CLI, Docker, Homebrew | Days per template or add-on; 1 to 2 weeks for a status and 2FA page; months for a GUI app | UI non-goal; unsigned macOS binary |
| O. Digital legacy | Plain archive | Days (kit) to weeks | Outside charter |

- Three candidates compose into one story using data kei already holds: M finds reclaimable clutter (Apple-merged duplicates, unpicked burst frames, screenshots, per-app imports such as WhatsApp, largest videos), `kei verify --checksums` proves the local copy, and C frees the iCloud storage. The report half is days of read-only work; the delete half is the charter decision.
- D-lite and #708 are the same work seen from two sides: a stable, documented read schema over the catalog. An MCP server is then a thin wrapper.
- E depends on #1388's change log; with it, "run X when a photo is added to album Y" is a filter over rows the engine would already write.

### Gaps
- All sizes are estimates from reading code, not from prototypes.
- For G, H and C the deciding facts (record formats, write endpoint behavior) live in Apple's private API and cannot be established from the repo.
- I did not inspect competing tools; whether each candidate is novel is for the prior-art researcher.

## 10. What does kei have that competitors likely lack (as facts about the code)?

### Takeaway
kei's distinctive assets are engineering facts: a change-feed sync with transactional positions, a no-overwrite and never-delete file discipline backed by 25 named contracts and kill-the-process tests, two SHA-256 values per file, a queryable catalog holding Apple's own metadata, and safe embedded metadata writers for HEIC and video. Whether competitors lack each one was not checked here.

### Cited Findings
- Change-feed sync: positions commit in the same SQLite transaction as the records they cover; a quiet cycle reads one page per library and downloads nothing. — [docs/dev/sync-core.md:14-16](/home/user/kei/docs/dev/sync-core.md), [src/sync_core/tests/cycle.rs:6-32](/home/user/kei/src/sync_core/tests/cycle.rs)
- Never deletes and never overwrites what it did not write: `SYNC_NEVER_DELETES`, `FILE_PUBLISH_NO_OVERWRITE`, `REPLACE_REQUIRES_RECORDED_BYTES`, `READ_ONLY_COPY_IS_NEVER_REPLACED`. — [docs/dev/architecture.md, contract catalog](/home/user/kei/docs/dev/architecture.md)
- Contract-to-test enforcement: 25 contract IDs, 49 clause entries in `docs/dev/contract-clauses.toml` each linked to tests, checked by `scripts/check-contracts`. — [docs/dev/architecture.md, "Maintaining this guide"](/home/user/kei/docs/dev/architecture.md), [docs/dev/contract-clauses.toml](/home/user/kei/docs/dev/contract-clauses.toml)
- Kill-recovery tests "kill the real `kei sync` process at named points and run it again"; the source has 17 `kill_point::reached` sites. — [docs/dev/architecture.md, "User guarantees"](/home/user/kei/docs/dev/architecture.md), [tests/kill_recovery.rs](/home/user/kei/tests/kill_recovery.rs)
- Test volume: 2,794 `#[test]`/`#[tokio::test]` attributes across `src/` and `tests/`; 16 fuzz targets; a released-binary upgrade test; a CI job for exFAT, NFS and SMB. — grep counts 2026-12-20, [fuzz/fuzz_targets](/home/user/kei/fuzz/fuzz_targets), [tests/behavioral/released_upgrade.rs](/home/user/kei/tests/behavioral/released_upgrade.rs), [docs/storage.md:8](/home/user/kei/docs/storage.md)
- Download verification before publication: size against iCloud's figure, non-empty, not an HTML or JSON error page, magic bytes for 11 media types, flush, no-replace publish, directory fsync, then SHA-256 recorded. — [docs/how-sync-works.md:43-50](/home/user/kei/docs/how-sync-works.md)
- Offline integrity commands: `kei verify --checksums`, `kei reconcile`, `kei status`, `kei manifest`, `kei doctor`, `kei support-export` (redacted). — [docs/commands.md:5-21](/home/user/kei/docs/commands.md)
- Unmounted-drive guard: a cycle stops before reading iCloud when the download folder looks unmounted or emptied (`DOWNLOAD_FOLDER_MUST_HOLD_SAVED_COPIES`). — [docs/dev/architecture.md, contract details](/home/user/kei/docs/dev/architecture.md)
- A byte-preserving HEIC/HEIF/AVIF XMP writer and checked JPEG, PNG, TIFF, MOV, MP4 rewrites, with sidecar fallback. — [docs/metadata.md:82-121](/home/user/kei/docs/metadata.md)
- Shared Library support, including personal-library stand-ins that link into the shared zone. — [docs/dev/sync-core.md:70](/home/user/kei/docs/dev/sync-core.md)
- Apple-side facts in the catalog that files do not carry: importing app, date added, favorite, hidden, deletion state and expunge date, Apple-merged duplicates, burst picks, album tree. — [src/icloud/photos/queries.rs:17-67](/home/user/kei/src/icloud/photos/queries.rs)
- Headless operations: watch mode, systemd notify, health file, `/healthz`, Prometheus metrics, JSON report, notification script, 2FA code hand-off without a terminal, OS keyring or encrypted-file password storage. — [docs/monitoring.md:3-9](/home/user/kei/docs/monitoring.md), [docs/background-sync.md:28](/home/user/kei/docs/background-sync.md)
- Single static-ish Rust binary (bundled SQLite, rustls), about 122,000 lines of Rust in `src/` of which about 34,000 are in test files. — [Cargo.toml](/home/user/kei/Cargo.toml), `wc -l` 2026-12-20
- Signed provenance for releases: "Releases from v0.30.0-beta.3 on also carry a GitHub build attestation." — [docs/install.md:49](/home/user/kei/docs/install.md)

### Inferences
- These assets are trust assets, not excitement assets. They matter most as the precondition for a feature where trust is the whole product: deleting from iCloud after proof of a local copy (C), or proofs about files (F). A tool without recorded hashes, never-overwrite discipline and kill-tested recovery could not credibly offer C.
- The catalog's Apple-only facts (importing app, merged duplicates, burst picks, deletion state) are the raw material for M, D and E and are available today without any new request to Apple.

### Gaps
- No competitor code was read, so "competitors lack this" is unverified for every item. The icloudpd migration guide implies icloudpd has `--auto-delete`, `--delete-after-download` and `--keep-icloud-recent-days`, which kei lacks. — [docs/migration-from-icloudpd.md:228-230](/home/user/kei/docs/migration-from-icloudpd.md)
