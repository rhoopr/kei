# Migrating from `icloudpd`

This guide is for moving a Python [icloudpd](https://github.com/icloud-photos-downloader/icloud_photos_downloader) photo archive to kei. Your photos can stay where they are. In short:

1. Write a kei config that matches your icloudpd folder and file names.
2. Preview the import with `kei import-existing --dry-run`, and fix the config until kei recognizes your files.
3. Run the import, then sync.

kei must match each local file to the file it expects from iCloud. A file it cannot match stays where it is, and kei may download that photo again under another name or folder.

## Before you start

- Stop icloudpd, kei and any other programs writing to the archive. Pause scheduled runs.
- Make a separate backup of the photos, videos and metadata files, and keep it unchanged.
- Use the same Apple ID and iCloud region as the original download. Check the [sign-in requirements](../README.md#before-you-install), including the Advanced Data Protection restriction.
- kei cannot use icloudpd's `~/.pyicloud` cookies. It signs in with your Apple ID password and a two-factor code, and saves its own session.
- If you already use kei, follow the [upgrade guide](upgrade.md) first.
- Don't let the setup wizard start an immediate sync against your existing archive. If you use the wizard, answer **no** when it offers to start syncing.

[Install](install.md) the current release. For Docker, use `ghcr.io/rhoopr/kei:0.31` and the [Docker instructions below](#docker-migration).

## If you're coming from old `icloudpd-rs`

kei used to be called icloudpd-rs. To keep using its state database, follow [account-bound state migration](account-state-migration.md) instead of this guide. Settings that older releases had are listed with their replacements in [Removed settings](removed-settings.md).

## Step 1: import the existing tree

Create or review your configuration before running import. Set the account and existing photo folder:

```toml
config_version = 2

[auth]
username = "you@example.com"

[download]
directory = "~/Photos/iCloud"
```

Match your old folder names, filenames, selected libraries and file versions using the sections below. Keep the same configuration for import and later syncs.

Preview the matches:

```sh
kei import-existing --config ~/.config/kei/config.toml --dry-run
```

The preview signs in and reads the selected libraries from iCloud. It records nothing and changes no files, except that signing in saves kei's session.

Read the summary. When more than one library is selected, kei prints per-library counts; when copies are unmatched, it also breaks them down by total size and file kind (originals, edits, RAW/JPEG pairs, Live Photo videos) and prints up to 20 sample planned paths it looked for. If many files are unmatched, stop and compare those sample paths against your folders before you go on. [Date folders](#date-folders) and shortened Shared Library folder names (see [Libraries and albums](#libraries-and-albums)) are the most common causes. On a large archive, check top-level folder names before starting the preview so you do not wait hours on an unmatched run.

Once the preview looks right, run the import:

```sh
kei import-existing --config ~/.config/kei/config.toml
```

kei records the files it recognizes as saved, so later syncs do not download them again. The import also lets kei update those files later, with new versions from iCloud and embedded metadata, while they still hold the bytes it recorded. It does not prove that an old file is undamaged.

The import lists every selected library before it records any match. If it stops partway, run it again.

### How files are matched

kei looks for a file at the path it would use, with the size iCloud gives, and saves a checksum of it for later checks. It does not rename or overwrite files.

If two photos in iCloud have the same name and size, kei compares the file with iCloud's checksum to adopt it for the matching photo; if it matches neither, kei leaves it unmatched and downloads both under other names. See [a file two photos could own](backup-maintenance.md#a-file-two-photos-could-own).

## Match icloudpd's path layout

Use the settings from your actual icloudpd setup. Don't assume the defaults match your archive.

### Folder structure

icloudpd's `--folder-structure "{:%Y/%m/%d}"` becomes:

```toml
[download]
directory = "~/Photos/iCloud"
folder_structure = "%Y/%m/%d"
```

kei has separate folder settings for different kinds of albums:

| Setting | Files it places | Default |
|---|---|---|
| `[download].folder_structure` | Photos and videos outside user albums | `%Y/%m/%d` |
| `[download].folder_structure_albums` | User albums | `{album}` |
| `[download].folder_structure_smart_folders` | Smart folders | `{smart-folder}` |

If your existing folders include album names and dates:

```toml
[download]
directory = "~/Photos/iCloud"
folder_structure_albums = "{album}/%Y/%m/%d"
```

Use `{album}` only in `folder_structure_albums`, not in `folder_structure`.

`kei config setup` asks one layout question and writes the templates to match. A date layout such as `%Y/%m/%d` is also used inside each album folder (`folder_structure_albums = "{album}/%Y/%m/%d"`). "All in one folder" and a custom pattern leave albums at `{album}`, and smart folders stay at `{smart-folder}`. With `libraries = ["all"]`, setup puts `{library}/` in front of `folder_structure`. Edit the generated file if your archive used a different combination.

Changing a template later affects only new copies. Existing files keep their paths, and kei does not move them.

### Date folders

kei uses the time zone where the photo was taken when iCloud has it. Otherwise it uses the time zone of the computer running kei; in the Docker image that is UTC unless `TZ` is set, for example to `Europe/Paris` (see [Docker](docker.md#environment-variables)). icloudpd may have used a different time zone, so the date folder can differ, especially for travel photos or downloads made on a UTC server.

By default, `kei import-existing` looks only in the expected date folder. To find and adopt files that sit in an adjacent date folder (or under another filename in the expected folder) within the same library and album layout, add `--match-adjacent-days`:

```sh
kei import-existing --config ~/.config/kei/config.toml --match-adjacent-days --dry-run
kei import-existing --config ~/.config/kei/config.toml --match-adjacent-days
```

If you have already run `kei import-existing`, add `--offline` to check the unmatched copies already recorded in the state database without signing in or listing iCloud again:

```sh
kei import-existing --config ~/.config/kei/config.toml --match-adjacent-days --offline --dry-run
kei import-existing --config ~/.config/kei/config.toml --match-adjacent-days --offline
```

kei verifies each candidate file's bytes against iCloud's checksum before adopting it. It records the existing path as it is and never moves, renames or deletes files, so a read-only archive works. Multiple identical matching files are reported as ambiguous and left unmatched. Files whose bytes were modified locally after download, such as by `icloudpd --set-exif-datetime`, do not match iCloud's checksum and stay unmatched.

If your existing files were renamed or organized into a completely different folder layout inside `[download].directory`, use `--match-content` instead of `--match-adjacent-days` to scan the whole download folder by file size and iCloud checksum (also works with `--offline` and `--dry-run`):

```sh
kei import-existing --config ~/.config/kei/config.toml --match-content --offline --dry-run
kei import-existing --config ~/.config/kei/config.toml --match-content --offline
```

When a single verified file matches several wanted copies (for example a photo in two albums), kei adopts it for the closest matching copy and leaves the extra copies pending for `kei sync`.

Without `--match-adjacent-days` or `--match-content`, a sync downloads another copy into the expected folder and leaves the old one in place. Review those differences before you sync; don't delete the original to force a match.

### Filename policy

If you used Python's `--file-match-policy name-id7`, set:

```toml
[photos]
file_match_policy = "name-id7"
```

kei follows icloudpd's names for duplicates (with a size suffix), RAW files and Live Photo videos. It normally removes Unicode characters from filenames. If you used `--keep-unicode-in-filenames`, set `[photos].keep_unicode_in_filenames = true` before import.

The three filename settings, `file_match_policy`, `live_photo_mov_filename_policy` and `keep_unicode_in_filenames`, exist to match an icloudpd archive. Set each to match the flag you used with icloudpd, and leave the defaults otherwise. Changing one later affects only new copies; existing files keep their names.

### Live photos, RAW, and sizes

kei always saves the full-resolution original, the current edit, both files of a RAW+JPEG pair, and both parts of a Live Photo. It never treats a medium or thumbnail preview as an original, so an archive of previews is downloaded again. To leave out Live Photo videos, for example:

```toml
[filters]
exclude = ["live-photo-videos"]
```

The import checks the whole selected library; it has no count or date limit. To sync only a range of dates, set `skip_created_before` and `skip_created_after`.

### Libraries and albums

By default, kei uses your personal library: its albums, and the photos in no album. Smart folders are off. The setup wizard can select all libraries and add a `{library}` folder to keep them apart, so review what it saved.

To include all libraries, set this in the configuration used by both import and sync:

```toml
[filters]
libraries = ["all"]
```

You can also select libraries for one import. The choice is not saved for later syncs:

```sh
kei import-existing --library all --config ~/.config/kei/config.toml --dry-run
```

If your archive separates libraries, match that layout:

```toml
[download]
directory = "~/Photos/iCloud"
folder_structure = "{library}/%Y/%m/%d"
folder_structure_albums = "{library}/{album}/%Y/%m/%d"
```

Check your top-level library folder names before running `kei import-existing --dry-run` on a large archive. Both tools use `PrimarySync` for the personal library, but kei shortens Shared Library folder names to `SharedSync-` plus the first 8 characters of the UUID while icloudpd uses the full UUID:

```text
icloudpd: SharedSync-A1B2C3D4-E5F6-7890-ABCD-EF1234567890/2020/08/15/IMG_1234.HEIC
kei:      SharedSync-A1B2C3D4/2020/08/15/IMG_1234.HEIC
```

Run `kei list libraries` first if you are unsure of the name; it finishes quickly and prints the full `SharedSync-…` name. Without matching folder names, every photo in the Shared Library looks unmatched during preview.

To match kei's Shared Library folder name:

- **Rename the folder on disk** from `SharedSync-A1B2C3D4-E5F6-7890-ABCD-EF1234567890` to `SharedSync-A1B2C3D4`, if nothing else depends on the longer path.
- **In Docker, use bind mounts** to present the existing folder under kei's shortened name without moving or renaming any files; see [Shared Library folder names without moving files](#shared-library-folder-names-without-moving-files).

Do not create a symlink inside `[download].directory` from the short name to the full name. kei refuses to create folders, save copies or write embedded metadata through symlinks inside the download folder; see [Linked folders](storage.md#linked-folders).

The import reads album, smart-folder and unfiled choices from the config; it has no `--album`, `--smart-folder` or `--unfiled` flags.

Albums, smart folders and photos outside albums all come only from the libraries `libraries` selects. An album or smart folder in a library you did not select, such as the personal library's Hidden folder with `libraries = ["shared"]`, is not imported or synced. Check the preview before importing.

## Step 2: sync

Review the actual import summary before starting:

```sh
kei sync --config ~/.config/kei/config.toml
```

Use the same config as for the import. If many downloads start that you did not expect, stop and review which files were unmatched. Don't reset kei's state or remove photos to force progress.

Keep kei's saved state as well as your photos. It lives in `~/.config/kei/cookies` (or `$XDG_CONFIG_HOME/kei/cookies`) wherever your config file is, and in `/config` in Docker. `data_dir` or `KEI_DATA_DIR` changes the location.

`kei password set` saves your password, so kei can sign in unattended. [Passwords](sign-in.md#passwords) lists the other ways.

For all settings, see [example.config.toml](../example.config.toml) and [Configuration](configuration.md). For problems, keep the normal output and use [support export](support-export.md); review anything you share for private information.

## Common flag mapping

| `icloudpd` | kei | Notes |
|---|---|---|
| `-u`, `--username` | `[auth].username` | `ICLOUD_USERNAME` still works for automation. |
| `-p`, `--password` | `kei password set`, `[auth].password_file` or `[auth].password_command` | kei also accepts `--password`, but other users can see it in process listings and the shell keeps it in history. |
| `-d`, `--directory` | `[download].directory` | Import and sync read the same TOML directory. |
| `-a`, `--album` | `[filters].albums = ["Name"]` | Use `["!Name"]` for exclusions. |
| `--exclude-album NAME` | `[filters].albums = ["!NAME"]` | |
| `--list-albums` | `kei list albums` | |
| `--list-libraries` | `kei list libraries` | |
| `--cookie-directory` | `data_dir` | The default is `~/.config/kei/cookies`; `KEI_DATA_DIR` still works for automation. |
| `--folder-structure "{:%Y/%m/%d}"` | `[download].folder_structure = "%Y/%m/%d"` | The `{:…}` form also works as the whole setting, but not inside a longer template. Use `folder_structure_albums` and `folder_structure_smart_folders` for albums and smart folders. |
| `--size original` | Not needed | kei always saves full-resolution files; see [above](#live-photos-raw-and-sizes). |
| `--threads-num` | `[download].threads` | Default is 10. With `[download].bandwidth_limit` and no explicit thread count, default drops to 1. |
| `--skip-videos`, `--skip-photos` | `[filters].exclude` | Use `exclude = ["videos"]` to skip ordinary videos, or `exclude = ["photos"]` to skip ordinary photos. |
| `--skip-live-photos` | `[filters].exclude = ["live-photo-stills", "live-photo-videos"]` | Leaves out the still and the video. |
| `--recent 100` | No equivalent | Use fixed dates to sync a sample. |
| `--recent 30d` | `[filters].skip_created_before` | Takes a fixed date, not a number of days. |
| `--set-exif-datetime` | `[metadata].embed = ["capture-date"]` | kei can also embed rating, location, description and other fields. |
| `--keep-unicode-in-filenames` | `[photos].keep_unicode_in_filenames = true` | Set this before import. |
| `--live-photo-mov-filename-policy` | `[photos].live_photo_mov_filename_policy` | `suffix` or `original`. |
| `--file-match-policy` | `[photos].file_match_policy` | `name-size-dedup-with-suffix` or `name-id7`. |
| `--align-raw` | Not needed | kei saves both files of a RAW+JPEG pair, the second as `IMG_1234_RAW.DNG` or `IMG_1234_alt.JPG`. |
| `--domain` | `[auth].domain` | `com` or `cn`. |
| `--watch-with-interval` | `[watch].interval`; Docker uses `kei service run` | Save the repeat interval in the configuration and run `kei service run` under a supervisor; see [Background sync](background-sync.md). |
| `--log-level` | `--log-level` or `log_level` | `debug`, `info`, `warn`, `error`. |
| `--only-print-filenames` | `--only-print-filenames` | Per-run flag that prints paths and doesn't download. |
| `--dry-run` | `--dry-run` | Preview only. It still signs in and saves the session. |
| `--notification-script` | `[notifications].script` | kei sends `KEI_EVENT`, `KEI_MESSAGE`, `KEI_ICLOUD_USERNAME`, per-cycle `KEI_*` stats, and `KEI_REPORT_JSON` when `[report].json` is configured. |

## icloudpd flags without a kei equivalent

| icloudpd flag | In kei |
|---|---|
| `--until-found` | Not needed: kei asks iCloud only for changes. |
| `--auto-delete` | Not supported. |
| `--delete-after-download` | Not supported. |
| `--keep-icloud-recent-days` | Not supported. |
| `--smtp-*` | Not supported. |
| `--use-os-locale` | Not supported. |
| `--password-provider` | Use `--password-file`, `--password-command`, or `kei password set`. |
| `--mfa-provider` | Enter the code when `kei login` asks, or send it with `kei login submit-code`. |

## What kei adds

- **Metadata.** kei can write iCloud's captions, keywords, albums, favorites and locations into photos or `.xmp` sidecars. See [Metadata output](metadata.md).
- **Selection.** Choose Shared Libraries, albums, smart folders such as Favorites, or only photos in no album. See [Configuration](configuration.md).
- **Checks.** `kei status` shows what is saved and owed, `kei verify` checks the files, and `kei reconcile` finds missing ones. See [Backup maintenance](backup-maintenance.md).
- **Monitoring.** A health check, Prometheus metrics and a JSON report. See [Monitor kei](monitoring.md).

## Docker migration

Use the existing photo folder, but give kei its own folder for `/config`. Don't start the background sync until you have reviewed the import.

Create `config/config.toml`:

```toml
config_version = 2

[auth]
username = "you@example.com"

[download]
directory = "/photos"
```

Add the matching folder, filename and selection settings described above. A Compose file for the preview and import is:

```yaml
services:
  kei:
    image: ghcr.io/rhoopr/kei:0.31
    container_name: kei
    stop_grace_period: 30s
    environment:
      KEI_CHOWN_PHOTOS: "0"
    volumes:
      - ./config:/config
      - /path/to/photos:/photos
```

Replace `/path/to/photos` with your existing archive. Keep `/config` between runs: it contains kei's settings, saved login and state.

The container runs as root unless you set both `PUID` and `PGID`. On a NAS or shared storage, set them to the host user who should own new files, and make sure that user can read and write the archive. With both set, every start changes the owner of `/config`, and normally of `/photos` too. `KEI_CHOWN_PHOTOS: "0"` leaves the owner of your photos alone. See [Run as your user](docker.md#run-as-your-user-puid-and-pgid).

From the Compose folder, stop kei if it is running and pull the image:

```sh
docker compose stop kei
docker compose pull
```

For an interactive login and import preview:

```sh
docker compose run --rm -it kei login --config /config/config.toml
docker compose run --rm -it kei import-existing --config /config/config.toml --dry-run
```

Enter the password and the two-factor code when asked. After checking the preview, run:

```sh
docker compose run --rm -it kei import-existing --config /config/config.toml
docker compose run --rm -it kei sync --config /config/config.toml
```

Review each result before proceeding to the next command.

Before you leave kei running, save the password with `kei password set` or use a Docker secret; see [Docker: passwords](docker.md#passwords). Don't put `ICLOUD_PASSWORD` in the Compose file: `docker inspect` shows it.

Once normal sync works as expected, follow [Start the backup](docker-first-backup.md#start-the-backup); for a native install, follow [Background sync](background-sync.md). The image's default command is `kei service run --config /config/config.toml`; it repeats every 24 hours when no watch interval is set. Keep scheduled icloudpd runs stopped so both tools do not write to the archive.

### Shared Library folder names without moving files

If your host archive uses icloudpd's full Shared Library folder name (`SharedSync-A1B2C3D4-E5F6-7890-ABCD-EF1234567890`) and you prefer not to rename it, bind-mount each library under kei's shortened name into a small staging folder on the same local volume.

First create the empty mount-point folders so Docker can mount inside a read-only `/photos` root during preview and import:

```sh
mkdir -p archive-view/PrimarySync archive-view/SharedSync-A1B2C3D4
```

Make sure the container user (`PUID:PGID`) can traverse `archive-view`, keep `KEI_CHOWN_PHOTOS: "0"`, and mount the libraries into `/photos`:

```yaml
    volumes:
      - ./config:/config
      - ./archive-view:/photos:ro
      - /path/to/archive/PrimarySync:/photos/PrimarySync:ro
      - /path/to/archive/SharedSync-A1B2C3D4-E5F6-7890-ABCD-EF1234567890:/photos/SharedSync-A1B2C3D4:ro
```

Read-only mounts work for both `kei import-existing --dry-run` and `kei import-existing`. Before you run `kei sync` or `kei service run`, keep the same `/photos/...` container paths and remove `:ro` from all three photo mounts, including `./archive-view:/photos`. `kei sync` creates and removes startup check files in `/photos` and requires at least 1 GiB free on its filesystem, so `archive-view` must be writable by `PUID:PGID` and on a supported local disk (see [Storage support](storage.md)).

## Known output differences

- With `{library}` in a folder template, kei shortens Shared Library folder names to `SharedSync-` plus the first 8 characters of the UUID (such as `SharedSync-A1B2C3D4`), while icloudpd uses the full UUID. See [Libraries and albums](#libraries-and-albums).
- Metadata writes can change file size, which can prevent a match with the old download. Keep metadata-write settings unchanged while checking the import. See [Metadata output](metadata.md) before enabling them.
- For common types kei uses icloudpd's uppercase extensions, such as `.JPG`, `.HEIC` and `.MOV`. Other types keep the extension Apple sends.
- If Apple provides no original filename, kei names the file with 12 characters derived from the photo's iCloud ID, plus the extension.
- Embedded XMP and separate XMP files are optional and can differ from icloudpd's.
