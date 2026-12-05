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

kei backs up your iCloud Photos library to a folder you choose, on your computer, a server or a NAS. It saves originals, edits, RAW files and Live Photos as ordinary files, sorted into album and date folders. Run it once, or leave it running to keep the backup up to date.

> [!WARNING]
> kei is pre-release software, and a new minor version can change how it works. Before you update an existing backup, read the [upgrade checklist](docs/upgrade.md) and the [changelog](CHANGELOG.md).

## Before you install

- **Your Apple ID** must get two-factor codes on an iPhone, iPad or Mac. Codes by text message only, and security keys such as a YubiKey, are not supported.
- **Advanced Data Protection (ADP) must be off, and iCloud web access on.** kei reads your photos the way iCloud.com does, which ADP blocks. Turning ADP off removes end-to-end encryption for Photos and other data. Read [Apple's explanation](https://support.apple.com/en-us/108756) and [what kei needs](docs/sign-in.md#account-requirements) before you decide.
- **A folder on a local disk** with room for your whole library. See [Storage support](docs/storage.md) for external drives and network shares.

Already have photos from `icloudpd`? Follow [Migrating from icloudpd](docs/migration-from-icloudpd.md) so kei reuses them instead of downloading them again.

## Install

With Homebrew on macOS or Linux:

```sh
brew install rhoopr/kei/kei
```

Or download the file for your system from [Releases](https://github.com/rhoopr/kei/releases), unpack it and put `kei` somewhere on your PATH. [Install](docs/install.md) also covers building from source.

Using Docker or a NAS? Follow [First backup with Docker](docs/docker-first-backup.md) instead of the steps below.

## Set up

```sh
kei config setup
```

This asks for your Apple ID, where to save photos, how to sort them into folders, and which libraries and albums to back up, then saves a config file at `~/.config/kei/config.toml`. It can also save your iCloud password so you don't have to type it again.

To write the config yourself instead, this is all it needs:

```toml
config_version = 2

[auth]
username = "you@example.com"

[download]
directory = "~/Photos/iCloud"
```

Leave out `config_version` for v0.26 and earlier. [Configuration](docs/configuration.md) explains every setting.

With the defaults, kei backs up your personal library. Each album gets its own folder, and photos in no album go into date folders such as `2024/03/15`. A photo in three albums is saved three times. To keep one copy of each photo in the date folders instead, set `albums = ["none"]` under `[filters]` before your first sync.

## Run it

```sh
kei sync
```

The first time, kei asks for the six-digit code Apple sends to your devices. It then lists your library and downloads everything. A large library can take hours. You can stop it with Ctrl-C at any time: the next `kei sync` carries on where it left off.

Later runs download only what is new or changed. Sync never deletes files, and it never replaces a file you changed.

To see what is saved and what is still to do:

```sh
kei status
```

## Keep it up to date

```sh
kei service run
```

This syncs once a day until you stop it. To sync more often, set `[watch].interval` in your config, in seconds. To keep it running after you log out or restart, start it from systemd, launchd, Task Scheduler or Docker; [Background sync](docs/background-sync.md) has ready-made examples.

Apple asks you to sign in again from time to time. [Sign in](docs/sign-in.md) explains how to send a new code to a service that runs without a terminal, and [Monitor kei](docs/monitoring.md) shows how to get an alert when that happens.

## Get help

- [Commands](docs/commands.md) lists what each command does. `kei <command> --help` shows its options.
- [Backup maintenance](docs/backup-maintenance.md) covers checking files with `kei verify`, finding missing ones and repairing a damaged copy.
- For a bug or a confusing result, open an [issue](https://github.com/rhoopr/kei/issues) with your kei version, what you expected and what happened. `kei support-export --output kei-support.json` saves a support file with private details removed; read it before you attach it. See [Support export](docs/support-export.md).

## Docs

The [documentation index](docs/README.md) lists every guide. The ones most people need:

- [Install](docs/install.md)
- [Sign in](docs/sign-in.md)
- [Configuration](docs/configuration.md)
- [Commands](docs/commands.md)
- [Docker](docs/docker.md)
- [Background sync](docs/background-sync.md)
- [Upgrade an existing backup](docs/upgrade.md)

Want to help? Start with [CONTRIBUTING.md](CONTRIBUTING.md). Planned work is in [milestones](https://github.com/rhoopr/kei/milestones).

## License

MIT - see [LICENSE](LICENSE)

## Acknowledgments

kei's iCloud support builds on reverse-engineering from [icloud-photos-downloader](https://github.com/icloud-photos-downloader/icloud_photos_downloader). kei was originally published as `icloudpd-rs` before broadening beyond iCloud Photos.
