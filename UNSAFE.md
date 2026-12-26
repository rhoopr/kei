# Unsafe usage audit

Audit date: 2026-12-24.

This file lists each `unsafe` block or expression in repo-owned production
Rust source. Test modules, `tests/`, plain-text mentions of "unsafe", Cargo
lint settings, and dependency lockfile entries are not counted. There are no
`unsafe fn`, `unsafe impl`, or raw `extern` declarations in production code.

## Production code

| Location | Usage | Justification | Removal assessment |
| --- | --- | --- | --- |
| `src/hardening.rs::harden_process` | `libc::prctl(PR_SET_DUMPABLE, 0, 0, 0, 0)` in `harden_process`. | Disables Linux core dumps before secrets can leak into a dump. The call takes integer arguments only, so the local memory-safety risk is limited to correct FFI signature and constants. Failure is logged and ignored. | No safe `std` equivalent. It can be moved out of repo-local `unsafe` by adding a direct `rustix` dependency with the process APIs and calling `rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)`. Dropping the call would weaken credential hardening. |
| `src/hardening.rs::harden_process` | `libc::setrlimit(RLIMIT_CORE, &rlim)` in `harden_process`. | Sets the core-file size limit to zero on Unix. The `rlimit` value is stack-allocated, initialized before the call, and the kernel only reads it during the syscall. Failure is logged and ignored. | No safe `std` equivalent. A direct `rustix` process dependency can replace this with `setrlimit(Resource::Core, Rlimit { current: 0, maximum: 0 })`. Dropping it would weaken the same hardening path. |
| `src/disk_space.rs::available_disk_space` (Unix) | `std::mem::zeroed::<libc::statvfs>()` in `available_disk_space`. | Creates an output buffer for `statvfs`. The struct is integer fields on supported Unix targets, and the following syscall overwrites it on success. | Removable. `fs4` is already a direct dependency and exposes safe `fs4::available_space(path)`, which would remove both this initialization and the raw `statvfs` call below. |
| `src/disk_space.rs::available_disk_space` (Unix) | `libc::statvfs(c_path.as_ptr(), &raw mut stat)` in `available_disk_space`. | Reads filesystem free-space data through a NUL-terminated path and a valid output pointer that outlives the call. | Removable with the same `fs4::available_space(path).ok()` rewrite as `src/disk_space.rs::available_disk_space` (Unix). |
| `src/disk_space.rs::available_disk_space` (Windows) | `GetDiskFreeSpaceExW(...)` in `available_disk_space`. | Reads filesystem free-space data through a NUL-terminated UTF-16 path and a valid output pointer. The API permits null pointers for the unused totals. | Removable with the same `fs4::available_space(path).ok()` rewrite. |
| `src/lib.rs::main_inner` | `std::env::remove_var("ICLOUD_PASSWORD")` in `main_inner`. | Scrubs the password environment variable before the Tokio runtime creates worker threads. This is the narrow window where process environment mutation is safe under Rust's current rules. | Hard to remove while preserving the scrub. Safe `std` has no thread-safe process-env mutation API. Options are to stop scrubbing, move all work into a child process launched with a cleaned environment, or keep a tiny documented unsafe wrapper at startup. |
| `src/fs_util.rs::rename_flagged` (Linux) | `libc::syscall(SYS_renameat2, AT_FDCWD, path, AT_FDCWD, path, flags)` with `RENAME_NOREPLACE` or `RENAME_EXCHANGE`. | Promotes a verified `.part` file without overwrite, or atomically exchanges it with a saved copy that still matches its recorded fingerprint, for a new iCloud version or a metadata write. The paths are owned `CString`s that outlive the call and no Rust references are retained by the kernel. | No safe `std` equivalent for either Linux rename mode. A direct `rustix` fs dependency can replace this with `renameat_with` and matching flags. Do not rewrite either path as an existence check followed by `rename`; that would let a rename replace a file that appeared in between. |
| `src/fs_util.rs::rename_flagged` (macOS) | `libc::renamex_np(path, path, flags)` with `RENAME_EXCL` or `RENAME_SWAP`. | Same job as the Linux call: no-overwrite publication (`EEXIST` when the destination exists, so the identical-bytes check still decides) or an atomic exchange. Both paths are owned `CString`s that outlive the call, and callers pass one documented flag. | No safe `std` equivalent for either mode. Same `rustix` option and the same warning as the Linux call. |
| `src/fs_util.rs::move_file_no_replace_blocking` (Windows) | Windows `MoveFileExW(..., MOVEFILE_WRITE_THROUGH)` in `move_file_no_replace_blocking`. | Promotes media staging files, and restores a replacement's backup, without replacement or cross-volume copy fallback. The lossless UTF-16 paths are absolute, NUL-terminated and live for the call, with extended drive or UNC namespaces for ordinary paths. | Not cleanly removable with `std` while preserving native write-through behavior. This is the Windows publication contract, not a claim of POSIX directory-fsync equivalence or physical power-loss survival. |
| `src/fs_util.rs::macos_filesystem_type` (macOS) | `std::mem::zeroed::<libc::statfs>()` in `macos_filesystem_type`. | Creates an output buffer for `statfs`. The struct holds integers and fixed-size `c_char` arrays, for which all zeros is valid, and the following call overwrites it on success. | No safe `std` equivalent for the filesystem type name. A direct `rustix` fs dependency could replace both calls with `rustix::fs::statfs`, which returns the struct safely; `nix::sys::statfs` is another option. Dropping it would only drop the startup warning for a data directory on a network filesystem. |
| `src/fs_util.rs::macos_filesystem_type` (macOS) | `libc::statfs(c_path.as_ptr(), &raw mut stat)` in `macos_filesystem_type`. | Reads the mount's `f_fstypename` through a NUL-terminated path and a valid output pointer that outlives the call. The name is read only up to its first NUL and never past the array. | Removable with the same `rustix::fs::statfs` rewrite. |
| `src/download/file/platform.rs::replace_file_with_backup_blocking` (Windows) | Windows `ReplaceFileW(..., REPLACEFILE_WRITE_THROUGH)` in `replace_file_with_backup_blocking`. | Atomically replaces a saved copy that still matches its recorded fingerprint and moves its old bytes to a distinct backup path for post-exchange verification or restoration. Every lossless UTF-16 path is absolute, NUL-terminated and valid for the call, with extended drive or UNC namespaces for ordinary paths. | No safe `std` equivalent provides atomic replacement with a backup. A safe Windows wrapper could move the FFI out of kei, but ordinary remove and rename calls would weaken crash and race safety. |

