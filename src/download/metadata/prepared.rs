//! Exclusive embedded temporary files and stable-input publication.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

static EMBED_TEMP_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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
    Unique(&'a str),
    /// Exactly this path beside the media, from [`free_embed_temp_path`]. The
    /// metadata pass records it before the file is created, and opens it
    /// below the download folder, so the file is created through the
    /// media's folder and never through a link to another folder.
    Reserved(&'a crate::fs_util::ConfinedPath),
}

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
        EmbedTemp::Unique(temp_suffix) => create_unique_embed_temp(path, temp_suffix),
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
            // Created through the folder kei opened without following links.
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

fn create_unique_embed_temp(path: &Path, temp_suffix: &str) -> Result<(std::fs::File, PathBuf)> {
    create_unique_embed_temp_with_sequence(path, temp_suffix, || {
        EMBED_TEMP_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    })
}

fn create_unique_embed_temp_with_sequence(
    path: &Path,
    temp_suffix: &str,
    mut next_sequence: impl FnMut() -> u64,
) -> Result<(std::fs::File, PathBuf)> {
    loop {
        let candidate = embed_temp_path(path, temp_suffix, next_sequence());
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((file, candidate)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "Could not create a temporary file beside {} to update its metadata",
                        path.display()
                    )
                });
            }
        }
    }
}

/// Remove the tmp file on drop unless disarmed. Protects metadata temp files
/// against panics or writer failures; no orphan sweep matches this suffix.
#[derive(Debug)]
pub(super) struct TmpGuard {
    path: PathBuf,
    armed: bool,
    cleanup_permissions: Option<std::fs::Permissions>,
}

impl TmpGuard {
    #[cfg(any(test, feature = "xmp"))]
    pub(super) fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            armed: true,
            cleanup_permissions: None,
        }
    }

    pub(super) fn with_cleanup_permissions(path: &Path, permissions: std::fs::Permissions) -> Self {
        Self {
            path: path.to_path_buf(),
            armed: true,
            cleanup_permissions: Some(permissions),
        }
    }

    pub(super) fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for TmpGuard {
    fn drop(&mut self) {
        if self.armed {
            if self.path.exists()
                && let Some(permissions) = self.cleanup_permissions.take()
                && let Err(error) = std::fs::set_permissions(&self.path, permissions)
            {
                tracing::warn!(target: "kei::download::metadata",
                    path = %self.path.display(),
                    %error,
                    "Could not remove a temporary metadata file, so kei leaves it in place. It is safe to delete while kei is not running"
                );
                return;
            }
            crate::fs_util::log_remove(&self.path);
        }
    }
}

