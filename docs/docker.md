# Docker

kei's image is `ghcr.io/rhoopr/kei`, for `linux/amd64` and `linux/arm64`. It is based on Debian (`bookworm-slim`) and includes `bash` and `curl` for notification scripts.

For a new backup, follow [First backup with Docker](docker-first-backup.md). It sets up the folders, signs in and starts the backup. This page is the reference for the image: tags, folders, permissions, settings, two-factor codes, health checks, upgrades and Synology.

By default the container runs:

```sh
kei service run --config /config/config.toml
```

That syncs, waits for `[watch].interval`, and syncs again until the container stops. Without an interval it syncs once a day. [Background sync](background-sync.md#docker-compose) covers running it with Compose.

## Image tags

| Tag | Example | What it is |
|---|---|---|
| `latest` | `latest` | The newest stable release |
| `X.Y` | `0.30` | The newest stable release in that minor version |
| `X.Y.Z` | `0.30.0` | One release, including release candidates such as `0.30.0-rc.1` |
| `X.Y.Z-amd64`, `X.Y.Z-arm64` | `0.30.0-arm64` | One release for one processor type |
| `main` | `main` | The current `main` branch, not released |
| Short commit ID | `481c8e5` | One build of the `main` branch |

Release candidates and betas only get their exact tag. `latest` and `X.Y` don't move to them. `main` and commit images are built from unreleased code without the release checks.

Use an `X.Y` tag such as `0.30` in your Compose file. It gets the fixes for that minor version and moves to the next one only when you change it. Minor versions can contain breaking changes; see [Upgrade the image](#upgrade-the-image). Pin an exact `X.Y.Z` tag if no update should happen until you change it. Avoid `latest` for a backup that runs unattended: the next pull after a new minor version can stop the backup until you update the config.

To build an image from a source checkout instead, run `docker build -t kei:local .` in the checkout and use `image: kei:local`.

## Folders

| Path in the container | What it holds |
|---|---|
| `/config` | `config.toml`, the saved session, the saved password, the backup state database, `health.json` and the account lock |
| `/photos` | Your photos and videos, when `[download].directory = "/photos"` |

Mount both from folders on the Docker host's own disks, and keep them when you replace the container. Losing `/config` loses the backup state and the saved session. A folder on a network share, or a folder shared from a Mac or Windows host into Docker Desktop, is not supported for `/config`; see [Storage support](storage.md).

The image sets `KEI_DATA_DIR=/config`, so the saved session, password and state go to `/config` and not into a `cookies/` folder. Treat `/config` as private: the saved session gives access to your iCloud account, and the saved password can be decrypted by anyone who can read the folder.

kei finds `/config/config.toml` on its own when no other config exists, so `--config /config/config.toml` is optional in the examples on this page.

## Run as your user (PUID and PGID)

Without `PUID` and `PGID`, kei runs as root and leaves files owned by root. On a NAS or shared storage, set both to the numeric IDs of the host user who should own the files. `id <user>` on the host shows them.

```yaml
services:
  kei:
    environment:
      PUID: "1000"
      PGID: "1000"
```

With both set, the container does this each time it starts a kei command:

1. Changes the owner of every file and folder under `/config` and `/photos` that isn't already owned by `PUID:PGID`. It doesn't follow links out of these folders. On a large library this scan takes a while, because it checks every file. If a folder is read-only, it logs a warning and carries on.
2. Runs kei as `PUID:PGID`.

To leave `/photos` ownership alone, set `KEI_CHOWN_PHOTOS: "0"` and make sure the `PUID` user can write there yourself. `/config` is still changed. `kei support-export` skips both folders.

The container stops with an error if only one of `PUID` and `PGID` is set, if either isn't a number, or if `KEI_CHOWN_PHOTOS` is not `0` or `1`.

Review these effects before you mount an existing archive: the first start can change the owner of every file in it.

## Environment variables

Put settings in `/config/config.toml`. Use environment variables for the container itself and for secrets.

kei uses the container's time zone to date photos that iCloud sends without one, and for date filters that include a time. The image has no time zone database, so a zone name such as `TZ=Europe/Paris` is ignored and kei uses UTC. To use local time, set `TZ` to a rule instead, such as `TZ=CET-1CEST,M3.5.0,M10.5.0/3` for Central European time.

| Variable | Read by | What it does |
|---|---|---|
| `PUID`, `PGID` | Container startup | Run kei as this user and group; see [above](#run-as-your-user-puid-and-pgid) |
| `KEI_CHOWN_PHOTOS` | Container startup | `0` leaves `/photos` ownership alone. Default `1` |
| `KEI_HEALTHCHECK_PORT` | Health check | Port the health check calls. Default `9090`. Set it when you change `[server].port` |
| `KEI_DATA_DIR` | kei | Set to `/config` by the image. Leave it |
| `MALLOC_ARENA_MAX` | kei | Set to `2` by the image to keep memory use down in long runs. Leave it |
| `KEI_CONFIG` | kei | Path of the config file, if not `/config/config.toml` |
| `KEI_LOG_LEVEL` | kei | `debug`, `info`, `warn` or `error` |
| `ICLOUD_USERNAME` | kei | Apple ID, instead of `[auth].username` |
| `KEI_PASSWORD_FILE` | kei | Read the password from this file, such as a Docker secret |
| `KEI_PASSWORD_COMMAND` | kei | Run this command to get the password |

Don't put your password in `ICLOUD_PASSWORD`. kei still reads it, but anyone who can run `docker inspect` on the host can read it; see [Passwords](#passwords).

Settings from before v0.20, such as `KEI_DOWNLOAD_DIR` or `KEI_WATCH_WITH_INTERVAL`, are no longer read. If one of them is set and `/config/config.toml` doesn't exist, the container stops before syncing and says to move the settings into the config file. See [Removed settings](removed-settings.md).

## Run kei commands

Use `docker compose run` for one-off commands such as `sync`, `import-existing` or `password set`. It starts a new container with the same folders and settings, and the startup steps above set the right user.

```sh
docker compose stop kei
docker compose run --rm -it kei sync --config /config/config.toml
docker compose up -d
```

Stop the service first. kei allows one process per Apple ID at a time. `login` and `list` wait about 15 seconds for the lock, and other commands stop at once. Between syncs the service lets go of the lock, so a command you run then may work, but the service stops when it next wakes and finds the lock taken. See [Background sync](background-sync.md#who-does-what). Command names such as `sync`, `status` or `password` can follow the service name directly; the container adds `kei` in front.

To run a quick command in the running container, use `docker compose exec` with `--user` set to the `PUID:PGID` numbers, or `0:0` if you didn't set them:

```sh
docker compose exec --user 1000:1000 kei kei status --config /config/config.toml
```

`exec` skips the container's startup steps, so without `--user` it runs as root. Files kei writes then belong to root, and a kei running as `PUID` can't read them. Use the numbers from your Compose file, not the IDs of your SSH user.

For `docker run`, pass the command after the image name:

```sh
docker run --rm -it -v "$PWD/config:/config" -v /path/to/photos:/photos ghcr.io/rhoopr/kei:0.30 status
```

## Passwords

Choose one of these. [Sign in: passwords](sign-in.md#passwords) explains each.

**Saved password.** Run once, before starting the service:

```sh
docker compose run --rm -it kei password set --config /config/config.toml
```

There is no keyring in the container, so kei saves the password in an encrypted file under `/config`. The key is in the same folder. That's fine for a container on a host only you control. On shared infrastructure, use a Docker secret instead.

**Docker secret.**

```yaml
services:
  kei:
    secrets:
      - icloud_password
    environment:
      KEI_PASSWORD_FILE: /run/secrets/icloud_password

secrets:
  icloud_password:
    file: ./icloud_password.txt
```

Put only the password in `icloud_password.txt`. The `PUID` user must be able to read it. You can set `[auth].password_file = "/run/secrets/icloud_password"` in the config instead of `KEI_PASSWORD_FILE`.

**Password command.** Set `[auth].password_command`. The command runs inside the container, so the image must have it. The kei image has `curl` and `bash`, but no password manager tools.

## Sign in

Sign in once before you start the service:

```sh
docker compose run --rm -it kei login --config /config/config.toml
```

Enter the two-factor code from your Apple device. The session is saved in `/config`. [Sign in](sign-in.md) covers account requirements and what to do when sign-in fails.

## Two-factor codes

When Apple asks for a new code later, the running service logs the steps, runs your notification script with `KEI_EVENT=2fa_required` and waits for the code. Until it arrives, the container's health check fails, so `docker compose ps` shows it as unhealthy after the health check's start period. From the Compose folder on the host:

```sh
docker compose exec --user 1000:1000 kei kei login get-code --config /config/config.toml
docker compose exec --user 1000:1000 kei kei login submit-code 123456 --config /config/config.toml
```

Replace `1000:1000` with your `PUID:PGID` (or `0:0` without them) and `123456` with the code from your device. To keep the code out of the container's process list, add `-T` and send it on standard input: `echo 123456 | docker compose exec -T --user 1000:1000 kei kei login submit-code --config /config/config.toml`. The service carries on with the new session.

`get-code` may need your password, so the container needs a saved password or a password file. With `docker run` or a container named `kei`, use `docker exec --user 1000:1000 kei kei login ...` instead.

## Health check and ports

The image has a health check. Every 60 seconds it calls `http://localhost:9090/healthz` inside the container. It allows 15 minutes after start before failures count, and marks the container unhealthy after three failures in a row. `docker compose ps` shows the result.

`/healthz` reports a problem when the last cycle had one, or when the last good cycle is too old. It also serves `/metrics` for Prometheus. The server only runs under `kei service run`, or `kei sync` with `[watch].interval`. [Monitoring](monitoring.md) explains both.

The server listens on `[server].bind` and `[server].port`, `0.0.0.0` and `9090` by default. If you change the port, set `KEI_HEALTHCHECK_PORT` to the same number, or the health check fails.

You don't need to publish the port for the health check. Publish it only to reach `/metrics` or `/healthz` from outside the container:

```yaml
services:
  kei:
    ports:
      - "9090:9090"
```

## Notifications and reports

Put the notification script in the config folder and point kei at it:

```toml
[notifications]
script = "/config/notify.sh"

[report]
json = "/config/sync_report.json"
```

Make the script executable and readable by the `PUID` user. [Report and notifications](backup-maintenance.md#report-and-notifications) lists the events and variables the script receives and what the report contains.

## Upgrade the image

1. Read the [upgrade checklist](upgrade.md) and the [changelog](../CHANGELOG.md) for every version you skip.
2. Stop the service: `docker compose stop kei`.
3. Back up `/config` and your photos, and note the image tag you are leaving, so you can go back. A newer kei may update the backup state in `/config` so that an older kei refuses to open it, with `The state database was written by a newer kei`. Going back then means restoring this copy of `/config` along with the old tag; see [Going back to an older kei](upgrade.md#going-back-to-an-older-kei).
4. Change the tag in your Compose file, then run `docker compose pull`.
5. Check the config with `docker compose run --rm kei config show --config /config/config.toml`. For v0.30, also run a dry run as the checklist describes.
6. Start the service: `docker compose up -d`, then follow `docker compose logs -f kei` through the first cycle.

## Synology

kei runs in Container Manager on Synology DSM 7.2 or later. Only NAS models with an x86_64 or ARM64 processor can run the image; there is no image for 32-bit ARM. Check your model's processor in Synology's specifications.

The kei folders are ordinary Docker folders on the NAS's own volumes, which kei supports. kei's support for Synology is not tested on a real NAS.

### Choose the folders

Create a folder for kei's config, such as `/volume1/docker/kei/config`, and choose where the photos go:

| Photos folder | Result |
|---|---|
| `/volume1/homes/<user>/Photos/kei` | Shows in that user's Personal Space in Synology Photos |
| `/volume1/photo/kei` | Shows in the Shared Space in Synology Photos |
| `/volume1/docker/kei/photos` | Not shown in Synology Photos |

Replace `<user>` with your DSM user name. For a new backup, start with an empty folder.

### Find your user and group IDs

Connect to the NAS over SSH and run `id <user>` for the DSM user who should own the photos. The output looks like `uid=1026(<user>) gid=100(users)`. Use these numbers as `PUID` and `PGID`. `1026` and `100` are common on DSM, but check yours.

Without `PUID` and `PGID`, kei writes the photos as root, and Synology Photos may not show them to your user.

### Set up and sign in

Put `compose.yaml` in `/volume1/docker/kei`, next to the `config` folder:

```yaml
services:
  kei:
    image: ghcr.io/rhoopr/kei:0.30
    container_name: kei
    restart: unless-stopped
    stop_grace_period: 30s
    environment:
      PUID: "1026"
      PGID: "100"
    volumes:
      - /volume1/docker/kei/config:/config
      - /volume1/homes/your-user/Photos/kei:/photos
```

Replace the IDs, tag and photos folder with yours. Then follow [First backup with Docker](docker-first-backup.md#set-up-the-folders) from the config file onwards, running each `docker compose` command over SSH in `/volume1/docker/kei`. If Docker reports a permission error, put `sudo` in front of the command.

Save the password and sign in before you start the service. Then start it with `docker compose up -d`, or create a Container Manager project from the same folder and start it there.

### Synology Photos

Synology Photos usually finds new files on its own. kei has finished with a file when it appears under its final name, but Synology Photos may need a while to index it. If new photos don't show up, check that the folder is in a space Synology Photos indexes and that your user can read the files.

[`scripts/notify-synology-photos.sh`](../scripts/notify-synology-photos.sh) is an example notification script. It sends a DSM notification when a cycle downloaded new files. To use it:

1. Copy it to `/volume1/docker/kei/config/notify.sh` and make it executable.
2. Add `[notifications].script = "/config/notify.sh"` to the config.
3. Add `SYNOLOGY_URL`, `SYNOLOGY_USERNAME` and `SYNOLOGY_PASSWORD` to the container's environment. Use a DSM account that can do little else, because its password is visible in `docker inspect`.

The script ignores other events. Copy and change it if you also want an alert for `2fa_required`.

### Troubleshooting on Synology

**Permission denied writing to `/photos`.** `PUID` and `PGID` don't match the owner of the photos folder. Run `ls -ln` on the folder over SSH to see the owner's numbers, correct the Compose file, then run `docker compose up -d` to recreate the container.

**The container keeps restarting with `No iCloud password is configured`.** kei needs a saved password or a password file to run without a terminal. Save it with `docker compose run --rm -it kei password set --config /config/config.toml`, with the same Compose file.

**Port 9090 is in use.** Set `[server].port` to a free port, such as `9091`, and `KEI_HEALTHCHECK_PORT` to the same number.

**`exec format error` or `no matching manifest`.** The NAS has a 32-bit ARM processor, which the image doesn't support.

## Other NAS systems

Unraid, TrueNAS Scale and other NAS systems work the same way: mount `/config` and `/photos`, set `PUID` and `PGID` to the owner of the photos folder, and sign in with `docker compose run` or the system's console before you start the container.
