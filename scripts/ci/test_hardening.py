"""Deliberate violations must fail the production workflow guard."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


class HardeningTests(unittest.TestCase):
    def test_publication_and_required_job_mutations_fail(self):
        root = Path(__file__).resolve().parents[2]
        script = root / ".github/scripts/check_workflow_hardening.py"
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            shutil.copytree(root / ".github/workflows", work / ".github/workflows")
            shutil.copyfile(root / "build.rs", work / "build.rs")
            def check():
                return subprocess.run(["python3", str(script)], cwd=work, capture_output=True, text=True, check=False)
            self.assertEqual(check().returncode, 0)
            for name, old, new, expected in [
                ("pr.yml", "actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803", "actions/checkout@main", "not pinned"),
                ("pr.yml", "needs: [route, quality, clippy, no_default, tests]", "needs: [route, quality, clippy, smoke]", "missing qualification guard"),
                ("pr.yml", "run: python3 scripts/ci/routing.py gate", "run: python3 scripts/ci/gate.py quality", "missing qualification guard"),
                ("pr.yml", "needs.route.outputs.platform == 'true'", "false", "missing qualification guard"),
                ("pr.yml", "run: cargo test --locked --no-default-features", "run: echo skipped", "missing qualification guard"),
                ("pr.yml", "run: cargo check --locked --release", "run: echo skipped", "missing qualification guard"),
                ("checks.yml", "run: cargo check --locked --release", "run: echo skipped", "missing qualification guard"),
                ("platform-tests.yml", "run: python3 scripts/ci/named_tests.py", "run: echo skipped", "missing qualification guard"),
                ("checks.yml", "uses: ./.github/workflows/platform-tests.yml", "uses: ./.github/workflows/missing.yml", "missing reusable workflow"),
                ("qualification.yml", "artifacts, fuzz, optimized, upgrade]", "artifacts, fuzz, optimized]", "missing qualification guard"),
                ("qualification.yml", "python3 scripts/qualify-released-upgrade.py --download", "echo skipped upgrade", "missing qualification guard"),
                ("qualification.yml", "gate.py quality artifacts fuzz optimized", "gate.py quality artifacts fuzz", "missing qualification guard"),
                ("qualification.yml", "cargo fetch --locked", "echo missing bootstrap", "missing qualification guard"),
                ("qualification.yml", "run: python3 scripts/ci/nightly_evidence.py fuzz", "run: echo skipped", "missing qualification guard"),
                ("qualification.yml", 'FUZZ_REPLAY: "1"', 'FUZZ_REPLAY: "0"', "missing qualification guard"),
                ("release.yml", "github.ref == 'refs/heads/main'", "true", "missing publication-resume guard"),
                ("release.yml", "scripts/ci/publication.py --repo", "scripts/ci/skip.py --repo", "missing publication-resume guard"),
                ("release.yml", "run-id: ${{ steps.validate.outputs.run_id }}", "run-id: 1", "missing publication-resume guard"),
                ("release.yml", "verify-loaded-container", "skip-loaded-container", "missing publication-resume guard"),
                ("release.yml", "needs: qualification", "needs: validate", "missing qualification guard"),
                ("release.yml", "actions/attest-build-provenance@977bb373ede98d70efdf65b84cb5f73e068dcc2a", "actions/attest-build-provenance@main", "build-provenance attestation action"),
                ("release.yml", "id-token: write\n", "", "must grant id-token: write"),
                ("release.yml", "attestations: write\n", "", "must grant attestations: write"),
                ("release.yml", "subject-path: |", "subject-path: candidate/*", "archive attestation must use subject-path"),
                ("release.yml", "candidate/SHA256SUMS.txt", "candidate/SHA256SUMS.old", "missing release provenance guard"),
                ("release.yml", "jq -r .digest", "jq -r .tag", "missing release provenance guard"),
                ("release.yml", "push-to-registry: true", "push-to-registry: false", "missing release provenance guard"),
                ("checks.yml", "run: python3 scripts/check-contracts", "run: echo skipped contracts", "missing required routing/gate guard"),
                ("checks.yml", "tool: cargo-machete", "tool: cargo-audit", "missing required routing/gate guard"),
                ("checks.yml", "      - static\n", "", "missing required routing/gate guard"),
                ("checks.yml", "run: bash scripts/ci/lint.sh", "run: echo skipped", "missing required routing/gate guard"),
                ("checks.yml", "      - test_no_default\n", "", "missing required routing/gate guard"),
                ("checks.yml", "      - copies-stress\n", "", "missing required routing/gate guard"),
                ("docker.yml", "      - build.rs\n", "", "must rebuild when build.rs changes"),
                ("ci.yml", "-${{ github.sha }}", "", "one concurrency group per commit"),
                ("ci.yml", "cancel-in-progress: false", "cancel-in-progress: true", "one concurrency group per commit"),
                ("ci.yml", "uses: ./.github/workflows/checks.yml", "uses: ./.github/workflows/qualification.yml", "must call checks.yml, not qualification.yml"),
                ("qualification.yml", "on:\n  workflow_call:\n", "on:\n  schedule:\n    - cron: \"23 3 * * 0\"\n  workflow_call:\n", "must not run on a schedule"),
                ("nightly.yml", "contents: read", "contents: write", "publication credentials"),
                ("nightly.yml", "udeps --all-targets", "udeps --version", "missing qualification guard"),
                ("nightly.yml", "          just test packaging\n", "", "missing qualification guard"),
                ("nightly.yml", "\n        run: python3 scripts/qualify-released-upgrade.py --download", "\n        run: echo skipped", "missing qualification guard"),
                ("storage-unverified.yml", "contents: read", "contents: write", "publication credentials"),
                ("storage-unverified.yml", "  workflow_dispatch:\n", "  schedule:\n    - cron: \"5 1 * * *\"\n", "missing qualification guard"),
                ("nightly.yml", "gate.py fuzz audit udeps optimized", "gate.py audit udeps optimized", "missing qualification guard"),
                ("pr.yml", "KEI_ROUNDTRIP_BASE: ${{ github.event.pull_request.base.sha }}", "KEI_ROUNDTRIP_BASE: origin/main", "missing qualification guard"),
            ]:
                path = work / ".github/workflows" / name
                original = path.read_text()
                self.assertIn(old, original)
                path.write_text(original.replace(old, new))
                result = check()
                self.assertNotEqual(result.returncode, 0, name)
                self.assertIn(expected, result.stderr)
                path.write_text(original)


if __name__ == "__main__":
    unittest.main()
