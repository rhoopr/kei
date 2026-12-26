//! Shared filesystem primitives.

use std::path::{Path, PathBuf};

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    device: u64,
    inode: u64,
}

#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileIdentity {
    Extended { volume: u64, index: [u8; 16] },
    Legacy { volume: u32, index: u64 },
}

#[cfg(windows)]
impl FileIdentity {
    /// The serial number of the volume holding the file.
    fn volume(&self) -> u64 {
        match *self {
            Self::Extended { volume, .. } => volume,
            Self::Legacy { volume, .. } => u64::from(volume),
        }
    }
}

/// Absolute, extended-length Win32 paths without losing native UTF-16 units.
#[cfg(windows)]
pub(crate) fn windows_api_path(path: &Path) -> std::io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};

    if path.as_os_str().encode_wide().any(|unit| unit == 0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path contains NUL",
        ));
    }
    // GetFullPathNameW resolves relative paths and Win32 separators/components
    // without filesystem traversal. Already verbatim paths stay unchanged.
    let absolute = std::path::absolute(path)?;
    let wide: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    let prefix = match absolute.components().next() {
        Some(Component::Prefix(prefix)) => prefix.kind(),
        _ => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Windows publication requires an absolute path",
            ));
        }
    };
    let mut result: Vec<u16> = match prefix {
        Prefix::Disk(_) => r"\\?\".encode_utf16().chain(wide).collect(),
        Prefix::UNC(_, _) => r"\\?\UNC\"
            .encode_utf16()
            .chain(wide.into_iter().skip(2))
            .collect(),
        Prefix::Verbatim(_)
        | Prefix::VerbatimUNC(_, _)
        | Prefix::VerbatimDisk(_)
        | Prefix::DeviceNS(_) => wide,
    };
    result.push(0);
    Ok(result)
}

/// Same-volume native write-through promotion, refusing an occupied target.
#[cfg(windows)]
pub(crate) fn move_file_no_replace_blocking(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};

    let part = windows_api_path(part_path)?;
    let final_path = windows_api_path(final_path)?;
    // SAFETY: both paths are live NUL-terminated absolute Windows strings.
    // WRITE_THROUGH requests native disk publication; omitting REPLACE_EXISTING
    // and COPY_ALLOWED refuses replacement and cross-volume copy fallback.
    let rc = unsafe { MoveFileExW(part.as_ptr(), final_path.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if rc != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

pub(crate) fn file_identity(file: &std::fs::File) -> std::io::Result<FileIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        Ok(FileIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ID_INFO, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        };

        let mut info = std::mem::MaybeUninit::<FILE_ID_INFO>::uninit();
        // SAFETY: the file handle is live and `info` points to writable storage
        // of the exact FileIdInfo structure requested from Windows.
        let result = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle() as isize,
                FileIdInfo,
                info.as_mut_ptr().cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };
        if result != 0 {
            // SAFETY: the successful call initialized the complete structure.
            let info = unsafe { info.assume_init() };
            if info.FileId.Identifier != [0; 16] {
                return Ok(FileIdentity::Extended {
                    volume: info.VolumeSerialNumber,
                    index: info.FileId.Identifier,
                });
            }
        }

        let mut legacy = std::mem::MaybeUninit::uninit();
        // SAFETY: the file handle is live and `legacy` points to writable
        // storage of the exact structure initialized by Windows.
        let result = unsafe {
            GetFileInformationByHandle(file.as_raw_handle() as isize, legacy.as_mut_ptr())
        };
        if result == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the successful call initialized the complete structure.
        let legacy = unsafe { legacy.assume_init() };
        let index = (u64::from(legacy.nFileIndexHigh) << 32) | u64::from(legacy.nFileIndexLow);
        if index == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "filesystem did not provide a stable file identity",
            ));
        }
        Ok(FileIdentity::Legacy {
            volume: legacy.dwVolumeSerialNumber,
            index,
        })
    }
}

#[derive(Clone, Copy)]
enum ConfinedAccess {
    Read,
    Metadata,
    Write,
}

/// A path below the download folder. Before each use kei checks that no
/// folder between the two is a link, and then uses the path. It does not
/// defend against someone who can already write to the download folder and
/// swaps a folder for a link right after that check.
#[derive(Debug, Clone)]
pub(crate) struct ConfinedPath {
    /// The download folder, or `None` for a path whose folders are taken as
    /// they are ([`Self::in_folder`]).
    root: Option<PathBuf>,
    path: PathBuf,
}

