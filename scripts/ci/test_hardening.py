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
                ("pr.yml", "uses: actions/checkout@", "uses: actions/checkout@main #", "not pinned"),
                ("pr.yml", "needs: [route, quality, clippy, no_default, tests]", "needs: [route, quality, clippy, smoke]", "missing required step or gate"),
                ("pr.yml", "run: python3 scripts/ci/routing.py gate", "run: python3 scripts/ci/gate.py quality", "missing required step or gate"),
                ("pr.yml", "run: cargo check --locked --release", "run: echo skipped", "missing required step or gate"),
                ("checks.yml", "run: cargo check --locked --release", "run: echo skipped", "missing required step or gate"),
                ("platform-tests.yml", "run: python3 scripts/ci/named_tests.py", "run: echo skipped", "missing required step or gate"),
                ("checks.yml", "uses: ./.github/workflows/platform-tests.yml", "uses: ./.github/workflows/missing.yml", "missing reusable workflow"),
                ("qualification.yml", "artifacts, fuzz, optimized, upgrade]", "artifacts, fuzz, optimized]", "missing required step or gate"),
                ("qualification.yml", "gate.py quality artifacts fuzz optimized", "gate.py quality artifacts fuzz", "missing required step or gate"),
                ("release.yml", "github.ref == 'refs/heads/main'", "true", "missing publication-resume guard"),
                ("release.yml", "scripts/ci/publication.py --repo", "scripts/ci/skip.py --repo", "missing publication-resume guard"),
                ("release.yml", "run-id: ${{ steps.validate.outputs.run_id }}", "run-id: 1", "missing publication-resume guard"),
                ("release.yml", "verify-loaded-container", "skip-loaded-container", "missing publication-resume guard"),
                ("release.yml", "needs: qualification", "needs: validate", "missing qualification guard"),
                ("release.yml", "actions/attest-build-provenance@", "actions/attest-build-provenance@main #", "build-provenance attestation action"),
                ("release.yml", "id-token: write\n", "", "must grant id-token: write"),
                ("release.yml", "attestations: write\n", "", "must grant attestations: write"),
                ("release.yml", "subject-path: |", "subject-path: candidate/*", "archive attestation must use subject-path"),
                ("release.yml", "candidate/SHA256SUMS.txt", "candidate/SHA256SUMS.old", "missing release provenance guard"),
                ("release.yml", "jq -r .digest", "jq -r .tag", "missing release provenance guard"),
                ("release.yml", "push-to-registry: true", "push-to-registry: false", "missing release provenance guard"),
                ("checks.yml", "run: cargo machete", "run: echo skipped", "missing required step or gate"),
                ("checks.yml", "run: python3 scripts/check-contracts", "run: echo skipped contracts", "missing required step or gate"),
                ("checks.yml", "run: bash scripts/ci/lint.sh", "run: echo skipped", "missing required step or gate"),
                ("docker.yml", "      - build.rs\n", "", "must rebuild when build.rs changes"),
                ("ci.yml", "-${{ github.sha }}", "", "missing required step or gate"),
                ("ci.yml", "cancel-in-progress: false", "cancel-in-progress: true", "missing required step or gate"),
                ("ci.yml", "uses: ./.github/workflows/checks.yml", "uses: ./.github/workflows/qualification.yml", "missing required step or gate"),
                ("nightly.yml", "contents: read", "contents: write", "publication credentials"),
                ("nightly.yml", "udeps --all-targets", "udeps --version", "missing required step or gate"),
                ("nightly.yml", "\n        run: python3 scripts/qualify-released-upgrade.py --download", "\n        run: echo skipped", "missing required step or gate"),
                ("storage-unverified.yml", "contents: read", "contents: write", "publication credentials"),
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
