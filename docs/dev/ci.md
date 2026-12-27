# CI qualification

## Workflow ownership

| Trigger | Workflow | Owns | Does not own |
|---------|----------|------|--------------|
| PR | **PR baseline** | The required merge gate. | Replaying the full matrix or heavy qualification. |
| Push to `main` | **Rust CI** | Deterministic platform suites, no-default-feature checks, copies stress, docs, and dependency policy. | Timed advisory or fuzz checks; release artifacts. |
| Daily | **Nightly qualification** | The current advisory database, fuzz samples, unused dependencies, release-mode canary, released upgrade, storage matrix, and incidents. | Replaying the full suite; building candidates. |
| Tag or manual | **Heavy qualification** | Self-contained release evidence, archives, containers, and the receipt. | Scheduled regression. |
| After a PR, main, qualification or release run | **Lost runner retry** | Re-running jobs GitHub never gave a machine. | Any other failure; nightly runs. |
| Weekly or manual | **Tool version bump** | One pull request moving the tool pins in `mise.toml` to releases at least seven days old. | Action pins, which Dependabot updates; the Rust toolchain. |

Lint and helper tool versions live in `mise.toml`; every workflow installs from it. `scripts/ci/test_tool_pins.py` fails when a workflow pins a tool elsewhere or the Rust toolchain pins disagree. The bump workflow opens its pull request with the `TOOL_BUMP_TOKEN` secret, a fine-grained token for this repository with Contents and Pull requests read/write.

## PR baseline

[PR baseline](../../.github/workflows/pr.yml) runs for every PR, including drafts, on each push. Editing the title or description runs nothing. Its **Route** job compares the PR merge commit with its base and applies the one rule in [`scripts/ci/routing.py`](../../scripts/ci/routing.py):

