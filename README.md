<p align="center"><img src="assets/logo.png" alt="kei logo" width="500"></p>
<h1 align="center">kei: fast, parallel backups<br>
  for cloud-hosted photos and videos.</h1>

<p align="center">
  <a href="https://github.com/rhoopr/kei/actions/workflows/ci.yml?query=branch%3Amain+event%3Apush"><img src="https://img.shields.io/github/actions/workflow/status/rhoopr/kei/ci.yml?branch=main&amp;event=push&amp;label=Main&amp;logo=github" alt="Main CI"></a>
  <a href="https://github.com/rhoopr/kei/actions/workflows/nightly.yml?query=branch%3Amain+event%3Aschedule"><img src="https://img.shields.io/github/actions/workflow/status/rhoopr/kei/nightly.yml?branch=main&amp;event=schedule&amp;label=Nightly&amp;logo=github" alt="Scheduled nightly qualification"></a><br>
  <a href="https://github.com/rhoopr/kei/blob/main/Cargo.toml"><img src="https://img.shields.io/badge/Rust_MSRV-1.91%2B-dea584?logo=rust" alt="Rust MSRV 1.91+"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/rhoopr/kei?color=8b959e" alt="License: MIT"></a>
  <a href="https://github.com/rhoopr/kei/releases"><img src="https://img.shields.io/github/v/release/rhoopr/kei?color=blue&label=version" alt="Version"></a><br>
  <a href="https://github.com/rhoopr/homebrew-kei"><img src="https://img.shields.io/badge/homebrew-tap-FBB040?logo=homebrew" alt="Homebrew"></a>
  <a href="https://github.com/rhoopr/kei/releases"><img src="https://img.shields.io/github/downloads/rhoopr/kei/total?logo=github&label=downloads" alt="Downloads"></a>
  <a href="https://ghcr.io/rhoopr/kei"><img src="https://img.shields.io/badge/ghcr.io-kei-blue?logo=docker" alt="Docker"></a>
  <a href="https://ghcr.io/rhoopr/kei"><img src="https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fgithub.com%2Fipitio%2Fbackage%2Fraw%2Findex%2Frhoopr%2Fkei%2Fkei.json&query=%24.downloads&logo=docker&label=pulls" alt="Pulls"></a></p>

kei is a command-line tool that backs up iCloud Photos to folders you control. Use it on your computer, a server or in a container on a NAS for a one-time backup or regular automatic syncs. Keep the backup and kei's data directory on a disk of the machine running kei; [storage support](docs/storage.md) covers network shares, external drives and what kei guarantees on each.

It supports large libraries, Shared Libraries, albums, Live Photos, RAW files and edited versions. It can resume interrupted downloads and check existing files before downloading them again.

> [!WARNING]
> kei is pre-release software. Minor versions may contain breaking changes.
> 
> Read the [upgrade checklist for your version](docs/upgrade.md) and [changelog](CHANGELOG.md) before updating.

## Before you install

- Use macOS, Linux or Windows, or run kei in Docker on a supported computer or NAS. Choose a folder on a [supported filesystem](docs/storage.md) that kei can write to, with room for your photos, videos, accompanying files and temporary downloads. For a new backup, start in an empty folder.
- Have your Apple Account password and a trusted Apple device ready for the
  six-digit 2FA code. SMS-only 2FA, app-specific passwords, and accounts with
  registered FIDO/WebAuthn security keys are not supported.
