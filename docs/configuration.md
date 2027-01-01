# Configuration

kei keeps its settings in a TOML file. [`example.config.toml`](../example.config.toml) lists every setting with its default and accepted values; this page explains what each one does and how they work together.

If you are upgrading from v0.26 or earlier, follow the [upgrade checklist](upgrade.md#update-the-config) first. Settings that kei no longer accepts are listed in [Removed settings](removed-settings.md).

## Where the config file lives

kei looks for `config.toml` in its folder:

- `$XDG_CONFIG_HOME/kei/config.toml` when `XDG_CONFIG_HOME` is set to an absolute path.
- `~/.config/kei/config.toml` otherwise. On Windows this is `%USERPROFILE%\.config\kei\config.toml`.

If only `~/.config/kei` exists, kei keeps using it even when `XDG_CONFIG_HOME` is set. If both folders exist, kei stops and asks you to choose: pass `--config` and set `data_dir` (or `KEI_DATA_DIR`).

To use another file, pass `--config /path/to/config.toml` or set `KEI_CONFIG`. If that file does not exist, kei stops with an error, unless its folder exists. A missing file in an existing folder lets `kei config setup --config PATH` create it.

In Docker, mount the file at `/config/config.toml`. The image runs `kei service run --config /config/config.toml`. When the default file is missing and `/config/config.toml` exists, kei uses that one too. See [Docker](docker.md).

Without a config file, kei runs with the defaults. A sync still needs a download folder, so it stops and asks you to create a config.

### Create and check a config

- `kei config setup` asks a few questions and writes a config file. Use `-o PATH` to write it somewhere else.
- `kei config show` prints the settings kei will use, as TOML. If the file has a setting kei no longer accepts, it names it and changes nothing. Run it after every edit.

### The data folder

kei keeps its state, saved session, lock file and `health.json` in a data folder, separate from your photos. By default this is `cookies/` inside kei's folder, such as `~/.config/kei/cookies`, whichever config file you use. Set `data_dir` in the config, or `KEI_DATA_DIR`, to put it elsewhere. Keep it on a local disk; see [Storage support](storage.md). The Docker image sets `KEI_DATA_DIR=/config`.

## A minimal config

```toml
config_version = 2

[auth]
username = "you@example.com"

[download]
directory = "/photos"
```

Every config file needs `config_version = 2` at the top, before any section heading. kei refuses a file without it, or with another number, and changes nothing.

Everything else is optional. With these lines kei backs up the personal library: each album into its own folder, and photos in no album into date folders such as `2024/03/15`.

## How flags, environment variables and the file combine

Put settings you want to keep in the config file. Most settings exist only there.

A few command-line flags change a setting for one run and override the file:

| Flag | Setting it overrides |
|---|---|
| `--log-level`, `-v` / `--verbose` | `log_level` |
| `--skip-created-before`, `--skip-created-after` | `[filters].skip_created_before`, `[filters].skip_created_after` |
| `--no-progress-bar` | `[ui].progress_bar` |
| `--friendly`, `--no-friendly` | `[ui].friendly` |
| `--password-file`, `--password-command`, `-p` / `--password` | `[auth].password_file`, `[auth].password_command` |

Other flags, such as `--dry-run` and `--only-print-filenames`, have no config key. See [Commands](commands.md#sync).

kei reads these environment variables:

| Variable | What it does |
|---|---|
| `KEI_CONFIG` | Path to the config file, like `--config`. |
| `KEI_DATA_DIR` | Data folder. Overrides `data_dir`. |
| `ICLOUD_USERNAME` | Apple ID. Overrides `[auth].username`. |
| `KEI_PASSWORD_FILE`, `KEI_PASSWORD_COMMAND` | Password source, like `--password-file` and `--password-command`. |
| `ICLOUD_PASSWORD` | Password for this run. Other programs can read it; prefer `kei password set`. |
| `KEI_TWO_FACTOR_CODE` | Two-factor code for `kei login submit-code`, like its `<CODE>`. |
| `KEI_LOG_LEVEL` | Log level, like `--log-level`. |
| `KEI_LIBRARY` | Libraries for `kei list albums`, like its `--library`. |
| `RUST_LOG` | Detailed log filter for troubleshooting. Turns off the friendly display. |
| `NOTIFY_SOCKET` | Set by systemd. Turns on `[watch].notify_systemd` when that is not set. |

A flag wins over its environment variable, which wins over the file, which wins over the built-in default. A password file, password command or password given on the command line or in the environment replaces both password settings in the file for that run.

Before v0.20, most settings also had a `KEI_*` variable, such as `KEI_DOWNLOAD_DIR`. kei ignores those now. See [Removed settings](removed-settings.md#v020).

## Settings

Defaults are what kei uses when the key is missing. Paths accept `~` for your home folder.

### Top level

| Key | Default | What it does |
|---|---|---|
| `config_version` | none; required | Must be `2`. |
| `data_dir` | `cookies/` in kei's folder | Where kei keeps its state, session and health file. `KEI_DATA_DIR` overrides it. |
| `log_level` | `info` | `debug`, `info`, `warn` or `error`. `--log-level` overrides it. |

### `[auth]`

| Key | Default | What it does |
|---|---|---|
| `username` | unset | Your Apple ID. Commands that sign in need it, here or in `ICLOUD_USERNAME`. |
| `password_file` | unset | Read the password from this file each time kei signs in. Works with Docker secrets. |
| `password_command` | unset | Run this command each time kei signs in and use its output as the password. Not available on Windows. |
| `domain` | `com` | Use `cn` only for a China-region Apple ID. |

Set either `password_file` or `password_command`, not both. kei does not accept a plain `password` in the config file. The usual way to store the password is `kei password set`. See [Sign in](sign-in.md).

### `[download]`

| Key | Default | What it does |
|---|---|---|
| `directory` | unset | The download folder. `kei sync` and `kei import-existing` need it. kei refuses system folders such as `/`, `/etc` or `/var`. |
| `folder_structure` | `%Y/%m/%d` | Folders for photos in no selected album or smart folder. `none` puts them straight in the download folder. See [Folder layout](#folder-layout). |
| `folder_structure_albums` | `{album}` | Folders for album copies. |
| `folder_structure_smart_folders` | `{smart-folder}` | Folders for smart-folder copies. |
| `threads` | `10`, or `1` when `bandwidth_limit` is set | Most downloads at once, from 1 to 64. Lower it if iCloud often refuses kei as busy; see [When iCloud is busy](how-sync-works.md#when-icloud-is-busy). |
| `bandwidth_limit` | unset | Total download speed limit in bytes per second, such as `500K` or `10M`. `K`, `M` and `G` count in thousands; `Ki`, `Mi` and `Gi` in 1024s. |

A download in progress is saved as a `.kei-tmp` file next to its final name until kei has checked it. Tell tools that watch the download folder to skip `*.kei-tmp`. A metadata write can leave a `kei-metadata-*.kei-tmp` file if kei is stopped during it; see [Temporary metadata files](backup-maintenance.md#temporary-metadata-files). A failed download is retried 3 times in a row, then again on later syncs. Neither is configurable.

### `[filters]`

| Key | Default | What it does |
|---|---|---|
| `libraries` | `["primary"]` | Which iCloud Photos libraries to back up. |
| `albums` | `["all"]` | Which albums get their own folder. |
| `smart_folders` | `["none"]` | Which of Apple's smart folders, such as Favorites, get their own folder. |
| `unfiled` | `true` | Also back up photos that are in no selected album or smart folder, into the date folders. |
| `exclude` | `[]` | Leave out ordinary photos, ordinary videos, or one part of each Live Photo. |
| `skip_created_before` | unset | Skip photos and videos taken before this date. |
| `skip_created_after` | unset | Skip photos and videos taken after this date. |

See [Choose what to back up](#choose-what-to-back-up).

### `[photos]`

| Key | Default | What it does |
|---|---|---|
| `live_photo_mov_filename_policy` | `suffix` | How a Live Photo's video file is named: `suffix` or `original`. |
| `file_match_policy` | `name-size-dedup-with-suffix` | How new files are named, and how `kei import-existing` finds files icloudpd saved: `name-size-dedup-with-suffix` or `name-id7`. |
| `keep_unicode_in_filenames` | `false` | Keep non-ASCII characters such as `é` in file names. |
| `edited_as_primary` | `false` | Give an edited photo the plain file name and save the original with `_original`. See [Edited filenames](edited-primary.md). |

The first three exist so kei can match a folder icloudpd filled. If you are moving from icloudpd, set them to match the icloudpd flags you used; otherwise leave the defaults. Changing any of the four later applies to new copies only. Existing files keep their names. See [File names](#file-names).

### `[metadata]`

| Key | Default | What it does |
|---|---|---|
| `embed` | `[]` | Details to write into each photo or video file, such as `capture-date`, `rating` or `location`. |
| `sidecar` | `[]` | Details to write into an `.xmp` file next to each photo. The photo file is not changed. |

An empty or missing list writes nothing. See [Metadata output](metadata.md) for the fields and what kei does with existing values.

### `[watch]`

| Key | Default | What it does |
|---|---|---|
| `interval` | unset | Seconds between syncs, from 60 to 86400. With it, `kei sync` keeps running. Without it, `kei sync` runs once and `kei service run` syncs once a day. |
| `notify_systemd` | on when systemd sets `NOTIFY_SOCKET` | Tell systemd when kei is ready and still running. |

See [Background sync](background-sync.md).

### `[notifications]`, `[report]` and `[server]`

| Key | Default | What it does |
|---|---|---|
| `[notifications].script` | unset | A script kei runs after sync events, with details in `KEI_*` environment variables. |
| `[report].json` | unset | A file kei replaces with the latest sync report after each sync. It names your download folder and the albums you chose, so on Linux and macOS kei makes it readable only by you. |
| `[server].bind` | `0.0.0.0` | Address for `/healthz` and `/metrics`. Use `127.0.0.1` to keep them on this computer. |
| `[server].port` | `9090` | Port for `/healthz` and `/metrics`. |

The HTTP server runs only while kei keeps running: with `[watch].interval` or under `kei service run`. See [Monitoring](monitoring.md) and [the JSON report](monitoring.md#json-report).

### `[ui]`

| Key | Default | What it does |
|---|---|---|
| `friendly` | on in a terminal | Show short progress lines and the result of each sync, instead of the full log. |
| `progress_bar` | `true` | `false` shows plain log lines instead of the friendly display. `--no-progress-bar` does this for one run. |

kei uses plain log lines instead of the friendly display when output is not a terminal, under `kei service run`, in a container, with `TERM=dumb`, or with `--no-progress-bar`, `--only-print-filenames`, `--log-level`, `--verbose`, `RUST_LOG` or `[report].json`. `friendly = true` and `--friendly` do not change that.

## Choose what to back up

kei saves every available full-resolution original, current edit and RAW/JPEG pair for each photo it selects, and both parts of each Live Photo. Medium-size and thumbnail versions are never saved in place of an original. The settings below choose which photos.

### Libraries

```toml
[filters]
libraries = ["primary"]
```

| Value | Selects |
|---|---|
| `primary` | Your personal library. |
| `shared` | Every iCloud Shared Library you are in. |
| `all` | Both. |
| a library name | One library, using either the full name `kei list libraries` shows (such as `SharedSync-A1B2C3D4-…`) or kei's short folder name (`SharedSync-A1B2C3D4`). |
| `!name` | Leaves one library out. |

Albums, smart folders and photos outside albums come only from the libraries you select. With `libraries = ["shared"]`, the personal library's albums and its Hidden folder are not backed up. If you select more than one library, add `{library}` to the folder templates so their files stay apart (see [More than one library](#more-than-one-library)).

### Albums

```toml
[filters]
albums = ["all", "!Screenshots to sort"]
```

| Value | Selects |
|---|---|
| `all` | Every album. This is the default. |
| `none` | No album. Every photo goes to the date folders once. |
| an album name | That album. List several to select several. |
| `!name` | Every album except this one. Several are allowed. |

A photo gets one copy in each selected album it is in. To keep one copy of each photo in the date folders instead, set `albums = ["none"]`. Do this before the first sync if you can.

If you switch to `albums = ["none"]` after a sync, kei never moves or deletes files, so the next sync downloads every photo that was saved only in album folders again, into the date folders. Until it finishes, you need room for both. The album copies stay on disk as copies kei no longer selects. `kei verify` lists the ones still on disk, and [`kei manifest`](manifest.md) has every one with `selected` false; once the date folders hold every photo, you can delete the album folders yourself, with their `.xmp` sidecars. kei does not download them again ([#1258](https://github.com/rhoopr/kei/issues/1258) tracks a way to do this in kei). Before you delete a folder, move out any photo that was deleted in iCloud, because the album copy may be the only one left. The manifest marks these with `is_deleted` true.

Names must match the album's name exactly, as `kei list albums` shows it. An album inside a folder in Photos can be named on its own, such as `"Paris"`, or by its full path, such as `"Travel/Paris"`. If a name matches no album in the selected libraries, the sync stops with an error and downloads nothing. If kei knows the album was deleted in iCloud, it warns instead, keeps the copies it saved and syncs everything else.

`all` cannot be combined with album names; use `!name` to leave some out. `none` cannot be combined with anything.

If a real album is called `all` or `none`, or its name starts with `!` or `=`, put `=` in front of it: `albums = ["=all", "=!Drafts"]`. The same applies to smart folders and libraries.

### Smart folders

Smart folders are off by default. To back up some of them into their own folders:

```toml
[filters]
smart_folders = ["Favorites"]
```

kei knows these smart folders: `Favorites`, `Videos`, `Live`, `Panoramas`, `Time-lapse`, `Slo-mo`, `Bursts`, `Screenshots`, `Hidden` and `Recently Deleted`.

| Value | Selects |
|---|---|
| `none` | No smart folder. This is the default. |
| `all` | Every smart folder except Hidden and Recently Deleted. |
| `all-with-sensitive` | Every smart folder, including Hidden and Recently Deleted. |
| a name | That smart folder. |
| `!name` | Every smart folder except this one, Hidden and Recently Deleted. |

### Photos outside albums

With `unfiled = true`, the default, kei also saves photos that are in no selected album or smart folder, into the date folders. With the default `albums = ["all"]`, that is every photo outside an album. With named albums, it is the rest of the library.

To back up only some albums and nothing else:

```toml
[filters]
albums = ["Vacation", "Family"]
unfiled = false
```

### Leave out photos, videos or Live Photo parts

```toml
[filters]
exclude = ["videos"]
```

`[filters].exclude` takes any of these:

| Value | Leaves out |
|---|---|
| `photos` | Ordinary photos. Live Photo stills are still saved. |
| `videos` | Ordinary videos. Live Photo videos are still saved. |
| `live-photo-stills` | The still image of each Live Photo. |
| `live-photo-videos` | The video of each Live Photo. |

When kei cannot tell whether an item is a photo or a video, `exclude` does not leave it out.

An empty list saves everything. Leave at least one out of the list; kei refuses a list that excludes all four.

### Date limits

```toml
[filters]
skip_created_before = "2024-01-01"
skip_created_after = "2024-12-31"
```

This keeps photos and videos taken from 1 January to 31 December 2024; both dates are included. A date such as `2024-01-01` is compared with the day the photo was taken, in the time zone where it was taken. A date and time such as `2024-01-01T14:30:00` is compared in the time zone of the computer running kei. Photos iCloud sends without a capture date are always kept.

To limit one run, use `--skip-created-before` and `--skip-created-after` on `kei sync`. They override the config for that run. Relative dates such as `30d` are no longer accepted.

Changing date limits, albums or libraries changes which photos kei saves from now on. It does not move or delete files already saved. A photo that is no longer selected keeps its local copy.

## Folder layout

kei places each copy with one of three templates:

| Copy | Setting | Default | Example path |
|---|---|---|---|
| In a selected album | `folder_structure_albums` | `{album}` | `Vacation 2024/IMG_1234.HEIC` |
| In a selected smart folder | `folder_structure_smart_folders` | `{smart-folder}` | `Favorites/IMG_1234.HEIC` |
| In neither | `folder_structure` | `%Y/%m/%d` | `2024/03/15/IMG_1234.HEIC` |

Paths are inside `[download].directory`. An album inside a folder in Photos gets nested folders, such as `Travel/Paris/`.

### Templates

A template is a path with `/` between folders. It can use:

- Date codes, such as `%Y` (year), `%m` (month), `%d` (day) or `%B` (month name). The icloudpd form `{:%Y/%m/%d}` also works when it is the whole setting; inside a longer template, such as `Photos/{:%Y/%m}`, it is not read, so write `Photos/%Y/%m` instead. See [Date codes](#date-codes) for the full list.
- `{album}` in `folder_structure_albums` only, and `{smart-folder}` in `folder_structure_smart_folders` only.
- `{library}` in any of the three.
- Plain text, such as `Photos/%Y`.

Rules kei checks before it starts:

- `{library}` must be the first folder.
- `{album}` or `{smart-folder}` must be the first folder, or the second right after `{library}`.
- `{album}` and `{smart-folder}` cannot be used in `folder_structure`.

| Template | Accepted |
|---|---|
| `{album}/%Y/%m` | yes |
| `{library}/{album}` | yes |
| `Albums/{album}` | no: `{album}` must come first |
| `%Y/{album}` | no |

Keep `{album}` in `folder_structure_albums` so each album gets its own folder.

### Date codes

Templates can use these codes:

| Code | Gives | Example |
|---|---|---|
| `%Y` | Year | `2024` |
| `%y` | Year, two digits | `24` |
| `%C` | Century | `20` |
| `%G`, `%g` | ISO week-based year, full and two digits | `2024`, `24` |
| `%q` | Quarter | `1` |
| `%m` | Month | `03` |
| `%b` or `%h`, `%B` | Month name, short and full | `Mar`, `March` |
| `%d` | Day of the month | `05` |
| `%e` | Day of the month, padded with a space | ` 5` |
| `%j` | Day of the year | `065` |
| `%a`, `%A` | Weekday name, short and full | `Tue`, `Tuesday` |
| `%u`, `%w` | Weekday number, Monday = 1 and Sunday = 0 | `2`, `2` |
| `%U`, `%W`, `%V` | Week of the year: from Sunday, from Monday, ISO | `09`, `10`, `10` |
| `%H`, `%k` | Hour, 00-23, and padded with a space | `14`, `14` |
| `%I`, `%l` | Hour, 01-12, and padded with a space | `02`, ` 2` |
| `%M`, `%S` | Minute, second | `30`, `05` |
| `%p`, `%P` | AM or PM, upper and lower case | `PM`, `pm` |
| `%F`, `%D` | `%Y-%m-%d`, `%m/%d/%y` | `2024-03-05`, `03/05/24` |
| `%R`, `%T`, `%X` | `%H:%M`, `%H:%M:%S`, `%H:%M:%S` | `14:30`, `14:30:05` |
| `%%` | `%` | |

Add `-` to a number code to drop its padding (`%-m` gives `3`), `_` to pad with spaces, or `0` to pad with zeros.

kei refuses any other code before it starts, because it would name folders differently from earlier versions. The error names the code. These four have a replacement that names folders the same way:

| Instead of | Write |
|---|---|
| `%x` | `%m/%d/%y` |
| `%c` | `%a %b %e %H:%M:%S %Y` |
| `%v` | `%e-%b-%Y` |
| `%r` | `%I:%M:%S %p` |

`folder_structure = "none"` puts photos outside albums straight in the download folder.

### Which date picks the folder

Date codes use the time the photo was taken, in the time zone where it was taken, when iCloud gives that time zone. Otherwise kei uses the time zone of the computer or container it runs on. A photo iCloud sends without a capture date goes to an `unknown-date` folder in place of its date folders, such as `unknown-date/` or `Vacation/unknown-date/`.

### Album and folder names

Album and smart-folder names are cleaned before they become folder names. Characters that are not allowed in file names, such as `/ \ : * ? " < > |`, become `_`. Leading and trailing dots and spaces are removed, and `..` becomes `_`. On Windows, reserved names such as `CON` get a `_` in front.

Two albums never share a folder. The second album with the same name gets ` (1)`, the next ` (2)`, and so on. Once an album has a folder, it keeps it, even if you rename the album in Photos.

### More than one library

With more than one library selected, put `{library}` first so their files stay apart:

```toml
[filters]
libraries = ["all"]

[download]
folder_structure = "{library}/%Y/%m/%d"
folder_structure_albums = "{library}/{album}"
```

`{library}` becomes `PrimarySync` for the personal library, or `SharedSync-` plus the first 8 characters of the library's UUID (such as `SharedSync-A1B2C3D4`) for a Shared Library. You can use either that short name or the full name from `kei list libraries` in `[filters].libraries`.

### Examples

Date folders inside each album:

```toml
[download]
folder_structure_albums = "{album}/%Y/%m"
```

Favorites with dates, no other smart folders:

```toml
[filters]
smart_folders = ["Favorites"]

[download]
folder_structure_smart_folders = "{smart-folder}/%Y"
```

Year and month only, for photos outside albums:

```toml
[download]
folder_structure = "%Y/%m"
```

### Changing the layout later

A new template applies to copies kei plans after the change. Existing files keep their paths, and kei does not move them. Changing `[download].directory` downloads again the copies that are missing from the new folder. If the new folder holds none of them, the sync stops instead; see [A changed download folder](storage.md#a-changed-download-folder). To check paths before downloading, run `kei sync --only-print-filenames`. See [Move the backup or change its layout](backup-maintenance.md#move-the-backup-or-change-its-layout).

## File names

kei starts from the file name iCloud has, such as `IMG_1234.HEIC`, and then:

- Removes non-ASCII characters, unless `keep_unicode_in_filenames = true`.
- Replaces characters that are not allowed in file names with `_`.
- Sets the extension from the file type in capitals, such as `.HEIC`, `.JPG`, `.MOV` or `.DNG`.
- Shortens names longer than 255 bytes, keeping the extension.

Other files of the same photo get a suffix:

| File | Name |
|---|---|
| Current edit | `IMG_1234_edited.JPG`, or the plain name with `edited_as_primary = true` (see [Edited filenames](edited-primary.md)) |
| Second file of a RAW+JPEG pair | `IMG_1234_RAW.DNG` for a RAW file, `IMG_1234_alt.JPG` otherwise |
| Live Photo video, `suffix` policy | `IMG_1234_HEVC.MOV` for a HEIC still, `IMG_1234.MOV` for a JPEG still |
| Live Photo video, `original` policy | `IMG_1234.MOV` |

With `file_match_policy = "name-id7"`, every file name also gets `_` and the first 7 characters of the encoded iCloud photo ID, such as `IMG_1234_AbC12xY.HEIC`, as icloudpd does.

When a name is already taken by another photo, the new copy gets a different one. With the default policy kei first adds the file size, such as `IMG_1234-2048576.HEIC`, then the photo's ID. Live Photo videos, and every file under `name-id7`, go straight to the ID. Two names that differ only by upper and lower case, or by how an accent is encoded, count as the same name on every system. kei never overwrites a file that is already there to take its name.
