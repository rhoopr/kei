# Media fixture corpus

The 13 media files in `media-manifest.json` cover transfer and metadata without
Apple credentials, external downloads, or encoders during tests. Their total
size is 7,959,356 bytes. Four existing structural regression seeds add 2,747
bytes. The enforced budget for all 17 files is 8 MiB.

## Coverage

| Fixtures | Purpose | Tests that read them |
| --- | --- | --- |
| `media/pattern.jpg` | Valid JPEG response body | `download::file::transfer` 416 recovery tests (`tactical_complete_part_416_recovers_with_full_download` and two others) |
| `media/pattern.dng` | Valid TIFF-based RAW | `is_embed_writable_path_keeps_tiff_based_raw_files_sidecar_only` |
| `media/pattern.mov`, `media/pattern.mp4`, `media/apple-live.mov` | Movie layouts for embedded XMP | `download::metadata::xmp_writer` movie tests (`movie_fixtures`, `dated_mp4`, `quicktime_supported_movie_still_embeds_metadata`) |
| `apple-hdr-gainmap.heic`, `white_1x1.avif` | Independent Apple HDR/tiled and AVIF layouts | `download::heif::xmp_write` (`rewrite_xmp_is_readable_by_an_independent_heif_reader`, `rewrite_xmp_targets_the_primary_packet_in_a_real_apple_hdr_capture`), `download::metadata` HEIF writer and memory tests |
| `media/apple-live.heic`, `media/apple-live.mov` | Authentic Apple Live Photo pair with matching identifiers | `media_fixtures::bundled_live_photo_pair_retains_matching_synthetic_identifier` |
| `media/metadata.jpg`, `media/pattern.png`, `media/pattern.heic`, `media/pattern.avif`, `media/icloud-still.heic` | Controlled metadata and extra formats | Integrity checks in `tests/media_fixtures.rs`, and the end-to-end sync below |

`the_media_corpus_is_saved_byte_for_byte_then_stays_quiet` in
`src/sync_core/tests/cycle.rs` runs a full sync cycle over all 13 media files, with
`media/apple-live.mov` served as the Live Photo video of `media/apple-live.heic`.
It checks each saved file's SHA-256 against the manifest and its row, then
checks that a repeat run downloads nothing. The `heif-rewrite/` and
`jpeg-rewrite/` seeds are not part of it.

`tests/media_fixtures.rs` verifies file sizes, SHA-256 hashes, the corpus budget,
manifest completeness, packaged licences and recipes, and the shared Live Photo
identifier. A deliberate
same-size mutation proves the integrity check fails on changed bytes.
Malformed and truncated variants are derived in tests; extra binary copies
are not needed.

The synthetic DNG is a valid 32x32 uncompressed Bayer image. LibRaw, through
rawpy 0.27.1, decoded its mosaic and rendered RGB independently of tifffile.
It tests RAW transfer without adding a 31 MB camera file. It is not Apple
ProRAW. The synthetic movie is not an authentic Live Photo.

## Provenance and licences

Synthetic files are generated for kei and use the repository MIT licence.
`media/encoders.json` records the independent encoder versions.

The flower Live Photo comes from Rhet Turnbull and the OSXPhotos contributors:

