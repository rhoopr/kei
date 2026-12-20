# Triage of an outside review (dev/0.31)

An outside review, written from the README, a few PRs and release notes, raised seven gaps. This file checks each one against `dev/0.31` at `82e590f`. Each gap is classed as **confirmed**, **partly addressed** or **wrong**, with the evidence.

| # | Gap | Verdict |
|---|-----|---------|
| 1 | No published performance numbers | Confirmed |
| 2 | No metrics or health signal for unattended runs | Mostly wrong; two real gaps remain |
| 3 | Sign-in breaks unattended runs | Partly addressed; one real gap in Docker |
| 4 | Apple throttling isn't documented | Confirmed |
| 5 | Upgrades are risky | Mostly addressed |
| 6 | A photo in N albums is saved N times | Accurate, documented, by design; one doc gap |
| 7 | README still says `kei sync --recent 10` | Wrong |

## 1. Performance numbers: confirmed

- The only user-facing statement is "A large library can take hours" (`README.md:55`, `docs/docker-first-backup.md:66`). No doc gives listing time, throughput or memory use.
- The two numbers the review found are not user benchmarks:
  - #1142's "about six minutes on a 40k-record account" is the live-test listing time on the 38k-record test account. It is the only real-world figure, and it is buried in a PR.
  - #976's 1064 s is the CI run time of `copies_stress_600_album_copies_with_sidecars_stay_quiet_across_reopens` (`src/sync_core/tests/stress.rs:25`). That test runs 300 photos (600 copies) through several reopen and replan cycles in a debug test build on a CI runner. It says nothing about real throughput.
- No benchmark target exists. The `justfile` has `just test stress` (`scripts/test-copies-stress.sh`), which only checks pass or fail. There is no `benches/`, criterion or divan.
- Building blocks already exist:
  - `src/sync_core/tests.rs` serves a fake zone feed, record lookups and file bytes over local HTTP, and drives whole cycles in-process.
  - `tests/kill_recovery.rs` (feature `__test_kill_points`) runs the **real `kei` binary** against a local fake iCloud, with a saved session that points CloudKit at the local server. This is the right base for a benchmark that measures wall time, peak RSS (`/usr/bin/time -v`) and request counts (counted by the fake server).

## 2. Metrics and health signal: mostly wrong

The review missed `docs/monitoring.md`, which documents all of this:

| Signal | Where | Code |
|---|---|---|
| `health.json` after every cycle | data dir | `src/health.rs`, written from `src/sync_core/runner.rs:232-233` |
| `/healthz` (200/503) | watch mode, `[server].port` | `src/metrics.rs:344` |
| Prometheus `/metrics` | watch mode | `src/metrics.rs` |
| Machine-readable run summary | `[report].json` | `src/report.rs` (schema **v8**, not v5) |
| Notification script with env summary | `[notifications].script` | `src/notifications.rs` |
| Exit codes | one-time sync | `src/exit_code.rs` |

The Docker image's `HEALTHCHECK` uses `/healthz` (`Dockerfile:72`).

### What a run already records, usable without new instrumentation

- **Report v8** (`src/report.rs`): `status`, `backup` and `backup_reasons` (`owed`, `failed`, `needs_you`, `listing_unfinished`, `indexing`, `waiting`, `skipped_records`, `interrupted`), `scope` and `scope_reasons`, `metadata` (owed, refused), `needs_you` (by reason), `options` (including `threads`), `stats` (`assets_seen`, `downloaded`, `failed`, `bytes_downloaded`, `exif_failures`, `elapsed_secs`, `interrupted`, `full_enumeration_reason`) and up to 200 `failed_assets`.
- **Per-library cycle log line** (`src/sync_core/runner.rs:619-633`, INFO): `pages`, `caught_up`, `listed_again`, `indexing`, `planned`, merged/burst counts, `downloaded`, `adopted`, `failed`, `locally_modified`, `needs_you`. `ZoneReport` (`src/sync_core/mod.rs:182`) also holds `records`, `full_listing` and `skipped_records`.
- **State DB** (`src/sync_core/state.rs`): the `runs` table (`started_at`, `finished_at`, `outcome`, `downloaded`, `failed`, `pending`), `files` (state, size, `attempts`, `last_error`, `retry_at`, `held`), `zones` (sync positions) and `leftovers`.
- **Support history** (`src/support/`): redacted `support_*_v1` observations, including `support_task_error_v1` for each failed download attempt, classified as rate-limited when the status is 429 or 503 (`src/download/error.rs:76-80`, `src/support/mod.rs:153`).
- **Prometheus** (`docs/monitoring.md`): cycle duration, downloaded copies and bytes, failures, session expirations, full-listing reasons, and copies and bytes by status.

