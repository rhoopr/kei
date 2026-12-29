# Monitor kei

This page covers how to check that an unattended kei keeps your backup up to date: the health file, the `/healthz` and `/metrics` endpoints, the JSON report, notification scripts and exit codes. To set up the background service itself, see [Background sync](background-sync.md) or, for Docker, [First backup with Docker](docker-first-backup.md#start-the-backup).

| What | Where | Available in |
|---|---|---|
| Health of the last cycle | `health.json` in the data directory | Every sync |
| Health over HTTP | `/healthz` on `[server].port` | Watch mode and `kei service run` |
| Prometheus metrics | `/metrics` on `[server].port` | Watch mode and `kei service run` |
| Full result of the last cycle | The file set by `[report].json` | Every sync, when set |
| A script run on events | The script set by `[notifications].script` | Every sync, when set; not on Windows |
| Exit code | The process exit status | One-time `kei sync` |
| The recorded backup | `kei status` | Any time |

A dry run writes none of these and runs no notification script.

## Watch mode

kei runs in watch mode when `[watch].interval` is set. It syncs, waits that many seconds, and syncs again until it is stopped. The interval must be between 60 and 86400 seconds.

```toml
[watch]
interval = 3600
```

`kei service run` always runs in watch mode. When no interval is set, it syncs once a day. `kei sync` with an interval set runs in watch mode in the foreground; without one, it syncs once and exits. `kei sync --refresh-metadata` always runs once.

The first cycle starts right away. kei counts the interval from the end of a cycle, not from its start. While it waits, kei lets go of the account's session lock, so other kei commands can use the account between cycles.

On Ctrl-C or SIGTERM, kei stops the downloads in progress, keeps their partial files for the next run, and exits. If that takes longer than 30 seconds, kei exits anyway. A second signal exits at once. In watch mode a requested stop exits with code 0. See [Background sync](background-sync.md#who-does-what) for how supervisors use this.

If Apple asks for a new two-factor code, watch mode waits for it. Submit the code from a terminal with `kei login get-code` and `kei login submit-code`, as in [Background sync](background-sync.md#paths-and-credentials).

## Health

After each cycle, kei writes `health.json` to its data directory (`/config/health.json` in Docker). In watch mode, `/healthz` returns the same fields:

```json
{
  "last_sync_at": "2026-12-05T03:12:44.512049Z",
  "last_success_at": "2026-12-05T03:12:44.512049Z",
  "consecutive_failures": 0,
  "last_error": null
}
```

| Field | Meaning |
|---|---|
| `last_sync_at` | When the last cycle ended. |
| `last_success_at` | When the last healthy cycle ended. |
| `consecutive_failures` | Cycles in a row that had a problem, counted across restarts. A wait for a two-factor code adds one until signing in works. A healthy cycle resets it to 0. |
| `last_error` | What went wrong in the last cycle, or how to send the two-factor code kei waits for. `null` when nothing did. |

A cycle has a problem when:

- it stopped before reading iCloud, for example because the download folder [looks unmounted or emptied](storage.md#an-unmounted-or-emptied-download-folder);
- a library could not be read;
- the metadata pass stopped early; or
- copies failed for the first time and nothing was saved in that cycle. A copy that keeps failing does not count again, so one bad file cannot keep the cycle unhealthy.

Copies still owed, failed downloads in a cycle that saved others, failed metadata writes and [copies that need you](backup-maintenance.md#copies-that-need-you) do not make a cycle unhealthy. A healthy cycle is not the same as a complete backup: check `backup` in the [JSON report](#json-report) or run `kei status` for that. A cycle stopped by a signal leaves health unchanged.

A sync that ends before its first cycle, for example because signing in failed or the download folder looks unmounted, counts as a cycle with a problem. It writes no JSON report. A sync that stops because another kei is running, or because you stopped it, does not count. When kei cannot read its config, it does not update `health.json`.

A wait for a two-factor code counts as a problem from the moment kei starts waiting, and `last_error` gives the commands to run. It stops counting once kei is signed in, before the next sync ends.

`/healthz` answers:

| Status | When |
|---|---|
| HTTP 200 with `{"status":"no sync cycle completed yet"}` | From when kei starts until its first cycle ends, unless it waits for a two-factor code. |
| HTTP 200 with the fields above | The last cycle was healthy and the last healthy cycle ended less than twice the watch interval ago. |
| HTTP 503 with the fields above | kei waits for a two-factor code, the last cycle had a problem, or the last healthy cycle is older than twice the watch interval. |

The server starts before kei signs in. While kei waits for a two-factor code, at startup or later, `/healthz` returns 503. kei keeps waiting until a code arrives or it is stopped. Without a terminal, as under Docker or a service manager, a stop ends the wait at once and kei exits with code 0.

### HTTP server settings

The HTTP server serves `/healthz` and `/metrics`. It starts only in watch mode, before kei signs in, and listens on `0.0.0.0:9090` by default:

```toml
[server]
bind = "127.0.0.1"
port = 9091
```

If kei cannot listen on that address and port, for example because another program uses the port, it stops with a message. Set `[server].port` to a free port.

### Docker healthcheck

The Docker image checks `http://localhost:9090/healthz` every 60 seconds, after a 15-minute start period, and marks the container unhealthy after three failed checks in a row. If you change `[server].port`, set `KEI_HEALTHCHECK_PORT` to the same port in the container's environment. Keep `[server].bind` at `0.0.0.0` or `127.0.0.1` so the check can reach it inside the container.

With the default daily interval, one unhealthy cycle keeps the container unhealthy until the next healthy cycle, up to a day later. `restart: unless-stopped` does not restart an unhealthy container; Docker only reports it.

## Prometheus metrics

In watch mode, `/metrics` returns Prometheus (OpenMetrics) text. Counters start at zero when kei starts and are updated after each cycle. Counter names end in `_total`.

| Metric | Type | Meaning |
|---|---|---|
| `kei_health_consecutive_failures` | Gauge | Same as `consecutive_failures` in `health.json`. It keeps its value when kei restarts, while `/healthz` starts over. |
| `kei_health_last_success_timestamp_seconds` | Gauge | Unix time of the last healthy cycle, or 0 before the first one. |
| `kei_db_assets_total{status="..."}` | Gauge | Copies in the backup record after the last cycle, by status. |
| `kei_db_assets_size_bytes{status="..."}` | Gauge | Size of those copies in bytes, by status. |
| `kei_db_last_sync_assets_seen` | Gauge | Photos and videos in kei's record after the last cycle. |
| `kei_sync_cycle_duration_seconds` | Gauge | How long the last cycle took. |
| `kei_sync_downloaded_total` | Counter | Copies downloaded. |
| `kei_sync_bytes_downloaded_total` | Counter | Bytes downloaded. |
| `kei_sync_failed_total` | Counter | Copies kei could not save, from a failed download or a failed take-over of a file already on disk. A copy kei tries again and that fails again counts again. Use `kei_db_assets_total{status="failed"}` for the number of copies failing now. |
| `kei_sync_exif_failures_total` | Counter | Metadata writes that failed. Writes refused for the file's layout, and writes waiting for an earlier rewrite to be cleaned up, are not counted. |
| `kei_sync_interrupted_cycles_total` | Counter | Cycles stopped by a signal. |
| `kei_sync_session_expirations_total` | Counter | Cycles in which iCloud ended the session. kei signs in again and repeats the cycle. |
| `kei_sync_full_enumeration_reason_total{reason="..."}` | Counter | Cycles that listed a library from the start. `reason` is `no_stored_token` (no saved position, as on the first sync or after `kei reset sync-token`) or `position_rejected` (iCloud refused the saved position). |

The `status` label of `kei_db_assets_total` and `kei_db_assets_size_bytes` uses the words `kei status` uses: `saved`, `owed`, `failed`, `locally_modified` and `needs_you`. `needs_you` counts copies kept as they are while iCloud has a newer version; see [copies that need you](backup-maintenance.md#copies-that-need-you). These series appear after the first cycle.

A one-time `kei sync` does not serve metrics. Use `health.json` and the [JSON report](#json-report) instead.

If you upgrade from v0.26 or a v0.30 beta before beta.5, update dashboards and alerts: the `status` values `downloaded` and `pending` are now `saved` and `owed`, and many counters were removed, such as `kei_sync_skipped_total` and `kei_sync_enumeration_errors_total`. The [changelog](../CHANGELOG.md) lists every removed metric.

### Scrape kei with Prometheus

Prometheus also uses port 9090 by default. If both run on the same host, move kei to another port and keep it on the local host:

```toml
[server]
bind = "127.0.0.1"
port = 9091
```

Restart kei and check that it answers:

```sh
curl -fsS http://127.0.0.1:9091/metrics
```

Add a job to `scrape_configs` in `prometheus.yml`:

```yaml
scrape_configs:
  - job_name: kei
    static_configs:
      - targets: ["127.0.0.1:9091"]
```

If kei and Prometheus run in containers on the same Docker network, keep kei's default bind and port and use `kei:9090` as the target, where `kei` is the Compose service name. You don't need to publish the port to the host for this. Set `KEI_HEALTHCHECK_PORT` if you change the port.

Reload Prometheus and query `up{job="kei"}`. `1` means Prometheus can read kei's metrics, even if the last sync failed. For `0`, the Targets page in Prometheus shows the error.

### Grafana panels

| Panel | Query | Display |
|---|---|---|
| Time since last healthy sync | `time() - (kei_health_last_success_timestamp_seconds{job="kei"} > 0)` | Stat, instant query, unit seconds. Empty before the first healthy cycle. Compare it with your watch interval. |
| Cycles in a row with a problem | `kei_health_consecutive_failures{job="kei"}` | Stat, instant query. |
| Copies by status | `kei_db_assets_total{job="kei"}` | Time series, legend `{{status}}`. Shows whether owed and failed copies go down. |

### Alert rules

Examples for a daily interval (86400 seconds). Adjust the times to your interval.

```yaml
groups:
  - name: kei
    rules:
      - alert: KeiDown
        expr: up{job="kei"} == 0
        for: 15m
      - alert: KeiCycleProblem
        expr: kei_health_consecutive_failures{job="kei"} > 0
      - alert: KeiNoHealthySync
        expr: time() - kei_health_last_success_timestamp_seconds{job="kei"} > 2 * 86400
      - alert: KeiFailedCopies
        expr: kei_db_assets_total{job="kei", status="failed"} > 0
        for: 2d
```

`KeiNoHealthySync` also fires before the first healthy cycle, while the timestamp is 0.

## JSON report

Set a path and kei rewrites the file after each cycle:

```toml
[report]
json = "/config/sync_report.json"
```

The report is private, not something to share as it is. It names your download folder and the albums you selected or excluded, and lists the iCloud IDs of failed photos with their error messages. On Linux and macOS kei creates it readable by its owner only (mode 0600). On Windows it gets the folder's default permissions, so keep it in a folder only you can read. For a bug report, use [`kei support-export`](support-export.md) instead, which leaves out names, paths and iCloud IDs.

Top-level fields, schema version `"9"`:

| Field | Meaning |
|---|---|
| `version` | Report schema version. |
| `kei_version` | The kei version that wrote it. |
| `timestamp` | When the report was written (RFC 3339, UTC). |
| `status` | The cycle's outcome: `success`, `partial_failure` or `interrupted`. |
| `backup`, `backup_reasons` | Whether the backup is `complete` or `incomplete`, and [what is left](#backup-and-backup_reasons). |
| `scope`, `scope_reasons` | Whether the selection covers the `whole_library` or is `partial`, and [why](#scope-and-scope_reasons). |
| `metadata` | Metadata writes that are `owed` or `refused`, when a metadata output is enabled. See [metadata writes](#metadata-writes). |
| `needs_you` | Every [copy kept until you act](backup-maintenance.md#copies-that-need-you), counted as `not_written_by_kei` and `read_only`. |
| `options` | The settings the cycle used, without passwords or your Apple ID. |
| `stats` | Counts for the cycle (below). |
| `failed_assets` | Up to 200 failed copies, each with `id` (the iCloud photo ID), `version_size` (which file of the photo, such as `original` or `adjusted`) and `error_message`. Left out when there are none. |
| `failed_assets_truncated` | How many failed copies did not fit in `failed_assets`. Left out when 0. |

`stats` holds:

| Field | Meaning |
|---|---|
| `assets_seen` | Photos and videos in kei's record after the cycle. |
| `downloaded` | Copies downloaded in this cycle. |
| `failed` | Failed copies after the cycle, including ones that failed in earlier cycles. |
| `bytes_downloaded` | Bytes downloaded in this cycle. |
| `exif_failures` | Metadata writes in this cycle that failed, were refused for the file's layout, or are waiting. |
| `elapsed_secs` | How long the cycle took. |
| `interrupted` | `true` when a signal stopped the cycle. |
| `rate_limited` | Times in this cycle iCloud refused kei as busy (HTTP 429 or 503, or an answer to try again later). kei tries each request a few times; see [When iCloud is busy](how-sync-works.md#when-icloud-is-busy). |
| `full_enumeration_reason` | `no_stored_token` or `position_rejected` when a library was listed from the start. Left out otherwise. |

The `Backup status` line in the sync log carries the same `backup`, reasons and scope.

### `backup` and `backup_reasons`

The backup is `complete` when the cycle ran to the end and nothing below is left. Each reason comes with a count:

| Reason | What it counts |
|---|---|
| `owed` | Copies still to be downloaded. |
| `failed` | Copies whose last download failed. |
| `needs_you` | Copies kept as they are while iCloud has a newer version, or an edit that would take their plain filename with `edited_as_primary`. |
| `waiting` | Photos kei cannot place yet, such as one whose original iCloud has not sent or not fully described, or one whose path is blocked in the download folder. |
| `waiting_for_album` | Photos in an album that iCloud has not sent, or has sent without its name or a folder that holds it. They wait while kei is still reading the library. After that they wait only with `unfiled = false`, when the album may be a selected one and they have no other place. Setting `[filters].unfiled = true` saves those. |
| `skipped_records` | Items iCloud sent that kei could not read, and has not received in a readable form since. |
| `listing_unfinished` | Libraries whose listing has not finished. |
| `indexing` | Libraries that wait for iCloud's index, including for merged duplicates and burst frames. |
| `interrupted` | 1 when a signal stopped the cycle. |

This `needs_you` can be lower than the top-level `needs_you` object. The object also counts kept copies that only wait for a metadata write, or for nothing at all.

### `scope` and `scope_reasons`

`scope` is `partial` when the selection is anything other than every photo of every library kei knows. A complete backup with a partial scope covers only what you selected.

| Reason | Meaning |
|---|---|
| `named_albums` | `[filters].albums` names albums, or is `["none"]`. |
| `album_exclusions` | `[filters].albums` excludes albums. |
| `unfiled_off` | `[filters].unfiled = false`. |
| `smart_folders` | Smart folders are selected. |
| `excludes` | `[filters].exclude` leaves out a kind of media. |
| `date_range` | `skip_created_before` or `skip_created_after` is set. |
| `library_not_selected` | The personal library, or a library kei synced before, is not selected. |
| `unselected_shared_library` | A Shared Library is not selected. `photos` is how many of its photos the personal library links to. |

kei learns of a Shared Library it never synced only from those links, and cannot tell whether another config backs it up.

### Metadata writes

Metadata never makes the backup incomplete.

| A metadata write that | Counts as | Effect |
|---|---|---|
| Failed | `owed` | The cycle is `partial_failure`, the script gets `sync_failed`, and a one-time sync exits 5, every cycle until the write succeeds. `/healthz` is not affected. |
| Was refused for the file's layout | `refused` | None. kei tries again only after the file, its iCloud values, the settings or kei change. |
| Waits for an earlier rewrite's temporary file | `owed` | None. |

## Notification scripts

Set a shell script and kei runs it on these events:

```toml
[notifications]
script = "/config/notify.sh"
```

| `KEI_EVENT` | When |
|---|---|
| `sync_started` | A cycle is about to start. |
| `sync_complete` | A cycle ended with `status` `success`. |
| `sync_failed` | A cycle ended with `partial_failure` or `interrupted`. |
| `2fa_required` | iCloud needs a new two-factor code. Watch mode waits for it. A one-time sync sends this and exits with code 3. |
| `session_expired` | iCloud ended the session and kei could not sign in again. |

Every run gets `KEI_EVENT`, `KEI_MESSAGE` (a short sentence) and `KEI_ICLOUD_USERNAME` (your Apple ID). After a cycle, `sync_complete` and `sync_failed` also get:

| Variable | Meaning |
|---|---|
| `KEI_BACKUP` | `complete` or `incomplete`. |
| `KEI_BACKUP_REASONS` | What is left, such as `owed=3,failed=1`. Empty when complete. |
| `KEI_ASSETS_SEEN` | Same as `stats.assets_seen`. |
| `KEI_DOWNLOADED` | Same as `stats.downloaded`. |
| `KEI_FAILED` | Same as `stats.failed`. |
| `KEI_BYTES_DOWNLOADED` | Same as `stats.bytes_downloaded`. |
| `KEI_EXIF_FAILURES` | Same as `stats.exif_failures`. |
| `KEI_ELAPSED_SECS` | Cycle duration in seconds, with one decimal. |
| `KEI_INTERRUPTED` | `true` or `false`. |
| `KEI_REPORT_JSON` | The path of the JSON report, when `[report].json` is set. |

kei runs the script with `/bin/sh`, with no input. Its standard output is discarded and its error output goes to kei's log. A script that runs longer than 30 seconds is stopped. Before kei exits, it waits up to 10 seconds for scripts still running, or 2 seconds after a stop signal. A script still running after that keeps running on its own, except in Docker, where the container stops it when kei exits. At most 8 scripts run at once; when 8 are still running, kei skips the next notification and logs a warning. A script that fails or is missing is logged and does not affect the sync. Notification scripts do not run on Windows; kei logs a warning and ignores the setting.

A minimal script that alerts only when something needs attention:

```sh
#!/bin/sh
case "$KEI_EVENT" in
  sync_failed|2fa_required|session_expired)
    # Replace with your own alert command.
    curl -fsS --data "kei: $KEI_MESSAGE $KEI_BACKUP_REASONS" https://alerts.example.com/kei ;;
esac
```

Test it before you rely on it: this script stays silent until something goes wrong, so a mistake in it does too. Run it yourself with the variables kei would set, and check that the alert arrives:

```sh
KEI_EVENT=2fa_required KEI_MESSAGE="Test from kei" sh /path/to/notify.sh
```

In Docker, run it in the container, with your `PUID:PGID`:

```sh
docker compose exec --user 1000:1000 -e KEI_EVENT=2fa_required -e KEI_MESSAGE="Test from kei" kei sh /config/notify.sh
```

## Exit codes

A one-time `kei sync` exits 0 when the cycle ran and is healthy, 5 when some copies or metadata writes failed or a library could not be read, 3 or 4 when signing in needs you, and 6 when iCloud was busy and kei gave up for now, including a sync whose only failures were iCloud refusing it as busy. See [Exit codes](backup-maintenance.md#exit-codes) for the full list. In watch mode and under `kei service run`, kei keeps running after a failed cycle and exits only on a stop request (code 0) or a problem it cannot continue from.

## What to watch

- **Is it running?** Ask the supervisor: `systemctl --user status kei`, `launchctl print`, Task Scheduler or `docker compose ps`. With Prometheus, alert on `up{job="kei"} == 0`.
- **Are cycles healthy?** `/healthz` returns 503, or `consecutive_failures` is above 0. Read `last_error` and the log.
- **Is the backup complete?** `backup` in the report, `KEI_BACKUP`, or `kei status`. Copies that stay owed or failed for days need a look: `kei status --failed` lists failed copies with their last error.
- **Does a copy need you?** `needs_you` in the report or `kei_db_assets_total{status="needs_you"}`. See [copies that need you](backup-maintenance.md#copies-that-need-you).
- **Two-factor codes.** Use the `2fa_required` notification, or watch the log for `iCloud needs a two-factor code`.
