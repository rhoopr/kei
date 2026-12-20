# Prior art and competitive landscape for kei "killer feature" candidates (state as of December 2026)

Method notes for the report writer:

- Every claim below was checked against a page fetched or searched on 2026-12-20. Star counts and versions are as shown on those pages that day.
- Direct page fetches worked only for github.com in this session. rclone.org, apps.apple.com and lobehub.com could not be fetched (not on the session's network allowlist). Claims about Parachute, PhotoSync, IFTTT, Apple support pages, Ente docs, MacRumors and similar come from search-result extracts of those pages, not from a full read. They are marked "(search extract)". The rclone claims were verified against the same doc file on GitHub.
- "Inference" items are my own reasoning, not sourced facts.
- kei's own behavior is cited from the repository files (README.md, docs/metadata.md, CHANGELOG.md), read locally.

## For each candidate, which existing tools already cover it, and how completely?

### Takeaway

Of the 15 candidates, six are plainly taken (C free up storage, J mount, L offsite replication, M cleanup, N packaging, and most of D as a crowd of small MCP servers), six are partly taken with real gaps (A, B, E, H, K, O), and three have no working headless tool at all (G shared albums on a server, I Apple ID to Apple ID move, F timestamp proofs). The single largest verified hole is G: icloudpd's shared-albums request has been open since December 2024, the only script that does it has 1 star and cannot run unattended, and Apple rebuilt Shared Albums in iOS 27 as full-resolution albums stored in iCloud.

### Cited Findings

#### Baseline: the tools named in the brief, with current version, size and scope

- icloudpd: 12.6k stars, 899 forks, latest release v1.36.2. README lists three modes: Copy (default), Sync (`--auto-delete`) and Move (`--keep-icloud-recent-days`, deletes photos in iCloud), plus Live Photos, RAW, `--watch-with-interval`, `--set-exif-datetime`. "Developed and maintained by volunteers (we are always looking for help)." [icloudpd README](https://github.com/icloud-photos-downloader/icloud_photos_downloader)
- icloudpd shipped seven releases between 2026-11-03 and 2026-12-12 after a gap from 2025-09-01 to 2026-05-29. Recent additions: `--prune-orphans` for shared libraries and FIDO security-key sign-in (1.33.0, 2026-11-03); `--xmp-sidecar-only`, `--webui-host` (1.34.0, 2026-11-21); opt-in read-only JSON status API `--webui-api` and `--delete-list FILE` to delete listed assets from iCloud (1.35.0, 2026-11-27); `--auto-delete` now "tracks files by iCloud asset ID and deletes unchanged, uniquely owned files only after two complete scans" (1.36.0, 2026-12-09); multiple user configurations in one command (1.32.0, 2025-08-29). No entries in the last 12 versions for shared albums, people or faces, MCP, or an incremental sync token. [icloudpd CHANGELOG](https://github.com/icloud-photos-downloader/icloud_photos_downloader/blob/master/CHANGELOG.md)
- docker-icloudpd (boredazfcuk): about 3.0k stars, 1,007 commits. Sends "Telegram, Prowl, Pushover, WebHook, DingTalk, Discord, openhab, IYUU, WeCom, msmtp & Signal notifications", re-authenticates MFA through Telegram, converts HEIC to JPG, uploads each downloaded file to Nextcloud. README states "ADP must be disabled for this container to work." [docker-icloudpd README](https://github.com/boredazfcuk/docker-icloudpd)
- icloud-photos-sync (steilerDev): 502 stars, GPL-3.0, 1,917 commits. Features include "Advanced Data Protection supported", the iCloud Shared Photo Library, a web UI installable as a PWA with push notifications, "Safe deletes", Influx and Prometheus metrics, and "Archiving: keep an album locally forever and, optionally, delete its non-favorite photos from iCloud to free up storage". Limits: only the still of a Live Photo is synced (issue #121), security keys are not supported, files are named by iCloud checksum until a planned v6, Node.js 26+, no Windows. [icloud-photos-sync README](https://github.com/steilerDev/icloud-photos-sync)
- osxphotos: 4.1k stars. "Tested on Ubuntu Linux and macOS. Many features are only available on macOS." Reads the local Photos library database, not iCloud. README states "OSXPhotos cannot read shared albums on macOS 26.x." [osxphotos README](https://github.com/RhetTbull/osxphotos)
- pyicloud (timlaing fork): 198 stars. Services: "Account, Find My, Calendar, Contacts, iCloud Drive, Photos, Hide My Email, Reminders, and Notes", docs also list Mail and Invites. Photos can be "browse, sync, upload, and modify the photo library". Ships an `icloud` CLI. Shared albums and ADP are not mentioned. [pyicloud README](https://github.com/timlaing/pyicloud)
- rclone: the iclouddrive backend (added v1.69) has a `service = photos` option. "iCloud Photos is read-only. Upload, delete, rename, and move operations are not supported." It exposes `PrimarySync` and `SharedSync-XXXX` libraries with albums and folders below, including Live Photo `.MOV` companions. "Advanced Data Protection is supported", with "Access iCloud Data on the Web" on. [rclone iclouddrive docs on GitHub](https://github.com/rclone/rclone/blob/master/docs/content/iclouddrive.md)
- rclone's iCloud Photos (read only) support was listed as new in v1.74.0. [rclone v1.74.0 release thread](https://forum.rclone.org/t/rclone-release-v1-74-0/53734) (search extract)
- rclone users report iCloud Photos listing problems in 2026: "Index has invalid data" errors, a `PrimarySync` listing error, and a September 2026 report of a cold listing returning 66 of 68 photos. [Index has invalid data thread](https://forum.rclone.org/t/sync-to-icloud-gives-index-has-invalid-data-errors/53852); [PrimarySync listing error](https://forum.rclone.org/t/error-when-trying-to-list-contents-of-primarysync-directory-in-icloud-photos/54028.md); [not listing all files](https://forum.rclone.org/t/backend-icloud-photos-not-listing-all-files-difference-between-cold-listing-and-parallel-fetch-count/54259) (search extracts)
- mandarons/icloud-docker: 1.9k stars, 851 commits. Syncs iCloud Drive and iCloud Photos, download only ("It does not upload the local files to the server (yet)"), with filters, hard-link dedup, Discord, Telegram, Pushover, email and webhook notifications, an optional web UI for 2FA, a recycle bin, and hardware security key sign-in. Usage statistics are collected by default. Notes, Contacts and other services are not covered. [icloud-docker README](https://github.com/mandarons/icloud-docker)
- Immich: 122.7k stars. README lists facial recognition and clustering, "Search by metadata, objects, faces, and CLIP", shared albums and partner sharing. It does not mention importing or syncing from iCloud Photos. [Immich README](https://github.com/immich-app/immich)
- immich-go: 7.3k stars. Sources: `from-google-photos` (Takeout), `from-icloud` ("a specialized command for iCloud Photos takeouts", reading album structure and creation dates from the CSV files), `from-picasa`, `from-immich`, `from-folder`. README warns "This is an early version, not yet extensively tested." These are one-shot archive imports, not a continuous sync from iCloud. [immich-go README](https://github.com/simulot/immich-go)
- immich-go v0.32.0 is dated June 25, 2026 and targets Immich v3.0.0. [DreamHost guide](https://www.dreamhost.com/guides/immich/google-photos-to-immich/) (search extract)
- Parachute Backup (Parachute Apps, LLC; Mac app plus a separate iPhone and iPad app; one-time purchase): backs up the full iCloud Photos library "including Shared Albums" and chosen iCloud Drive folders to external drives, NAS and SMB or SFTP mounts, Google Drive, OneDrive and S3 buckets with a custom endpoint. Keeps originals, adjustment data and current edits. Read-only toward iCloud. Manual, scheduled or Shortcuts-driven. Restore is copying folders back with Finder. Listed prices differ: $4.99 (US Mac listing), $3.99 (mobile), and $14.99 in one review. [Mac App Store listing](https://apps.apple.com/app/parachute-backup/id6748614170); [mobile listing](https://apps.apple.com/app/id6749824842); [MacSources review](https://macsources.com/parachute-backup-review/) (search extracts)
- Parachute reviews include a report that backups do not resume and that it "fails with more than 20,000 photos"; a version note says Photos backups now follow library deletions unless a Deleted folder keeps the items. [App Store listing](https://apps.apple.com/app/parachute-backup/id6748614170) (search extract)
- PhotoSync (touchbyte): an iOS and Android transfer app. Sends device photos to NAS (FTP, SMB, WebDAV, SFTP), S3-compatible storage (premium), and photo services including Google Photos; "fully supports transferring from iCloud Shared albums". It runs on the phone and is not a headless iCloud library backup. [PhotoSync site](https://photosync-app.com/); [App Store listing](https://apps.apple.com/app/id415850124) (search extracts)
- iMazing: version 3.7.0, updated Dec 9, 2026. It reads photos from the connected device "without relying on iCloud or syncing with Photos". No result showed it downloading iCloud Photos or shared albums from iCloud. [iMazing photos transfer](https://imazing.com/features/iphone-photos-transfer); [iMazing guide](https://imazing.com/guides/how-to-manage-and-transfer-photos-between-iphone-ipad-and-computer) (search extracts)
- Apple's transfer service (privacy.apple.com): sends a copy of iCloud Photos to another service; the documented destination is Google Photos. Takes three to seven days, sometimes up to 30. "You can't export photo or video data from iCloud while Advanced Data Protection for iCloud is turned on". Not available for child or Managed Apple Accounts. [Apple support 118257](https://support.apple.com/118257) (search extract)
- Google's page on that transfer lists shared albums, Live Photos and photo stream content among the things that do not move, and says the transfer does not remove anything from iCloud. [Google Photos help](https://support.google.com/photos/answer/10502587) (search extract)
- Apple also offers the reverse, Google Takeout to "Apple - iCloud Photos"; Motion Photos, Live Photos and Memories are not transferred, and it does not work with ADP on. [Apple support 120924](https://support.apple.com/120924) (search extract)
- kei itself (for comparison): requires ADP off and does not support security keys or SMS-only codes. [kei README](https://github.com/rhoopr/kei/blob/main/README.md)

#### A. One tool for every cloud photo library

- Google closed the Photos Library API scopes that backup tools used, effective March 31, 2025; the replacement Picker API exposes only photos the user selects by hand. [Google Photos API updates](https://developers.google.com/photos/support/updates) (search extract)
- gphotos-sync tutorial author, dated 2025-05-31: "this method no longer works!" and "the only way to backup your photos now is using Google Takeout, but that is neither incremental nor useful." [Raymii tutorial](https://raymii.org/s/tutorials/Local_incremental_Google_Photos_backup_on_Ubuntu.txt) (search extract)
- SyncBack's vendor removed Google Photos backup on 31 March 2025 "as Google removed API access". [2BrightSparks notice](https://help.2brightsparks.com/support/solutions/articles/43000336183-backup-your-google-photos-not-supported-) (search extract)
- rclone users report the same: without the old access "I cannot use rclone (or anything else except google takeout...) to backup my Google Photos." [rclone forum](https://forum.rclone.org/t/google-photos-no-longer-allowing-rclone-access-to-all-photos-any-workarounds-why-not-add-this-feature-to-gphotosdl/54310.md) (search extract)
- Samsung Gallery sync with OneDrive ended September 30, 2026. [Microsoft support](https://support.microsoft.com/en-us/onedrive/changes-to-samsung-gallery-sync-and-onedrive) (search extract)
- Amazon Photos: the only tool found is the `amazon-photos` Python package (MIT), cookie-based, self-described as "Undocumented API, current endpoints valid Dec 2023". [PyPI amazon-photos](https://pypi.org/project/amazon-photos) (search extract)
- rclone is the one open source tool that already reads iCloud Photos (read-only, v1.74), iCloud Drive, OneDrive and a restricted Google Photos backend from one binary. [rclone iclouddrive docs](https://github.com/rclone/rclone/blob/master/docs/content/iclouddrive.md); [rclone googlephotos](https://rclone.org/googlephotos) (second is a search extract)
- Commercial multi-cloud: MultCloud runs cloud-to-cloud jobs on its servers; its own iCloud Photos page lists "preset pairs only (iCloud Photos to Google Drive), must keep browser open, no schedules". PicBackMan is a desktop bulk uploader and migration tool (paid plans from $99 per year per one review) for Google Photos, Flickr, SmugMug, Dropbox, OneDrive and others. Mylio syncs device to device and does not pull from iCloud, Google Photos or Amazon Photos as sources. [MultCloud tool page](https://www.multcloud.com/jp/online-tools/backup-icloud-photos-to-google-drive-iw.html); [PicBackMan](https://picbackman.com/); [Mylio](https://mylio.com/features/auto-photo-backup/) (search extracts)
- immich-go covers the "takeout archive" route for both Google Photos and iCloud, into Immich only. [immich-go README](https://github.com/simulot/immich-go)

#### B. Whole Apple account backup

- pyicloud (timlaing) is a library and CLI over Account, Find My, Calendar, Contacts, Drive, Photos, Hide My Email, Reminders, Notes, Mail and Invites. It is an API, not a backup product. [pyicloud README](https://github.com/timlaing/pyicloud)
- mandarons/icloud-docker covers Drive and Photos only. [icloud-docker README](https://github.com/mandarons/icloud-docker)
- A Docker image, ricariel/icloud-backup, does a one-way backup of iCloud Drive and iCloud Notes to a WebDAV server such as Nextcloud, runs alongside icloudpd and reuses its Apple session; locked notes cannot be read. [Docker Hub](https://hub.docker.com/r/ricariel/icloud-backup) (search extract)
- An npm package, icloud-backup, "automatically downloads your iCloud Drive & Photos to the local filesystem". [npm](https://npmjs.com/package/icloud-backup) (search extract)
- Parachute covers Photos and Drive folders. [Mac App Store listing](https://apps.apple.com/app/parachute-backup/id6748614170) (search extract)
- Apple's own guidance is manual per app: export Contacts as vCard or archive, export calendars, copy files. [Apple support 108306](https://support.apple.com/en-qa/108306) (search extract)
- Messages: imessage-exporter is a Rust CLI that exports the local Messages database to txt or html on a Mac with Full Disk Access. It does not read iCloud. [imessage-exporter README](https://raw.githubusercontent.com/ReagentX/imessage-exporter/develop/README.md) (search extract)
- Health: several iPhone apps export Apple Health data to CSV or JSON on the device. [Health Export app listing](https://apps.apple.com/gb/app/health-export-health-data-csv-export-tool/id1115567069) (search extract)
- Lockout demand evidence is anecdotal: Apple Community threads such as "How to recover photos from a permanently disabled iCloud account?" and "Unable to access 10 years of iCloud files after Apple locked my Apple Account". [thread 256195592](https://discussions.apple.com/thread/256195592); [thread 256183853](https://discussions-jp-prz.apple.com/thread/256183853) (search extracts)

#### C. Free up iCloud storage safely

- icloudpd has a Move mode: "Downloads new photos from iCloud and deletes the photos from iCloud (requires the --keep-icloud-recent-days option)". [icloudpd README](https://github.com/icloud-photos-downloader/icloud_photos_downloader)
- icloudpd 1.35.0 added `--delete-list FILE`, which deletes listed assets from iCloud; 1.33.1 and 1.36.x carry delete-safety fixes (Live Photos kept in iCloud with `--skip-live-photos`, assets with unrepresentable dates treated as having no creation date). [icloudpd CHANGELOG](https://github.com/icloud-photos-downloader/icloud_photos_downloader/blob/master/CHANGELOG.md)
- icloud-photos-sync: "Archiving: keep an album locally forever and, optionally, delete its non-favorite photos from iCloud to free up storage". [icloud-photos-sync README](https://github.com/steilerDev/icloud-photos-sync)
- Parachute and rclone are read-only toward iCloud Photos. [rclone docs](https://github.com/rclone/rclone/blob/master/docs/content/iclouddrive.md); [Parachute listing](https://apps.apple.com/app/parachute-backup/id6748614170) (second is a search extract)
- Risk evidence: Macworld warns a downgrade can leave media inaccessible and "you must have everything downloaded and backed up first"; a user who downgraded to free storage lost access and was told the photos "are probably gone". [Macworld](https://www.macworld.com/article/3322502/icloud/how-to-restore-missing-photos-after-downgrading-icloud-storage.html) (search extract)

#### D. Local AI access (MCP, semantic search)

- sweetrb/apple-photos-mcp: 74 stars, 205 commits. macOS only, reads the Photos library through osxphotos, needs Full Disk Access. Search is by keywords, people, albums, ML labels, place names, GPS radius, dates, aesthetic score and OCR text; no CLIP or embedding search. Read-only by default, eight opt-in write tools via AppleScript. [apple-photos-mcp](https://github.com/sweetrb/apple-photos-mcp)
- "photos-mcp": a read-only MCP server over a local folder downloaded from iCloud Photos with icloudpd, with search by date, camera, GPS, place, content labels and OCR text; registered for Claude Desktop and Claude Code. [Glama listing](https://glama.ai/mcp/servers/hzakrikfzq) (search extract)
- tao-clstr icloud-mcp-server: covers Photos (view, search, OCR) plus other iCloud services through iCloud web services, can run on a Linux VPS; listing marked unvalidated. [LobeHub listing](https://lobehub.com/mcp/tao-clstr-icloud-mcp-server) (search extract, page not fetchable)
- ios_mcp indexes photos from a USB-connected iPhone into ChromaDB for natural-language queries. [ios_mcp](https://github.com/harshaneigapula/ios_mcp) (search extract)
- Immich has at least three MCP servers exposing its CLIP smart search (barryw/ImmichMCP, drolosoft/immich-photo-manager, whitehara/immich-mcp). [ImmichMCP](https://github.com/barryw/ImmichMCP); [immich-photo-manager](https://mcpservers.org/servers/drolosoft/immich-photo-manager) (search extracts)
- Immich itself ships CLIP search, faces and OCR (OCR on mobile arrived with 3.0). [Immich README](https://github.com/immich-app/immich); [AlternativeTo on Immich 3.0](https://alternativeto.net/news/2026/7/immich-3-0-adds-non-destructive-editing-and-ocr-on-mobile-workflows-and-improved-backups/) (second is a search extract)

#### E. Automation hooks (album or favorite as trigger, webhooks)

- IFTTT's iOS Photos service has a "New photo added to album" trigger. It is a polling trigger that needs the IFTTT iOS app; checks run about every 5 minutes for Pro and hourly for free accounts. A published applet pairs it with a webhook action. [IFTTT iOS Photos](https://ifttt.com/ios_photos); [applet](https://ifttt.com/applets/rXEdT2eU-send-webhook-request-and-notification-for-new-ios-photo) (search extracts)
- docker-icloudpd sends webhook and chat notifications on sync events, and a Telegram message can start a sync. These are run-level events, not per-album rules. [docker-icloudpd README](https://github.com/boredazfcuk/docker-icloudpd)
- mandarons/icloud-docker sends webhook notifications and sync summaries. [icloud-docker README](https://github.com/mandarons/icloud-docker)
- Immich 3.0 (July 1, 2026) added Workflows as a preview: triggers, filters and actions in a visual builder. 3.1 added EXIF filters, 3.2 a tag-based trigger. No album-add trigger was found. These act on an Immich library, not on iCloud. [Immich v3.0.0 release](https://immich.app/blog/v3.0.0-release); [AlternativeTo on Immich 3.2](https://alternativeto.net/news/2026/9/immich-3-2-debuts-new-search-api-cluster-groups-workflows-expansion-and-much-more/) (search extracts)
- Home Assistant users call an iCloud Photos Python package through a shell command; no dedicated integration appeared. [HA community thread](https://community.home-assistant.io/t/icloud-photos-integration/502334) (search extract)
- kei has a notification script and JSON report. [kei docs index](https://github.com/rhoopr/kei/blob/main/docs/README.md)

#### F. Provenance (timestamp proofs at backup time)

- OpenTimestamps is a free open standard with clients in Python, JavaScript, Java and Rust and free calendar servers that need no registration. [OpenTimestamps](https://opentimestamps.org/); [GitHub org](https://github.com/opentimestamps) (search extracts)
- The one photo-library project found: xgess/timestamp_all_photos, "Pull all of your photos out of the Apple Photos app, hash them into a merkle tree, and put the root into Bitcoin." 1 star, 13 commits, Python 3.6, uses `btctxstore`, not OpenTimestamps, self-described as "for funzies". [timestamp_all_photos](https://github.com/xgess/timestamp_all_photos)
- ProofMode (Guardian Project) signs photos and videos at capture with an OpenPGP key and supports C2PA; Stanford's Starling Lab recommends OpenTimestamps and RFC 3161 for trusted timestamping. [Starling Lab](https://starling.stanford.edu/news-and-events/time-for-trusted-timestamping/) (search extract)
- Apple shipped "Apple Reference Image" in 2026: an opt-in capture mode on the iPhone 18 Pro and Pro Max main sensor that signs at capture. Apple has not joined C2PA; Pixel 10 embeds C2PA by default. [PetaPixel](https://petapixel.com/2026/10/12/apple-content-authenticity-and-the-war-to-prove-whats-real/); [Android Authority](https://www.androidauthority.com/apple-reference-image-vs-android-c2pa-3711734/); [MacRumors](https://www.macrumors.com/2026/08/10/ios-27-apple-reference-image/) (search extracts)
- A commercial service, TimeProof, anchors SHA-256 hashes of photos on Polygon. [TimeProof](https://timeproof-dapp.pages.dev/solutions/prove-existed-photos) (search extract)
- No search result showed icloudpd, kei, Immich, Ente, PhotoPrism, Parachute or rclone producing timestamp proofs. See Gaps.

#### G. iCloud Shared Albums backup (other people's photos, comments, likes)

- Apple's own statement: "When you copy photos and videos from a Shared Album, they may not save at full resolution, and comments or likes aren't saved." [Apple support 108306](https://support.apple.com/en-qa/108306) (search extract)
- icloudpd issue #1019, "Download media also from Shared albums": open since Dec 11, 2024, 18 comments, 9 thumbs-up and 5 hearts on the original post, labeled enhancement, no assignee, no linked PR. Collaborators first called it a "non-starter"; in July 2026 a user documented the private `sharedstreams` endpoints (`getchanges`, `webgetalbumview`, `webgetassets`) and a pagination trap that silently truncates albums over about 100 photos. No maintainer commitment. Users say they want shared albums backed up, often into Immich. [icloudpd issue #1019](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1019); [issue search](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues?q=is%3Aissue+shared+album)
- The only headless implementation found: Tommes4711/icloud-private-shared-albums-downloader. 1 star, 3 commits, MIT, Python, reuses pyicloud auth. "No unattended/scheduled runs". It "doesn't preserve every piece of metadata iCloud stores (e.g. comments/likes on shared photos)". [repo](https://github.com/Tommes4711/icloud-private-shared-albums-downloader)
- Parachute says it backs up Shared Albums at full resolution, on a Mac or iPhone through the Photos library. No result said it saves comments or likes. [Mac App Store listing](https://apps.apple.com/app/parachute-backup/id6748614170); [heise](https://heise.de/-10510089) (search extracts)
- PhotoSync "fully supports transferring from iCloud Shared albums", from the phone. [PhotoSync](https://photosync-app.com/) (search extract)
- osxphotos has a `{comment}` template field: "Comment(s) on shared Photos; format is 'Person name: comment text' (Photos 5+ only)", but "OSXPhotos cannot read shared albums on macOS 26.x." [osxphotos README](https://github.com/RhetTbull/osxphotos)
- Apple's iCloud-to-Google transfer excludes shared albums. [Google Photos help](https://support.google.com/photos/answer/10502587) (search extract)
- Ente's import guide says shared albums are lower quality because Apple downscales them. [Ente import from Apple Photos](https://ente.com/help/photos/migration/from-apple-photos/) (search extract)
- rclone's docs name personal and Shared Photo Library zones only; shared albums are not mentioned. [rclone docs](https://github.com/rclone/rclone/blob/master/docs/content/iclouddrive.md)
- Community shell scripts download public (web-link) shared albums with curl and jq. [gist](https://gist.github.com/AlexanderWillner/b8124af1979e88d4046987c953b8260f) (search extract)
- An Apple forum user reported a bulk shared-album download missing 276 of 5,000 photos. [Apple discussions](https://discussions-jp-prz.apple.com/thread/256074016) (search extract)
- iOS 27 rebuilt Shared Albums: new albums keep full-resolution originals (previously scaled to 2,048 pixels on the long edge), count against the owner's iCloud storage including other people's uploads, add emoji reactions, let people without an Apple device join and contribute through iCloud.com, and offer temporary albums that expire after 30 days. Albums created before iOS 27 stay in the old format until the owner upgrades them. [MacRumors, storage](https://macrumors.com/2026/08/20/ios-27-shared-albums-eat-into-icloud-storage); [MacRumors, Android and Windows](https://macrumors.com/2026/06/08/apple-brings-icloud-shared-albums-to-android); [Apple support 108314](https://support.apple.com/108314); [Ubergizmo](https://www.ubergizmo.com/2026/06/ios27-changes-icloud-shared-albums/) (search extracts; some details come from beta reporting)
- kei's changelog for v0.23.0 (2026-08-01) records that "Accounts holding a shared album surface `SharedCollection-{UUID}` zones" in the same photos API kei reads, and that kei now skips them when selecting libraries. [kei CHANGELOG](https://github.com/rhoopr/kei/blob/main/CHANGELOG.md)

#### H. Export everything Apple knows about each photo

- osxphotos exposes persons (`persons` command), keywords, captions (`{descr}`), ML scene labels (`labels` command, `{label}`), search info (`{searchinfo.season}`), moment titles, place names, and aesthetic scores (`{photo.score.overall}`), and writes XMP or exiftool JSON sidecars. It needs the local Photos library on a Mac. Memories and AI captions are not mentioned. [osxphotos README](https://github.com/RhetTbull/osxphotos)
- Photos.app's own export puts face names in an XMP subject bag, while face position and size stay in the Photos database. [ExifTool forum](https://exiftool.org/forum/index.php?msg=47658) (search extract)
- kei writes capture date, rating (favorite), location, description (caption), title, keywords and albums. Its `people` field is "Currently always empty: iCloud's person names are not in the change feed". [kei docs/metadata.md](https://github.com/rhoopr/kei/blob/main/docs/metadata.md)
- icloudpd writes XMP sidecars that carry captions and keywords (per the 1.36.0 fix note) and added `--xmp-sidecar-only` in 1.34.0. No people or faces entries. [icloudpd CHANGELOG](https://github.com/icloud-photos-downloader/icloud_photos_downloader/blob/master/CHANGELOG.md)
- rclone exposes read-only metadata keys for width, height, added time, favorite and hidden. [rclone docs](https://github.com/rclone/rclone/blob/master/docs/content/iclouddrive.md) (search extract of the same doc)
- Ente's guide: "Favorites, album membership, and People tags stay in Apple Photos and aren't embedded in exported files." [Ente import guide](https://ente.com/help/photos/migration/from-apple-photos/) (search extract)
- apple-photos-mcp exposes the same osxphotos signals (people, ML labels, OCR text, aesthetic score) to AI assistants on a Mac. [apple-photos-mcp](https://github.com/sweetrb/apple-photos-mcp)

#### I. Move or merge a library between two Apple IDs

- Apple offers no direct transfer between Apple IDs; its transfer service targets another provider (Google Photos). [Apple support 118257](https://support.apple.com/118257) (search extract)
- Workarounds in Apple's forums: download from account A and upload to account B, or use an iCloud Shared Photo Library to carry full-resolution photos with metadata across, which needs enough paid storage. [Apple user tip DOC-250006113](https://discussions.apple.com/docs/DOC-250006113); [Apple discussions thread](https://discussions-jp-prz.apple.com/thread/253332892) (search extracts)
- Third-party guides (EaseUS, AOMEI) describe manual download and re-upload or device-level sign-out and merge. [EaseUS](https://www.easeus.com/amp/pc-transfer/transfer-photos-from-one-icloud-to-another-icloud.html); [AOMEI](https://www.ubackup.com/phone-backup/transfer-photos-from-one-icloud-account-to-another.html) (search extracts)
- pyicloud (timlaing) says its Photos service can "upload, and modify the photo library"; rclone, icloudpd, mandarons and Parachute are download-only. [pyicloud README](https://github.com/timlaing/pyicloud); [rclone docs](https://github.com/rclone/rclone/blob/master/docs/content/iclouddrive.md)
- Apple's Google Takeout to iCloud Photos import "can't import ... while Advanced Data Protection for iCloud is turned on". [Apple support 120924](https://support.apple.com/120924) (search extract)

#### J. FUSE or network mount that fetches on demand

- rclone documents exactly this: `rclone mount remote: /mnt/photos --iclouddrive-service photos` with `--vfs-cache-mode full`, `--read-only`, `--dir-cache-time 1h`. The first listing of a very large album can take "several minutes". [rclone docs](https://github.com/rclone/rclone/blob/master/docs/content/iclouddrive.md)
- Other FUSE projects found cover iCloud Drive only (icloud-linux, iCloudDriveFuse) or Immich (immichfs). [iCloudDriveFuse](https://www.github.com/ixs/iCloudDriveFuse); [immichfs](https://codeberg.org/scottrix/immichfs) (search extracts)

#### K. Full-fidelity restore path into Photos.app

- osxphotos has an `import` command ("Import photos and videos into Photos") that, per the v0.67.0 notes, reads XMP, osxphotos JSON, exiftool JSON and Google Takeout JSON sidecars, and can build albums from folder names (`--album "{filepath.parent.name}" --skip-dups --dup-albums`). A `sync` command copies favorites, albums, title, keywords and description between libraries. Mac only. [osxphotos v0.67.0 notes](https://newreleases.io/project/github/RhetTbull/osxphotos/release/v0.67.0); [osxphotos discussion #1609](https://github.com/RhetTbull/osxphotos/discussions/1609) (search extracts)
- apple-photos-mcp has an opt-in `import-photos` write tool through AppleScript. [apple-photos-mcp](https://github.com/sweetrb/apple-photos-mcp)
- Parachute keeps originals, adjustment data and current edits, but its restore story is copying folders back with Finder. [Mac App Store listing](https://apps.apple.com/app/parachute-backup/id6748614170) (search extract)
- Apple's Google-to-iCloud import drops Live Photos and Memories. [Apple support 120924](https://support.apple.com/120924) (search extract)
- Apple warns "you might not be able to restore data using Archives while connected to the Internet and signed in to iCloud" for its manual archives. [Apple support 108306](https://support.apple.com/en-qa/108306) (search extract)

#### L. Built-in encrypted offsite replication

- Parachute writes to S3 buckets with a custom endpoint, Google Drive and OneDrive. No result mentioned client-side encryption. [Mac App Store listing](https://apps.apple.com/app/parachute-backup/id6748614170) (search extract)
- PhotoSync supports Amazon S3, Backblaze, Wasabi and MinIO as premium targets. [PhotoSync](https://photosync-app.com/) (search extract)
- docker-icloudpd uploads each downloaded file to Nextcloud. [docker-icloudpd README](https://github.com/boredazfcuk/docker-icloudpd)
- rclone reads iCloud Photos and writes to any of its backends in one command. [rclone docs](https://github.com/rclone/rclone/blob/master/docs/content/iclouddrive.md)
- "attic" backs up a macOS Photos library to S3 with verification and a local viewer. [attic](https://forge.blacksky.community/tijs.org/attic) (search extract)
- Ente is an end-to-end encrypted hosted library that imports from iCloud through its iPhone app. [Ente import guide](https://ente.com/help/photos/migration/from-apple-photos/) (search extract)

#### M. Duplicate, blurry-shot and screenshot cleanup advice

- Immich ships a duplicates utility based on machine learning, enabled by default; third-party tools (immich-deduper, immich-duplicates, immich_duplicate_finder) refine which copy to keep. [Immich duplicates utility](https://docs.immich.app/features/duplicates-utility); [immich-deduper](https://github.com/RazgrizHsu/immich-deduper) (search extracts)
- Ente deduplicates on upload and has a manual "Remove duplicates" tool. [Ente dedupe](https://help.ente.io/photos/features/deduplicate) (search extract)
- apple-photos-mcp and osxphotos expose Apple's aesthetic score for filtering. [apple-photos-mcp](https://github.com/sweetrb/apple-photos-mcp)

#### N. Packaged distribution

- icloudpd has a web UI (`--webui-host`, `--webui-api`), a NAS guide covering Synology and TrueNAS, and an Unraid Community Applications template. [icloudpd CHANGELOG](https://github.com/icloud-photos-downloader/icloud_photos_downloader/blob/master/CHANGELOG.md); [icloudpd NAS guide](https://icloud-photos-downloader.github.io/icloud_photos_downloader/nas.html); [Unraid CA listing](https://ca.unraid.net/apps/icloudpd-0aev9fo0cv6q60) (last two are search extracts)
- icloud-photos-sync has a web UI installable as a PWA with push notifications and MFA entry. [icloud-photos-sync README](https://github.com/steilerDev/icloud-photos-sync)
- mandarons/icloud-docker has an optional web UI and Unraid listings. [icloud-docker README](https://github.com/mandarons/icloud-docker); [Unraid listing](https://ca.unraid.net/apps/icloud-0vlfwkk15czs9k) (second is a search extract)
- Parachute is a native Mac app and a native iPhone and iPad app. [Mac App Store listing](https://apps.apple.com/app/parachute-backup/id6748614170) (search extract)
- rclone 1.74.0 added an embedded web GUI. [rclone v1.74.0 release thread](https://forum.rclone.org/t/rclone-release-v1-74-0/53734) (search extract)
- kei documents Docker, Homebrew and a Synology section. [kei README](https://github.com/rhoopr/kei/blob/main/README.md)

#### O. Digital legacy

- Apple's Legacy Contact can access iCloud Photos, including the Hidden album; the account holder cannot exclude data types; access needs the access key plus a death certificate. Purchases, subscriptions, payment data and Keychain are excluded. [Apple support 103128](https://support.apple.com/103128); [Apple support 102631](https://support.apple.com/en-gb/102631); [Apple support 102678](https://support.apple.com/en-gb/102678) (search extracts)
- Ente has "Legacy": trusted contacts who are Ente users can start recovery, with a waiting period (sources list 7, 14 or 30 days) during which the owner can block it. Ente also offers "Legacy Kits": three recovery sheets, any two of which start recovery in a browser. [Ente Legacy](https://ente.com/help/photos/features/account/legacy/); [Ente Legacy Kit](https://ente.com/blog/legacy-kit) (search extracts)

### Inferences

Novelty verdicts. Each is my judgment from the cited findings above.

| # | Candidate | Verdict | Who holds it, and what is left open |
|---|-----------|---------|-------------------------------------|
| A | Every cloud photo library | Partly taken, and the open part is blocked by providers | rclone already reads iCloud Photos, OneDrive and a crippled Google Photos from one binary. Google closed its API in March 2025, so nobody can do incremental Google Photos backup; Samsung's OneDrive sync ended; Amazon has only a stale cookie-based library. A multi-cloud kei would be Takeout parsing (immich-go already does that for Immich) plus fragile private APIs. |
| B | Whole Apple account backup | Partly taken, fragmented | pyicloud exposes most web services as an API; mandarons (1.9k stars) does Drive plus Photos; one small Docker image does Drive plus Notes. No single maintained tool backs up Drive, Notes, Contacts, Calendars and Reminders to plain files. Messages and Health have only on-device exporters. |
| C | Free up iCloud storage | Taken | icloudpd Move mode and `--delete-list`, icloud-photos-sync Archiving. This is almost certainly the feature the earlier answer wrongly called unique. Open slivers: proof-before-delete (hash-verified, second-copy check), and a plan-savings report. Those are refinements, not a new category. |
| D | Local AI access | Partly taken, crowded with small projects | At least five MCP servers exist. The largest found has 74 stars and is Mac-only; one already sits on top of an icloudpd folder. Immich owns semantic search (122.7k stars) and has three MCP wrappers. No iCloud backup tool ships its own MCP server or embedding index. |
| E | Automation hooks | Partly taken | IFTTT has the album trigger (needs its phone app, polls hourly on free). Downloaders send run-level webhooks. Immich Workflows cover tags inside Immich. Nobody offers "album or favorite in iCloud triggers an action on your server" from a headless tool. |
| F | Timestamp proofs | Open, with weak demand evidence | One 1-star hobby script. Capture-time signing (ProofMode, Apple Reference Image on iPhone 18 Pro) now owns the "prove it is real" story. Backup-time stamps prove only "existed before date X". |
| G | Shared Albums backup | Open for headless use; partly taken on a Mac or phone | Parachute and PhotoSync do media through the Photos framework on Apple devices. osxphotos can read comments but is broken for shared albums on macOS 26. On a server or NAS: one 1-star script, no comments or likes, cannot run unattended. No tool anywhere was confirmed to save comments and likes. |
| H | Everything Apple knows | Taken on a Mac, open headless | osxphotos (4.1k stars) is thorough but needs the local Photos database. Through the web API, kei's own docs say person names are not in the feed. |
| I | Apple ID to Apple ID move | Open | No tool found. Only manual workarounds. |
| J | On-demand mount | Taken | rclone mount with `--iclouddrive-service photos`, with open reliability complaints. |
| K | Full-fidelity restore | Partly taken | osxphotos import and sync restore albums and metadata on a Mac from sidecars. No tool was confirmed to restore non-destructive edit history, and no headless backup tool produces a Photos-importable package. |
| L | Encrypted offsite replication | Taken (commodity) | Parachute and PhotoSync write to S3; rclone, restic-style tools compose with any folder. |
| M | Cleanup advice | Taken | Immich, Ente, and a long tail of phone apps. |
| N | Packaging | Taken | icloudpd, icloud-photos-sync and mandarons all have web UIs and NAS paths; Parachute is native. Only a Home Assistant add-on was not found. |
| O | Digital legacy | Partly taken | Apple Legacy Contact and Ente Legacy cover hosted libraries. Nothing exists for a self-hosted backup folder, where it would be mostly documentation and key escrow. |

Other inferences:

- The `SharedCollection-{UUID}` zones kei started skipping in v0.23.0 (August 2026) line up in time with the iOS 27 betas that moved new Shared Albums to full-resolution storage inside iCloud. That suggests new-format shared albums are now visible to the same CloudKit photos API kei already reads, where the old format needed the separate `sharedstreams` endpoints. I did not verify this against Apple's API; it needs a live check on an account with an iOS 27 shared album.
- rclone's "Index has invalid data" reports from May 2026 match the error text in kei's v0.23.0 changelog entry about `SharedCollection` zones. Other tools may still be failing on accounts that hold a new-format shared album.
- icloudpd is not stagnant. Seven releases in six weeks (web UI API, XMP-only mode, delete list, asset-ID tracking, security keys) mean any feature kei ships that is cheap to copy can be matched quickly. Features that depend on a durable catalog and change feed are harder for it to copy, since its changelog shows no sync-token work.
- Parachute is the closest commercial product to "everything kei does plus shared albums plus S3", but it needs a Mac or iPhone that is signed in, so it does not serve NAS, Docker or Linux users.

### Gaps

- Parachute's exact current version, rating count, whether its S3 target encrypts client-side, and whether it saves shared-album comments or likes: the App Store page could not be fetched, and search extracts did not say.
- "Photos Backup Anywhere" and "PhotosExport": no search result matched either name. A Mac app called "Photos Takeout for iCloud" appeared in results (App Store id 1500714691) but was not examined.
- PhotoPrism: not researched beyond confirming no result tied it to iCloud import.
- iCloud for Windows: no source found on what it downloads for shared albums or metadata. Ente's guide says Shared Photo Library content is not visible there.
- osxphotos `import`: the README section describing it was not in the part of the page I could read. Whether it re-pairs Live Photos, keeps RAW plus JPEG pairs, or restores edit history is unverified. Its latest version is unconfirmed (PyPI shows at least 0.68.1).
- Latest release versions and dates for icloud-photos-sync, mandarons/icloud-docker, pyicloud and Immich were not shown on the fetched pages.
- Whether Apple's transfer service added destinations beyond Google Photos in 2026 is unconfirmed.
- Whether Apple Shortcuts has a native "photo added to album" automation trigger in iOS 27 is unconfirmed; results only showed scheduled-run workarounds from 2023.
- Apple's built-in Duplicates album and iOS storage recommendations were not sourced.
- Star counts for photos-mcp, tao-clstr icloud-mcp-server, and the Immich MCP servers were not available.
- No source was found, for or against, on icloudpd, Immich, Ente or Parachute producing cryptographic timestamp proofs; the "open" verdict for F rests on absence in search results.

## Which candidates have many half-solutions and visible frustration, and which have nothing at all?

### Takeaway

Shared Albums (G) is the candidate with the clearest mix of visible demand, official admission of loss, and half-solutions that do not reach servers. Account moves (I) and whole-account backup (B) show frustration but only manual workarounds. Timestamp proofs (F) have nothing and no visible demand either.

### Cited Findings

- G, frustration: icloudpd issue #1019 has 18 comments and about ten further +1 replies over two years; one user called it "the best feature" that would make the tool more complete; users want shared albums in Immich. [icloudpd issue #1019](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1019)
- G, official loss: Apple says comments and likes "aren't saved" when copying from a Shared Album, and Google says shared albums do not transfer. [Apple support 108306](https://support.apple.com/en-qa/108306); [Google Photos help](https://support.google.com/photos/answer/10502587) (search extracts)
- G, half-solutions: Parachute (Mac and iPhone), PhotoSync (phone), osxphotos (broken on macOS 26), a 1-star script, curl gists for public albums. [Parachute listing](https://apps.apple.com/app/parachute-backup/id6748614170); [osxphotos README](https://github.com/RhetTbull/osxphotos); [Tommes4711 repo](https://github.com/Tommes4711/icloud-private-shared-albums-downloader)
- G, rising stakes: iOS 27 shared albums hold full-resolution originals and are described by press as a private social feed with emoji reactions and non-Apple contributors. [MacRumors](https://macrumors.com/2026/08/20/ios-27-shared-albums-eat-into-icloud-storage); [Digital Trends](https://www.digitaltrends.com/phones/shared-albums-in-ios-27-feels-like-a-private-social-media-universe-of-its-own-and-i-love-it/) (search extracts)
- I, frustration: many Apple Community threads ask how to move photos between Apple IDs, and the answers are manual download and re-upload. [Apple user tip](https://discussions.apple.com/docs/DOC-250006113); [thread 253332892](https://discussions-jp-prz.apple.com/thread/253332892) (search extracts)
- B, frustration: threads from users locked out of or permanently disabled from Apple accounts who lost access to photos and files; one was told the data "is gone, if not backed up". [thread 256195592](https://discussions.apple.com/thread/256195592); [thread 256183853](https://discussions-jp-prz.apple.com/thread/256183853) (search extracts)
- A, frustration: Google Photos users lost every incremental backup tool in March 2025. [Raymii](https://raymii.org/s/tutorials/Local_incremental_Google_Photos_backup_on_Ubuntu.txt); [rclone forum](https://forum.rclone.org/t/google-photos-no-longer-allowing-rclone-access-to-all-photos-any-workarounds-why-not-add-this-feature-to-gphotosdl/54310.md) (search extracts)
- C, many solutions: three tools delete from iCloud after download (icloudpd Move, icloudpd `--delete-list`, icloud-photos-sync Archiving). [icloudpd CHANGELOG](https://github.com/icloud-photos-downloader/icloud_photos_downloader/blob/master/CHANGELOG.md); [icloud-photos-sync README](https://github.com/steilerDev/icloud-photos-sync)
- D, many small solutions: five or more MCP servers, the largest verified at 74 stars. [apple-photos-mcp](https://github.com/sweetrb/apple-photos-mcp)
- F, nothing: one 1-star project. [timestamp_all_photos](https://github.com/xgess/timestamp_all_photos)
- A candidate not on the list, ADP and security keys: icloud-photos-sync and rclone both state ADP is supported with web access on; icloudpd 1.33.0 and mandarons added security-key sign-in; kei and docker-icloudpd require ADP off and kei does not support security keys. [icloud-photos-sync README](https://github.com/steilerDev/icloud-photos-sync); [rclone docs](https://github.com/rclone/rclone/blob/master/docs/content/iclouddrive.md); [icloudpd CHANGELOG](https://github.com/icloud-photos-downloader/icloud_photos_downloader/blob/master/CHANGELOG.md); [icloud-docker README](https://github.com/mandarons/icloud-docker); [kei README](https://github.com/rhoopr/kei/blob/main/README.md)
- A candidate not on the list, continuous iCloud to Immich: immich-go imports iCloud only from one-shot takeout archives, Immich's README has no iCloud sync, and an Immich discussion is titled "Successfully sync an iCloud Library to self hosted Immich in an airtight env." [immich-go README](https://github.com/simulot/immich-go); [Immich README](https://github.com/immich-app/immich); [Immich discussion #21251](https://github.com/immich-app/immich/discussions/21251) (last is a search extract, not read)
- A candidate not on the list, preserving capture signatures: Apple Reference Image signs photos at capture on iPhone 18 Pro. [PetaPixel](https://petapixel.com/2026/10/12/apple-content-authenticity-and-the-war-to-prove-whats-real/) (search extract)

### Inferences

- Ranking by "half-solutions plus visible frustration": G first, then B and I, then A (frustration is real but the blocker is Google, not tooling), then K. C, D, J, L, M, N have working answers and little unmet frustration. F and O (self-hosted) have neither solutions nor visible demand.
- Three candidates suggested by the tools found, not on the original list:
  1. Work with Advanced Data Protection on and with security keys. Two competitors claim ADP support and two support security keys; kei supports neither. This is a parity gap, not a novel feature, but it removes kei's most off-putting install requirement.
  2. A continuous iCloud to Immich (or Ente, PhotoPrism) feed with albums, favorites and edits. Immich has 122.7k stars and no first-party iCloud sync; immich-go is one-shot. kei's change feed and catalog fit this. I did not verify how many users ask for it beyond the cited threads.
  3. Verify and preserve Apple Reference Image signatures through backup. Whether iCloud's web API serves the signed original bytes is unknown.
- "Archive of the family's private social network" is a sharper framing of G after iOS 27 than "download shared albums": other people's full-resolution originals, plus who posted, comments and reactions, which Apple states are lost on export.

### Gaps

- No quantitative demand data (search volume, survey, issue reaction counts beyond #1019) was found for any candidate.
- Reddit and Hacker News threads were not reachable through search in this session, so community sentiment comes from GitHub issues and Apple's forums only.
- Whether kei's own issue tracker has requests for any of these candidates was not checked.

## For candidates with nothing, is that because nobody wants it or because it is hard?

### Takeaway

G and I are empty because they are hard (undocumented endpoints, write access, no official path), with clear demand. F is empty mostly because few people ask for it; the building blocks are free and simple. Headless H is empty because the data is not exposed to the web API at all.

### Cited Findings

- G is hard: old-format shared albums live behind separate private `sharedstreams` endpoints with a pagination trap that silently truncates albums over about 100 photos, and the only implementation "Relies on reverse-engineered, undocumented endpoints" and cannot run unattended. icloudpd collaborators first judged it a "non-starter". [icloudpd issue #1019](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1019); [Tommes4711 repo](https://github.com/Tommes4711/icloud-private-shared-albums-downloader)
- G is wanted: see the issue reactions and Apple's and Google's statements above. [icloudpd issue #1019](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1019)
- G on a Mac became harder in 2026: "OSXPhotos cannot read shared albums on macOS 26.x." [osxphotos README](https://github.com/RhetTbull/osxphotos)
- G's target moved in 2026: Apple rebuilt Shared Albums in iOS 27, and old albums stay in the old format until upgraded, so a tool has two formats to cover. [MacRumors](https://macrumors.com/2026/08/20/ios-27-shared-albums-eat-into-icloud-storage) (search extract)
- I is hard: Apple provides no account-to-account transfer; every mainstream downloader is read-only (rclone: "Upload, delete, rename, and move operations are not supported"); Apple's own import path is blocked by ADP. [rclone docs](https://github.com/rclone/rclone/blob/master/docs/content/iclouddrive.md); [Apple support 120924](https://support.apple.com/120924) (second is a search extract)
- I is wanted: repeated Apple forum threads. [Apple user tip](https://discussions.apple.com/docs/DOC-250006113) (search extract)
- F is easy: OpenTimestamps has a Rust client, free calendars and no registration. [OpenTimestamps](https://opentimestamps.org/); [GitHub org](https://github.com/opentimestamps) (search extracts)
- F has little pull: the only project is a self-described "for funzies" script with 1 star, and a patent filing notes proof of existence shows an image existed before a time but not after one. [timestamp_all_photos](https://github.com/xgess/timestamp_all_photos); [USPTO filing](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/12580773) (second is a search extract)
- F's adjacent need is being met at capture: Apple Reference Image and Pixel C2PA. [Android Authority](https://www.androidauthority.com/apple-reference-image-vs-android-c2pa-3711734/) (search extract)
- Headless H is blocked by data availability: kei's docs say the `people` field is "Currently always empty: iCloud's person names are not in the change feed". Face regions stay in the local Photos database. [kei docs/metadata.md](https://github.com/rhoopr/kei/blob/main/docs/metadata.md); [ExifTool forum](https://exiftool.org/forum/index.php?msg=47658) (second is a search extract)
- B's missing pieces are structurally hard: the tools that export Messages and Health read on-device databases, not iCloud web services. [imessage-exporter README](https://raw.githubusercontent.com/ReagentX/imessage-exporter/develop/README.md) (search extract)
- A's missing piece is closed by the provider: Google's Picker API exposes only hand-picked photos. [Google Photos API updates](https://developers.google.com/photos/support/updates) (search extract)

### Inferences

- Wanted and hard: G (headless shared albums with comments and reactions), I (account-to-account move). These are the two places where a working implementation would be novel. G is read-only and fits kei's "never deletes, verifies downloads" posture. I needs uploads through a private API into someone's primary library, which carries account-risk and data-safety exposure that kei's contracts are built to avoid.
- Wanted and blocked: A (Google), headless H (data not exposed), the Messages and Health half of B.
- Easy and unwanted: F. Also the self-hosted half of O and a Home Assistant add-on in N: nobody built them, and no frustration was found.
- G's difficulty may have dropped in 2026 if new-format shared albums are served as `SharedCollection` zones by the API kei already speaks. If true, kei would be extending an existing listing path, while icloudpd would need the same work without a change-feed catalog. This is unverified and is the single most valuable fact to confirm with a live account.
- For G, "comments and likes" is the part no tool was confirmed to save. Media-only shared album backup already exists on Apple devices (Parachute, PhotoSync), so the novel claim has to be "headless, incremental, and keeps who posted, comments and reactions".

### Gaps

- Whether the iCloud web API exposes comments, reactions and contributor identity for new-format (iOS 27) shared albums is unknown. Apple's guide says comments are viewable on icloud.com for shared albums, which implies some endpoint serves them, but no source documents it.
- Whether `SharedCollection-{UUID}` zones contain full-resolution originals of other people's photos, and whether they support the change feed kei uses, is unverified.
- No source quantified how many iCloud users have shared albums, or how many of kei's or icloudpd's users have ADP on.
- Whether any tool has attempted iCloud Photos upload at library scale (for candidate I) and what Apple's rate limits or account-risk responses are: nothing found.
