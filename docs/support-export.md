# Support diagnostic export

Run this with the same configuration and data directory as your sync process:

```sh
kei support-export --output kei-support.json
```

## First-backup Compose service

Use the same Compose directory, project, image, mounts, and environment as your [first backup](docker-first-backup.md). Stop between sync cycles if possible and leave the stopped container in place:

```sh
docker compose stop kei
```

Check `docker compose ps -a kei` and the last lines of `docker compose logs kei`. If the process was killed during a cycle, mention the interruption in your report. Do not start another sync to improve the evidence.

Use the same locally installed image as the stopped container. If you use a moving tag such as `latest`, compare `docker inspect --format '{{.Image}}' "$(docker compose ps -aq kei)"` with `docker image inspect --format '{{.Id}}' ghcr.io/rhoopr/kei:latest` (substitute your configured image). If they differ, pin the service image for the export to the stopped container's exact image before continuing.

Choose a new output filename under the writable config mount. Replace `UID:GID` with the service's numeric PUID and PGID, or `0:0` for the default root setup. Run the binary directly to bypass ownership initialization:

```sh
docker compose run --rm --no-deps --pull never --user UID:GID --entrypoint /usr/local/bin/kei kei --config /config/config.toml support-export --output /config/kei-support.json
```

Review `./config/kei-support.json` locally before sharing it. Note the UTC time and restart the original container even if collection failed:

```sh
docker compose start kei
docker compose logs --since 10m kei
```

After the next cycle, check the recorded backup result with the same `UID:GID` as the export:

```sh
docker compose exec --user UID:GID kei kei --config /config/config.toml status
```

Look for a `Last sync finished:` time later than the restart, and check its outcome and failed count. The `Backup record:` line below it says whether any copies are still owed or failed. If `kei status` says `Sync in progress`, check again after it finishes.

Use `last_success_at` and `consecutive_failures` in `./config/health.json` (or your configured data directory) to check that syncs keep running. A sync that leaves copies owed, or where some downloads failed while others succeeded, still counts as a success there. For the daily service, check both health and the backup record each day unless you have tested alerts for stale syncs and incomplete backups.

## Other Docker installations

For a named running container, use the numeric user that owns its state:

```sh
docker exec --user UID:GID kei kei --config /config/config.toml support-export --output /config/kei-support.json
```

Fresh container launches also skip ownership initialization for this command,
including when PUID/PGID are set. Prepare a writable output directory owned by
that UID:GID yourself; collection does not fix its permissions. Older images
may initialize volume ownership on fresh launches, so use the existing-container
route above or explicitly bypass their wrapper with `--entrypoint /usr/local/bin/kei`
and `--user UID:GID`.

Copy the JSON file from your configuration mount, review it locally, and attach
it to your bug report if you choose. Describe the symptoms, when they occurred,
and what you expected. Nothing is uploaded automatically. Choose a new filename
for each export; existing files are never replaced.

The command works offline. It does not log in, execute password commands, call
the provider, run a sync, scan media, calculate checksums, test writes, adopt
files, repair state, or migrate a database. Collection writes only the requested
output file. No new sync is needed to collect saved evidence.

Older versions may not have this command or retained history. If it is missing,
fails, or reports partial evidence, submit your report anyway. Include the
version or image tag and describe the unavailable section. Keep the partial
file when one was produced. Do not attach your database, raw cycle report,
authentication directory, configuration, or logs without reviewing and redacting
them separately.

## What the file contains

The version 2 export includes only fields kei allows, in these sections:

- The exact build: revision, version, platform, features and how kei was
  installed. A missing Docker image digest is shown as unavailable.
- The shape of your current config file and environment, and the settings each
  recorded sync used: counts, on/off switches and fixed modes. Names and paths
  are left out.
- The kind of filesystem the data folder is on, and the times and failure
  counts from `health.json`. Out-of-memory kills and restarts by Docker or a
  service manager are not recorded.
- Totals from the state file: saved, owed, failed, locally modified and
  no-longer-wanted copies, the libraries kei knows and has listed, and the
  copies carried over from an earlier release.
- For each recorded sync: its ID, UTC times, outcome, counters (photos seen,
  copies downloaded and failed, bytes transferred, metadata write failures,
  elapsed time, whether it was interrupted) and why a library was listed in
  full.
- Grouped evidence of four kinds: finding your libraries, metadata writes,
  download and metadata errors, and kei starting and stopping. New kinds of
  iCloud error are left out until kei has a safe way to record them.

The library records say whether each library was your personal library or
another one, and whether kei could confirm that the personal library belongs to
your account. The account field iCloud sent is recorded only as a category,
such as missing or malformed, and never as its value. Fields older records did
not have stay unavailable; they are never filled in.

Metadata records say, as yes or no, whether the capture time kei planned and
wrote kept fractions of a second and whether the write was checked afterwards.
They never contain dates or locations. Error records name the step that failed
and a fixed error class, with the system error number, HTTP status or database
error code when there is one. When kei cannot tell whether a metadata write
replaced the file, the record says so instead of guessing.

No credentials, cookies, tokens, Apple IDs, iCloud IDs, album names, private
paths, checksums, iCloud URLs, responses or free-form error text are exported.

Version 2 dropped several kinds of records and counters that earlier releases
wrote, and the settings that no longer exist. Records an earlier release saved
are left out of the export and counted in that record's `observations_omitted`,
so the export reports partial evidence until those records rotate out.

## Limits and partial evidence

kei records this history during syncs, background service runs and imports,
whatever the log level. Recording never changes what kei backs up. The history
belongs to the account and survives restarts. A sync, import or service start
can create the history file before it checks your settings, so a settings
error is still recorded. A failed settings check creates no saved session or
state file. The export command creates only the file you ask for.

The history keeps at most 16 records, 128 groups per record and 512 KiB.
Metadata details, other than failed checks, are sampled at 64 groups per
record. Newer failures can replace older details and failures, and start and
stop records are kept first. Each new record reports `observations_total`,
`observations_shown` and `observations_omitted`; these count events, not
photos. Older records without these counts show null. Dropped groups are always
counted, so a sample never looks complete when it is not.

At most 256 events wait to be saved. Events kei cannot tie to their sync are
left out rather than added to an earlier one. Repeated identical events are
grouped, and overflow and rotation are counted. kei saves the history at most
every 500 ms, and saves what it holds when it stops normally. If the process is
killed, events not yet saved are lost. A save that is cut off leaves the
previous history readable. Only one kei process writes the history at a time.

The export reads at most 1 MiB of config, 32 KiB of health and 512 KiB of
history, and writes at most 2 MiB. The state totals count every row. Counts
cover the account or sync they belong to, and event counts can overlap.

The export reads the state file without changing it. If a sync is running, or
stopped without closing the file cleanly, the export reports the state as
unavailable instead of reading half-written data. Stop the sync cleanly and try
again; no new sync is needed. A state file that is missing, unreadable, from an
older release or for another Apple ID is reported as such and never upgraded.

A record marked unfinished means kei did not save the end of that run. It does
not prove kei crashed. Fields that are absent were not recorded. Settings given
as command-line flags appear in that sync's recorded settings, not in the view
of the current config file.

History can be unavailable when kei cannot start or save it, for example
because the data folder is not writable. Compare record times with when the
problem happened. The command says what to do next about missing, unfinished
and cut-off evidence. A maintainer may still ask for more for a new iCloud
field, a restart kei did not record, or a check on real media.
