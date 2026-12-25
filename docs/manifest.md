# Manifest export

`kei manifest` exports the local state catalog. It reads the state database
only. It doesn't contact iCloud, download files, rewrite files, or change the
sync position.

Use it when you want a local inventory for backup checks, support, or external
scripts:

```bash
kei manifest --format json
kei manifest --format csv
```

The command still needs to know which account's state DB to read. Set
`ICLOUD_USERNAME` or `[auth].username` in your config. It doesn't need a
password or a valid iCloud session. The database must have a matching account
owner; [legacy state needs explicit adoption](account-state-migration.md). Use
the same iCloud region (`[auth].domain`) the database was created or adopted
with. Opening state written by an
earlier release upgrades it first; see the [upgrade checklist](upgrade.md).

## JSON

JSON output is a pretty-printed array. Each item is one local copy: one
rendition of one photo in one album folder, or its unfiled copy.

```json
[
  {
    "library": "PrimarySync",
    "asset_id": "ASSET_ID",
    "version": "original",
    "local_path": "2024/01/02/IMG_0001.JPG",
    "album": "",
    "size_bytes": 123456,
    "local_checksum": "local-file-sha256",
    "status": "saved",
    "selected": true,
    "is_deleted": false,
    "deleted_at": null,
    "imported_by_name": "WhatsApp",
    "imported_by_bundle_id": "net.whatsapp.WhatsApp",
    "created_at": "2024-01-02T09:30:00Z",
    "added_at": "2024-01-02T09:31:12.5Z",
    "filename": "IMG_0001.JPG",
    "download_checksum": "downloaded-bytes-sha256",
    "media_type": "photo",
    "album_name": null,
    "albums": ["Family", "Trip, 2024"]
  }
]
```

- `local_path` is relative to the download directory.
- `album` is iCloud's ID for the album (not its title), `smart:<name>` for a
  smart folder, or empty for the unfiled copy.
- `local_checksum` is the SHA-256 kei recorded for the file's bytes, or `null`
  before the copy is saved.
- `status` uses the `kei status` words: `saved`, `owed` (still to be
  downloaded, or a file at the path waiting to be checked; retried on its
  own), `failed` (retried on its own), `locally_modified` (changed locally and
  left alone; needs you), `needs_you` (kept from a new version because sync
  found the file in place or it is read-only; needs you) or `carried_over`
  (recorded by the previous release
  and not yet taken over by a sync). A carried-over row's `asset_id` is the ID the
  previous release recorded: the photo's iCloud ID, or for older rows the ID
  iCloud gives its original file.
- `selected` is false for a copy the current selection no longer wants. Its
  file is kept.
- `is_deleted` is true when the photo was deleted in iCloud. Sync never
  deletes files, so the copy stays on disk and its row stays in the export,
  usually with `selected` false. This includes copies the previous release
  saved of photos deleted before the upgrade.
- `deleted_at` is when iCloud will remove the deleted photo for good, in
  RFC 3339, or `null` when iCloud did not say. This is usually 30 days after
  the photo was deleted, when it leaves Recently Deleted, not the time it was
  deleted.
- `imported_by_name` and `imported_by_bundle_id` name the app that added the
  photo to the library, as iCloud reports it, for example `WhatsApp` and
  `net.whatsapp.WhatsApp`. Scripts can use them to sort photos into albums by
  source. They are `null` when iCloud reports no app, and for a carried-over
  copy until a sync takes it over. Releases before these columns did not
  request the fields, and iCloud sends a photo again only when it changes, so
  photos saved before upgrading show `null` until then. To fill them in for
  every photo at once, run `kei reset sync-token` and then a sync. That sync
  lists each library from the start; it downloads and rewrites nothing, but
  with metadata output on it reads every saved file once to check it.
- `created_at` is when the photo was taken and `added_at` when it was added
  to the iCloud library, as iCloud records them, in RFC 3339 UTC. Each is
  `null` when iCloud did not send it, and for a carried-over copy until a
  sync takes it over.
- `filename` is the photo's file name in iCloud, such as `IMG_0001.JPG`. The
  local file name at the end of `local_path` can differ, for example when kei
  adds a suffix because two photos share a name.
- `download_checksum` is the SHA-256 of the bytes kei downloaded from iCloud.
  It matches `local_checksum` until kei writes metadata into the file. It is
  usually `null` for a file kei found already in the download folder instead
  of downloading it.
- `media_type` is `photo`, `video`, `live_photo_image` (the still of a Live
  Photo) or `live_photo_video` (its video). It is `null` when kei cannot tell
  whether the item is a photo or a video.
- `album_name` is the name of the album or smart folder the copy is in, or
  `null` for the unfiled copy.
- `albums` lists the names of every album the photo is in, including albums
  kei doesn't save as folders. Smart folders such as Favorites are not listed.
- For a carried-over copy, `filename`, `media_type`, `album_name` and
  `albums` are `null` until a sync takes it over.

Manifest output describes what kei recorded. It is not proof of backup
completeness; run `kei verify --checksums` to check the files. See
[maintenance](backup-maintenance.md).

kei writes each row as it reads it from the state database, so memory use stays
the same however large the catalog is. If the output can't be written, for
example because the reading program exited (`kei manifest | head`) or the disk
is full, kei stops, prints `Could not write the manifest output` with the
reason, and exits with status 1. The output is then incomplete: JSON is not a
whole array and CSV is missing rows.

Fields may be `null` when kei doesn't have that value. The schema may grow in
later releases, so consumers should ignore fields they don't recognize.

## CSV

CSV output has the same information with one row per copy. A `null` checksum
is an empty cell.

Columns:

```text
library,asset_id,version,local_path,album,size_bytes,local_checksum,status,selected,is_deleted,deleted_at,imported_by_name,imported_by_bundle_id,created_at,added_at,filename,download_checksum,media_type,album_name,albums
```

Any other unknown value is also an empty cell, for example an unknown
`deleted_at` or `filename`. The `albums` cell is a JSON array, such as
`["Family","Trip, 2024"]`, so album names with commas stay unambiguous.
New columns are added at the end, so scripts that read columns by position
keep working.

## Changes from v0.26

v0.30 changed the manifest from one row per photo version to one row per file
on disk. A photo saved in two album folders now has two rows, one for each
file.

These v0.26 fields are no longer exported:

| v0.26 field | What to use instead |
| --- | --- |
| `checksum` | This was iCloud's internal value for the file, not a hash you can check. Use `local_checksum` to check a file. |
| `downloaded_at` | kei no longer records when it saved a file. |
| `last_seen_at` | kei now asks iCloud only for changes, so there is no "last seen" time. Use `is_deleted` to find photos deleted in iCloud. |
| `preserved_files` | Removed with the edit history. kei no longer writes `.kei-history`; an existing one stays on disk. See [edited photos](edited-primary.md). |

Other differences:

- `album` is iCloud's ID for the row's album, not its name. `album_name` and
  `albums` have the names.
- `local_path` is relative to the download directory. v0.26 gave the full
  path.
- `created_at` is `null` for a photo without a capture date. v0.26 showed
  `1970-01-01T00:00:00Z`.
- `status` uses the `kei status` words, such as `saved` instead of
  `downloaded`.
- `filename` is the photo's name in iCloud on every row, including a Live
  Photo's video. v0.26 gave the name of the saved file.
- The CSV columns are in a different order. Read them by header name, not
  by position.
