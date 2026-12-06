#!/usr/bin/env bash
set -euo pipefail

base_ref=${1:-origin/main}
base_ref="${base_ref#BASE=}"

base_sha=$(git rev-parse --verify "${base_ref}^{commit}")
head_sha=$(git rev-parse HEAD)
merge_base=$(git merge-base "$base_sha" "$head_sha")
commit_count=$(git rev-list --count "${merge_base}..${head_sha}")

echo "review target:"
echo "base_ref: $base_ref"
echo "base: $base_sha"
echo "merge_base: $merge_base"
echo "head: $head_sha"
echo "commits: $commit_count"
echo
echo "changed files:"
changed_files=$(git diff --name-status --find-renames "${merge_base}...${head_sha}")
if [[ -n "$changed_files" ]]; then
    printf '%s\n' "$changed_files"
else
    echo "(none)"
fi
echo
echo "changed lines:"
changed_lines=$(git diff --numstat --find-renames "${merge_base}...${head_sha}")
if [[ -n "$changed_lines" ]]; then
    printf '%s\n' "$changed_lines"
else
    echo "(none)"
fi
echo
echo "summary:"
summary=$(git diff --shortstat "${merge_base}...${head_sha}")
if [[ -n "$summary" ]]; then
    printf '%s\n' "$summary"
else
    echo "(none)"
fi
echo
echo "workspace:"
workspace=$(git status --short --untracked-files=all)
if [[ -n "$workspace" ]]; then
    printf '%s\n' "$workspace"
else
    echo "(clean)"
fi