Not recorded anywhere: the number of iCloud API requests, retries or 429/503 responses per cycle, and listing time separate from download time. A benchmark would need these. Logs are plain text only; there is no JSON log format.

### Exit codes (`src/exit_code.rs:19-23, 55-62, 75-95`; `docs/backup-maintenance.md:120-130`)

| Code | Meaning |
|---|---|
| 0 | Cycle ran and is healthy, or a requested stop in watch or service mode |
| 1 | Could not run: config, state, startup, full data folder, unmounted download folder, missing album, another kei holds the account lock |
| 2 | Invalid command line (clap) |
| 3 | `Auth` or `TwoFactor`: needs a two-factor code, **or any other sign-in failure** |
| 4 | `TerminalAuth`: Apple refused the account in a way that needs you (`-20101` wrong password, `-20209` locked) |
| 5 | Partial: some copies or metadata writes failed, or a library could not be read |
| 128+n | One-time run stopped by a signal (130, 143, 129) |

### Real remaining gaps

- **Exit 3 does not mean only "sign in again".** `classify_exit_error` sends every `AuthError` that is not two-factor, terminal or lock contention to `Auth`, which is 3. That includes `AuthError::ServiceError` for HTTP 429 or 5xx from Apple's sign-in service (`src/auth/twofa.rs:155`). So "Apple's sign-in is busy" and "needs a new code" share a code, and an alert on 3 fires for both. This is the same class of bug the Unreleased changelog fixed for lock contention (3 to 1).
- **No "throttled" signal.** A cycle where iCloud throttled ends as exit 5 (or 0, if nothing failed), with no distinct reason in the report, health or metrics.
- **No request or throttle counters** (see above).

## 3. Sign-in in unattended runs: partly addressed

What exists:

