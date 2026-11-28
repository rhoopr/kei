#!/usr/bin/env python3
"""Keep Claude attribution out of commits, PR descriptions and GitHub comments.

`ci` checks a PR's commits and description in the PR baseline. The other
modes are Claude Code hooks wired up in `.claude/settings.json`:

- `pre-tool-use` blocks a git command or GitHub write that would add
  attribution, and blocks a commit while the git identity is Claude's.
- `post-tool-use` reminds Claude to remove the footer that the GitHub tools
  append to PRs and comments they create.
- `stop` refuses to end a turn while an unpushed commit carries attribution.
"""

import json
import os
import re
import subprocess
import sys

CLAUDE_EMAIL = "noreply@anthropic.com"

# Lines a tool or agent adds to credit Claude. Plain prose that names these
# lines, such as this docstring, does not match.
TEXT_PATTERNS = (
    re.compile(r"(?im)^\s*Co-Authored-By:.*(?:\bClaude\b|anthropic\.com)"),
    re.compile(r"(?im)^\s*Claude-Session:"),
    re.compile(r"(?i)Generated (?:with|by) \[Claude Code\]\("),
    re.compile(r"(?i)claude\.ai/code/session_"),
)

# Ways a shell command sets Claude as the git author or committer.
IDENTITY_PATTERNS = (
    re.compile(re.escape(CLAUDE_EMAIL), re.IGNORECASE),
    re.compile(r"""user\.name\s*=?\s*["']?Claude\b"""),
    re.compile(r"""GIT_(?:AUTHOR|COMMITTER)_NAME=["']?Claude\b"""),
    re.compile(r"""--author[= ]["']?Claude\b"""),
)

GIT_WRITE = re.compile(
    r"\bgit\b(?:\s+-[cC]\s+\S+)*\s+"
    r"(?:commit|commit-tree|config|rebase|am|merge|cherry-pick|revert|tag|notes|filter-branch)\b"
)
GIT_COMMIT = re.compile(r"\bgit\b(?:\s+-[cC]\s+\S+)*\s+(?:commit|commit-tree|rebase|am|merge|cherry-pick|revert)\b")

# GitHub tools that publish text. The server appends a footer to the items
# the creating tools make.
GITHUB_WRITE_TOOLS = re.compile(r"^mcp__github__(?:create_|update_|add_|issue_write|pull_request_review_write|push_files)")
GITHUB_FOOTER_TOOLS = {
    "mcp__github__create_pull_request",
    "mcp__github__add_issue_comment",
    "mcp__github__add_reply_to_pull_request_comment",
    "mcp__github__add_comment_to_pending_review",
    "mcp__github__pull_request_review_write",
    "mcp__github__issue_write",
}

HOW_TO_FIX = (
    "This repository allows no Claude attribution (AGENTS.md): no Co-Authored-By or "
    "Claude-Session trailers, no claude.ai session links, no 'Generated with/by Claude Code' "
    "lines, and no Claude git author or committer."
)


def attribution_in_text(text: str) -> list[str]:
    return [match.group(0).strip() for pattern in TEXT_PATTERNS if (match := pattern.search(text))]


def is_claude_identity(name: str, email: str) -> bool:
    return email.strip().lower() == CLAUDE_EMAIL or name.strip().lower() == "claude"


def git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def commit_problems(revisions: list[str]) -> list[str]:
    """Describe each commit in `revisions` (git rev-list arguments) that credits Claude."""
    problems = []
    log = git("log", "--format=%H%x1f%an%x1f%ae%x1f%cn%x1f%ce%x1f%B%x1e", *revisions)
    for record in filter(None, (entry.strip() for entry in log.split("\x1e"))):
        sha, author, author_email, committer, committer_email, body = record.split("\x1f", 5)
        if is_claude_identity(author, author_email):
            problems.append(f"{sha[:12]}: author is {author} <{author_email}>")
        if is_claude_identity(committer, committer_email):
            problems.append(f"{sha[:12]}: committer is {committer} <{committer_email}>")
        problems.extend(f"{sha[:12]}: message has {found!r}" for found in attribution_in_text(body))
    return problems


