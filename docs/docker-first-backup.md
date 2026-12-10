# First backup with Docker

This sets up kei with Docker Compose on the machine that runs Docker. Check [what your Apple ID needs](../README.md#before-you-install) first. If you already have photos from `icloudpd`, follow [Migrating from icloudpd](migration-from-icloudpd.md) instead. On a Synology NAS, see [Docker: Synology](docker.md#synology) for the folders and IDs to use.

## Set up the folders

Make a folder for kei, with a `config` folder for its settings and a `photos` folder for the backup:

```sh
mkdir -p kei/config kei/photos
cd kei
```

Keep both on a disk of the Docker host, not on a network share; see [Storage support](storage.md). To save photos somewhere else, change `./photos` in the Compose file below.

Create `config/config.toml` with your Apple ID:

```toml
config_version = 2

[auth]
username = "you@example.com"

[download]
directory = "/photos"
```

[Configuration](configuration.md) explains every setting, such as which albums and libraries to back up.

Create `compose.yaml` next to the two folders:

```yaml
services:
  kei:
    image: ghcr.io/rhoopr/kei:0.30
    restart: unless-stopped
    stop_grace_period: 30s
    environment:
      PUID: "1000"
      PGID: "1000"
    volumes:
      - ./config:/config
      - ./photos:/photos
```

Change `PUID` and `PGID` to your user's IDs, from `id -u` and `id -g`, so the files belong to you and not to root. The `0.30` tag gets fixes for v0.30 and stays on it when a newer version comes out, since a new minor version can change how kei works. To upgrade, read the [upgrade checklist](upgrade.md), then change the tag; see [Image tags](docker.md#image-tags).

## Sign in

Save your iCloud password, then sign in:

```sh
docker compose run --rm -it kei password set
docker compose run --rm -it kei login
```

Enter the six-digit code Apple sends to your devices. kei keeps the encrypted password and the saved session in `config`, so treat that folder as private. To use a Docker secret instead of a saved password, see [Docker: Passwords](docker.md#passwords).

## Start the backup

```sh
docker compose up -d
docker compose logs -f kei
```

kei lists your library and downloads everything. A large library can take hours. You can stop it with `docker compose stop kei` at any time; it carries on where it left off when you start it again. After that, it syncs once a day. To sync more often, set `[watch].interval` in seconds in `config/config.toml` and run `docker compose restart kei`.

To see what is saved and what is still to do, run this with your `PUID:PGID`:

```sh
docker compose exec --user 1000:1000 kei kei status
```

## When Apple asks for a new code

Apple asks you to sign in again from time to time. kei logs the steps and waits. Send a code with:

```sh
docker compose exec --user 1000:1000 kei kei login get-code
docker compose exec --user 1000:1000 kei kei login submit-code 123456
```

Use your `PUID:PGID` and the code from your device. kei carries on by itself. If more than 10 minutes have passed, send the code the same way, then run `docker compose restart kei`. [Monitor kei](monitoring.md#notification-scripts) shows how to get an alert when a code is needed.

## Next steps

- [Docker](docker.md): image tags, permissions, environment variables, health check and upgrades.
- [Monitor kei](monitoring.md): health check, metrics and alerts.
- [Upgrade an existing backup](upgrade.md): read it before you change the image version.
- [Support export](support-export.md#first-backup-compose-service): collect a support file for a bug report.
