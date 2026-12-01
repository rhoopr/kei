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

Look for `Last sync completed` later than the restart. Check the last sync for errors or interruption and the `Pending` and `Failed` asset counts for unfinished work. If a cycle is still running, check again after it finishes. If the logs say kei skipped a cycle because no selected library changed, the last completion time can stay unchanged.

Use `last_success_at` and `consecutive_failures` in `./config/health.json` (or your configured data directory) to monitor process health. On development builds a partial backup can still advance `last_success_at` and leave `consecutive_failures` at zero. For the daily service, check both health and the recorded backup result each day unless you have tested alerts for stale cycles and incomplete backups.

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

The version 2 export has a versioned allowlist and these sections:

- Exact available build revision, version, platform, features and detected
  installation method. A missing Docker digest is explicitly unavailable.
- Current file/environment configuration shape and retained effective cycle
  settings: counts, booleans and fixed modes. Names and paths are excluded.
- Observed local filesystem family, health timestamps and failure counts.
  Host OOM, supervisor and container restart evidence is unavailable.
- Bounded read-only account state totals and durable retry, unresolved identity,
  metadata, publication and reconciliation work counts.
- Retained operation/cycle IDs, UTC times, outcomes, the cycle's counters
  (photos seen, copies downloaded and failed, bytes transferred, metadata write
  failures, elapsed time, interruption) and why a library was listed in full.
- Grouped typed evidence of four kinds: library discovery, metadata writes,
  task errors and process startup and shutdown. New free-text provider failures
  remain unavailable until an explicit safe contract is added.

Discovery records distinguish primary and other zones, validated private-primary
eligibility, selected indexing and actual publication of the qualified primary
library. Indexing an unrelated private zone does not establish primary
ownership. Owners are recorded as a fixed category and JSON type, never the
owner value. Missing historical fields remain unavailable; they are not filled
with absent-owner or successful-publication claims.

Metadata records describe the planned and verified capture-time precision in
booleans, never capture dates or locations. Task errors carry a fixed operation,
stage and class with the errno, HTTP status or SQLite code; a metadata write
failure does not assert whether replacement committed when that is unknown.

No credentials, cookies, tokens, Apple IDs, provider IDs, album names, private
paths, checksums, provider URLs, responses or arbitrary error text are exported.

Version 2 removed the inventory, lookup, sync-token, checkpoint, transfer-pass,
import, publication and recovery records, the storage and compaction counters,
and the settings that no longer exist, which earlier releases recorded. Nothing
in this release writes them. Records an earlier release saved are left out of
the export and counted in their record's `observations_omitted`, so the export
reports partial evidence until those records rotate out.

## Limits and partial evidence

Normal sync, service-run and import operations retain evidence independently of
log verbosity. Recording is optional evidence and cannot change backup or
checkpoint decisions. History is account-scoped and persists across restarts.
Normal sync/import/service startup may create the support history and its lock
before pre-authentication validation completes, so validation failures can be
reported later. Authentication/session/database state is still not created by
failed pre-authentication validation. The export command creates only its
requested output file.
It retains at most 16 records, 128 diagnostic groups per record and 512 KiB.
Metadata details, other than failed verifications, are sampled at 64 groups
per record. Later failures
can replace older detail/failure groups, and startup and shutdown records take
priority over both. Each new record reports observations_total,
observations_shown and observations_omitted; these count observations, not
distinct assets. Older saved records without accounting report null for these
fields. Group omissions and queue drops remain explicit, so sampled detail is
never presented as exhaustive.
An asynchronous queue holds at most 256 observations. If a cycle handoff is
lost, its later observations are omitted rather than assigned to a prior cycle. Repeated observations
with identical fixed fields are grouped; overflow and rotation are counted.
The worker serializes accepted observations, fsyncs a private staging file and
atomically replaces the history under a single-writer lock. Writes coalesce for up to 500 ms; orderly shutdown
flushes accepted observations. An abrupt exit can lose that unsaved tail. An interrupted
staging write leaves the previous snapshot usable. A later writer clears its
owned staging file. A second process cannot write the same history concurrently.

Read inputs are bounded: configuration 1 MiB, health 32 KiB and history 512 KiB.
State queries inspect at most 10,001 rows per table; the extra row signals that
a 10,000-row sample is incomplete. Omitted row counts are unknown. Export size
is capped at 2 MiB. Counts refer to their documented operation/account scope,
and diagnostic observation counts can overlap.

The collector rejects live nonempty WAL/journal evidence and detects observed
main-file changes during collection. It explicitly reports an unavailable
snapshot instead of reading a stale WAL checkpoint. Stop the sync process
cleanly before trying again; a new sync is unnecessary. Unsupported, older,
missing, unreadable or mismatched-account state is reported without migration.
Immutable SQLite collection creates no WAL, SHM or journal files.

An unfinished record means that completion was not saved. It does not prove a
crash. Absent fields were not recorded. Current CLI overrides appear in
retained effective settings rather than the collector's current-file view.

History can be unavailable when recording cannot start or save, for example
because the data directory is unwritable. Compare record timestamps with the
incident window. The command gives next actions for missing, unfinished and
truncated evidence. A maintainer may still request case-specific evidence for a
novel provider field, external restart cause or real-platform media
verification.
