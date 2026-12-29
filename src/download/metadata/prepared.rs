//! Exclusive embedded temporary files and stable-input publication.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Numbers for temporary file names. They start at the current time in
/// milliseconds, not 0: kei often has the same process id after a restart,
/// as in Docker, and a name an earlier run recorded must not be given to
/// another photo's file, because kei removes the file by that name.
static EMBED_TEMP_SEQUENCE: std::sync::LazyLock<std::sync::atomic::AtomicU64> =
    std::sync::LazyLock::new(|| {
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0));
        std::sync::atomic::AtomicU64::new(started)
    });

/// Publish a prepared file over `final_path` by their paths, for tests.
#[cfg(test)]
pub(super) fn publish_prepared_embed(
    temp_path: &Path,
    final_path: &Path,
    expected: crate::download::file::ExistingFileFingerprint,
    expected_replacement: crate::download::file::ExistingFileFingerprint,
) -> anyhow::Result<()> {
    crate::download::file::publish_file_if_unchanged_blocking(
        temp_path,
        final_path,
        expected,
        expected_replacement,
    )
}

/// Give a prepared file the source's file date and permissions, then save
/// it to disk. Every writer finishes this way, so the update keeps the
/// media's mode, such as `0600`.
pub(super) fn finish_prepared_file(
    temp: &std::fs::File,
    source: &Path,
    permissions: std::fs::Permissions,
) -> Result<()> {
    keep_source_mtime(temp, source);
    temp.set_permissions(permissions).with_context(|| {
        format!(
            "Could not copy the permissions of {} to its updated copy",
            source.display()
        )
    })?;
    temp.sync_all().with_context(|| {
        format!(
            "Could not save the updated copy of {} to disk",
            source.display()
        )
    })
}

/// A metadata rewrite keeps the media's file date. Like the download mtime,
/// failure only warns so it cannot block publication.
fn keep_source_mtime(temp: &std::fs::File, source: &Path) {
    if let Err(error) = std::fs::metadata(source)
        .and_then(|metadata| metadata.modified())
        .and_then(|modified| temp.set_modified(modified))
    {
        tracing::warn!(target: "kei::download::metadata",
            path = %source.display(),
            %error,
            "Could not keep the file's modified date while updating its metadata; the file may show the update time instead"
        );
    }
}

pub(super) fn fingerprint_bytes(
    bytes: &[u8],
) -> Result<crate::download::file::ExistingFileFingerprint> {
    use sha2::{Digest, Sha256};

    Ok(crate::download::file::ExistingFileFingerprint {
        size: u64::try_from(bytes.len()).context("Metadata source is too large to fingerprint")?,
        sha256: Sha256::digest(bytes).into(),
    })
}

/// How every embedded rewrite's temporary file name starts. No leading dot:
/// Samba stores files created under a dot name as hidden, and the flag stays
/// when the rewrite takes the photo's name (#1403).
pub(super) const EMBED_TEMP_PREFIX: &str = "kei-metadata-";

/// The prefix v0.30 and earlier used. Receipts they recorded still name it.
const DOT_EMBED_TEMP_PREFIX: &str = ".kei-metadata-";

/// Whether `name` is one kei gives, or gave, an embedded rewrite's temporary
/// file.
pub(crate) fn is_embed_temp_name(name: &str) -> bool {
    [EMBED_TEMP_PREFIX, DOT_EMBED_TEMP_PREFIX]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

fn embed_temp_path(path: &Path, temp_suffix: &str, sequence: u64) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    parent.join(format!(
        "{EMBED_TEMP_PREFIX}{}-{sequence}{temp_suffix}",
        std::process::id()
    ))
}

