# How a sync works

This page explains what kei does in one sync, how it checks each download, and when it tries again. For the full design, see [the sync core](dev/sync-core.md).

## One cycle

Each sync, and each cycle in watch mode, does the same steps for every selected library:

1. **List.** kei asks iCloud for what changed since the position it saved last time. Without a saved position, as on the first sync, iCloud sends the whole library. kei saves each page and the new position together, so an interrupted listing continues where it stopped.
2. **Plan.** kei works out which files it wants for each photo (original, edit, RAW, Live Photo video) and where each one goes. A path is chosen once and kept. On a first sync, planning waits until the whole library has been listed, so downloads start only after that.
3. **Download.** kei downloads the copies it owes, several at a time (`[download].threads`).
4. **Metadata.** If `[metadata].embed` or `[metadata].sidecar` lists a field, kei writes metadata to saved copies that need it.
5. **Report.** kei records the result and updates `health.json`, the metrics, the JSON report and the notification script. See [Monitor kei](monitoring.md).

The saved position moves forward as soon as the listing is saved. It does not wait for downloads. Copies that are not saved yet stay owed and are downloaded by a later cycle.

`kei status` shows each library's listing as one of:

- `caught up; the next sync reads only changes`
- `listing in progress; the next sync resumes it`
- `the next sync lists the whole library`

kei lists a library from the start when it has no saved position, or when iCloud refuses the saved one. `kei reset sync-token` makes the next sync list every library from the start. It does not download saved copies again.

Sync never deletes files. A photo removed from iCloud, or no longer selected, keeps its local copy.

## Copy states

`kei status`, the metrics and [`kei manifest`](manifest.md) use these words for a copy:

