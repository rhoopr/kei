"""PR routing: which changed paths select which baseline jobs, and the gate."""

import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

import contracts
import routing

SCRIPT = Path(__file__).with_name("routing.py")


def route(*changes, sources=None):
    return routing.classify([c if isinstance(c, tuple) else ("M", c) for c in changes],
                            lambda path: (sources or {}).get(path, []))


class ClassifyTests(unittest.TestCase):
    def test_docs_only_changes_skip_the_build_jobs(self):
        for paths in [("README.md",), ("docs/dev/ci.md", "SECURITY.md"), ("fuzz/README.md", "docs/storage.md"),
                      ("LICENSE", "assets/logo.png", ".github/ISSUE_TEMPLATE/notes.md"), ("docs/Architecture.MD",)]:
            with self.subTest(paths=paths):
                result = route(*paths)
                self.assertEqual((result.build, result.platform), (False, False), result.reasons)

    def test_anything_else_runs_the_linux_build_jobs(self):
        for paths in [("src/lib.rs",), ("README.md", "src/cli.rs"), ("scripts/ci/gate.py",), ("justfile",),
                      ("tests/behavioral.rs",), ("tests/data/media-manifest.json",), ("example.config.toml",),
                      ("fuzz/fuzz_targets/x.rs",), ("docs.rs",), ("typos.toml",), (".github/scripts/patch_coverage.py",)]:
            with self.subTest(paths=paths):
                result = route(*paths)
                self.assertEqual((result.build, result.platform), (True, False), result.reasons)

    def test_docs_the_rust_tests_read_run_the_build_jobs(self):
        for path in sorted(routing.DOC_TEST_INPUTS - {"docs/background-sync.md"}):
            with self.subTest(path=path):
                result = route("docs/storage.md", path)
                self.assertEqual((result.build, result.platform), (True, False), result.reasons)
                self.assertIn(path, result.reasons[0])

    def test_doc_test_inputs_match_the_docs_the_rust_tests_read(self):
        # Every Markdown file the doc tests name. `include_str!` paths are
        # relative to the test file; other paths, as `repo_file` takes them,
        # to the repository root. A name that is no file must be listed here
        # as text the tests use for something else.
        not_files = {
            "background-sync.md",  # a link the upgrade guide must contain
            "missing.md",  # a broken link the link checker must reject
        }
        # Named only as a path in a temporary directory; Quality checks the
        # real catalog.
        not_read = {"docs/dev/architecture.md"}
        root = SCRIPT.parents[2]
        named, unknown = set(), []
        for test in routing.DOC_TESTS:
            text = (root / test).read_text(encoding="utf-8")
            included = set(re.findall(r'include_str!\(\s*"([^"\\\n]+\.md)"\s*\)', text))
            for literal in re.findall(r'"([^"\\\n]+\.md)"', text):
                base = os.path.dirname(test) if literal in included else ""
                path = os.path.normpath(os.path.join(base, literal)).replace(os.sep, "/")
                if (root / path).is_file():
                    named.add(path)
                elif literal not in not_files:
                    unknown.append(f"{test}: {literal}")
        self.assertEqual(unknown, [], "a doc test names a Markdown file that does not exist")
        self.assertEqual(named - not_read, routing.DOC_TEST_INPUTS)

    def test_the_contract_clause_links_run_the_build_jobs(self):
        # named_tests.py requires every test the file links to pass on Linux.
        result = route("docs/storage.md", contracts.CLAUSES)
        self.assertEqual((result.build, result.platform), (True, False), result.reasons)
        self.assertIn(contracts.CLAUSES, result.reasons[0])

    def test_a_deleted_document_is_not_docs_only(self):
        # tests/behavioral/validation.rs includes docs/backup-maintenance.md.
        self.assertTrue(route(("D", "docs/backup-maintenance.md")).build)
        self.assertFalse(route(("A", "docs/new.md")).build)

    def test_no_changed_files_is_not_docs_only(self):
        self.assertTrue(route().build)

    def test_platform_sensitive_paths_add_macos_and_windows(self):
        for path in ["src/download/file.rs", "src/download/file/publication.rs", "src/download/file/staging/x.rs",
                     "src/download/metadata.rs",
                     "src/download/metadata/sidecar.rs", "src/download/heif.rs", "src/download/heif/xmp_write.rs",
                     "src/download/metadata_pass/mod.rs", "src/download/metadata_pass/planning.rs",
                     "Cargo.toml", "Cargo.lock", "build.rs", "fuzz/Cargo.toml",
                     ".github/workflows/pr.yml", ".github/workflows/notes.md",
                     "docs/background-sync.md", "scripts/ci/check-task-scheduler.ps1"]:
            with self.subTest(path=path):
                result = route(path)
                self.assertEqual((result.build, result.platform), (True, True))
                self.assertIn(path, result.reasons[0])
        for path in ["src/download/filter.rs", "src/download/paths.rs", "src/selection.rs",
                     "src/fs_util_extra.rs", ".github/scripts/check_workflow_hardening.py"]:
            with self.subTest(path=path):
                self.assertFalse(route(path).platform)

    def test_contract_owner_files_add_macos_and_windows(self):
        catalog = (contracts.ROOT / contracts.CATALOG).read_text(encoding="utf-8")
        owners = contracts.owners([catalog])
        for path in ["src/fs_util.rs", "src/sync_core/drain.rs",
                     "src/download/core_io.rs", "src/sync_core/plan.rs", "src/sync_core/state/work.rs",
                     "src/sync_core/upgrade.rs", "src/startup/runner.rs"]:
            with self.subTest(path=path):
                self.assertIn(path, owners)
                result = routing.classify([("M", path)], lambda _: [], owners)
                self.assertEqual((result.build, result.platform), (True, True))
                self.assertIn("owns a safety contract", result.reasons[0])
        # An owner in either version of the catalog counts.
        before = "| `GONE` | `src/sync_core/old.rs` | removed |\n"
        self.assertIn("src/sync_core/old.rs", contracts.owners([before, catalog]))
        # The Decision table's paths are not contract owners.
        self.assertNotIn("src/selection.rs", owners)

    def test_platform_cfg_code_in_a_changed_rust_file_adds_macos_and_windows(self):
        for text in ["#[cfg(windows)]\nfn a() {}", "#[cfg(unix)]\nuse std::os::unix::fs::PermissionsExt;",
                     "#[cfg(not(any(unix, test)))]\nfn a() {}", "if cfg!(windows) { 1 } else { 2 }",
                     '#[cfg_attr(target_os = "macos", allow(dead_code))]', "#[cfg(target_family = \"wasm\")]",
                     "#[cfg(all(\n    test,\n    unix\n))]", '#[cfg(target_env = "musl")]',
                     '#[cfg(target_vendor = "apple")]', "use std::os::unix::fs::PermissionsExt;",
                     "let mode = std::os::unix::fs::MetadataExt::mode(&meta);",
                     "use std::os::windows::fs::OpenOptionsExt;", "use std::os::macos::fs::MetadataExt;",
                     "std::os::linux::fs::MetadataExt::st_ino(&meta)", "use std::os::wasi::ffi::OsStrExt;"]:
            with self.subTest(text=text):
                self.assertTrue(route("src/x.rs", sources={"src/x.rs": [text]}).platform)
        for text in ["#[cfg(test)]\nmod tests { const OS: &str = \"windows\"; }", "use windows_sys as _;",
                     "// unix paths", '#[cfg(feature = "xmp")]\nfn a() {}', "use std::os::fd::AsRawFd;",
                     "let target_environment = 1;", "mod os { pub mod unix {} } use crate::os::unix;"]:
            with self.subTest(text=text):
                self.assertFalse(route("src/x.rs", sources={"src/x.rs": [text]}).platform)
        # Removing the only platform cfg code is a platform change too.
        self.assertTrue(route("src/x.rs", sources={"src/x.rs": ["#[cfg(windows)]\nfn a() {}", "fn a() {}"]}).platform)
        # Only Rust sources are read.
        self.assertFalse(route("scripts/x.py", sources={"scripts/x.py": ["cfg(windows)"]}).platform)