- Watch mode waits for a code instead of exiting, runs the `2fa_required` notification, and accepts `kei login submit-code` from another shell (`src/startup/session.rs:225-245, 371-403`; `docs/sign-in.md:63-69`).
- The `session_expired` notification and the `kei_sync_session_expirations_total` metric.
- Terminal Apple errors (exit 4) stop the restart loop from locking the account (#333).
- SMS-only 2FA and hardware security keys are not supported, and `docs/sign-in.md:14-15, 33` says so. A security-key account gets a clear error at sign-in (#221).

The confirmed gap is the Docker "stops quietly" case:

1. The wait for a code times out after 10 minutes (`src/startup/two_factor.rs:16`). The process then exits, mid-run or at startup (`src/sync_core/runner.rs:95`). It exits 1, not 3; see the next paragraph.
2. Nothing updates `health.json` on that path. It is written only after a cycle (`runner.rs:232-233`), so it keeps the last healthy cycle's values.
3. After the restart, the HTTP server starts only once sign-in succeeds (`docs/monitoring.md`, "The server starts after kei signs in"), so `/healthz` does not answer.
4. The Docker healthcheck's `--start-period=15m` (`Dockerfile:72`) is longer than the 10-minute wait. Each restart resets the health state, so the container cycles through "health: starting" and **never becomes unhealthy**.

Result: with no notification script, the only signals are the log and a restart count. Monitoring that alerts on `/healthz` or Docker health stays quiet.

Not checked (would need a live run): whether each restart's password sign-in makes Apple push a new prompt to the user's devices every ~10 minutes, and whether that counts toward Apple's sign-in limits.

A second bug on the same path: the timed-out wait fails with `SignInError::other` (`src/startup/two_factor.rs:141`), which converts to a plain `anyhow` error, not an `AuthError`. `classify_exit_error` then gives `Other`: **exit 1 with the bug-report footer**, not 3. A service that gave up waiting for a code looks like a kei bug.

Docs nit: `docs/sign-in.md:15` links #221 as "not supported yet". #221 is closed, and its last comment points to #214, which does not exist. SMS issue #21 is closed as completed, but SMS was never built. Both issue records are misleading.

## 4. Throttling behavior: confirmed undocumented

The only user-facing mentions are "A failed download is retried 3 times in a row, then again on later syncs. Neither is configurable." (`docs/configuration.md:117`) and the sign-in table row for HTTP 429/5xx (`docs/sign-in.md`). The behavior:

**iCloud API requests** (listing, lookups, queries; `src/icloud/photos/session.rs`)
- Retried on HTTP 429 or 5xx, on transport errors without a status, and on CloudKit `serverErrorCode` `RETRY_LATER`, `TRY_AGAIN_LATER`, `CAS_OP_LOCK` or `THROTTLED` (`:430-431`, `:562-581`).
- Budget: `RetryConfig::default()`, 3 retries (4 attempts), delay `min(5 s × 2^n, 60 s)` plus 0-5 s jitter (`src/retry.rs:45-71`). Not configurable (`src/startup/runner.rs:283`).
- `Retry-After` (delta-seconds) is honored on HTTP 429/5xx. It is capped at 120 s (`session.rs:11, 200`), then capped again at `max_delay_secs` = 60 s (`src/retry.rs:113-115`). **The effective cap is 60 s.** The HTTP-date form is ignored.
- A CloudKit `THROTTLED` body is retried on the normal schedule. A `retryAfter` value in the JSON body is not read. A web-API equivalent of `CKErrorShouldThrottleClient` is not handled separately.
- When the retries run out, that library's read fails for the cycle. The cycle is partial (exit 5); the next cycle resumes from the saved page.

**Downloads from Apple's file servers** (`src/download/file/transfer.rs:140-205`, `src/download/error.rs:63-71`)
- Retried on HTTP 429 or ≥500, body read errors, size mismatch and invalid content, with the same 3-retry schedule.
- **`Retry-After` is ignored.** `DownloadResponse` does not carry headers.
- A copy that runs out of retries is marked failed. Later cycles retry it: every cycle for the first 3 failures, then after 1 h, doubling to at most 24 h (`src/sync_core/state/work.rs:566-575`).
- An expired URL (401/403/404/410) gets one fresh URL per cycle (`error.rs` `is_refused_url`).

**Concurrency**
- Fixed at `[download].threads`: default 10, or 1 with `bandwidth_limit`; range 1-64 (`src/config/defaults.rs:36-38`, `src/config/resolve.rs:200`, `src/sync_core/runner.rs:518`).
- **No adaptive backoff.** A 429 or 503 does not lower the number of parallel downloads. Each slot retries on its own.
- Record lookups run one batch ahead of downloads (`src/sync_core/drain.rs:27, 70-100`).
- The metadata pass uses the same concurrency (`src/sync_core/metadata.rs:98`).

**Sign-in** (`src/auth/mod.rs:18-22`, `src/auth/twofa.rs:188-244`)
- 2 retries, 2 s base, 30 s cap, `Retry-After` honored. Then it stops with exit 3 (see gap 2).

## 5. Upgrades: mostly addressed

- **Schema "28 to 44"** was the pre-v0.30 database (`<account>.db`). v0.30 replaced the engine with a new `<account>.sync.db`, now at schema 7 on both `main` and `dev/0.31` (`src/sync_core/state.rs:37`). The old file is opened read-only, imported, and removed only after a full cycle (`UPGRADE_CLEANUP_REQUIRES_VALIDATED_STATE`). Until then, `docs/upgrade.md:95` documents how to roll back.
- **Config migration and removed relative dates** are real for v0.30. They are documented in `docs/upgrade.md` and `docs/removed-settings.md`. kei refuses a stale config before signing in and changes nothing.
- **Docker `:latest`: wrong.** Every example pins `:0.30` (`README.md:91`, `docs/docker-first-backup.md:35`, `docs/docker.md:114, 242`, `docs/install.md:64`). `docs/docker.md:28` says to avoid `latest` for unattended backups. `latest` is only mentioned in `support-export.md:19`, as an example of a moving tag.
- **Real residue:**
  - Schema steps within `sync.db` run in place, with no automatic copy first (`src/sync_core/state/migrate.rs:83-120`). An older kei then refuses the file (`src/sync_core/state/open.rs:51`). Going back depends on the manual backup in `docs/upgrade.md` step 1 and `docs/docker.md:206`.
  - The `0.30` tags need bumping to `0.31` at release. `scripts/ci/test_quickstart_tags.py` already fails when the quick-start tags don't match the crate version, so this is covered.

## 6. Album copies: accurate, documented, by design

- The default `albums = ["all"]` saves one copy per selected album (`README.md:119`, `docs/configuration.md:218`). #1058, decision 2, chose to keep this default: changing it would replan existing installs and download every album photo again. That decision also rules out symlink or hardlink views (#884 remains open for hardlinks).
- "Before the first sync" is correct advice, but the docs never say **why** or **what happens if you switch later**. Sync never moves or deletes files, so switching to `none` downloads every photo again into date folders. The album copies stay on disk as copies kei no longer selects, which `kei verify` lists (#1258 tracks a supported way to remove them). That missing explanation is the real gap.

## 7. Stale `--recent` docs: wrong

`README.md` on `dev/0.31` has no `--recent`. Its quick start is `kei config setup` then `kei sync`. The only `--recent` mentions left are in removal and migration tables (`docs/upgrade.md`, `docs/removed-settings.md`, `docs/migration-from-icloudpd.md:142, 209-210`, `docs/commands.md:291`), and they say it is gone. The README the reviewer read was probably older than v0.30.

## Related open issues

#481 (browser page for watch-mode codes), #482 (webhook notifications), #699 (JSON output for status and other inspection commands), #884 (hardlinks), #1258 (release copies no longer selected), #1297 and #1300 (stop and exit handling in watch mode and Docker).

Constraint from #1058, decision 4: keep `/metrics`, but "add no new series without a reliability reason".

## Phase 2: plan

Priority is by harm to an unattended backup. "Gated" means the change needs approval first: it changes a public contract (exit codes, `health.json` or report fields, documented behavior) or a state write path. Nothing below needs a state schema bump or a breaking config change.

### P1. A Docker backup waiting for a code must look unhealthy (gap 3)

| Item | Change | Effort | Risk | Surface | Gated |
|---|---|---|---|---|---|
| 1a | A timed-out wait for a code fails as `AuthError::TwoFactorRequired`: exit 3 without the bug-report footer, as the docs already say. | S | Low | Exit code for one path, 1 to 3. No new code. Changelog entry. | No: a bug fix that matches the docs |
| 1b | When kei starts waiting for a code, record it as a cycle problem. `health.json` gets `last_error` "iCloud needs a two-factor code" and `consecutive_failures` goes up. `/healthz` returns 503 while the server is up. Existing fields and `kei_health_consecutive_failures` carry it, so the documented `KeiCycleProblem` alert fires. No new series. | S-M | Low | Health semantics in `docs/monitoring.md` | Yes: health meaning |
| 1c | In watch and service mode, start the HTTP server before signing in, and keep waiting for a code until stopped instead of exiting after 10 minutes. Docker then marks the container unhealthy after the start period, and the restart loop stops, along with its repeated password sign-ins. A stop signal must still end the wait at once (see #1300). | M | Medium | Documented restart behavior in `monitoring.md`, `sign-in.md` and `docker.md` | Yes: behavior change |

1a and 1b help everywhere. Only 1c closes the Docker case, because a restart resets Docker's health state.

### P2. Exit codes that say what to do (gap 2)

| Item | Change | Effort | Risk | Surface | Gated |
|---|---|---|---|---|---|
| 2a | New exit code 6: "iCloud is busy; run kei again later". Used when Apple's sign-in returns HTTP 429 or 5xx after its retries (`AuthError::ServiceError` busy codes, `ApiError` 429). Exit 3 then means only "signing in needs you". | S | Low | New exit code; `tests/data/public-surface.txt`; `backup-maintenance.md`; changelog | Yes: public contract |
| 2b | Count HTTP 429 and 503 responses and CloudKit `THROTTLED`/`RETRY_LATER` answers per cycle, API calls and downloads together. Add `stats.rate_limited` to the report and the cycle log line. A one-time sync whose only failures were rate-limited exits 6. | M | Low-medium | Report field (schema v9, additive); exit code; changelog | Yes: report schema and exit code |
| 2c | Metrics textfile for one-time runs. | | | | Defer: `health.json` and `[report].json` cover one-time runs, and #1058 limits new metric surface |
| 2d | Run summary on stdout. | | | | Defer: `[report].json` is the machine-readable summary |

A separate "needs a new sign-in" code would only rename exit 3. After 2a, 3 means exactly that.

### P3. Throttling (gap 4)

| Item | Change | Effort | Risk | Surface | Gated |
|---|---|---|---|---|---|
| 3a | Doc: a "When iCloud is busy" section in `docs/how-sync-works.md`, covering what is retried, how often, `Retry-After`, failed-copy retry timing, `threads` and `bandwidth_limit`, and what the user sees. Link it from `configuration.md` (`threads`) and `monitoring.md`. Written after 3b and 3c so it describes the final behavior. | S | None | Docs | No |
| 3b | Honor `Retry-After` up to its own 120 s cap on API calls. Today `Backoff::after_failure` clamps it again to the 60 s backoff cap. | S | Low | None | No |
| 3c | Honor `Retry-After` on file downloads: carry the header in `DownloadResponse` and use it for the next attempt's delay, capped at 120 s. | S-M | Low | None | No |
| 3d | Adaptive concurrency (fewer parallel downloads after a 429 or 503). | M-L | Medium | | Defer: no evidence that 10 threads trip Apple's limits. 2b collects that evidence first |
| 3e | Read CloudKit's body `retryAfter`. | S | Low | | Defer: no evidence Apple's web API sends it |

### P4. Benchmarks (gap 1)

| Item | Change | Effort | Risk | Surface | Gated |
|---|---|---|---|---|---|
| 4a | Move `FakeICloud` and `Fixture` from `tests/kill_recovery.rs` to `tests/common/fake_icloud.rs`, and count requests by endpoint. | S | Low | Tests only | No |
| 4b | `tests/bench.rs` (feature `__test_kill_points`, `#[ignore]`, release build) runs the real binary against a synthetic library of N photos of a set size. It times a first sync and a no-change sync, and records listing time (to the last page served), MB/s, photos/s, peak RSS from `wait4` rusage, and requests by endpoint. It prints a Markdown table and writes `target/bench.json`. `just bench [N] [SIZE]` runs it. Not part of `just gate`. | M | Low | `justfile` only | No |
| 4c | Live mode: run `kei sync` under `/usr/bin/time` against an isolated live fixture and read `report.json`. | S | Low | | Needs live authorization (AGENTS.md); runs only when you ask |
| 4d | `docs/performance.md`: one table with hardware, library size and kei version. It says the offline numbers measure kei's own overhead, and real speed is set by Apple. It quotes the live listing pace (about 6 minutes for 40k records, #1142) with its date until 4c replaces it. Link it from the README's "A large library can take hours". | S | None | Docs | No |

### P5. Album copies (gap 6)

| Item | Change | Effort | Risk | Gated |
|---|---|---|---|---|
| 5a | Doc in `configuration.md` and the README: switching to `albums = ["none"]` after the first sync downloads every photo again into date folders. The album copies stay on disk, `kei verify` lists them as no longer selected, and you can delete them yourself (#1258). | S | None | No |

### P6. Upgrades (gap 5) and doc nits

| Item | Change | Effort | Risk | Gated |
|---|---|---|---|---|
| 6a | Doc: in `docker.md` "Upgrade the image" and `upgrade.md`, say that a newer kei may update the state file so an older kei refuses it. The backup from step 3 is the only way back. | S | None | No |
| 6b | Automatic copy of `<account>.sync.db` before a numbered schema step. | M | Medium (state write path) | Yes. Defer: `dev/0.31` has no schema step |
| 6c | Fix the security-key link in `sign-in.md` (#221 points to #214, which doesn't exist), and reopen or relabel #21 (SMS was never built). | S | None | No (issue changes are yours to make) |

### Proposed order

1a, 3b, 3c, 3a, 5a, 6a, 6c-doc, then 4a, 4b, 4d. 1b, 1c, 2a and 2b wait for approval. Each group is one PR into `dev/0.31`, with a changelog entry where users would notice.

## Done

One PR into `dev/0.31`, one commit per item: 1a, 3b, 3c, 1b, 1c, 2a, 2b, 3a, 5a, 6a with the 6c doc fix, 4a, 4b and 4d.

Changes from the plan:

- 1c removed the 10-minute limit instead of raising it. A watch-mode wait for a two-factor code now lasts until a code arrives, with an hourly reminder in the log. `/healthz` answers before sign-in in every watch mode. A stop ends the wait at once only without a terminal, as in Docker, because a prompt on a terminal would block the shutdown.
- 2b counts busy refusals in the API retry loop and the download retry loop, not per HTTP response, so the sync-core test harness sees them too.
- 4b reads peak memory from the child's `VmHWM` on Linux. `wait4`'s `ru_maxrss` carries the test process's memory, which holds every photo, across `exec`.

Still open: 2c (metrics textfile), 2d (stdout summary), 3d (adaptive concurrency), 3e (CloudKit body `retryAfter`), 4c (live benchmark, needs live authorization), 6b (automatic state copy before a schema step), and the issue changes in 6c (#221, #21).
