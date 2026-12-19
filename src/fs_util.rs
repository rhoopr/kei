//! Shared filesystem primitives.

use std::path::{Path, PathBuf};

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FileIdentity {
    device: u64,
    inode: u64,
}

#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

impl FileIdentity {
    /// This identity as the same file would have on a volume mounted again
    /// under another device or volume number.
    #[cfg(test)]
    pub(crate) fn remounted(self) -> Self {
        #[cfg(unix)]
        {
            Self {
                device: self.device.wrapping_add(1),
                inode: self.inode,
            }
        }
        #[cfg(windows)]
        {
            match self {
                Self::Extended { volume, index } => Self::Extended {
                    volume: volume.wrapping_add(1),
                    index,
                },
                Self::Legacy { volume, index } => Self::Legacy {
                    volume: volume.wrapping_add(1),
                    index,
                },
            }
        }
    }

    /// The same file number on a volume that may have been mounted again:
    /// the inode, or the Windows file index, without the device or volume
    /// number, which can change when a network or removable volume (NFS,
    /// SMB, FUSE, USB) is mounted again. Callers must still check the bytes.
    pub(crate) fn same_file_number(self, other: Self) -> bool {
        #[cfg(unix)]
        {
            self.inode == other.inode
        }
        #[cfg(windows)]
        {
            match (self, other) {
                (Self::Extended { index: left, .. }, Self::Extended { index: right, .. }) => {
                    left == right
                }
                (Self::Legacy { index: left, .. }, Self::Legacy { index: right, .. }) => {
                    left == right
                }
                _ => false,
            }
        }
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

#[cfg(unix)]
fn openat_owned(
    directory: std::os::fd::RawFd,
    name: &std::ffi::CStr,
    flags: libc::c_int,
    mode: libc::mode_t,
) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;

    // SAFETY: the directory descriptor and name remain live for the call. A
    // successful descriptor is newly owned.
    let raw = unsafe { libc::openat(directory, name.as_ptr(), flags, libc::c_uint::from(mode)) };
    if raw < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        // SAFETY: `raw` is a newly owned descriptor returned by openat.
        Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(raw) })
    }
}

#[cfg(unix)]
fn open_unix_root(path: &Path, root: ConfinedRoot) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::unix::fs::OpenOptionsExt;

    let flags = match root {
        ConfinedRoot::Exact => libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        ConfinedRoot::Trusted => libc::O_DIRECTORY | libc::O_CLOEXEC,
    };
    Ok(std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)?
        .into())
}

/// How a [`ConfinedPath`] treats its root. Every folder between the root
/// and the file must be a real folder, never a link, either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfinedRoot {
    /// The root itself must not be a link.
    Exact,
    /// The root may be a link, as a configured download folder may be. On
    /// Windows the root and its ancestors are still refused when they are
    /// reparse points, as with `Exact`.
    Trusted,
}

#[derive(Clone, Copy)]
enum ConfinedAccess {
    Read,
    Metadata,
    Append,
}

#[derive(Debug)]
pub(crate) struct ConfinedPath {
    #[cfg(unix)]
    root: PathBuf,
    #[cfg(unix)]
    root_mode: ConfinedRoot,
    path: PathBuf,
    #[cfg(unix)]
    parent_components: Vec<std::ffi::OsString>,
    #[cfg(unix)]
    parent_dir: std::os::fd::OwnedFd,
    #[cfg(unix)]
    name: std::ffi::CString,
    #[cfg(windows)]
    directory_handles: Vec<std::fs::File>,
    #[cfg(unix)]
    parent_identity: FileIdentity,
}