## Reconciliation leaf checks

- `src/fs_util.rs::file_identity` (Windows): handle-information calls
  write into correctly sized storage. The live handle outlasts each call;
  `assume_init` runs only after success. The result pins comparisons to the
  opened file. Safe `std` has no equivalent stable Windows file-ID API.

## Best production removal candidates

The easiest local removals are:

1. Replace `available_disk_space` with `fs4::available_space`, removing
   both Unix expressions and the Windows FFI call.
2. Add a direct `rustix` dependency for process and fs wrappers. That
   would remove most Unix syscall wrappers while preserving their semantics.

## Rename-flag fallback test

- `src/download/file/move_aside/tests.rs` launches replacement tests in a
  child process with a seccomp filter installed before exec. The filter lives
  through `prctl`, rejects only flagged `renameat2` calls, and leaves the
  parent process unchanged. The move-aside fallback itself has no `unsafe`.

## Test-only allocation high-water regression

`src/test_helpers/allocation.rs` wraps `System` only in library test builds. Each unsafe allocator call forwards the caller's original pointer,
layout and size unchanged, without dereferencing or retaining pointers.
Const thread-local counters allocate nothing and isolate synchronous production
path measurements from parallel tests. The evidence measures net live Rust heap
growth and individual allocation sizes, not RSS or the C++ toolkit's heap.
