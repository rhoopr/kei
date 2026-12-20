# Other providers and timely hooks (state as of 20 December 2026)

Method note for the report writer. Web search worked throughout. Page fetches worked for github.com only. These hosts were blocked by the session's network settings, so claims from them rest on search-result summaries, not full-page reads: developers.google.com, hn.algolia.com, news.ycombinator.com, forum.rclone.org, rclone.org, www.apple.com, tidbits.com, hey.paris, 9to5google.com, www.ghacks.net. Hacker News point and comment counts could not be retrieved at all. Star counts marked "fetched" were read from the GitHub repository page on 20 December 2026.

## Part 1, Q1. Google Photos: Library API after 2025, Picker API, and whether any tool can still do a full automated backup

### Takeaway
Since 31 March 2025 no official Google API lets a third-party tool list or download a user's whole Google Photos library, and the Picker API and Data Portability API do not fill the gap. The only complete official route is Google Takeout, which gained scheduled incremental exports in June 2026; every API-style full-library route left is browser automation or a reverse-engineered client.

### Cited Findings
- Library API: the `photoslibrary.readonly`, `photoslibrary.sharing` and `photoslibrary` scopes were removed on 31 March 2025; calls that rely only on them return 403 PERMISSION_DENIED, and apps can only list, search and retrieve albums and media the app itself created. [Google Photos API updates](https://developers.google.com/photos/support/updates)
- rclone's documentation states "From March 31, 2025 rclone can only download photos it uploaded", and that rclone v1.70 may need `rclone config reconnect`. [rclone Google Photos docs](https://rclone.org/googlephotos)
- An rclone forum commenter says switching tools does not help because the restriction is in Google's API; rclone's author judged the Picker API "probably a non starter for rclone". [rclone forum thread 54310](https://forum.rclone.org/t/google-photos-no-longer-allowing-rclone-access-to-all-photos-any-workarounds-why-not-add-this-feature-to-gphotosdl/54310); [rclone forum thread 47938](https://forum.rclone.org/t/add-the-new-google-photos-picker-api-to-rclone/47938)
- Picker API model: the app creates a session, the user picks items in Google Photos, the app polls and then lists only the picked items. `maxItemCount` defaults to 2000. [Picker sessions reference](https://developers.google.com/photos/picker/reference/rest/v1/sessions)
- Picker limits, as recorded in a third-party pull request that quotes Google's docs and discovery documents (merged 28 September 2026): values above 2000 are coerced to 2000; base URLs stay active 60 minutes; the `d` download parameter keeps Exif "except the location metadata"; `dv` returns "a high quality, transcoded version of the original video"; a `PickedMediaItem` has no album, description or location field. [Ownpace PR #1313](https://github.com/Robbes/Ownpace/pull/1313)
- Data Portability API: per the same PR, the v1 and v1beta discovery documents (revision 20260924) list 73 scopes with no Google Photos scope; the only photo scopes are `maps.photos_videos` and `streetview.imagery`. Alphabet's DMA compliance report (6 March 2026) says the API "is available for end users in all EEA countries, the UK, and Switzerland". [Ownpace PR #1313](https://github.com/Robbes/Ownpace/pull/1313); [Alphabet DMA compliance report](https://storage.googleapis.com/transparencyreport/report-downloads/pdf-report-bb_2025-3-7_2026-3-6_en_v1.pdf)
- Data Portability API access needs Google app verification because it uses sensitive and restricted scopes, and data may be used only for the approved purpose. [Data Portability API policy](https://developers.google.com/data-portability/policy)
- Takeout scheduled exports: "Automatically create an archive of your selected data every 2 months for one year. The first archive will be created immediately." Users in the Advanced Protection Program cannot use them. [Google help: download your data](https://support.google.com/accounts/answer/3024190)
- Incremental Takeout for Photos (announced 1 June 2026): the first scheduled export is full; later ones include only photos and videos added, edited or changed since the last successful export; Google Photos must be the only product selected; up to six exports in a year, then the schedule must be set up again; archives up to 50 GB; delivery by email link or to Google Drive, Dropbox, Box or OneDrive. [9to5Google](https://9to5google.com/2026/06/01/google-photos-schedule-export/); [gHacks](https://www.ghacks.net/2026/06/02/google-photos-adds-incremental-exports-to-takeout-to-avoid-re-downloading-entire-libraries/); [Android Authority](https://androidauthority.com/google-photos-incremental-takeout-3673297/); [WinBuzzer](https://winbuzzer.com/2026/06/07/google-photos-makes-takeout-exports-recurring-backups-xcxwbn/)
- Takeout reliability, from a third-party 2026 guide: archives expire after about 7 days, can be downloaded at most 5 times, and "recurring exports still require manual downloads, so do not treat that option as automatic backup"; missing one archive part can leave gaps in years, albums or JSON sidecars. [DEV guide, 2026](https://dev.to/poeck/backup-photos-from-google-photos-a-2026-guide-5d9p)
- gphotosdl (rclone's workaround, 155 stars, fetched): runs a headless browser plus a local HTTP proxy so rclone can fetch original-resolution files from the Google Photos website; README limits: "Currently only fetches one image at once", "if it goes wrong then it will hang forever most likely", one Google user per browser profile. A late-2026 forum thread still asks for listing to be added. [rclone/gphotosdl](https://github.com/rclone/gphotosdl); [rclone forum thread 54310](https://forum.rclone.org/t/google-photos-no-longer-allowing-rclone-access-to-all-photos-any-workarounds-why-not-add-this-feature-to-gphotosdl/54310)
- gphotos-sync (2.1k stars, fetched): archived. GitHub's banner says archived 17 March 2026; the README says "This project was archived on Oct 4th 2024". Its README lists long-standing API defects: transcoded video, non-original images, GPS stripped. [gilesknap/gphotos-sync](https://github.com/gilesknap/gphotos-sync)
- immich-go (7.3k stars, AGPL-3.0, fetched): imports Google Photos Takeout archives (`from-google-photos`, pairing photos with JSON metadata), iCloud takeouts (`from-icloud`), folders, Picasa folders and other Immich servers. It does not talk to Google's APIs. [simulot/immich-go](https://github.com/simulot/immich-go)
- gpmc (431 stars, MIT, fetched): "Google Photos client based on reverse engineered mobile API". Upload only; auth data is captured from the Android app's traffic (ReVanced build or rooted device). No download or listing feature is described. [xob0t/google_photos_mobile_client](https://github.com/xob0t/google_photos_mobile_client)
- gphotos-export (PyPI, 2026): bulk-downloads a library in original quality "via undetected browser automation". [gphotos-export on PyPI](https://pypi.org/project/gphotos-export/)
- A third-party open letter argues Google should offer an API equivalent to Takeout that permits automated, scheduled exports. [Kilian Lehn, "Google Photos API: Broken Promises"](https://familylehn.com/google-photos-api-open-letter)

### Inferences
- No ToS-clean tool can do a continuous, API-driven full-library Google Photos backup in December 2026. The routes are: (a) Takeout, official, complete, bi-monthly at best; (b) headless-browser scraping (gphotosdl, gphotos-export), unofficial, fragile and against the spirit of Google's automated-access rules; (c) reverse-engineered mobile API, unofficial, currently upload-only in the public tool found.
- The June 2026 incremental Takeout plus delivery to Drive, Dropbox or OneDrive creates a compliant, mostly hands-off pipeline that a tool could own: the user schedules once per year, the tool watches the destination folder through that storage provider's official API, verifies and unpacks each archive, merges JSON sidecars, and keeps a catalog. Latency is up to two months. I found no tool that does exactly this end to end.
- Because the Picker caps at 2000 items per session, strips location and transcodes video, it is unusable for backup even with repeated manual sessions.

### Gaps
- I could not read Google's update page, Picker guides or Data Portability scope list directly (host blocked); Picker and scope details come from search summaries and one third-party PR that quotes them.
- No source says whether incremental Takeout archives carry album membership, deletions or JSON sidecars in the same form as full exports.
- No measured failure rate for scheduled Takeout was found.
- Whether Google enforces its terms against gphotosdl-style browser automation (account action) is undocumented in what I found.

## Part 1, Q2. Amazon Photos, OneDrive, Samsung, Dropbox, Flickr, SmugMug, Meta: official API or workable unofficial route

### Takeaway
OneDrive, Dropbox, Flickr and SmugMug have official APIs that can return originals; Amazon Photos and Samsung have none that I could find, and Meta offers only user-initiated transfer and download tools. Amazon Photos has a working but cookie-based unofficial client with 105 stars.

### Feasibility table

| Provider | Official programmatic route | Unofficial route | Full automated incremental original-quality backup with albums and metadata | Terms status |
|---|---|---|---|---|
| Google Photos | None for full library since 31 Mar 2025. Takeout scheduled incremental exports every 2 months (June 2026). | gphotosdl headless browser; gphotos-export browser automation | Only via Takeout, with up to 2 months lag and yearly renewal | Takeout is official. Browser automation and reverse-engineered clients are unofficial. |
| Amazon Photos | None found. rclone removed its Amazon Drive backend after Amazon Drive shut on 31 Dec 2023. | `amazon_photos` Python client using browser cookies | Technically yes through the unofficial client (query, albums, download) | Undocumented API. Depends on session cookies; can break without notice. |
| OneDrive (Microsoft) | Microsoft Graph, including a `cameraroll` special folder; rclone backend with metadata support | Not needed | Yes for files; it is file storage, so no photo-library album model was confirmed | Official |
| Samsung Gallery / Samsung Cloud | None found. Gallery sync with OneDrive ended 30 Sep 2026; photos already synced stay in OneDrive | None found | Only by reading the user's OneDrive | Official through OneDrive |
| Dropbox camera uploads | Dropbox API exists and rclone has a Dropbox backend | Not needed | Likely yes as plain files (not verified from Dropbox docs) | Official |
| Flickr | Official API; `flickr.photos.getSizes` returns the original URL "where permissions allow" | Not needed | Yes for Pro accounts. Free accounts lost original and large downloads from 15 May 2025 | Official, under Flickr API terms |
| SmugMug | Official API (older API returned original URLs to the owner) | Not needed | Likely yes (v2 not verified) | Official |
| Meta (Facebook, Instagram) | "Transfer Your Information" to Google Photos, Dropbox, Koofr, Backblaze; manual "Download Your Information". Destinations must register a Data Transfer App | None assessed | No. One-time snapshots started by the user | Official but not automatable by a CLI |
| Apple iCloud Photos (for comparison) | privacy.apple.com transfer to Google Photos; Account Data Transfer API for vetted third parties (EU, UK, Japan) | Web API as used by kei and icloudpd | Covered by other researchers | See Q3 |

### Cited Findings
- Amazon Photos unofficial client (105 stars, 28 forks, MIT, fetched): authenticates with browser cookies (`session-id`, `ubid-*`, `at-*`); supports library queries with filters, album listing, single downloads and `download_zip()`, upload, trash and restore; README says the PyPI package is out of date, that uploads and downloads may fail outside Canada without `discover_endpoints()`, and that the search section is an "Undocumented API, endpoints last checked Dec 2026". [trevorhobenshield/amazon_photos](https://github.com/trevorhobenshield/amazon_photos)
- The PyPI page for the same library describes it as "Undocumented API, current endpoints valid Dec 2023" and notes batch downloads use the zip endpoint the web interface uses. [amazon-photos on PyPI](https://pypi.org/project/amazon-photos)
- Amazon Drive was discontinued on 31 December 2023 and rclone removed the backend in v1.66.0. [rclone Amazon Drive page](https://rclone.org/amazonclouddrive); [rclone 1.66.0 changelog](https://www.softpedia.com/progChangelog/Rclone-Changelog-259585.html)
- Amazon Photos remains included with Prime with unlimited full-resolution photo storage in the US, Canada, UK, Germany, France, Italy, Spain and Japan; without Prime, 5 GB. A redesign with a memory feed, AI search and Alexa controls shipped on iOS in May 2026. [About Amazon](https://www.aboutamazon.com/news/amazon-prime/how-to-use-amazon-photos-storage); [PetaPixel, 5 May 2026](https://petapixel.com/2026/05/05/amazon-photos-redesign-adds-memory-feed-ai-search-and-alexa-controls/)
- OneDrive: Microsoft Graph documents special folders including the camera roll (`cameraroll`), reachable with `GET /me/drive/special/{name}` for delegated personal accounts. Microsoft's pages disagree on whether camera roll is available on personal accounts or only Business. [Graph specialFolder](https://learn.microsoft.com/en-us/graph/api/resources/specialfolder); [Get a special folder](https://learn.microsoft.com/graph/api/drive-get-specialfolder)
- rclone's OneDrive backend gained metadata support in v1.66.0. [rclone 1.66.0 changelog](https://www.softpedia.com/progChangelog/Rclone-Changelog-259585.html)
- Samsung Gallery stopped syncing directly with OneDrive on 30 September 2026; new users cannot link the apps; photos already in OneDrive stay there; Microsoft tells users to turn on OneDrive camera backup. [Microsoft support](https://support.microsoft.com/en-us/onedrive/changes-to-samsung-gallery-sync-and-onedrive); [Samsung UK](https://www.samsung.com/uk/support/mobile-devices/what-has-changed-with-sync-with-onedrive-in-the-gallery-app/)
- Samsung has not said whether it will offer its own cloud backup replacement. [9to5Google, 25 May 2026](https://9to5google.com/2026/05/25/samsung-gallery-is-ditching-onedrive-integration/)
- Samsung Cloud earlier discontinued its own Gallery Sync and Drive features in favor of OneDrive, with stored data deleted after the transition. [Samsung support](https://www.samsung.com/ae/support/mobile-devices/changes-to-gallery-sync-samsung-cloud-drive-and-premium-storage/)
- Flickr API: `flickr.photos.getSizes` "will return the full original URL where permissions allow"; originals are the exact uploaded file. [Flickr API URL docs](https://flickr.com/services/api/misc.urls.html)
- Flickr restricted downloads of original and large sizes (over 1024px) for free accounts from 15 May 2025. [Flickr blog, 15 Apr 2025](https://blog.flickr.net/en/2025/04/15/service-update-original-large-size-download-limitations-on-free-accounts/); [PetaPixel](https://petapixel.com/2025/04/16/flickr-restricting-download-sizes-for-free-accounts/)
- Flickr's inactive account policy asked users to log in before 31 August 2026. [Flickr blog](https://blog.flickr.net/?p=93274)
- SmugMug: a SmugMug API developer wrote that `smugmug.images.getInfo` or `getURLs` called as the image owner returns the original URL (older API). [dgrin forum](https://dgrin.com/discussion/comment/828871/)
- Meta's Transfer Your Information tool sends photos and videos to Google Photos, Dropbox, Koofr and Backblaze, is built on Data Transfer Project code, and transfers what exists at the time of the request. Becoming a destination requires creating a Data Transfer App. [Meta developer blog, 18 Oct 2022](https://developers.facebook.com/blog/post/2022/10/18/data-portability-and-our-transfer-your-information-tool/); [Dropbox help](https://help.dropbox.com/create-upload/import-facebook-photos-videos); [Meta data portability onboarding](https://developers.facebook.com/documentation/data-portability/onboarding-guide)

### Inferences
- The providers with clean official APIs (OneDrive, Dropbox, Flickr, SmugMug) are the ones rclone or generic sync tools already serve, so they add little novelty. The two largest consumer photo clouds after iCloud, Google Photos and Amazon Photos, are exactly the ones without a full-library API.
- Samsung users are now OneDrive users for backup purposes. A OneDrive source would cover the Samsung migration wave of September 2026.
- An Amazon Photos source built on the cookie-based web API is technically workable and is the least-served niche (105 stars on the only client found), but it carries the same class of risk kei already carries with iCloud's web API.

### Gaps
- I found no statement from Amazon on third-party or automated access to Amazon Photos, and did not read Amazon's Conditions of Use.
- Dropbox's official docs, SmugMug API v2 docs and rclone's current backend list were not readable; Dropbox camera uploads being a plain folder is unverified.
- Whether rclone has an iCloud Photos or Flickr backend was not confirmed.
- No tool-level reliability data for the Amazon client (the README's "last checked Dec 2026" note covers only its search section).

## Part 1, Q3. Data portability law: what DMA and Data Act oblige Apple and Google to offer, and whether an open-source tool can use those routes

### Takeaway
DMA Article 6(9) requires gatekeepers to give end users and authorised third parties "effective, continuous and real-time" portability, but Google's Data Portability API has no Google Photos scope and Apple's route requires a vetted Apple Developer Program account and covers only EU, UK and Japan users. Neither is a route an open-source CLI can use directly for photo libraries today.

### Cited Findings
- Article 6(9) DMA requires effective, continuous and real-time portability of data provided or generated by the end user, including to authorised third parties; joint Commission and EDPB draft guidance (October 2025) says this covers porting "on an uninterrupted basis" and includes on-device data generated in the context of a core platform service. [European Commission DMA developer portal](https://digital-markets-act.ec.europa.eu/developer-portal/end-user-data-portability_en); [EDPB and Commission joint guidelines, public consultation](https://www.edpb.europa.eu/system/files/2025-10/joint_com-edpb_gls_interplay_dma_gdpr_for_public_consultation_en.pdf)
- Apple's DMA compliance summary (7 March 2026) says Apple provides "continuous and real-time access to the relevant data through scheduled downloads as well as the option to have in-scope data transferred to and used by authorized third parties", who are authorized by end users and vetted by Apple. [Apple DMA compliance report, March 2026](https://www.apple.com/legal/dma/NCS-March-2026.pdf)
- Apple's Account Data Transfer API: access is by request form; the requester must be the Account Holder in the Apple Developer Program; Apple grants access unless its review finds a material risk to data protection or its own compliance; the account-data API returns data about users in the EU, UK and Japan. [Apple developer support](https://developer.apple.com/support/account-data-transfer-api-eu); [Apple developer support, general](https://developer.apple.com/support/account-data-transfer-api)
- Apple's consumer transfer tool: at privacy.apple.com, "Transfer a copy of your data" sends a copy of iCloud Photos to another service; needs two-factor authentication; child and Managed Apple Accounts are excluded. It launched in March 2021 for Google Photos. [Apple support 118257](https://support.apple.com/118257); [MacRumors, 3 Mar 2021](https://www.macrumors.com/2021/03/03/apple-transfer-icloud-photos-google-photos/)
- The reverse direction, Google Photos to iCloud Photos, launched in July 2024 on the open-source Data Transfer Project stack; the Data Transfer Initiative was formed in 2023 by Apple, Google and Meta. Press reported the transfer leaves Motion Photos, Live Photos and Memories behind. [BetaNews](https://betanews.com/article/transferring-photos-and-videos-from-google-photos-to-apple-icloud-photos-is-now-a-whole-lot-easier); [Gizchina, 11 Jul 2024](https://www.gizchina.com/2024/07/11/apple-google-seamless-data-transfer/)
- Google's Data Portability API: available in the EEA, UK and Switzerland; no Google Photos scope as of revision 20260924; Pixel and Nest data were added on 11 December 2025. [Ownpace PR #1313](https://github.com/Robbes/Ownpace/pull/1313); [Alphabet DMA compliance report](https://storage.googleapis.com/transparencyreport/report-downloads/pdf-report-bb_2025-3-7_2026-3-6_en_v1.pdf)
- The Data Transfer Project repository contains a Google portability extension (`portability-data-transfer-google`). [dtinit/data-transfer-project](https://github.com/dtinit/data-transfer-project/tree/master/extensions/data-transfer/portability-data-transfer-google)
- EU Data Act: most switching rules for "data processing services" applied from 12 September 2025; switching charges are allowed at cost until 12 January 2027; DMA gatekeepers cannot receive data under the Act's third-party data-access provisions. [Greenberg Traurig](https://gtlaw.com/en/insights/2025/9/cloud-switching-under-the-eu-data-act); [Latham & Watkins](https://www.lw.com/en/insights/2025/08/EU-Data-Act-Significant-New-Switching-Requirements-Due-to-Take-Effect-for-Data-Processing-Services); [Lexology, "Who Owns Portability?"](https://www.lexology.com/library/detail.aspx?g=678f6870-049e-4a3e-b0d8-6ea94275ceae)
- Commentators expect contested readings of "continuous" and "real-time". [Code Policy](https://www.codepolicy.org/post/the-digital-markets-act-managing-expectations-for-effective-data-portability)

### Inferences
- The legal routes are service-to-service: an authorised third party is a registered, vetted business with OAuth verification (Google) or a Developer Program account holder (Apple). A self-run open-source CLI has no standing as that third party unless the project's owner registers an app and ships its credentials, which then exposes one developer account to every user's traffic and to revocation.
- The legal hook that a CLI can use is indirect: Takeout (Google) and privacy.apple.com transfers or downloads (Apple) are the consumer-facing compliance artifacts, and both can target cloud storage a tool can read officially.
- There is a visible gap between the DMA's "continuous and real-time" text and a Google Photos export that runs every two months and expires after a year. That gap is an advocacy and marketing angle, not a technical route.

### Gaps
- I could not read Apple's compliance report or developer pages directly; whether iCloud Photos is inside the Account Data Transfer API's data scope is unknown.
- I found no source on whether the Data Act's switching chapter covers consumer photo storage such as iCloud or Google Photos.
- No evidence of any open-source project approved as an authorised third party under either company's DMA portability program.

## Part 1, Q4. Open-source tools that back up more than one consumer photo cloud behind one interface

### Takeaway
I found no open-source tool that does live, incremental backup from two or more consumer photo clouds (iCloud, Google Photos, Amazon Photos) behind one interface. The closest are archive importers (Timelinize at 3.7k stars, immich-go at 7.3k) and rclone, whose Google Photos backend has been download-crippled since March 2025.

### Cited Findings
- Timelinize (3.7k stars, AGPL-3.0, fetched): users obtain export archives such as Google Takeout and import them; the README describes no direct API connections and calls the project unstable with a changing schema. Its author said an earlier version used the Google Photos API. [timelinize/timelinize](https://github.com/timelinize/timelinize); [Show HN: Timelinize](https://hn.svelte.dev/item/45504973); [Gigazine, 8 Oct 2025](https://www.gigazine.net/gsc_news/en/20251008-timelinize)
- A third-party write-up says Timelinize does not continuously pull from live APIs and users must export and reimport periodically. [dev.co](https://dev.co/devops/open-source/timelinize)
- immich-go (7.3k stars, AGPL-3.0, fetched) reads Google Takeout, iCloud takeouts, folders and Picasa folders, and writes to an Immich server. [simulot/immich-go](https://github.com/simulot/immich-go)
- icloudpd (12.6k stars, 899 forks, fetched; latest release v1.36.2) is iCloud only and is "Developed and maintained by volunteers". [icloud-photos-downloader](https://github.com/icloud-photos-downloader/icloud_photos_downloader)
- gphotos-sync (2.1k stars, archived) was Google Photos only. [gilesknap/gphotos-sync](https://github.com/gilesknap/gphotos-sync)
- photobak and its successor Timeliner (mholt) listed Google Photos as the only supported cloud. [mholt/photobak](https://github.com/mholt/photobak)
- Commercial multi-cloud products exist: gphotos-sync's README points to PhotoVaultOne, and PicBackMan sells Flickr and Dropbox migration. [gilesknap/gphotos-sync](https://github.com/gilesknap/gphotos-sync); [PicBackMan](https://www.picbackman.com/flickr-migration-tool)
- Immich, the destination most of these tools feed, reached 118.6k stars on a 9 November 2026 snapshot (55k to 87k during 2025; 94k in March 2026; 111k in August 2026). [Star History](https://www.star-history.com/immich-app/immich); [Immich 2025 year in review](https://immich.app/blog/2025-year-in-review)

### Inferences
- The "one tool, every photo cloud, live and incremental" slot is empty in open source. The reason is supply, not demand: after March 2025 only iCloud's web API and Amazon's undocumented web API allow enumeration, and Google is Takeout-only.
- The star distribution shows where attention sits: destinations (Immich 118k) dwarf extractors (icloudpd 12.6k, immich-go 7.3k, Timelinize 3.7k, gphotos-sync 2.1k). Extractors gain stars when they are the on-ramp to a popular destination.
- A credible multi-provider claim for kei in 2026 would be "iCloud live, Google Photos via managed incremental Takeout, Amazon Photos via web API", each with a different trust level that must be stated plainly.

### Gaps
- Star counts for GooglePhotosTakeoutHelper, Google-Photos-Toolkit, Ente and PhotoPrism were not retrieved.
- I did not confirm whether any 2026 project already automates "scheduled Takeout to Drive, then pull and unpack".

## Part 2, Q5. Apple account lockout and data loss stories, 2025 and 2026

### Takeaway
The standout event is the December 2025 lockout of developer and author Paris Buttfield-Addison after redeeming a $500 Apple gift card, which was covered across the Apple and tech press and on Hacker News before Apple restored the account on 18 December 2025. I found no single 2026 lockout story of the same size, but a steady stream of related events.

### Cited Findings
- 13 December 2025: Buttfield-Addison published "20 Years of Digital Life, Gone in an Instant, thanks to Apple". After he tried to redeem a $500 gift card bought at a major retailer, Apple disabled his roughly 25-year-old account, cutting off iCloud, his developer account and terabytes of family photos. [hey.paris](https://hey.paris/posts/appleid/); [The Register, 15 Dec 2025](https://www.theregister.com/2025/12/15/apple_dev_bad_gift_card_code/); [AppleInsider, 13 Dec 2025](https://appleinsider.com/articles/25/12/13/locked-out-how-a-gift-card-purchase-destroyed-an-apple-account)
- Attention: coverage by The Register, 9to5Mac, AppleInsider, TidBITS, heise, Boing Boing, Yahoo Tech, PhoneArena, TechTimes and Michael Tsai; John Gruber linked it and wrote that there was "a very active thread on Hacker News". The HN thread is titled "Apple has locked my Apple ID, and I have no recourse. A plea for help" (item 46252114). [Daring Fireball, 13 Dec 2025](https://daringfireball.net/linked/2025/12/13/buttfield-addison-apple-account); [Michael Tsai, 13 Dec 2025](https://mjtsai.com/blog/2025/12/13/locked-out-of-apple-account-due-to-gift-card/); [HN item 46252114](https://news.ycombinator.com/item?id=46252114); [9to5Mac, 18 Dec 2025](https://9to5mac.com/2025/12/18/apple-gift-card-safety-questioned-after-terrifying-account-lockout/); [heise](https://www.heise.de/en/news/Apple-account-blocked-Gift-card-triggers-days-long-lockout-11121440.html); [Boing Boing, 17 Dec 2025](https://boingboing.net/2025/12/17/apple-locked-a-30-year-customer-out-of-everything-over-a-gift-card.html)
- 18 December 2025: an Apple Executive Relations representative told him "it's all fixed". TidBITS noted that numerous reports indicate Apple Support often cannot resolve such lockouts. [TidBITS, 18 Dec 2025](https://tidbits.com/2025/12/18/compromised-apple-gift-card-saga-ends-well-but-risks-remain/); [TidBITS, 17 Dec 2025](https://tidbits.com/2025/12/17/compromised-apple-gift-card-leads-to-apple-account-lockout/)
- In the HN thread, the search summary reports commenters describing a wider pattern of Apple ID lockouts with denied appeals and no stated reason, and at least one saying they back up iCloud Photos to a separate Mac mini. [HN item 46252114](https://news.ycombinator.com/item?id=46252114)
- Apple Community threads show the ordinary-user version: "Unable to access 10 years of iCloud files after Apple locked my Apple Account", "How to recover photos from a permanently disabled iCloud account?". [Apple Community 256183853](https://discussions-jp-prz.apple.com/thread/256183853); [Apple Community 256195592](https://discussions.apple.com/thread/256195592)
- 2 May 2026: an HN story titled "Apple is Holding my Pictures Hostage Until I Accept Their New Terms of Service" (reported through a mirror). [HN mirror](https://news.ysimulator.run/item/8638)
- 17 November 2026: during an Apple outage some customers were signed out and could not sign back in. [Euro Weekly News, 17 Nov 2026](https://euroweeklynews.com/2026/11/17/apple-outage-chaos-as-iphone-users-locked-out-of-accounts-and-essential-services/)
- Google equivalent: in February 2026 PiunikaWeb reported a surge of Google accounts disabled over harmless family photos flagged as CSAM; one six-year-old account was restored after a second appeal. Google told TechRadar it had been banning accounts by mistake and that locked accounts' photos are not deleted. [PiunikaWeb, 3 Feb 2026](https://piunikaweb.com/2026/02/03/google-photos-false-csam-flags-users-locked-out/); [TechRadar](https://www.techradar.com/uk/computing/google-admits-its-been-banning-accounts-by-mistake-ceo-sundar-pichai-says-sms-fix-will-stop-lengthy-false-positive-lockouts-for-gmail-photos-and-drive)

### Inferences
- The Buttfield-Addison story spread because the victim was an insider (Apple developer, author), the trigger was mundane (a retail gift card), and the loss was total and automated. The resolution needed executive escalation that ordinary users do not have. That is the cleanest "why you need a copy you control" narrative of the period.
- The reaction pattern in what I could see is "keep an independent local copy", not "leave Apple". That favors a backup tool over a migration tool.

### Gaps
- HN points and comment counts for item 46252114 and any other lockout thread could not be retrieved (HN and Algolia blocked).
- I could not read the original post or the HN comments, so what commenters said they would do is thinly evidenced.
- No 2026 lockout story with comparable press coverage was found; that may reflect search limits, not absence.

## Part 2, Q6. iCloud pricing, outages, iOS photo bugs and Apple policy changes since 2024

### Takeaway
Since 2024 Apple has given users four kinds of reasons to want an independent copy: a photo-resurrection bug (May 2024), the UK withdrawal of end-to-end encryption (February 2025), regional iCloud+ price rises (May 2025 and July 2026), and in November 2026 both multi-service outages and a new policy of checking public iCloud links with account-level penalties.

### Cited Findings
- 15 May 2024: iOS 17.5 resurfaced photos deleted years earlier; fixed in iOS 17.5.1 (reported 21 May 2024); Apple attributed it to database corruption on device, not iCloud (24 May 2024). [MacRumors, 15 May 2024](https://www.macrumors.com/2024/05/15/ios-17-5-bug-deleted-photos-reappear/); [MacRumors, 21 May 2024](https://www.macrumors.com/2024/05/21/update-to-ios-17-5-1-fix-deleted-photos-bug/); [MacRumors, 24 May 2024](https://www.macrumors.com/2024/05/24/apple-explains-resurfaced-deleted-photos-bug)
- 21 February 2025: Apple stopped offering Advanced Data Protection to new UK users after a government demand under the Investigatory Powers Act; existing users would have to disable it. [TechCrunch, 21 Feb 2025](https://techcrunch.com/2025/02/21/apple-pulls-icloud-end-to-end-encryption-feature-for-uk-users-after-government-demanded-backdoor); [Apple support 122234](https://support.apple.com/122234)
- 4 August 2026: Malwarebytes reported the UK Home Office had again demanded access to encrypted iCloud data. [Malwarebytes](https://www.malwarebytes.com/?p=447093)
- 26 May 2025: Apple raised iCloud+ prices in three countries. [MacRumors, 26 May 2025](https://www.macrumors.com/2025/05/26/apple-raises-icloud-prices-in-three-countries/)
- 17 July 2026: Apple raised iCloud+ prices in Nigeria, Türkiye, Vietnam, Japan, Egypt, New Zealand, the Philippines and Indonesia by 11 to 55 percent; US pricing unchanged. [MacRumors, 17 Jul 2026](https://www.macrumors.com/2026/07/17/apple-icloud-plus-price-increase/); [9to5Mac, 17 Jul 2026](https://9to5mac.com/2026/07/17/apple-raises-icloud-subscription-prices-in-several-countries)
- 5 October 2026: Apple One prices rose in several European countries. [MacRumors, 5 Oct 2026](https://macrumors.com/2026/10/05/apple-one-price-increases-in-select-countries)
- 10 November 2026: an iCloud outage hit Mail, Calendar, Contacts, Photos and sign-in for 93 minutes (2:49 pm to 4:22 pm Pacific). [MacRumors, 10 Nov 2026](https://www.macrumors.com/2026/11/10/apple-icloud-calendar-outage/); [9to5Mac, 10 Nov 2026](https://9to5mac.com/2026/11/10/apple-confirms-ongoing-outage-affecting-icloud-and-more/); [TechBetweenTheLines](https://www.techbetweenthelines.com/icloud-outage-november-10-2026/)
- 17 November 2026: a broader outage hit iCloud sign-in, the App Store and other services; Apple blamed an internal update. [9to5Mac, 17 Nov 2026](https://9to5mac.com/2026/11/17/icloud-app-store-and-other-apple-services-hit-by-ongoing-outage/)
- 3 November 2026: Apple published that items shared with "Anyone with the Link" will be checked for "harmful content" starting in iOS 27.3; it may remove content and take action against the Apple Account, including disabling it. Critics noted "harmful content" is undefined; The Register's headline framed it as a "spy cloud". [9to5Mac, 4 Nov 2026](https://9to5mac.com/2026/11/04/with-ios-27-3-apple-will-start-checking-icloud-public-links-for-harmful-content/); [Bitdefender](https://www.bitdefender.com/en-au/blog/hotforsecurity/apple-icloud-public-link-scanning-ios-27-3); [The Register](https://www.theregister.com/a/5307681); [MacRumors forums](https://forums.macrumors.com/threads/apple-will-check-public-icloud-links-for-harmful-content-starting-in-ios-27-3.2493669/)

### Inferences
- The November 2026 cluster (link scanning with account penalties on 3 November, outages on 10 and 17 November) is the freshest hook and connects directly to the lockout fear from December 2025: a content check can now end in a disabled account.
- Price rises have been regional and have not touched the US, so price is a weak hook for the HN and GitHub audience.

### Gaps
- No US iCloud+ price change or new storage tier was found for 2025 or 2026.
- The status of the UK ADP dispute in December 2026 was not established.
- I did not find the outcome of UK consumer litigation over iCloud storage.

## Part 2, Q7. Google Photos, Amazon Photos and other provider changes since 2024 that pushed people to export

### Takeaway
The largest export-relevant changes outside Apple were Google's March 2025 API lockdown (which killed every API-based backup tool), the Samsung Gallery and OneDrive split on 30 September 2026, Flickr's free-tier restrictions in 2025, and Google's own answer, incremental Takeout, in June 2026. I found no major consumer photo cloud shutdown in the period.

### Cited Findings
- 31 March 2025: Google Photos Library API scopes removed (see Q1). [Google Photos API updates](https://developers.google.com/photos/support/updates)
- 15 May 2025: Flickr free accounts lost original and large downloads. [Flickr blog](https://blog.flickr.net/en/2025/04/15/service-update-original-large-size-download-limitations-on-free-accounts/)
- February 2026: reports of Google accounts disabled over falsely flagged family photos. [PiunikaWeb, 3 Feb 2026](https://piunikaweb.com/2026/02/03/google-photos-false-csam-flags-users-locked-out/)
- 31 March 2026: a secondary blog reports T-Mobile ended its Google One plan with unlimited Google Photos backup. [PhotoWorkout](https://www.photoworkout.com/google-photos-unlimited-storage-dead/)
- 25 May 2026 (announced), 30 September 2026 (effective): Samsung Gallery dropped OneDrive sync; covered by 9to5Google, Engadget, Android Authority, PhoneArena and heise. [9to5Google](https://9to5google.com/2026/05/25/samsung-gallery-is-ditching-onedrive-integration/); [Engadget](https://engadget.com/2211948/samsung-gallery-no-longer-syncing-microsoft-onedrive-september-2026); [Microsoft support](https://support.microsoft.com/en-us/onedrive/changes-to-samsung-gallery-sync-and-onedrive)
- 1 June 2026: Google Photos added scheduled incremental exports to Takeout; covered by 9to5Google, Android Authority, gHacks, Digital Trends, WinBuzzer, Gizmodo Japan and others. [9to5Google](https://9to5google.com/2026/06/01/google-photos-schedule-export/); [Digital Trends](https://www.digitaltrends.com/computing/google-photos-is-finally-making-backups-and-exports-a-tad-less-vexing/)
- 27 July 2026: Google One prices rose in select countries (including Algeria, Egypt, Nigeria, Pakistan, Türkiye); no US increase found. [Google One help](https://support.google.com/googleone/answer/17251824)
- A TechRadar writer cited Google One losing two features as "another sign I should quit Google products forever". [TechRadar](https://www.techradar.com/home/smart-home/my-google-one-subscription-is-losing-two-big-features-and-its-another-sign-i-should-quit-google-products-forever)
- Amazon Photos: no shutdown or end of Prime unlimited photo storage found; a redesign with AI search shipped in May 2026. [PetaPixel, 5 May 2026](https://petapixel.com/2026/05/05/amazon-photos-redesign-adds-memory-feed-ai-search-and-alexa-controls/)

### Inferences
- Google first removed the API route (2025) and then offered a slower official substitute (2026). That sequence left a tooling vacuum: the old tools are archived, and the new route produces ZIP archives that someone has to fetch, verify, unpack and reconcile.
- Samsung's change moves a large Android population onto plain OneDrive camera backup, which is reachable through an official API.

### Gaps
- No usage numbers for incremental Takeout and no count of users affected by the Samsung change were found.
- The T-Mobile item rests on one secondary source.

## Part 2, Q8. AI trends touching personal photo libraries, and the open-source projects they produced

### Takeaway
Local CLIP-style semantic search over personal photos and MCP servers for photo libraries both produced many small open-source projects in 2025 and 2026, but I could not confirm a breakout standalone project by star count; the attention concentrates in Immich, which ships these features inside a full self-hosted product. C2PA provenance reached phone cameras through Pixel 10 in September 2025 while Apple had not adopted it.

### Cited Findings
- Immich: first stable release v2.0.0 on 1 October 2025 (78k stars then); v3.0.0 on 1 July 2026; v3.2.0 added "Search v2"; 118.6k stars on 9 November 2026. [Immich v2.0.0 release](https://immich.app/blog/v2.0.0-release); [Immich blog](https://immich.app/blog); [Star History](https://www.star-history.com/immich-app/immich)
- Local semantic photo search projects: Visiongrep (Rust single-binary CLI, CLIP embeddings cached in SQLite, Show HN), clip-photo-search (Python, web UI, incremental re-indexing), local-photo-search (CLIP plus faces plus LLaVA descriptions), Echo (Windows, CLIP and FAISS), PicQuery (Android, MIT), Queryable (iPhone, MIT core). No star counts were retrieved. [Visiongrep](https://hnshowcase.com/post/50481114/visiongrep-local-semantic-image-search-in-rust); [clip-photo-search](https://github.com/R2Vve2/clip-photo-search); [local-photo-search](https://github.com/mnewkirk/local-photo-search); [Echo](https://hnshowcase.com/post/50349503/echo-offline-semantic-image-search-for-windows-clip-and-fais); [PicQuery](https://github.com/greyovo/PicQuery); [Queryable](https://queryable.app/offline-ai-photo-search)
- MCP servers for photos: Eventual's Local Image Search (macOS, MLX CLIP, Daft, Lance; works with Claude Code and Claude Desktop), himalayantrust's Semantic Image Search MCP ("100% locally", EXIF extraction, embeds only new or changed photos), photographi-mcp (focus, lighting and quality analysis). No star counts were retrieved. [Local Image Search](https://lobehub.com/en/mcp/eventual-inc-local-image-search); [Semantic Image Search MCP](https://lobehub.com/mcp/himalayantrust-semantic-image-search-mcp); [photographi-mcp](https://pypi.org/project/photographi-mcp/0.1.1/)
- Timelinize ("Privately organize your own data from everywhere, locally") reached 3.7k stars after its October 2025 Show HN. [timelinize/timelinize](https://github.com/timelinize/timelinize); [Show HN](https://hn.svelte.dev/item/45504973)
- C2PA on phones: Pixel 10 (September 2025) attaches Content Credentials to every JPEG from Pixel Camera, at C2PA Assurance Level 2, with on-device trusted timestamps; Google Photos adds credentials to edits. [Google security blog, Sept 2025](https://security.googleblog.com/2025/09/pixel-android-trusted-images-c2pa-content-credentials.html); [The Hacker News](https://thehackernews.com/2025/09/google-pixel-10-adds-c2pa-support-to.html)
- A CNET piece (via Yahoo) says Apple "missed a golden opportunity" by not adopting C2PA in iPhone 17 and iOS 26, and that Samsung tags AI-involved images. [Yahoo Tech / CNET](https://tech.yahoo.com/cameras/articles/iphone-17-cameras-googles-approach-124128004.html)
- C2PA says more than 6,000 members and affiliates have live Content Credentials applications; TikTok joined the steering committee in July 2026; C2PA published Content Credentials 2.3. [C2PA](https://c2pa.org/the-c2pa-launches-content-credentials-2-3-and-celebrates-5-years-of-impact-across-the-digital-ecosystem/); [C2PA news](https://c2pa.org/c2pa-welcomes-tiktok-to-steering-committee/); [Content Authenticity Initiative, state of 2026](https://contentauthenticity.org/blog/the-state-of-content-authenticity-in-2026)
- Amazon Photos added AI search in its May 2026 redesign, and Apple's November 2026 public-link checks put automated content review on shared iCloud photos. [PetaPixel](https://petapixel.com/2026/05/05/amazon-photos-redesign-adds-memory-feed-ai-search-and-alexa-controls/); [9to5Mac](https://9to5mac.com/2026/11/04/with-ios-27-3-apple-will-start-checking-icloud-public-links-for-harmful-content/)

### Inferences
- Local photo search is crowded with small look-alike projects, which suggests it is easy to build and hard to differentiate on its own. The scarce thing these projects all assume is a complete, trustworthy local copy with metadata, which is what kei produces.
- Provenance is a live trend with an open gap: phone cameras now sign photos (Pixel), but nothing in what I found records or preserves provenance for a personal archive after export from a cloud. Apple's absence limits its relevance to an iCloud-first tool.
- An MCP server over a local photo catalog is a low-cost, on-trend feature, but several already exist for arbitrary folders; novelty would have to come from kei's catalog (albums, people, edits, iCloud identity), not from CLIP search.

### Gaps
- Star counts for every local-search and MCP project listed, and for c2pa-rs, were not retrieved, so "which produced popular projects" is only answered for Immich and Timelinize.
- I found no sourced 2025 or 2026 item on fears that cloud photo libraries are used for AI training; that part of the question is unanswered.
- No evidence of iPhone C2PA support in 2026 either way beyond the CNET opinion piece.

## Part 2, Q9. What the highest-scoring 2025 and 2026 Hacker News and r/selfhosted posts about photo ownership have in common

### Takeaway
I could not retrieve scores, so this question is only partly answered. The threads that surfaced share three traits: a specific trigger story about losing access, Immich as the default destination, and commenters who keep their cloud service but add a copy they control.

### Cited Findings
- HN thread "Self-hosting my photos with Immich" (item 46095087, about a year old in December 2026) includes commenters who migrated from iCloud and one who says export is harder with Apple than with Google. [HN item 46095087](https://news.ycombinator.com/item?id=46095087)
- An HN comment from around October 2025: "I have 1tb of data on icloud, including all my photos. Moving to a different pla..."; replies split between "Immich makes self-hosting simple now" and "not practical for me". [HN item 45734706](https://news.ycombinator.com/item?id=45734706)
- An HN comment from around April 2026: "This story is the one that finally pushed me to leave google. I moved off my ~20 year old Google account", with another commenter self-hosting Immich as the Google Photos replacement. [HN item 47783055](https://news.ycombinator.com/item?id=47783055)
- The December 2025 Apple lockout thread was described by Gruber as "very active". [Daring Fireball](https://daringfireball.net/linked/2025/12/13/buttfield-addison-apple-account)
- Show HN: Timelinize (October 2025) pitched local, private ownership of data "from everywhere". [Show HN](https://hn.svelte.dev/item/45504973)
- NetworkChuck posted in November 2026: "It's time to stop using Google Photos, iCloud, and Amazon Photos. You can host this yourself"; the X post showed about 27K views. [NetworkChuck on X](https://x.com/NetworkChuck/status/2125602484601122869)
- Roundups in 2026 describe the community consensus as Immich for self-hosting, Ente for managed private hosting and Proton for bundled encrypted cloud; one cites an r/selfhosted post with 415 upvotes about struggling with Nextcloud. [blober.io](https://blober.io/kb/articles/alternatives-to-google-photos); [selfhostwise](https://selfhostwise.com/posts/best-self-hosted-alternatives-to-google-photos-in-2026/); [Notebookcheck](https://www.notebookcheck.net/Ditch-Google-Photos-and-embrace-Immich-Here-s-why-there-is-so-much-hype-around-hosting-your-own-photo-backup-solution.833862.0.html)

### Inferences
- Common pattern, with low confidence because scores are missing: (1) a concrete loss or lockout story is the trigger, not an abstract privacy argument; (2) the answer people reach for is a destination (Immich), and getting data out of iCloud or Google is the painful step they complain about; (3) many keep the cloud service and want a second copy.
- The extraction step is the least-loved part of every "I left Google or Apple" story and has the weakest tooling for Google and Amazon. A tool that makes extraction boring and verifiable rides the Immich wave instead of competing with it.

### Gaps
- No HN points, comment counts or rankings; no r/selfhosted top-post list. hn.algolia.com, news.ycombinator.com and Reddit data were not reachable. The coordinator should rerun this question with those hosts allowed.
- The sample of threads is whatever search surfaced, so it is not a ranking.