impl ConfinedPath {
    /// `path` below `root`, once no folder between them is a link. Callers
    /// below the download folder pass it as `root`. The root itself may be a
    /// link, as a configured download folder may be. On Windows the root and
    /// the folders above it are refused when they are links.
    pub(crate) fn open(root: &Path, path: &Path) -> std::io::Result<Self> {
        let root = absolute_confined_path(root)?;
        let path = absolute_confined_path(path)?;
        let relative = path.strip_prefix(&root).map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} is outside {}: {error}", path.display(), root.display()),
            )
        })?;
        if relative.as_os_str().is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} does not name a file beneath the root", path.display()),
            ));
        }
        let confined = Self {
            root: Some(root),
            path,
        };
        confined.check_folders()?;
        Ok(confined)
    }

    /// `path` with its folders taken as they are: a link at one of them is
    /// followed.
    pub(crate) fn in_folder(path: &Path) -> std::io::Result<Self> {
        Ok(Self {
            root: None,
            path: absolute_confined_path(path)?,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Another file in the same folder.
    pub(crate) fn sibling(&self, path: &Path) -> std::io::Result<Self> {
        let path = absolute_confined_path(path)?;
        if path.parent() != self.path.parent() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "{} is not a sibling of {}",
                    path.display(),
                    self.path.display()
                ),
            ));
        }
        Ok(Self {
            root: self.root.clone(),
            path,
        })
    }

    fn check_folders(&self) -> std::io::Result<()> {
        match &self.root {
            Some(root) => refuse_linked_folders(root, &self.path, SAVING),
            None => Ok(()),
        }
    }

    pub(crate) fn open_regular(&self) -> std::io::Result<std::fs::File> {
        self.check_folders()?;
        self.open_regular_with_access(ConfinedAccess::Read)
    }

    // XMP sidecar reconciliation reads an optional entry.
    #[cfg(feature = "xmp")]
    pub(crate) fn open_optional_regular(&self) -> std::io::Result<Option<std::fs::File>> {
        self.open_optional_with_access(ConfinedAccess::Read)
    }

    /// Open an existing regular file for reading and writing without following
    /// a leaf link. Writes start at the beginning until the caller seeks.
    pub(crate) fn open_optional_writable(&self) -> std::io::Result<Option<std::fs::File>> {
        self.open_optional_with_access(ConfinedAccess::Write)
    }

    fn open_optional_with_access(
        &self,
        access: ConfinedAccess,
    ) -> std::io::Result<Option<std::fs::File>> {
        // A missing folder is an error, not a missing file.
        self.check_folders()?;
        match self.open_regular_with_access(access) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Open the file at this path, refusing a link to one and anything else.
    fn open_regular_with_access(&self, access: ConfinedAccess) -> std::io::Result<std::fs::File> {
        #[cfg(windows)]
        self.check_regular()?;
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        match access {
            ConfinedAccess::Read => {}
            // Setting a file's times takes more than read access on Windows.
            ConfinedAccess::Metadata => {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    use windows_sys::Win32::Storage::FileSystem::{
                        FILE_GENERIC_READ, FILE_WRITE_ATTRIBUTES,
                    };
                    options.access_mode(FILE_GENERIC_READ | FILE_WRITE_ATTRIBUTES);
                }
            }
            ConfinedAccess::Write => {
                options.write(true);
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let opened = options.open(&self.path);
        #[cfg(unix)]
        let opened = opened.map_err(|error| match error.raw_os_error() {
            Some(libc::ELOOP) => non_regular_error(&self.path),
            _ => error,
        });
        let file = opened?;
        if !file.metadata()?.is_file() {
            return Err(non_regular_error(&self.path));
        }
        Ok(file)
    }

    /// Windows opens a link's target unless this is asked first.
    #[cfg(windows)]
    fn check_regular(&self) -> std::io::Result<()> {
        if !std::fs::symlink_metadata(&self.path)?.is_file() {
            return Err(non_regular_error(&self.path));
        }
        Ok(())
    }

    /// Create a new regular file at this path, read and write. Any entry
    /// already there, a link included, is an error and is never opened.
    pub(crate) fn create_new_regular(&self) -> std::io::Result<std::fs::File> {
        self.check_folders()?;
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&self.path)
    }

    /// Remove whatever file or link has this name, without following it.
    /// Prefer [`Self::remove_regular`] when the file's identity is known.
    pub(crate) fn remove_entry(&self) -> std::io::Result<()> {
        self.check_folders()?;
        std::fs::remove_file(&self.path)
    }

    /// Move this entry to `to` without replacing anything there: an
    /// existing `to` is `AlreadyExists`. Linux uses `renameat2` with
    /// `RENAME_NOREPLACE`, macOS `renamex_np` with `RENAME_EXCL`. A
    /// filesystem without that flag gives an error
    /// [`is_flagged_rename_unsupported`] accepts, as does every other Unix.
    /// Windows uses `MoveFileExW`.
    pub(crate) fn rename_no_replace_to(&self, to: &Self) -> std::io::Result<()> {
        self.check_folders()?;
        to.check_folders()?;
        #[cfg(all(test, unix))]
        if WITHOUT_LINKS.below(&to.path).is_some() {
            return Err(std::io::Error::from_raw_os_error(libc::EINVAL));
        }
        #[cfg(target_os = "linux")]
        {
            rename_flagged(&self.path, &to.path, libc::RENAME_NOREPLACE)
        }
        #[cfg(target_os = "macos")]
        {
            rename_flagged(&self.path, &to.path, libc::RENAME_EXCL)
        }
        #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
        {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "this system has no rename that refuses to replace a file",
            ))
        }
        #[cfg(windows)]
        {
            move_file_no_replace_blocking(&self.path, &to.path)
        }
    }

    /// Swap this entry and `other` in one step (`renameat2` with
    /// `RENAME_EXCHANGE` on Linux, `renamex_np` with `RENAME_SWAP` on
    /// macOS).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn exchange_with(&self, other: &Self) -> std::io::Result<()> {
        self.check_folders()?;
        other.check_folders()?;
        #[cfg(target_os = "linux")]
        {
            rename_flagged(&self.path, &other.path, libc::RENAME_EXCHANGE)
        }
        #[cfg(target_os = "macos")]
        {
            rename_flagged(&self.path, &other.path, libc::RENAME_SWAP)
        }
    }

    /// Give this file a second name, `to`, refusing an existing `to`. A
    /// link at this name is linked itself, not its target.
    #[cfg(unix)]
    pub(crate) fn hard_link_to(&self, to: &Self) -> std::io::Result<()> {
        self.check_folders()?;
        to.check_folders()?;
        #[cfg(test)]
        if WITHOUT_LINKS.below(&to.path).is_some() {
            return Err(std::io::Error::from_raw_os_error(libc::EPERM));
        }
        std::fs::hard_link(&self.path, &to.path)
    }

    pub(crate) fn validate_identity(
        &self,
        expected: FileIdentity,
    ) -> std::io::Result<std::fs::File> {
        self.check_folders()?;
        let file = self.open_regular_with_access(ConfinedAccess::Read)?;
        self.require_identity(file, expected)
    }

    /// Retain identity without data access, which would block ReplaceFileW's
    /// exclusive open of a replacement file. The returned handle cannot read bytes.
    #[cfg(windows)]
    pub(crate) fn pin_identity(&self, expected: FileIdentity) -> std::io::Result<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };

        self.check_folders()?;
        self.check_regular()?;
        let file = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(&self.path)?;
        self.require_identity(file, expected)
    }

    pub(crate) fn validate_for_metadata(
        &self,
        expected: FileIdentity,
    ) -> std::io::Result<std::fs::File> {
        self.check_folders()?;
        let file = self.open_regular_with_access(ConfinedAccess::Metadata)?;
        self.require_identity(file, expected)
    }

    fn require_identity(
        &self,
        file: std::fs::File,
        expected: FileIdentity,
    ) -> std::io::Result<std::fs::File> {
        if file_identity(&file)? != expected {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{} changed identity", self.path.display()),
            ));
        }
        Ok(file)
    }

    /// Remove the entry at this path while it is still the regular file
    /// `expected`.
    pub(crate) fn remove_regular(&self, expected: FileIdentity) -> std::io::Result<()> {
        drop(self.validate_identity(expected)?);
        std::fs::remove_file(&self.path)
    }
}

/// `renameat2` on Linux or `renamex_np` on macOS, with one of its flags.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_flagged(from: &Path, to: &Path, flags: libc::c_uint) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;

    let c_path = |path: &Path| {
        std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))
    };
    let (from, to) = (c_path(from)?, c_path(to)?);
    #[cfg(target_os = "linux")]
    // SAFETY: both paths are owned, NUL-terminated C strings that outlive the
    // call, and callers pass one documented renameat2 flag. The kernel keeps
    // no Rust references after the call.
    let failed = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            flags,
        )
    } != 0;
    #[cfg(target_os = "macos")]
    // SAFETY: as for renameat2 above: live C strings, and one documented flag
    // (RENAME_EXCL or RENAME_SWAP).
    let failed = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), flags) } != 0;
    if failed {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn non_regular_error(path: &Path) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!(
            "{} is not a file (it may be a folder or a link)",
            path.display()
        ),
    )
}