- kei requires iCloud Photos web access and Advanced Data Protection (ADP)
  turned off. Turning off ADP removes end-to-end encryption for Photos and the
  other data categories it protects; Apple then holds the recovery keys under
  standard data protection. Read [Apple's explanation](https://support.apple.com/en-us/108756)
  and [kei authentication requirements](https://github.com/rhoopr/kei/wiki/Authentication)
  before deciding. If you want to keep ADP enabled, stop here: kei cannot back up
  that library. Web access alone does not make ADP compatible.

Already have an `icloudpd` archive? Start with [Migrating from icloudpd](docs/migration-from-icloudpd.md), including the import preview and path checks, before pointing kei at it.

## Choose your installation route

<a id="native-cli"></a>

### Install on your computer

On macOS with Homebrew:

```sh
brew install rhoopr/kei/kei
```

For macOS, Linux or Windows without Homebrew, download the matching file from [Releases](https://github.com/rhoopr/kei/releases), unpack it, and put `kei` in a folder on your PATH so you can run it from a terminal. Check the installed version with `kei --version`. Instructions for building from source and using FreeBSD are in [Install](https://github.com/rhoopr/kei/wiki/Install).

### Docker or NAS

Follow [First backup with Docker](docs/docker-first-backup.md) to set up folders that survive container replacement, save your settings, sign in and try a small backup. Run those commands on the machine running Docker. The commands below assume `kei` is installed directly on your computer.

## Make a small first backup

For a new installation on your computer, run:

```sh
kei config setup
```

Choose an empty destination such as `~/Photos/kei-first-backup`, your main library, and **Manually when needed**. Save a small fixed capture-date range containing photos you recognize. Check the selected albums, file types and destination folders before saving. Answer **no** to the final sync prompt to review the config before starting. On this branch, **no** is the default. In v0.26.0 the default is **yes**. Leaving before the write discards the wizard answers.

If you choose watch mode instead, the setup wizard still runs only once. Later `kei sync` commands can use the repeat interval you saved.

The setup wizard writes `config.toml` under the kei directory described below and offers to save your login details. If it creates an environment file, follow the printed instructions to load it before the next command. Then try a small backup. Replace both example dates below with your own small range; the dates are inclusive and use each photo's capture-local calendar date:

```sh
kei sync --skip-created-before 2025-01-01 --skip-created-after 2025-01-07
kei status
```

Approve the sign-in prompt on your trusted Apple device and enter the six-digit code when asked.

The range limits capture dates, not file count. Album copies, Live Photo videos and additional versions can produce several files per item. A busy date range can still download many files. This is only a sample of your library.

### Check the result

1. Read the sync summary and warnings. Failed or unfinished work still needs attention, even if some files downloaded successfully.
2. Open the destination in your file manager. Look for the recent photos you expected in the album and date folders, and open a photo and video if you selected both. Live Photos normally include a still image and a MOV video.
3. Run `kei status` to check recorded progress. It does not inspect the files. Its `Scope:` line says whether your selection covers the whole library or only part of it, and why. Run `kei verify --checksums` to compare saved files with the SHA-256 kei recorded when it saved them; this does not compare with iCloud. A present file without a baseline has not been checksum-verified. A difference may be an intentional edit.
4. In scripts, check the [exit code](docs/backup-maintenance.md#exit-codes): 0 means the cycle ran and is healthy, even with copies still owed, and 5 means some copies or metadata writes failed, or a library could not be read. `backup` in the [JSON report](docs/backup-maintenance.md#report-and-notifications) says whether the backup is complete.

Photos are saved in the folder set by `[download].directory`. On a fresh install, kei uses `$XDG_CONFIG_HOME/kei` if `XDG_CONFIG_HOME` is an absolute path. Otherwise it uses `~/.config/kei`. If only the legacy `~/.config/kei` directory exists, kei keeps using it. If both directories exist and point to different locations, automatic discovery stops and lists both. Inspect them before moving anything.

`--config` overrides `KEI_CONFIG`; both select the config file only. For saved logins and backup state, `KEI_DATA_DIR` overrides the config's `data_dir`. Without either, kei uses `cookies/` under the discovered kei directory. To run with two separate roots present, select both a config and a state directory explicitly. Keep the state as well as your photos and videos. If you manage custom paths, review those files before removing any of them.

For example, to inspect the legacy config if you used its default state location:

```sh
KEI_DATA_DIR="$HOME/.config/kei/cookies" kei --config "$HOME/.config/kei/config.toml" config show
```

By default, kei downloads available full-resolution originals, current edits and RAW/JPEG renditions, including both Live Photo components. Use `[filters].exclude` to omit ordinary photos, ordinary videos, Live Photo stills or Live Photo videos. Existing configurations need an [explicit rendition-policy migration](docs/rendition-policy-migration.md). See [example.config.toml](example.config.toml).

<a id="expand-the-backup"></a>

## Run your normal backup

Album selectors in `[filters].albums` match provider names before filesystem sanitization. `albums = ["Trips"]` selects every album named `Trips`; `albums = ["Family/Trips"]` selects that qualified album path. Exclusions use the same rules, so `albums = ["all", "!Trips"]` excludes every matching leaf. The `{album}` template token preserves the folder hierarchy, with each path component sanitized separately. Unknown selectors and ambiguous qualified paths fail.

With the default `albums = ["all"]`, a photo gets one copy in each selected album it belongs to, and only photos in no album go to the date folders, so a photo in three albums is saved three times. To keep one copy of each photo in the date folders, set `albums = ["none"]` and keep `unfiled = true` before the first full sync. Album names can still be written into metadata with the `albums` field; see [Metadata output](docs/metadata.md). Changing `albums` on an existing backup leaves the copies already saved where they are and downloads the photos again for the new layout.

Once the small backup looks right, review your saved choices before expanding them. Widen or remove the saved date bounds only when you want to include more dates. `kei sync` without date flags uses the saved bounds, so it can still repeat only the sample. The setup wizard can select all available libraries, including Shared Libraries. Check albums, smart folders, photos outside albums and component exclusions before treating the result as a full backup.

As an alternative to the wizard, a minimal config for this development branch is below. Released v0.26 builds use the [v0.26 instructions](https://github.com/rhoopr/kei/blob/v0.26.0/README.md) and do not accept `config_version`.

```toml
config_version = 2

[auth]
username = "you@example.com"

[download]
directory = "~/Photos/iCloud"
```

This has no date limit: it selects your primary library, all its regular albums, and photos and videos outside those albums. Save your chosen date bounds if you still want only a sample. To limit one run, use `kei sync --skip-created-before 2025-01-01 --skip-created-after 2025-01-07`, replacing both example dates with your own range. Both dates are inclusive.

Sync and service mode no longer accept `--recent`, `--recent-scope`, or `[filters].recent` / `recent_scope`. Remove both saved keys and any old flags. To keep sync bounded, choose fixed `skip_created_before` / `skip_created_after` dates instead; relative values such as `30d` are also rejected. These errors explain the supported replacement and stop before authentication or state/media changes, even when a CLI value would override a retired saved setting. Kei does not rewrite your config or silently expand the selection. `import-existing` no longer accepts `--recent` either: it checks the whole selected library, and import does not gain date filtering.

For a daily unattended run, add this table to your existing config:

```toml
[watch]
interval = 86400
```

`kei service run` keeps syncing on that schedule until it is stopped. To run it in the background, start it from systemd, launchd or Task Scheduler; [Background sync](docs/background-sync.md) has examples, and steps to remove a service that `kei install` set up before v0.30. Follow [Authentication](https://github.com/rhoopr/kei/wiki/Authentication) for saved login details and what to do when Apple asks you to sign in again. Docker users should finish the [container guide](docs/docker-first-backup.md#run-unattended).

<a id="get-help-or-maintain-a-backup"></a>

## Get help

If a sync fails, check that kei can write to the destination, that there is enough free space, and that you selected the library and albums you intended. Check the [sign-in requirements](https://github.com/rhoopr/kei/wiki/Authentication) too. The [Status](https://github.com/rhoopr/kei/wiki/Status) and [Doctor](https://github.com/rhoopr/kei/wiki/Doctor) guides explain how to check your setup.

For a bug or confusing result, open an [issue](https://github.com/rhoopr/kei/issues) with your kei version, what you expected and what happened. When available, run `kei support-export --output kei-support.json` with the same configuration and data directory. It collects details already saved by kei without another sync and uploads nothing automatically. Review the file before attaching it. You can still report a problem if you're using an older version or the export is incomplete. See [Support export](docs/support-export.md) for details and Docker instructions.

Some repair commands change kei's saved state or replace files. Read [Backup maintenance](docs/backup-maintenance.md) first. Don't delete state or conflicting files just to clear a warning. Sync never deletes files, and it replaces a file only while the file still holds the bytes kei recorded for it.

v0.30 replaces the sync engine. The first sync carries over the copies your previous state recorded and lists every library from the start; see [Upgrade and compatibility](docs/upgrade.md). Legacy coverage certificates, trust declarations and the hardlink waiver no longer apply; see [retired maintenance](docs/backup-maintenance.md#retired-maintenance).

## What kei gives you

- Downloads several files at once, resumes interrupted transfers, and checks downloaded data before marking a file complete.
- Saves ordinary photo and video files without needing an Apple Photos library, arranged by album and date as you choose.
- Supports Shared Libraries, Live Photos, current edits and available RAW/JPEG renditions.
- Runs once or on a schedule, in Docker or under systemd, launchd or Task Scheduler on Linux, macOS or Windows.
- Provides progress reports, troubleshooting tools, file lists, backup checks, repair commands and import of existing files.

Kei automatically saves photo information in its own database. `[metadata].embed` and `[metadata].sidecar` list the fields written into media files and `.xmp` sidecars. Setup lists the standard embedded fields; empty lists and runs without a config write nothing. A config from before v0.30 that still uses the old metadata switches is refused with the lists that replace them. See [Metadata output](docs/metadata.md) for supported formats, update permissions and timestamp repair.

## Docs

- [Install](https://github.com/rhoopr/kei/wiki/Install)
- [Upgrade and compatibility](docs/upgrade.md)
- [Account state migration](docs/account-state-migration.md)
- [Backup maintenance](docs/backup-maintenance.md)
- [Metadata output](docs/metadata.md)
- [Choose which rendition gets the original filename](docs/edited-primary.md)
- [Configuration](https://github.com/rhoopr/kei/wiki/Configuration)
- [Docker](https://github.com/rhoopr/kei/wiki/Docker)
- [Background sync](docs/background-sync.md)
- [Commands](https://github.com/rhoopr/kei/wiki/Home#commands)
- [Credentials](https://github.com/rhoopr/kei/wiki/Credentials)
- [Status](https://github.com/rhoopr/kei/wiki/Status)
- [Doctor](https://github.com/rhoopr/kei/wiki/Doctor)
- [Manifest export](https://github.com/rhoopr/kei/wiki/Manifest)
- [Product charter](docs/product-charter.md)
- [Planned work](https://github.com/rhoopr/kei/milestones)

Report bugs or confusing behavior in [Issues](https://github.com/rhoopr/kei/issues).

## License

MIT - see [LICENSE](LICENSE)

## Acknowledgments

kei's iCloud support builds on reverse-engineering from [icloud-photos-downloader](https://github.com/icloud-photos-downloader/icloud_photos_downloader). kei was originally published as `icloudpd-rs` before broadening beyond iCloud Photos.
