#!/usr/bin/env bash
# Exercise checked-in media from a real extracted Cargo source package.
set -euo pipefail

repo_root=$(git rev-parse --show-toplevel)
cd "$repo_root"
target_dir=$(scripts/full-test/cargo_target_dir.sh)
version=$(awk -F'"' '/^version = "/ { print $2; exit }' Cargo.toml)
work=$(mktemp -d "${TMPDIR:-/tmp}/kei-fixture-package-XXXXXX")
trap 'rm -rf "$work"' EXIT

# Cargo omits the nested fuzz package. Its shared regression inputs have
# package-local copies so library tests compile from the extracted crate.
for seed in replacement-fits replacement-grows multi-xmp conflicting-tmap-xmp; do
    cmp "fuzz/seeds/heif_rewrite/$seed" "tests/data/heif-rewrite/$seed"
done
cmp fuzz/seeds/jpeg_rewrite/regression-unreadable-xmp.jpg \
    tests/data/jpeg-rewrite/regression-unreadable-xmp.jpg

# Repackaging can retain trailing bytes from an older, larger archive.
# Generate the source archive in fresh scratch space, retaining build caches.
# A packaged manifest drops [patch], so resolving a lockfile for it would
# need the crates.io xmp_toolkit, which an offline fetch of the patched
# workspace never downloads. Package without a lockfile, then give the
# extraction the workspace's lockfile and patch so it builds offline with
# the dependencies the release build uses.
cargo package --target-dir "$work/package-target" --allow-dirty --no-verify --offline --exclude-lockfile
tar -xzf "$work/package-target/package/kei-$version.crate" -C "$work"
cd "$work/kei-$version"
cp "$repo_root/Cargo.lock" Cargo.lock
awk '/^\[patch\.crates-io\]/ { patch = 1; print ""; print; next } /^\[/ { patch = 0 } patch' \
    "$repo_root/Cargo.toml" >>Cargo.toml
export CARGO_TARGET_DIR="$target_dir/fixture-package"
# Retain dependency builds, but rebuild kei with this extraction's absolute
# CARGO_MANIFEST_DIR instead of reusing a test binary from a removed directory.
cargo clean --offline --release --package kei

# Library tests that read the checked-in media: HEIF editing and the metadata
# writers and planner. require-tests.sh fails if a rename leaves none selected.
require_tests="$repo_root/scripts/require-tests.sh"
for feature in --all-features --no-default-features; do
    "$require_tests" cargo test --offline --release "$feature" --test media_fixtures
    "$require_tests" cargo test --offline --release "$feature" --lib -- download::heif download::metadata --test-threads=1
done