impl ConfinedPath {
    /// Open `path` below `root`, walking every folder between them without
    /// following links. Callers below the download folder pass it as `root`
    /// with [`ConfinedRoot::Trusted`].
    pub(crate) fn open(root: &Path, path: &Path, root_mode: ConfinedRoot) -> std::io::Result<Self> {
        let root = absolute_confined_path(root)?;
        let path = absolute_confined_path(path)?;
        let relative = path.strip_prefix(&root).map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} is outside {}: {error}", path.display(), root.display()),
            )
        })?;
        let mut components = relative
            .components()
            .map(|component| match component {
                std::path::Component::Normal(value) => Ok(value.to_os_string()),
                _ => Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{} is not a confined descendant", path.display()),
                )),
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        let name = components.pop().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} does not name a file beneath the root", path.display()),
            )
        })?;
        Self::open_platform(root, path, components, name, root_mode)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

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
        let name = path
            .file_name()
            .map(std::ffi::OsStr::to_os_string)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{} does not name a file", path.display()),
                )
            })?;
        #[cfg(windows)]
        let _ = &name;
        Ok(Self {
            #[cfg(unix)]
            root: self.root.clone(),
            #[cfg(unix)]
            root_mode: self.root_mode,
            path,
            #[cfg(unix)]
            parent_components: self.parent_components.clone(),
            #[cfg(unix)]
            parent_dir: self.parent_dir.try_clone()?,
            #[cfg(unix)]
            name: confined_cstring(&name)?,
            #[cfg(windows)]
            directory_handles: self
                .directory_handles
                .iter()
                .map(std::fs::File::try_clone)
                .collect::<std::io::Result<Vec<_>>>()?,
            #[cfg(unix)]
            parent_identity: self.parent_identity,
        })
    }

    pub(crate) fn open_regular(&self) -> std::io::Result<std::fs::File> {
        self.validate_namespace()?;
        self.open_regular_with_access(ConfinedAccess::Read)
    }

    // XMP sidecar reconciliation reads an optional entry.
    #[cfg(feature = "xmp")]
    pub(crate) fn open_optional_regular(&self) -> std::io::Result<Option<std::fs::File>> {
        // A missing namespace is not a missing leaf in the retained parent.
        self.validate_namespace()?;
        match self.open_regular_with_access(ConfinedAccess::Read) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Open an existing regular file for append without following a leaf link.
    /// The returned handle, not another pathname open, must supply the resume offset.
    pub(crate) fn open_optional_append(&self) -> std::io::Result<Option<std::fs::File>> {
        self.validate_namespace()?;
        match self.open_regular_with_access(ConfinedAccess::Append) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `path` in its own folder. On Unix that folder is opened once,
    /// following a link at the folder itself as a path would, and every
    /// later call works through the open folder, so the folder is never
    /// looked up by path again. Windows keeps the path.
    pub(crate) fn in_folder(path: &Path) -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            let path = absolute_confined_path(path)?;
            let folder = path.parent().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{} does not name a file", path.display()),
                )
            })?;
            Self::open(folder, &path, ConfinedRoot::Trusted)
        }
        #[cfg(windows)]
        {
            Ok(Self {
                path: absolute_confined_path(path)?,
                directory_handles: Vec::new(),
            })
        }
    }

    /// Another handle to the same entry, sharing nothing that one of them
    /// can close.
    pub(crate) fn try_clone(&self) -> std::io::Result<Self> {
        self.sibling(&self.path)
    }

    /// Create a new regular file at this path, read and write. On Unix it
    /// is created in the open folder with `O_EXCL | O_NOFOLLOW`, so any
    /// entry already there, a link included, is an error and is never
    /// opened.
    pub(crate) fn create_new_regular(&self) -> std::io::Result<std::fs::File> {
        self.validate_namespace()?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;

            Ok(std::fs::File::from(openat_owned(
                self.parent_dir.as_raw_fd(),
                &self.name,
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o666,
            )?))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&self.path)?;
            ensure_windows_regular(&file, &self.path)?;
            Ok(file)
        }
    }

    /// Remove whatever entry has this name, without following it. On Unix
    /// the name is unlinked in the open folder, once the folder is checked
    /// to still be at its path. Prefer [`Self::remove_regular`] when the
    /// file's identity is known.
    pub(crate) fn remove_entry(&self) -> std::io::Result<()> {
        self.validate_namespace()?;
        self.unlink()
    }

    fn unlink(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;

            // SAFETY: the retained parent descriptor and NUL-terminated name
            // remain live for the call; unlinkat removes the leaf entry
            // without following it.
            let result =
                unsafe { libc::unlinkat(self.parent_dir.as_raw_fd(), self.name.as_ptr(), 0) };
            if result != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            std::fs::remove_file(&self.path)
        }
    }

    /// Write the folder's latest change to disk: on Unix the open folder is
    /// synced, not one looked up by path. A no-op on Windows, as with
    /// [`fsync_parent_dir`].
    pub(crate) fn sync_folder(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::fs::File::from(self.parent_dir.try_clone()?).sync_all()
        }
        #[cfg(windows)]
        {
            Ok(())
        }
    }

    /// Move this entry to `to` without replacing anything there: an
    /// existing `to` is `AlreadyExists`. On Unix both names are taken in
    /// their open folders (`renameat2` with `RENAME_NOREPLACE` on Linux,
    /// `renameatx_np` with `RENAME_EXCL` on macOS). A filesystem without
    /// that flag gives an error [`is_flagged_rename_unsupported`] accepts,
    /// as does every other Unix. Windows uses `MoveFileExW` on the paths.
    pub(crate) fn rename_no_replace_to(&self, to: &Self) -> std::io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            self.rename_flagged(to, libc::RENAME_NOREPLACE)
        }
        #[cfg(target_os = "macos")]
        {
            self.rename_flagged(to, libc::RENAME_EXCL)
        }
        #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
        {
            let _ = to;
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

    /// Swap this entry and `other` in one step, through their open folders
    /// (`renameat2` with `RENAME_EXCHANGE` on Linux, `renameatx_np` with
    /// `RENAME_SWAP` on macOS).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn exchange_with(&self, other: &Self) -> std::io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            self.rename_flagged(other, libc::RENAME_EXCHANGE)
        }
        #[cfg(target_os = "macos")]
        {
            self.rename_flagged(other, libc::RENAME_SWAP)
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn rename_flagged(&self, to: &Self, flags: libc::c_uint) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;

        self.validate_namespace()?;
        to.validate_namespace()?;
        #[cfg(target_os = "linux")]
        // SAFETY: both retained directory descriptors and NUL-terminated
        // names remain live for the call, and callers pass one documented
        // renameat2 flag. Names are resolved in those directories, so no
        // folder is looked up by path, and the kernel keeps no Rust
        // references after the call.
        let failed = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                self.parent_dir.as_raw_fd(),
                self.name.as_ptr(),
                to.parent_dir.as_raw_fd(),
                to.name.as_ptr(),
                flags,
            )
        } != 0;
        #[cfg(target_os = "macos")]
        // SAFETY: as for renameat2 above: live descriptors and C strings,
        // and one documented flag (RENAME_EXCL or RENAME_SWAP).
        let failed = unsafe {
            libc::renameatx_np(
                self.parent_dir.as_raw_fd(),
                self.name.as_ptr(),
                to.parent_dir.as_raw_fd(),
                to.name.as_ptr(),
                flags,
            )
        } != 0;
        if failed {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Give this file a second name, `to`, refusing an existing `to`:
    /// `linkat` in the open folders without following a link at this name.
    #[cfg(unix)]
    pub(crate) fn hard_link_to(&self, to: &Self) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;

        self.validate_namespace()?;
        to.validate_namespace()?;
        // SAFETY: both retained directory descriptors and NUL-terminated
        // names remain live for the call. Flags 0 links the entry itself,
        // never a link's target.
        let result = unsafe {
            libc::linkat(
                self.parent_dir.as_raw_fd(),
                self.name.as_ptr(),
                to.parent_dir.as_raw_fd(),
                to.name.as_ptr(),
                0,
            )
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn validate_identity(
        &self,
        expected: FileIdentity,
    ) -> std::io::Result<std::fs::File> {
        self.validate_namespace()?;
        let file = self.open_regular_with_access(ConfinedAccess::Read)?;
        if file_identity(&file)? != expected {
            return Err(confined_identity_changed_error(&self.path));
        }
        Ok(file)
    }

    /// Retain identity without data access, which would block ReplaceFileW's
    /// exclusive open of a replacement file. The returned handle cannot read bytes.
    #[cfg(windows)]
    pub(crate) fn pin_identity(&self, expected: FileIdentity) -> std::io::Result<std::fs::File> {
        self.validate_namespace()?;
        let file = open_windows_entry_attributes(&self.path)?;
        ensure_windows_regular(&file, &self.path)?;
        if file_identity(&file)? != expected {
            return Err(confined_identity_changed_error(&self.path));
        }
        Ok(file)
    }

    pub(crate) fn validate_for_metadata(
        &self,
        expected: FileIdentity,
    ) -> std::io::Result<std::fs::File> {
        self.validate_namespace()?;
        let file = self.open_regular_with_access(ConfinedAccess::Metadata)?;
        if file_identity(&file)? != expected {
            return Err(confined_identity_changed_error(&self.path));
        }
        Ok(file)
    }

    /// Remove the entry at this path while it is still the regular file
    /// `expected`. On Unix the name is unlinked through the retained parent
    /// directory, which is first checked to still be at its path, so a
    /// swapped parent or a replaced leaf link is never followed. Windows
    /// checks the identity again immediately before the removal.
    pub(crate) fn remove_regular(&self, expected: FileIdentity) -> std::io::Result<()> {
        drop(self.validate_identity(expected)?);
        self.unlink()
    }

    fn open_regular_with_access(&self, access: ConfinedAccess) -> std::io::Result<std::fs::File> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;

            let access_flags = match access {
                ConfinedAccess::Append => libc::O_RDWR | libc::O_APPEND,
                ConfinedAccess::Read | ConfinedAccess::Metadata => libc::O_RDONLY,
            };
            let flags = access_flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
            let file = std::fs::File::from(
                openat_owned(self.parent_dir.as_raw_fd(), &self.name, flags, 0).map_err(
                    |error| {
                        if error.raw_os_error() == Some(libc::ELOOP) {
                            non_regular_error(&self.path)
                        } else {
                            error
                        }
                    },
                )?,
            );
            if !file.metadata()?.file_type().is_file() {
                return Err(non_regular_error(&self.path));
            }
            Ok(file)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_APPEND_DATA, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
                FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
                FILE_WRITE_ATTRIBUTES,
            };

            let probe = open_windows_entry_attributes(&self.path)?;
            ensure_windows_regular(&probe, &self.path)?;
            drop(probe);
            let file = std::fs::OpenOptions::new()
                .access_mode(match access {
                    ConfinedAccess::Read => FILE_GENERIC_READ | FILE_READ_ATTRIBUTES,
                    ConfinedAccess::Metadata => FILE_GENERIC_READ | FILE_WRITE_ATTRIBUTES,
                    ConfinedAccess::Append => FILE_GENERIC_READ | FILE_APPEND_DATA,
                })
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&self.path)?;
            ensure_windows_regular(&file, &self.path)?;
            Ok(file)
        }
    }

    fn validate_namespace(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;

            let mut current = open_unix_root(&self.root, self.root_mode)?;
            for component in &self.parent_components {
                let component = confined_cstring(component)?;
                current = openat_owned(
                    current.as_raw_fd(),
                    &component,
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    0,
                )?;
            }
            let current_file = std::fs::File::from(current.try_clone()?);
            if file_identity(&current_file)? != self.parent_identity {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("{} changed identity", self.path.display()),
                ));
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            Ok(())
        }
    }

    #[cfg(unix)]
    fn open_platform(
        root: PathBuf,
        path: PathBuf,
        parent_components: Vec<std::ffi::OsString>,
        name: std::ffi::OsString,
        root_mode: ConfinedRoot,
    ) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;

        let mut parent_dir = open_unix_root(&root, root_mode)?;
        for component in &parent_components {
            let component = confined_cstring(component)?;
            parent_dir = openat_owned(
                parent_dir.as_raw_fd(),
                &component,
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0,
            )?;
        }
        let parent_file = std::fs::File::from(parent_dir.try_clone()?);
        let parent_identity = file_identity(&parent_file)?;
        Ok(Self {
            root,
            root_mode,
            path,
            parent_components,
            parent_dir,
            name: confined_cstring(&name)?,
            parent_identity,
        })
    }

    #[cfg(windows)]
    fn open_platform(
        root: PathBuf,
        path: PathBuf,
        parent_components: Vec<std::ffi::OsString>,
        _name: std::ffi::OsString,
        _root_mode: ConfinedRoot,
    ) -> std::io::Result<Self> {
        let mut directory_handles = open_windows_directory_chain(&root)?;
        let mut parent_path = root.clone();
        for component in &parent_components {
            parent_path.push(component);
            directory_handles.push(open_windows_directory(&parent_path)?);
        }
        Ok(Self {
            path,
            directory_handles,
        })
    }
}