/// Where an embedded rewrite's temporary file is created.
#[derive(Debug, Clone, Copy)]
pub(in crate::download) enum EmbedTemp<'a> {
    /// The next free `kei-metadata-<pid>-<n><suffix>` beside the media.
    #[cfg(test)]
    Unique(&'a str),
    /// Exactly this path beside the media, from [`free_embed_temp_path`]. The
    /// metadata pass records it before the file is created, and takes it
    /// below the download folder, so the file is never created through a
    /// linked folder.
    Reserved(&'a crate::fs_util::ConfinedPath),
}

#[cfg(test)]
impl<'a> From<&'a str> for EmbedTemp<'a> {
    fn from(suffix: &'a str) -> Self {
        Self::Unique(suffix)
    }
}

/// A temporary-file path beside `path` that nothing is at now, for
/// [`EmbedTemp::Reserved`].
pub(in crate::download) fn free_embed_temp_path(path: &Path, temp_suffix: &str) -> Result<PathBuf> {
    loop {
        let candidate = embed_temp_path(
            path,
            temp_suffix,
            EMBED_TEMP_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        );
        match std::fs::symlink_metadata(&candidate) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Ok(_) => {}
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "Could not check for a free temporary file name beside {}",
                        path.display()
                    )
                });
            }
        }
    }
}

/// Create the temporary file `temp` names beside `path`, never opening an
/// existing entry.
pub(super) fn create_embed_temp(
    path: &Path,
    temp: EmbedTemp<'_>,
) -> Result<(std::fs::File, PathBuf)> {
    match temp {
        #[cfg(test)]
        EmbedTemp::Unique(temp_suffix) => {
            let candidate = free_embed_temp_path(path, temp_suffix)?;
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&candidate)?;
            Ok((file, candidate))
        }
        EmbedTemp::Reserved(reserved) => {
            // The reserved path is absolute; a relative download folder
            // leaves `path` relative, so compare both resolved.
            let media = crate::fs_util::absolute_lexical(path)
                .with_context(|| format!("Could not resolve {}", path.display()))?;
            anyhow::ensure!(
                reserved.path().parent() == media.parent(),
                "Temporary embedded metadata file {} is not beside {}",
                reserved.path().display(),
                path.display()
            );
            // CONTRACT: PUBLISH_STAYS_BELOW_DOWNLOAD_FOLDER
            // Created only while no folder on the way is a link.
            let file = reserved.create_new_regular().with_context(|| {
                format!(
                    "Could not create a temporary file beside {} to update its metadata",
                    path.display()
                )
            })?;
            Ok((file, reserved.path().to_path_buf()))
        }
    }
}

/// Remove the tmp file on drop unless disarmed. Protects metadata temp files
/// against panics or writer failures; no orphan sweep matches this suffix.
#[derive(Debug)]
pub(super) struct TmpGuard {
    path: PathBuf,
    armed: bool,
}

impl TmpGuard {
    pub(super) fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            armed: true,
        }
    }

    pub(super) fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for TmpGuard {
    fn drop(&mut self) {
        if self.armed {
            crate::fs_util::log_remove(&self.path);
        }
    }
}

pub(in crate::download) struct PreparedMetadataFile {
    pub(in crate::download) embedded_fields: Box<crate::photo_metadata::EmbeddedMetadataFields>,
    pub(super) guard: TmpGuard,
    pub(super) expected_input: crate::download::file::ExistingFileFingerprint,
    pub(super) expected_output: crate::download::file::ExistingFileFingerprint,
    /// The temporary file's identity, read from the writer's own handle to
    /// the file whose bytes `expected_output` names; `None` where the
    /// filesystem gives none.
    pub(super) temp_identity: Option<crate::fs_util::FileIdentity>,
}

/// The identity of the file `file` is open on, or `None` where the
/// filesystem gives none. A handle kei holds always names the file it
/// created or wrote, so this never reads a path again.
pub(super) fn handle_identity(file: &std::fs::File) -> Option<crate::fs_util::FileIdentity> {
    match crate::fs_util::file_identity(file) {
        Ok(identity) => Some(identity),
        Err(error) => {
            tracing::debug!(target: "kei::download::metadata", %error, "No file identity for a temporary metadata file");
            None
        }
    }
}