def strings_in(value: object) -> list[str]:
    if isinstance(value, str):
        return [value]
    if isinstance(value, dict):
        return [text for item in value.values() for text in strings_in(item)]
    if isinstance(value, list):
        return [text for item in value for text in strings_in(item)]
    return []


def current_identity_is_claude() -> bool:
    for variable in ("GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"):
        try:
            ident = git("var", variable)
        except (OSError, subprocess.CalledProcessError):
            continue
        match = re.match(r"(.*?) <([^>]*)>", ident)
        if match and is_claude_identity(match.group(1), match.group(2)):
            return True
    return False


def pre_tool_use(event: dict) -> str | None:
    tool = event.get("tool_name", "")
    tool_input = event.get("tool_input") or {}
    if tool == "Bash":
        command = tool_input.get("command", "")
        if GIT_WRITE.search(command):
            found = attribution_in_text(command) + [
                match.group(0) for pattern in IDENTITY_PATTERNS if (match := pattern.search(command))
            ]
            if found:
                return f"Blocked: this git command adds Claude attribution ({', '.join(map(repr, found))})."
        if GIT_COMMIT.search(command) and current_identity_is_claude():
            return (
                "Blocked: git would record Claude as the author or committer. Ask the user "
                "for the identity to commit with; do not commit as Claude."
            )
    elif GITHUB_WRITE_TOOLS.match(tool):
        found = [item for text in strings_in(tool_input) for item in attribution_in_text(text)]
        if found:
            return f"Blocked: this GitHub write adds Claude attribution ({', '.join(map(repr, found))})."
    return None


def post_tool_use(event: dict) -> str | None:
    if event.get("tool_name") in GITHUB_FOOTER_TOOLS:
        return (
            "The GitHub tool appends a 'Generated by Claude Code' footer to what it creates. "
            "Read the item back now and edit the footer out. When editing a PR description, "
            "pass the PR's current draft state in the same call, because an edit without it "
            "can mark a draft ready for review."
        )
    return None


def stop(event: dict) -> str | None:
    if event.get("stop_hook_active"):
        return None
    try:
        git("rev-parse", "--verify", "-q", "HEAD")
        problems = commit_problems(["--max-count=50", "HEAD", "--not", "--remotes"])
    except (OSError, subprocess.CalledProcessError):
        return None
    if problems:
        return (
            "Unpushed commits credit Claude:\n"
            + "\n".join(problems)
            + "\nRewrite them under the user's identity without the attribution before pushing."
        )
    return None


def run_hook(mode: str) -> int:
    try:
        event = json.load(sys.stdin)
    except json.JSONDecodeError:
        return 0
    handler = {"pre-tool-use": pre_tool_use, "post-tool-use": post_tool_use, "stop": stop}[mode]
    message = handler(event)
    if message:
        # Exit 2 hands stderr to Claude: it blocks a tool call or a stop, and
        # after a tool call it reaches Claude as feedback.
        print(f"{message}\n{HOW_TO_FIX}", file=sys.stderr)
        return 2
    return 0


def run_ci() -> int:
    base, head = os.environ["BASE_SHA"], os.environ["HEAD_SHA"]
    problems = commit_problems([f"{base}..{head}"])
    problems.extend(f"PR description has {found!r}" for found in attribution_in_text(os.environ.get("PR_BODY", "")))
    if problems:
        print("\n".join(problems), file=sys.stderr)
        print(HOW_TO_FIX, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    command = sys.argv[1] if len(sys.argv) > 1 else ""
    if command == "ci":
        sys.exit(run_ci())
    if command in {"pre-tool-use", "post-tool-use", "stop"}:
        sys.exit(run_hook(command))
    sys.exit("usage: attribution.py ci|pre-tool-use|post-tool-use|stop")