def run_gate(needs):
    return subprocess.run(["python3", str(SCRIPT), "gate"], env={**os.environ, "NEEDS": json.dumps(needs)},
                          capture_output=True, text=True, check=False)


def needs(build, platform, **results):
    jobs = {"route": {"result": "success", "outputs": {"build": build, "platform": platform}}}
    selected = ["quality"] + (["clippy", "no_default", "tests"] if build == "true" else [])
    for job in ("quality", "clippy", "no_default", "tests"):
        jobs[job] = {"result": "success" if job in selected else "skipped", "outputs": {}}
    for job, result in results.items():
        jobs[job]["result"] = result
    return jobs, selected


class GateTests(unittest.TestCase):
    def test_gate_requires_every_job_the_route_selected(self):
        for build, platform in [("false", "false"), ("true", "false"), ("true", "true")]:
            jobs, selected = needs(build, platform)
            with self.subTest(build=build, platform=platform):
                self.assertEqual(run_gate(jobs).returncode, 0)
                for job in selected:
                    for result in ("skipped", "failure", "cancelled"):
                        self.assertNotEqual(run_gate({**jobs, job: {"result": result}}).returncode, 0, job)

    def test_gate_fails_closed_without_a_route(self):
        jobs, _ = needs("true", "true")
        for route in [{"result": "failure", "outputs": {}}, {"result": "success", "outputs": {}},
                      {"result": "success", "outputs": {"build": "true", "platform": ""}},
                      {"result": "success", "outputs": {"build": "false", "platform": "true"}}]:
            with self.subTest(route=route):
                self.assertNotEqual(run_gate({**jobs, "route": route}).returncode, 0)
        self.assertNotEqual(run_gate({k: v for k, v in jobs.items() if k != "route"}).returncode, 0)