fn confined_identity_changed_error(path: &Path) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("{} changed identity", path.display()),
    )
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

#[cfg(unix)]
fn confined_cstring(value: &std::ffi::OsStr) -> std::io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;

    std::ffi::CString::new(value.as_bytes())
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))
}

#[cfg(windows)]
pub(crate) fn open_windows_directory(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    };

    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let attributes = windows_file_attributes(&file)?;
    if attributes & FILE_ATTRIBUTE_DIRECTORY == 0 || attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            format!("{} is not a non-reparse directory", path.display()),
        ));
    }
    Ok(file)
}

#[cfg(windows)]
fn open_windows_directory_chain(path: &Path) -> std::io::Result<Vec<std::fs::File>> {
    let path = absolute_lexical(path)?;
    let mut current = PathBuf::new();
    let mut handles = Vec::new();
    for component in path.components() {
        current.push(component.as_os_str());
        if matches!(
            component,
            std::path::Component::Prefix(_) | std::path::Component::RootDir
        ) {
            continue;
        }
        handles.push(open_windows_directory(&current)?);
    }
    if handles.is_empty() {
        handles.push(open_windows_directory(&path)?);
    }
    Ok(handles)
}

#[cfg(windows)]
fn open_windows_entry_attributes(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[cfg(windows)]
fn windows_file_information(
    file: &std::fs::File,
) -> std::io::Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;

    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: the handle is live and `info` points to writable storage of the
    // exact structure initialized by GetFileInformationByHandle.
    let result =
        unsafe { GetFileInformationByHandle(file.as_raw_handle() as isize, info.as_mut_ptr()) };
    if result == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the successful call initialized the complete structure.
    Ok(unsafe { info.assume_init() })
}

