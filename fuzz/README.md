# Fuzzing

Coverage-guided fuzz harnesses for the parsers in kei that consume
attacker-controllable input: CloudKit JSON from Apple, base64-wrapped
binary plists in `*Enc` metadata, the iCloud auth response shapes,
filename / path sanitization on network-supplied strings, the HEIC atom
tree on every downloaded HEIC, and the XMP packet inside it (which goes
through Adobe's vendored C++ XMP Toolkit). Plus user-supplied TOML
config and corruptible on-disk state-DB enum strings, and the metadata
writers that rewrite downloaded photos and videos and merge into existing
XMP sidecars.

Run by hand for longer sessions, and in CI for a bounded pass. Nightly
qualification runs every target for 120 seconds with the checked-in seeds,
restoring and saving the `fuzz/corpus` cache across runs. Heavy qualification
runs every input in that cache and every seed once on the release commit
(`FUZZ_REPLAY=1 bash scripts/ci/seeded-fuzz.sh`), and requires a nightly fuzz
pass from the last 7 days. Neither pass is part of `just gate`. Use the targets below when poking
at a parser for minutes to hours, or to repro a specific input.

## Prereqs

```sh
rustup install nightly
cargo install cargo-fuzz
```

cargo-fuzz needs nightly because libfuzzer-sys uses unstable sanitizer
flags. Production kei still builds on stable; the `fuzz/` crate is its
own package and isn't part of any workspace.

## Run

```sh
just fuzz list                          # what's available
just fuzz run cloudkit_json             # 60s default
just fuzz run cloudkit_json 600         # 10 minutes
```

Or directly:

```sh
cargo +nightly fuzz run cloudkit_json -- -max_total_time=60
```

A discovered crash lands in `fuzz/artifacts/<target>/crash-<hash>` with
a one-line repro:

```sh
cargo +nightly fuzz run <target> fuzz/artifacts/<target>/crash-<hash>
```

Corpus entries accumulate in `fuzz/corpus/<target>/`. Nightly qualification
restores that directory from the `fuzz-corpus-` cache and saves it after every
run. Both directories are gitignored.

## Targets

| Name | What it fuzzes | Source |
|------|----------------|--------|
| `cloudkit_json` | every CloudKit response type (`ZoneListResponse`, `QueryResponse`, `Record`, `ChangesZoneResponse`, `ChangesZoneResult`, `ZoneId`) via `serde_json::from_slice` | `src/icloud/photos/cloudkit.rs` |
| `enc_decoders` | `decode_string`, `decode_keywords`, `decode_location`, `decode_location_with_fallback` - both the JSON-shape path and the bplist-via-base64 path | `src/icloud/photos/enc.rs` |
| `paths_sanitization` | `clean_filename`, `sanitize_path_component`, `strip_python_wrapper`, `remove_unicode_chars`, and `{album}` expansion through `expand_named_token` (input split on the first NUL into template and album). Asserts that a cleaned name is one path component of at most 255 bytes, that a folder name holds no `..`, and that an album name adds no path separator | `src/download/paths.rs` |
| `heif_atoms` | The production HEIF layout reader (`FileLayout`: control boxes, primary XMP and Exif items, native capture time), fixed-buffer TIFF GPS parsing, and HEIF content detection over attacker-controlled bytes | `src/download/heif/stream.rs`, `src/download/metadata/source_gps.rs` |
| `heif_rewrite` | Byte-preserving HEIF XMP insertion and replacement, including non-XMP item payload and opaque `meta` sub-box validation | `src/download/heif.rs` |
| `movie_rewrite` | The XMP Toolkit rewrite of an MP4 or MOV and its `movie_layout` checks. Asserts `MOVIE_EMBED_REWRITE_PRESERVES_MEDIA` with its own box walk: an accepted rewrite keeps every box outside the XMP packet, padding and the toolkit's `Cr8r` and `cprt` user data, and every top-level box its offset | `src/download/metadata/xmp_writer.rs`, `src/download/metadata/movie_layout.rs` |
| `png_rewrite` | The XMP Toolkit rewrite of a PNG and its `png_layout` checks. Asserts that an accepted rewrite keeps every non-XMP chunk's bytes, in order, beside exactly one XMP chunk | `src/download/metadata/xmp_writer.rs`, `src/download/metadata/png_layout.rs` |
| `jpeg_rewrite` | The XMP Toolkit rewrite of a JPEG. Asserts that an accepted rewrite stays a JPEG | `src/download/metadata/xmp_writer.rs` |
| `tiff_rewrite` | The XMP Toolkit rewrite of a TIFF. Asserts that an accepted rewrite stays a TIFF | `src/download/metadata/xmp_writer.rs` |
| `sidecar_merge` | Merging kei's fields into arbitrary existing XMP sidecar bytes. Asserts that the merge refuses and stages nothing, keeps a sidecar that already holds kei's fields, or stages one that parses as kei reads sidecars, lists kei's fields as its own, and keeps every property kei neither wrote nor listed as its own before | `src/download/metadata/sidecar.rs` |
| `xmp_packet` | `XmpMeta::from_str` directly - drives Adobe's vendored XMP Toolkit (C++ via FFI) on arbitrary UTF-8. cargo-fuzz only instruments Rust code, so libfuzzer is blind to coverage inside the C++ and this target is effectively dumb-fuzzed (ASan still catches memory bugs). A starter seed lives at `fuzz/seeds/xmp_packet/minimal.xmp`. | `xmp_toolkit` crate |
| `heif_xmp_probe` | kei's metadata probe on the input as a HEIC file. Asserts that it reports the capture date, UTC offset and location of an XMP packet it can read | `src/download/metadata/probe.rs` |
| `toml_config` | `TomlConfig` deserializer + the custom date deserializers for `[filters].skip_created_before` and `skip_created_after` + `deny_unknown_fields` boundary checks | `src/config/input.rs` |
| `auth_responses` | `SrpInitResponse`, `AccountLoginResponse` (with its `service_errors` array), `TwoFactorChallenge` (with its optional `fsa_challenge` value). Asserts that a body with an error or an open two-factor challenge never counts as signed in, and that a security-key challenge is recognized | `src/auth/responses.rs` |
| `photo_asset_from_record` | `PhotoAsset` record-pair construction: drives `decode_filename`, `resolve_item_type`, `extract_versions_with`, and `metadata::extract`. Splits input on the first NUL into two CloudKit `Record` JSON values | `src/icloud/photos/asset.rs` |
| `state_enums_from_str` | inherent `from_str` parser on `AssetVersionSize` - inputs come from a sqlite state DB on disk that could be replayed, hand-edited, or corrupted | `src/types.rs` |

`movie_rewrite`, `png_rewrite`, `jpeg_rewrite` and `tiff_rewrite` drive the
XMP Toolkit writer, and also assert what every format shares: the media kei prepares from stays as it is, a refused
rewrite leaves no prepared file, and an accepted one holds the rating and
title it wrote, names its bytes in its output fingerprint, and records as
kei's only values the file holds. These targets, `sidecar_merge` and
`heif_xmp_probe` write each input to a scratch folder under the system
temporary folder, `kei-fuzz-<pid>-<target>`, which the next input empties. The
`fuzz_checks_hold_for_fixture_media` library test runs the same checks on the
media in `tests/data/media`, and `fuzz_checks_hold_for_sample_text` runs those
of `auth_responses` and `paths_sanitization`, so `cargo test --all-features`
covers the harness logic too.

`fuzz/Cargo.toml` patches `xmp_toolkit` to the build kei's own manifest uses,
so these targets fuzz the toolkit kei ships. The four XMP Toolkit writer
targets include `fuzz/xmp_files_leaks.rs`, which tells LeakSanitizer to ignore
three leaks in the `xmp_toolkit` crate's C++: an XMPFiles error message and the
metadata object for a file without XMP are never freed, and neither is the EXIF
block the JPEG handler rebuilds when parsing it fails. Leaks anywhere else
still fail the run.

## Findings

`heif_atoms` and `heif_xmp_probe` originally found an unbounded allocation
in `mp4-atom`: a 110-byte malformed input drove a ~21 GiB `malloc` and
tripped libfuzzer's OOM guard. Two distinct repros per target are checked
in at `fuzz/seeds/heif_atoms/regression-iloc-oom*` and
`fuzz/seeds/heif_xmp_probe/regression-iloc-oom*` for posterity:

```sh
cargo +nightly fuzz run heif_atoms fuzz/seeds/heif_atoms/regression-iloc-oom
```

Two independent fixes ship the regression:

- Upstream: kixelated/mp4-atom#157 caps `parse_vorbis_comment` and `Avcc`
  at a 4 KiB upfront reservation (closes mp4-atom #154). kei's pinned
  rev includes it.
- kei: PR #286 walks top-level boxes by header and only invokes the
  iinf / iloc decoders, skipping `dfLa` / `Avcc` entirely. Defense-in-depth
  against any sibling decoder regressing in the same shape.

Either fix on its own makes the seeds non-reproducing; both ship together.
Both targets now drive kei's own layout reader (`FileLayout`), which does not
use mp4-atom, and the seeds stay as regression inputs for it.

To fuzz past the OOM (so libfuzzer can find *other* bugs in the same
target before #286 lands) raise the limit:

```sh
cargo +nightly fuzz run heif_atoms -- -max_total_time=60 -rss_limit_mb=4096
```

`tiff_rewrite` and `movie_rewrite` found two bugs in `little_exif` 0.6,
the latest release: an EXIF entry that claims gigabytes is allocated before
its bytes are checked, and a directory chain that links back to itself is
read forever. Reading its decoder showed a third: two links to one
sub-directory panic. kei now walks the EXIF
directories before every `little_exif` decode and treats such a block as
unreadable (`src/download/metadata/exif_bounds.rs`). The repros are
`fuzz/seeds/tiff_rewrite/regression-exif-oom.tif` and
`fuzz/seeds/movie_rewrite/regression-exif-loop.bin`.

`jpeg_rewrite` found a JPEG the XMP Toolkit writes kei's values into but
cannot read back, so every later run would see them as unwritten. kei now
reads each rewrite back as the probe does and refuses one that does not hold
the values it recorded. The repro is
`fuzz/seeds/jpeg_rewrite/regression-unreadable-xmp.jpg`.

## How the harnesses reach kei internals

Every harness depends on the kei crate through the
`__fuzz_internals` Cargo feature, which gates a `kei::__fuzz` module
of `pub fn` wrappers around the parser entry points. The wrappers take
and return only externally-nameable types (bytes, strings,
`serde_json::Value`) and check or discard typed results internally, so kei's
internal types stay `pub(crate)`. Production builds without the
feature don't see the module at all.

Before the lib+bin split, harnesses inlined source files via
`#[path]`. That worked for leaf modules but broke for any parser
whose module imported `crate::xxx` or `super::xxx`. The four
non-leaf targets (`toml_config`, `auth_responses`,
`photo_asset_from_record`, `state_enums_from_str`) only became
fuzzable once the split landed.

## Adding a target

1. Pick something whose input crosses a trust boundary - network response, on-disk file, user config. A pure-internal helper isn't worth a fuzz target.
2. Add a `pub fn` wrapper in `src/__fuzz.rs` (the `pub mod __fuzz` declared in `src/lib.rs`) that takes externally-nameable input (`&[u8]`, `&str`, `serde_json::Value`), calls the parser, and asserts what kei relies on in its result.
3. Write `fuzz/fuzz_targets/<name>.rs` that calls `kei::__fuzz::<your_wrapper>` from inside `fuzz_target!`.
4. Add a `[[bin]]` entry to `fuzz/Cargo.toml`.
5. `just fuzz build` to confirm it links.

## Seeds and regressions

`fuzz/seeds/<target>/` is checked in. `just fuzz run` passes it as a
read-only auxiliary corpus alongside the writable
`fuzz/corpus/<target>/`, so anything committed there replays on every
run. Use it for:

- repros for known crashes (filename prefix `regression-`)
- hand-crafted inputs that exercise a code path the fuzzer keeps missing

`fuzz/seeds/heif_rewrite/replacement-fits` and `replacement-grows` are
generated through the production writer. They guarantee that fuzzing starts
with both existing-XMP replacement branches reachable.
`fuzz/seeds/heif_xmp_probe/wrapped-packet` comes from the same writer and holds
an XMP packet with a capture date, UTC offset and location.

`corpus/<target>/` and `artifacts/<target>/` stay gitignored because
they grow into the megabytes and aren't deterministic across runs.
