# Metadata write boundaries

Metadata writing is opt-in: without a field listed in `[metadata].embed` or `[metadata].sidecar`, no pass runs and no file is touched. Each output writes and updates only its listed fields. [Metadata output](../../metadata.md) describes the user-visible rules; this page covers how the pass keeps media safe.

Capture-timestamp replacement needs `--refresh-metadata --repair-capture-timestamps` and `capture-date` in `embed`.

## The pass

`src/sync_core/metadata.rs` runs after the download step in each cycle, only when downloads are enabled. It never reads or moves a zone's sync position and never changes whether a copy counts as saved.

A copy is visited when its metadata may be stale: after it is downloaded or adopted, when its photo changes in iCloud (any re-observation replans it), when the metadata settings change, and on `--refresh-metadata`. Each visit:

1. Settles an interrupted replacement at the path, hashes the file, then settles the temporary file a stopped run recorded beside it (`TEMP_FILE_DELETE_REQUIRES_DURABLE_OWNERSHIP`, and the [states it covers](../sync-core.md#metadata-temporary-files)).
2. Accepts a pending receipt: if the file holds the bytes kei recorded just before publishing, those bytes become the recorded copy.
3. Leaves the copy alone and marks it locally modified when the file no longer holds the recorded bytes.
4. Builds the payload from the stored records (`src/download/metadata_pass/`): capture time and offset, rating, location, title, description, keywords, and album titles when enabled. People stay empty: iCloud's person names are not part of the change feed.
5. Skips the copy when the payload hash matches the one last written.
6. Plans the embedded write against what the file already holds (`planning.rs`), records a receipt with the prepared output's SHA-256 and the fields it owns, and publishes.
7. Writes or updates the `.xmp` sidecar when enabled.
8. Records the payload hash and, after an embedded write, the new SHA-256 and owned fields.

A supported media file with no native EXIF or XMP metadata is valid empty input. Missing native metadata does not refuse an embedded XMP write or prevent the sidecar write.

A failure leaves only that copy to retry on the next pass. A lasting refusal, where the
writer rejects the file's own layout (a HEIF item graph it cannot rewrite safely,
damaged EXIF the toolkit cannot parse, or a movie the toolkit would change outside its
XMP), is recorded against the payload
hash and the kei version. Later passes count the copy as refused, not failed, and do not
redo the rewrite until the file, its values, the settings or kei change. The sidecar
is still written.

## Field ownership

`files.meta_fields` lists the embedded fields kei wrote into a copy. A field iCloud explicitly cleared is removed only when kei owns it; camera and third-party values stay. A new download resets ownership, since the new bytes carry none of kei's writes. Copies carried over from a previous release start with no owned fields.

Datetime and GPS are written only when the file has none, except under explicit capture-timestamp repair. Rating and description follow iCloud. Orientation is filled only for the untransformed original, proven by the bytes kei downloaded.

A sidecar records the fields kei wrote in its own `managedFields` property. Listed fields that iCloud has a value for are set whoever wrote the old value; a field is cleared only when that property names it.

### Capture-timestamp repair in HEIF

Repair of a HEIF replaces the capture time, time zone and subseconds in place, without resizing or moving anything in the EXIF, and the writer reads them back with kei's own reader before publication. EXIF that also describes the photo's HDR version, as on iPhones, is repaired like any other. A HEIF whose EXIF little_exif rejects is repaired when kei's reader finds a capture time and a time zone in it, and subseconds when iCloud gives them; otherwise its capture time stays and its other fields are written. A HEIF whose EXIF kei's reader cannot read still plans the repair, which fails and stays due.

## GPS provenance

Sidecars read the media's own GPS facts on each attempt. Native horizontal accuracy is included only when the file's coordinates equal iCloud's. A read failure keeps the existing sidecar values and retries.

## HEIF writer

HEIF-family XMP updates use the byte-preserving item-map writer. It rejects layouts it cannot change without re-encoding item data it does not understand.

**Finding the packet.** A file may hold one XMP item per image, so probe and write both resolve the packet through its `cdsc` association with the primary image. An unassociated packet answers for the primary only when it is the sole candidate. An item map where several are equally plausible is refused. The probe reads both XMP and the Exif item associated with the primary image before planning datetime or GPS writes.

**HDR tone maps.** A new XMP item gets a `cdsc` reference naming the primary image. It gets the same two targets as the Exif item, so Apple keeps the HDR rendition, only when:

- the primary is the first input of one `tmap`;
- its sole Exif descriptor already names exactly the primary and that tone map; and
- no existing XMP item already describes that tone map.

Missing, conflicting, additional or ambiguous evidence fails closed. So do external item data references, and top-level boxes whose absolute offsets are not adjusted.

**Placement.** New item data goes at the end of the file, or before the `mpvd` and `sefd` boxes that end a motion photo, because phones find its video by counting back from the end. Samsung's `sefd` data can also hold the video's offset in the file, which is updated when the video moves.

**Validation.** Before publication, these must be byte-identical apart from that offset: every construction-method-0 item other than the resolved XMP packet, every opaque `meta` sub-box, and a motion photo's video at the end of the file. Re-reading the rewritten file must resolve the packet just written, allowing for the space padding an in-place replacement leaves in the reused extent.

## Publishing a rewrite

Every embedded writer exclusively creates a unique sibling and replaces the source only while the displaced bytes still match the approved fingerprint. The metadata pass passes the recorded fingerprint into the writer, which closes the gap between its own check and the writer's read. The prepared file is hashed once, by the writer that checked it, and that hash goes into the receipt. Publication reads the new file again only when it has to put the old one back.

- Existing files and links at candidate temporary paths are left alone.
- A safe failure before the exchange removes only the uniquely owned prepared file.
- A concurrent edit keeps the source, marks the copy locally modified, and leaves any ambiguously displaced entry at its reported sibling path.

On Linux and macOS the replacement is a new file. It keeps the source's permission bits and, when the filesystem allows, its modified time, but not its owner, group, ACLs or extended attributes. On Windows, `ReplaceFileW` carries the old file's ACLs and attributes over.

### Filesystems that cannot swap two files

NFS on Linux and SMB shares on macOS reject the atomic exchange, so kei uses the move-aside fallback in `src/download/file/move_aside.rs`:

1. Rename the original to `.kei-moved-aside-` plus the SHA-256 of the destination filename, beside the destination, and check it against its approved fingerprint.
2. Publish the prepared file without replacing anything.
3. Remove the moved-aside original.

The final path is empty between steps 1 and 2.

The download step, the metadata pass and the upgrade's carry-over settle that path before they compare a copy's bytes, and the sidecar writer settles the sidecar's. Settling:

- puts the moved-aside file back when nothing is at the destination;
- otherwise removes it, only while it holds the bytes the copy's row recorded or is the very file now at the destination;
- otherwise keeps and logs it, and no writer replaces the destination while it is there (`refuse_if_blocked`).

Settling does not mark a copy saved by itself, and previews do not settle. A `.kei-replace-` folder left by an earlier kei is warned about and never removed. See [storage support](../../storage.md#replacing-a-copy).

## Memory use

HEIF rewrites run at the same time, up to `[download].threads` (10 by default, 64 at
most). Each one streams the image data and holds only the metadata: at most 8 MiB each
of item tables, EXIF and XMP (`MAX_RETAINED_DATA_BYTES`), and what the parsers build
from them. A larger block is refused before it is read. The memory per file therefore
depends on the size of its metadata, usually far below 1 MiB, and not on the size of
the photo.

## Movie preparation

`src/download/metadata/movie_layout.rs` checks MP4 and MOV files on both sides of
the XMP Toolkit write, with bounded reads and box counts. The toolkit is a patched
build pinned by `[patch.crates-io]` in `Cargo.toml`. A file counts as a movie
when the toolkit would open it as one: an `ftyp` first box, or QuickTime top-level
boxes up to `moov`, including `pnot` previews and other boxes with printable names.

Before the write, it checks movie box boundaries in the temporary copy. A nested
`meta` may be an ISO FullBox or a bare QuickTime atom; the position of its first
`hdlr` child tells them apart. The optional four-byte zero terminator is accepted
only at the end of a `udta` child list.

The toolkit maps `xmp:CreateDate` and `xmp:ModifyDate` onto the `mvhd` creation
and modification times. kei keeps the values the toolkit read from `mvhd`, so the
native times are never replaced; kei's capture date goes into the other date
properties.

After the write, it compares the temporary copy with the original before
publishing (`MOVIE_EMBED_REWRITE_PRESERVES_MEDIA`). The toolkit may change only:

- the XMP packet: `moov/udta/XMP_` in QuickTime files, or a top-level XMP `uuid`
  box in ISO MP4 files;
- padding (`free`, `skip`, `wide`), including the old `moov` it turns into `free`
  when the new `moov` no longer fits and is written at the end of the file;
- the location of `moov` itself;
- the `udta` atoms it owns in QuickTime files: `Cr8r`, derived from
  `xmp:CreatorTool`, and `cprt`, reconciled with `dc:rights`.

Every other top-level box, such as `ftyp` and `mdat`, must keep its offset, size
and bytes, so the chunk offset tables still point at the same media. Every other
`moov` child, including `mvhd`, tracks and QuickTime `meta`, and every other `udta`
child must keep its bytes and order. Any other change, or a malformed rewritten
file, is a lasting refusal: the original media is kept and the copy's metadata is
not rewritten again until the file or its values change. If the original changed
during the comparison, the copy is reported as changed locally instead.

The comparison reads the rewritten file once and also yields the fingerprint that
goes into the receipt, and the source is fingerprinted while it is copied, so neither
costs a whole-file read of its own.
