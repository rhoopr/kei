# kei tests

## Test workflow

Use focused tests while you work, and run live tests only when they are relevant and authorized. CI runs the rest: every PR runs the Linux suite, plus macOS and Windows when it changes platform-sensitive code, and pushes to main run everything. See [CI qualification](../docs/dev/ci.md).

The [contribution rules](../CONTRIBUTING.md#tests) say where a test belongs and what a behavior change needs. This guide covers the suites, how to run them, and the [state-transition proof](#state-transition-proof).

## Running

| Purpose | Command |
|---------|---------|
| Focused iteration | `just test fast` or `just test PATTERN`. Default features; not a complete gate. |
| The full offline gate | `just gate`: static checks, and the all-feature and no-default suites. |

`cargo test FILTER` passes when FILTER matches nothing. `just test PATTERN` goes through `scripts/require-tests.sh`, which fails with status 2 when no test ran (a match that is only ignored tests counts as none). `tests/branch_static.rs` keeps it wired in.

### Commands

```sh
just test fast                  # offline unit tests + cli, behavioral and service_cli
just test                       # all-feature offline tests
just test offline               # all-feature and no-default suites, as in just gate
just test live                  # live sync + state_auth + import-existing against iCloud (runs all, then fails)
just test live-shell            # discovered live shell suites
just test live-smoke            # release-binary live CLI/import smokes
just test concurrency           # shell: concurrent/resume/partial-fail
just test state                 # shell: saved-position + planning-fingerprint rules
just test docker                # shell: Docker container scenarios
just test docker-full           # Docker build, PUID, multiarch, CLI/default-command smokes
just test PATTERN               # passes through to cargo test PATTERN
just static-checks              # fmt, clippy, docs, dependency policy, lint, contracts, typos
just gate                       # static checks + offline behavior tests
just release-local              # authorized local release provider prerequisites
```

`just test offline` clears inherited account, credential and config-path variables in its child process, so offline fixtures cannot use a live account loaded from `.env`.

Without `just`, run the raw commands:

```sh
cargo test --lib --test cli --test behavioral --test service_cli
KEI_LIVE_SKIP_CREATED_BEFORE=2025-01-01 cargo test --all-features --no-fail-fast --test sync --test state_auth --test import_existing_live -- --ignored --test-threads=1
./tests/shell/concurrency.sh
```

## Test catalog

Everything under `tests/` is a Rust integration target, a helper, a fixture, or a shell script for scenarios that are easier to set up from shell than from Rust.

### Offline

| Target | What it covers | Runs via |
|--------|----------------|----------|
| `cargo test --lib` | Unit tests, and the [sync core acceptance tests](#sync-core-acceptance-tests) | `just test fast` |
| `cli.rs` | Argument parsing with `Cli::try_parse_from`, and the setup wizard | `just test fast` |
| `behavioral.rs`, `behavioral/` | The real binary against a prepared state file: status, reconcile, config, accounts, support export | `just test fast` |
| `service_cli.rs` | The refused service commands and `kei service run --help` | `just test fast` |
| `media_fixtures.rs` | The [media corpus](data/README.md) manifest and files | `just test offline` |
| `branch_static.rs` | Packaging, migration guidance, docs and tooling (Linux only) | `just test offline` |
| `kill_recovery.rs` | The real `kei sync` killed at named points, then run again (`--features __test_kill_points`) | `just test`, `just gate`, every code PR |
| `bench.rs` | Benchmark of the real `kei sync` (`#[ignore]`). See [Performance](../docs/performance.md) | `just bench [PHOTOS] [SIZE]` only |
| `scripts/full-test/run_docker_puid_smoke.sh` | The Docker entrypoint: PUID/PGID drop, UID/GID repair and opt-out, symlink safety, `MALLOC_ARENA_MAX=2`, the root default and invalid values | `just test docker-full` |
| `scripts/full-test/run_docker_packaging_smoke.sh` | Docker build-context filtering, and the image healthcheck at default and custom ports. Needs host port 9090 free | `just test docker-full` |

Run `branch_static` directly when you change packaging, migration guidance, docs it reads or validation tooling.

### Live

These sign in to iCloud with a test account; see [setup](#setup-for-live-tests).

| Target | What it covers | Runs via |
|--------|----------------|----------|
| `sync.rs` | A bounded download, state, watch, reports and filesystem recovery | `just test live` |
| `state_auth.rs` | Status, `reset state`, verify, `import-existing`, and retry through ordinary sync | `just test live` |
| `import_existing_live.rs` | `import-existing` against real iCloud records | `just test live` |
| `shell/concurrency.sh` | `kill -9` during a download, concurrent runs, the partial-failure exit code, and SQL checks that every file on disk is one saved copy | `just test concurrency` |
| `shell/state-machine.sh` | A config change plans again without listing; `reset sync-token` and a rejected position list again without downloading again; a deleted file returns through `kei reconcile` | `just test state` |
| `shell/docker.sh` | `docker run`, watch mode with SIGTERM, and healthcheck probes inside the container | `just test docker` |
| `scripts/full-test/run_live_import_rehearsal.sh` | [Import rehearsal](#live-release-scripts) | `just test live-smoke`, `just release-local` |
| `scripts/full-test/run_live_released_upgrade.sh` | [Upgrade from the released binary](#live-release-scripts) | `just release-local` |

The three Rust targets also have offline tests, which run without `--ignored` in `just test offline` and `just gate`: shared helpers, the import fixture oracle, a removed flag, two imports at once, a selection that names nothing, and the notification script.

`scripts/qualify-released-upgrade.py` downloads released binaries but does not contact iCloud; see [the released upgrade](../docs/dev/ci.md#the-released-upgrade).

### Helpers

- `common/mod.rs`: shared Rust helpers (`require_preauth`, retries after rate limits). `common/fake_icloud.rs` is a local fake iCloud for the real binary that counts requests by endpoint. `common/live_selection.rs` builds the bounded live selection.
- `shell/lib.sh`: shared shell helpers. `shell/setup-default.py` drives the real setup wizard through a pseudo-terminal, with a temporary home and no keyring or Apple contact; `cargo test --test cli setup_enter_default` runs it on Unix.
- `data/`: [media fixtures](#media-fixtures), released schemas and configs.

## Sync core acceptance tests

`cargo test --lib sync_core::` drives whole cycles of the sync engine. `src/sync_core/tests.rs` serves a fake zone change feed, record lookups and smart-folder queries through `PhotosSession`, and file bytes from a local HTTP server. Each run opens the real state file again, so restart behavior is part of every test. Tests check files on disk, state rows and quiet later cycles. They cover:

- **Listing:** a first full listing, a new photo that needs only its own work, resuming an interrupted listing, and a rejected sync position.
- **Downloads:** an expired URL, replacement only of untouched files, and a download folder that is missing or emptied while saved copies are recorded there.
- **Placement:** stable album paths, departed copies that stay, photos waiting for their master, Shared Library stand-ins, smart folders and date ranges.
- **Missing details:** `dangling` covers records iCloud never sends or deletes for good. `faults` takes each field of each kind of record away in turn, before and after the first sync. Other photos must still be saved, and the affected one saved or reported. When kei starts to read a new field or record type, add it to the library there.
- **Files already there:** adoption, found and read-only copies kept until the user hands them over (#1048), a file two photos could own (#1321), and confirmed damage.
- **Upgrades** from a previous release's state.

`metadata_pass` checks the opt-in metadata pass: embedded writes after download that later cycles leave alone until iCloud changes the photo, sidecars with album names, locally edited copies left untouched, and kei's own bytes recognised after a simulated crash between publication and recording. `contract_temp_file_delete_requires_durable_ownership_a_replacement_published_before_a_crash_settles_its_displaced_copy` checks the same receipt for downloads, and that the old copy left at its staging path is removed. These tests, and others with "simulated" in their name, write the receipt and the file directly instead of stopping a process; the process-kill tests below stop the real binary.

`the_media_corpus_is_saved_byte_for_byte_then_stays_quiet` serves the 13 files of the [media corpus](data/README.md) as iCloud masters, the Live Photo as one still-and-motion pair, and saves them through the real planning, download and publication path. Every saved file must match its manifest SHA-256 and the hash kei recorded, and a cycle on the reopened state downloads nothing.

The user guarantees in the [contract catalog](../docs/dev/architecture.md#user-guarantees) each have a `contract_…` test. `contract_failed_copy_never_blocks_others_due_failures_and_new_work_share_a_cycle` keeps more failing copies than one page of the work queue and checks that every due failure is tried in the same cycle as new photos and new versions, and that a failure waiting out its backoff holds nothing up.

## Pins for what users rely on

Three checks make a change users would notice show up in review. Each can be changed on purpose; [CI: the public surface file](../docs/dev/ci.md#the-public-surface-file) and [the v0.30.0 baseline](../docs/dev/ci.md#the-v0300-baseline) say how.

- `cargo test --lib public_surface` compares `tests/data/public-surface.txt` with the commands, flags, config keys, exit codes, metrics and output fields in the code. A PR that changes the file needs a `CHANGELOG.md` entry.
- `sync_core::tests::paths::the_planning_fingerprint_changes_only_on_purpose` stores the planning fingerprint for four fixed configs that between them use every value of each setting it covers. A changed fingerprint makes every user's next sync plan the whole library again.
- The `baseline` pin in `scripts/ci/upgrade-pins.json` runs the released v0.30.0 binary and then the candidate with `tests/data/baseline-v0300-config.toml`, unchanged (`scripts/qualify-released-upgrade.py`). The `legacy` pin does the same upgrade from v0.26.0, the last release that kept its state in `<account>.db`.

## Process-kill recovery

`cargo test --features __test_kill_points --test kill_recovery` runs the real `kei` binary against a local fake iCloud (`tests/common/fake_icloud.rs`). A saved session and a fresh validation cache that names the local server as the CloudKit endpoint stand in for sign-in, so no Apple endpoint is contacted.

The private, test-only `__test_kill_points` feature adds named points (`src/kill_point.rs`, chosen with `KEI_TEST_KILL_AT`) and lets download URLs use a loopback HTTP server. Without the feature the target is not built and the points compile to nothing. At the chosen point kei writes a marker file and stops. The test then:

1. kills it with SIGKILL on Unix or TerminateProcess on Windows;
2. runs it again normally;
3. checks the files, the state rows, temporary files and an unchanged repeat run.

The cases cover downloads, replacements by a new version, metadata rewrites, listing pages, schema steps, an upgrade's build, rename and cleanup, `kei reset state`, and a moved download folder. On Linux, `KEI_TEST_FORCE_MOVE_ASIDE` also runs replacements the way filesystems that cannot swap two files need.

`cargo test --all-features` includes the target, so CI runs it for every code PR. On Linux, `scripts/ci/named_tests.py` requires every `contract_` test, the kill cases included, to run and pass.

## Layouts, fallbacks and storage

`icloudpd_layout` stages libraries with icloudpd's own fixture names and sizes and runs the adopt-only cycle `import-existing` uses. A divergence from icloudpd's layout leaves a copy owed. Collisions under the default policy get `<stem>-<size><ext>` first, as icloudpd and earlier kei did.

`src/sync_core/state/tests.rs` and `src/sync_core/access.rs` unit tests cover the commit-with-position rule, plan application and account binding. `download::file::move_aside::tests::unsupported_rename_flags_take_the_move_aside_route` reruns the replacement tests with `renameat2` flags refused, so the move-aside fallback for filesystems such as NFS is exercised.

`sync_core::tests::storage_faults` holds four ignored Linux tests for a full volume, a download folder the user may not write to, a lazy unmount between cycles, and a full data folder. They need a volume prepared for them, so only the nightly storage matrix runs them: `bash scripts/ci/storage-matrix.sh faults` (Linux, passwordless sudo, not as root). The same script's `verified` and `unverified` modes run the publication, replacement, `fs_util` and `sync_core` suites on loop-mounted filesystems, and in the unverified tier on exFAT and localhost NFS and SMB shares; see [CI qualification](../docs/dev/ci.md#nightly-operation). Nightly runs `verified` and `faults`; the manual **Storage matrix (unverified)** workflow runs `unverified`. Do not run `unverified` on a machine you use: it replaces `/etc/samba/smb.conf`, adds a Samba user, restarts `smbd` and adds an NFS export. It refuses outside GitHub Actions unless `KEI_STORAGE_MATRIX_HOST_SERVICES=1`, and restores `smb.conf` and removes the export and the Samba user on exit.

## State-transition proof

Changes to durable configuration, filesystem paths, media publication,
metadata, SQLite state, retry work, or sync positions require a
state-transition proof through the production call graph. The test must cover
these stages:

1. **Initial durable state:** Use real SQLite and a `TempDir` where practical.
   Create the exact state and files that exist before the transition.
2. **Controlled mutation:** Change one config field, provider fact, local
   entry, or injected failure.
3. **Production cycle:** Enter through the normal production owner and its
   direct callers. Do not duplicate planning or finalization policy in the
   test.
4. **Durable outcome:** Assert concrete filesystem, SQLite, metadata, retry,
   and sync-position results. An empty destination proves only the empty case.
5. **Steady-state cycle:** Run the same configuration again. Assert no repeat
   reconciliation, duplicate file, orphaned state path, or repeated provider
   work.

Cover each applicable dimension: album, smart-folder, and unfiled passes;
single and companion media; absent, regular, conflicting, leaf-symlink, and
parent-symlink entries; metadata disabled and enabled; interruption; and
state-write failure. Keep the matrix proportional to the changed behavior.

`just gate`, line coverage, fuzzing, and fresh-workspace live tests are
supporting evidence. They do not prove a multi-cycle transition unless they
exercise the initial state, mutation, durable outcome, and steady-state cycle.
Reports must state whether the destination was empty, whether durable state
was pre-seeded, what changed between cycles, and whether an unchanged cycle
was checked.

## Media fixtures

The [fixture corpus guide](data/README.md) records the selected formats,
provenance, sanitization, independent encoders, SHA-256 manifest, size budget,
and production-path tests.

`tests/data/` holds real camera and encoder outputs, not hand-built containers,
so metadata writers are exercised against independently produced item maps.

| Fixture | Origin | Licence | Covers |
|---------|--------|---------|--------|
| `sample.heic` | iPhone capture | repository fixture | single `hvc1` primary, Exif item, thumbnail, no XMP |
| `apple-hdr-gainmap.heic` | [`johncf/apple-hdr-heic`](https://github.com/johncf/apple-hdr-heic/blob/master/tests/data/hdr-sample.heic), iOS 17.6.1 | MIT, reproduced in `tests/data/LICENSE-apple-hdr-gainmap` | `grid` primary over six tiles, HDR gain map, `idat`, and two XMP items |
| `white_1x1.avif` | [`libavif` encoder output](https://github.com/AOMediaCodec/libavif/blob/cbb391c194ee15cf9607e517c269ed99e6bf0197/tests/data/white_1x1.avif) | BSD 2-Clause, reproduced in `tests/data/LICENSE-libavif-white-1x1` | primary `av01` item with no XMP, exercising AVIF insertion |

`apple-hdr-gainmap.heic` is the multi-image case. Item 9 is the XMP describing
the primary image and item 11 describes the gain map, so a writer that picks
the wrong packet moves the photograph's rating and keywords onto the gain map.
Its primary is a derived `grid`, which also keeps the tiled layout covered.

Hand-built containers still appear in unit tests for layouts no real file
provides, such as item IDs above `u16` and deliberately malformed boxes.

## HEIF streaming allocation regression

`cargo test --lib heif_sparse_ -- --nocapture` exercises the production probe,
preparation, native Exif repair, XMP insertion/replacement, temporary validation,
and guarded publication on generated 1 MiB and 128 MiB sparse HEIF containers.
A test-only `System` allocator wrapper measures per-thread net live Rust heap
growth and the largest actual allocation. Both remain below fixed byte limits,
and the larger input may add at most 64 KiB of peak heap growth. This proof has no
wall-clock threshold and does not claim RSS or C++ toolkit allocation coverage.
Streaming fingerprint checks and markers across the copy-buffer boundary, hole,
and tail independently verify retained media ranges.
A metadata-limit refusal is classified by `classify_heif_metadata_limit` and
its unit test. No sync-level test currently checks that such a refusal keeps
the copy's metadata owed across reopens; the test that did was removed with
the previous engine in #1141 ([#1048](https://github.com/rhoopr/kei/issues/1048)
tracks a replacement).
The sparse containers validate metadata and ISO-BMFF preservation,
not codec playback or authenticated account behavior. The test runs in the ordinary XMP
library suite and needs no credentials or stored media fixtures.

## Manifest export allocation ceiling

`cargo test --lib commands::manifest` exports generated states of 2,000 and
20,000 copy rows, with carried-over copies and deleted photos, through the
production `write_manifest` path in both formats. The test-only allocator from
the HEIF section measures net live Rust heap growth on the exporting thread:
each export stays below 32 KiB, and the larger state may add at most 4 KiB.
SQLite's page cache is C allocation and is not counted. The same suite checks
that JSON written row by row has the bytes the whole list pretty-printed at
once had, and that the first failed write ends the export with an error.
`manifest_stops_with_an_error_when_its_reader_goes_away` in the behavioral
target closes the real binary's stdout mid-export and expects exit status 1
without a panic.

## Fuzzing

Coverage-guided fuzz harnesses live under `fuzz/`, not `tests/`. They're
opt-in (nightly + cargo-fuzz), excluded from `just gate`, and run via
`just fuzz`. See [`fuzz/README.md`](../fuzz/README.md).

## Setup for live tests

1. Copy `.env.example` to `.env` at the repo root (gitignored) and fill in the test account. Use the account's own password; [app-specific passwords do not work](../docs/sign-in.md).

2. Sign in once to seed the session directory. The live tests read `./.test-cookies`, or `ICLOUD_TEST_COOKIE_DIR` when it is set. `just dev login` signs in to `~/.config/kei` instead.

   ```sh
   set -a; source .env; set +a
   KEI_DATA_DIR=.test-cookies cargo run -- login
   ```

   This prompts for a 2FA code and writes session tokens. Redo only when
   the session expires (typically months).

3. Set `KEI_LIVE_SKIP_CREATED_BEFORE` to a fixed `YYYY-MM-DD` date that at least one photo in the personal library was taken after, for example `KEI_LIVE_SKIP_CREATED_BEFORE=2025-01-01 just test live`. Every selected photo from that date on can download, so choose it narrowly. An unset, invalid or rolling value fails before anything contacts iCloud. `just release-local` sets the date itself, to 14 days before the run starts, and clears `KEI_LIVE_SKIP_CREATED_AFTER`.

### The shared listing

A first sync lists the whole library whatever the date bounds: about six minutes on a 40k-record account. So the library is listed once into scratch state, with a selection that matches no photo, and each test gets its own copy of that catalog (`require_preauth`, `kei_seed_listed_state`). A test's first sync then reads only the changes since, and plans the whole library for its own selection and download folder.

- The local release run lists once, in the `live_listing` phase, and passes the listing to every later live phase through `KEI_LIVE_LISTED_STATE_DIR`. Outside it, each Rust live test binary and each shell suite lists for itself.
- The release run keeps the listing's state database, without its session files, in `KEI_LIVE_LISTING_CACHE_DIR`, so the next run catches it up. A kept listing is replaced by a listing from the start when its schema differs from `SCHEMA_VERSION` in `src/sync_core/state.rs`, it fails SQLite's quick check, or its catch-up fails.
- Tests of first-listing behavior use `require_preauth_fresh` or fresh state and pay the full listing.
- The shared session directory never holds sync state.

Live commands time out after 30 minutes. Passwords reach `kei` through `--password-file` or the environment, never the command line, so a failed command never prints them.

### The live selection

General live tests read the selectors in `tests/data/live-selection.toml`: albums `none`, unfiled enabled and the personal library. Rust and shell helpers add `[filters].skip_created_before` from `KEI_LIVE_SKIP_CREATED_BEFORE` to each generated config, and an inclusive `skip_created_after` from the optional `KEI_LIVE_SKIP_CREATED_AFTER`. Empty, malformed or inverted dates fail before signing in. Rust scenarios may narrow the interval but cannot widen it. No named album, filename or media format is required.

The listing step is also the preflight: a filename-only run against a copy of the listed state reports the eligible count, and fails on an empty selection without downloading media. A passed check is recorded beside the listing with the filters it covered, so later phases with the same selection skip it.

Exact content checks use the [bundled corpus](data/README.md).

### Live release scripts

- **`scripts/full-test/run_live_import_rehearsal.sh`** - live mini rehearsal
  for the TOML-first import path: seed a tiny real tree, import it into
  separate state, and verify that the import records the seed's exact
  copies, a repeat dry-run finds them recorded, and a following sync neither
  downloads nor adopts. `just test live-smoke` runs this after the
  release-binary live CLI smokes.
- **`scripts/full-test/run_live_released_upgrade.sh`** - live upgrade from the
  `stable` pin in `scripts/ci/upgrade-pins.json`. The released binary, checked
  against the pin and the release's checksums, syncs the bounded selection
  into fresh state with its default config. The candidate must refuse that
  config without writing state, dry-run the upgrade without changing files
  or what the state records, download exactly what the dry run counted while keeping every
  file the released binary saved, download nothing on two repeats, and pass
  `verify --checksums`. For a stable release whose config has no version,
  such as v0.26.0, the dry run must count at least one edit, so the live
  dates must include an edited photo. The released binary reuses a copy of
  the test session; if it cannot, sign it in once with that release. Set
  `KEI_RELEASED_UPGRADE_ASSETS=DIR`, with `DIR/<tag>/` holding the archive and
  `SHA256SUMS.txt`, to skip the download. `just release-local` requires it.

## Portability

Every environment-specific value is read from an env var. No account
details are baked into test code.

| Variable | Default | Purpose |
|----------|---------|---------|
| `ICLOUD_USERNAME` | required | Apple ID email |
| `ICLOUD_PASSWORD` | required | Apple ID password |
| `ICLOUD_TEST_COOKIE_DIR` | `./.test-cookies` | Pre-authenticated session dir |
| `KEI_LIVE_SKIP_CREATED_BEFORE` | required for live sync fixtures; `just release-local` sets 14 days before the run | Explicit fixed `YYYY-MM-DD` lower capture-date bound, written as `[filters].skip_created_before`; no rolling or count fallback |
| `KEI_LIVE_SKIP_CREATED_AFTER` | unset | Optional inclusive fixed `YYYY-MM-DD` upper capture-date bound, written as `[filters].skip_created_after`; must not precede the lower date |
| `KEI_DOCKER_IMAGE` | `kei:latest` | Docker image under test |
| `CARGO_TARGET_DIR` | `./target` | Cargo build directory. Full-test shell and live phases use release artifacts from this directory. |
| `KEI_TEST_ROOT` | `~/kei-testing` | Root for everything the local release and shell harnesses write: run records, logs, scratch state and downloads. The defaults below sit under it. |
| `KEI_FULL_TEST_TMPDIR` | `$KEI_TEST_ROOT/local-release/tmp` | Temporary directory for the local release run's child processes. |
| `KEI_TEST_SCRATCH_DIR` | `$KEI_TEST_ROOT/shell-tests` | Base dir for standalone shell-suite scratch; the local release run uses `$KEI_TEST_ROOT/local-release/shell` |
| `KEI_LIVE_LISTED_STATE_DIR` | unset | Set by the local release run to `$KEI_TEST_SCRATCH_DIR/listed-state-run`: one listing and selection check shared by every live phase, removed when the run ends. Rust live tests fail fast if it is set without a passed check for the current selection. |
| `KEI_LIVE_LISTING_CACHE_DIR` | unset | Set by the local release run to `$KEI_TEST_ROOT/live-listing-cache` unless already set: the listing's state database (mode 0600, named for the account) kept between runs and caught up instead of listed again. Set it empty to list from the start. |
| `KEI_FULL_TEST_MIN_FREE_MIB` | `4096` | Free space `check_prereqs.sh` requires in `TMPDIR` and `KEI_TEST_SCRATCH_DIR`; less skips the live phases at the start of the run. |
| `KEI_IMPORT_FIXTURE_DIR` | `$KEI_TEST_ROOT/import-fixture` | Parent directory for isolated import fixture runs retained for failure inspection |

`just test live` uses the shared bounded selection. Cookie dir falls through
to the harness default (`./.test-cookies`); set `ICLOUD_TEST_COOKIE_DIR` to
override it. Test state and download directories are isolated.

### Loopback-bound tests

Some offline unit tests bind `127.0.0.1` for wiremock or the metrics HTTP
server. Those tests probe loopback binding first and return early only when the
host rejects the bind with a permission error. Normal CI hosts still run the
tests strictly; restricted sandboxes get an explicit skip line instead of a
false bind failure.

## Rate limits

Apple returns HTTP 503 when its auth endpoint is hit too fast. If that
happens:

- Wait 10-15 minutes before retrying.
- Keep `--test-threads=1` for every auth suite.
- Run live suites one at a time. They share one session and its lock.

## Service testing contract

kei no longer installs or queries services; supervisors own that (see
[background sync](../docs/background-sync.md)). Automated coverage:

- `tests/service_cli.rs`: `kei install`, `kei uninstall` and
  `kei service status`, with any of their old flags, are refused with exit
  status 2 and a pointer to the background-sync guide, before any config,
  state or log file is created. `kei service run --help` keeps the runtime
  sync flags, and a `[watch].pid_file` setting stops `kei service run`
  before it starts.
- `src/cli/tests/` unit tests: the same refusals through `parse_cli_with_sources`,
  unrelated unknown subcommands keep clap's message, and
  `kei service run --config` still parses.
- Docker packaging defaults to `kei service run` so containers keep the
  24-hour watch fallback when `[watch].interval` is unset.

The unit, plist and Task Scheduler examples in the guide are documentation.
No test starts them under a real service manager.