| Route | When | Jobs |
|-------|------|------|
| Docs-only | Every changed file is Markdown, under `docs/` or `assets/`, or `LICENSE`; none was deleted; and none is a doc a Rust test reads. | Quality only. |
| Platform-sensitive | The PR changes [platform-sensitive files](#platform-sensitive-changes). | All jobs, with **Tests** on Linux and Windows, and **macOS (not required)**. |
| Anything else | | All jobs, with **Tests** on Linux only. |

No trigger filter, label or repository variable selects work, so `CI` reports on every PR. Clippy, No default features and Tests start after Route, which only reads two commits.

| Job | What it checks |
|-----|----------------|
| Quality | Rust formatting, shell/Python/workflow lint, typos, the safety contract catalog, workflow hardening, CI policy tests, and a changelog entry for any change to the [public surface file](#the-public-surface-file). |
| Clippy | `cargo clippy --locked --all-targets --all-features -- -D warnings`, then `cargo check --locked --release`. The release check catches code that only debug and test builds use, which a release build under `-Dwarnings` rejects. Main runs the same check. |
| No default features | `cargo clippy --locked --all-targets --no-default-features -- -D warnings`, then `cargo test --locked --no-default-features`, as on `main`. This is the build for platforms without the C++ toolchain the XMP library needs. |
| Tests | The complete offline suite, `cargo test --locked --all-features`, from [platform-tests.yml](../../.github/workflows/platform-tests.yml). It includes the process-kill recovery target, `tests/kill_recovery.rs`, and the tests that read docs. Some tests run `just`, so the job installs it. On Linux, the [required tests check](#required-tests) follows. |
| macOS (not required) | The same suite on macOS, for platform-sensitive changes. `CI` does not wait for it. |

Branch protection requires `CI`. It passes only when Route and every job Route selected, except macOS, succeed for the PR merge commit; a failed or missing Route fails it. New runs supersede old runs for the same PR. The target is seven minutes from PR update to the required result for 90% of updates without platform-sensitive changes. PRs with them also wait for the Windows suite. Track cold and warm builds, code-changing PRs and platform-routed PRs separately.

GitHub is often short of macOS machines, so a PR can be merged before its macOS result arrives. Look at that result first when the PR changes how files are published or replaced. The push to `main` runs the macOS suite again, so a macOS-only failure merged early shows up there.

### Docs that tests read

Some Rust tests check the docs, so an edit to one of these runs the build jobs: `CONTRIBUTING.md`, `tests/README.md`, `tests/data/README.md`, `.github/pull_request_template.md`, `docs/upgrade.md`, `docs/migration-from-icloudpd.md`, `docs/background-sync.md`, `docs/backup-maintenance.md`, `docs/monitoring.md` and `docs/dev/sync-core.md`.

`routing.py` lists the tests in `DOC_TESTS` and the docs in `DOC_TEST_INPUTS`. A new test that reads a doc belongs in `DOC_TESTS`. `test_routing.py` fails when those tests name a doc missing from the list, or a Markdown file that does not exist.

### Platform-sensitive changes

These run the suites on macOS and Windows too, the same jobs pushes to `main` run:

- file publication or replacement: `src/download/file.rs`, `src/download/file/`;
- any owner file a row of the [safety contract catalog](architecture.md#safety-contract-catalog) lists, in the base or the PR's version;
- a metadata writer: `src/download/metadata.rs`, `src/download/metadata/`, `src/download/heif.rs`, `src/download/heif/`, `src/download/metadata_pass/`;
- a Rust file that has, before or after the change, `cfg(windows)`, `cfg(unix)`, `target_os`, `target_family`, `target_env` or `target_vendor` code, or a `std::os::unix`, `windows`, `macos`, `linux` or `wasi` path;
- any `Cargo.toml`, `Cargo.lock` or `build.rs`, and `.github/workflows/`;
- the Task Scheduler guide and its check: `docs/background-sync.md`, `scripts/ci/check-task-scheduler.ps1`.

Two jobs check more than the suite:

- **Windows** first runs `scripts/ci/check-task-scheduler.ps1` in Windows PowerShell and PowerShell 7. It registers the task from the [background sync guide](../background-sync.md#windows) exactly as written, with a stand-in program and task name, checks what Task Scheduler stored, and removes the task without starting it.
- **macOS** then mounts an exFAT disk image and runs `kei sync` with its download folder there. The sync must stop before signing in with exit status 1 and the exFAT message, without creating the folder, the state file or any `.kei-tmp` file.

### Required tests

On Linux, [`scripts/ci/named_tests.py`](../../scripts/ci/named_tests.py) reads the suite's output. It fails unless all of these passed, so renaming, ignoring or `cfg`-dropping one does not go unnoticed:

- every `contract_` test defined in `src/` and `tests/`;
- resuming an interrupted listing, and a plain download;
- the [public surface file](#the-public-surface-file) and planning fingerprint pins;
- `validation::maintenance_refresh_example_accepts_complete_sweep`.

A required test built only for another platform is listed in `NOT_ON_LINUX` in that script. An entry there that no longer exists, or that ran on Linux, fails the check. So does a test that skipped because the host refused a loopback bind. `main` runs the same check. To run it locally:

```sh
cargo test --all-features 2>&1 | tee suite.log
python3 scripts/ci/named_tests.py suite.log
```

### The public surface file

[`tests/data/public-surface.txt`](../../tests/data/public-surface.txt) lists what people script against: every command and flag with its values, default and environment variable, every config key, the exit codes, the notification script's events and variables, the `/metrics` series, and a `kei manifest` row, a `health.json` and a sync report with every field present. The test in `src/public_surface.rs` renders the same text from the code and fails when the two differ. A rename, a removed flag or a dropped report field then shows up as a diff of that file in review.

kei is pre-1.0 and may change any of these on purpose. To do that:

1. Run `KEI_UPDATE_PUBLIC_SURFACE=1 cargo test --lib public_surface` and commit the file.
2. Add a `CHANGELOG.md` entry that says what changes for users. Quality runs [`scripts/ci/surface_changelog.py`](../../scripts/ci/surface_changelog.py), which fails a PR that changes the file and not `CHANGELOG.md`.

The file does not cover help text, log lines, the meaning of a setting, or environment variables kei reads outside the command line, such as `ICLOUD_USERNAME` and `KEI_DATA_DIR`.

Two pins cover what the file cannot. `sync_core::tests::paths::the_planning_fingerprint_changes_only_on_purpose` stores the planning fingerprint for four fixed configs: a change to it makes every user's next sync plan the whole library again, so change the stored values only when that is intended. `src/sync_core/plan_fingerprint.rs` writes the fingerprint from a named list of settings, so renaming a field or variant does not change it, and a new field does not compile until it is listed there. [The v0.30.0 baseline](#the-v0300-baseline) proves a v0.30.0 config and state still work.

### Jobs that never got a machine

When hosted machines are short, mostly macOS on Apple silicon, GitHub cancels a job that has waited 15 minutes for one. The job ran nothing. On `main` and in release runs the result check then fails; on a PR only the macOS job does. [Lost runner retry](../../.github/workflows/lost-runner-retry.yml) then re-runs it on the same machine type, up to five attempts in all, and waits for each. The rule is in [`scripts/ci/lost_runners.py`](../../scripts/ci/lost_runners.py). It does nothing when any job failed or was cancelled for another reason, or when the PR has a newer push or is closed. After the fifth attempt, re-run the failed jobs by hand.

It covers **PR baseline**, **Rust CI**, **Heavy qualification** and **Release**. A release run whose lost jobs pass on a re-run goes on to publish, as it would after a re-run by hand. GitHub starts the workflow only from `main`, so a change to it takes effect once merged there.

## Broader checks

**Pushes to `main`** run the full Linux, macOS and Windows offline suites, Linux no-default-feature checks, copies stress, docs, the dependency policy and a fast `cargo-machete` unused-dependency check. One **Static checks** job runs the commands of the PR Quality job. Each commit on `main` gets its own run; a later push does not cancel it. A manual **Rust CI** dispatch runs only the shared checks.

**Heavy qualification** runs on release tags and on manual dispatch, for example to qualify a feature branch before merging. On top of the shared checks it runs the nightly-toolchain `cargo-udeps` analysis instead of `cargo-machete`, a [fuzz corpus replay](#fuzz-corpus-replay), optimized tests, the [released upgrade](#the-released-upgrade), five release archives and two container architectures. It has no timer, because the push suite and nightly already cover the same commits. Release tags always rerun it on the release commit and also need [local evidence](#local-release-prerequisites) before publishing. Neither a nightly result nor a manual rehearsal qualifies a different commit.

The Linux archives are built in a Debian 12 container, because a Linux program can need a glibc as new as the one it was built with. The **Distributions** jobs then start each archive on every system `DISTRIBUTIONS` lists in [`scripts/ci/artifact.py`](../../scripts/ci/artifact.py), and a system it does not start on blocks the release. Keep that list and [the install guide](../install.md#release-archives) the same.

Coverage is a local diagnostic (`just cov`); CI does not run or gate on it.

### The released upgrade

This check upgrades state that released kei binaries wrote. Heavy qualification and nightly run it, and a failure blocks the release. No step contacts iCloud.

[`scripts/ci/upgrade-pins.json`](../../scripts/ci/upgrade-pins.json) names each release with its Linux x86_64 archive, the archive's SHA-256 and its `--version` output:

| Pin | Release |
|-----|---------|
| `stable` | The latest stable release. |
| `beta` | The newest prerelease, a beta or a release candidate. |
| `baseline` | [v0.30.0](#the-v0300-baseline). |
| `legacy` | [v0.26.0](#the-v0260-legacy-pin). |
| `schema` | One for each release whose schema is checked in under `tests/data/`: v0.24.0, v0.30.0-beta.3 and v0.30.0-beta.4. |

[`scripts/qualify-released-upgrade.py`](../../scripts/qualify-released-upgrade.py) then:

1. Downloads each archive and its `SHA256SUMS.txt` with `gh release download`, and stops unless the archive matches both.
2. Runs each released binary, with the network disabled in a Linux namespace, to create its state. For a `schema` pin, that state must match the pin's `schema_file` exactly, because the default gate seeds upgrade tests from those files.
3. For the other pins, checks that the released binary's `verify --checksums` reports every copy verified and names an externally edited one.
4. Upgrades that state with the candidate, runs a first `reconcile` and `verify --checksums` cycle, and repeats it twice with no change allowed (`tests/behavioral/released_upgrade.rs`). No candidate command may leave `-wal` or `-shm` files beside the previous release's state file.

Run it locally with `--assets DIR`, where `DIR/<tag>/` holds the two downloaded files.

### The v0.30.0 baseline

The `stable` and `beta` pins move with each release, so they only prove an upgrade from the release before. The `baseline` pin stays on v0.30.0. It proves that someone still on v0.30.0 can install the candidate and run it with no other step.

The baseline uses [`tests/data/baseline-v0300-config.toml`](../../tests/data/baseline-v0300-config.toml), which sets every setting v0.30.0 has. v0.30.0 creates state with that config. The candidate must then read the same settings from the file as v0.30.0 did (`kei config show`), use the state v0.30.0 saved, owe no download v0.30.0 did not owe, and leave the config file as it is.

When the baseline fails, the candidate breaks v0.30.0 users. Fix the candidate unless the break is intended. For an intended break, in the same PR:

1. Add a `CHANGELOG.md` entry that says what v0.30.0 users must do, and update [the upgrade checklist](../upgrade.md).
2. Change the expectation in `tests/behavioral/released_upgrade.rs` to match what the candidate now does with the v0.30.0 config or state. Do not edit the config file to make the candidate pass.

Move the baseline to a later release only when kei stops supporting a direct upgrade from v0.30.0, and say so in the changelog. `scripts/ci/test_upgrade_pins.py` names the baseline's tag, so moving it is a visible change.

### The v0.26.0 legacy pin

v0.26.0 is the last release that kept its state in `<account>.db`. Every later release keeps it in `<account>.sync.db`, so once the `stable` pin moved to v0.30.0 no moving pin upgraded from the old file. The `legacy` pin stays on v0.26.0 and keeps that upgrade in qualification: v0.26.0 creates and checks its state, and the candidate builds the new state from it and repeats quietly.

Remove the pin only when kei stops supporting a direct upgrade from v0.26, and say so in the changelog. `scripts/ci/test_upgrade_pins.py` names its tag.

### Fuzz corpus replay

Release qualification does not search for new fuzz inputs; nightly does. Its **Fuzz corpus replay** job first requires a nightly on `main` whose **Seeded fuzzing** job passed in the last 7 days. If none did, run **Nightly qualification** on `main`, wait for fuzzing to pass, and rerun the job. It then restores nightly's `fuzz/corpus` cache and runs every saved input and checked-in seed once on the release commit (`FUZZ_REPLAY=1`). It never saves the cache. The replay runs in parallel with the optimized library tests, and must pass before release artifacts can be published.

## Local release prerequisites

When a maintainer explicitly requests a release, run these local prerequisites
before starting release CI. Verify the configured isolated test account and
selected fixtures. Ask for input if those prerequisites are unavailable or
ambiguous. Never use an existing media/state tree as disposable test data. An
ordinary PR or CI rehearsal does not authorize credential-bearing checks.

1. Make sure `scripts/ci/upgrade-pins.json` names the latest published stable
   release (`stable`) and the newest published beta or release candidate
   (`beta`). If a release since the last update replaced either, change it in
   the release PR as [Changing an upgrade pin](#changing-an-upgrade-pin) says.
   Otherwise nightly has already run the check on `main`.
2. For the first release of a new minor version, such as v0.31.0, change the
   Docker image tag in `README.md`, `docs/docker-first-backup.md`,
   `docs/docker.md`, `docs/install.md` and `docs/migration-from-icloudpd.md`
   to the new `X.Y` in the release PR.
   `scripts/ci/test_quickstart_tags.py` fails while they name another minor
   version than a release's `Cargo.toml`.
3. Check out the release PR head with a clean worktree. Do not change it
   after qualification starts. You can run the next step while the PR's CI
   runs: evidence for a commit counts for any commit with exactly the same
   source tree, such as the squash merge of an up-to-date PR.
4. Run `KEI_RELEASE_LOCAL_AUTHORIZED=1 just release-local` on the prepared Linux host.
   The variable is the explicit authorization for credential-bearing checks;
   without it the recipe stops with exit status 64 before any phase runs.
   This builds the live CLI/container fixtures, then runs provider, shell,
   release-binary and import checks, and upgrades a bounded live selection
   that the `stable` pin's released binary saved
   (`scripts/full-test/run_live_released_upgrade.sh`). Every live phase
   selects the photos taken in the last 14 days: the run sets
   `KEI_LIVE_SKIP_CREATED_BEFORE` to the date 14 days before it starts and
   clears `KEI_LIVE_SKIP_CREATED_AFTER`, replacing any window you set. The test
   account needs at least one photo taken in that window, or the listing check
   fails before anything downloads. The live dates must
   include an edited photo when the stable pin's config has no version, as
   v0.26.0's did. It does not repeat the hosted offline
   suite. It requires working credentials and Docker; rootless Docker works. Retain the finalized
   report and private logs.
5. Check out the release commit and run
   `python3 scripts/ci/local_release.py record --repo rhoopr/kei --sha COMMIT --report REPORT`.
   The validator rejects missing, skipped, rate-limited, failed, or dirty-head
   evidence, and evidence from a commit whose source tree differs from
   `COMMIT`. If main moved and the trees differ, run release-local again. All discovered shell suites must pass.
6. Post only the redacted summary and report digest to the release PR. Do not
   upload private logs, credentials, provider identifiers, or local account paths.
7. As part of the authorized release, repeat the record command with
   `--publish --evidence-url COMMENT_URL`. The release gate accepts only the latest
   repository-owner status for that exact commit, no older than seven days.
8. Start the release only after those prerequisites pass. A tag starts heavy
   qualification. Do not dispatch Heavy qualification on the release branch
   first: every PR runs the offline suite and the release build check, and
   nightly runs the released upgrade and fuzzing. Manual
   dispatch of Release still rehearses publication without publishing, for
   changes to the release workflow itself.

The attestation is a maintainer trust boundary, not independent proof that local
commands ran. Keep the underlying evidence. A new commit requires a new run.
Nightly results do not replace this requirement.

### Changing an upgrade pin

Change only `stable` and `beta`. `baseline` and `legacy` stay where they are, and `stable` may name the same release as `baseline`. Keep one `schema` pin per `tests/data/released-*-schema.sql` file.

| Field | Value |
|-------|-------|
| `sha256` | The entry for `kei-linux-x86_64.tar.gz` in the release's `SHA256SUMS.txt`, checked against the downloaded archive. |
| `version` | The binary's `--version` output. |
| `state` | `legacy` (`<account>.db`) or `sync` (`<account>.sync.db`). |
| `schema` | The `PRAGMA user_version` the binary creates. |
| `config_version` | The value its config needs; `null` before v0.30. |
| `verified_label`, `changed_label` | The labels its `verify --checksums` prints for a verified count and a changed file. |
| `config_file` | `null`; only the baseline has one. |

Then run `python3 scripts/qualify-released-upgrade.py --download --scratch DIR` with `DIR` outside `/tmp`.

### Waiving local evidence

If a release must go ahead without passing local evidence, the repository owner
can waive it for one commit: explain why in a release PR comment, then run
`python3 scripts/ci/local_release.py waive --repo rhoopr/kei --sha COMMIT --reason "REASON" --publish --evidence-url COMMENT_URL`.
The reason is one line of at most 112 characters. It becomes the status
description, and the release log prints it. A waiver follows the same rules as
evidence: the latest status wins, and it expires after seven days.

## Release provenance

A release tag publishes GitHub build provenance for the five release archives and `SHA256SUMS.txt`, and for the `amd64` and `arm64` container image digests published by the tag-time release run. The archive step attests the candidate bytes after checksum generation and before upload. The tag-time container job attests the registry manifest digests it publishes. It does not attest version tags, stable aliases, or `latest`.

The resume path republishes retained images but does not create a new build-provenance attestation, because it is not their build run. If the original tag-time container attestation did not complete, the resume path does not fabricate one.

This is separate from the local release attestation in [Local release prerequisites](#local-release-prerequisites). The local record covers maintainer-run provider evidence for the release commit. Build provenance records the repository and workflow that produced the artifacts.

Verify a downloaded archive with:

```sh
gh attestation verify kei-linux-x86_64.tar.gz --repo rhoopr/kei
```

Verify a container image by digest with:

```sh
gh attestation verify oci://ghcr.io/rhoopr/kei@sha256:DIGEST --repo rhoopr/kei
```

Both commands need an authenticated `gh` client. Container verification also needs access to the GHCR image referenced by the digest.

After the next authorized release, verify the published provenance:

- Download one release archive and verify it with the archive command above.
- Verify one published container digest with the container command above.
- Confirm the GHCR attestations are retrievable.

This is a post-publication check, not a release gate.

## Nightly operation

`Nightly qualification` runs on `main` at 12:05 a.m. New York time every day. A manual dispatch on `main` uses the same six independent jobs, pinned to the event SHA:

- **Seeded fuzzing:** build every registered target and run each with its available seeds for 120 seconds per target, including on an unchanged commit. The job restores the `fuzz/corpus` cache from earlier nights and saves it after the run. Heavy qualification replays that cache and requires this job to have passed in the last 7 days.
- **Dependency policy:** enforce `deny.toml` every day, covering advisories from the current RustSec database, license allow lists, duplicate-version warnings, and source restrictions.
- **Unused dependencies:** run `cargo-udeps` on the pinned nightly toolchain. Main pushes run only the faster `cargo-machete` check, which misses some unused dependencies.
- **Optimized library tests:** run the all-feature release-mode library suite.
- **Released upgrade:** run `scripts/qualify-released-upgrade.py`, as release qualification does, so a break shows up days before a release instead of at the tag.
- **Storage matrix:** run the file and sync suites on real filesystems; see [below](#storage-matrix).

The six jobs must all succeed for the nightly incident reporter to signal recovery. Nightly does not build release candidates.

### Nightly incidents

A failed nightly opens one incident issue. Its first line names the jobs that
did not pass, for example `Nightly qualification failed: Seeded fuzzing.`
Incidents carry the `Bug` type and the `@infra`, `@test` and `nightly fail`
labels.

A failure identity is the workflow run and its attempt, and message text does
not identify a failure. An incident body records each finding with the jobs
that failed. The reporter reads open and closed bot incidents that start with
the trusted marker. Closing an incident acknowledges its recorded findings, so
the reporter does not refile them. Only one incident stays open. Later failures
are recorded on it without a comment, and closing it acknowledges those too. An
issue body changes only when a finding is missing, and repeated reports do not
add comments. Suppression changes notifications only; the nightly run still
fails.

The next passing nightly adds a comment and closes the incident. Incident
updates share the `nightly-incident` concurrency group, so they stay
serialized. Nothing checks that nightly ran at all: if GitHub disables or skips
the schedule, no incident opens.

### Storage matrix

[`scripts/ci/storage-matrix.sh`](../../scripts/ci/storage-matrix.sh) runs the publication, replacement-recovery, `fs_util` and `sync_core` library suites on loop-mounted 2 GiB volumes, with `TMPDIR` inside each volume: ext4, xfs, btrfs and case-folded ext4 (`mkfs.ext4 -O casefold`, with `chattr +F` on the test directory). Case-folded ext4 treats names that differ only by case or Unicode form as one name, so the two `sync_core` tests that need both names do nothing there. Every volume leaves more than the 1 GiB of free space below which kei stops a cycle, so the suites test the filesystem and not that check. The macOS and Windows platform tests cover APFS and NTFS.

It then injects faults through ignored tests in `src/sync_core/tests/storage_faults.rs`:

- a full 1280 MiB volume, where the free-space check stops the cycle before any copy;
- a download folder the user may not write to;
- a lazy unmount (`umount -l`) between two cycles;
- a full 64 MiB volume holding only the state file, where kei must name the full data folder instead of SQLite's error.

Each fault must fail the copy or stop the cycle, leave no file behind, and keep the state consistent. Where the fault clears, the next cycle must download the copy and the one after must change nothing. Every selection must run at least one test.

**The unverified tier** has its own workflow, **Storage matrix (unverified)**, which runs only when dispatched by hand (Actions > Storage matrix (unverified) > Run workflow, on any branch) and opens no incident. Run it after changing how kei publishes, replaces or flushes files.

- It runs the same suites on a loop-mounted exFAT volume (the kernel driver) and on NFS 4.2 and SMB 3.1.1 shares served from localhost (`nfs-kernel-server`, `samba`).
- Only the download folder is on the volume. `KEI_TEST_STATE_ROOT` keeps the `sync_core` harness's state on the runner's disk, because kei does not support its data directory on a network share. The state file's own tests (`sync_core::state::`) do not run there.
- Some tests cannot pass on these volumes. [`scripts/ci/storage-baseline.toml`](../../scripts/ci/storage-baseline.toml) lists them by cause: exFAT has no symbolic or hard links and ignores `chmod 444`, and the SMB share cannot make symbolic links or clear the read-only attribute.
- A volume passes when its failures match the list exactly. A new failure, a failure with another message, an expected failure that now passes, or one that no longer runs fails the job, so update the list in the same change.
- The step summary lists each failure with its panic message and kei's warnings. A probe table shows what each volume supports, tried the way kei does it (`scripts/ci/storage_probe.py`). The full logs are the `storage-unverified-logs` artifact.

### Retention

Heavy qualification reports and candidate artifacts are retained for 14 days. PR, nightly, and
release concurrency groups are separate. Nightly work cannot cancel a release.

## Resume a partially published release

The Release workflow accepts optional `publication_run` and `publication_tag`
inputs together when dispatched from main. This mode publishes retained container
artifacts and updates Homebrew; it does not rebuild, republish archives, or move
the release tag. The tag must be the latest public stable release, and the original
tag-push run must have successful validation, heavy qualification and archive
publication for that exact commit.

The resume path checks artifact checksums and provenance again. After loading each
container, it verifies the exact config digest and ordered uncompressed layer
digests from a fresh Docker save, rather than comparing storage-backend-specific
image IDs. Missing, ambiguous or mismatched evidence stops publication.