#[cfg(windows)]
fn windows_file_attributes(file: &std::fs::File) -> std::io::Result<u32> {
    Ok(windows_file_information(file)?.dwFileAttributes)
}

#[cfg(windows)]
fn ensure_windows_regular(file: &std::fs::File, path: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    };

    let attributes = windows_file_attributes(file)?;
    if attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        || !file.metadata()?.file_type().is_file()
    {
        return Err(non_regular_error(path));
    }
    Ok(())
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
/// session-file deletion, EXDEV unwind) where a previous `let _ =` was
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

/// Open `path` to read its bytes, refusing anything but a regular file. On
/// Unix the open does not wait: a named pipe or device swapped in at the
/// path would otherwise block the open, or the read, until another process
/// writes to it. A link at `path` is followed, as `File::open` does.
pub(crate) fn open_regular_for_reading(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = options.open(path)?;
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

/// Whether `name` is one [`unique_temp_name`] gives for `prefix` and
/// `suffix`: `<prefix><pid>-<nanos>-<n><suffix>`, each part decimal digits.
pub(crate) fn is_unique_temp_name(name: &str, prefix: &str, suffix: &str) -> bool {
    let Some(id) = name
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix(suffix))
    else {
        return false;
    };
    let mut parts = 0;
    for part in id.split('-') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        parts += 1;
    }
    parts == 3
}