class RouteCommandTests(unittest.TestCase):
    def git(self, *args):
        subprocess.run(["git", "-C", str(self.repo), *args], check=True, capture_output=True)

    def merge_commit(self, files, base_files=None):
        """A PR merge commit like actions/checkout's: base first, PR head second."""
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "ci@example.invalid")
        self.git("config", "user.name", "CI")
        catalog = {"docs/dev/architecture.md": "| `SAFE` | `src/owner.rs` | synthetic contract |\n"}
        for path, text in {"src/lib.rs": "fn main() {}\n", **catalog, **(base_files or {})}.items():
            if text is None:
                continue
            (self.repo / path).parent.mkdir(parents=True, exist_ok=True)
            (self.repo / path).write_text(text)
        self.git("add", "-A")
        self.git("commit", "-qm", "base")
        self.git("switch", "-qc", "pr")
        for path, text in files.items():
            target = self.repo / path
            if text is None:
                target.unlink()
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(text)
        self.git("add", "-A")
        self.git("commit", "-qm", "pr")
        self.git("switch", "-q", "main")
        (self.repo / "other.txt").write_text("moved on\n")
        self.git("add", "-A")
        self.git("commit", "-qm", "main moved on")
        self.git("merge", "-q", "--no-ff", "-m", "merge", "pr")

    def route_command(self):
        return subprocess.run(["python3", str(SCRIPT.resolve()), "route"], cwd=self.repo, env={
            **os.environ, "GITHUB_OUTPUT": str(self.repo / "github-output"),
            "GITHUB_STEP_SUMMARY": str(self.repo / "summary"), "BASE_SHA": "0" * 40},
            capture_output=True, text=True, check=False)

    def run_route(self):
        result = self.route_command()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("## PR routing", (self.repo / "summary").read_text())
        return dict(line.split("=", 1) for line in (self.repo / "github-output").read_text().splitlines())

    def run_route_failing(self):
        result = self.route_command()
        self.assertNotEqual(result.returncode, 0)
        return result.stderr

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.repo = Path(directory.name)

    def test_routes_from_the_merge_commit_first_parent(self):
        # The base branch's own later commit is not part of the PR.
        self.merge_commit({"docs/guide.md": "words\n"})
        self.assertEqual(self.run_route(), {"build": "false", "platform": "false"})

    def test_reads_the_changed_rust_file(self):
        self.merge_commit({"src/lib.rs": "#[cfg(windows)]\nfn main() {}\n"})
        self.assertEqual(self.run_route(), {"build": "true", "platform": "true"})

    def test_deleting_platform_cfg_code_reads_the_base_version(self):
        self.merge_commit({"src/os.rs": None}, base_files={"src/os.rs": "#[cfg(unix)]\nfn a() {}\n"})
        self.assertEqual(self.run_route(), {"build": "true", "platform": "true"})

    def test_a_contract_owner_runs_the_platform_tests(self):
        self.merge_commit({"src/owner.rs": "fn a() {}\n"})
        self.assertEqual(self.run_route(), {"build": "true", "platform": "true"})

    def test_an_owner_the_pr_drops_from_the_catalog_still_runs_the_platform_tests(self):
        self.merge_commit({"docs/dev/architecture.md": "| `SAFE` | `src/other.rs` | moved |\n",
                           "src/owner.rs": "fn a() {}\n"})
        self.assertEqual(self.run_route(), {"build": "true", "platform": "true"})

    def test_no_catalog_fails_the_route(self):
        self.merge_commit({"src/lib.rs": "fn a() {}\n"}, base_files={"docs/dev/architecture.md": None})
        self.assertIn("no safety contract owners", self.run_route_failing())


if __name__ == "__main__":
    unittest.main()
