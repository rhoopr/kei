# Unmet demand around iCloud Photos backup, export and exit (state as of 2026-12-20)

Method and limits, read first:

- GitHub reaction and comment counts were read on 2026-12-20. Listings sorted by reactions and comments came from GitHub's public issue search; individual threads were then read with web fetch on github.com. Counts are for the issue's first post unless stated.
- These hosts could not be fetched from this session: reddit.com (blocks the crawler), news.ycombinator.com, hn.algolia.com, support.apple.com, discussions.apple.com pages, macrumors.com, forums.macrumors.com, 9to5mac.com, sixcolors.com. Findings from them are marked **(search summary only)**: they come from the search engine's summary of the page, not the full text, and carry no vote counts. No Reddit thread was read at all.
- No source used the words "I would pay for". See the third question.

## 1. Most upvoted or most commented requests and long-running threads in icloudpd, docker-icloudpd, icloud-photos-sync, osxphotos, Immich and immich-go

### Takeaway
The loudest threads are about signing in (2FA codes that never arrive, 503s, re-auth), not features. Among features still open, the top three are Shared Albums download, "keep iCloud small" rolling deletion with exceptions, and album-named folders; everything else has single-digit reactions. The whole niche is small: the most-reacted open feature request in icloudpd has 22 thumbs-up after almost eight years.

### Ranked synthesis across all questions (strongest unmet need first)