/// Remove temporary files in `dir` that a process killed before removing
/// them left behind: regular files named by [`unique_temp_name`] for
/// `prefix` and `suffix`, last changed more than `older_than` ago. A recent
/// one may be another process's file in use, so it stays. A link, a folder
/// or any other name is never touched. A file that cannot be removed is
/// logged at DEBUG and tried again on the next call.
pub(crate) fn remove_stale_temps(
    dir: &Path,
    prefix: &str,
    suffix: &str,
    older_than: std::time::Duration,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name
            .to_str()
            .is_some_and(|name| is_unique_temp_name(name, prefix, suffix))
        {
            continue;
        }
        let path = entry.path();
        // symlink_metadata: a link is judged as itself, so it is kept.
        let stale = std::fs::symlink_metadata(&path).is_ok_and(|meta| {
            meta.is_file()
                && meta
                    .modified()
                    .ok()
                    .and_then(|modified| modified.elapsed().ok())
                    .is_some_and(|age| age > older_than)
        });
        if stale && let Err(error) = std::fs::remove_file(&path) {
            // Tried again on every call, so a warning would repeat.
            tracing::debug!(path = %path.display(), %error, "Could not remove a stale temporary file");
        }
    }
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
    create_dir_below_with(
        root,
        path,
        durable_folders(),
        &mut |folder, parent| match parent {
            Some(parent) => parent.sync_all(),
            None => fsync_parent_dir(folder),
        },
    )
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

/// `sync_parent` is given each folder to sync into its parent and, on Unix,
/// that parent opened.
fn create_dir_below_with(
    root: &Path,
    path: &Path,
    synced: &std::sync::Mutex<std::collections::HashSet<PathBuf>>,
    sync_parent: &mut impl FnMut(&Path, Option<&std::fs::File>) -> std::io::Result<()>,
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
    // On Unix each folder is created and opened in its parent's open
    // handle, so no folder is looked up by path after it was checked.
    #[cfg(unix)]
    let mut parent = std::fs::File::from(open_unix_root(root, ConfinedRoot::Trusted)?);
    let mut folder = root.to_path_buf();
    for part in relative.components() {
        folder.push(part);
        #[cfg(unix)]
        let (created, opened) = {
            let std::path::Component::Normal(name) = part else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "{} is not a plain folder below {}",
                        path.display(),
                        root.display()
                    ),
                ));
            };
            create_dir_in(&parent, &folder, &confined_cstring(name)?)?
        };
        #[cfg(not(unix))]
        let created = {
            let created = match std::fs::create_dir(&folder) {
                Ok(()) => true,
                // It existed, or another download created it a moment ago.
                Err(_) if folder.is_dir() => false,
                Err(error) => return Err(error),
            };
            // CONTRACT: PUBLISH_STAYS_BELOW_DOWNLOAD_FOLDER
            // A link below the root is never followed, so no folder or copy
            // lands outside it. Publication checks the folders again.
            if std::fs::symlink_metadata(&folder)?.file_type().is_symlink() {
                return Err(linked_folder_error(&folder));
            }
            created
        };
        // A folder made here is always synced, even one the cache knows
        // from before it was removed.
        if created || !known(&folder) {
            #[cfg(unix)]
            sync_parent(&folder, Some(&parent))?;
            #[cfg(not(unix))]
            sync_parent(&folder, None)?;
            synced
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(folder.clone());
        }
        #[cfg(unix)]
        {
            parent = opened;
        }
    }
    Ok(())
}

