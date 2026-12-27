# AGENTS.md

<!-- Claude Code loads this file through the `@AGENTS.md` line in CLAUDE.md. Keep that line: with a CLAUDE.md present, Claude Code does not read AGENTS.md on its own. -->

kei syncs iCloud Photos media and metadata to local storage.

## Protect the photo library

- For changes to sync, state, or file writes, use the [owner map](docs/dev/architecture.md#owners) and [safety contracts](docs/dev/architecture.md#safety-contract-catalog).
- Verify media before publication, preserve existing files, and sync the parent directory before finalizing durable state. Replacing media or metadata requires authorization under the applicable contract.
- Unknown provider identity keeps work pending, and absence from a scan is not deletion. Advance a provider checkpoint only after the observations it covers are durably recorded and any unfinished work can be retried after restart.
- Keep credentials, Apple IDs, and unredacted provider identifiers out of logs and reports. [CONTRIBUTING.md](CONTRIBUTING.md#logs-and-config-snippets) has the full list.
- When changing unsafe code, document the `SAFETY` invariant and update [UNSAFE.md](UNSAFE.md).

## Only handle what users can reach

Before filing an issue or adding a guard or test for an unusual case, write one sentence saying how a real user reaches it: a report, a real photo, something iCloud does, or an ordinary crash, full disk or unplugged drive. If you can't, leave it out. If the harm is trivial, leave it out too. Rare is fine when photos could be lost.

## Fix the check too

When you fix a bug, ask what could have caught it before a person did.

- Add a check for that kind of bug when it has happened twice, or when it could lose photos or leak a secret. Otherwise the focused test for the fix is enough.
- Use the earliest check that works: a type, then a lint, then a test. Write a rule here only for what no check can decide, and delete the rule once a check covers it.
- Show that the check fails without the fix, and say so under "Regression proof" in the pull request.

## Changelog and release notes

Each `CHANGELOG.md` section becomes the GitHub release notes. Write for users, in plain language.

- Keep each entry to one or two short sentences: what changed for the user, and what they need to do, if anything.
- Leave out how it works: parsers, serializers, internal records, refactors, tests. A change with no visible effect gets no entry.
- Describe the old behavior only as much as a user needs to recognize the bug.
- Give one example instead of listing every flag, key or case, unless users need the full list (removed metrics or config keys, for example).
- Open each release with one or two sentences: what it is, and whether to read an upgrade guide first.

## User-facing text

Log lines at INFO and above, error messages, prompts, command output and `--help` text are read by people backing up their photos. Write them in plain language.

- Say what happened, what kei does next, and what the user needs to do, if anything. For example, `iCloud rejected the saved session; signing in again from scratch`, not `Apple rejected persisted authentication state; retrying once from clean state`.
- Use the words users know: iCloud, Apple ID, photo, video, album, library, download folder, saved session, two-factor code. Leave out internal names such as SRP, zones, record names, sync tokens, generations, state rows, types, functions and endpoints like `accountLogin`.
- Name a setting the way users set it: `--flag`, `[section].key` or `KEI_...`.
- When something fails, say what the user can do: wait, rerun, run a command or change a setting. If nothing is needed, say that kei retries or that the message is safe to ignore.
- Keep a standard error code when there is one, such as an HTTP status (`HTTP 503`) or Apple's error code (`-20283`), so users can search for it and report it.
- Keep sentences short, one idea each.
- Keep structured field names and metric names stable: JSON log readers and dashboards depend on them. Reword the message, not the fields.
- DEBUG and TRACE lines, and errors only a bug in kei can cause, may use internal names.
- When you change a message, update the tests that match its text. Add a changelog entry only when users would notice, for example a message they may search for or alert on.

## Build and test

- Iterate with focused tests: `just test fast` or `just test PATTERN`. `just gate` runs the full offline gate. The [test guide](tests/README.md#running) lists every command.
- `cargo test FILTER` passes when FILTER matches nothing. Use `just test PATTERN`, which fails when no test ran.
- For durable behavior, follow the [state-transition proof](tests/README.md#state-transition-proof).
- Finish code changes with `cargo fmt --all --check` and `cargo clippy --all-targets --all-features -- -D warnings`.
- Lint and helper tools are pinned in `mise.toml`. Run `mise install` first: ruff refuses to run at any other version.

## Code and docs

- Follow [CONTRIBUTING.md](CONTRIBUTING.md) for engineering expectations and Rust style. In short: typed errors and `?`, no `unwrap` in production code, and `pub(crate)` unless a public surface needs `pub`.
- A change to a command, flag, config key, exit code, metric or output field changes `tests/data/public-surface.txt`. Regenerate it with `KEI_UPDATE_PUBLIC_SURFACE=1 cargo test --lib public_surface` and add a `CHANGELOG.md` entry, or CI fails. See [the public surface file](docs/dev/ci.md#the-public-surface-file).
- In docs, use direct language and no em dashes.

## Permissions

- Live-provider and real host-service checks need explicit authorization and an isolated fixture.
- Confirm scope with the user before removing supported behavior, weakening safety coverage, changing a public contract, or adding a dependency, as [CONTRIBUTING.md](CONTRIBUTING.md#before-you-start) requires. An explicit request for that change is enough.
- Commit and push to your working branch without asking. Changes to `main` go through pull requests.
- Add no Claude attribution to commits, PRs, issues or comments, and keep the git author and committer the environment sets. The footer the GitHub tools append to what they create may stay. `scripts/ci/attribution.py` enforces this through hooks and says what it blocked.