impl PreparedMetadataFile {
    pub(in crate::download) fn output_fingerprint(
        &self,
    ) -> crate::download::file::ExistingFileFingerprint {
        self.expected_output
    }

    /// Give up the prepared file without removing it by its path, which
    /// may no longer lead where it did. The receipt the metadata pass
    /// recorded for it lets a later visit remove it safely.
    pub(in crate::download) fn keep_temp(self) {
        self.guard.disarm();
    }

    /// The temporary file's identity, from the handle the writer wrote or
    /// last opened it through.
    pub(in crate::download) fn temp_identity(&self) -> Option<crate::fs_util::FileIdentity> {
        self.temp_identity
    }

    /// Install over `final_path` by its path, for tests; production
    /// publishes [`Self::publish_through`] the reserved entry.
    #[cfg(test)]
    pub(in crate::download) fn publish(
        self,
        final_path: &Path,
    ) -> Result<crate::download::file::ExistingFileFingerprint> {
        self.publish_with(final_path, publish_prepared_embed)
    }

    /// Install over `final_path` from `temp`, the entry the prepared file was
    /// created at ([`EmbedTemp::Reserved`]). The copy is beside it, so
    /// publication checks both against the download folder.
    pub(in crate::download) fn publish_through(
        self,
        temp: &crate::fs_util::ConfinedPath,
        final_path: &Path,
    ) -> Result<crate::download::file::ExistingFileFingerprint> {
        self.publish_with(final_path, |temp_path, target, input, output| {
            anyhow::ensure!(
                temp.path() == temp_path,
                "The metadata update for {} was not prepared at {}",
                target.display(),
                temp.path().display()
            );
            // CONTRACT: METADATA_EMBED_REWRITE_REQUIRES_STABLE_INPUT
            crate::download::file::publish_entry_if_unchanged_blocking(temp, target, input, output)
        })
    }

    pub(super) fn publish_with(
        self,
        final_path: &Path,
        install: impl FnOnce(
            &Path,
            &Path,
            crate::download::file::ExistingFileFingerprint,
            crate::download::file::ExistingFileFingerprint,
        ) -> anyhow::Result<()>,
    ) -> Result<crate::download::file::ExistingFileFingerprint> {
        let Self {
            guard,
            expected_input,
            expected_output,
            embedded_fields: _,
            temp_identity: _,
        } = self;
        let temp_path = guard.path.clone();
        if let Err(error) = install(&temp_path, final_path, expected_input, expected_output) {
            let disposition = crate::download::file::classify_conditional_publish_error(&error);
            if disposition
                .retained_paths
                .iter()
                .any(|retained| retained == &temp_path)
            {
                guard.disarm();
            }
            return Err(error).context("Could not save the metadata update");
        }
        guard.disarm();
        Ok(expected_output)
    }
}

#[cfg(all(test, feature = "xmp"))]
#[allow(clippy::unused_result_ok, reason = "test cleanup is best-effort")]
mod tests {
    #[cfg(feature = "xmp")]
    use super::super::test_support::test_tmp_dir;
    use super::{EmbedTemp, TmpGuard, create_embed_temp, embed_temp_path, free_embed_temp_path};
    use std::fs;

    /// What an ordinary fault gives, such as a full disk, is tried again.
    #[test]
    fn toolkit_io_errors_are_not_about_the_contents() {
        use xmp_toolkit::XmpErrorType as Type;
        for fault in [
            Type::DiskSpace,
            Type::ReadError,
            Type::WriteError,
            Type::FilePermission,
            Type::NoFile,
            Type::NoMemory,
            Type::ExternalFailure,
            Type::InternalFailure,
        ] {
            assert!(!super::is_about_contents(&fault), "{fault:?}");
        }
    }