/// Create the folder `name` in the open folder `parent` if it is missing,
/// then open it without following a link. Returns whether it was created,
/// and the open folder. `folder` is its path, for messages.
#[cfg(unix)]
fn create_dir_in(
    parent: &std::fs::File,
    folder: &Path,
    name: &std::ffi::CStr,
) -> std::io::Result<(bool, std::fs::File)> {
    use std::os::fd::AsRawFd;

    // SAFETY: the parent descriptor and NUL-terminated name remain live for
    // the call. mkdirat creates the entry in that directory without
    // following a link at the name.
    let made = unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o777) } == 0;
    // It existed, or another download created it a moment ago. Some
    // filesystems, such as a read-only mount or a share, refuse to create
    // a folder that already exists with an error other than `EEXIST`, so
    // what is there, the open below decides, and the creation error is
    // returned only when nothing usable is there.
    let (created, mkdir_error) = if made {
        (true, None)
    } else {
        let error = std::io::Error::last_os_error();
        let refused = (error.kind() != std::io::ErrorKind::AlreadyExists).then_some(error);
        (false, refused)
    };
    // CONTRACT: PUBLISH_STAYS_BELOW_DOWNLOAD_FOLDER
    // A link below the root is never followed, so no folder or copy lands
    // outside it. Publication checks the folders again.
    match openat_owned(
        parent.as_raw_fd(),
        name,
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        0,
    ) {
        Ok(opened) => Ok((created, std::fs::File::from(opened))),
        Err(_) if std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_symlink()) => {
            Err(linked_folder_error(folder))
        }
        Err(error) => Err(mkdir_error.unwrap_or(error)),
    }
}

fn linked_folder_error(folder: &Path) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        linked_folder_message(folder, "create folders or save copies"),
    )
}

fn linked_folder_message(folder: &Path, doing: &str) -> String {
    format!(
        "{} is a link; kei does not {doing} through links inside the download folder",
        folder.display()
    )
}

/// `error` from opening `path` below the download folder `root`, naming
/// the folder between them that is a link when one is; the error from the
/// open alone (`ENOTDIR` or `ELOOP`, or a reparse point on Windows) does
/// not say so. `doing` says what kei does not do through it, such as
/// "save copies".
pub(crate) fn linked_folder_context(
    error: std::io::Error,
    root: &Path,
    path: &Path,
    doing: &str,
) -> std::io::Error {
    let linked = path
        .ancestors()
        .skip(1)
        .take_while(|folder| *folder != root && folder.starts_with(root))
        .find(|folder| {
            std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.file_type().is_symlink())
        });
    match linked {
        Some(folder) => std::io::Error::new(
            error.kind(),
            format!("{}: {error}", linked_folder_message(folder, doing)),
        ),
        None => error,
    }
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
    use std::io::Read;
    const LIMIT: usize = 256 * 1024;
    let mut text = String::new();
    std::fs::File::open("/proc/self/mountinfo")
        .ok()?
        .take(LIMIT as u64 + 1)
        .read_to_string(&mut text)
        .ok()?;
    // A cut-off table could name the wrong mount.
    if text.len() > LIMIT {
        return None;
    }
    linux_mount_in(&text, path)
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

/// Install `src` at `dst` atomically.
///
/// Prefers `rename` (atomic on the same device); on EXDEV, copies to a
/// sibling of `dst` on the destination device and renames that sibling
/// into place so a mid-copy crash can't expose a half-written `dst`.
///
/// `src`'s data is fsynced before the rename and `dst`'s parent directory
/// is fsynced after, so a power loss between the rename returning and the
/// kernel committing data + directory blocks can't leave `dst` pointing
/// at an uninitialised file or vanish on the next mount.
pub(crate) fn atomic_install(src: &Path, dst: &Path) -> std::io::Result<()> {
    atomic_install_with(src, dst, |s, d| std::fs::rename(s, d))
}