| State | Meaning | Who acts |
|---|---|---|
| Saved | Downloaded and checked, or adopted, and recorded with its SHA-256. | Nobody |
| Owed | Wanted but not saved yet. The next cycle downloads it. | kei |
| Failed | The last download failed. kei tries again later (see [Retries](#retries)). `kei status --failed` lists them with the error. | kei, unless the error repeats |
| Locally modified | The file no longer holds the bytes kei recorded. kei keeps it as it is. If you put the saved bytes back, the next cycle updates it again. | You |
| Needs you | A file kei found in place, or a read-only file, kept as it is while iCloud has a newer version or edit of it. `kei status` also lists such files with no new version waiting, on their own lines. | You |

[Backup maintenance](backup-maintenance.md#copies-that-need-you) explains the last two and how to hand a copy back to kei.

## How kei checks a download

kei downloads each file to a temporary `.kei-tmp` file beside its final path. Before it publishes the file, kei checks that:

- the number of bytes matches what iCloud said, both for this response and for the file's size in iCloud;
- the file is not empty;
- the file is not an error page: a response that says it is HTML or JSON, or a file that starts like a web page or a JSON error, is rejected, and so is XML or any other JSON in place of a photo or video;
- the first bytes match the file type for JPEG, PNG, GIF, TIFF, DNG, WebP, HEIC, HEIF, MP4, M4V and MOV. If they match another of these types instead, kei logs a warning and saves the file anyway. If they match none, kei saves the complete file too, with a warning that asks you to check it. Other file types are not checked this way;
- the file's bytes match the checksum iCloud gave for it.

When the checksum does not match, kei discards the download and downloads the file again from the start. If iCloud sends exactly the same bytes a second time, kei saves them with a warning that asks you to check the file: Apple does not document the checksum, and one kei cannot confirm must not keep a photo out of your backup. If the bytes are different each time, the copy is marked failed and a later sync tries again. A checksum in a format kei does not know is not compared.

The checksum was checked against several hundred real files up to 4.1 GB. GIFs and larger files were not among them.

A rejected download is not published and counts as a failed attempt. A download that passes is flushed to disk and published under its final name without replacing any file already there. kei then syncs the folder (on Linux and macOS) and records the file's SHA-256. See [Storage support](storage.md#publishing-a-download-without-replacing-anything) for what happens when a file is already there.

The SHA-256 kei records is of the file it saved, not a value from iCloud. `kei verify --checksums` compares each file with that SHA-256, which finds files changed or damaged after kei saved them.

## Retries

Retries happen at three levels:

- **Within a download.** A download that fails with HTTP 429, an HTTP 5xx status, a network error, a wrong size, rejected content or a checksum that does not match is tried up to 3 more times. The pause starts at about 5 seconds and doubles, up to about 60 seconds. A disk error is not retried this way.
- **Within a cycle.** When iCloud refuses a download link, kei fetches a fresh link once and tries again in the same cycle. A second refusal marks the copy failed.
- **Across cycles.** A failed copy is tried again on each of the next three cycles, then after an hour, with the wait doubling up to once a day. A new version of the photo in iCloud resets the wait.

If iCloud ends the session during a cycle, kei signs in again and repeats the cycle from the saved positions. If that keeps failing, kei stops and asks you to run `kei login`. If Apple asks for a two-factor code, watch mode waits for it and a one-time sync exits with code 3.

## When iCloud is busy

Apple does not publish limits for iCloud Photos. When iCloud is busy, or decides kei is asking too fast, it answers with HTTP 429 or 503, or with an answer such as `THROTTLED` or `TRY_AGAIN_LATER`. kei slows down and tries again:

- **Listing, looking up photos and downloads.** Each request is tried up to 3 more times, with the pauses described under [Retries](#retries). A download that still fails is marked failed, and kei goes on with the others.
- **Retry-After.** When iCloud says how long to wait with a `Retry-After` header, kei waits that long, up to 120 seconds. A download never waits less than its own pause, so a short `Retry-After` does not use up its tries within seconds.
- **Signing in.** Apple's sign-in service gets 2 more tries, with pauses up to about 30 seconds. If it is still busy, kei exits with code 6 and keeps the saved session. In watch mode, a busy check between syncs is not a sign-in failure: the next sync runs with the saved session. After a wait for a two-factor code, kei keeps trying to sign in until Apple answers.

kei does not lower the number of downloads at once on its own. `[download].threads` sets it (10 by default, 1 when `bandwidth_limit` is set). If iCloud keeps refusing kei, lower it, for example to 4, or set `bandwidth_limit`.

The sync log says how often iCloud refused kei, such as `iCloud was busy and refused kei 12 times this sync (HTTP 429 or 503)`, and the [JSON report](monitoring.md#json-report) has the count in `stats.rate_limited`. A one-time sync whose only failures were these refusals exits with code 6 instead of 5. So does one that could not open your library because iCloud was too busy. Progress is kept; run it again later.

## Stopping and starting again

On Ctrl-C or SIGTERM, kei stops the downloads in progress, keeps their partial files, records what it has saved and exits. If that takes longer than 30 seconds, kei exits anyway. A second signal exits at once.

A partial `.kei-tmp` file is kept. If the next sync starts within an hour, kei resumes the download from 16 MiB before the end of that file, because a power cut or an unplugged drive can damage the last part. A smaller partial file is downloaded again from the start. So is an older one, or one iCloud will not resume. A copy is recorded as saved only after its file is published and its folder synced, so after a crash or a kill the next sync finishes the owed copies, and the one after that downloads nothing.

## When the backup is complete

A cycle can be healthy while copies are still owed. The backup is complete when all of these hold:

- the cycle ran to the end;
- every library finished its listing and is not waiting on iCloud's index;
- no photo waits for details iCloud has not sent yet, such as its original or an album it is in, and no item was skipped as unreadable;
- no copy is owed, failed, or kept from an iCloud update until you act.

`kei status` and `backup` in the JSON report say which. See [Unfinished work and health](backup-maintenance.md#unfinished-work-and-health).