- Repository revision: `cbe5a1d1df3719caaf07d1940ce0b32a6b85c191`.
- Original [still](https://github.com/RhetTbull/osxphotos/blob/cbe5a1d1df3719caaf07d1940ce0b32a6b85c191/tests/test-images/IMG_1853.HEIC) and [movie](https://github.com/RhetTbull/osxphotos/blob/cbe5a1d1df3719caaf07d1940ce0b32a6b85c191/tests/test-images/IMG_1853.mov).
- The [test attribution](https://github.com/RhetTbull/osxphotos/blob/cbe5a1d1df3719caaf07d1940ce0b32a6b85c191/tests/README.md#attribution) places its test imagery under CC BY 2.0. A copy is in `LICENSE-osxphotos-media`.
- These are modified copies: GPS and location-accuracy tags were removed,
  the still's photo identifier was removed, both pairing identifiers were
  replaced with one synthetic identifier, and PCM audio samples were zeroed.
- `media/sanitization.json` records original hashes and preservation checks.
  The flower scene was visually reviewed. The distributed audio decodes
  entirely to silence. No GPS, location, or camera serial tags remain.
- All video and timed-metadata packets retain their exact payloads, sizes,
  timestamps, and durations. The still decodes to identical pixels. Neither
  image nor video was transcoded.

These are Apple camera/Photos fixtures. Their exact iCloud delivery history is
not documented, so they are not labelled as iCloud downloads. Provider/API
compatibility remains the responsibility of live tests. Byte-format coverage
does not depend on an unverifiable claim about a file's transport history.

The existing HDR sample is from
[`johncf/apple-hdr-heic`](https://github.com/johncf/apple-hdr-heic/blob/286d5b094f0bd901a35aa0b8582746aedcb32bb4/tests/data/hdr-sample.heic),
under the MIT terms in `LICENSE-apple-hdr-gainmap`. Its technical Apple photo
identifier is retained; it has no GPS or serial-number tags. The existing
1x1 AVIF is from
[`libavif`](https://github.com/AOMediaCodec/libavif/blob/cbb391c194ee15cf9607e517c269ed99e6bf0197/tests/data/white_1x1.avif),
under `LICENSE-libavif-white-1x1`.

`sample.heic` remains a separate legacy fixture for existing owner tests.
This corpus does not change its bytes or claim additional provenance for it.

### Maintainer-contributed iCloud sample

`media/icloud-still.heic` was downloaded from the maintainer's iCloud Photos
shared library with kei on 2026-09-27. The maintainer confirmed ownership and explicitly
authorized sanitized samples under MIT. `LICENSE-icloud-media` contains the
licence. This is an iCloud-delivered Apple HEIC, not a synthetic encoding.

The maintainer selected this Friday-evening sunset. It shows the sky, trees,
and a yard, with no people, documents, or visible addresses.
Sanitization removes Apple maker notes, identifiers, and primary XMP
(including region tags and capture dates). It replaces EXIF capture timestamps
with a fixed date. Technical auxiliary XMP values remain unchanged, as verified by ExifTool. The HEVC image data, auxiliary
images, orientation, and HDR metadata remain. FFmpeg decoded the original and
sanitized sample to identical pixels. The source hash and checks are in
`media/icloud-sanitization.json`; original filenames and account metadata are
not distributed. The pinned sanitizer needs the privately retained original.

## Reproduction

Normal tests read the committed bytes. Regeneration is a maintainer operation
and needs a new output directory. Do not regenerate fixtures during tests.

Use Pillow 12.3.0, pillow-heif 1.8.0, numpy 2.5.3, and tifffile 2026.9.20 in
an isolated Python environment. The HEIC wheel used libheif 1.23.4 and x265
4.2+1-e444744. Pillow used libavif 1.4.2. Generation also used FFmpeg 8.1.1 and
ExifTool 13.59.

```sh
python3 scripts/fixtures/generate.py /tmp/kei-new-media --exiftool /path/to/exiftool
python3 scripts/fixtures/sanitize_live_photo.py /path/to/pinned-originals /tmp/kei-new-live-photo --exiftool /path/to/exiftool
python3 scripts/fixtures/sanitize_icloud_still.py /path/to/contributed-original.heic /tmp/kei-new-icloud --exiftool /path/to/exiftool
```

The sanitizer rejects source hashes other than the pinned originals. It
checks unchanged non-audio packets, silent decoded audio, identical decoded
still pixels, retained pairing/timed metadata, and removal of location tags.
Review new bytes and encoder changes before updating manifest hashes.

### Independent rewrite check

`rewrite_xmp_is_readable_by_an_independent_heif_reader` in
`src/download/heif/xmp_write.rs` has ExifTool read the HEIF rewriter's output,
so a reader kei does not own checks which packet the rewrite targets. It skips
when ExifTool is not installed; set `KEI_REQUIRE_HEIF_ORACLE=1` to make it fail
instead, as CI does on Linux:

```sh
KEI_REQUIRE_HEIF_ORACLE=1 cargo test --all-features --lib rewrite_xmp_is_readable_by_an_independent_heif_reader
```

## Source packaging

`just test packaging` checks the release archive and runs
`scripts/fixtures/check-package.sh`. The latter extracts a real Cargo source
package and runs the integrity and production-path tests in optimized builds,
with all features and without default features. Cargo includes fixtures,
licences, the manifest, and generation recipes in the source package.

Cargo excludes the nested `fuzz/` package. Four existing HEIF owner tests'
inputs are therefore copied to `heif-rewrite/`, and one JPEG writer test's input
to `jpeg-rewrite/`, with hashes in the manifest.
The package check compares these copies with their fuzz seeds before packing.
These small structural cases complement the independent media; they are not
valid-camera-media samples. No existing regression test is removed.

Media is loaded only by test code. It is not embedded in the production
executable. The runtime image receives the compiled executable, not this
corpus. A package check uses committed fixture bytes and never fetches media
or runs an encoder.

## State database fixtures

`state-schema/` holds one SQLite file for every form of the sync state
database kei has written, and the snapshot of opening it with this build.
`src/sync_core/state/tests/migrations.rs` opens a copy of each, compares the
result with its `.txt` snapshot, and checks that a second open changes
nothing. The snapshot holds the schema version, `sqlite_master`, and every
row of `files`, `imported`, `leftovers` and `kv`. When a file cannot be opened,
it holds the error instead.

Each file was written by the `State::init` of the commit in its name, with rows
in the columns that build wrote:

| Fixture | Written by |
| --- | --- |
| `v0-stopped-first-open` | A first open that stopped after creating schema 7's catalog tables, before `files` and the version |
| `v1-ee79181` | Schema 1 as first written, before linked assets. Current kei cannot open it (`no such column: link_zone`) |
| `v1-b556a9c-no-imported` | Schema 1 with linked assets and smart folders, before the `imported` table |
| `v1-d9cb9e9`, `v2-a29d646`, `v3-d5af0a2` | Schemas 1, 2 and 3 with `imported` |
| `v3-d5af0a2-no-imported` | Schema 3 without `imported`, which the schema 4 step skips |
| `v3-d5af0a2-stopped-at-four` | Schema 3 after a schema 4 build added `imported.source_sha` and stopped before writing the version |
| `v4-d1516aa`, `v4-beta4` | Schema 4 as first written and as v0.30.0-beta.4 wrote it |
| `v4-b17802f` | Schema 4 with `leftovers`, before `imported.meta_fields` and `imported.meta_hash` |
| `v4-d25195b` | Schema 4 with every table and column added without a version bump |
| `v4-beta4-then-d25195b` | beta.4's file opened by `d25195b`, which added those columns to the existing table |
| `v4-beta4-stopped-at-five` | beta.4's file after a schema 5 build added `files.may_replace` and `files.held` and stopped before writing the version |
| `v5-b331a65`, `v6-e94bba5`, `v7-d12f04e` | Schemas 5, 6 and 7 |
| `v7-beta4-then-d12f04e` | beta.4's file upgraded by schema 7, as v0.30.0 upgraded most users' files |

Two snapshots need no file: `v0-new` is a new file, and `newer-schema` is
`v7-d12f04e` marked with the next schema version, which kei refuses.

Schemas 1 to 3 only exist on the branch of pull request #1141. To build the
files again into a new directory:

```sh
git fetch origin refs/pull/1141/head
python3 scripts/fixtures/state_schema.py /tmp/kei-new-state-schema
```

The script copies each commit's `State::init`, schema constants and helpers
from git into a scratch crate, unchanged apart from the return type, and runs
them. To change a snapshot on purpose, run
`KEI_UPDATE_STATE_SNAPSHOTS=1 cargo test --lib schema_snapshot` and review the
diff.
