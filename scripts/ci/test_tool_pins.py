"""Tool versions live in one place, so CI and local runs use the same ones.

mise.toml pins the lint and helper tools for CI and the dev shell. Workflows
install them through jdx/mise-action and name tools only, never versions.
Rust toolchain pins are repeated across workflows; they must all agree.
"""

import re
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github" / "workflows"
MISE_ACTION = re.compile(
    r"(?m)^(?P<i> +)(?:- )?uses: jdx/mise-action@[0-9a-f]{40} # v[0-9.]+\n"
    r"(?P<body>(?:(?P=i)  .*\n)+)")
INSTALL_ACTION = re.compile(
    r"(?m)^(?P<i> +)- uses: taiki-e/install-action@[0-9a-f]{40} # v[0-9.]+\n"
    r"(?P=i)  with:\n(?P=i)    tool: (?P<tool>\S+)\n")


def mise_tools() -> dict[str, str]:
    with (ROOT / "mise.toml").open("rb") as f:
        return tomllib.load(f)["tools"]


def workflows() -> dict[str, str]:
    return {path.name: path.read_text() for path in sorted(WORKFLOWS.glob("*.yml"))}


def mise_steps() -> list[tuple[str, str]]:
    return [(name, m["body"]) for name, text in workflows().items()
            for m in MISE_ACTION.finditer(text)]


def field(body: str, key: str) -> str | None:
    match = re.search(rf"(?m)^ +{key}: (.+)$", body)
    return match.group(1).strip() if match else None


class ToolPinTests(unittest.TestCase):
    def test_mise_toml_pins_exact_versions(self):
        tools = mise_tools()
        self.assertIn("ruff", tools)
        for tool, version in tools.items():
            self.assertRegex(version, r"^\d+(\.\d+)+$", f"{tool} must pin an exact version")

    def test_ruff_config_requires_the_pinned_ruff(self):
        with (ROOT / "ruff.toml").open("rb") as f:
            required = tomllib.load(f)["required-version"]
        self.assertEqual(required, f"=={mise_tools()['ruff']}")

    def test_workflows_install_tools_from_mise_toml(self):
        steps = mise_steps()
        self.assertGreater(len(steps), 0)
        tools = mise_tools()
        for name, text in workflows().items():
            for inline in ("mise_toml:", "tool_versions:"):
                self.assertFalse(inline in text, f"{name}: pin tool versions in mise.toml, not {inline}")
            self.assertFalse("crate-ci/typos@" in text, f"{name}: run typos from mise.toml")
        for name, body in steps:
            if field(body, "install") == "false":
                continue
            args = field(body, "install_args")
            self.assertIsNotNone(args, f"{name}: mise-action must install named tools only")
            for tool in args.split():
                self.assertIn(tool, tools, f"{name}: {tool} must be pinned in mise.toml")

    def test_mise_steps_agree_on_mise_itself(self):
        pins = {(field(body, "version"), field(body, "sha256")) for _, body in mise_steps()}
        self.assertEqual(len(pins), 1, f"mise-action steps disagree on mise: {pins}")
        version, sha256 = pins.pop()
        self.assertRegex(version, r"^\d{4}\.\d+\.\d+$")
        self.assertRegex(sha256, r"^[0-9a-f]{64}$")

    def test_release_mise_steps_restore_no_cache(self):
        bodies = [body for name, body in mise_steps() if name == "release.yml"]
        self.assertGreater(len(bodies), 0)
        for body in bodies:
            self.assertEqual(field(body, "cache"), "false")

    def test_install_action_tools_pin_a_version(self):
        tools = mise_tools()
        for name, text in workflows().items():
            self.assertNotRegex(text, r"taiki-e/install-action@[0-9a-f]{40} # (?!v\d)",
                                f"{name}: label install-action with its release")
            for m in INSTALL_ACTION.finditer(text):
                tool, _, version = m["tool"].partition("@")
                self.assertRegex(version, r"^\d+(\.\d+)+$", f"{name}: pin {tool} to a version")
                self.assertNotIn(tool, tools, f"{name}: install {tool} from mise.toml")

    def test_rust_toolchain_pins_agree(self):
        stable, nightly = set(), set()
        for text in workflows().values():
            for value in re.findall(r"(?m)^ +RUST_STABLE_TOOLCHAIN: \"([^\"]+)\"$", text):
                stable.add(value)
            for value in re.findall(r"(?m)^ +RUST_NIGHTLY_TOOLCHAIN: \"([^\"]+)\"$", text):
                nightly.add(value)
            for value in re.findall(
                    r"(?m)(?:toolchain: \"|rustup default |cargo \+)([0-9][0-9.]*|nightly-[0-9-]+)\b",
                    text):
                (nightly if value.startswith("nightly") else stable).add(value)
        self.assertEqual(len(stable), 1, f"stable Rust pins disagree: {stable}")
        self.assertEqual(len(nightly), 1, f"nightly Rust pins disagree: {nightly}")
        cargo = (ROOT / "Cargo.toml").read_text()
        msrv = re.search(r'(?m)^rust-version = "([^"]+)"$', cargo).group(1)
        self.assertTrue(stable.pop().startswith(f"{msrv}."),
                        "CI's stable Rust is the minimum supported Rust version")


if __name__ == "__main__":
    unittest.main()