/// Resolve a confined path without changing parent-component semantics.
///
/// Returns `InvalidInput` for any `..` component: removing it lexically can
/// bypass a symlink and select a different file before no-follow traversal.
pub(crate) fn absolute_confined_path(path: &Path) -> std::io::Result<PathBuf> {
    if path
        .components()
        .any(|component| component == std::path::Component::ParentDir)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "Confined path must not contain parent components: {}",
                path.display()
            ),
        ));
    }
    absolute_lexical(path)
}

/// Resolve `path` against the current directory and remove lexical `.` and
/// `..` components without following filesystem symlinks.
pub(crate) fn absolute_lexical(path: &Path) -> std::io::Result<std::path::PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut normalized = std::path::PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(component.as_os_str()),
        }
    }
    Ok(normalized)
}

/// Remove `path`, treating `NotFound` as success and logging any other
/// error at `warn!`. Use this in cleanup paths (`.part` cleanup, corrupt
/// session-file deletion) where a previous `let _ =` was
/// silently dropping errors that violated the "no silent failures"
/// invariant.
///
/// Used by both the default XMP writer and the native no-`xmp` EXIF writer.
/// The async sibling `log_remove_async` is available for callers already on a
/// tokio task.
pub(crate) fn log_remove(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(
            path = %path.display(),
            error = %e,
            "Could not remove a file kei no longer needs; it is safe to delete while kei is not running"
        );
    }
}

/// Whether a rename that refuses to replace, or that swaps two files, failed
/// because the filesystem or system does not support it: `ENOTSUP`,
/// `EOPNOTSUPP`, `EINVAL`, `ENOSYS`, or an unsupported operation.
#[cfg(unix)]
pub(crate) fn is_flagged_rename_unsupported(error: &std::io::Error) -> bool {
    // ENOTSUP and EOPNOTSUPP are one value on Linux, two on macOS.
    error.kind() == std::io::ErrorKind::Unsupported
        || error.raw_os_error().is_some_and(|code| {
            [libc::ENOTSUP, libc::EOPNOTSUPP, libc::EINVAL, libc::ENOSYS].contains(&code)
        })
}

/// Open `path` to read its bytes, refusing anything but a regular file. A
/// link at `path` is followed, as `File::open` does.
pub(crate) fn open_regular_for_reading(path: &Path) -> std::io::Result<std::fs::File> {
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(non_regular_error(path));
    }
    Ok(file)
}

/// A name for a new temporary file in `dir` that no other writer uses: two
/// processes can share a folder, and two containers can both be pid 1.
pub(crate) fn unique_temp_name(dir: &Path, prefix: &str, suffix: &str) -> PathBuf {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    dir.join(format!(
        "{prefix}{}-{nanos}-{sequence}{suffix}",
        std::process::id()
    ))
}

/// Whether `error` says the volume, or the user's quota on it, has no space
/// left (ENOSPC or EDQUOT).
pub(crate) fn is_storage_full(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
    )
}

/// Async sibling of [`log_remove`] for callers already on a tokio task;
/// uses `tokio::fs::remove_file` so it doesn't block a runtime worker.
pub(crate) async fn log_remove_async(path: &Path) {
    if let Err(e) = tokio::fs::remove_file(path).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(
            path = %path.display(),
            error = %e,
            "Could not remove a file kei no longer needs; it is safe to delete while kei is not running"
        );
    }
}

/// Run blocking filesystem work on tokio's blocking pool instead of a runtime
/// worker. The closure runs inside the caller's tracing span, and a panic in
/// it resumes on the caller as if the closure had run inline. The only error
/// is a task the runtime cancelled before it ran, which happens at shutdown.
pub(crate) async fn run_blocking<T, F>(f: F) -> std::io::Result<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let span = tracing::Span::current();
    match tokio::task::spawn_blocking(move || span.in_scope(f)).await {
        Ok(value) => Ok(value),
        Err(error) => match error.try_into_panic() {
            Ok(payload) => std::panic::resume_unwind(payload),
            Err(error) => Err(std::io::Error::other(format!(
                "blocking filesystem task did not finish: {error}"
            ))),
        },
    }
}

/// Open `path`'s parent directory and `fsync` it so a preceding `rename`'s
/// directory entry survives a power loss. Unix-only; on Windows this is a
/// no-op because the std API doesn't expose a directory handle for fsync.
///
/// Errors from the open or sync are returned to the caller. Callers that
/// want best-effort durability without bubbling the error should log and
/// drop it themselves.
pub(crate) fn fsync_parent_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if FAILED_SYNCS
        .find(|failed| path.parent() == Some(failed))
        .is_some()
    {
        return Err(std::io::Error::other("injected folder sync failure"));
    }
    #[cfg(unix)]
    {
        // A bare relative name's parent is the current folder.
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = std::fs::File::open(parent)?;
        dir.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Test seam: folders whose sync fails, as on a drive that went away.
#[cfg(test)]
static FAILED_SYNCS: PathFaults<()> = PathFaults::new();

/// Make syncing the folder `directory` fail until the guard drops.
#[cfg(test)]
pub(crate) fn fail_folder_syncs_for_tests(directory: &Path) -> FaultGuard<()> {
    FAILED_SYNCS.add(directory.to_path_buf(), ())
}

/// Test seam: folders that act like an rclone mount on Linux, which refuses
/// a no-replace rename with `EINVAL` and a hard link with `EPERM`.
#[cfg(all(test, unix))]
static WITHOUT_LINKS: PathFaults<()> = PathFaults::new();

/// Make publishing below `directory` fail as on an rclone mount until the
/// guard drops.
#[cfg(all(test, unix))]
pub(crate) fn act_like_rclone_for_tests(directory: &Path) -> FaultGuard<()> {
    WITHOUT_LINKS.add(std::fs::canonicalize(directory).unwrap(), ())
}

/// Test seam registry: faults injected for paths, each until its guard
/// drops.
#[cfg(test)]
pub(crate) struct PathFaults<T: 'static>(std::sync::Mutex<Vec<(PathBuf, T)>>);

#[cfg(test)]
impl<T: Copy + 'static> PathFaults<T> {
    pub(crate) const fn new() -> Self {
        Self(std::sync::Mutex::new(Vec::new()))
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, Vec<(PathBuf, T)>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Inject `fault` for `directory` until the guard drops.
    pub(crate) fn add(&'static self, directory: PathBuf, fault: T) -> FaultGuard<T> {
        self.entries().push((directory.clone(), fault));
        FaultGuard {
            faults: self,
            directory,
        }
    }

    /// The fault of the first registered folder `hit` accepts.
    pub(crate) fn find(&self, hit: impl Fn(&Path) -> bool) -> Option<T> {
        self.entries()
            .iter()
            .find(|(directory, _)| hit(directory))
            .map(|(_, fault)| *fault)
    }

    /// The fault of a registered folder that holds `path`.
    pub(crate) fn below(&self, path: &Path) -> Option<T> {
        self.find(|directory| path.starts_with(directory))
    }
}

/// Removes its fault when dropped.
#[cfg(test)]
pub(crate) struct FaultGuard<T: 'static> {
    faults: &'static PathFaults<T>,
    directory: PathBuf,
}