| # | Need | Who | Count evidence | Intensity | Why existing tools fail | Status Dec 2026 |
|---|------|-----|----------------|-----------|-------------------------|-----------------|
| 1 | Unattended sign-in that keeps working (2FA every ~2 months, codes not delivered, 503s, hardware keys) | Niche, every API-tool user | Highest in every repo: icloudpd #729 87 comments, 17 up; docker-icloudpd #227 227 comments; #933 15 up plus a workaround comment with about 46 up; #670 60 comments; icloudpd #970 40 comments, 13 up; #1322 33 comments; icloud-photos-sync #1071 28 comments | Very high, recurring every few months | Apple controls it; every tool that uses the icloud.com API has it. Only Mac-based tools (Photos, osxphotos, Parachute) avoid it, by using the Mac's own session | Unmet for all API tools, kei included |
| 2 | Back up Shared Albums (other people's photos of your family) | Broad use of the feature, niche demand for backup | icloudpd #1019 9 up, 5 hearts, 18 comments (second most-reacted open issue); docker-icloudpd #950 3 up; osxphotos #2003 33 comments and #545 30 comments | High: "a must have", "the best feature for this repo" | Not exposed by icloudpd, docker-icloudpd, icloud-photos-sync or kei. Mac only: osxphotos, Parachute. One standalone script (1 star) proves the web endpoints work, but is interactive and drops comments and likes | Unmet off the Mac. iOS 27 raised the stakes (full resolution, counts against storage) |
| 3 | Pay Apple less: keep only recent photos or favorites in iCloud, archive the rest locally | Broad pain (storage full, price), niche solution | Largest feature cluster in icloudpd by reactions: #368 17 up, #646 15 up, #332 11 up, #124 9 up, RFC #1046 18 comments and active in Dec 2026 | High, tied to a monthly bill | icloudpd has `--delete-after-download` and `--keep-icloud-recent-days` (1.26.0) but no favorites, album or size exceptions; deletion from iCloud is risky and the archived photos leave the phone | Partly met by icloudpd; exceptions and a safe workflow unmet |
| 4 | An exit that keeps the library's meaning: named people, albums, edits, Live Photos, captions | Broad at exit time, intense | osxphotos #21 74 comments (faces, its most commented issue); Immich face-metadata discussion #4348; icloudpd #125 22 up (albums as folders) | High at migration time | Named people are not in the web API (kei writes none); Apple's export drops people; Immich re-clusters faces from scratch. Albums, captions and edits are covered by kei, osxphotos, icloud-photos-sync | People unmet off the Mac; the rest met |
| 5 | A complete, resumable "download everything" without owning a Mac with enough disk | Broad | No counts (HN and Apple forum complaints, search summary only) | Medium to high, spikes with lockout stories | privacy.apple.com is slow, chunked, one-shot, blocked by ADP; Photos on Mac needs disk for the full library; iCloud for Windows is unreliable | Met only for people who can run a CLI or Docker |
| 6 | Whole-account backup (Drive, Notes, Contacts, Messages, Health) | Niche | No demand counts found; only that small tools exist (evantahler/icloud-backup, 17 stars) | Unknown | Fragmented, Mac only or from local iPhone backups | Unmet as one tool, demand unproven |

### Cited Findings

icloudpd (icloud-photos-downloader/icloud_photos_downloader), 59 open and 634 closed issues:

- Most-reacted open issue: "Folder Structure As Album Names?", opened 2019-01-21, 22 thumbs-up, 19 comments, still open, last comment 2025-09-25. A user called it "a pre-requisite for me to migrate away from my current approach" (gap777, 2024-11-23). [icloudpd #125](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/125)
- Second: "Download media also from Shared albums", opened 2024-12-11, 9 thumbs-up and 5 hearts, 18 comments, open, no assignee or linked PR. Quotes: "Shared albums are used frequently between family members, as a repository for photos where everyone can contribute" (jesusfernandezdiaz); "Having the possibility to dowload shared albums too would be the best feature for this repo" (PedroS11, 2025-03-30); "it's a must have !" (rsorelli, 2025-09-25); "this is necessary to backup all of the photos you may want" (lastb0isct, 2026-01-16). A collaborator called it a likely "non-starter" if icloud.com does not show shared albums. [icloudpd #1019](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1019)
- In the same thread a user reported on 2026-07-13 that they reverse engineered the private Shared Albums endpoints from icloud.com browser traffic, and on 2026-07-31 published a standalone script; it is not integrated into icloudpd. [icloudpd #1019](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1019)
- "[RFC] Maintaining iCloud Storage Size", opened 2025-01-06 by the maintainer, 18 comments, 2 thumbs-up and 1 heart. It cites "Increased cost, especially beyond free 5GB tier". `--keep-icloud-recent-days` shipped in 1.26.0; on 2026-12-01 a collaborator wrote "The exceptions (favorites, albums, a size limit) aren't built yet"; on 2026-12-11 a contributor offered to build `--keep-icloud-favorites`. Users: "Wish I could have kept my favorites" (mzeecedric, 2025-11-28); "I want to use iCloudpd to import photos to Immich and delete from iCloud" (wjarka, 2025-12-30). [icloudpd #1046](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1046)
- Closed requests in the same "shrink iCloud" family: "Option to delete item after successful download" 17 thumbs-up [#368](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/368); "Sync all, but only delete the oldest (30+ days) pictures" 15 thumbs-up, 1 heart [#646](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/646); "Automatically delete photos in icloud after backup" 11 thumbs-up [#332](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/332); "No option to delete all photos or downloaded photos?" 9 thumbs-up [#124](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/124).
- Most-reacted closed issue: "[ADP] Is Advanced Data Protection Supported?" 22 thumbs-up, 27 comments (fulfilled, out of scope here). [#687](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/687)
- Most-commented issues are all sign-in failures: "Can no longer log in: Bad username or password" 87 comments, 17 thumbs-up [#729](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/729); "Service Temporarily Unavailable (503)" 40 comments, 13 thumbs-up [#970](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/970); "I don't receive the two-factor authentication code anymore" 33 comments, 6 thumbs-up (2026-03) [#1322](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1322); "MFA prompt, login warning email, but no code appears on trusted device" 10 thumbs-up (2026-05) [#1340](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1340); "[FIDO] 2FA doesn't work when FIDO Security Key is enabled" 13 thumbs-up, 21 comments [#583](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/583).
- Shared Library requests were fulfilled in 2023: "Shared library downloading" 12 thumbs-up [#153](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/153); "iOS 16 Shared Library Support" 11 thumbs-up, 19 comments [#455](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/455).
- Apple-side breakage in late 2026: "Apple iCloud Photo Library has not finished indexing yet", opened 2026-10-13, 53 comments, about 15 reporters, still open. Downloads stop while photos stay visible on icloud.com. One user: "Starting to wonder if buying a cheap iMac and using OSXPhotos is the move long term." Workaround `--ignore-indexing-state` (1.34.0, extended 1.35.0). [icloudpd #1387](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1387)
- Project health: "Looking for new MAINTAINER for the project", opened 2026-01-06 by the maintainer, 39 comments, 10 thumbs-up. The Docker maintainer wrote "I'm just the janitor, looking after things while everyone else is away" (2026-10); on 2026-12-15 the original maintainer wrote "We'll keep the list of maintainers short for now". A commenter offered that his company might sponsor maintenance, and worried "It would be a shame if Apple shut it down by blocking/rate limiting requests from icloudpd." kei's owner mentioned kei in that thread. [icloudpd #1305](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1305)
- Low-count open requests: Healthchecks.io monitoring 4 thumbs-up [#933](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/933); upload 3 thumbs-up [#313](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/313); Memories download 1 thumbs-up [#684](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/684); "Add keywords to image metadata" open since 2018, 0 reactions, 9 comments [#102](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/102).

docker-icloudpd (boredazfcuk/docker-icloudpd), 841 issues:

- Most-reacted: "MFA Verification Code Not Received on iOS 26.4 During Reauth" (2026-03-25), 15 thumbs-up, 36 comments, closed 2026-10-25. The top workaround comment (put the phone in Airplane Mode to read a code) has about 46 thumbs-up and 15 hearts, the highest single reaction count found in this research. Apple removed the manual "get verification code" option in iOS 18 and later; one user said the Airplane Mode method stopped working on iOS 27. Fixed by SMS code support (icloudpd 1.32.3). [docker-icloudpd #933](https://github.com/boredazfcuk/docker-icloudpd/issues/933)
- Most-commented: a 2022 login error with 227 comments [#227](https://github.com/boredazfcuk/docker-icloudpd/issues/227); "iOS Shared Libraries" 83 comments (closed) [#239](https://github.com/boredazfcuk/docker-icloudpd/issues/239); "Unable to re-auth. service not available" 60 comments, 6 thumbs-up [#670](https://github.com/boredazfcuk/docker-icloudpd/issues/670); "Can you log into iCloud.com without receiving pop-up notifications?" 52 comments, 4 thumbs-up [#266](https://github.com/boredazfcuk/docker-icloudpd/issues/266); "All Photos from all libraries" 31 comments, open [#640](https://github.com/boredazfcuk/docker-icloudpd/issues/640).
- "Shared albums have been reversed engineered, can you add this to your project?" opened 2026-08-08, 3 thumbs-up, no maintainer reply. The requester argues it would make the image a complete iCloud sync tool. [docker-icloudpd #950](https://github.com/boredazfcuk/docker-icloudpd/issues/950)

icloud-photos-sync (steilerDev/icloud-photos-sync), 137 issues, almost no reactions on any issue:

- Most-commented: "Advanced Data Protection Support" 64 comments [#202](https://github.com/steilerDev/icloud-photos-sync/issues/202); "Minimalistic Web UI to make entering the MFA Code easier for non technical users" 30 comments [#638](https://github.com/steilerDev/icloud-photos-sync/issues/638); "MFA not working" (2026-06) 28 comments [#1071](https://github.com/steilerDev/icloud-photos-sync/issues/1071); "Initial Sync stuck at the last ~14.000 assets" 28 comments [#355](https://github.com/steilerDev/icloud-photos-sync/issues/355).

osxphotos (RhetTbull/osxphotos), 1,260 issues:

- Most-commented ever: "provide interface to the detailed faces information in database" 74 comments (closed, delivered). [osxphotos #21](https://github.com/RhetTbull/osxphotos/issues/21)
- Shared albums: "osxphotos does not read shared albums on macOS 26" 33 comments, open; a schema change broke listing, a beta fix landed in 0.75.2 (2026-02), album owner and sort order still wrong. Reporter: "Most important thing for me was being able to export the photos to a backup location." [osxphotos #2003](https://github.com/RhetTbull/osxphotos/issues/2003). Earlier: "Shared photos not working on Monterey" 30 comments, open [#545](https://github.com/RhetTbull/osxphotos/issues/545).
- "Handling for iCloud Shared Library" 3 thumbs-up, 29 comments, open [#860](https://github.com/RhetTbull/osxphotos/issues/860); "Add new export/process/reimport command (was Resized Library)" 7 hearts, 29 comments, open [#909](https://github.com/RhetTbull/osxphotos/issues/909); "Add --backup export option" 4 thumbs-up, the most-reacted open issue [#1752](https://github.com/RhetTbull/osxphotos/issues/1752).

Immich and immich-go:

- No Immich feature discussion is about importing from iCloud. Immich's top discussions for the query "icloud" are generic (automatic stacking 487 upvotes, OCR 319, partner-sharing libraries 307). [Immich discussions search](https://github.com/immich-app/immich/discussions?discussions_q=icloud+sort%3Atop)
- Immich issues that mention iCloud are bugs of the iPhone app, not requests: "[beta] IOS app tries to Upload every Asset again (Icloud Assets)" 83 comments, 7 thumbs-up [#20331](https://github.com/immich-app/immich/issues/20331); "Hashes lost, stuck at 17k assets to reupload" 10 thumbs-up, 33 comments [#22248](https://github.com/immich-app/immich/issues/22248); "iOS app unusable and very buggy with 90k+ item library" 7 thumbs-up [#16348](https://github.com/immich-app/immich/issues/16348); "iOS backup may upload reduced Apple ProRAW DNG instead of full original RAW file" 3 thumbs-up, 18 comments [#28602](https://github.com/immich-app/immich/issues/28602).
- Immich closed "Option to backup iOS Unmodified Originals (preserving Apple Photographic Styles & non-destructive editing data)" as not planned on the day it was opened, 2026-11-27. [Immich #33714](https://github.com/immich-app/immich/issues/33714)
- Immich is prototyping a native iOS app (announced 2026-11-20, 185 thumbs-up, 168 comments); the post says "It has been a journey for Immich to handle the ever changing quirks of iOS backgrounding and PhotoKit access." [Immich discussion #33515](https://github.com/immich-app/immich/discussions/33515)
- immich-go has only 12 issues mentioning iCloud. Its `from-icloud` mode reads Apple's privacy export and has open bugs: wrong capture date for videos with the same filename [#1506](https://github.com/simulot/immich-go/issues/1506), duplicate filenames getting the wrong metadata [#1314](https://github.com/simulot/immich-go/issues/1314). "Shared Album Duplicates" has 4 thumbs-up [#254](https://github.com/simulot/immich-go/issues/254).

### Inferences
- Counted demand in this niche is small in absolute terms. The single largest reaction count is about 46, on a 2FA workaround. A feature that only answers these threads will please existing users but will not, by vote counts alone, produce a star explosion.
- Sign-in reliability is the dominant pain by an order of magnitude in comments, yet it is a property of Apple's web API that no API-based tool can remove. The only tools that escape it use a signed-in Mac.
- Shared Albums is the one clearly unmet, clearly requested feature with a recent feasibility proof (the July 2026 script) and no integrated implementation in any sync tool.
- The "shrink iCloud" cluster has more summed thumbs-up (17 + 15 + 11 + 9 = 52 across four closed issues, plus the open RFC) than any other feature topic in icloudpd. icloudpd shipped the basic version, and the unbuilt parts (favorites, albums, size cap) are still being asked for in December 2026.
- icloudpd's maintainer gap during 2026 and Apple-side breakage (indexing, 503s, code delivery) mean users are open to switching tools, which matters more for kei's adoption than any single feature.

### Gaps
- GitHub Discussions (as opposed to issues) for icloudpd could not be sorted by votes; icloudpd discussion #795, which the storage RFC cites as the source of user requests, was not read.
- Whether icloudpd's hardware security key issue (#583, closed) ended in real support was not confirmed.
- Reaction counts on individual comments were only read for a handful of threads.

## 2. What people complain about on Reddit, Hacker News and Apple Support Communities

### Takeaway
I could not read Reddit or Hacker News, so this section is thin and anecdotal. What the search summaries show is one broad complaint ("there is no official way to download everything, and Optimize Storage means I hold no real copy") and one broad fear (losing the Apple account), with self-hosters adding 2FA and Shared Album gaps.

### Cited Findings
- A Hacker News thread titled "iCloud Photos Downloader" exists (item 46578921, around January 2026). Comment openings indexed from it: "Surprisingly, there is no official way to download all (400 Gb) photos from iClo..." and "There is NO button on Mac to download photos from iCloud. You can only do this f...", and a reply "Apple doesn't want you to leave and making somethi...". Other commenters dispute this and point to "Download Originals to this Mac". (search summary only) [HN 46578921](https://news.ycombinator.com/item?id=46578921), [HN 46578953](https://news.ycombinator.com/item?id=46578953), [HN 46580430](https://news.ycombinator.com/item?id=46580430), [HN 46579284](https://news.ycombinator.com/item?id=46579284)
- In that thread one commenter said "Download Originals" plus export worked for a 70k-photo library but took about 30 hours; another said a new Mac silently never pulled in 10+ years of photos, which is why they switched to the downloader; another runs it nightly on a NAS and enters a 2FA code every two to three months. (search summary only) [HN search results](https://news.ycombinator.com/item?id=46579490)
- Older HN comment: "Just give us a 'download all' button with the ability to resume in the event of ..." (search summary only) [HN 26346970](https://news.ycombinator.com/item?id=26346970). Another: "Can you routinely and reliably back up iPhone photos to a NAS? I have a NAS but ..." (search summary only) [HN 34407901](https://news.ycombinator.com/item?id=34407901)
- Account lockout threads on HN: "Apple has locked my Apple ID, and I have no recourse. A plea for help" [HN 46252114](https://news.ycombinator.com/item?id=46252114); "Apple users are being locked out of their Apple IDs with no explanation" [HN 40177617](https://news.ycombinator.com/item?id=40177617); "Thieves took their iPhones. Apple won't give their digital lives back" [HN 43755753](https://news.ycombinator.com/item?id=43755753). Commenters recommend Parachute, PhotoSync, and Time Machine of a Mac set to download originals, and note iCloud Photos "works as a two-way sync and not a backup". (search summary only)
- Tech press makes the same point: 9to5Mac's "iCloud Photos backups are discouraged by design and that's a dangerous problem for users" says there is no way to create local backups while using Optimize Storage. (search summary only) [9to5Mac](https://9to5mac.com/2022/06/26/icloud-photos-backups-are-discouraged-by-design-and-thats-a-dangerous-problem-for-users/)
- Six Colors (2025) notes you could be locked out of your account "because of a reason Apple won't inform you of", describes a reader workaround of a second macOS user account signed into iCloud to hold originals, and mentions iCloud Photos Downloader. (search summary only) [Six Colors](https://sixcolors.com/post/2025/08/work-around-icloud-photos-optimized-limitations/)
- Macworld reported about half of a 2,000-photo library disappearing from an iPhone after iCloud Photo Library was turned off with Optimize Storage on. (search summary only) [Macworld](https://www.macworld.com/article/3250204/photography/warning-if-you-turn-off-icloud-photo-library-in-ios-you-may-unintentionally-delete-optimized-images.html)
- Self-hoster blogs describe the move to Immich as harder than hosting it: a 4 TB family library where the difficulty was "cleaning old backups, downloading from iCloud, importing safely, and verifying everything before deleting anything". (search summary only) [mustafa.net](https://mustafa.net/2026/04/28/escaping-icloud-self-hosting-4tb-of-photos-with-immich/)
- Apple Support Communities: users ask why Shared Albums are limited to low quality [thread 256124221](https://discussions-jp-prz.apple.com/thread/256124221), and report albums missing on icloud.com while fine locally [thread 256220958](https://discussions.apple.com/thread/256220958). A banner on one thread says the forum closes to new posts on 2026-11-20. (search summary only) [thread 256233108](https://discussions.apple.com/thread/256233108)

### Inferences
- The broad audience does not ask for a feature list. It asks for "one button that gives me a real, complete copy" and reassurance against account loss. A CLI in Docker does not reach them; paid GUI apps (Parachute, PhotoSync) do.
- The self-hosted audience's complaints match the GitHub threads: re-auth, Shared Albums, Apple-side outages.

### Gaps
- Reddit (r/selfhosted, r/DataHoarder, r/applehelp, r/iCloud, r/immich) could not be read at all: the search tool refuses the domain and returned no Reddit results. No upvote counts exist in these notes for Reddit.
- HN point and comment counts for the threads above could not be read (news.ycombinator.com and hn.algolia.com are outside this session's allowed hosts).
- Nothing found on Memories or duplicates as a backup complaint beyond icloudpd's 1-vote Memories request.

## 3. Which complaints come with "I would pay for", "why does nothing do this", or large vote counts

### Takeaway
I found no quote containing "I would pay for". The nearest evidence of willingness to pay is that paid Mac apps exist for this job and that a company offered to sponsor icloudpd's maintenance. "Why does nothing do this" language appears only around Shared Albums and the missing "download all" button.

### Cited Findings
- Sponsorship offer: in the icloudpd maintainer thread a commenter said his company might sponsor maintenance. [icloudpd #1305](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1305)
- Paid tools sell into this need: Parachute Backup for Mac is listed at $4.99 and describes itself as a set-and-forget backup companion for iCloud Photos and iCloud Drive, read-only, covering originals, edits and Shared Albums. (search summary only) [App Store listing](https://apps.apple.com/app/parachute-backup/id6748614170)
- Largest vote counts found, in order: about 46 thumbs-up on the 2FA Airplane Mode workaround comment and 15 on its issue [docker-icloudpd #933](https://github.com/boredazfcuk/docker-icloudpd/issues/933); 22 on ADP [icloudpd #687](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/687); 22 on album-named folders [icloudpd #125](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/125); 17 on delete after download [icloudpd #368](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/368); 17 on the 2023 login failure [icloudpd #729](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/729); 15 plus 1 heart on rolling deletion [icloudpd #646](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/646); 9 plus 5 hearts on Shared Albums [icloudpd #1019](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1019).
- "Nothing does this" language: Shared Albums "would make it a complete iCloud sync tool" (paraphrase of the requester) [docker-icloudpd #950](https://github.com/boredazfcuk/docker-icloudpd/issues/950); "there is no official way to download all (400 Gb) photos" (search summary only) [HN 46578953](https://news.ycombinator.com/item?id=46578953).
- For scale, features unrelated to iCloud draw far more votes in Immich: automatic stacking 487, OCR 319. [Immich discussions](https://github.com/immich-app/immich/discussions?discussions_q=icloud+sort%3Atop)

### Inferences
- Of the already-fulfilled high-vote items, ADP (icloudpd 1.33.0 per the brief), Shared Library (2023), delete after download and album filters are done; album-named folders are done in kei and icloud-photos-sync but still open in icloudpd.
- The only high-vote items no tool has closed are sign-in friction and Shared Albums.

### Gaps
- Without Reddit, the search for "I would pay" statements is incomplete. Absence here is not evidence of absence.

## 4. Workarounds people use today and what is wrong with each

### Takeaway
Every workaround trades one of three things: you need a Mac with disk for the whole library, or you accept periodic 2FA and Apple-side breakage, or you accept a lossy copy made by an iPhone app. None is unattended, complete and Mac-free at once.

### Cited Findings
- Mac with Photos set to "Download Originals", then Time Machine or export: needs local disk for the full library; about 30 hours for 70k photos in one report; a new Mac silently failed to pull a 10-year library in another. (search summary only) [HN thread](https://news.ycombinator.com/item?id=46579490). Photos' own export does not carry named people: "Photos does not provide a way to copy persons (faces) from one library to another". (search summary only) [MacRumors forum](https://forums.macrumors.com/threads/exporting-photos-from-mac-photos-app-including-people-names-faces.2373154/)
- osxphotos (Mac only): the richest metadata, including faces; but it broke on macOS 26 for shared albums until a 2026-02 beta [osxphotos #2003](https://github.com/RhetTbull/osxphotos/issues/2003), and users report slow incremental exports to SMB shares (45 comments) [osxphotos #2087](https://github.com/RhetTbull/osxphotos/issues/2087). Guides that use it to leave for Immich warn that Immich's face groups will not match Photos' People and to "expect a re-tagging pass". (search summary only) [Big Iron guide](https://www.bigiron.cc/guides/escaping-icloud-photos-to-immich-with-osxphotos)
- Parachute Backup (Mac $4.99, plus an iOS companion): reviews say it is "not automatic like Google Photos" unless driven by Shortcuts, one review is titled "Not good for large libraries", and the iOS app notes that on iOS/iPadOS 26.5 and later file modification dates change unexpectedly. (search summary only) [App Store listing](https://apps.apple.com/app/parachute-backup/id6748614170)
- icloudpd and its Docker image: 2FA again about every two months by Apple's choice; the docs say "This interval is currently two months" [icloudpd authentication docs](https://icloud-photos-downloader.github.io/icloud_photos_downloader/authentication.html); codes that never arrive [docker-icloudpd #933](https://github.com/boredazfcuk/docker-icloudpd/issues/933); a container that restarts forever when sign-in is needed [docker-icloudpd PR #959](https://github.com/boredazfcuk/docker-icloudpd/pull/959); no Shared Albums [icloudpd #1019](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1019); stalled by Apple's indexing state since 2026-10 [icloudpd #1387](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1387).
- Immich iPhone app: it can upload only what the Photos framework has locally, so with Optimize Storage "I'm stuck leaving the immich app in the foreground" and a spouse's phone that lacks space for originals cannot be backed up this way [Immich discussion #24961](https://github.com/immich-app/immich/discussions/24961); it uploads a rendered version rather than the unmodified original, and the request to change that was closed as not planned [Immich #33714](https://github.com/immich-app/immich/issues/33714); a blog reports reduced-resolution uploads with Optimize Storage on (search summary only) [budgethomelab.com](https://budgethomelab.com/articles/immich-icloud-optimize-storage-trap/).
- Shared Albums script (Tommes4711, MIT, 1 star, 3 commits): logs in with pyicloud, uses the `sharedstreams` endpoints icloud.com uses, downloads "the highest available resolution per photo"; cannot run unattended, and comments and likes are not preserved. [icloud-private-shared-albums-downloader](https://github.com/Tommes4711/icloud-private-shared-albums-downloader)
- A commenter built a macOS-only tool to download originals without syncing into Photos, and said it does not preserve albums yet. (search summary only) [HN thread](https://news.ycombinator.com/item?id=46578921)

### Inferences
- A server-side pull through the web API is the only route that gets true originals and edits for a family member whose phone uses Optimize Storage and who owns no Mac. That is the structural advantage of kei and icloudpd over phone apps and Mac tools.
- kei already records that an account holding a shared album exposes `SharedCollection-{UUID}` zones in the same photo service it syncs (kei CHANGELOG, v0.23.0, 2026-08-01), and it currently skips them. That is a second possible route to Shared Albums besides the `sharedstreams` endpoints. [kei CHANGELOG](https://github.com/rhoopr/kei/blob/main/CHANGELOG.md)

### Gaps
- PhotoSync's specific shortcomings were not researched; it appeared only as a recommendation in HN summaries.
- Whether the `sharedstreams` script still works for Shared Albums upgraded to the iOS 27 format is unknown.

## 5. Pain points of Apple's own export routes

### Takeaway
Apple's routes are one-shot, slow, and lose structure. None is incremental, and the privacy export and the transfer tool are both unavailable while Advanced Data Protection is on.

### Cited Findings
- privacy.apple.com: delivered in chunks, described by an HN commenter as "25gb chunks"; guides say it can take days for a large library. (search summary only) [HN 46252114 comments](https://news.ycombinator.com/item?id=46252114), [mustafa.net guide](https://mustafa.net/2026/08/01/how-to-move-your-icloud-photos-to-immich-with-icloudpd/)
- A user reported the iCloud Drive and Photos packages held 4 to 5 GB when about 200 GB was expected; the thread closed without a recorded fix. (search summary only) [Apple Community 256206107](https://discussions.apple.com/thread/256206107)
- The export's layout causes import errors downstream: immich-go's reader for it assigns wrong capture dates when videos share a filename and mixes up metadata for duplicate names. [immich-go #1506](https://github.com/simulot/immich-go/issues/1506), [immich-go #1314](https://github.com/simulot/immich-go/issues/1314)
- Apple's transfer tool: "Some data and formats available in iCloud Photos — such as Smart Albums, Live Photos, or some RAW files — may not be available when you transfer your content to another service", and "You can't export photo or video data from iCloud while Advanced Data Protection for iCloud is turned on for your account." (search summary only; quoted from Apple's wording) [Apple Support 118257](https://support.apple.com/118257)
- iCloud for Windows: users report HEIC delivered with the format setting greyed out [Apple Community 255842243](https://discussions-jp-prz.apple.com/thread/255842243), Windows 11 errors 0x800701AA and 0x80070184 with 11 of 34 files downloaded [Apple Community 256233108](https://discussions.apple.com/thread/256233108), and lower-than-original resolution in an older thread [Apple Community 252110183](https://discussions.apple.com/thread/252110183). (search summary only)
- Classic Shared Albums stored reduced copies: 2,048 pixels on the long edge for photos and about 720p for video. (search summary only) [Apple Community 250012771](https://discussions.apple.com/thread/250012771)
- iOS 27 (reported released 2026-09-14) rebuilt Shared Albums: new or upgraded albums keep originals at full resolution, count against the owner's iCloud storage including what other participants add, require iCloud Photos, and can be joined from Android and Windows. Old albums are not converted automatically. (search summary only) [MacRumors 2026-08-20](https://macrumors.com/2026/08/20/ios-27-shared-albums-eat-into-icloud-storage), [MacRumors 2026-06-08](https://macrumors.com/2026/06/08/apple-brings-icloud-shared-albums-to-android), [MacRumors 2026-08-21](https://www.macrumors.com/2026/08/21/ios-27-lets-other-people-use-your-icloud-storage/)

### Inferences
- The iOS 27 change makes Shared Albums a first-class place where originals live, and it makes other people's photos cost the album owner storage. Both raise the value of backing Shared Albums up, and of pruning them. This lands on need 2 and need 3 at once.

### Gaps
- The iOS 27 Shared Albums details were not read from Apple or MacRumors directly; release date and exact rules need a primary-source check.
- I found no confirmed per-download item limit for icloud.com, and no source for how long the privacy export takes in days.
- A search summary attributed a Google-Photos-only transfer path to "Apple's March 7, 2026 DMA compliance report", but I could not identify the page it came from. Italy's competition authority is reported to have opened a DMA probe on iCloud interoperability; details were truncated. (search summary only) [MacRumors forum](https://forums.macrumors.com/threads/apple-faces-first-italian-dma-probe-on-icloud-interoperability.2484044/)

## 6. Demand for backing up more of the Apple account than photos

### Takeaway
I found tools but no measured demand. The evidence is that several small projects exist and that the leading paid Mac app bundles iCloud Drive with Photos; nothing shows this demand approaching the photo demand.

### Cited Findings
- evantahler/icloud-backup: "Append-only backup of iCloud Photos, Drive (Desktop & Documents), Notes, and Contacts to any locally-mounted directory", macOS only, reads local databases with no Apple API calls, 17 stars. [evantahler/icloud-backup](https://github.com/evantahler/icloud-backup)
- Parachute covers iCloud Photos and iCloud Drive. (search summary only) [App Store listing](https://apps.apple.com/app/parachute-backup/id6748614170)
- Notes: an open-source Mac exporter states "there is no good workflow or mechanism built into Apple Notes that allows you to export all your notes or a group of your notes at once". (search summary only) [apple-notes-exporter](https://github.com/kzaremski/apple-notes-exporter)
- Messages, Health, call history: tools read a local iPhone backup instead of iCloud (OpenExtract, Phosphor). (search summary only) [OpenExtract](https://github.com/charleswest775/openextract), [Phosphor](https://github.com/momenbasel/Phosphor)
- Apple's privacy export of Notes strips clickable links to plain text, per one user. (search summary only) [Apple Community 256188501](https://discussions-cn-prz.apple.com/thread/256188501)

### Inferences
- The lockout stories are about the whole account, so "back up my Apple account" is the broad framing, but photos are what people name first in every thread found. A whole-account tool is a wider pitch with weaker proof.

### Gaps
- No vote counts, star trends or surveys on whole-account backup demand. No comparison with photo demand beyond the absence of requests for Drive or Notes in the photo tools' trackers, which were not specifically searched for it.

## 7. Demand tied to money: shrinking the plan, avoiding the 2 TB to 6 TB jump

### Takeaway
Money is the best-evidenced motive after sign-in pain. In icloudpd it shows up as the delete-after-download family of requests; in forums as complaints that 2 TB to 6 TB triples the bill with no tier between.

### Cited Findings
- US pricing as posted by a forum user: 2 TB at $10 a month, 6 TB at $30 a month; another wrote "it's too big a jump from 2TB to 6TB and then 12TB"; another, "I've used 160gb I'm trying to get it back to 150, I don't want to upgrade my storage. It's such a big price jump". (search summary only) [MacRumors forum, 6TB and 12TB plans thread](https://forums.macrumors.com/threads/apple-launches-new-6tb-and-12tb-icloud-plans.2403039/page-12)
- UK 2 TB plan rose to £8.99 a month; TechRadar headlined reader anger "that's just greediness". Sources disagree on whether the old price was £6.99 or £7.99. (search summary only) [TechRadar](https://techradar.com/phones/iphone/thats-just-greediness-apple-fans-left-furious-over-icloud-price-increases); Apple raised prices again in Brazil, Chile and Peru in May 2025 (search summary only) [MacRumors](https://www.macrumors.com/2025/05/26/apple-raises-icloud-prices-in-three-countries/)
- icloudpd's storage RFC names cost as the motive and its unbuilt exceptions are still requested in December 2026. [icloudpd #1046](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/1046)
- The four closed deletion requests total 52 thumbs-up. [#368](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/368), [#646](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/646), [#332](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/332), [#124](https://github.com/icloud-photos-downloader/icloud_photos_downloader/issues/124)
- iOS 27 Shared Albums now consume the owner's storage, including other people's contributions. (search summary only) [MacRumors 2026-08-21](https://www.macrumors.com/2026/08/21/ios-27-lets-other-people-use-your-icloud-storage/)
- Six Colors ran a piece on reducing iCloud Photos storage sizes in June 2025. (search summary only) [Six Colors](https://sixcolors.com/post/2025/06/reducing-suboptimal-icloud-photos-storage-sizes/)

### Inferences
- The price step is concrete: a family that crosses 2 TB pays about $240 a year more. A tool that shows what a library costs and safely moves the cold part out of iCloud speaks to the broad audience in money terms, which the other needs do not.
- The catch is that archived photos leave the iPhone, so this need is only solved together with somewhere to look at them, and it means deleting from iCloud, which is the opposite of kei's current "never deletes" stance and carries real loss risk.

### Gaps
- No data on how many users sit near the 200 GB or 2 TB limits, or what share of their storage is photos.
- No evidence found of anyone measuring savings achieved with `--keep-icloud-recent-days`.
