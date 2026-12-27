# Install kei

kei is a single program, `kei`. Choose one way to install it:

| Route | Platforms | Updates |
|---|---|---|
| [Homebrew](#homebrew) | macOS, Linux (x86_64 and ARM64) | `brew upgrade kei` |
| [Release archive](#release-archives) | macOS, Linux, Windows | Download the new archive |
| [Docker image](#docker-image) | Docker on Linux x86_64 or ARM64, including most NAS models | Pull a new tag |
| [Build from source](#build-from-source) | Other platforms, such as FreeBSD | Build the new tag |

The [README](../README.md#before-you-install) lists what your Apple ID and download folder need before you start.

## Which version you get

kei is pre-release software, and minor versions can contain breaking changes. Read the [upgrade checklist](upgrade.md) and the [changelog](../CHANGELOG.md) before you move an existing backup to a new version.

Release candidates and betas, such as `0.30.0-rc.1`, appear on the [Releases page](https://github.com/rhoopr/kei/releases) marked as pre-release, and as a Docker image with that exact tag. Homebrew, the Docker `latest` tag and the `X.Y` tag only move to stable releases. The `main` branch can be ahead of every release.

## Homebrew

```sh
brew install rhoopr/kei/kei
```

This uses the [rhoopr/homebrew-kei](https://github.com/rhoopr/homebrew-kei) tap. It installs the same files as the macOS and Linux release archives. To update later, run `brew upgrade kei`.

If you run kei from systemd, launchd or another scheduler, use Homebrew's stable path to the binary, not the versioned path under `Cellar`; see [Background sync](background-sync.md#paths-and-credentials).

## Release archives

Each release on the [Releases page](https://github.com/rhoopr/kei/releases) has these files:

| File | For |
|---|---|
| `kei-macos-aarch64.tar.gz` | Mac with Apple silicon |
| `kei-macos-x86_64.tar.gz` | Mac with an Intel processor |
| `kei-linux-x86_64.tar.gz` | Linux on x86_64 |
| `kei-linux-aarch64.tar.gz` | Linux on ARM64 |
| `kei-windows-x86_64.zip` | Windows on x86_64 |
| `SHA256SUMS.txt` | Checksums of the archives above |

Each archive holds only the `kei` program (`kei.exe` on Windows).

1. Download the archive for your system and `SHA256SUMS.txt` from the same release.
2. Check the archive against its line in `SHA256SUMS.txt`. Run `shasum -a 256 kei-macos-aarch64.tar.gz` on macOS, `sha256sum kei-linux-x86_64.tar.gz` on Linux, or `Get-FileHash kei-windows-x86_64.zip -Algorithm SHA256` in PowerShell. The two values must match. If they don't, delete the download and try again.
3. Unpack the archive and move `kei` to a folder on your PATH, such as `/usr/local/bin` or `~/.local/bin`. On Windows, choose a folder and add it to your user PATH, then open a new terminal.

Releases from v0.30.0-beta.3 on also carry a GitHub build attestation. With the [GitHub CLI](https://cli.github.com/), `gh attestation verify kei-linux-x86_64.tar.gz --repo rhoopr/kei` checks that the archive was built by kei's release workflow.

The macOS programs are not signed by Apple. If you downloaded the archive in a browser and macOS says kei "cannot be opened because the developer cannot be verified", remove the download mark once:

```sh
xattr -d com.apple.quarantine /usr/local/bin/kei
```

Use the path where you put `kei`. Homebrew installs don't need this.

The Linux programs need glibc 2.35 or newer: Ubuntu 22.04, Debian 12, a current Fedora, or later. `ldd --version` shows your version. On an older system, such as Debian 11, kei stops with `GLIBC_2.xx not found`. They also need the D-Bus library, which a minimal server may not have. If kei says `libdbus-1.so.3` is missing, install `libdbus-1-3` on Debian or Ubuntu, or `dbus-libs` on Fedora.

They don't run on Alpine or other musl-based systems. There, and on older systems, use the [Docker image](#docker-image) or [build from source](#build-from-source).

## Docker image

```sh
docker pull ghcr.io/rhoopr/kei:0.31
```

The image is published for `linux/amd64` and `linux/arm64`. There is no 32-bit ARM image. [Docker](docker.md) explains tags, folders, permissions and settings, and [First backup with Docker](docker-first-backup.md) walks through a first backup.

## Build from source

You need:

- Rust 1.94 or newer.
- A C and C++ compiler. The default build compiles Adobe's XMP Toolkit from source. On Debian or Ubuntu, install `build-essential`. On macOS, install the Xcode Command Line Tools. On Windows, install the Visual Studio Build Tools with the C++ workload.
- On Linux, `pkg-config` and the D-Bus development files, used to reach the system keyring. On Debian or Ubuntu: `sudo apt-get install build-essential pkg-config libdbus-1-dev`.
- Network access to crates.io and github.com while Cargo downloads dependencies.

Build a release tag, not `main`, unless you want unreleased changes:

```sh
git clone https://github.com/rhoopr/kei.git
cd kei
git checkout v0.31.0
cargo build --locked --release
```

Replace `v0.31.0` with the release you want. The program is `target/release/kei` (`kei.exe` on Windows). To copy it to Cargo's bin folder (`~/.cargo/bin`) instead, run `cargo install --locked --path .`.

Don't add `--all-features`. It turns on test-only code that must never be in a build you use. Release archives and the Docker image use the default features.

### Build without XMP support

The `xmp` feature is on by default. Where Adobe's XMP Toolkit doesn't compile, build without it:

```sh
cargo build --locked --release --no-default-features
```

That build can't write XMP sidecars or XMP into photos and videos, including HEIC files. It still writes EXIF dates, GPS, captions, ratings and orientation into JPEG and TIFF files. Everything else works the same. [Metadata output](metadata.md) lists what each build can write.

### FreeBSD

The XMP Toolkit doesn't build on FreeBSD ([#256](https://github.com/rhoopr/kei/issues/256)), so build without it:

```sh
pkg install dbus
cargo build --locked --release --no-default-features
```

kei uses the Secret Service keyring on FreeBSD when a keyring service such as GNOME Keyring or KWallet is running. Otherwise it saves the password in an encrypted file; see [Sign in](sign-in.md#where-kei-keeps-a-saved-password). kei's automated tests don't run on FreeBSD.

### Other targets

The release workflow builds these Rust targets: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`, `aarch64-apple-darwin` and `x86_64-pc-windows-msvc`. To build for another target, add it with `rustup target add <target>` and run `cargo build --locked --release --target <target>`. Builds for other targets are not tested.

## Check the install

```sh
kei --version
kei --help
```

`kei --version` prints the version, such as `kei 0.31.0`. For Docker, run `docker run --rm ghcr.io/rhoopr/kei:0.31 --version`, using the tag you pulled.

## Next steps

- New backup on your computer: [Quick start on your computer](../README.md#quick-start-on-your-computer).
- New backup in Docker or on a NAS: [First backup with Docker](docker-first-backup.md).
- Existing icloudpd archive: [Migrating from icloudpd](migration-from-icloudpd.md).
- Existing kei backup on an older version: [Upgrade checklist](upgrade.md).
- Sign-in, two-factor codes and saved passwords: [Sign in](sign-in.md).
- Run kei on a schedule: [Background sync](background-sync.md).

To remove kei, stop any service that runs it, then run `brew uninstall kei` or delete the `kei` program. Your config, saved session and backup state stay where they are; [Remove kei's files](background-sync.md#remove-keis-files) explains how to delete them.
