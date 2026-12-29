# Upgrade an existing kei backup

These steps upgrade a backup from v0.26 or earlier, or from a v0.30 beta before beta.5, to v0.30 or v0.31. v0.30 replaced the sync engine, and what this guide says about v0.30 also applies to v0.31. If you already run v0.30.0-beta.5 or later, you don't need these steps: back up the config and data folder, check the [changelog](../CHANGELOG.md) for changes to settings you use, and update.

If you are installing v0.26.0, use the [guide at the v0.26.0 tag](https://github.com/rhoopr/kei/blob/v0.26.0/docs/v0.26.0-upgrade.md). For another older release, read the documentation at its tag.

> **Windows: delete the kei service before you upgrade.** v0.30 no longer runs as a Windows service. A service that `kei install` registered fails to start after the upgrade, with Windows error 1053 ("The service did not respond to the start or control request in a timely fashion"). Before installing v0.30 or v0.31, run `sc.exe stop com.rhoopr.kei` and then `sc.exe delete com.rhoopr.kei` from an elevated PowerShell. After the upgrade, set up the [scheduled task](background-sync.md#windows) instead.

## Upgrade from v0.26 or earlier before v0.32

v0.31 is the last release that can upgrade the state of v0.26 or earlier, v0.30.0-beta.1 to beta.3, or icloudpd-rs. That includes `kei migrate-state`. From v0.32, kei will refuse that state and leave it unchanged.

If you still run one of those releases, follow this guide with v0.31 and let one sync finish. After that you can update to v0.32 or later. In Docker, use the `0.31` tag for that sync. If you already run v0.30.0 or later and a sync has finished, you have nothing to do.

## Before the first run

1. **Stop everything that writes to the backup**, including watch processes, services and containers, before you run any new kei command, even `kei status`.
2. **Back up** the config, the whole data folder (including SQLite `-wal`, `-shm` and `-journal` files) and the photos together. Check the copy, and keep the previous binary or image.
3. **[Update the config](#update-the-config)**, on a copy of the file. Check service arguments too, for example for `--recent`.
4. **Check how kei runs in the background.** `kei install`, `kei uninstall` and `kei service status` are refused; [Background sync](background-sync.md) has examples for systemd, launchd, Task Scheduler and Docker. A systemd unit or LaunchAgent that `kei install` wrote keeps working. If it names a Homebrew `Cellar` path, change it to the stable path (`/opt/homebrew/bin/kei` or `/usr/local/bin/kei`) before `brew cleanup` deletes the old version. On Windows, delete the service as described above.
5. **From v0.24 or earlier**, follow [account-bound state migration](account-state-migration.md) first.
6. **Check `[filters].libraries`** if you select albums or smart folders; see [below](#albums-and-smart-folders-from-other-libraries).
7. **Do a dry run.** Review `kei config show --config /path/to/config.toml`, then run `kei sync --config /path/to/config.toml --dry-run`. It downloads nothing and logs how many files and bytes the sync would download, with separate counts of originals, edits, RAW/JPEG alternatives and Live Photo videos. It can be [more than you expect](#larger-first-downloads).
8. **Sync** with `kei sync --config /path/to/config.toml`. Check the libraries, albums, date range and folder in the first cycle's log. Keep the backup until you have checked the result.

### Larger first downloads

v0.30 always saves current edits. A config that never set `edited` saved originals only, so the first sync downloads one more file for each edited photo, and any RAW/JPEG alternatives or Live Photo videos your old config left out. On a long-lived library this can be tens of thousands of files and tens of GB ([#1262](https://github.com/rhoopr/kei/issues/1262)). Photos in albums that were saved [only in a date folder](#album-photos-saved-only-in-a-date-folder) are downloaded again too.

### Albums and smart folders from other libraries

Earlier releases looked for named albums and smart folders, such as `smart_folders = ["Hidden"]`, in every library. v0.30 saves them only from the libraries that `[filters].libraries` selects. With `libraries = ["shared"]`, the personal library's Hidden photos stop syncing. The cycle still reports complete, and logs a warning with the number of carried-over copies outside the selected libraries.

To keep them, set `libraries = ["all"]` before the first sync. If you add a library later, kei adopts its files that are still at the paths it plans, and downloads the others again; the old files stay on disk as leftovers. Run `kei import-existing` afterwards if kei should also update the adopted files.

### Update the config

v0.30 downloads every available full-resolution original, current edit and RAW/JPEG rendition, including both parts of a Live Photo. Medium and thumbnail previews never stand in for a missing original. `kei sync` and `kei import-existing` select the same files. A config must say it accepts this with `config_version = 2`. kei refuses a config without it, or with `config_version = 1` from a v0.30 beta, before contacting iCloud or writing anything.

1. Remove `resolution`, `live_resolution`, `live_photo_mode`, `edited`, `alternative`, `raw_policy` and `force_resolution` from `[photos]`. Replace `edited_naming = "primary"` with `edited_as_primary = true`; see [edited filenames](edited-primary.md).
2. Replace `[filters].media` with `[filters].exclude` if you want to leave something out. It takes `photos`, `videos`, `live-photo-stills` and `live-photo-videos`. An empty list downloads all four. Leave at least one out of the list.
3. Replace the `[metadata]` switches (`set_exif_*`, `embed_xmp`, `xmp_sidecar`, `include_albums`, `include_people`) with the `embed` and `sidecar` lists. kei's refusal prints the lines that write the same output; see [configs from before v0.30](metadata.md#configs-from-before-v030).
4. Remove these settings and flags, which kei refuses before signing in:
   - `--recent`, `--recent-scope`, `[filters].recent`, `[filters].recent_scope`. To sync a sample, set `skip_created_before` and `skip_created_after` to fixed dates from your own library, such as `2025-01-01` and `2025-01-07`. Both are inclusive. Without a limit, a sync can select much more.
   - `[filters].filename_exclude`
   - `[watch].reconcile_every_n_cycles`, `[watch].pid_file`
   - `[download].legacy_preservation_allow_hardlinks`, `[download.retry]`, `[download].temp_suffix`
   - the `[import]` section and `import-existing --strict`
5. Add `config_version = 2` at the top of the file, before any section heading. Do this last.

For example, to keep ordinary photos and both parts of each Live Photo, but not ordinary videos:

```toml
config_version = 2

[filters]
exclude = ["videos"]
```

`photos` leaves out ordinary photos only, not Live Photo stills. `videos` likewise leaves Live Photo videos selected; add `live-photo-videos` to leave them out too. Keep your sign-in, download folder, library, album and date settings as they are. Configs that `kei config setup` writes already have the version line.

Updating the config does not rename or move files kei already saved. New edits are saved beside the original with an `_edited` suffix, unless you set `edited_as_primary`. `kei import-existing` adopts matching local files, and a later sync downloads the renditions that are missing. An archive of previews does not become a full-resolution backup by changing the config.

### Coming from a v0.30 beta

v0.30.0-beta.1 through beta.4 wrote and required `config_version = 1`. From beta.5, kei reads only `config_version = 2`, so it refuses a config from an earlier beta before signing in, with `config_version = 1 ... is not supported by this kei; use 2`, and doesn't change the file. To move it:

1. Change `config_version = 1` to `config_version = 2` at the top of the file.
2. If `[metadata]` still has the switches (`set_exif_datetime`, `set_exif_orientation`, `set_exif_rating`, `set_exif_gps`, `set_exif_description`, `embed_xmp`, `xmp_sidecar`, `include_albums`, `include_people`), run `kei config show --config /path/to/config.toml`. kei refuses the switches and prints the `embed` and `sidecar` lines that write the same output. Replace the switches with those lines. With them, no saved copy's metadata is checked or written again. [Configs from before v0.30](metadata.md#configs-from-before-v030) shows how each switch translates.
3. Remove the settings listed under [Update the config](#update-the-config). A config copied from the beta.4 `example.config.toml` has `[watch].reconcile_every_n_cycles`, `[download].legacy_preservation_allow_hardlinks` and an `[import]` section.
4. Run `kei config show` again until it prints the config without an error.

The rest of this guide applies too. Back up the config, data directory and media together first, because beta.5 and later change the state file in ways earlier betas cannot read.

## What the first sync does

v0.30 keeps its state in a new file, `<account>.sync.db`, next to the old `<account>.db`. The first command that opens state builds the new file from the old one:

- The old file is opened read-only and its account is checked against the signed-in account. A mismatch refuses, and nothing is written.
- Each local copy the old state recorded as verified is carried over: its path, size, recorded SHA-256 and iCloud checksum. Copies outside the configured download folder are dropped, so keep `[download].directory` the same for the upgrade.
- When the old state gave one path to more than one photo, kei hashes the file and keeps only the record that matches it. Records it cannot read are skipped and counted in the log.
- Nothing else is carried over, including older edits in `.kei-history`.
- The new file is checked for integrity and renamed into place. The old file is left where it was.

The first cycle then lists every library from the start. When it plans a copy, it takes over the carried-over copy of the same photo and rendition without downloading it again. Listing a large library takes a while before downloads begin; each page is saved, so an interrupted listing resumes where it stopped.

If the previous release wrote metadata into your photos, kei reads each of those files to check that it is unchanged. With `[metadata].embed` set, it may also write their metadata once more; the pictures and videos themselves stay the same. This is slow on a large library or a slow disk.

### Files under an older name

Earlier releases sometimes saved a photo under a different name than the one current naming produces, for example `IMG_0001.HEIC` where kei would now choose `IMG_0001-1234567.HEIC` (see [#1119](https://github.com/rhoopr/kei/issues/1119)), or `IMG_0001-<asset ID>.HEIC` for a name two photos shared ([#1146](https://github.com/rhoopr/kei/issues/1146)). If the old state recorded that file for the same photo and rendition in the same folder, v0.30 takes it over under the name it already has, whichever library the old state recorded it under. It does not download a second copy under the new name. New photos use current naming. A file in another folder, other than a folder for another day (below), or one the old state did not record, is not taken over; kei downloads the copy to its planned path and leaves the other file alone.

### Files in a folder for another day

Releases before 0.24 dated folders by the clock of the machine kei ran on, such as UTC in a container without `TZ`. Later releases date them by where the photo was taken, so a photo taken in the evening or early morning may sit in the folder for the day before or after the one v0.30 picks. If the old state recorded that file for the same photo and rendition and it is unchanged, v0.30 takes it over where it is ([#1220](https://github.com/rhoopr/kei/issues/1220)). It looks only in the folders your `folder_structure` gives the capture time at some UTC offset from −12:00 to +14:00, so an album copy is never taken from a date folder.

### Albums with the same name

Two albums never share a folder. The first gets the album's name, and each later album with the same name, ignoring case and Unicode form, gets ` (1)`, ` (2)` and so on, as earlier releases did. After an upgrade, each album keeps the folder the previous release saved its copies in, so its copies are taken over rather than downloaded again. This includes two albums whose names differ only by case or Unicode form that the previous release saved in two separate folders, and copies in a folder spelled differently from the album only by case or Unicode form.

v0.30.0-beta.4 put same-named albums in one folder ([#1146](https://github.com/rhoopr/kei/issues/1146)). If you ran it, those albums keep sharing that folder, since kei never moves files. Each cycle logs a warning and `kei status` lists the folders. To separate them, run `kei reset state`. It keeps the list of saved files and forgets the rest, so the next sync lists every library again and gives the albums separate folders. The album with more copies in the shared folder keeps it, and its copies are taken over. The other album's copies are downloaded into its own folder. Its copies in the shared folder stay there and, after a sync that lists every library, are listed as leftovers (see below).

If beta.4 also cleaned up the old state (see [Cleaning up the old state](#cleaning-up-the-old-state)), there is no leftovers list from the upgrade: it did not record leftovers, and the old state file is gone. The copies the previous release saved in a ` (1)`, ` (2)` folder that no album took over are not reported anywhere. kei does not track them and never deletes them. Check those folders yourself before removing anything. After `kei reset state`, an album given one of those folders adopts the files still at its planned paths; the rest stay untracked.

### Album photos saved only in a date folder

v0.30 saves a photo that is in a selected album only in that album's folder; only photos in no selected album go to `folder_structure`, such as `2023/`. The previous release could have saved an album photo only in its date folder. The first sync then downloads that photo again into its album's folder and leaves the date-folder copy on disk, untracked. On a library with many such photos this is a large download. The date-folder copies are listed as leftovers; see below.

### Photos in an album iCloud no longer sends

iCloud can still list a photo in an album it no longer sends, for example after the album was deleted. If the previous release saved the photo only in that album's folder, the first sync downloads it once more into `folder_structure`, such as `2023/`. The album copy stays on disk and is listed as a leftover; see below. The same can happen after `kei reset state` ([#1485](https://github.com/rhoopr/kei/issues/1485)).

### Original bytes

To fill in a missing orientation, kei needs to know that a file still holds the bytes it downloaded. A carried-over copy keeps that proof only when the old state recorded the downloaded bytes' checksum (`source_checksum`) and it matches the copy's recorded checksum. Copies from older rows, copies whose bytes an earlier metadata write changed, and files taken over without a download start without it. kei fills in no orientation for such copies, and every other metadata field is written as usual. A copy gains the proof again when kei next downloads it.

### Cleaning up the old state

After a cycle in which every library finished its listing without an error, kei deletes the old `<account>.db`, its `-wal`, `-shm` and `-journal` files, and the `.kei-schema-backup-*` bundles that name it, and logs the space freed. A library that iCloud reports as still indexing delays this until the listing owed after indexing has finished.

**Rolling back.** Until this cleanup, you can go back to the previous release: stop kei, delete `<account>.sync.db` and its `-wal` and `-shm` files, and start the previous binary. After the cleanup, restore the backup you made before upgrading. Either way, keep the photos where they were, because the previous release recorded absolute paths.

**Leftovers.** At the same time kei records the files the old state saved that no copy took over and that are still on disk, and logs how many there are. These leftovers are often duplicates, such as the date-folder copies above. kei no longer tracks them and never deletes them. `kei status` counts them, and `kei status --leftovers` lists each path and size, so you can check them. A leftover can also be the only copy of a photo, as described next, so open a file and make sure you have that photo elsewhere before you delete it. `kei reset leftovers` dismisses the list; the files stay.

Copies of photos in Recently Deleted are not leftovers. kei keeps them in its catalog, not selected, and `kei manifest` exports them with `is_deleted`. A photo iCloud removed for good before the upgrade is no longer listed, so its copy becomes a leftover.

`kei reset state` keeps the copies of every photo kei knew was deleted ([#1479](https://github.com/rhoopr/kei/issues/1479)). Up to v0.31.0, a reset turned the copy of a photo iCloud had removed for good into a leftover.

**After v0.30.0-beta.4.** That beta kept no leftover list. If beta.4 finished the cleanup, it forgot the files the old state saved that no copy took over, including copies of photos deleted in iCloud, and no later release can list them: `kei status --leftovers` lists nothing and `kei manifest` has no row for them. The files stay on disk. To find them, compare the files under the download folder with the `local_path` column of `kei manifest --format csv`, leaving out the `.xmp` sidecar beside each listed copy ([#1230](https://github.com/rhoopr/kei/issues/1230)). If beta.4 had not finished the cleanup yet, a later release records the leftovers as described above.

## What changes in daily use

- Sync never deletes files. A photo removed from iCloud, or no longer selected, keeps its local copy.
- A copy is replaced, for a new version from iCloud or a metadata write, only while it still holds the bytes kei recorded. A file you changed is kept and counted as locally modified in `kei status`.
- A file a sync finds already at its planned path, and adopts on its own, is never replaced with a new version or rewritten with embedded metadata until you run `kei import-existing` or confirm it with `kei reconcile --confirm-damage`. A read-only file is never replaced or rewritten. `kei status` counts both as needing you; see [copies that need you](backup-maintenance.md#copies-that-need-you). Copies carried over from the previous release, copies kei downloaded and copies `import-existing` adopted are not affected.
- Two photos whose names differ only by case or Unicode form, such as `IMG_0001.JPG` and `img_0001.jpg`, get different files, on every platform: the second takes a collision suffix. On macOS, Windows and SMB shares these names were one file. Paths saved before keep their names.
- Failed downloads are [retried](how-sync-works.md#retries) on later cycles. Failed downloads alone do not make `/healthz` unhealthy while other downloads succeed.
- Metadata is written after downloads, and only when `[metadata].embed` or `[metadata].sidecar` lists a field.
- Changing the download folder downloads again the copies that are missing from the new folder. Changing the folder layout or naming applies to copies planned after the change; existing copies keep their paths.
- When the download folder is missing, or has nothing in it at all, the sync stops without writing anything, as for an unmounted drive or share. If you emptied the folder on purpose, run `kei reconcile` first. Keep the data directory on a local disk; see [storage support](storage.md).
- `import-existing` adopts files at their planned paths with the expected size.
- Watch mode no longer runs a periodic reconcile. Run `kei reconcile` on your own schedule if you want that check.
- `kei manifest` has one row per file on disk instead of one per photo version, and some v0.26 fields are gone. If a script reads the manifest, see [changes from v0.26](manifest.md#changes-from-v026).
- `kei status` no longer starts with a `Service:` line. Ask the supervisor (`systemctl --user status kei`, `launchctl print`, Task Scheduler, `docker compose ps`) whether kei is running.
- Setup no longer suggests `kei install` or asks for a PID file. It points to [Background sync](background-sync.md) when you choose watch mode.

## Going back to an older kei

A newer kei may update the state database (`<account>.sync.db`) when it first opens it. After that, an older kei refuses to open it and stops with `The state database was written by a newer kei`. kei does not keep a copy of the state from before the update, so the backup you made before upgrading is the only way back:

1. Stop every kei process or container.
2. Restore the data directory from the backup, including the `-wal` and `-shm` files. In Docker, that is `/config`.
3. Start the older kei or image.

Photos saved after the backup stay on disk. The older kei has no record of them. It treats each as a file already in the download folder, as it would on a first sync, and downloads again any it does not take over.

Before you upgrade, check the [changelog](../CHANGELOG.md) of each version you skip for a note that older releases refuse the updated state.

See [the sync core](dev/sync-core.md) for the full design and [Backup maintenance](backup-maintenance.md) for checking and repairing a backup.
