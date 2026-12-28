# Fuzzing

Coverage-guided fuzz harnesses for the parsers in kei that consume
attacker-controllable input: base64-wrapped binary plists in `*Enc`
metadata, filename / path sanitization on network-supplied strings, the
HEIC atom tree on every downloaded HEIC, and the XMP packet inside it
(which goes through Adobe's vendored C++ XMP Toolkit). Plus the metadata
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
just fuzz run enc_decoders              # 60s default
just fuzz run enc_decoders 600          # 10 minutes
```

Or directly:

```sh
cargo +nightly fuzz run enc_decoders -- -max_total_time=60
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
| `enc_decoders` | `decode_string`, `decode_keywords`, `decode_location`, `decode_location_with_fallback` - both the JSON-shape path and the bplist-via-base64 path | `src/icloud/photos/enc.rs` |
| `paths_sanitization` | `clean_filename`, `sanitize_path_component`, `strip_python_wrapper`, `remove_unicode_chars`, and `{album}` expansion through `expand_named_token` (input split on the first NUL into template and album). Asserts that a cleaned name is one path component of at most 255 bytes, that a folder name holds no `..`, and that an album name adds no path separator | `src/download/paths.rs` |
| `heif_rewrite` | Byte-preserving HEIF XMP insertion and replacement, including non-XMP item payload and opaque `meta` sub-box validation | `src/download/heif.rs` |
| `movie_rewrite` | The XMP Toolkit rewrite of an MP4 or MOV and its `movie_layout` checks. Asserts `MOVIE_EMBED_REWRITE_PRESERVES_MEDIA` with its own box walk: an accepted rewrite keeps every box outside the XMP packet, padding and the toolkit's `Cr8r` and `cprt` user data, and every top-level box its offset | `src/download/metadata/xmp_writer.rs`, `src/download/metadata/movie_layout.rs` |
| `png_rewrite` | The XMP Toolkit rewrite of a PNG and its `png_layout` checks. Asserts that an accepted rewrite keeps every non-XMP chunk's bytes, in order, beside exactly one XMP chunk | `src/download/metadata/xmp_writer.rs`, `src/download/metadata/png_layout.rs` |
| `jpeg_rewrite` | The XMP Toolkit rewrite of a JPEG. Asserts that an accepted rewrite stays a JPEG | `src/download/metadata/xmp_writer.rs` |
| `tiff_rewrite` | The XMP Toolkit rewrite of a TIFF. Asserts that an accepted rewrite stays a TIFF | `src/download/metadata/xmp_writer.rs` |
| `sidecar_merge` | Merging kei's fields into arbitrary existing XMP sidecar bytes. Asserts that the merge refuses and stages nothing, keeps a sidecar that already holds kei's fields, or stages one that parses as kei reads sidecars, lists kei's fields as its own, and keeps every property kei neither wrote nor listed as its own before | `src/download/metadata/sidecar.rs` |
| `heif_xmp_probe` | kei's metadata probe on the input as a HEIC file. Asserts that it reports the capture date, UTC offset and location of an XMP packet it can read. Also reads the input as a TIFF block through the GPS reader | `src/download/metadata/probe.rs`, `src/download/heif/stream.rs`, `src/download/metadata/source_gps.rs` |

`movie_rewrite`, `png_rewrite`, `jpeg_rewrite` and `tiff_rewrite` drive the
XMP Toolkit writer, and also assert what every format shares: the media kei prepares from stays as it is, a refused
rewrite leaves no prepared file, and an accepted one holds the rating and
title it wrote, names its bytes in its output fingerprint, and records as
kei's only values the file holds. These targets, `sidecar_merge` and
`heif_xmp_probe` write each input to a scratch folder under the system
temporary folder, `kei-fuzz-<pid>-<target>`, which the next input empties. The
`fuzz_checks_hold_for_fixture_media` library test runs the same checks on the
media in `tests/data/media`, and `fuzz_checks_hold_for_sample_text` runs those
of `paths_sanitization`, so `cargo test --all-features` covers the harness
logic too.

`fuzz/Cargo.toml` patches `xmp_toolkit` to the build kei's own manifest uses,
so these targets fuzz the toolkit kei ships. The four XMP Toolkit writer
targets include `fuzz/xmp_files_leaks.rs`, which tells LeakSanitizer to ignore
three leaks in the `xmp_toolkit` crate's C++: an XMPFiles error message and the
metadata object for a file without XMP are never freed, and neither is the EXIF
block the JPEG handler rebuilds when parsing it fails. Leaks anywhere else
still fail the run.

## Findings

`tiff_rewrite` and `movie_rewrite` found two bugs in `little_exif` 0.6,
the latest release: an EXIF entry that claims gigabytes is allocated before
its bytes are checked, and a directory chain that links back to itself is
read forever. Reading its decoder showed a third: two links to one
sub-directory panic. kei now walks the EXIF
directories before every `little_exif` decode and treats such a block as
unreadable (`src/download/metadata/exif_bounds.rs`). The repros are
`fuzz/seeds/tiff_rewrite/regression-exif-oom.tif` and
`fuzz/seeds/movie_rewrite/regression-exif-loop.bin`.

`jpeg_rewrite` found a fourth: a GPS version stored as 16-bit numbers panics
when one does not fit in a byte. The GPS altitude reference panics the same
way, and also when it is empty text. kei refuses these blocks in the same walk.
kei caught the panic before that, but libFuzzer stops at any panic. The repro is
`fuzz/seeds/jpeg_rewrite/regression-gps-version-short.jpg`.

`jpeg_rewrite` also found a JPEG the XMP Toolkit writes kei's values into but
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

## Adding a target

1. Pick something whose input crosses a trust boundary - network response or on-disk file. A pure-internal helper isn't worth a fuzz target.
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
an XMP packet with a capture date, UTC offset and location. The
`regression-iloc-oom*` seeds beside it made an earlier HEIF reader allocate
gigabytes.

`corpus/<target>/` and `artifacts/<target>/` stay gitignored because
they grow into the megabytes and aren't deterministic across runs.
