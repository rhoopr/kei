# Manifest export

`kei manifest` lists every file kei tracks, for backup checks, support or your own scripts:

```sh
kei manifest --format json
kei manifest --format csv
```

It reads only kei's saved state. It does not contact iCloud and changes no photos. It needs your Apple ID, from `[auth].username` or `ICLOUD_USERNAME`, and the same region (`[auth].domain`) as your syncs, but no password or session.

State from an earlier release is upgraded first; see the [upgrade checklist](upgrade.md). State from v0.24 or older needs [a separate step](account-state-migration.md).

The manifest shows what kei recorded. It does not prove the files are intact; run `kei verify --checksums` for that. See [backup maintenance](backup-maintenance.md).

## JSON

The output is an array with one item per local copy: one version of one photo, in one album folder or in the folder for photos in no album.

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

| Field | Value |
|---|---|
| `library` | iCloud's ID for the library. |
| `asset_id` | iCloud's ID for the photo. A `carried_over` row can have the ID iCloud gives the photo's original file instead. |
| `version` | Which version of the photo the file is, such as `original`. |
| `local_path` | Path relative to the download folder. |
| `album` | iCloud's ID for the album, `smart:<name>` for a smart folder, or empty for a photo in no album. |
| `album_name` | Name of that album or smart folder, or `null`. |
| `albums` | Names of every album the photo is in, including albums kei does not save as folders. Smart folders are not listed. |
| `filename` | The photo's file name in iCloud. The name in `local_path` can differ, for example when two photos share a name. |
| `media_type` | `photo`, `video`, `live_photo_image` or `live_photo_video`. `null` when kei cannot tell. |
| `size_bytes` | The file's size as iCloud gives it. On a `carried_over` row, its size on disk when it was recorded. |
| `local_checksum` | SHA-256 of the file as kei last recorded it. `null` before the copy is saved. |
| `download_checksum` | SHA-256 of the bytes kei downloaded. The same as `local_checksum` until kei writes metadata into the file. Usually `null` for a file kei found in the download folder. |
| `status` | See [Status](#status). |
| `selected` | `false` for a copy your settings no longer select. Its file is kept. |
| `is_deleted` | `true` when the photo was deleted in iCloud. The file and its row stay. |
| `deleted_at` | When iCloud will remove the deleted photo for good, usually 30 days after it was deleted. `null` when iCloud did not say. |
| `created_at` | When the photo was taken. |
| `added_at` | When it was added to the iCloud library. |
| `imported_by_name`, `imported_by_bundle_id` | The app that added the photo, such as `WhatsApp` and `net.whatsapp.WhatsApp`. `null` when iCloud names none. |

Times are RFC 3339 in UTC. Any field can be `null` when kei does not have the value. Later releases can add fields, so ignore fields you don't know.

### Status

| Status | Meaning |
|---|---|
| `saved` | Saved and recorded. |
| `owed` | Still to be downloaded, or a file at the path is waiting to be checked. kei retries it. |
| `failed` | The last download failed. kei retries it. |
| `locally_modified` | You changed the file, so kei leaves it alone. Needs you. |
| `needs_you` | Kept from a new version, because sync found the file in place or it is read-only. Needs you. |
| `carried_over` | Recorded by the previous release and not taken over by a sync yet. Its dates, names, albums, media type and app are `null` until then. |

[Copies that need you](backup-maintenance.md#copies-that-need-you) explains what to do about the ones that do.

### Missing app names

Early v0.30 betas did not ask iCloud which app added a photo, and iCloud sends a photo again only when it changes. If you started with one of them, `imported_by_name` can be `null` for photos listed then. To fill it in for every photo at once, run `kei reset sync-token` and then a sync. That sync lists each library from the start. It downloads nothing again, but with metadata output on it reads every saved file once.

## CSV

The same fields, one row per copy, with these columns:

```text
library,asset_id,version,local_path,album,size_bytes,local_checksum,status,selected,is_deleted,deleted_at,imported_by_name,imported_by_bundle_id,created_at,added_at,filename,download_checksum,media_type,album_name,albums
```

An unknown value is an empty cell. The `albums` cell is a JSON array, such as `["Family","Trip, 2024"]`. New columns are added at the end.

## When the output is cut off

If kei can't write the output, for example because the disk is full or the reading program exited (`kei manifest | head`), it prints `Could not write the manifest output` with the reason and exits with status 1. The output is then incomplete, and JSON is not valid.

## Changes from v0.26

v0.30 changed the manifest from one row per photo version to one row per file
on disk. A photo saved in two album folders now has two rows, one for each
file.

These v0.26 fields are no longer exported:

| v0.26 field | What to use instead |
| --- | --- |
| `checksum` | This was iCloud's own checksum for the file, not a standard SHA-256 hash. Use `local_checksum` to check a file. |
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