pub(in crate::download) struct PreparedMetadataFile {
    pub(in crate::download) embedded_fields: Box<crate::photo_metadata::EmbeddedMetadataFields>,
    pub(super) guard: TmpGuard,
    pub(super) expected_input: crate::download::file::ExistingFileFingerprint,
    pub(super) expected_output: crate::download::file::ExistingFileFingerprint,
    pub(super) required_mtime: Option<std::time::SystemTime>,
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
        let modified = self.required_mtime;
        self.publish_with(final_path, move |temp, target, input, output| {
            if let Some(modified) = modified {
                crate::download::file::publish_file_if_unchanged_at_mtime_blocking(
                    temp, target, input, output, modified,
                )
            } else {
                publish_prepared_embed(temp, target, input, output)
            }
        })
    }

    /// Install over `final_path` through `temp`, the entry the prepared file
    /// was created at ([`EmbedTemp::Reserved`]). The copy is taken in that
    /// open folder, so publication stays checked against the folder `temp`
    /// was opened from and never looks either name up by path again.
    pub(in crate::download) fn publish_through(
        self,
        temp: &crate::fs_util::ConfinedPath,
        final_path: &Path,
    ) -> Result<crate::download::file::ExistingFileFingerprint> {
        let modified = self.required_mtime;
        self.publish_with(final_path, move |temp_path, target, input, output| {
            anyhow::ensure!(
                temp.path() == temp_path,
                "The metadata update for {} was not prepared at {}",
                target.display(),
                temp.path().display()
            );
            // CONTRACT: METADATA_EMBED_REWRITE_REQUIRES_STABLE_INPUT
            crate::download::file::publish_entry_if_unchanged_blocking(
                temp, target, input, output, modified,
            )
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
            required_mtime: _,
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
    use super::{TmpGuard, create_unique_embed_temp_with_sequence, embed_temp_path};
    use std::fs;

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

    #[test]
    fn tmp_guard_disarm_keeps_file() {
        let dir = test_tmp_dir("tmp_guard");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("disarmed.meta-tmp");
        fs::write(&path, b"keep me").unwrap();
        {
            let guard = TmpGuard::new(&path);
            guard.disarm();
        }
        assert!(path.exists(), "disarmed TmpGuard must not delete the file");
        fs::remove_file(&path).ok();
    }

    /// The xmp_toolkit writer runs closures across an FFI boundary, so a
    /// panic out of that FFI must still clean up `.meta-tmp`.
    #[test]
    fn tmp_guard_cleans_up_even_on_panic() {
        let dir = test_tmp_dir("tmp_guard");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("panic.meta-tmp");
        fs::write(&path, b"about to panic").unwrap();

        let path_for_closure = path.clone();
        let joined = std::panic::catch_unwind(move || {
            let _guard = TmpGuard::new(&path_for_closure);
            panic!("simulated xmp_toolkit FFI panic");
        });
        assert!(joined.is_err(), "closure was expected to panic");
        assert!(
            !path.exists(),
            "tmp file must be removed even when the work panics"
        );
    }

    #[test]
    fn create_unique_embed_temp_preserves_regular_file_collision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        let collision = embed_temp_path(&path, ".meta-tmp", 31);
        let unique = embed_temp_path(&path, ".meta-tmp", 32);
        fs::write(&collision, b"unrelated bytes").unwrap();
        let mut sequences = [31, 32].into_iter();

        let (file, created) = create_unique_embed_temp_with_sequence(&path, ".meta-tmp", || {
            sequences.next().unwrap()
        })
        .unwrap();
        drop(file);

        assert_eq!(created, unique);
        assert_eq!(fs::read(&collision).unwrap(), b"unrelated bytes");
        fs::remove_file(created).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn create_unique_embed_temp_preserves_symlink_collision() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.heic");
        let target = dir.path().join("unrelated");
        let collision = embed_temp_path(&path, ".meta-tmp", 51);
        let unique = embed_temp_path(&path, ".meta-tmp", 52);
        fs::write(&target, b"unrelated bytes").unwrap();
        symlink(&target, &collision).unwrap();
        let mut sequences = [51, 52].into_iter();

        let (file, created) = create_unique_embed_temp_with_sequence(&path, ".meta-tmp", || {
            sequences.next().unwrap()
        })
        .unwrap();
        drop(file);

        assert_eq!(created, unique);
        assert_eq!(fs::read_link(&collision).unwrap(), target);
        assert_eq!(fs::read(&target).unwrap(), b"unrelated bytes");
        fs::remove_file(created).unwrap();
    }
}

#[cfg(all(test, not(feature = "xmp")))]
mod native_tests {
    use super::TmpGuard;
    use std::fs;

    #[test]
    fn native_tmp_guard_cleans_configured_temp_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("guarded.kei-tmp");
        fs::write(&path, b"pending").unwrap();
        {
            let _guard = TmpGuard::new(&path);
            assert!(path.exists(), "precondition: tmp file exists");
        }
        assert!(
            !path.exists(),
            "TmpGuard Drop must remove configured metadata temp files"
        );
    }
}

// Probe, source GPS reads and preparation execute in blocking tasks. One
// process-wide lane bounds control-data/parser allocations independently of
// the metadata pass's concurrency (`[download].threads`, up to 64).
// No media-sized allocations remain; oversized metadata is refused before read.
#[cfg(feature = "xmp")]
static HEIF_METADATA_ADMISSION: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(feature = "xmp")]
pub(super) fn admit_heif_metadata() -> HeifMetadataAdmission {
    // This lock protects only admission, not shared parser state. A panicking
    // writer drops its owned buffers/temp; poison must not disable future work.
    let guard = HEIF_METADATA_ADMISSION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    #[cfg(test)]
    {
        let active = HEIF_ACTIVE.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        HEIF_PEAK.fetch_max(active, std::sync::atomic::Ordering::SeqCst);
    }
    HeifMetadataAdmission { _guard: guard }
}

#[cfg(feature = "xmp")]
#[must_use]
pub(super) struct HeifMetadataAdmission {
    _guard: std::sync::MutexGuard<'static, ()>,
}

