<p align="center"><img src="assets/logo.png" alt="kei logo" width="500"></p>
<h1 align="center">kei: back up your iCloud Photos library to your own disk</h1>

<p align="center">
  <a href="https://github.com/rhoopr/kei/actions/workflows/ci.yml?query=branch%3Amain+event%3Apush"><img src="https://img.shields.io/github/actions/workflow/status/rhoopr/kei/ci.yml?branch=main&amp;event=push&amp;label=Main&amp;logo=github" alt="Main CI"></a>
  <a href="https://github.com/rhoopr/kei/actions/workflows/nightly.yml?query=branch%3Amain+event%3Aschedule"><img src="https://img.shields.io/github/actions/workflow/status/rhoopr/kei/nightly.yml?branch=main&amp;event=schedule&amp;label=Nightly&amp;logo=github" alt="Scheduled nightly qualification"></a>
  <a href="https://github.com/rhoopr/kei/releases"><img src="https://img.shields.io/github/v/release/rhoopr/kei?color=blue&label=version" alt="Version"></a>
  <a href="https://github.com/rhoopr/kei/releases"><img src="https://img.shields.io/github/downloads/rhoopr/kei/total?logo=github&label=downloads" alt="Downloads"></a>
  <a href="https://ghcr.io/rhoopr/kei"><img src="https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fgithub.com%2Fipitio%2Fbackage%2Fraw%2Findex%2Frhoopr%2Fkei%2Fkei.json&query=%24.downloads&logo=docker&label=pulls" alt="Pulls"></a>
</p>

kei saves your iCloud photos and videos as ordinary files in a folder you choose, on your computer, a server or a NAS. Run it once, or leave it running to keep the backup up to date.

- **Safe for your photos.** Sync never deletes a file, even when you delete the photo in iCloud, and it never replaces a file you changed.
- **Full quality.** It saves originals, edits, RAW files and both parts of a Live Photo, not previews.
- **Picks up where it left off.** Stop it or lose power, and the next sync carries on. Later syncs download only what is new or changed.
- **Checks its work.** It checks each download before saving it, and `kei verify --checksums` finds files that went missing or were damaged later.
- **Keeps your details, if you want.** It can write dates, places, captions, keywords and albums into the photos or into `.xmp` files beside them.
- **Runs unattended.** Use Docker, systemd, launchd or Task Scheduler, with a health check, Prometheus metrics and alerts when Apple wants a new code.

A first sync of a sample library, once signed in, and part of the folder it makes:

```console
$ kei sync
✓ Authenticated as you@example.com
✓ Listed 1 library
✓ Sync complete: downloaded 1206 files, 1206 saved in total
```

```text
photos/
├── 2024/
│   └── 05/
│       └── 04/
│           ├── IMG_2045.JPG
│           └── IMG_2046.JPG
└── Lisbon 2024/                an album
    ├── IMG_2041.HEIC
    ├── IMG_2042.HEIC
    ├── IMG_2042_edited.JPG     your edit, beside the original
    ├── IMG_2043.HEIC
    └── IMG_2043_HEVC.MOV       the video of a Live Photo
```

`kei status` says whether the backup is complete (shortened here):

```console
$ kei status
Backup record: last sync completed and no copy is recorded as owed, failed or kept from an iCloud update
  Scope: whole library

Backup:
  Saved:            1206
  Owed:             0
  Failed:           0
  Locally modified: 0
```

> [!WARNING]
> kei is pre-release software, and a new minor version can change how it works. Before you update an existing backup, read the [upgrade checklist](docs/upgrade.md) and the [changelog](CHANGELOG.md).

## Before you install

