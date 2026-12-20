# Star growth case studies: what triggers GitHub star explosions for self-hosted, backup, photo and CLI data-liberation tools (state as of 2026-12-20)

Notes on method and limits, so the writer can weigh each number:

- "GitHub, 2026-12-20" means I read the rounded star count off the repository page on that date. These are current and primary.
- Star history charts could not be read directly. `star-history.com`, `trendshift.io`, `hn.algolia.com`, `news.ycombinator.com` and `immich.app` did not resolve in this session (outside the allowed network domains), and the GitHub stargazer API is closed for every repository except rhoopr/kei. Trajectories below are stitched from dated snapshots in search results, release notes and news posts. Where a snapshot is undated or secondary, I say so.
- Many dated snapshots (Trendshift, Star History, ecosyste.ms and similar directories, Reddit mirrors) reached me as search-result snippets, not as pages I could open. The linked URL is my best match for the page the snippet came from. Treat those figures as approximate and re-check any that carry weight in the final report.
- "Inference" marks my reading of the evidence. Nothing in the Cited Findings lists is inferred.

## 1. Per-project trajectories and the feature, launch or event behind each jump

### Takeaway
In every case where a cause is documented, the jump came from an event (vendor change, upstream stagnation, an open-sourcing announcement, a funding announcement, a "stable" milestone) or from positioning as "the self-hosted replacement for a named big-vendor product", not from one incremental feature. The CLI tools in the list (restic, rclone, Syncthing, gallery-dl, icloudpd, osxphotos) show no documented explosion at all: they compounded slowly over 8 to 12 years.

### Cited Findings