#[cfg(all(test, feature = "xmp"))]
static HEIF_ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(all(test, feature = "xmp"))]
static HEIF_PEAK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(all(test, feature = "xmp"))]
impl Drop for HeifMetadataAdmission {
    fn drop(&mut self) {
        HEIF_ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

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

    let regular = |again: &str| -> Result<std::fs::Metadata> {
        let metadata = std::fs::symlink_metadata(source)
            .with_context(|| format!("Could not check {}{again}", source.display()))?;
        anyhow::ensure!(
            metadata.file_type().is_file(),
            "{} is not a file (it may be a folder or a link)",
            source.display()
        );
        Ok(metadata)
    };
    let metadata = regular("")?;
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
    regular(" again")?;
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
/// existing XMP is damaged.
pub(crate) fn is_lasting_refusal(error: &anyhow::Error) -> bool {
    let lasting = error.downcast_ref::<LastingRefusal>().is_some();
    #[cfg(feature = "xmp")]
    let lasting = lasting || crate::download::heif::classify_heif_layout_refusal(error);
    lasting
}

#[cfg(all(test, feature = "xmp"))]
mod heif_admission_tests {
    use super::{HEIF_PEAK, admit_heif_metadata};
    use crate::download::metadata::MetadataWrite;
    use crate::download::metadata::heif_writer::prepare_metadata_heif;
    use crate::download::metadata::probe::probe_exif;
    use crate::download::metadata::test_support::current_fingerprint;
    use crate::download::metadata::test_support::embed_temp_entries;
    use std::sync::atomic::Ordering;

    #[test]
    fn heif_admission_bounds_actual_probe_and_prepare_at_download_concurrency() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("synthetic.heic");
        // A generated file, with no live account or provider access.
        let bytes = crate::download::heif::apple_multi_exif_heic(
            &crate::test_helpers::minimal_tiff_with_source_gps(),
        );
        std::fs::write(&source, bytes).unwrap();
        let missing = directory.path().join("missing.heic");
        for concurrency in [10, 64] {
            let barrier = std::sync::Barrier::new(concurrency);
            std::thread::scope(|scope| {
                for _ in 0..concurrency {
                    let barrier = &barrier;
                    let source = &source;
                    let missing = &missing;
                    scope.spawn(move || {
                        barrier.wait();
                        let _ = probe_exif(source).unwrap();
                        assert!(
                            prepare_metadata_heif(
                                missing,
                                &MetadataWrite::default(),
                                ".meta-tmp",
                                current_fingerprint(source)
                            )
                            .is_err()
                        );
                        let prepared = prepare_metadata_heif(
                            source,
                            &MetadataWrite {
                                rating: Some(4),
                                ..MetadataWrite::default()
                            },
                            ".meta-tmp",
                            current_fingerprint(source),
                        )
                        .unwrap();
                        // Cancellation after preparation owns and cleans its temp.
                        drop(prepared);
                    });
                }
            });
            assert!(embed_temp_entries(directory.path(), ".meta-tmp").is_empty());
            assert_eq!(HEIF_PEAK.load(Ordering::SeqCst), 1);
        }
        // The same lane remains usable after all failure and dropped-output paths.
        assert!(probe_exif(&source).is_ok());
    }

    #[tokio::test]
    async fn cancelled_blocking_waiter_finishes_and_releases_admission() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("synthetic.heic");
        let bytes = crate::download::heif::apple_multi_exif_heic(
            &crate::test_helpers::minimal_tiff_with_source_gps(),
        );
        std::fs::write(&source, bytes).unwrap();
        let lane = admit_heif_metadata();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (finished_tx, finished_rx) = tokio::sync::oneshot::channel();
        let worker_source = source.clone();
        let worker = tokio::task::spawn_blocking(move || {
            started_tx.send(()).unwrap();
            let result = prepare_metadata_heif(
                &worker_source,
                &MetadataWrite {
                    rating: Some(4),
                    ..MetadataWrite::default()
                },
                ".meta-tmp",
                current_fingerprint(&worker_source),
            );
            let succeeded = result.is_ok();
            drop(result);
            let _ = finished_tx.send(succeeded);
        });
        started_rx.recv().unwrap();
        // Tokio cannot stop an executing blocking closure. Its result is still
        // dropped, and the admission/temporary-file guards must be released.
        worker.abort();
        drop(lane);
        assert!(finished_rx.await.unwrap());
        assert!(embed_temp_entries(directory.path(), ".meta-tmp").is_empty());
        assert!(probe_exif(&source).is_ok());
    }
}