- **Your Apple ID** must get two-factor codes on an iPhone, iPad or Mac. Codes by text message only, and security keys such as a YubiKey, are not supported.
- **Advanced Data Protection (ADP) must be off, and iCloud web access on.** kei reads your photos the way iCloud.com does, which ADP blocks. Turning ADP off removes end-to-end encryption for Photos and other data. Read [Apple's explanation](https://support.apple.com/en-us/108756) and [what kei needs](docs/sign-in.md#account-requirements) before you decide.
- **A folder on a local disk** with room for your whole library. See [Storage support](docs/storage.md) for external drives and network shares.

Already have photos from `icloudpd`? Follow [Migrating from icloudpd](docs/migration-from-icloudpd.md) so kei reuses them instead of downloading them again.

You can run kei directly on your computer or server, or in Docker. Pick whichever suits you.

## Quick start on your computer

**1. Install.** With Homebrew on macOS or Linux:

```sh
brew install rhoopr/kei/kei
```

Or download the file for your system from [Releases](https://github.com/rhoopr/kei/releases), unpack it and put `kei` somewhere on your PATH. [Install](docs/install.md) also covers building from source.

**2. Set up.**

```sh
kei config setup
```

This asks for your Apple ID, where to save photos, how to sort them into folders, and which libraries and albums to back up. It saves a config file at `~/.config/kei/config.toml`, and can save your iCloud password so you don't have to type it again.

**3. Run it.**

```sh
kei sync
```

The first time, kei asks for the six-digit code Apple sends to your devices. It then lists your library and downloads everything. A large library can take hours; see [Performance](docs/performance.md). You can stop it with Ctrl-C at any time.

**4. Keep it up to date.**

```sh
kei service run
```

This syncs once a day until you stop it. To keep it running after you log out or restart, start it from systemd, launchd or Task Scheduler; [Background sync](docs/background-sync.md) has ready-made examples.

## Quick start with Docker

**1. Make the folders and config.**

```sh
mkdir -p kei/config kei/photos
cd kei
```

Save this as `config/config.toml`, with your Apple ID:

```toml
config_version = 2

[auth]
username = "you@example.com"

[download]
directory = "/photos"
```

And this as `compose.yaml`, with your user's IDs from `id -u` and `id -g`:

```yaml
services:
  kei:
    image: ghcr.io/rhoopr/kei:0.31
    restart: unless-stopped
    stop_grace_period: 30s
    environment:
      PUID: "1000"
      PGID: "1000"
    volumes:
      - ./config:/config
      - ./photos:/photos
```

**2. Sign in.** Save your password, then enter the code Apple sends to your devices:

```sh
docker compose run --rm -it kei password set
docker compose run --rm -it kei login
```

**3. Start it.**

```sh
docker compose up -d
```

kei downloads your library, then syncs once a day. The `0.31` tag gets fixes for v0.31 and stays on it when a newer version comes out; change the tag when you are ready to upgrade. [First backup with Docker](docs/docker-first-backup.md) explains each step, how to check progress and what to do when Apple asks for a new code. On a NAS, see [Docker: Synology](docs/docker.md#synology).

## Choose what to back up

With the defaults, kei backs up your personal library. Each album gets its own folder, and photos in no album go into date folders such as `2024/03/15`. A photo in three albums is saved three times. To keep one copy of each photo in the date folders instead, add this to your config before the first sync. Switching later downloads those photos again (see [Albums](docs/configuration.md#albums)):

```toml
[filters]
albums = ["none"]
```

[Configuration](docs/configuration.md) covers Shared Libraries, choosing albums, leaving out videos, folder names and every other setting.

## Your password and privacy

- kei signs in to Apple directly, the way iCloud.com does. It sends your password and photos nowhere else, and it collects no usage data.
- kei saves your password only if you ask it to: in your system's keyring, or in an encrypted file when there is no keyring, as in Docker. The key to that file is in the same folder, so keep the folder private. You can also use a [password file or password manager](docs/sign-in.md#passwords).
- The saved session gives access to your iCloud account. Only your user can read it.
- Apple asks for a new code from time to time. [Sign in](docs/sign-in.md) shows how to send it to a kei running in the background, and [Monitor kei](docs/monitoring.md) how to get an alert.

kei is an independent project. It is not made or endorsed by Apple, and Apple can change iCloud in ways that break it.

## Docs and help

The [documentation index](docs/README.md) lists every guide. Good places to start:

- [Configuration](docs/configuration.md) and [Commands](docs/commands.md): every setting and command.
- [Docker](docs/docker.md) and [Background sync](docs/background-sync.md): run kei unattended.
- [Backup maintenance](docs/backup-maintenance.md): check files, find missing ones and repair a damaged copy.
- [Upgrade an existing backup](docs/upgrade.md): read this before a new version.

For a bug or a confusing result, open an [issue](https://github.com/rhoopr/kei/issues) with your kei version, what you expected and what happened. `kei support-export --output kei-support.json` saves a support file with private details removed; read it before you attach it. See [Support export](docs/support-export.md).

Want to help? Start with [CONTRIBUTING.md](CONTRIBUTING.md). Planned work is in [milestones](https://github.com/rhoopr/kei/milestones).

## License

MIT - see [LICENSE](LICENSE)

## Acknowledgments

kei's iCloud support builds on reverse-engineering from [icloud-photos-downloader](https://github.com/icloud-photos-downloader/icloud_photos_downloader). kei was originally published as `icloudpd-rs` before broadening beyond iCloud Photos.