**Immich (122.7k stars, app + web UI)**
- 122.7k stars, 8.0k forks; tagline "High performance self-hosted photo and video management solution"; README opens with logo, tagline and one large screenshot. Source: [GitHub, 2026-12-20](https://github.com/immich-app/immich)
- Started February 2022 by Alex Tran as a personal project for his family. Source: [Libre Galaxy](https://libregalaxy.org/articles/immich/)
- 1,000 stars in April 2022. Source: [Linuxiac, 40k milestone post](https://linuxiac.com/immich-v1-110-released/)
- 2023: "over 22,000 stars", having gained 15,000 since January 2023 (so roughly 7k to 22k in one year). Source: [Immich 2023 recap](https://immich.app/blog/2023/2023-recap)
- First reached #1 on GitHub Trending on Sep 23 or 24, 2023; trended 205 days in total. Sources: [Star History](https://www.star-history.com/immich-app/immich), [Trendshift](https://trendshift.io/repositories/1398)
- Milestones tied to releases: 10k at v1.54.0, 20k at v1.83.0, 30k at v1.102.0. Source: [Immich archived milestones page](https://v1.103.0.archive.immich.app/milestones)
- 40k at v1.110. Source: [Linuxiac](https://linuxiac.com/immich-v1-110-released/). 50k at v1.120.0. Source: [GitHub release v1.120.0](https://github.com/immich-app/immich/releases/tag/v1.120.0). 60k around v1.129 (March 2025). Source: [AlternativeTo](https://alternativeto.net/news/2025/3/immich-1-129-update-enhanced-memories-easier-link-sharing-new-shortcuts-and-bug-fixes)
- May 1, 2024: core team goes full-time under FUTO, with a promise of no paywalled features and AGPL kept. The announcement got 131 votes and 452 reactions on GitHub Discussions. Source: [Immich discussion #9206](https://github.com/immich-app/immich/discussions/9206)
- v2.0.0, the first "stable" release, on October 1, 2025, after 271 prior versions, at 78,000 stars. Source: [AlternativeTo](https://alternativeto.net/news/2025/10/immich-launches-first-stable-version-with-new-website-updated-api-doc-and-physical-dvd)
- Past 90,000 at v2.5. Source: [Linuxiac](https://linuxiac.com/immich-2-5-released-with-free-up-space-web-backups/). 118.6k on Nov 9, 2026. Source: [Star History](https://www.star-history.com/immich-app/immich)
- A 2026 analysis of 370 self-hosted apps calls Immich's rise "the story of 2025-2026". Source: [selfhosting.sh on dev.to](https://dev.to/selfhostingsh/state-of-self-hosting-2026-data-from-315-apps-and-1165-articles-3jcl)
- Press framing is consistently "Google Photos alternative on hardware you already own". Sources: [TechRepublic](https://www.techrepublic.com/article/news-immich-self-hosted-photo-cloud/), [Notebookcheck](https://www.notebookcheck.net/Ditch-Google-Photos-and-embrace-Immich-Here-s-why-there-is-so-much-hype-around-hosting-your-own-photo-backup-solution.833862.0.html)

**immich-go (7.3k stars, Go CLI)**
- 7.3k stars, 297 forks. Pitch: an Immich uploader with no Node.js or Docker that "tries its best for importing google photos takeout archives"; also handles iCloud exports and folder imports. Source: [GitHub, 2026-12-20](https://github.com/simulot/immich-go)
- 3,054 stars in a directory snapshot last synced May 2025. Source: [ecosyste.ms](https://awesome.ecosyste.ms/projects/github.com%2Fsimulot%2Fimmich-go)
- Hosting companies now publish "Google Photos to Immich" guides built on it. Source: [DreamHost guide](https://www.dreamhost.com/guides/immich/google-photos-to-immich/)

**icloudpd / icloud_photos_downloader (12.6k stars, Python CLI)**
- 12.6k stars, 899 forks, latest tag v1.36.2, "A command-line tool to download photos from iCloud", "developed and maintained by volunteers", no maintenance warning. Features listed: copy, sync (`--auto-delete`) and move modes, Live Photos, RAW, `--watch-with-interval`, EXIF date fix. Source: [GitHub, 2026-12-20](https://github.com/icloud-photos-downloader/icloud_photos_downloader)
- Project started in 2016; a secondary article (undated snapshot) still describes it as "over 2,000 stars", which conflicts with the live 12.6k and is stale. Source: [WebProNews](https://www.webpronews.com/open-source-icloudpd-sync-icloud-photos-to-local-storage-easily/)
- Releases continue: 1.32.3 packaged on 2026-06-15, and the maintainers aim for weekly releases. Sources: [AUR log](https://aur.archlinux.org/cgit/aur.git/log/?h=icloudpd), [CONTRIBUTING.md](https://github.com/icloud-photos-downloader/icloud_photos_downloader/blob/master/CONTRIBUTING.md)

**osxphotos (4.1k stars, Python CLI, macOS)**
- 4.1k stars, 189 forks; queries and exports photos and metadata from Apple Photos. Source: [GitHub, 2026-12-20](https://github.com/RhetTbull/osxphotos)

**PhotoPrism (40.6k stars, web UI)**
- 40.6k stars, 2.4k forks; "AI-powered, privacy-first app for browsing, organizing, and sharing photos and videos". Source: [GitHub, 2026-12-20](https://github.com/photoprism/photoprism)
- Google ended free unlimited Photos storage on June 1, 2021, and coverage from then on presents self-hosting as one of the two exits. Sources: [CloudCone](https://cloudcone.com/?p=2463), [MakeUseOf](https://www.makeuseof.com/best-self-hosted-google-photos-alternatives/)

**Ente (31.2k stars, apps + server)**
- 31.2k stars, 2.0k forks; "End-to-end encrypted cloud for everything". Source: [GitHub, 2026-12-20](https://github.com/ente-io/ente)
- March 1, 2024: Ente open-sourced its server, completing the open-source set. Source: [Ente blog](https://ente.io/blog/open-sourcing-our-server)
- The next day's "Show HN: Ente: Open-Source, E2E Encrypted, Google Photos Alternative" reached 964 points. Source: [Hacker News item 39570692](https://news.ycombinator.com/item?id=39570692)

**restic, rclone, Syncthing, Borg, Kopia, Duplicati (CLI engines and backup tools)**
- restic 38.0k ("Fast, secure, efficient backup program"). Source: [GitHub, 2026-12-20](https://github.com/restic/restic)
- rclone 61.8k ("rsync for cloud storage"). Source: [GitHub, 2026-12-20](https://github.com/rclone/rclone)
- Syncthing 91.9k ("Open Source Continuous File Synchronization"). Source: [GitHub, 2026-12-20](https://github.com/syncthing/syncthing)
- Borg 14.0k. Source: [GitHub](https://github.com/borgbackup/borg). Kopia 15.1k, "CLI and GUI included". Source: [GitHub](https://github.com/kopia/kopia). Duplicati 15.4k. Source: [GitHub](https://github.com/duplicati/duplicati)

**yt-dlp (217.0k stars, CLI) and gallery-dl (21.0k stars, CLI)**
- yt-dlp: 217.0k stars, 19.3k forks, "A feature-rich command-line audio/video downloader". Source: [GitHub, 2026-12-20](https://github.com/yt-dlp/yt-dlp)
- October 2020: the RIAA's DMCA notice took down youtube-dl and 17 forks; GitHub later reinstated it. Sources: [Hackaday](https://hackaday.com/2020/10/27/community-rallies-behind-youtube-dl-after-dmca-takedown/), [GitHub blog](https://github.blog/news-insights/company-news/standing-up-for-developers-youtube-dl-is-back/)
- yt-dlp exists because youtube-dl development stagnated; Debian 12 and Ubuntu 23.10 replaced youtube-dl with a package depending on yt-dlp. Source: [Wikipedia, yt-dlp](https://www.Wikipedia.org/wiki/Yt-dlp)
- yt-dlp first reached #1 on GitHub Trending on Jun 10, 2024. Source: [Trendshift](https://trendshift.io/repositories/711). One trend post reports 7,800 new stars in a single month. Source: [0dev trend post](https://0dev.duckdns.org/en/posts/yt-dlp-media-downloader-trends-on-github-with-over-7-800-new)
- TorrentFreak put it at more than 190,000 stars and the 32nd most-starred project on GitHub when the IFPI asked for it to be put on the EU piracy watch list. Source: [TorrentFreak](https://torrentfreak.com/ifpi-wants-open-source-youtube-downloader-yt-dlp-on-eu-piracy-watch-list/)
- gallery-dl: 21.0k stars, 1.6k forks, downloads "image galleries and collections from several image hosting sites". Source: [GitHub, 2026-12-20](https://github.com/mikf/gallery-dl)

**Paperless-ngx (49.5k stars, web UI)**
- 49.5k stars, 3.6k forks. Source: [GitHub, 2026-12-20](https://github.com/paperless-ngx/paperless-ngx)
- Forked from paperless-ng "to continue the great work and distribute responsibility" among a team; migration is "just drop in the new docker image". Sources: [Paperless-ngx docs](https://paperless-ngx-docs.readthedocs.io/), [GitHub](https://github.com/paperless-ngx/paperless-ngx)
- Star history starts February 2022; about 44.1k on Aug 8, 2026. Source: [Star History](https://www.star-history.com/paperless-ngx/paperless-ngx/). +1,044 stars in a recent 30-day window. Source: [OpenAlternative](https://openalternative.co/compare/paperless-ngx/vs/papra)
- First reached #1 on GitHub Trending on Dec 29, 2023. Source: [Trendshift](https://trendshift.io/repositories/1636)

**Home Assistant backup add-on**
- Home Assistant Google Drive Backup: 3.6k stars, 214 forks. Source: [GitHub, 2026-12-20](https://github.com/sabeechen/hassio-google-drive-backup)

**2024 to 2026 breakouts in self-hosting and data liberation**
- Dawarich ("self-hostable alternative to Google Timeline"): 11.2k stars. Source: [GitHub, 2026-12-20](https://github.com/Freika/dawarich). About 1.8k in a list entry dated Sep 15, 2024, and 2,116 in an undated directory sync (search snippets; page not opened). Source: [ecosyste.ms entry for Dawarich](https://awesome.ecosyste.ms/projects/github.com%2FFreika%2Fdawarich)
- Karakeep (formerly Hoarder, "bookmark-everything app" with AI tagging): 31.3k stars. Source: [GitHub, 2026-12-20](https://github.com/karakeep-app/karakeep). 18,165 stars at a snapshot last pushed 2025-06-29. Source: [ecosyste.ms](https://awesome.ecosyste.ms/projects/github.com%2Fkarakeep-app%2Fkarakeep).
- Mozilla announced Pocket's shutdown in May 2025 and press listed self-hosted replacements (Karakeep, Linkwarden, Wallabag). Sources: [TechCrunch](https://techcrunch.com/2025/05/27/read-it-later-app-pocket-is-shutting-down-here-are-the-best-alternatives), [wallabag blog](https://wallabag.org/news/20250524-pocket-shutdown/)
- RustFS (S3 storage in Rust, positioned against MinIO): 37.4k stars, 1.8k forks. Source: [GitHub, 2026-12-20](https://github.com/rustfs/rustfs). Passed 30,000 stars less than 400 days after going open source. Source: [Juejin](https://juejin.cn/post/7669625616645210112)
- MinIO removed the web admin console from its community edition and pointed users who want a GUI to its commercial product. Source: [Juejin](https://juejin.cn/post/7523256725127987226). It then went to maintenance mode. Source: [Elestio](https://blog.elest.io/minio-is-in-maintenance-mode-your-guide-to-s3-compatible-storage-alternatives/). Its community repository was archived on April 25, 2026, at 61.4k stars. Sources: [Pinggy](https://pinggy.io/amp/blog/minio_archived_self_hosted_s3_alternatives/), [Vonng](https://vonng.com/en/db/minio-alternative)
- Jellyfin: 50,568 to 50,775 stars in 2026 comparison pages, one dated April 2026 (search snippets). Sources: [ossalt.com](https://ossalt.com/guides/jellyfin-vs-plex-open-source-media-server-2026), [tech-insider.org](https://www.tech-insider.org/jellyfin-vs-plex-2026/). Plex doubled its lifetime pass to $249.99 on April 29, 2025 and put remote streaming behind a paywall; one secondary source says Jellyfin "saw a measurable surge in new GitHub stars and Docker pulls in the weeks following", with no numbers. Sources: [NAS Compares](https://nascompares.com/news/is-this-the-beginning-of-the-end-of-plex-is-it-jellyfin-time/), [Android Authority](https://www.androidauthority.com/plex-price-hikes-get-jellyfin-3663600/), [tech-insider.org](https://www.tech-insider.org/jellyfin-vs-plex-2026/)
- Backrest (web UI and scheduler for restic): 8.2k stars. Source: [GitHub, 2026-12-20](https://github.com/garethgeorge/backrest). Zerobyte (also a restic web UI): 7.5k stars. Source: [GitHub, 2026-12-20](https://github.com/nicotsx/zerobyte). An older, undated directory snapshot shows Zerobyte at 1,343 (search snippet; page not opened). Source: [ecosyste.ms entry for Zerobyte](https://awesome.ecosyste.ms/projects/github.com%2Fnicotsx%2Fzerobyte). Its latest release in one listing is v0.40.0 on 2026-06-22. Source: [LinuxLinks](https://www.linuxlinks.com/zerobyte-backup-automation-remote-storage/)
- Dockge: created 2023-10-23 by the author of Uptime Kuma, about 24.7k stars in November 2026, trended 24 days with a best rank of #3 on Apr 1, 2025 (search snippets). Sources: [ecosyste.ms entry for Dockge](https://awesome.ecosyste.ms/projects/github.com%2Flouislam%2Fdockge), [Star History](https://www.star-history.com/louislam/dockge)
- Timelinize (Matt Holt, "store your data from all your accounts and devices in a single cohesive timeline on your own computer"): 3.7k stars; imports Google Takeout, location history, Facebook, Instagram, Twitter/X. Source: [GitHub, 2026-12-20](https://github.com/timelinize/timelinize). Its Show HN reached 422 points. Source: [HN mirror, item 45504973](https://hn.svelte.dev/item/45504973)
- imessage-exporter (Rust CLI, "Export iMessage data + run iMessage Diagnostics"): 5.9k stars. Source: [GitHub, 2026-12-20](https://github.com/ReagentX/imessage-exporter)
- GooglePhotosTakeoutHelper ("organizes the Google Takeout archive into one big chronological folder"): 6.0k stars. Source: [GitHub, 2026-12-20](https://github.com/TheLastGimbus/GooglePhotosTakeoutHelper)

### Inferences
- Immich's curve has no single feature inflection in any source. The dated points give roughly +6k in 2022, +15k in 2023, and +44.7k between v2.0 (Oct 2025, 78k) and today (122.7k), about 3k stars a month. Growth accelerated as the product became a complete Google Photos replacement and then "stable". The driver is category position ("the Google Photos replacement"), compounding releases, and trust events (FUTO funding, v2.0 stable), not one feature.
- immich-go more than doubled (3,054 to 7.3k) between May 2025 and December 2026, the same window in which Immich added roughly 60k stars. Its growth tracks its host ecosystem. It is the clearest case of a small CLI riding a large app by owning the migration path into it.
- Dawarich (about 1.8k in Sep 2024 to 11.2k) and Karakeep (18k in mid-2025 to 31.3k) both sit exactly on a vendor retreat (Google Timeline changes, Pocket shutdown) with a one-line pitch naming the vendor product. I did not find a source that states the causal link for Dawarich; it is my inference from the positioning and timing.
- RustFS is the only "written in Rust" project here with an explosion, and it coincides with MinIO stripping and then archiving its community edition. rustic, the Rust reimplementation of restic, has 3.5k against restic's 38.0k ([GitHub](https://github.com/rustic-rs/rustic)). A Rust rewrite wins big only when the incumbent has been withdrawn or has angered its users.
- icloudpd has no documented spike. A 2016 start and 12.6k today averages about 1.2k stars a year: steady search-driven discovery by people who need the job done.

### Gaps
- Month-level star curves for every project. The chart sites and the GitHub stargazer API were unreachable from this session, so I cannot date the steepest months for icloudpd, immich-go, osxphotos, restic, rclone, Syncthing, gallery-dl or PhotoPrism.
- Ente's star count immediately before and after the March 2024 open-sourcing. No source gave it.
- The dates Immich crossed 40k, 50k, 90k and 100k. Sources tie them to versions, not dates.
- Whether any Hacker News thread for Immich itself reached the front page, and its score. Search did not surface point counts.
- Launch-week stars for Dockge, Backrest and Zerobyte. Not found.
- yt-dlp's origin date conflicts between sources: one says the repository appeared on October 26, 2020, three days after the takedown ([Plisio](https://plisio.net/cybersecurity/yt-dlp)); another says it was created in 2021 as a fork because youtube-dl stagnated ([Wikipedia](https://www.Wikipedia.org/wiki/Yt-dlp)). Star totals in secondary sources also disagree (160,766 in one May 2026 piece versus 190k+ in TorrentFreak); the live figure is 217.0k.
- Karakeep's 2025 curve. A search summary reported a community post saying it went from about 10k to 22k stars over 2025, but I could not identify the page, and it conflicts with a listing that shows 20,011 stars "last updated 2026-02-19". The two solid points are 18,165 (mid-2025 snapshot) and 31.3k (GitHub, 2026-12-20).
- Dawarich's launch date and the date Google changed Timeline. I did not find a source for either in this session, so the link between them is unproven here.

## 2. Single killer feature versus distribution, visual demo, vendor event or rewrite-for-speed

### Takeaway
Sorted by documented cause, vendor events and "replacement for X" positioning explain the largest jumps; distribution amplifies them; a visual product is close to a precondition above about 20k; a rewrite-for-speed pitch works only on top of a vendor event; and I found no case where a single feature alone is documented as the cause of an explosion.

### Cited Findings
- Vendor event, upstream removed or stagnant: youtube-dl takedown (October 2020) and stagnation, then distributions switching to yt-dlp. Sources: [TechCrunch](https://techcrunch.com/2020/10/23/the-riaa-is-coming-for-the-youtube-downloaders), [Wikipedia](https://www.Wikipedia.org/wiki/Yt-dlp)
- Vendor event, feature paywalled or removed: MinIO console removal and archival, with RustFS past 30k in under 400 days. Sources: [Pinggy](https://pinggy.io/amp/blog/minio_archived_self_hosted_s3_alternatives/), [Juejin](https://juejin.cn/post/7669625616645210112)
- Vendor event, price hike: Plex lifetime pass $119.99 to $249.99 and remote streaming paywalled on April 29, 2025; a later report says the lifetime pass goes to $750 with the headline "Jellyfin Responds with $0 Price Increase". Sources: [NAS Compares](https://nascompares.com/news/is-this-the-beginning-of-the-end-of-plex-is-it-jellyfin-time/), [Linuxiac](https://linuxiac.com/?p=212845)
- Vendor event, service shutdown: Pocket (announced May 2025), with self-hosted replacements listed in mainstream press. Source: [TechCrunch](https://techcrunch.com/2025/05/27/read-it-later-app-pocket-is-shutting-down-here-are-the-best-alternatives)
- Vendor event, free tier ended: Google Photos unlimited storage ended June 1, 2021. Source: [CloudCone](https://cloudcone.com/?p=2463)
- Governance or trust event: Paperless-ngx fork to a team (2022); Immich joining FUTO (May 2024); Ente open-sourcing its server (March 2024, 964-point Show HN); Immich v2.0 "stable" (October 2025). Sources: [Paperless-ngx docs](https://paperless-ngx-docs.readthedocs.io/), [Immich discussion #9206](https://github.com/immich-app/immich/discussions/9206), [Ente blog](https://ente.io/blog/open-sourcing-our-server), [Linuxiac](https://linuxiac.com/immich-reaches-first-ever-stable-release-with-version-2-0/)
- Distribution, existing audience: Dockge came from the Uptime Kuma author, whose earlier project has 62k+ stars (third-party figure). Source: [unsubbed review](https://unsubbed.pages.dev/tools/dockge/)
- Distribution, Hacker News: across 138 launches of AI tools in 2024 and 2025, repositories averaged 121 stars in 24 hours, 189 in 48 hours and 289 in a week after HN exposure; the distribution is long-tailed, HN score is the strongest predictor, and the "Show HN" tag gave no advantage once other factors were controlled. Source: [Kraishan, arXiv 2511.04453](https://arxiv.org/abs/2511.04453v1)
- A 2019 study of 96 projects found a median of 74 stars in the three days before an HN post and 138 in the three days after. Source: [Borges and Valente, arXiv 1908.04219](https://arxiv.org/pdf/1908.04219)
- Of about 2,500 popular repositories, 65.7% show slow growth and only 1.6% show viral growth; viral cases come from "external factors, such as social media exposure"; star counts tick up after releases with significant features. Sources: [arXiv 1606.04984](https://arxiv.org/abs/1606.04984), [arXiv 1811.07643](https://arxiv.org/abs/1811.07643v1)
- Community recap posts are a recurring distribution channel: Immich posted its 2023 recap to r/selfhosted on Dec 12, 2023. Source: [r/selfhosted mirror](https://lr.us.psf.lt/r/selfhosted/comments/18gz26i/immich_recap_for_2023_with_accomplished)
- Rewrite pitch on r/selfhosted: "OxiCloud - A lightweight Rust-based Nextcloud alternative" drew about 1.2k upvotes in a top-posts snapshot. Source: [r/selfhosted top snapshot](https://r.darklab.sh/r/selfhosted/top)
- selfh.st's directory, a main discovery surface for self-hosters, ranks by activity (repository age, last commit) and not by raw stars. Source: [Korben](https://korben.info/en/selfhst-living-directory-self-hosting.html)

### Inferences
- Classification of each breakout by primary driver (my reading of the findings above):
  - Vendor event plus ready replacement: yt-dlp, RustFS, Jellyfin's 2025 bump, Karakeep, Dawarich, the whole Google Photos alternative class (PhotoPrism, Immich, Ente).
  - Governance or trust event: Paperless-ngx, Immich (FUTO, v2.0), Ente.
  - Visual product in a category everyone understands: Immich, PhotoPrism, Paperless-ngx, Karakeep, Dawarich.
  - Existing audience: Dockge.
  - UI on a trusted CLI engine: Backrest, Zerobyte, MeTube.
  - Migration path into a booming ecosystem: immich-go, GooglePhotosTakeoutHelper.
  - Slow compounding with no event: restic, rclone, Syncthing, Borg, gallery-dl, icloudpd, osxphotos.
  - Single feature alone: none documented.
- A front-page HN post is worth hundreds of stars on average, not thousands. Explosions need a story that keeps being retold (a vendor to leave, a replacement to adopt), so that press, YouTube and Reddit repeat it for months.
- Vendor events reward the project that is already credible on the day. yt-dlp, Jellyfin, Karakeep and Dawarich existed and worked before their events. A project cannot schedule the event, but it can be the obvious answer when it comes, with the vendor's name in its one-line description.
- Apple supplies fewer such events than Google or Plex. The current candidates are price rises and lockout stories: Apple raised iCloud+ prices by about 11% to 55% in eight countries in July 2026 ([MacRumors](https://www.macrumors.com/2026/07/17/apple-icloud-plus-price-increase/)). That is an opening for "stop paying for the bigger tier" or "own a second copy" positioning, but it is weaker than a shutdown.

### Gaps
- YouTube creator effects. I found no source that measures stars gained after a specific video for any of these projects. It is widely assumed in the community and not documented in what I could reach.
- Awesome-list effects. No measurement found.
- Reddit r/selfhosted all-time top posts and their correlation with stars. Only undated snapshots of the current top page were reachable.
- The Jellyfin surge after the Plex change is asserted by one secondary site without figures.

## 3. CLI-only tools versus tools with a web UI or app, within the same niche

### Takeaway
In photos, the app with a UI outdraws the CLI by an order of magnitude (Immich 122.7k against icloudpd 12.6k, immich-go 7.3k, osxphotos 4.1k). CLIs reach the top of a niche only when they are the engine for many sources or many wrappers (yt-dlp 217k, rclone 61.8k, restic 38.0k). A single-source CLI tops out around 4k to 13k in every example found.

### Cited Findings
- Photos: Immich 122.7k (web + mobile), PhotoPrism 40.6k (web), Ente 31.2k (apps), icloudpd 12.6k (CLI), immich-go 7.3k (CLI), GooglePhotosTakeoutHelper 6.0k (script), osxphotos 4.1k (CLI), docker-icloudpd 3.0k (container around a CLI), icloud-photos-sync 502 (CLI). Sources: [Immich](https://github.com/immich-app/immich), [PhotoPrism](https://github.com/photoprism/photoprism), [Ente](https://github.com/ente-io/ente), [icloudpd](https://github.com/icloud-photos-downloader/icloud_photos_downloader), [immich-go](https://github.com/simulot/immich-go), [GPTH](https://github.com/TheLastGimbus/GooglePhotosTakeoutHelper), [osxphotos](https://github.com/RhetTbull/osxphotos), [docker-icloudpd](https://github.com/boredazfcuk/docker-icloudpd), [icloud-photos-sync](https://github.com/steilerDev/icloud-photos-sync), all read 2026-12-20
- Backup: rclone 61.8k (CLI), restic 38.0k (CLI), Duplicati 15.4k (web UI), Kopia 15.1k (CLI and GUI), Borg 14.0k (CLI), Backrest 8.2k (web UI on restic), Zerobyte 7.5k (web UI on restic), rustic 3.5k (Rust CLI). Sources: [rclone](https://github.com/rclone/rclone), [restic](https://github.com/restic/restic), [Duplicati](https://github.com/duplicati/duplicati), [Kopia](https://github.com/kopia/kopia), [Borg](https://github.com/borgbackup/borg), [Backrest](https://github.com/garethgeorge/backrest), [Zerobyte](https://github.com/nicotsx/zerobyte), [rustic](https://github.com/rustic-rs/rustic)
- Downloaders: yt-dlp 217.0k (CLI), gallery-dl 21.0k (CLI), MeTube 15.5k ("web UI for yt-dlp"). Sources: [yt-dlp](https://github.com/yt-dlp/yt-dlp), [gallery-dl](https://github.com/mikf/gallery-dl), [MeTube](https://github.com/alexta69/metube)
- Personal data export: Timelinize 3.7k (local web UI, many sources), imessage-exporter 5.9k (Rust CLI, one source). Sources: [Timelinize](https://github.com/timelinize/timelinize), [imessage-exporter](https://github.com/ReagentX/imessage-exporter)
- A third-party GUI wrapper for immich-go has 207 stars. Source: [immich-go-gui](https://github.com/shitan198u/immich-go-gui)
- Zerobyte's README opens with a screenshot of the jobs overview; Backrest shows three dashboard screenshots; Immich opens with one large screenshot. Sources: [Zerobyte](https://github.com/nicotsx/zerobyte), [Backrest](https://github.com/garethgeorge/backrest), [Immich](https://github.com/immich-app/immich)

### Inferences
- Three different regimes, and which one a project is in matters more than CLI versus UI as such:
  - Engine CLIs with breadth (yt-dlp: thousands of sites; rclone: many cloud providers; restic: any backend) collect stars from everyone, including users of the wrappers. Here the CLI beats its UIs (yt-dlp is 14 times MeTube; restic is about 5 times Backrest).
  - Destination apps (Immich, PhotoPrism, Paperless-ngx) are what people show to family and what press reviews. Here the UI is the product and CLIs around it are accessories at 3% to 10% of the app's stars.
  - Single-source CLIs (icloudpd, osxphotos, imessage-exporter, GPTH, immich-go) cluster between 4k and 13k regardless of quality or age.
- A web UI on top of a trusted engine is a reliable way to reach 7k to 8k within one to three years (Backrest, Zerobyte) without inventing anything. It does not go past the engine.
- A UI wrapper built by someone else on top of a CLI stays small (immich-go-gui at 207) unless it becomes the product in its own right.

### Gaps
- Growth rates, as opposed to totals, for each pairing. The chart tools were unreachable.
- No controlled study compares CLI and UI projects. The comparison above is descriptive.

## 4. Direct iCloud Photos tools today, and the ceiling for an iCloud-only CLI

### Takeaway
icloudpd at 12.6k is the ceiling observed for an iCloud-only CLI after about ten years; everything else in the niche is at or under 4.1k, and kei (167) is at about 1.3% of icloudpd. No iCloud-only tool has ever had an explosion; reaching beyond roughly 10k to 15k would need a step outside "another iCloud downloader".

### Cited Findings
- icloudpd: 12.6k stars, 899 forks, v1.36.2, actively released, started 2016. Sources: [GitHub, 2026-12-20](https://github.com/icloud-photos-downloader/icloud_photos_downloader), [WebProNews](https://www.webpronews.com/open-source-icloudpd-sync-icloud-photos-to-local-storage-easily/)
- osxphotos: 4.1k stars, 189 forks (reads the local Apple Photos library on a Mac, not the iCloud web API). Source: [GitHub, 2026-12-20](https://github.com/RhetTbull/osxphotos)
- docker-icloudpd: 3.0k stars, 248 forks, 78 open issues; states that Advanced Data Protection "must be disabled for this container to work". Source: [GitHub, 2026-12-20](https://github.com/boredazfcuk/docker-icloudpd)
- icloud-photos-sync: 502 stars, 25 forks, "One-way sync engine for the iCloud Photos Library into the native file system". Source: [GitHub, 2026-12-20](https://github.com/steilerDev/icloud-photos-sync)
- immich-go also accepts iCloud exports as an import source. Source: [GitHub](https://github.com/simulot/immich-go)
- Apple's own guidance, as quoted in a support thread: iCloud Backup does not include iCloud Photos, since they are already stored in iCloud. Source: [Apple Support Communities](https://discussions.apple.com/thread/256195592)
- Users who lose access to a locked or disabled Apple account ask how to recover cloud-only photos (forum threads surfaced by search). Sources: [Apple Support Communities](https://discussions.apple.com/thread/256163415), [MacRumors forum](https://forums.macrumors.com/threads/account-locked.2459207/)

### Inferences
- The niche's total visible demand is about 20k stars across all tools (12.6k + 4.1k + 3.0k + 0.5k, with overlap). A new CLI doing the same job better competes for a share of that, and the incumbent is maintained and shipping weekly, so there is no vacuum to fill. This is the rustic position, not the RustFS position.
- A container wrapper with no new function reached 3.0k. Packaging for NAS and Docker users is real demand, but it is also bounded.
- Advanced Data Protection is the visible functional hole in the incumbent ecosystem (docker-icloudpd says it must be off). If kei handles a case the incumbents state they cannot, that is a concrete "they can't, we can" headline. I did not verify icloudpd's or kei's own ADP status in this thread; the writer should check before using it.
- The ways out of the ceiling that the other case studies suggest: become the migration or sync path into a 100k ecosystem (the immich-go pattern), cover more than one source (the rclone, yt-dlp and Timelinize pattern), or own the answer to an Apple event (lockout, price, policy) the way yt-dlp and Dawarich owned theirs.

### Gaps
- Whether icloudpd supports Advanced Data Protection today. Not checked here.
- Any Hacker News front-page thread for icloudpd, osxphotos or icloud-photos-sync. Search found none, which may reflect the search tool and not history.
- Closed-source competitors (for example paid Mac apps that back up iCloud Photos) and their user counts. Out of reach in this session.
- No 2025 or 2026 Apple event comparable to a shutdown was found. Search surfaced only the July 2026 regional iCloud+ price rises ([9to5Mac](https://9to5mac.com/2026/07/17/apple-raises-icloud-subscription-prices-in-several-countries)); whether US prices changed is unclear from the sources.

## 5. One-line pitches and demo formats that correlate with front-page HN or top r/selfhosted posts

### Takeaway
The pitches that travel name a vendor product and a state change in one line: "open-source, end-to-end encrypted Google Photos alternative", "self-hostable alternative to Google Timeline", "lightweight Rust-based Nextcloud alternative", "is now open-source and self-hostable". The demo format in every large project is a screenshot of a UI at the top of the README. I found no evidence that a terminal GIF or a benchmark alone has carried a tool in this niche.

### Cited Findings
- "Show HN: Ente: Open-Source, E2E Encrypted, Google Photos Alternative": 964 points, posted the day after the server was open-sourced. Source: [Hacker News item 39570692](https://news.ycombinator.com/item?id=39570692)
- "Show HN: Timelinize - Privately organize your own data from everywhere, locally": 422 points. Source: [HN mirror](https://hn.svelte.dev/item/45504973)
- Top r/selfhosted posts in a snapshot of the top page: "You won, my whiteboard IDE is now open-source and self-hostable" (about 1.5k upvotes), "OxiCloud - A lightweight Rust-based Nextcloud alternative" (about 1.2k), "Plex want to SELL my personal data now?" (about 1.1k), a post on YouTube targeting FOSS alternatives (about 1.1k). Source: [r/selfhosted top snapshot](https://r.darklab.sh/r/selfhosted/top)
- Repository taglines of the breakouts: Dawarich "Your favorite self-hostable alternative to Google Timeline"; Karakeep "A self-hostable bookmark-everything app ... with AI-based automatic tagging and full text search"; Zerobyte "Backup automation for self-hosters. Built on top of restic"; rclone "rsync for cloud storage"; RustFS "combines the simplicity of MinIO with the memory safety and raw performance of Rust". Sources: [Dawarich](https://github.com/Freika/dawarich), [Karakeep](https://github.com/karakeep-app/karakeep), [Zerobyte](https://github.com/nicotsx/zerobyte), [rclone](https://github.com/rclone/rclone), [RustFS](https://github.com/rustfs/rustfs)
- Immich's README: one large screenshot at the top, then a warning to follow the 3-2-1 backup plan. Source: [GitHub](https://github.com/immich-app/immich)
- RustFS's README has a "RustFS vs MinIO Performance" section with the test environment and a linked video, but no numbers in the text. Source: [GitHub](https://github.com/rustfs/rustfs)
- HN outcomes depend on score and posting hour; the "Show HN" label itself gave no measurable advantage. Source: [arXiv 2511.04453](https://arxiv.org/html/2511.04453v1)
- One blog that reviewed 50 repositories that went from 0 to 10k claims the README must sell in under seven seconds with a one-line description plus a GIF or screenshot. It gives no method, so treat it as anecdote. Source: [dev.to](https://dev.to/0012303/i-analyzed-50-github-repos-that-went-from-0-to-10k-stars-here-are-the-7-patterns-54o1)
- HN commenters on Immich separate "great backup alternative" from a timeline that "feels extremely clunky" next to Google Photos. Source: [Brian Lovin HN digest, item 45165684](https://brianlovin.com/hn/45165684)

### Inferences
- The pitch template that recurs: [adjective that signals ownership: open-source, self-hosted, local, end-to-end encrypted] + [named vendor product] + "alternative", or [named engine] + "but with X". Every breakout tagline above fits. "A command-line tool to download photos from iCloud" (icloudpd) describes a job and names no enemy and no outcome.
- Titles that announce a change of state ("is now open-source", "goes stable", "joins FUTO", "X is shutting down, here is the replacement") outperform titles that announce a tool. They give the reader a reason to click today.
- Rage at a vendor is itself top content on r/selfhosted (the Plex post). A project that is the constructive answer inside that thread gets the traffic.
- For a CLI with no UI, the nearest equivalent of the screenshot is a visible result: a before and after of a folder tree, a status report, a map or timeline generated from the library. Timelinize's 422 points came from a visual, local timeline of personal data, which is the closest precedent to kei's domain reaching the HN front page.
- Benchmarks appear only in the rewrite pitches (RustFS) and are secondary to the vendor story even there.

### Gaps
- HN point counts for Immich, PhotoPrism, Paperless-ngx, restic, rclone, Syncthing, yt-dlp, osxphotos and icloudpd threads. HN and its search API were unreachable, and web search did not return scores.
- All-time top r/selfhosted posts. Only a current snapshot was available, with no dates.
- No study isolates demo format (GIF versus screenshot versus benchmark) for this kind of tool.
- The date of the Timelinize Show HN is not shown in the mirror. The project's commit history is active through October 2025 ([commit log mirror](https://gitdab.com/cobertos/timelinize/commits/branch/main?page=4)).

## 6. Documented cases where one feature release multiplied a small repo's stars within weeks

### Takeaway
I found no documented case in this niche of a repository going from hundreds to thousands of stars within weeks because of one feature. The documented multipliers are announcements and events. The nearest feature-shaped cases are "import from the big vendor" (immich-go, GPTH), "a UI for a trusted engine" (Backrest, Zerobyte) and "the server is now open source" (Ente), and none has week-level numbers in a reachable source.

### Cited Findings
- Research on about 2,500 popular repositories: viral growth is 1.6% of cases and is attributed to external exposure; releases with significant features produce an uptick, not a change of growth class. Sources: [arXiv 1606.04984](https://arxiv.org/abs/1606.04984), [arXiv 1811.07643](https://arxiv.org/abs/1811.07643v1)
- Average effect of one HN exposure: +289 stars in a week across 138 launches, with a few viral outliers raising the mean. Source: [arXiv 2511.04453](https://arxiv.org/abs/2511.04453v1)
- Ente: server open-sourced March 1, 2024, then a 964-point Show HN. Sources: [Ente blog](https://ente.io/blog/open-sourcing-our-server), [Hacker News](https://news.ycombinator.com/item?id=39570692)
- RustFS: 30,000 stars in under 400 days of being open source, during MinIO's withdrawal. Source: [Juejin](https://juejin.cn/post/7669625616645210112)
- yt-dlp: 7,800 stars in one month, at a base already above 100k. Source: [0dev trend post](https://0dev.duckdns.org/en/posts/yt-dlp-media-downloader-trends-on-github-with-over-7-800-new)
- Immich: +15,000 stars in 2023 from a base near 7,000. Source: [Immich 2023 recap](https://immich.app/blog/2023/2023-recap)
- immich-go: 3,054 (May 2025 snapshot) to 7.3k (December 2026). Sources: [ecosyste.ms](https://awesome.ecosyste.ms/projects/github.com%2Fsimulot%2Fimmich-go), [GitHub](https://github.com/simulot/immich-go)
- Dawarich: about 1.8k (list entry dated Sep 15, 2024, search snippet) to 11.2k (December 2026). Sources: [ecosyste.ms entry for Dawarich](https://awesome.ecosyste.ms/projects/github.com%2FFreika%2Fdawarich), [GitHub](https://github.com/Freika/dawarich)
- Zerobyte: 1,343 in an older, undated snapshot (search snippet) to 7.5k (December 2026). Sources: [ecosyste.ms entry for Zerobyte](https://awesome.ecosyste.ms/projects/github.com%2Fnicotsx%2Fzerobyte), [GitHub](https://github.com/nicotsx/zerobyte)
- Three out of four developers consider star count before using or contributing to a project, and baseline stars predict HN launch outcomes (social proof). Sources: [arXiv 1811.07643](https://arxiv.org/abs/1811.07643v1), [arXiv 2511.04453](https://arxiv.org/html/2511.04453v1)

### Inferences
- The patterns that repeat across the case studies, in order of how often they explain a large jump:
  1. A vendor does something to its users (shutdown, paywall, price, takedown, abandonment) and one project is already the named replacement.
  2. The project is the self-hosted version of a product category that non-developers already understand, with a UI they can show someone.
  3. A trust event removes the reason to wait: stable release, full-time team, fully open source, successor fork with a team behind it.
  4. The project is the bridge into (or the control panel for) something that is already big.
  5. Breadth: one tool for many sources or providers.
  6. Slow compounding for well-made single-purpose CLIs, with a ceiling in the low five figures.
- What this implies for a 167-star Rust CLI for iCloud Photos:
  - "Faster, safer icloudpd in Rust" alone maps to rustic (3.5k against 38.0k), because icloudpd is alive and shipping. It earns steady stars, not an explosion.
  - With 167 baseline stars, a single HN front page is statistically worth a few hundred stars. The launch needs a story that survives the day: a named vendor, a named fear, and a visible result.
  - The feature that would behave like the breakouts above has to change kei's category, from "iCloud downloader" (pattern 6) to one of patterns 1 to 5. Candidates the evidence supports: the leave-or-insure-against-Apple story with an outcome a person can see (patterns 1 and 2); a first-class path from iCloud into Immich or another 100k-star destination, kept in sync, which is the immich-go pattern applied to Apple (pattern 4; Immich is adding about 3k stars a month, and its users are exactly the people who hold iCloud libraries); or a visual, local artefact of the library such as a timeline or map (Timelinize, Dawarich; pattern 2).
  - Being credible before the event matters more than timing the launch. yt-dlp, Jellyfin, Karakeep and Dawarich were all in place before their vendor moved. For kei that means a stable release, a README that names the fear (locked Apple account, iCloud Backup not covering iCloud Photos, price rises) and proof it works with protections the incumbents say they do not support.
  - A feature whose headline is a state change ("your iCloud library, now a folder Immich watches", "works with Advanced Data Protection on") can be launched as an event. A feature that is an option flag cannot.
- These are inferences from correlation across about 25 projects with incomplete time series. They are a guide to which bets resemble past explosions, not proof that any one of them will work.

### Gaps
- Week-level before and after star counts for any feature release in this niche. This is the central gap, and it comes from the chart tools and the stargazer API being unreachable, plus maintainers rarely publishing such retrospectives.
- Maintainer retrospectives that attribute growth to a feature for immich-go, Backrest, Zerobyte, Dawarich or Karakeep. None found.
- Counter-examples: projects that shipped an Immich bridge, a timeline view or a vendor-exit pitch and did not grow. Survivorship bias is unaddressed in everything above.