    /// #1403: Samba hides a file created under a dot name, and the flag
    /// stays when the file becomes the photo.
    #[test]
    fn embed_temp_names_have_no_leading_dot_and_the_old_ones_are_recognized() {
        let temp = embed_temp_path(std::path::Path::new("2023/IMG_0001.JPG"), ".kei-tmp", 3);
        let name = temp.file_name().unwrap().to_str().unwrap();
        assert!(!name.starts_with('.'), "{name}");
        assert!(super::is_embed_temp_name(name), "{name}");
        assert!(super::is_embed_temp_name(".kei-metadata-7-3.kei-tmp"));
        assert!(!super::is_embed_temp_name("IMG_0001.JPG"));
    }

    /// In Docker kei has the same process id after every restart. A name an
    /// earlier run recorded for one photo must not come back for another.
    #[test]
    fn embed_temp_names_do_not_start_over_with_each_run() {
        let next = super::EMBED_TEMP_SEQUENCE.load(std::sync::atomic::Ordering::Relaxed);
        // 2023 in milliseconds: later runs start higher.
        assert!(next > 1_672_531_200_000, "{next}");
    }

    #[test]
    fn tmp_guard_cleans_up_on_drop() {
        let dir = test_tmp_dir("tmp_guard");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("armed.meta-tmp");
        fs::write(&path, b"pending").unwrap();
        {
            let _guard = TmpGuard::new(&path);
            assert!(path.exists(), "precondition: tmp file exists");
        }
        assert!(
            !path.exists(),
            "TmpGuard Drop must remove the tmp file on scope exit"
        );
    }

    fn reserve(path: &std::path::Path) -> crate::fs_util::ConfinedPath {
        crate::fs_util::ConfinedPath::open(path.parent().unwrap(), path).unwrap()
    }

    #[test]
    fn reserved_embed_temp_preserves_regular_file_collision() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("photo.jpg");
        let first = free_embed_temp_path(&media, ".meta-tmp").unwrap();
        let sequence: u64 = first
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".meta-tmp"))
            .and_then(|name| name.rsplit('-').next())
            .unwrap()
            .parse()
            .unwrap();
        // Other tests take numbers from the same sequence, so the next names
        // are taken well past the one this test gets.
        let taken: Vec<_> = (1..=200)
            .map(|step| embed_temp_path(&media, ".meta-tmp", sequence + step))
            .collect();
        for path in &taken {
            fs::write(path, b"unrelated bytes").unwrap();
        }

        let reserved = free_embed_temp_path(&media, ".meta-tmp").unwrap();
        assert!(!taken.contains(&reserved), "{}", reserved.display());

        // A file that appears after the name was reserved is refused too.
        let late = reserve(&reserved);
        fs::write(&reserved, b"unrelated bytes").unwrap();
        create_embed_temp(&media, EmbedTemp::Reserved(&late)).unwrap_err();
        for path in taken.iter().chain([&reserved]) {
            assert_eq!(fs::read(path).unwrap(), b"unrelated bytes");
        }
    }
}

#[cfg(all(test, not(feature = "xmp")))]
mod native_tests {
    use super::super::native_writer::prepare_metadata_native;
    use super::super::test_support::{current_fingerprint, fresh_jpeg};
    use super::super::values::MetadataWrite;
    use std::fs;

    #[test]
    fn native_unpublished_rewrite_leaves_only_the_unchanged_photo() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_jpeg(dir.path(), "photo.jpg");
        let original = fs::read(&path).unwrap();
        let entries = || fs::read_dir(dir.path()).unwrap().count();

        let prepared = prepare_metadata_native(
            &path,
            &MetadataWrite {
                rating: Some(4),
                ..MetadataWrite::default()
            },
            ".kei-tmp",
            current_fingerprint(&path),
        )
        .unwrap();
        assert_eq!(entries(), 2, "the rewrite is prepared beside the photo");
        drop(prepared);

