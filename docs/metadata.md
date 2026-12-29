# Metadata output

kei can write what iCloud knows about a photo, such as its date, location, caption, keywords and albums, next to or into the saved files. Two lists in `[metadata]` choose what it writes:

- `embed` names the fields written into the photo or video itself. This changes the file.
- `sidecar` names the fields written into an `.xmp` file next to it, such as `IMG_0001.HEIC.xmp`. The photo stays as iCloud sent it.

A missing or empty list turns that output off, and without a config kei writes no metadata. `kei config setup` lists the standard embedded fields and leaves sidecars off, so check the generated settings before you sync.

```toml
config_version = 2

[metadata]
embed = ["rating"]
sidecar = ["capture-date", "rating", "title", "keywords"]
```

The fields are `capture-date`, `orientation` (embedded only), `rating`, `location`, `description`, `title`, `keywords`, `albums` and `people`. See the [field reference](#field-reference). Each output writes only the fields its own list names, so a sidecar carries GPS only when `sidecar` lists `location`.

Make a separate backup of your originals before you turn on `embed`.

## Adding and removing fields

- **Adding a field** writes it to saved copies on the next sync.
- **Removing a field** stops new writes of it. Values kei already wrote stay in photos and sidecars. Edit or delete those yourself if a value must go.
- **`keywords` and `albums`** share one XMP property (`dc:subject`). While either is listed, kei writes that property with only what is listed, so removing one of the two drops the values kei wrote for it. Remove both to leave the property as it is.

### Configs from before v0.30

Configs from v0.26 and earlier chose metadata output with nine switches. kei refuses a config that still has one, and the message gives the `embed` and `sidecar` lines that write the same output. With those lines, no saved copy is checked again. The switches translate like this:

| Switch | Same output in the lists |
| --- | --- |
| `set_exif_datetime`, `set_exif_orientation`, `set_exif_rating`, `set_exif_gps`, `set_exif_description` | `capture-date`, `orientation`, `rating`, `location`, `description` in `embed` |
| `embed_xmp` | `title` and `keywords` in `embed` |
| `xmp_sidecar` | `sidecar = ["capture-date", "rating", "location", "description", "title", "keywords"]`: the old sidecar carried every field iCloud supplies, location included, whatever the `set_exif_*` switches said |
| `include_albums`, `include_people` | `albums`, `people` in `sidecar` when `xmp_sidecar` was on, and in `embed` when `embed_xmp` was on |

Drop `location` from `sidecar` if sidecars should not carry GPS.

With `embed_xmp` on, v0.10 to v0.26 also wrote `kei:hidden`, `kei:archived`, `kei:mediaSubtype` and `kei:burstId` into photo files. Nothing reads them, and their values date from that write. kei removes them the next time it writes XMP metadata into the file, and never rewrites a file just for this. They are safe to ignore. Removing them with another tool makes kei treat the file as locally modified, so it stops updating it.

## When kei writes metadata

After the downloads of each sync, kei updates every saved copy whose iCloud details or metadata settings changed since it last wrote them, up to `[download].threads` copies at a time. The first sync after you change a setting checks every saved copy once.

kei writes only into copies that still hold the bytes it recorded:

| The copy | Embedded metadata | Sidecar |
| --- | --- | --- |
| Holds the bytes kei recorded | Written | Written |
| Changed on disk since | Left alone and counted as locally modified | Left alone |
| Was found in place by a sync, or is read-only | Not written; [needs you](backup-maintenance.md#copies-that-need-you) | Written |

A write that goes wrong affects only that copy's metadata. The copy stays saved, and the sidecar is still written:

- **Failed.** kei tries again next sync. Until it succeeds, each cycle is a partial failure and a one-time sync exits with code 5.
- **Refused.** The file's format or layout does not allow a safe write, or its existing metadata is damaged. This is not a failure. kei tries again only after the file, its iCloud values, the settings or kei change.

Metadata never holds back downloads or makes the backup incomplete. Each cycle logs how many copies were written, up to date, locally modified, failed, refused or waiting. `kei status` and the [JSON report](monitoring.md#metadata-writes) count the writes still owed and the refused ones.

To check every saved copy again without downloading anything, run a [metadata refresh](backup-maintenance.md#refresh-catalogue-and-configured-outputs).

## Dates

kei writes the capture date with the time zone offset iCloud has for the photo. Without a usable one, it uses the time zone of the computer kei runs on. In a photo, kei keeps the capture time that is already there. It adds a missing time zone that matches it, or fills in a missing time.

To replace the capture times in your photos with iCloud's, use the separate [capture time repair](backup-maintenance.md#replace-capture-timestamps). It asks for its own flag because it can overwrite what the camera wrote. In a photo with a damaged EXIF field, it fixes the time only when the EXIF also has a time zone, and a place for fractions of a second when iCloud gives them. Otherwise that time stays as it is, and kei still writes the photo's other metadata.

Fractions of a second go into sidecars, and are not newly added to a photo's EXIF.

### Field reference

What each field writes. The rules in the last column apply to the photo or video itself; sidecars always follow iCloud.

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

### Format reference

The standard builds and the Docker image include the `xmp` feature. A build without it writes no sidecars, and embeds only `capture-date`, `orientation`, `rating`, `location` and `description` into JPEG and TIFF files. It leaves the orientation of a file that contains XMP alone, because it cannot tell whether the XMP has one.

| Format | Embedded writer | Where XMP goes | Other changes the writer makes |
| --- | --- | --- | --- |
| JPEG, TIFF | XMP Toolkit | XMP packet | Reconciles matching native EXIF and IPTC fields; in a JPEG every segment but EXIF, XMP and IPTC and all image data, in a TIFF the image data and the tags that decode it, are checked byte for byte |
| JPEG, TIFF without `xmp` | little_exif | No XMP | Native EXIF date, offset, GPS, description, rating and orientation; checked like the XMP Toolkit writes |
| PNG | XMP Toolkit | XMP text chunk | Every non-XMP chunk is compared byte for byte; trailing data after `IEND`, duplicate XMP chunks and an unreadable XMP packet refuse the embed but keep the sidecar |
| HEIC, HEIF, AVIF | kei's item writer | XMP item of the primary image | Native Exif capture time only under capture repair; every other item is checked byte for byte; existing XMP that is not UTF-8 refuses the embed but keeps the sidecar |
| MOV | XMP Toolkit | `moov/udta/XMP_` | May move `moov` to the end of the file; `Cr8r` and `cprt` follow `xmp:CreatorTool` and `dc:rights` |
| MP4 | XMP Toolkit | Top-level XMP `uuid` box | May move `moov` to the end of the file |
| Camera raw (DNG, CR2, NEF, ARW and other TIFF-based raw), anything else | None | Sidecar only | |

kei goes by a file's first bytes before its extension. Raw extensions are the exception: they always mean sidecar only, even though those files are TIFF inside. QuickTime text items such as `©nam` and Apple's `mdta` metadata are left as they are.

Before kei puts a rewritten file in place, it compares it with the original. If anything outside the changes listed above differs, kei keeps the original and refuses the write. [Metadata write boundaries](dev/architecture/metadata.md) has the details.

### HEIC, HEIF and AVIF

kei adds or updates only the main image's metadata. The encoded image and the extra images inside the file, such as the HDR gain map, depth map and portrait matte, keep their bytes. kei refuses a file when it cannot tell for certain which metadata belongs to the main image, when image data is stored outside the file, or when the layout is one it does not support. The photo stays as it is.

kei does not find or repair HEIC files that another program damaged, or that an old kei release did.

## What kei changes in existing metadata

kei updates the fields you list and leaves every other property alone, including ones you or another program added. In a photo, `capture-date`, `location` and `orientation` are only filled in when missing.

It clears a field only when all of these are true:

- the field is listed;
- iCloud now says the field has no value, or the photo left the album;
- kei's records show that kei wrote the value, and, in a photo, the value is still the one kei wrote.

A value that was already in the file is not kei's, and neither is one from an earlier release that did not record what it wrote. A missing or unreadable iCloud field, or an album kei has not seen yet, never removes anything. GPS tags from the camera stay.

When `albums` is listed, album names are added and removed as the photo joins and leaves albums. The still and the video of a Live Photo each keep their own dimensions and duration.

Rewritten files keep their modification time and permissions. On Linux and macOS they do not keep their owner, group, ACLs or extended attributes.

### Existing sidecars

If a sidecar from another program, such as darktable or digiKam, is already at `<filename>.xmp`, kei adds its fields to it and keeps the rest. For a field you list, iCloud's value replaces the one that is there, including keywords you added. When iCloud has no value, a value kei did not write stays. If you edit ratings, titles or keywords in another program, leave those fields out of `sidecar`.

A sidecar that kei cannot read, or that changes while kei writes it, is left untouched, and kei tries again on a later sync. kei never throws such a sidecar away to start a new one.

A sidecar that kei has no other reason to update is not rewritten when a newer kei writes sidecars differently; see [#799](https://github.com/rhoopr/kei/issues/799).

### GPS coordinates

kei uses the first valid location iCloud sends: its newer location field, then its older one, then plain latitude and longitude. An invalid altitude is left out and the coordinates are kept. kei checks these values when it reads iCloud's data; it does not go back over values it saved before or files already on disk.

### GPS accuracy

With `location` listed, sidecars also carry the GPS time and speed from the photo's own EXIF. The horizontal accuracy the camera recorded is added only when the file's own GPS position is exactly the same as iCloud's, so a rounding difference leaves it out. A rewrite removes an out-of-date accuracy value only when kei wrote it.

If kei cannot read the file to check, it leaves the sidecar as it is and tries again on a later sync. If the file's metadata is unsupported or damaged, kei writes iCloud's values only.

## If kei stops during a write

kei writes a new file beside the old one, checks it, and then swaps it in, so a stop never leaves a half-written photo or sidecar at its final name. The next sync finishes or cleans up what was left:

- A `kei-metadata-….kei-tmp` file from an embedded write is removed, unless you changed the photo since. See [temporary metadata files](backup-maintenance.md#temporary-metadata-files).
- On a disk that cannot swap two files, such as NFS or an SMB share, a `.kei-moved-aside-…` file may be left. See [replacing a copy](storage.md#replacing-a-copy). For a photo, kei usually sorts it out itself. For a sidecar, if the new one was already in place, the old one stays for you to check. Updates to that sidecar wait, without counting as failed, until you delete the old one.
