# Metadata output

kei captures provider metadata in SQLite. Two lists in `[metadata]` choose what it writes: `embed` names the fields written into the media file, and `sidecar` names the fields written into an `.xmp` sidecar next to it. A missing or empty list turns that output off. Runs without a config write nothing. Setup writes `config_version = 2` with the standard embedded fields listed and sidecars off. Review the generated settings before syncing.

```toml
config_version = 2

[metadata]
embed = ["rating"]
sidecar = ["capture-date", "rating", "title", "keywords"]
```

Fields: `capture-date`, `orientation` (embedded only), `rating`, `location`, `description`, `title`, `keywords`, `albums` and `people`. Each output writes only what its list names, so location reaches a sidecar only when `sidecar` lists `location`. See the [field reference](#field-reference).

Listing a field authorizes initial output and later updates to it in kei-managed files. Ordinary date and GPS output still preserve existing values under their probe checks. Replacing an existing capture timestamp requires the separate repair option. Adding a field writes it to saved copies on the next sync. Removing a field stops new writes of it in that output; values kei already wrote stay in the media files and sidecars, the same for both outputs. Delete or edit those files yourself if a value must go. The one exception is `keywords` and `albums`, which share one XMP property (`dc:subject`). While either is listed, kei writes that property with only what is listed, so removing one of the two drops the values kei wrote for it. Remove both to leave the property as it is.

Sidecars leave media bytes unchanged. Embedded writes change local bytes and
record their resulting checksums. Back up originals before enabling them.

`orientation` fills absent orientation only on JPEG/TIFF originals qualified by the provider's original-resource checksum and a verified download's unchanged bytes. Existing orientation, edited renditions, asset-level resource overrides and ambiguous evidence are preserved. Native-only builds conservatively skip files containing XMP because they cannot prove the packet has no orientation. Native-only builds support `capture-date`, `orientation`, `rating`, `location` and `description` in `embed`, not sidecars or the XMP-only fields. Provider-internal fields are excluded from new output.

### Configs from before v0.30

Configs from v0.26 and earlier chose metadata output with nine switches. kei no longer reads them: a config that still has one is refused, and the message gives the `embed` and `sidecar` lines that write the same output. With those lines, no saved copy is checked again. The switches translate to the lists like this:

| Switch | Same output in the lists |
| --- | --- |
| `set_exif_datetime`, `set_exif_orientation`, `set_exif_rating`, `set_exif_gps`, `set_exif_description` | `capture-date`, `orientation`, `rating`, `location`, `description` in `embed` |
| `embed_xmp` | `title` and `keywords` in `embed` |
| `xmp_sidecar` | `sidecar = ["capture-date", "rating", "location", "description", "title", "keywords"]`: the old sidecar carried every field iCloud supplies, location included, whatever the `set_exif_*` switches said |
| `include_albums`, `include_people` | `albums`, `people` in `sidecar` when `xmp_sidecar` was on, and in `embed` when `embed_xmp` was on |

Drop `location` from `sidecar` if sidecars should not carry GPS.

With `embed_xmp` on, v0.10 to v0.26 also wrote `kei:hidden`, `kei:archived`, `kei:mediaSubtype` and `kei:burstId` into photo files. Nothing reads them, and their values date from that write. kei removes them the next time it writes XMP metadata into the file, and never rewrites a file just for this. They are safe to ignore. Removing them with another tool makes kei treat the file as locally modified, so it stops updating it.

## Capture, output, and repair

kei stores each photo's provider record in its catalog as it lists the library.
When a metadata writer is enabled, a separate pass after downloads updates every
saved copy whose catalog record or metadata settings changed since kei last wrote
it, up to `[download] threads` copies at a time. A changed setting makes every
saved copy due once. The pass never holds back the sync position or download
completion, and a failed write leaves only that copy to retry next cycle. A failed
write makes the cycle a partial failure and a one-time sync exit 5 until it
succeeds; the copy itself stays saved, and its sidecar is still written. When a
writer refuses the file as it is (its format or layout, XMP it cannot read, or a
format a build without `xmp` does not write), the copy is reported as refused
each cycle, not as failed, its sidecar is still written, and the write is
retried only after the file, its iCloud values, the settings or kei change.

Only copies that still hold the bytes kei recorded are written. A copy that
changed locally is left alone and counted as locally modified. Embedded metadata
is not written into a file a sync found in place on its own until
`kei import-existing` hands it to kei, or into a read-only file; their sidecars
are still written, and `kei status` counts them as needing you. See
[copies that need you](backup-maintenance.md#copies-that-need-you). Each cycle logs
how many copies were written, already up to date, locally modified, failed,
refused or waiting.
`kei status` and the JSON report count the writes still owed and the ones the
writer refused, from the saved state; see [checking a run's
result](backup-maintenance.md#report-and-notifications). Captured data alone
does not authorize local writes.

An explicit [metadata refresh](backup-maintenance.md#refresh-catalogue-and-configured-outputs)
makes every saved copy in the selected libraries due without downloading media
again. Capture-timestamp replacement and damaged-copy replacement each need
separate consent.

## Dates and format support

Capture dates use Apple's usable per-asset offset; otherwise they use host-local
rendering. Date-only filters compare that calendar date. Datetime and relative
interval filters compare an instant. Capture/addition milliseconds are retained
in the catalogue and supported sidecar output, not newly written as native EXIF
subseconds.

Ordinary datetime output preserves native timestamps. When safe, it adds a
matching offset or fills a missing timestamp. Replacing an existing timestamp
requires the explicit capture-repair command and its evidence checks.

| Output | Capability |
| --- | --- |
| Native JPEG/TIFF EXIF | Available without the `xmp` Cargo feature |
| JPEG/PNG/TIFF embedded XMP | Adobe XMP Toolkit with `xmp` |
| MP4/MOV embedded XMP | Adobe XMP Toolkit with `xmp`; not a promise of native movie-tag rewriting |
| HEIC/HEIF/AVIF embedded metadata | Byte-preserving item-map XMP writer with `xmp`; supported layouts only |
| RAW and other media | XMP sidecars with `xmp`; no general embedded-write promise |

### Field reference

What each field writes into the media file (embedded) and into the sidecar.
Each output writes the fields its own list names.

| Field | iCloud value | XMP property | Embedded rule |
| --- | --- | --- | --- |
| `capture-date` | Capture date and time zone offset | `exif:DateTimeOriginal`, `xmp:CreateDate`, `xmp:ModifyDate`, `photoshop:DateCreated`, `exifEX:OffsetTimeOriginal` | Only when the file has no capture date, unless capture repair is requested. Never for a photo iCloud sent without a capture date: kei does not make one up. In movies, `xmp:CreateDate` and `xmp:ModifyDate` keep the movie header's own times |
| `rating` | Favorite | `xmp:Rating` | Favorite is rating 5; unfavoriting clears only a rating kei wrote |
| `location` | Location | `exif:GPSLatitude`, `exif:GPSLongitude`, `exif:GPSAltitude` | Only when the file has no GPS |
| `description` | Caption | `dc:description` | Falls back to the title when there is no caption |
| `title` | Title | `dc:title` | |
| `keywords` | Keywords | `dc:subject` | |
| `albums` | Album names | `dc:subject` | Added to the keywords, or written alone when `keywords` is not listed |
| `people` | People | `iptcExt:PersonInImage` | Currently always empty: iCloud's person names are not in the change feed |
| `orientation` | Orientation | `tiff:Orientation` | JPEG/TIFF originals only, when absent; not a sidecar field |

With `location`, sidecars also carry GPS time, speed and, with matching evidence, horizontal
accuracy read from the media's own EXIF (see [GPS accuracy](#gps-accuracy)). A sidecar is named after the full media
filename: `IMG_0001.HEIC.xmp`.

### Format reference

| Format | Embedded writer | Where XMP goes | Other changes the writer makes |
| --- | --- | --- | --- |
| JPEG, TIFF | XMP Toolkit | XMP packet | Reconciles matching native EXIF and IPTC fields; in a JPEG every segment but EXIF, XMP and IPTC and all image data, in a TIFF the image data and the tags that decode it, are checked byte for byte |
| JPEG, TIFF without `xmp` | little_exif | No XMP | Native EXIF date, offset, GPS, description, rating and orientation; checked like the XMP Toolkit writes |
| PNG | XMP Toolkit | XMP text chunk | Every non-XMP chunk is compared byte for byte; trailing data after `IEND`, duplicate XMP chunks and an unreadable XMP packet refuse the embed but keep the sidecar |
| HEIC, HEIF, AVIF | kei's item writer | XMP item of the primary image | Native Exif capture time only under capture repair; every other item is checked byte for byte; existing XMP that is not UTF-8 refuses the embed but keeps the sidecar |
| MOV | XMP Toolkit | `moov/udta/XMP_` | May move `moov` to the end of the file; `Cr8r` and `cprt` follow `xmp:CreatorTool` and `dc:rights` |
| MP4 | XMP Toolkit | Top-level XMP `uuid` box | May move `moov` to the end of the file |
| Camera raw (DNG, CR2, NEF, ARW and other TIFF-based raw), anything else | None | Sidecar only | |

Formats are recognised by their first bytes before their extension, except
that raw extensions always mean sidecar only, even though those files are TIFF
inside. JPEG, TIFF, PNG and movie rewrites are compared with the original before
publication; anything outside the changes listed above refuses the write and
keeps the original (see [metadata write
boundaries](dev/architecture/metadata.md#movie-preparation)).
QuickTime text items such as `©nam` and Apple's `mdta` metadata are left as they
are.

`capture-date` in `embed` includes supported HEIF XMP datetime output with
`xmp`; it is not limited to JPEG/TIFF. The default Cargo feature enables the
capability, not automatic mutation. Unsupported formats can still have sidecars.

### HEIF safety and limits

HEIC/HEIF/AVIF embedding requires enabled metadata settings. The production writer edits
the primary image's XMP item map and preserves encoded image bytes and auxiliary
gain-map, depth, and matte content. Reading source GPS, probing existing values and
writing all use one reader, so they pick the same Exif item: the one whose `cdsc`
names the primary image, or else the only Exif item that describes no image. Several
candidates, or a primary item missing from `iinf`, count as unreadable.
Tone-map scope must be proven by item relationships. Ambiguous relationships,
conflicting XMP ownership, external item data, and unsupported layouts fail
without replacing the media.

A media download can succeed while its metadata write fails and remains pending.
Inspect metadata failures, not only downloaded/failed counts. This safe writer
prevents the old corruption path; it does not detect or restore every historically
damaged container. Capture-timestamp repair is not general HEIF repair. In a photo
with a malformed EXIF field, it fixes the capture time only when the EXIF also has a
time zone, and a place for fractions of a second when iCloud gives them. Otherwise
that time stays as it is and kei still writes the photo's other metadata.

## What kei changes in existing metadata

kei updates the fields you list, and can clear a value it wrote earlier that
iCloud no longer has. It leaves every other property alone, including ones you
or another program added. A value already in a sidecar does not always stay:
kei replaces or clears a listed field when its records show that kei wrote the
value. A sidecar kei cannot read, that is malformed, or that changes while kei
writes it is left untouched, and kei tries again on a later sync. kei never
throws such a sidecar away to start a new one.

When `albums` or `people` is listed in `embed` or `sidecar`, sidecar rewrites
add and remove album names, and people, as membership changes. Album names are
there from the first write. Each saved copy's sidecar is retried on its own. The
still and the video of a Live Photo each keep their own dimensions and
duration. kei does not take over sidecars it has no record of writing.

kei clears an embedded field only when the field is listed, iCloud now says it
has no value, and kei's records for that file show that kei wrote the field.
The value in the file must still be the one kei wrote. A value kei found already
in the file and left as it was does not count as kei's. A missing or malformed
iCloud field, or an album or person kei has not seen, never removes anything.
Camera fields, your changes and other properties stay, including GPS tags from
the camera that kei's first write did not change.

If kei stops while saving a rewritten file or its state, the next sync still
knows what the rewrite wrote. A first download records which fields kei wrote
once the file is in place. A file already at the path gains nothing from a
temporary download kei threw away. Records from earlier releases that do not
say which fields were written never allow clearing. Rewrites keep the file's
modification time. Removing a field or output from the config does not clean
up what kei already wrote.

A sidecar kei has no other reason to update is not rewritten when a newer kei
writes sidecars differently; see [#799](https://github.com/rhoopr/kei/issues/799).

### GPS coordinates

kei uses the first valid location iCloud sends: its newer location field, then
its older one, then plain latitude and longitude. Latitude must be a number
from -90 to 90, and longitude from -180 to 180; zero and the end values are
valid. An invalid location is skipped for the next one. An invalid altitude is
left out and the coordinates are kept. These checks apply when kei reads
iCloud's data; kei does not go back over values it saved before or files
already on disk.

### GPS accuracy

In sidecars, kei adds the horizontal accuracy the camera recorded only when
the file's own GPS position matches iCloud's, and kei can show that the file
still holds the bytes it downloaded: the SHA-256 it recorded at download. A
match that exists only because kei wrote iCloud's location into the file does
not count. There is no tolerance, so a rounding difference leaves accuracy out.

A new download records that SHA-256 before any metadata write. Older copies,
copies kei took over or reconciled, and copies whose bytes a metadata write
changed may have no such record, so kei can leave out an accuracy value that
looks right. kei does not use other checksums in its place. Metadata from the
camera, or that kei did not write, stays. A rewrite removes an out-of-date
accuracy value only when kei wrote it.

If kei cannot read the file to check, it still writes iCloud's values and tries
the file's own values again on a later sync. If the file reads but its metadata
is unsupported or malformed, kei writes iCloud's values only. This does not
change how GPS speed, GPS time or movie fields are handled.

## Guarded publication

Metadata writers create unique temporary files exclusively, validate stable
inputs and approved replacement fingerprints, keep the file's permission bits
and modified time (on Linux and macOS, not its owner, group, ACLs or extended
attributes), and fsync before guarded publication. Media replacement uses atomic exchange where
supported. On Linux, filesystems such as NFS that reject exchange move the old
file aside to `.kei-moved-aside-*` and then publish the new one without
replacing anything. This also applies to existing sidecars. It requires
hard-link support and briefly leaves the final path absent. The next sync puts
back or removes a file an interrupted replacement moved aside. If kei stopped
after the new sidecar was in place, the old one stays moved aside, since
nothing records a sidecar's bytes. Updates to that sidecar then wait, without
counting as failed, until you check the old one and delete it. A `.kei-replace-*` folder from an
earlier kei version is kept and reported; it can contain original user bytes.
Conflicting or changed bytes stay available and block completion instead of
being overwritten. A temporary file kei was still writing when it stopped is
kept and listed by `kei status --leftovers`; see
[Temporary metadata files](backup-maintenance.md#temporary-metadata-files).

Sidecars have their own existing-packet ownership and byte checks;
reports do not share all of these rules. A changed input cannot authorize a
blind rename over user data. Ambiguous entries stay available for inspection.