        assert_eq!(entries(), 1);
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

#[cfg(any(feature = "xmp", test))]
pub(super) fn fingerprint_open_file(
    file: &mut std::fs::File,
    path: &Path,
) -> anyhow::Result<crate::download::file::ExistingFileFingerprint> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    Ok(crate::download::file::fingerprint_open_file_snapshot_blocking(file, path)?.fingerprint)
}

/// Copy `source` into `dest` and fingerprint the copied bytes in one read.
/// Also returns the source's permissions, for [`finish_prepared_file`].
#[cfg(feature = "xmp")]
pub(super) fn copy_fingerprinted(
    source: &Path,
    dest: &mut std::fs::File,
) -> Result<(
    crate::download::file::ExistingFileFingerprint,
    std::fs::Permissions,
)> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};

    let metadata = std::fs::symlink_metadata(source)
        .with_context(|| format!("Could not check {}", source.display()))?;
    anyhow::ensure!(
        metadata.file_type().is_file(),
        "{} is not a file (it may be a folder or a link)",
        source.display()
    );
    let mut input = crate::fs_util::open_regular_for_reading(source)
        .with_context(|| format!("Could not open {} to update its metadata", source.display()))?;
    let mut sha256 = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = input
            .read(&mut buffer)
            .with_context(|| format!("Could not read {}", source.display()))?;
        if read == 0 {
            break;
        }
        let bytes = buffer.get(..read).unwrap_or_default();
        sha256.update(bytes);
        dest.write_all(bytes).with_context(|| {
            format!("Could not copy {} to update its metadata", source.display())
        })?;
        size += read as u64;
    }
    #[cfg(test)]
    crate::download::file::full_reads::record(source);
    Ok((
        crate::download::file::ExistingFileFingerprint {
            size,
            sha256: sha256.finalize().into(),
        },
        metadata.permissions(),
    ))
}

/// A rewrite refused because of the file's own layout or what the writer made
/// of it, not because of I/O. The same bytes and values give the same answer,
/// so the metadata pass records the refusal rather than redoing the work every
/// cycle. Displays as the error it wraps.
#[derive(Debug)]
pub(crate) struct LastingRefusal(anyhow::Error);

impl std::fmt::Display for LastingRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, formatter)
    }
}

impl std::error::Error for LastingRefusal {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

/// Mark `error` as a [`LastingRefusal`] unless an I/O failure caused it.
pub(super) fn lasting_unless_io(error: anyhow::Error) -> anyhow::Error {
    if error.root_cause().is::<std::io::Error>() {
        error
    } else {
        anyhow::Error::new(LastingRefusal(error))
    }
}

/// Whether preparing an embedded rewrite failed with a lasting refusal: a
/// file whose format or layout the writer cannot rewrite safely, or whose
/// existing metadata is damaged.
pub(crate) fn is_lasting_refusal(error: &anyhow::Error) -> bool {
    let lasting = error.downcast_ref::<LastingRefusal>().is_some();
    #[cfg(feature = "xmp")]
    let lasting = lasting
        || crate::download::heif::classify_heif_layout_refusal(error)
        || error
            .downcast_ref::<xmp_toolkit::XmpError>()
            .is_some_and(|error| is_about_contents(&error.error_type));
    lasting
}

/// Whether XMP Toolkit reports this for a file, or metadata in it, that it
/// cannot parse or fit (#1468). It reports a failed read or write, a full
/// disk and missing memory as other types, which a later sync can get past.
#[cfg(feature = "xmp")]
fn is_about_contents(error: &xmp_toolkit::XmpErrorType) -> bool {
    use xmp_toolkit::XmpErrorType as Type;
    matches!(
        error,
        Type::BadFileFormat
            | Type::NoFileHandler
            | Type::TooLargeForJpeg
            | Type::BadXml
            | Type::BadRdf
            | Type::BadXmp
            | Type::BadUnicode
            | Type::BadTiff
            | Type::BadJpeg
            | Type::BadPsir
            | Type::BadIptc
            | Type::BadPng
    )
}
