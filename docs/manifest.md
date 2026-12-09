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
    "added_at": "2024-01-02T09:31:12.500Z"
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
library,asset_id,version,local_path,album,size_bytes,local_checksum,status,selected,is_deleted,deleted_at,imported_by_name,imported_by_bundle_id,created_at,added_at
```

An unknown `deleted_at`, `imported_by_name`, `imported_by_bundle_id`, `created_at` or `added_at` is an empty cell.