#[cfg(test)]
impl<T: 'static> Drop for FaultGuard<T> {
    fn drop(&mut self) {
        self.faults
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(directory, _)| directory != &self.directory);
    }
}

/// Require parent-directory durability without blocking an async worker.
/// Preserves the platform policy of [`fsync_parent_dir`].
pub(crate) async fn fsync_parent_dir_async(path: &Path) -> std::io::Result<()> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || fsync_parent_dir(&path))
        .await
        .map_err(std::io::Error::other)?
}

/// Async wrapper around [`fsync_parent_dir`] that runs the blocking
/// syscall on the blocking pool and swallows every error class with a
/// warn. Use when the caller has already committed to the rename
/// being durable enough on its own (the bytes are at `path`, the
/// metadata flush is best-effort).
pub(crate) async fn fsync_parent_dir_async_best_effort(path: &Path) {
    let path_buf = path.to_path_buf();
    match tokio::task::spawn_blocking(move || fsync_parent_dir(&path_buf)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!(
            path = %path.display(),
            error = %e,
            "Could not write a folder's latest change to disk; a power cut soon after could undo it"
        ),
        Err(join_err) => tracing::warn!(
            path = %path.display(),
            error = %join_err,
            "Could not write a folder's latest change to disk; a power cut soon after could undo it"
        ),
    }
}

/// Create `path` and any missing parents below `root`, which must already
/// exist: a missing `root`, such as an unmounted download folder, is an
/// error and nothing is created. A folder below `root` that is a link
/// (a symlink, or a junction on Windows) is an error too; `root` itself may
/// be one. With `device`, `root` must also still be
/// on that filesystem, so nothing is created in the empty mount point an
/// unmounted drive leaves behind.
///
/// A folder this call creates always has its parent synced. A folder that
/// already existed has its parent synced once per process, since another
/// download may have created it a moment earlier without syncing yet, or
/// an earlier sync may have failed. A failed sync is returned and tried
/// again by the next call. The parent sync follows [`fsync_parent_dir`],
/// so it is Unix-only.
pub(crate) fn create_dir_below(
    root: &Path,
    path: &Path,
    device: Option<u64>,
) -> std::io::Result<()> {
    if device.is_some() && device_id(root) != device {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "the folder {} is no longer on the same filesystem",
                root.display()
            ),
        ));
    }
    create_dir_below_with(root, path, durable_folders(), &mut fsync_parent_dir)
}

/// Async wrapper around [`create_dir_below`] on the blocking pool.
pub(crate) async fn create_dir_below_async(
    root: &Path,
    path: &Path,
    device: Option<u64>,
) -> std::io::Result<()> {
    let (root, path) = (root.to_path_buf(), path.to_path_buf());
    tokio::task::spawn_blocking(move || create_dir_below(&root, &path, device))
        .await
        .map_err(std::io::Error::other)?
}

/// [`create_dir_below`] from the nearest folder of `path` that exists. A
/// relative `path` is taken from the current folder.
pub(crate) async fn create_dir_all_durable_async(path: &Path) -> std::io::Result<()> {
    let path = std::path::absolute(path)?;
    tokio::task::spawn_blocking(move || create_dir_all_durable(&path))
        .await
        .map_err(std::io::Error::other)?
}

fn create_dir_all_durable(path: &Path) -> std::io::Result<()> {
    let root = path
        .ancestors()
        .find(|ancestor| ancestor.is_dir())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("no part of {} exists", path.display()),
            )
        })?;
    create_dir_below(root, path, None)
}

/// The id of the filesystem holding `path`: `st_dev` on Unix, the volume
/// serial number on Windows. A link is followed. `None` where it cannot be
/// read.
pub(crate) fn device_id(path: &Path) -> Option<u64> {
    #[cfg(test)]
    if let Some(device) = test_devices()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(path)
    {
        return Some(*device);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|meta| meta.dev())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        // A folder opens only with backup semantics. Reading its attributes
        // is enough for the volume serial number.
        let file = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .ok()?;
        file_identity(&file).ok().map(|identity| identity.volume())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

/// Test seam: report `device` as the filesystem of `path`, as if another
/// filesystem were mounted there, or remove the override with `None`.
#[cfg(test)]
pub(crate) fn set_test_device(path: &Path, device: Option<u64>) {
    let mut devices = test_devices()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match device {
        Some(device) => devices.insert(path.to_path_buf(), device),
        None => devices.remove(path),
    };
}

#[cfg(test)]
fn test_devices() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, u64>> {
    static DEVICES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, u64>>> =
        std::sync::OnceLock::new();
    DEVICES.get_or_init(std::sync::Mutex::default)
}

/// Folders that existed and whose entry in their parent this process has
/// synced.
fn durable_folders() -> &'static std::sync::Mutex<std::collections::HashSet<PathBuf>> {
    static FOLDERS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
        std::sync::OnceLock::new();
    FOLDERS.get_or_init(std::sync::Mutex::default)
}

/// `sync_parent` is given each folder to sync into its parent.
fn create_dir_below_with(
    root: &Path,
    path: &Path,
    synced: &std::sync::Mutex<std::collections::HashSet<PathBuf>>,
    sync_parent: &mut impl FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    if !root.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("the folder {} is missing", root.display()),
        ));
    }
    let relative = path.strip_prefix(root).map_err(|_outside| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is outside {}", path.display(), root.display()),
        )
    })?;
    let known = |folder: &Path| {
        synced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(folder)
    };
    let mut folder = root.to_path_buf();
    for part in relative.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "{} is not a plain folder below {}",
                    path.display(),
                    root.display()
                ),
            ));
        }
        folder.push(part);
        let created = match std::fs::create_dir(&folder) {
            Ok(()) => true,
            // It existed, or another download created it a moment ago. Some
            // filesystems, such as a read-only mount or a share, refuse to
            // create a folder that already exists with an error other than
            // `EEXIST`, so what is there decides.
            Err(error) => {
                // CONTRACT: PUBLISH_STAYS_BELOW_DOWNLOAD_FOLDER
                // A link below the root is never followed, so no folder or
                // copy lands outside it. Publication checks the folders again.
                match refuse_linked_folder(&folder, SAVING) {
                    Err(found) if found.kind() == std::io::ErrorKind::NotFound => {
                        return Err(error);
                    }
                    found => found?,
                }
                false
            }
        };
        // A folder made here is always synced, even one the cache knows
        // from before it was removed.
        if created || !known(&folder) {
            sync_parent(&folder)?;
            synced
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(folder.clone());
        }
    }
    Ok(())
}

