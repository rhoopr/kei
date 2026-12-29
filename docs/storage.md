# Storage support

kei writes to two places:

- The **download folder** (`[download].directory`) holds your photos, videos and XMP sidecars.
- The **data directory** (`data_dir`, `KEI_DATA_DIR`, or `cookies/` under the kei directory) holds the sync state `<account>.sync.db`, the saved session, the account lock file and `health.json`.

This page says which disks and network shares kei supports for each, and how kei protects your files on them.

## Support tiers

| Tier | Download folder | Data directory |
|------|-----------------|----------------|
| Supported | A local filesystem of the machine running kei: ext4, xfs, btrfs, ZFS, APFS or NTFS. | The same. |
| Unverified | An NFS, SMB/CIFS or FUSE mount (sshfs, mergerfs and similar), or another network or cluster filesystem. An exFAT or FAT drive on Linux or Windows. A folder shared from a macOS or Windows host into Docker Desktop. | Any other local filesystem. |
| Unsupported | An rclone mount, an exFAT or FAT drive on macOS, or any disk where kei [cannot publish a file without risking replacing one](#publishing-a-download-without-replacing-anything); sync refuses to start there. One folder written by two kei processes. | A network filesystem, a FUSE mount or a Docker Desktop host share. |

Unverified storage may work, but nobody has confirmed it on real hardware. The sections below say where it can differ. A CI job, run by hand, tests the download folder on an exFAT drive and on NFS and SMB shares served from the same machine, with one server and one set of mount options each. [`scripts/ci/storage-baseline.toml`](../scripts/ci/storage-baseline.toml) lists the tests that cannot pass there, and why.

"Local" is about how the machine running kei mounts the folder, not where the disks are:

- A Docker bind mount of a local folder on a Linux host is local. So is a NAS volume used by kei in a container on that NAS.
- The same NAS volume mounted over NFS or SMB on another computer is a network filesystem there, and so is a Docker bind mount of it.

At startup kei warns, and keeps running, when the data directory is on a network, FUSE or VM file-sharing filesystem. On Windows it warns only for a path such as `\\server\share` and does not detect a mapped network drive.

## How kei protects your files

### Publishing a download without replacing anything

kei downloads to a `.kei-tmp` file beside the destination, checks its size and file type, flushes it to disk, and then gives it its final name without replacing anything already there. If a file already has that name, kei accepts it only when its bytes are identical to the download. Otherwise kei leaves it alone and reports the copy as failed. A crash leaves either the `.kei-tmp` file or the finished file, never a partly written photo.

| System | How the name is given without replacing |
|--------|------------------------------------------|
| Linux | `renameat2` with `RENAME_NOREPLACE`; where the filesystem does not support that, a hard link at the final name, then removal of the `.kei-tmp` file |
| macOS | `renamex_np` with `RENAME_EXCL`, with the same hard link fallback |
| Other Unix | The hard link route |
| Windows | `MoveFileExW` without permission to replace, with write-through |

**The check before a sync.** Before signing in, kei tries this with two small empty test files in the download folder, or in its nearest existing parent when the folder does not exist yet. It publishes one, checks that publishing the second onto it is refused, and, on Linux and macOS, checks that swapping the two really swaps them. Then it removes both. A filesystem that refuses the swap is fine; kei [replaces copies another way](#replacing-a-copy) there.

If the filesystem cannot publish without replacing, or says it did something it did not, a one-time sync stops with exit status 1 before it signs in, creates the folder or writes state, and updates `health.json`. In watch mode each such cycle stops before reading iCloud and counts against `/healthz`. The message names the filesystem type and what to do. On macOS, format the drive as APFS or Mac OS Extended, or choose a folder on another disk. To back up to a remote that rclone supports, sync to a local folder and copy that folder with `rclone copy`. Any other error in the test is logged as "Could not check that kei can save files safely in the download folder" and does not stop the sync.

Watch mode tests again on its first cycle, after a cycle the test stopped, and when another drive is mounted at the folder. The test files are named `.kei-publish-probe-…kei-tmp`. One that a crash leaves behind is empty and safe to delete.

**On unverified storage.** NFS supports hard links, so the fallback works. exFAT and FAT do not; on Linux, kei depends on the driver supporting `RENAME_NOREPLACE`. An rclone mount supports neither, so kei does not sync to one. SMB servers vary. Whether a network server also refuses to replace a file for other computers is up to the server.

### Replacing a copy

kei replaces a saved copy only for a new iCloud version or a metadata write, and only while the copy still has the SHA-256 kei recorded. A copy whose bytes changed is kept and reported as locally modified.

The old and new files swap places in one step (`RENAME_EXCHANGE` on Linux, `RENAME_SWAP` on macOS, `ReplaceFileW` with a backup on Windows). Where Linux or macOS cannot swap, as on NFS or an SMB share, kei:

1. moves the old file aside to `.kei-moved-aside-…` beside it and checks it;
2. puts the new file in place without replacing anything;
3. removes the old file.

The copy's path is empty for that moment. If kei stops in between, the next sync puts the old file back, or removes it when it still holds the bytes kei recorded.

Any other `.kei-moved-aside-…` file stays for you to check. While it is there, kei does not replace that copy: a new iCloud version waits, and metadata goes only into the sidecar. Check the file and delete it, and the next sync catches up. A `.kei-replace-…` folder left by an earlier kei is never removed; kei warns about it, and it may hold the previous version of a file.

### Durability after a power loss

kei flushes each downloaded file before publishing it. It then syncs the folder, and the parent of each folder it created, before it records the copy as saved. Windows has no folder sync in its standard API, so kei uses write-through moves there. The sync state is SQLite in WAL mode with `synchronous = FULL`.

On unverified storage, the server or FUSE program decides what a flush means. One that answers before the data is on its disks can lose recent copies when it crashes. kei notices only when you run `kei reconcile`, or when the folder [looks emptied](#an-unmounted-or-emptied-download-folder). exFAT and FAT have no journal, so a power loss can damage the filesystem itself.

A data directory on a network filesystem can end up with a damaged sync state, because SQLite needs shared memory on one machine and reliable file locks.

### Locking and a single writer

While a sync runs, kei locks `<account>.lock` in the data directory, so a second kei for the same account and data directory stops with an error. Watch mode releases the lock while it waits between cycles. On a network filesystem, especially NFS mounted with `nolock`, the lock may not stop a kei on another computer.

The download folder has no lock. Nothing stops two kei processes with different data directories or accounts from writing to one folder. They never overwrite each other's files, but copies then fail or adopt the other's files. Run one kei per download folder.

### Names, case and Unicode

kei writes names as iCloud sends them, after removing characters that file names cannot have. It does not change their Unicode form.

Some disks treat names that differ only by case or Unicode form as one file: APFS and NTFS by default, and usually SMB shares, exFAT and FAT. So on every platform, kei gives two photos or albums with such names different names, the later one with a suffix. Paths already saved keep their names.

A file already at a new copy's name with the expected size is taken over only when the folder lists it under that exact spelling. Otherwise it is left alone and the copy gets the next suffixed name.

Some servers and FUSE programs change the Unicode form when they store a name. Moving a backup between disks with different rules can make saved copies look missing to `kei reconcile`.

### Hard links and read-only files

kei never replaces or rewrites a read-only copy: one without the owner write permission on Unix, or with the read-only attribute on Windows. `kei status` counts it under "Read-only; needs you", and its sidecar is still written. Once you make it writable, the next sync updates it.

kei checks before it downloads a new version and again just before putting it in place. For metadata it checks before it writes. A copy that becomes read-only after the last check is still updated.

Hard links are not checked. When kei replaces a copy that is hard-linked elsewhere, the path gets a new file and the other links keep the old bytes.

Some network shares and FUSE programs do not keep these permissions, so every copy there may look writable. On Linux, exFAT ignores `chmod 444`.

### Linked folders

The download folder itself can be a symlink, for example to a folder on another disk. On Windows, neither it nor a folder above it may be a symlink or junction.

Folders inside the download folder must be real folders. kei never creates a folder, saves a copy or writes embedded metadata through a link there, so nothing lands outside the download folder. A copy whose year or album folder is a link fails with a message naming the link, and is [retried](how-sync-works.md#retries) like any failed copy. Replace the link with a real folder, or point `[download].directory` at the other disk. `kei status --failed` lists the copies still waiting.

kei checks the folders right before it creates, publishes or removes a file. It does not defend against someone who can already write to the download folder and swaps in a link just after that check; see the [security policy](../SECURITY.md#what-counts).

### Permissions and a full disk

At startup kei creates the download folder if needed, writes and removes a small `.kei_probe-…kei-tmp` file in it, and refuses to start with less than 1 GiB free.

During a sync, kei starts no more downloads while less than 1 GiB is free. It stops with a message, and a later sync saves the rest once there is space. A copy that cannot be written, because of permissions or because it does not fit, is recorded as failed with the error and [retried](how-sync-works.md#retries).

The free space comes from the mount and may not match a server's quota.

### Files changed by other applications

kei never deletes your files, and never replaces one that another program changed.

- A copy another program edited is kept and reported as locally modified.
- A file another program puts at a path kei plans is taken over only when its size matches.
- A saved copy another program deletes is not noticed during a normal sync. Run `kei reconcile` to find it, and the next sync downloads it again.

### An unmounted or emptied download folder

A drive or share that is not mounted often leaves an empty folder behind. So that kei does not download your whole library into it, each cycle checks the folder before it reads iCloud, once the state records saved copies there. kei stops the cycle, and creates or writes nothing, when the folder:

- is missing;
- has nothing in it at all;
- cannot be read;
- is on another filesystem than last time and holds none of a sample of up to 8 saved copies.

A folder with anything left in it on the same filesystem, such as empty year folders after another program moved the photos out, does not stop the sync. A share mounted again under a new filesystem number still holds the saved copies, so syncing carries on. A network mount that hangs makes the check wait for the mount.

The first sync after an upgrade from an earlier release is checked too, against the copies the upgrade carried over. A new backup with no saved copies is not checked: kei creates its folder.

`kei reset state` checks the folder the same way and changes nothing when it stops. It also stops for a missing or empty folder when the only copies on record are of photos you deleted in iCloud. If you deleted those files on purpose, put any other file in the folder and run the reset again.

If the folder goes away while downloads run, kei creates nothing in its place. The cycle stops, and the copies not saved yet are downloaded later.

A stopped cycle counts against `/healthz` and `health.json`, and the JSON report records it as `partial_failure`. A one-time sync exits with status 1, usually before signing in. It then updates `health.json` but writes no JSON report. Watch mode checks again on the next cycle and continues once the folder is back.

**What to do.** The message names the folder. Check that the drive or share is mounted. If you moved the backup, set `[download].directory` to its new location. If you deleted it on purpose, run `kei reconcile`, and the next sync downloads the missing copies again.

### A changed download folder

When `[download].directory` changes, the next cycle looks for every saved copy at the same path in the new folder before it reads iCloud.

Names like `2023/01/IMG_0001.JPG` are common, so a file there counts only when it is the copy kei saved:

- For a copy that still holds the bytes kei downloaded, the size must match the size iCloud gave.
- A copy kei wrote metadata into, or found already in place, may have another size, so its SHA-256 must match. kei reads at most 8 of these, smallest first. When all of them match, the rest count as matching. When half or more differ, the rest count as differing. Otherwise the rest do not count.

What happens next depends on what kei found:

| The new folder | What kei does |
|----------------|---------------|
| Holds some of the copies, and at least as many files match as differ | Treats it as a moved backup. Missing copies are downloaded again. Files that differ are kept and counted as locally modified. |
| Is missing, empty or unreadable, holds none of the copies, holds more files that differ than match, or has a file kei cannot check | Stops the cycle, as for an unmounted folder. Nothing is downloaded, and kei keeps the old folder recorded. |

This catches a mistyped path, a drive that is not mounted, and another photo folder with the same layout. The message names both folders. Fix the path, mount the drive, or set the old folder back. Stopping kei during this check records nothing, and the next sync looks again.

**To use the new folder anyway**, stop any background service, run `kei reconcile`, then sync. `kei reconcile` records the new folder, marks the missing copies to be downloaded again, and keeps files that differ as locally modified. In a folder that holds none of the copies, everything is downloaded again. kei never moves or deletes the files in the old folder.

Most files are compared only by size, so a different photo of exactly the same size counts as the copy kei saved. That is unlikely, and a folder where most files differ still stops the sync.
