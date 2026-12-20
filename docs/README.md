# kei documentation

These guides describe the current code on `main`. For the release you have installed, open the same file at its tag, for example `https://github.com/rhoopr/kei/blob/v0.30.0/docs/configuration.md`, or run `kei <command> --help`. Releases before v0.30.0 kept most guides in the GitHub wiki, which is closed; for those, read the README at the release's tag and `kei <command> --help`.

## Get started

- [Install](install.md): Homebrew, release downloads, Docker image or building from source.
- [First backup with Docker](docker-first-backup.md): set up kei with Docker Compose, step by step.
- [Sign in](sign-in.md): Apple ID, two-factor codes, saved sessions and where kei gets your password.
- [Configuration](configuration.md): the config file, every setting, what to back up and how folders are named.

## Run it every day

- [Background sync](background-sync.md): keep kei running under systemd, launchd, Task Scheduler or Docker.
- [Docker](docker.md): image tags, folders, user IDs, health check and Synology.
- [Monitor kei](monitoring.md): health check, Prometheus metrics, the JSON report and notification scripts.
- [Commands](commands.md): every command, its main options and what it changes.
- [How a sync works](how-sync-works.md): what one cycle does, how kei checks a download and when it retries.
- [Performance](performance.md): how long a sync takes, and how to measure kei's own overhead.

## Look after the backup

- [Backup maintenance](backup-maintenance.md): check files, find missing ones, repair a damaged copy, read exit codes.
- [Manifest export](manifest.md): list every file kei tracks, as JSON or CSV.
- [Metadata output](metadata.md): write dates, places and captions into files or `.xmp` sidecars.
- [Edited photos](edited-primary.md): which version gets the original filename.
- [Storage support](storage.md): which disks, filesystems and network shares kei supports.
- [Support export](support-export.md): collect a support file for a bug report.

## Upgrade or move to kei

- [Upgrade an existing backup](upgrade.md): what to do before running a new version, and what the first sync does.
- [Migrating from icloudpd](migration-from-icloudpd.md): reuse a photo archive from the Python downloader.
- [Account-bound state](account-state-migration.md): use a state database from kei v0.24 or older.
- [Removed settings](removed-settings.md): flags, environment variables and config keys that kei no longer accepts, and what replaced them.

## Contributing

Design notes, CI and review process are in [docs/dev](dev/README.md). Start with [CONTRIBUTING.md](../CONTRIBUTING.md).

Report a bug or a confusing result in [Issues](https://github.com/rhoopr/kei/issues).