/// fsync `path` if it exists. Treats NotFound as a no-op so callers don't
/// have to special-case the EXDEV path (where the original src was already
/// consumed by a copy).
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
        match std::fs::File::open(path) {
            Ok(f) => f.sync_all(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Test hook: like [`atomic_install`] but accepts an injectable `rename` so
/// tests can force the EXDEV fallback without needing a real cross-device
/// setup. Only the initial `src -> dst` rename is injected; the fallback's
/// `sibling -> dst` rename is plain `std::fs::rename` (same-device, can't
/// fail with EXDEV).
fn atomic_install_with<R>(src: &Path, dst: &Path, rename: R) -> std::io::Result<()>
where
    R: FnOnce(&Path, &Path) -> std::io::Result<()>,
{
    fsync_file(src)?;
    if let Err(rename_err) = rename(src, dst) {
        let ext = dst.extension().and_then(|e| e.to_str()).unwrap_or("tmp");
        let dst_sibling = dst.with_extension(format!("{ext}.kei-xdev-tmp-{}", std::process::id()));
        if let Err(copy_err) = std::fs::copy(src, &dst_sibling) {
            let _ = std::fs::remove_file(src);
            tracing::warn!(
                src = %src.display(),
                dst = %dst.display(),
                rename_err = %rename_err,
                copy_err = %copy_err,
                "Could not move a finished file into place, even by copying it"
            );
            return Err(rename_err);
        }
        // Fsync the sibling we just copied before renaming it into place.
        fsync_file(&dst_sibling)?;
        if let Err(final_err) = std::fs::rename(&dst_sibling, dst) {
            let _ = std::fs::remove_file(&dst_sibling);
            let _ = std::fs::remove_file(src);
            return Err(final_err);
        }
        let _ = std::fs::remove_file(src);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn recording(
        synced: &mut Vec<PathBuf>,
    ) -> impl FnMut(&Path, Option<&std::fs::File>) -> std::io::Result<()> + '_ {
        |path, _parent| {
            synced.push(path.to_path_buf());
            fsync_parent_dir(path)
        }
    }

    /// The cleanup recognizes exactly the names `unique_temp_name` gives.
    #[test]
    fn unique_temp_names_are_recognized_exactly() {
        let name = unique_temp_name(Path::new("dir"), ".kei-x-", ".kei-tmp");
        let name = name.file_name().unwrap().to_str().unwrap();
        assert!(is_unique_temp_name(name, ".kei-x-", ".kei-tmp"), "{name}");
        assert!(!is_unique_temp_name(name, ".kei-y-", ".kei-tmp"));
        for name in [
            ".kei-x-.kei-tmp",
            ".kei-x-1-2.kei-tmp",
            ".kei-x-1-2-3-4.kei-tmp",
            ".kei-x-1--3.kei-tmp",
            ".kei-x-1-2-c.kei-tmp",
            ".kei-x-1-2-3.kei-tmp.old",
            "IMG_0001.JPG.kei-tmp",
        ] {
            assert!(!is_unique_temp_name(name, ".kei-x-", ".kei-tmp"), "{name}");
        }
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
        let error = create_dir_below_with(root.path(), &target, &known, &mut |_path, _parent| {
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

        for mode in [ConfinedRoot::Exact, ConfinedRoot::Trusted] {
            for destination in [linked.join("file.jpg"), linked.join("Trip/file.jpg")] {
                assert!(
                    ConfinedPath::open(root.path(), &destination, mode).is_err(),
                    "{mode:?} {}",
                    destination.display()
                );
            }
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

        let confined = ConfinedPath::open(&photos, &copy, ConfinedRoot::Trusted).unwrap();
        assert!(confined.open_regular().is_ok());
        assert!(ConfinedPath::open(&photos, &linked, ConfinedRoot::Trusted).is_err());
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
        let confined =
            ConfinedPath::open(&real, &real.join("IMG.JPG"), ConfinedRoot::Trusted).unwrap();
        assert!(confined.open_regular().is_ok());

        let linked = base.path().join("linked");
        link_folder(&real, &linked);
        for photos in [linked.clone(), linked.join("photos")] {
            let copy = photos.join("IMG.JPG");
            assert!(
                ConfinedPath::open(&photos, &copy, ConfinedRoot::Trusted).is_err(),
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

        let confined = ConfinedPath::open(&photos, &copy, ConfinedRoot::Trusted).unwrap();
        assert!(confined.open_regular().is_ok());
        assert!(ConfinedPath::open(&photos, &linked, ConfinedRoot::Trusted).is_err());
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

        assert!(ConfinedPath::open(&photos, &destination, ConfinedRoot::Exact).is_err());
        let confined = ConfinedPath::open(&photos, &destination, ConfinedRoot::Trusted).unwrap();
        let file = confined.create_new_regular().unwrap();
        confined
            .validate_identity(file_identity(&file).unwrap())
            .unwrap();
        assert!(real.join("2023/file.jpg").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn confined_path_uses_retained_parent_and_detects_replacement() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let parent = root.path().join("parent");
        let retained = root.path().join("retained");
        std::fs::create_dir(&parent).unwrap();
        let destination = parent.join("file.jpg");
        let confined = ConfinedPath::open(root.path(), &destination, ConfinedRoot::Exact).unwrap();

        std::fs::rename(&parent, &retained).unwrap();
        symlink(outside.path(), &parent).unwrap();
        assert!(confined.create_new_regular().is_err());
        assert!(!retained.join("file.jpg").exists());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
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

        for entry in std::fs::read_dir(dir.path()).unwrap().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            assert!(
                !name.contains("kei-xdev-tmp"),
                "unexpected sidecar tmp {name}"
            );
        }
    }

    #[test]
    fn missing_src_returns_err_without_touching_dst() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("nope.tmp");
        let dst = dir.path().join("dst.json");

        assert!(atomic_install(&src, &dst).is_err());
        assert!(!dst.exists(), "dst must not be created on failure");
    }

    /// Forces the rename to fail with a cross-device error, exercising the
    /// copy-to-sibling-then-rename fallback end-to-end. After the fallback,
    /// `dst` must contain the source bytes, `src` is removed, and no
    /// `.kei-xdev-tmp-*` file remains.
    #[test]
    fn exdev_fallback_installs_dst_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.tmp");
        let dst = dir.path().join("dst.json");
        std::fs::write(&src, b"xdev-payload").unwrap();

        let force_exdev = |_s: &Path, _d: &Path| -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::CrossesDevices,
                "simulated EXDEV",
            ))
        };

        atomic_install_with(&src, &dst, force_exdev).expect("EXDEV fallback should succeed");

        assert!(
            !src.exists(),
            "src must be removed after successful fallback"
        );
        assert_eq!(std::fs::read(&dst).unwrap(), b"xdev-payload");

        for entry in std::fs::read_dir(dir.path()).unwrap().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            assert!(
                !name.contains("kei-xdev-tmp"),
                "EXDEV fallback must clean up its sibling tmp: {name}"
            );
        }
    }

    /// `fsync_parent_dir` returns `Ok(())` for an
    /// extant directory on every supported platform. On Unix it actually
    /// opens and fsyncs the parent; on Windows it's a documented no-op. The
    /// test pins both platforms to "doesn't error" so a future regression
    /// that drops the cfg gate or changes the open mode surfaces here.
    #[test]
    fn fsync_parent_dir_succeeds_for_extant_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("anchor.txt");
        std::fs::write(&file, b"x").unwrap();
        fsync_parent_dir(&file).expect("fsync_parent_dir should succeed");
    }

    /// `fsync_parent_dir` on Unix surfaces a NotFound when the parent itself
    /// is missing; on other platforms it's a no-op and returns Ok. Pinning
    /// the Unix branch makes accidental swallowing of the error visible.
    #[cfg(unix)]
    #[test]
    fn fsync_parent_dir_unix_errors_when_parent_missing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nope/sub/file.txt");
        let err = fsync_parent_dir(&file).expect_err("missing parent should error on unix");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    /// Happy-path coverage: a same-device install of a freshly written
    /// src succeeds end-to-end with the new fsync calls in the chain.
    /// Regression guard if a future refactor drops the fsync of src or the
    /// parent fsync and breaks the call (e.g. by accidentally borrowing a
    /// closed File past sync_all).
    #[test]
    fn atomic_install_round_trip_fsyncs_without_error() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.tmp");
        let dst = dir.path().join("dst.json");
        let payload = b"durable payload";
        std::fs::write(&src, payload).unwrap();

        atomic_install(&src, &dst).expect("atomic_install with fsync should succeed");

        assert!(!src.exists());
        assert_eq!(std::fs::read(&dst).unwrap(), payload);
    }

    /// If the initial rename fails and the cross-device copy also fails
    /// (e.g. dst parent is read-only), `src` is removed and the original
    /// rename error is returned; `dst` is never created.
    #[test]
    fn exdev_fallback_with_copy_failure_surfaces_rename_err() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.tmp");
        let nonexistent_parent = dir.path().join("no_such_dir");
        let dst = nonexistent_parent.join("dst.json");
        std::fs::write(&src, b"payload").unwrap();

        let force_exdev = |_s: &Path, _d: &Path| -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::CrossesDevices,
                "simulated EXDEV",
            ))
        };

        let err = atomic_install_with(&src, &dst, force_exdev).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::CrossesDevices);
        assert!(!dst.exists(), "dst must not be created when fallback fails");
        assert!(
            !src.exists(),
            "src must be cleaned up even when fallback fails"
        );
    }
}