/// What kei does not do through a linked folder when it saves a file, for
/// [`refuse_linked_folders`].
const SAVING: &str = "create folders or save copies";

/// Refuse `path` when a folder between the download folder `root` and it is
/// a link (a symlink, or a junction on Windows), missing, or not a folder.
/// `root` itself may be a link, except on Windows, where neither it nor a
/// folder above it may be one. The error names the link; `doing` says what
/// kei does not do through it.
// CONTRACT: PUBLISH_STAYS_BELOW_DOWNLOAD_FOLDER
pub(crate) fn refuse_linked_folders(root: &Path, path: &Path, doing: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        // The last ancestor is the drive or share itself.
        for folder in root.ancestors().filter(|folder| folder.parent().is_some()) {
            if !std::fs::symlink_metadata(folder)?.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotADirectory,
                    format!("{} is a link, or not a folder", folder.display()),
                ));
            }
        }
    }
    if !std::fs::metadata(root)?.is_dir() {
        return Err(not_a_folder_error(root));
    }
    let below = path
        .parent()
        .and_then(|folder| folder.strip_prefix(root).ok())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} is outside {}", path.display(), root.display()),
            )
        })?;
    let mut folder = root.to_path_buf();
    for part in below.components() {
        folder.push(part);
        refuse_linked_folder(&folder, doing)?;
    }
    Ok(())
}

/// One folder of [`refuse_linked_folders`]. On Windows a junction counts as
/// a link; a OneDrive folder does not, although it is a reparse point too.
fn refuse_linked_folder(folder: &Path, doing: &str) -> std::io::Result<()> {
    let kind = std::fs::symlink_metadata(folder)?.file_type();
    if kind.is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "{} is a link; kei does not {doing} through links inside the download folder",
                folder.display()
            ),
        ));
    }
    if !kind.is_dir() {
        return Err(not_a_folder_error(folder));
    }
    Ok(())
}

fn not_a_folder_error(path: &Path) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::NotADirectory,
        format!("{} is not a folder", path.display()),
    )
}

/// The filesystem type of `path` when it is a network or FUSE filesystem,
/// such as `nfs4`, `cifs` or `smbfs`. `None` for a local filesystem, or when
/// the type cannot be read. Linux reads `/proc/self/mountinfo` and macOS
/// `statfs`. Windows recognizes only a UNC path (`\\server\share`), not a
/// mapped network drive.
pub(crate) fn network_filesystem(path: &Path) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let (fstype, _read_only) = linux_mount(path)?;
        let network = matches!(filesystem_family(&fstype), "nfs" | "smb" | "fuse")
            || matches!(
                fstype.as_str(),
                "9p" | "virtiofs"
                    | "ceph"
                    | "glusterfs"
                    | "lustre"
                    | "afs"
                    | "ocfs2"
                    | "gfs2"
                    | "gpfs"
                    | "beegfs"
                    | "davfs"
                    | "ncpfs"
                    | "coda"
                    | "smbfs"
            );
        network.then_some(fstype)
    }
    #[cfg(target_os = "macos")]
    {
        let fstype = macos_filesystem_type(path)?;
        let network = matches!(
            fstype.as_str(),
            "nfs" | "smbfs" | "afpfs" | "webdav" | "ftp" | "cifs" | "9p" | "virtiofs"
        ) || fstype.contains("fuse");
        network.then_some(fstype)
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        match path.components().next() {
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)) =>
            {
                Some("a network share (UNC path)".to_owned())
            }
            _ => None,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = path;
        None
    }
}

/// The type of the filesystem holding `path`, such as `ext4`, `apfs` or
/// `exfat`, for messages. `None` where it cannot be read, and on platforms
/// other than Linux and macOS.
pub(crate) fn filesystem_type(path: &Path) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        linux_mount(path).map(|(fstype, _read_only)| fstype)
    }
    #[cfg(target_os = "macos")]
    {
        macos_filesystem_type(path)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = path;
        None
    }
}

/// The type and read-only flag of the mount holding `path`, from
/// `/proc/self/mountinfo`. The longest matching mount point wins, and a
/// later line wins a tie, since a later mount covers an earlier one.
#[cfg(target_os = "linux")]
pub(crate) fn linux_mount(path: &Path) -> Option<(String, bool)> {
    linux_mount_in(&std::fs::read_to_string("/proc/self/mountinfo").ok()?, path)
}

#[cfg(target_os = "linux")]
fn linux_mount_in(mountinfo: &str, path: &Path) -> Option<(String, bool)> {
    let mut found = None;
    let mut longest = 0;
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let columns: Vec<_> = left.split_whitespace().collect();
        let Some(mount) = columns.get(4) else {
            continue;
        };
        let mount = mount
            .replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\134", "\\");
        if !path.starts_with(&mount) || mount.len() < longest {
            continue;
        }
        longest = mount.len();
        let fstype = right.split_whitespace().next().unwrap_or_default();
        let read_only = columns
            .get(5)
            .is_some_and(|options| options.split(',').any(|option| option == "ro"));
        found = Some((fstype.to_owned(), read_only));
    }
    found
}

/// A coarse family for a Linux filesystem type, as support exports report it.
#[cfg(target_os = "linux")]
pub(crate) fn filesystem_family(fstype: &str) -> &'static str {
    match fstype {
        "ext4" | "ext3" | "ext2" => "ext",
        "btrfs" => "btrfs",
        "xfs" => "xfs",
        "zfs" => "zfs",
        "nfs" | "nfs4" => "nfs",
        "cifs" | "smb3" => "smb",
        "fuse" | "fuseblk" => "fuse",
        other if other.starts_with("fuse.") => "fuse",
        "overlay" => "overlay",
        "tmpfs" => "memory",
        _ => "other",
    }
}

#[cfg(target_os = "macos")]
fn macos_filesystem_type(path: &Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: libc::statfs holds only integers and fixed-size char arrays,
    // for which the all-zero bit pattern is valid.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: c_path is a valid NUL-terminated C string that outlives the
    // call, and stat is a valid, writable statfs that the call fills and
    // does not retain.
    if unsafe { libc::statfs(c_path.as_ptr(), &raw mut stat) } != 0 {
        return None;
    }
    // The name ends at the first NUL, or at the array's end if it has none.
    let name: Vec<u8> = stat
        .f_fstypename
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| u8::from_ne_bytes(c.to_ne_bytes()))
        .collect();
    Some(String::from_utf8_lossy(&name).into_owned())
}

