# Edited photos: which version gets the original filename

kei saves both the original and the current edit of an edited photo. `[photos].edited_as_primary` decides their names:

| Setting | Original | Edit |
|---|---|---|
| `false` (default) | `IMG.HEIC` | `IMG_edited.HEIC` |
| `true` | `IMG_original.HEIC` | `IMG.HEIC` |

A photo without an edit keeps its plain name either way. Each file has the extension of its own type, so an edit saved as a JPEG is `IMG.JPG`. The rest of this page is about `edited_as_primary = true`.

If you upgrade from a release that had `edited_naming = "primary"`, replace it with `edited_as_primary = true`.

## When a photo is edited or reverted

The plain filename belongs to whichever version is current. kei never moves or renames a file; it changes what the plain filename holds:

- **Edited after kei saved it.** `IMG.HEIC` is replaced with the edit, and the original is downloaded as `IMG_original.HEIC`.
- **Edited again.** `IMG.HEIC` is replaced with the new edit. `IMG_original.HEIC` stays as it is.
- **Reverted.** `IMG.HEIC` is replaced with the original. `IMG_original.HEIC` stays on disk, because sync never deletes; if the photo is edited again, kei uses it again instead of downloading the original a second time.

`IMG.HEIC` is replaced only while it still holds the bytes kei recorded for it. If you changed the file locally, it is kept, reported as locally modified, and no longer follows edits. A file a sync found in place on its own, or a read-only file, is kept the same way until you [hand it over](backup-maintenance.md#copies-that-need-you). Earlier edits are not kept: an edit replaces the previous one, as in iCloud.

A Live Photo's video follows the same rule as its still. Its name also depends on `[photos].live_photo_mov_filename_policy`:

| Policy | Current edit | Original |
|---|---|---|
| `suffix` (default) | `IMG.HEIC`, `IMG_HEVC.MOV` | `IMG_original.HEIC`, `IMG_HEVC_original.MOV` |
| `original` | `IMG.HEIC`, `IMG.MOV` | `IMG_original.HEIC`, `IMG_original.MOV` |

When an unrelated file already occupies a name kei wants, kei picks another name for the new copy as it does for any collision, and the copy keeps that name.

## Library scanners such as Immich

For an Immich External Library, exclude `**/*_original.*`. When the plain filename takes an edit, the file gets the time Apple recorded for the edit as its modification time; a revert gets the time of the replacement, so a library rescan after a sync notices both. First downloads get the capture time. kei is not tested with Immich.

## Switching the setting and upgrading

Changing `edited_as_primary` does not rename existing files. A photo saved without an edit follows the new setting from its next edit. A photo that already had both versions saved keeps both names, and later edits and reverts update the file that held the current version.

Upgrading from a previous release carries over the copies it recorded, including an existing `IMG.HEIC` and `IMG_original.HEIC` layout. Releases before v0.30 kept replaced edits under `.kei-history/`. kei no longer uses that folder; you can keep it, or delete it once you no longer need those versions.
