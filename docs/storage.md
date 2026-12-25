# Storage support

kei writes to two places:

- The **download folder** (`[download].directory`) holds your photos, videos and XMP sidecars.
- The **data directory** (`data_dir`, `KEI_DATA_DIR`, or `cookies/` under the kei directory) holds the sync state `<account>.sync.db`, the saved session, the per-account lock file and `health.json`.

This page says which filesystems kei supports for each, and what kei does to protect your files on them. It describes the current code. A CI job, run by hand, tests the download folder on an exFAT drive and on NFS and SMB shares served from the same machine. The tests that cannot pass there, and why, are listed in [`scripts/ci/storage-baseline.toml`](../scripts/ci/storage-baseline.toml). Those filesystems are still unverified: the job uses one server and one set of mount options each.

## Support tiers

| Tier | What it covers |
|------|----------------|
| Supported | The download folder and the data directory on a local filesystem of the machine running kei: ext4, xfs, btrfs, ZFS, APFS or NTFS. This includes Docker bind mounts of such folders on a Linux host, and kei running in a container on a NAS with its folders on the NAS's own volumes. |
| Unverified | The download folder on an NFS, SMB/CIFS or FUSE mount (sshfs, rclone, mergerfs and similar), or on another network or cluster filesystem. The download folder on an exFAT or FAT drive on Linux or Windows. Folders shared from a macOS or Windows host into Docker Desktop, which reach the container through a file-sharing layer such as virtiofs, FUSE or 9p. These may work; nobody has tested them, and the notes below say where they can differ. |
| Unsupported | The data directory on a network filesystem (NFS, SMB/CIFS and others), a FUSE mount, or a Docker Desktop host share. Two kei processes writing to the same download folder. The download folder on an exFAT or FAT drive on macOS, or on any filesystem where kei cannot publish a file without risking replacing one; sync refuses to start there (see [Publishing a download without replacing anything](#publishing-a-download-without-replacing-anything)). |

"Local" is about how the folder is mounted on the machine running kei, not where the disks are. A NAS volume is local to a container running on that NAS. The same volume mounted over NFS or SMB on another computer is a network filesystem there, and so is a Docker bind mount of such a mount.

At startup kei warns, and keeps running, when the data directory is on a network, FUSE or VM file-sharing filesystem. On Linux, including inside a container, it reads the mount type from `/proc/self/mountinfo` and warns for NFS, SMB/CIFS, any FUSE type, `9p`, `virtiofs`, `ceph`, `glusterfs`, `lustre`, `afs`, `ocfs2`, `gfs2`, `gpfs`, `beegfs`, `davfs`, `ncpfs` and `coda`. A Docker Desktop host share is one of these inside the container, so it gets the warning. On macOS it reads `statfs` and warns for `nfs`, `smbfs`, `afpfs`, `webdav`, `ftp`, `cifs`, `9p`, `virtiofs` and any FUSE type. On Windows it warns only for a UNC path such as `\\server\share`; it does not detect a mapped network drive.

## What kei guarantees, by tier

### Publishing a download without replacing anything

kei downloads to a `.kei-tmp` file beside the destination, checks its size and file type, flushes it to disk and then publishes it under its final name without replacing anything already there. If a file is already at that name, the publish succeeds only when its bytes are identical to the download; otherwise kei leaves the existing file alone and reports the copy as failed.

How the no-replace publish works:

- Linux: `renameat2` with `RENAME_NOREPLACE`. On a filesystem that does not support that flag, kei creates a hard link at the final name and then removes the `.kei-tmp` file.
- macOS: `renamex_np` with `RENAME_EXCL`. On a filesystem that does not support that flag, kei creates a hard link at the final name and then removes the `.kei-tmp` file.
- Other Unix systems: a hard link at the final name, then removal of the `.kei-tmp` file.
- Windows: `MoveFileExW` without permission to replace, with write-through.

| Tier | What holds |
|------|------------|
| Supported | No existing file is replaced. A crash leaves either the `.kei-tmp` file or the published file, never a partly written final file. |
| Unverified | NFS supports hard links, so the Linux and macOS fallbacks work there. exFAT and FAT have no hard links; on Linux, kei publishes there with `RENAME_NOREPLACE` where the filesystem driver supports it. SMB shares vary by server. Whether a network server enforces "no replace" for clients other than this one is up to the server. |
| Unsupported | Two kei processes on one download folder can each publish to the same name. The no-replace rule still stops one from overwriting the other, but the second copy then fails or adopts the first's file. On macOS, exFAT and FAT refuse both `RENAME_EXCL` and hard links, so no copy can be published there. |

Before signing in, kei publishes an empty test file in the download folder (or, when the folder does not exist yet, in its nearest existing parent) through the same route. It then publishes a second empty test file onto the first and checks that the filesystem refused to replace it, and, on Linux and macOS, swaps the two and checks that they really swapped, as replacing a copy does. A filesystem that refuses the swap is fine; kei replaces copies another way there. Then it removes both. Watch mode repeats the test on the first cycle, after a cycle it stopped, and when the folder's filesystem changes, as when another drive is mounted there. Both test files are named `.kei-publish-probe-<pid>-<time>-<n>`, one with `.source`, and end in `.kei-tmp`; one a crash leaves behind is empty and safe to delete. When the filesystem refuses the publish as unsupported, replaces the first test file, or says it swapped the files without swapping them, as a FUSE or SMB server that ignores the request can, a one-time sync stops with exit status 1 before signing in, creating the folder or writing state, and in watch mode each such cycle stops before reading iCloud and counts against `/healthz`. The message names the filesystem type, says that kei cannot save a file there without risking replacing one, and says what to do: on macOS, format the drive as APFS or Mac OS Extended, or choose a download folder on another disk. Any other error in the test, such as a permission or I/O error, is logged as "Could not check that kei can save files safely in the download folder" and does not stop the sync; the writability check and each copy report it. The macOS platform tests check this stop on an exFAT disk image.

### Replacing a copy

kei replaces a saved copy only for a new iCloud version or a metadata write, and only while the copy still hashes to the SHA-256 kei recorded when it wrote it. A copy whose bytes changed is kept and reported as locally modified. Replacement is an atomic swap: `renameat2` with `RENAME_EXCHANGE` on Linux, `renamex_np` with `RENAME_SWAP` on macOS, and `ReplaceFileW` with a backup on Windows. On a Linux or macOS filesystem without exchange support, such as NFS or an SMB share, kei moves the old file aside to `.kei-moved-aside-…` beside it, checks it, puts the new file in place without replacing anything, then removes the old one; the copy's path is empty for that moment. If kei stops in between, the next sync puts the old file back, or removes it when it still holds the bytes kei recorded. Anything else stays for you to check. While it stays, kei does not replace that copy on any filesystem: a new iCloud version waits without being downloaded, and metadata goes only into the sidecar. Delete the file once you have checked it, and the next sync catches up. A `.kei-replace-…` folder left by an earlier version of kei is never removed; kei warns about it, and it may hold the previous version of a file.

| Tier | What holds |
|------|------------|
| Supported | A copy another program changed is never replaced. |
| Unverified | The check reads the file through the mount. |
| Unsupported | Not applicable. |

### Durability after a power loss

kei flushes each downloaded file before publishing it, and after publishing it syncs the file's folder before recording the copy as saved. When a download needs new folders, kei also syncs the parent of each folder it creates, so a new album or date folder survives with the file inside it. Folder syncs happen on Unix only; Windows has no folder sync in the standard API, and kei relies on write-through moves there. The sync state is SQLite in WAL mode with `synchronous = FULL`.

| Tier | What holds |
|------|------------|
| Supported | A copy recorded as saved has its bytes and its folder entries on disk. |
| Unverified | Network filesystems and FUSE layers decide what a flush means. A server or FUSE process that acknowledges a flush before the data is on its disks can lose recent copies after a crash on its side; kei then finds the file missing only when the folder looks emptied (below) or when you run `kei reconcile`. exFAT and FAT have no journal, so a power loss can damage the filesystem itself. |
| Unsupported | SQLite's WAL mode needs shared memory on one machine and reliable file locks, which network filesystems do not provide. With the data directory on one, the sync state can be damaged. |

### Locking and a single writer

kei takes an exclusive lock on `<account>.lock` in the data directory while a sync runs, so a second kei for the same account and data directory stops with an error. In watch mode the lock is released while kei waits between cycles, so another kei for the account can run in that time. There is no lock on the download folder: two kei processes with different data directories or different accounts can write to one download folder at the same time, and nothing stops them. Run one kei per download folder.

| Tier | What holds |
|------|------------|
| Supported | One kei per account and data directory at a time. |
| Unverified | Not applicable to the download folder, which is never locked. |
| Unsupported | The account lock on a network filesystem may not stop a kei on another computer, especially on NFS mounted with `nolock`. |

### Names, case and Unicode

kei writes names as iCloud sends them, after removing characters that are not allowed in file names. It does not change Unicode normalization. On every platform, new file paths and album folders compare by a key: the name in Unicode NFC, lower-cased and simply case-folded. Two photos or albums whose names differ only by case or Unicode form get different names, the later one with a collision suffix. Paths already saved keep their names, even when two of them share a key.

| Tier | What holds |
|------|------------|
| Supported | On a case-sensitive filesystem (ext4, xfs, btrfs, ZFS by default), names that differ only in case or normalization are different files. On a case-insensitive filesystem (APFS and NTFS by default), they are the same file, and APFS also treats different normalizations of a name as one name. Because new names never share a key, two new copies are never given one file on either kind. A file already at a new copy's name with the expected size is taken over only when the folder lists it under that exact spelling; otherwise it is left alone and the copy gets the next suffixed name. |
| Unverified | SMB shares, exFAT and FAT are usually case-insensitive, with the same results. Some servers and FUSE layers change normalization when they store a name. Moving a backup between filesystems with different rules can make saved copies look missing to `kei reconcile`. |
| Unsupported | Not applicable. |

### Hard links and read-only files

kei never replaces or rewrites a read-only copy: one without the owner write bit on Unix, or with the read-only attribute on Windows. This holds for a new iCloud version and for metadata written into the file. For a new version, kei checks before it downloads and again just before it would put the new version in place. For metadata, kei checks before it writes. A copy that becomes read-only after the last check is still updated. A read-only copy is kept as it is, and `kei status` counts it under "Read-only; needs you". Once you make it writable, the next sync updates it. Sidecars beside a read-only copy are still written.

kei does not check link counts. A copy that is hard-linked elsewhere gets a new file at its path when it is replaced; the other links keep the old bytes.

| Tier | What holds |
|------|------------|
| Supported | As described. |
| Unverified | Filesystems that do not keep Unix permission bits or the Windows read-only attribute, such as some network shares and FUSE layers, may show every copy as writable. On Linux, exFAT ignores `chmod 444`, so a copy there stays writable. exFAT and FAT have no hard links. |
| Unsupported | Not applicable. |

### Linked folders

The download folder itself can be a symlink, for example to a folder on another disk. kei follows it. On Windows the download folder and the folders above it must not be symlinks or junctions.

Folders inside the download folder must be real folders. kei never creates a folder or saves a copy through a symlink or junction there, so no copy lands outside the download folder. A copy whose year or album folder is a link fails with a message naming the link. Like any failed copy it is retried on each of the next three cycles, then after an hour, doubling to at most once a day. Replace the link with a real folder, or point `[download].directory` at the other disk, and the copy is saved at its next retry; `kei status --failed` lists the copies still waiting. Metadata written into photos (`[metadata].embed`) is not written through a link either: the photo keeps its bytes, and kei writes the metadata on the first sync after the link is replaced with a real folder.

kei checks the folders right before it creates, publishes or removes a file. It does not defend against someone who can already write to the download folder and swaps a folder for a link in the instant after that check; see the [security policy](../SECURITY.md#what-counts).

| Tier | What holds |
|------|------------|
| Supported | As described. |
| Unverified | Not applicable. |
| Unsupported | Not applicable. |

### Permissions and a full disk

Before signing in, kei publishes and removes a test file (see [above](#publishing-a-download-without-replacing-anything)), creates the download folder if needed, syncing each new folder into its parent, writes and removes a uniquely named `.kei_probe-…kei-tmp` file in it, never opening a file already there, and refuses to start with less than 1 GiB free. In watch mode, a sync that starts while the publication test fails skips the write and free-space checks. During a sync, kei starts no more downloads while less than 1 GiB is free: it stops with a message, and the copies left are saved in a later sync once there is space. A copy that cannot be written, for a permission error or because it does not fit in the space left, is recorded as failed with the error. Failed copies are retried on each of the next three cycles, then after an hour, doubling to at most once a day.

| Tier | What holds |
|------|------------|
| Supported | As described. |
| Unverified | The free-space figure comes from the mount and may not match a server's quota. A share mounted read-only fails the startup probe. |
| Unsupported | Not applicable. |

### Files changed by other applications

kei never deletes files. It replaces a copy only while it still has the bytes kei recorded, so a copy edited by another application is kept and reported as locally modified. A file that another application puts at a path kei plans is taken over only when its size matches; at publication, a file there with different bytes is never replaced. A saved copy that another application deletes is not checked during a normal sync; `kei reconcile` finds it and the next sync downloads it again.

| Tier | What holds |
|------|------------|
| Supported | As described. |
| Unverified | As described, as far as the mount reports file contents and sizes correctly. |
| Unsupported | Two kei processes on one folder are each "another application" to the other, and each sees the other's files as files it did not write. |

### An unmounted or emptied download folder

Before each cycle reads iCloud or touches the download folder, kei checks it when the state records saved copies there and the folder setting has not changed. (A changed setting is checked as described [below](#a-changed-download-folder).) kei stops the cycle without creating or writing anything when the folder:

- is missing;
- exists with nothing in it at all, as an unmounted mount point or an empty Docker bind mount does;
- cannot be read. A permission error says to check the user kei runs as; other errors say to check the drive or share;
- is on another filesystem than the last cycle that was not stopped saw, and holds none of a sample of up to 8 saved copies spread across the backup. This catches a mount point that something wrote into after an unmount. kei compares the folder's filesystem id: `st_dev` on Linux, macOS and other Unix systems, and the volume serial number on Windows.

A folder with anything left in it on the same filesystem, such as the year or album folders an importer leaves behind after moving the photos out, is not stopped: syncing carries on and downloads only new photos, as before. A share mounted again under a new filesystem id, as NFS and FUSE mounts can be, still holds the saved copies, so syncing carries on and kei remembers the new id.

While downloads run, kei creates folders only below the download folder, and only while it is still on the filesystem the cycle started on. If the folder goes away, or an empty mount point takes its place, kei creates nothing there, the copies not saved yet stay owed, and the cycle stops with a message that the folder went away during the sync.

A stopped cycle counts against `/healthz` and `health.json`. `report.json` records it as `partial_failure`, and the run history, which `kei status` shows, as failed. A one-time sync, or a dry run, exits with status 1; a one-time sync stops before signing in when startup already finds the folder this way. In watch mode the next cycle checks again and continues once the folder is back.

At startup kei does not create such a folder, probe it or check its free space. It also leaves the folder alone when the state exists but cannot be read yet, and the cycle checks it once the state is open. The write probe runs only at startup, so in watch mode it does not run again when the folder comes back; a permission problem then shows as failed copies. Free space is checked before each download.

kei records the folder in a backup's first cycle and checks it from the next cycle on, so the first sync after upgrading from an earlier release is not checked.

The message names the folder. Check that the drive or share is mounted. If you moved the backup on purpose, set `[download].directory` to its new location: copies not found in the new folder are downloaded again. If you deleted it, run `kei reconcile`, which marks the missing copies to be downloaded again by the next sync.

### A changed download folder

When `[download].directory` changes while kei has saved copies recorded in the old folder, the next cycle logs that it is checking the new folder and looks for every saved copy there before it reads iCloud. Copies are looked for at the same path relative to the folder.

Names like `2023/01/IMG_0001.JPG` are common, so a file at a copy's path counts only when it is the copy kei saved:

- For a copy that still holds the bytes kei downloaded, kei compares the file's size with the size iCloud gave. This costs nothing extra.
- A copy kei wrote embedded metadata into, or found already in place, may have another size. kei reads up to 8 such files, smallest first, and compares their checksums with the ones it recorded. If all of them match, the ones it did not read count as matching. If half or more differ, the ones it did not read count as differing. Otherwise the ones it did not read do not count.
- A folder or a link at a copy's path is not the copy.

What happens next:

- When the new folder holds some of the copies, and the files that match are at least as many as the files that differ, kei treats it as a moved backup. In one step, it records the new folder and marks the missing copies to be downloaded again. Files that differ, such as photos another program rewrote, are kept as they are and counted as locally modified, and kei logs a warning.
- When the new folder is missing, empty, cannot be read, holds none of the copies, holds more files that differ than files that match, or has a file kei cannot check, kei stops the cycle the same way as for an unmounted folder. This catches a mistyped path, a drive that is not mounted, a new empty folder, or another photo folder with the same layout, such as a camera import or another backup. Nothing is downloaded, nothing is marked to be downloaded again, and kei keeps the old folder recorded. A missing, empty or unreadable folder already stops a one-time sync at startup, before signing in; a folder with other files in it stops in the cycle.

Stopping kei while it looks through the new folder ends the look at once. Nothing is recorded, so the next sync looks again.

The message names both folders and says how many saved copies are recorded. Fix the path or mount the drive if you moved the backup, or set `[download].directory` back to the old folder. When a file in the new folder cannot be checked, the message names it and does not suggest `kei reconcile`, which would stop on the same file.

To use the new folder anyway, run `kei reconcile` and then sync. Stop a background service before running `kei reconcile`. Against a changed folder, `kei reconcile` records the new folder, marks the missing copies to be downloaded again, and keeps the files that differ as locally modified, without the checks above. In a folder that holds none of the copies, that starts over and downloads everything again. kei never moves or deletes the files in the old folder.

kei does not read the files it compares by size. A different photo of exactly the same size counts as the copy kei saved. That is unlikely, and a folder where most files differ still stops.

| Tier | What holds |
|------|------------|
| Supported | An external drive or bind mount that is not attached is caught before kei writes to the empty mount point or creates the folder on another disk. A drive that goes away while downloads run gets no new folders, and the cycle stops. A folder emptied of files but not of folders is caught only when it is now on another filesystem. |
| Unverified | A network mount that hangs makes the check, like every other file access, wait for the mount. |
| Unsupported | Not applicable. |

A brand-new backup, with no saved copies recorded, is not checked: kei creates its folder as before. The same goes for a backup whose copies `kei reconcile` has marked to download again.