/// Install `src` at `dst` in one rename. Both are in the same folder, so the
/// rename never crosses filesystems.
///
/// `src`'s data is fsynced before the rename and `dst`'s parent directory
/// is fsynced after, so a power loss between the rename returning and the
/// kernel committing data + directory blocks can't leave `dst` pointing
/// at an uninitialised file or vanish on the next mount. When `src` cannot
/// be installed, it is removed.
pub(crate) fn atomic_install(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Err(error) = fsync_file(src).and_then(|()| std::fs::rename(src, dst)) {
        let _ = std::fs::remove_file(src);
        return Err(error);
    }
    if let Err(e) = fsync_parent_dir(dst) {
        tracing::warn!(
            path = %dst.display(),
            error = %e,
            "Could not write the folder's latest change to disk after saving a file"
        );
        return Err(e);
    }
    Ok(())
}

/// Create a new empty file at `path`, open for writing. On Unix only its
/// owner can read it, from before any byte is written and whatever the umask.
///
/// A file already at `path`, such as a temporary file an earlier crash left,
/// is removed first, since it would keep its own mode.
pub(crate) fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// The file [`write_private`] prepares before it renames it to `path`.
pub(crate) fn private_temp(path: &Path) -> PathBuf {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    PathBuf::from(temp)
}

/// Replace `path` with a file holding `bytes` that on Unix only its owner can
/// read: write a private file beside it, sync that, and rename it into place.
/// On failure `path` is as it was and the temporary file is removed. The
/// caller syncs the folder.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temp = private_temp(path);
    let mut file = create_private(&temp).map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("could not create {}: {error}", temp.display()),
        )
    })?;
    let written = std::io::Write::write_all(&mut file, bytes).and_then(|()| file.sync_all());
    drop(file);
    let installed = written.and_then(|()| std::fs::rename(&temp, path));
    if installed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    installed
}

/// fsync `path`.
///
/// Unix-only. On Windows `std::fs::File::open` returns a read-only handle
/// and `FlushFileBuffers` requires write access, so the natural
/// implementation here returns `ERROR_ACCESS_DENIED`. NTFS journals
/// metadata anyway, so the data-blocks-vs-rename ordering risk this
/// guards on Linux doesn't manifest the same way; treat the Windows path
/// as a no-op rather than carry a fragile reopen-with-write workaround.
fn fsync_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn recording(synced: &mut Vec<PathBuf>) -> impl FnMut(&Path) -> std::io::Result<()> + '_ {
        |path| {
            synced.push(path.to_path_buf());
            fsync_parent_dir(path)
        }
    }

    /// #1408: the file is private while it is still empty, also when a
    /// stopped run left a readable one in its place.
    #[cfg(unix)]
    #[test]
    fn a_private_file_is_private_before_anything_is_written() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret.tmp");
        for leftover in [false, true] {
            if leftover {
                std::fs::write(&path, "stale").unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
            let file = create_private(&path).unwrap();
            let metadata = file.metadata().unwrap();
            assert_eq!(metadata.len(), 0);
            assert_eq!(
                metadata.permissions().mode() & 0o777,
                0o600,
                "the filesystem did not keep mode 600"
            );
        }
    }

    /// A file that cannot be put in place, here because a folder has its
    /// name, leaves no copy of the secret behind.
    #[test]
    fn a_private_file_that_cannot_be_saved_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        std::fs::create_dir(&path).unwrap();
        write_private(&path, b"secret").unwrap_err();
        assert!(!dir.path().join("secret.tmp").exists());

        std::fs::remove_dir(&path).unwrap();
        write_private(&path, b"secret").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"secret");
        assert!(!dir.path().join("secret.tmp").exists());
    }

    #[test]
    fn new_folders_are_synced_into_their_parents() {
        let root = tempfile::tempdir().unwrap();
        let photos = root.path().join("photos");
        std::fs::create_dir_all(photos.join("Trip")).unwrap();
        let target = photos.join("Trip/2024/June");
        let known = std::sync::Mutex::default();
        let mut synced = Vec::new();
        create_dir_below_with(&photos, &target, &known, &mut recording(&mut synced)).unwrap();
        assert!(target.is_dir());
        // Every folder below the root has its entry synced once, top down,
        // including `Trip`, which existed but was not synced yet.
        assert_eq!(
            synced,
            [
                photos.join("Trip"),
                photos.join("Trip/2024"),
                target.clone()
            ]
        );

        synced.clear();
        create_dir_below_with(&photos, &target, &known, &mut recording(&mut synced)).unwrap();
        assert!(
            synced.is_empty(),
            "folders already synced are not synced again"
        );
        create_dir_below(&photos, &photos.join("a/b"), None).unwrap();
        assert!(photos.join("a/b").is_dir());
    }

    /// A folder another download just created, before that download synced
    /// it, is synced by the next caller too.
    #[test]
    fn a_folder_created_by_another_download_is_synced_anyway() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("Trip")).unwrap();
        let known = std::sync::Mutex::default();
        let mut synced = Vec::new();
        create_dir_below_with(
            root.path(),
            &root.path().join("Trip"),
            &known,
            &mut recording(&mut synced),
        )
        .unwrap();
        assert_eq!(synced, [root.path().join("Trip")]);
    }

    #[test]
    fn a_failed_folder_sync_is_returned_and_tried_again() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("a/b");
        let known = std::sync::Mutex::default();
        let error = create_dir_below_with(root.path(), &target, &known, &mut |_path| {
            Err(io::Error::other("sync failed"))
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "sync failed");
        assert!(root.path().join("a").is_dir() && !target.exists());
        // The next call syncs the folder whose sync failed.
        let mut synced = Vec::new();
        create_dir_below_with(root.path(), &target, &known, &mut recording(&mut synced)).unwrap();
        assert_eq!(synced, [root.path().join("a"), target]);
        // A file in the way is an error, as with create_dir_all.
        std::fs::write(root.path().join("file"), b"x").unwrap();
        assert!(create_dir_below(root.path(), &root.path().join("file/sub"), None).is_err());
    }

    /// A linked folder below the root is refused, wherever it is in the
    /// path, and nothing is created through it. The root may be a link.
    #[cfg(unix)]
    #[test]
    fn nothing_is_created_through_a_linked_folder() {
        use std::os::unix::fs::symlink;

        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let real = base.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let photos = base.path().join("photos");
        symlink(&real, &photos).unwrap();
        symlink(outside.path(), real.join("Albums")).unwrap();

        for target in [photos.join("Albums"), photos.join("Albums/Trip/2023")] {
            let error = create_dir_below(&photos, &target, None).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
            assert!(error.to_string().contains("is a link"), "{error}");
        }
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        // The linked root is fine.
        create_dir_below(&photos, &photos.join("2023"), None).unwrap();
        assert!(real.join("2023").is_dir());
    }

    #[test]
    fn nothing_is_created_under_a_missing_root() {
        let root = tempfile::tempdir().unwrap();
        let photos = root.path().join("photos");
        let error = create_dir_below(&photos, &photos.join("Trip"), None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!photos.exists(), "the missing root is not created");
    }

    /// A folder removed and created again in a long watch run is synced
    /// again, though the cache knows its path.
    #[test]
    fn a_folder_created_again_is_synced_again() {
        let root = tempfile::tempdir().unwrap();
        let trip = root.path().join("Trip");
        let known = std::sync::Mutex::default();
        let mut synced = Vec::new();
        create_dir_below_with(root.path(), &trip, &known, &mut recording(&mut synced)).unwrap();
        std::fs::remove_dir(&trip).unwrap();
        create_dir_below_with(root.path(), &trip, &known, &mut recording(&mut synced)).unwrap();
        assert_eq!(synced, [trip.clone(), trip]);
    }

    /// A folder's filesystem id is the one its folders share: the device
    /// on Unix, the volume serial number on Windows.
    #[test]
    fn a_folder_has_the_filesystem_id_of_its_parent() {
        let root = tempfile::tempdir().unwrap();
        let photos = root.path().join("photos");
        std::fs::create_dir(&photos).unwrap();
        let device = device_id(root.path());
        assert!(device.is_some());
        assert_eq!(device_id(&photos), device);
        assert_eq!(device_id(&root.path().join("missing")), None);
    }

    #[test]
    fn nothing_is_created_once_the_root_is_on_another_filesystem() {
        let root = tempfile::tempdir().unwrap();
        let photos = root.path().join("photos");
        std::fs::create_dir(&photos).unwrap();
        let device = device_id(&photos);
        create_dir_below(&photos, &photos.join("Trip"), device).unwrap();
        // The drive is unmounted: the empty mount point is on another one.
        set_test_device(&photos, Some(device.unwrap_or(0) + 1));
        let error = create_dir_below(&photos, &photos.join("2024"), device).unwrap_err();
        set_test_device(&photos, None);
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!photos.join("2024").exists());
    }

    #[test]
    fn a_bare_relative_name_syncs_the_current_folder() {
        fsync_parent_dir(Path::new("Cargo.toml")).unwrap();
    }

    /// `--directory photos` names a folder in the current folder.
    #[tokio::test]
    async fn a_bare_relative_new_folder_is_created_in_the_current_folder() {
        let name = format!("kei-relative-folder-test-{}", std::process::id());
        let created = create_dir_all_durable_async(Path::new(&name)).await;
        let exists = Path::new(&name).is_dir();
        let _ = std::fs::remove_dir(&name);
        created.unwrap();
        assert!(exists);
    }

    #[tokio::test]
    async fn a_new_folder_is_created_from_its_nearest_existing_parent() {
        let root = tempfile::tempdir().unwrap();
        let photos = root.path().join("nas/photos");
        create_dir_all_durable_async(&photos).await.unwrap();
        assert!(photos.is_dir());
        create_dir_all_durable_async(&photos).await.unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_longest_mount_names_a_paths_filesystem() {
        let mountinfo = "\
22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw
40 22 0:45 / /mnt/nas rw,relatime shared:2 - nfs4 server:/export rw
41 22 0:46 / /mnt/smb ro,relatime shared:3 - cifs //server/share ro
42 22 0:47 / /mnt/my\\040pool rw - fuse.mergerfs pool rw
";
        let find = |path: &str| linux_mount_in(mountinfo, Path::new(path));
        assert_eq!(find("/home/me/.config/kei"), Some(("ext4".into(), false)));
        assert_eq!(find("/mnt/nas/kei"), Some(("nfs4".into(), false)));
        assert_eq!(find("/mnt/smb"), Some(("cifs".into(), true)));
        assert_eq!(
            find("/mnt/my pool/kei"),
            Some(("fuse.mergerfs".into(), false))
        );
        assert_eq!(find("/mnt/nasty"), Some(("ext4".into(), false)));
        for (fstype, family) in [
            ("ext4", "ext"),
            ("nfs4", "nfs"),
            ("cifs", "smb"),
            ("smb3", "smb"),
            ("fuse.sshfs", "fuse"),
            ("fuse.mergerfs", "fuse"),
            ("fuseblk", "fuse"),
            ("tmpfs", "memory"),
            ("vfat", "other"),
        ] {
            assert_eq!(filesystem_family(fstype), family, "{fstype}");
        }
    }

    #[test]
    fn a_local_folder_is_not_a_network_filesystem() {
        // CI runners check the source out on local disks. The temp folder
        // may not be local: the storage matrix puts it on an NFS share.
        let canonical = std::fs::canonicalize(env!("CARGO_MANIFEST_DIR")).unwrap();
        assert_eq!(network_filesystem(&canonical), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_unc_path_is_a_network_share() {
        assert!(network_filesystem(Path::new(r"\\server\share\kei")).is_some());
        assert!(network_filesystem(Path::new(r"\\?\UNC\server\share\kei")).is_some());
        assert_eq!(network_filesystem(Path::new(r"C:\Users\me\kei")), None);
    }

    #[cfg(unix)]
    #[test]
    fn confined_path_rejects_linked_parent_without_external_write() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(outside.path().join("Trip")).unwrap();
        let linked = root.path().join("linked");
        symlink(outside.path(), &linked).unwrap();

        for destination in [linked.join("file.jpg"), linked.join("Trip/file.jpg")] {
            assert!(
                ConfinedPath::open(root.path(), &destination).is_err(),
                "{}",
                destination.display()
            );
        }
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 1);
    }

    /// Opened from a linked download folder, a copy in it is reached, and a
    /// link to a folder outside, inside the download folder, is refused.
    #[cfg(unix)]
    #[test]
    fn contract_publish_stays_below_download_folder_refuses_links_below_it() {
        use std::os::unix::fs::symlink;

        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(outside.path().join("Trip")).unwrap();
        let real = base.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let photos = base.path().join("photos");
        symlink(&real, &photos).unwrap();
        symlink(outside.path(), real.join("Albums")).unwrap();
        std::fs::write(real.join("IMG.JPG"), b"copy").unwrap();
        std::fs::write(outside.path().join("Trip/IMG.JPG"), b"outside").unwrap();
        let copy = photos.join("IMG.JPG");
        let linked = photos.join("Albums/Trip/IMG.JPG");

        let confined = ConfinedPath::open(&photos, &copy).unwrap();
        assert!(confined.open_regular().is_ok());
        assert!(ConfinedPath::open(&photos, &linked).is_err());
    }

    /// On Windows a download folder that is a junction, or that is below
    /// one, is refused: nothing in it is opened.
    #[cfg(windows)]
    #[test]
    fn contract_publish_stays_below_download_folder_a_linked_download_folder_is_refused_on_windows()
    {
        use crate::test_helpers::link_folder;

        let base = tempfile::tempdir().unwrap();
        let real = base.path().join("real");
        std::fs::create_dir_all(real.join("photos")).unwrap();
        std::fs::write(real.join("IMG.JPG"), b"copy").unwrap();
        std::fs::write(real.join("photos/IMG.JPG"), b"copy").unwrap();
        // The same folders, reached without a link, open.
        let confined = ConfinedPath::open(&real, &real.join("IMG.JPG")).unwrap();
        assert!(confined.open_regular().is_ok());

        let linked = base.path().join("linked");
        link_folder(&real, &linked);
        for photos in [linked.clone(), linked.join("photos")] {
            let copy = photos.join("IMG.JPG");
            assert!(
                ConfinedPath::open(&photos, &copy).is_err(),
                "{}",
                photos.display()
            );
        }
    }

    /// A link inside a download folder that is a real folder (a symlink, or
    /// a junction on Windows) is refused: no folder is created through it,
    /// and no copy below it is opened, while a copy in a real folder is.
    #[test]
    fn contract_publish_stays_below_download_folder_refuses_links_below_a_real_folder() {
        use crate::test_helpers::link_folder;

        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(outside.path().join("Trip")).unwrap();
        let photos = base.path().join("photos");
        std::fs::create_dir(&photos).unwrap();
        link_folder(outside.path(), &photos.join("Albums"));
        std::fs::write(photos.join("IMG.JPG"), b"copy").unwrap();
        std::fs::write(outside.path().join("Trip/IMG.JPG"), b"outside").unwrap();
        let copy = photos.join("IMG.JPG");
        let linked = photos.join("Albums/Trip/IMG.JPG");

        let confined = ConfinedPath::open(&photos, &copy).unwrap();
        assert!(confined.open_regular().is_ok());
        assert!(ConfinedPath::open(&photos, &linked).is_err());
        for target in [photos.join("Albums"), photos.join("Albums/Trip/2023")] {
            let error = create_dir_below(&photos, &target, None).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
            assert!(error.to_string().contains("is a link"), "{error}");
        }
        assert!(!outside.path().join("Trip/2023").exists());
        assert_eq!(
            std::fs::read(outside.path().join("Trip/IMG.JPG")).unwrap(),
            b"outside"
        );
    }

    /// A download folder that is itself a link is followed only when the
    /// root is trusted; the folders below it are still checked.
    #[cfg(unix)]
    #[test]
    fn a_trusted_root_may_be_a_link() {
        use std::os::unix::fs::symlink;

        let base = tempfile::tempdir().unwrap();
        let real = base.path().join("real");
        std::fs::create_dir_all(real.join("2023")).unwrap();
        let photos = base.path().join("photos");
        symlink(&real, &photos).unwrap();
        let destination = photos.join("2023/file.jpg");

        let confined = ConfinedPath::open(&photos, &destination).unwrap();
        let file = confined.create_new_regular().unwrap();
        confined
            .validate_identity(file_identity(&file).unwrap())
            .unwrap();
        assert!(real.join("2023/file.jpg").is_file());
    }

    /// A folder that became a link after the path was checked is refused at
    /// the next step: nothing is created, opened, moved or removed through it.
    #[test]
    fn contract_publish_stays_below_download_folder_refuses_a_folder_now_a_link() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let parent = root.path().join("parent");
        std::fs::create_dir(&parent).unwrap();
        let old = ConfinedPath::open(root.path(), &parent.join("old.jpg")).unwrap();
        let new = old.sibling(&parent.join("new.jpg")).unwrap();
        let identity = file_identity(&old.create_new_regular().unwrap()).unwrap();

        std::fs::rename(&parent, root.path().join("moved")).unwrap();
        crate::test_helpers::link_folder(outside.path(), &parent);
        std::fs::write(outside.path().join("old.jpg"), b"outside").unwrap();

        for refused in [
            old.open_regular().map(drop),
            old.open_optional_writable().map(drop),
            new.create_new_regular().map(drop),
            old.rename_no_replace_to(&new),
            old.validate_identity(identity).map(drop),
            old.validate_for_metadata(identity).map(drop),
            old.remove_regular(identity),
            old.remove_entry(),
        ] {
            let error = refused.unwrap_err().to_string();
            assert!(error.contains("is a link"), "{error}");
        }
        assert_eq!(
            std::fs::read(outside.path().join("old.jpg")).unwrap(),
            b"outside"
        );
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 1);
    }

    #[test]
    fn same_device_rename_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.tmp");
        let dst = dir.path().join("dst.json");
        std::fs::write(&src, b"hello").unwrap();

        atomic_install(&src, &dst).expect("atomic_install");

        assert!(!src.exists(), "src must be consumed by the rename");
        assert_eq!(std::fs::read(&dst).unwrap(), b"hello");
    }

    #[test]
    fn missing_src_returns_err_without_touching_dst() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("nope.tmp");
        let dst = dir.path().join("dst.json");

        assert!(atomic_install(&src, &dst).is_err());
        assert!(!dst.exists(), "dst must not be created on failure");

        std::fs::write(&dst, b"old").unwrap();
        assert!(atomic_install(&src, &dst).is_err());
        assert_eq!(std::fs::read(&dst).unwrap(), b"old");
    }

    /// The new name only outlasts a power loss once the folder is synced, so
    /// a failed folder sync is the install's failure.
    #[test]
    fn atomic_install_reports_a_failed_folder_sync() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.tmp");
        let dst = dir.path().join("dst.json");
        std::fs::write(&src, b"durable payload").unwrap();
        let _failing = fail_folder_syncs_for_tests(dir.path());

        let error = atomic_install(&src, &dst).unwrap_err();

        assert_eq!(error.to_string(), "injected folder sync failure");
    }

    /// A failed install removes `src` and leaves `dst` alone.
    #[test]
    fn a_failed_install_removes_src() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.tmp");
        let dst = dir.path().join("dst.json");
        std::fs::write(&src, b"payload").unwrap();
        // A folder that holds something cannot be renamed over.
        std::fs::create_dir(&dst).unwrap();
        std::fs::write(dst.join("kept"), b"kept").unwrap();

        assert!(atomic_install(&src, &dst).is_err());

        assert!(!src.exists(), "src must be removed on failure");
        assert!(dst.join("kept").exists());
    }
}
