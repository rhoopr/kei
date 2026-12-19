//! Embedded writer dispatch with approved-input validation.

#[cfg(all(test, not(feature = "xmp")))]
use super::formats::is_embed_writable_path;
#[cfg(feature = "xmp")]
use super::heif_writer::prepare_metadata_heif;
#[cfg(not(feature = "xmp"))]
use super::native_writer::prepare_metadata_native;
use super::prepared::{EmbedTemp, PreparedMetadataFile};
use super::values::MetadataWrite;
#[cfg(feature = "xmp")]
use super::xmp_writer::prepare_metadata_xmp_toolkit;
#[cfg(feature = "xmp")]
use crate::download::heif;
#[cfg(feature = "xmp")]
use anyhow::Context;
use anyhow::Result;
use std::path::Path;

/// Write the requested metadata into the file, using XMP Toolkit in default
/// builds and native EXIF for JPEG/TIFF in no-`xmp` builds.
///
/// HEIF-family embedded writes use a byte-preserving XMP item update. The
/// writer rejects layouts it cannot update without re-encoding the item graph.
///
/// Atomic: we write to an exclusively created unique sibling, then replace the
/// target only while it still matches the bytes initially read. A crash or
/// concurrent edit leaves the original untouched.
///
/// Dispatch is content-based: the first 12 bytes are inspected for an
/// ISO-BMFF `ftyp` box with a HEIF-family brand, so part files and misleading
/// extensions route safely.
///
/// Test entry point: approves the file's current bytes, as the metadata pass
/// does from its own hash.
#[cfg(test)]
pub(crate) fn apply_metadata(path: &Path, write: &MetadataWrite, temp_suffix: &str) -> Result<()> {
    if write.is_empty() {
        return Ok(());
    }
    let approved = super::test_support::current_fingerprint(path);
    apply_metadata_with_expected_fingerprint(path, write, temp_suffix, approved).map(|_| ())
}

#[cfg(test)]
pub(in crate::download) fn apply_metadata_with_expected_fingerprint(
    path: &Path,
    write: &MetadataWrite,
    temp_suffix: &str,
    expected_fingerprint: crate::download::file::ExistingFileFingerprint,
) -> Result<Option<crate::download::file::ExistingFileFingerprint>> {
    if write.is_empty() {
        return Ok(None);
    }
    #[cfg(not(feature = "xmp"))]
    if !is_embed_writable_path(path) {
        return Ok(None);
    }
    prepare_metadata_with_expected_fingerprint(
        path,
        write,
        temp_suffix.into(),
        expected_fingerprint,
    )?
    .publish(path)
    .map(Some)
}

/// Prepare a rewrite of `path`, which must still hold `expected_fingerprint`:
/// the bytes the caller planned against. The caller settles any interrupted
/// replacement before it hashes the file; each writer checks the fingerprint
/// against the bytes it reads, and publication checks it again.
pub(in crate::download) fn prepare_metadata_with_expected_fingerprint(
    path: &Path,
    write: &MetadataWrite,
    temp: EmbedTemp<'_>,
    expected_fingerprint: crate::download::file::ExistingFileFingerprint,
) -> Result<PreparedMetadataFile> {
    #[cfg(not(feature = "xmp"))]
    {
        crate::support::observe(
            "support_metadata_v1",
            serde_json::json!({
                "operation": "prepare", "backend": "native_exif", "planned_fractional": write.datetime.as_ref().is_some_and(|v| v.contains('.')),
            }),
        );
        prepare_metadata_native(path, write, temp, expected_fingerprint)
    }
    #[cfg(feature = "xmp")]
    let is_heif = match sniff_regular_heif(path) {
        Ok(is_heif) => is_heif,
        Err(error) => {
            return Err(error).context(
                crate::download::file::ConditionalPublishTargetChanged::Unverifiable {
                    path: path.to_path_buf(),
                },
            );
        }
    };
    #[cfg(feature = "xmp")]
    if is_heif {
        crate::support::observe(
            "support_metadata_v1",
            serde_json::json!({"operation": "prepare", "backend": "heif", "planned_fractional": write.datetime.as_ref().is_some_and(|v| v.contains('.'))}),
        );
        prepare_metadata_heif(path, write, temp, expected_fingerprint)
    } else {
        crate::support::observe(
            "support_metadata_v1",
            serde_json::json!({"operation": "prepare", "backend": "xmp", "planned_fractional": write.datetime.as_ref().is_some_and(|v| v.contains('.'))}),
        );
        prepare_metadata_xmp_toolkit(path, write, temp, expected_fingerprint)
    }
}

/// Whether `path`, which must be a regular file, starts with a HEIF-family
/// `ftyp`. Reads 12 bytes; the writer reads and checks the whole file.
#[cfg(feature = "xmp")]
fn sniff_regular_heif(path: &Path) -> Result<bool> {
    use std::io::Read;
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("Could not check {}", path.display()))?;
    anyhow::ensure!(
        metadata.file_type().is_file(),
        "{} is not a file (it may be a folder or a link)",
        path.display()
    );
    let mut head = [0u8; 12];
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("Could not open {} to update its metadata", path.display()))?;
    let mut count = 0;
    while count < head.len() {
        let read = file
            .read(head.get_mut(count..).unwrap_or_default())
            .with_context(|| format!("Could not read {} to update its metadata", path.display()))?;
        if read == 0 {
            break;
        }
        count += read;
    }
    Ok(heif::is_heif_content(head.get(..count).unwrap_or_default()))
}

#[cfg(all(test, feature = "xmp"))]
#[allow(clippy::unused_result_ok, reason = "test cleanup is best-effort")]
mod tests {
    #[cfg(feature = "xmp")]
    use super::super::test_support::{
        apply_metadata_with_default_suffix, fresh_heic, fresh_jpeg, test_tmp_dir,
    };
    use super::super::values::MetadataWrite;
    use crate::download::metadata::test_support::current_fingerprint;
    use std::fs;

    /// #1048: the identity a prepared rewrite records for its temporary
    /// file is the file at the reserved path holding the bytes publication
    /// installs, also when the XMP Toolkit replaced the file kei created.
    #[test]
    fn prepared_temp_identity_names_the_file_holding_the_output() {
        let dir = tempfile::tempdir().unwrap();
        for media in [
            fresh_jpeg(dir.path(), "IMG_0001.JPG"),
            fresh_heic(dir.path(), "IMG_0002.HEIC"),
        ] {
            let temp = dir.path().join(format!(
                ".kei-metadata-1-{}.kei-tmp",
                media.file_name().unwrap().to_string_lossy()
            ));
            let reserved = crate::fs_util::ConfinedPath::open(
                dir.path(),
                &temp,
                crate::fs_util::ConfinedRoot::Exact,
            )
            .unwrap();
            let prepared = super::prepare_metadata_with_expected_fingerprint(
                &media,
                &MetadataWrite {
                    rating: Some(4),
                    ..Default::default()
                },
                super::EmbedTemp::Reserved(&reserved),
                current_fingerprint(&media),
            )
            .unwrap();
            let file = fs::File::open(&temp).unwrap();
            assert_eq!(
                prepared.temp_identity(),
                Some(crate::fs_util::file_identity(&file).unwrap()),
                "{}",
                media.display()
            );
            let bytes = fs::read(&temp).unwrap();
            assert_eq!(
                prepared.output_fingerprint(),
                crate::download::file::ExistingFileFingerprint {
                    size: bytes.len() as u64,
                    sha256: sha2::Digest::finalize(
                        <sha2::Sha256 as sha2::Digest>::new_with_prefix(&bytes)
                    )
                    .into(),
                }
            );
        }
    }

    /// A download folder given as a relative path leaves the media path
    /// relative, while the reserved temporary file's path is absolute; the
    /// two are still found to share a folder and the rewrite is prepared.
    #[test]
    fn a_reserved_temp_is_beside_media_named_by_a_relative_path() {
        let dir = tempfile::Builder::new().tempdir_in(".").unwrap();
        let cwd = std::env::current_dir().unwrap();
        let relative = dir.path().strip_prefix(&cwd).unwrap_or(dir.path());
        assert!(relative.is_relative(), "{}", relative.display());
        let media = relative.join(fresh_jpeg(dir.path(), "IMG_0001.JPG").file_name().unwrap());
        let reserved = crate::fs_util::ConfinedPath::open(
            relative,
            &relative.join(".kei-metadata-1-1.kei-tmp"),
            crate::fs_util::ConfinedRoot::Exact,
        )
        .unwrap();
        assert!(reserved.path().is_absolute());

        let prepared = super::prepare_metadata_with_expected_fingerprint(
            &media,
            &MetadataWrite {
                rating: Some(4),
                ..Default::default()
            },
            super::EmbedTemp::Reserved(&reserved),
            current_fingerprint(&media),
        )
        .unwrap();
        assert!(reserved.path().is_file());
        drop(prepared);
    }

    #[test]
    fn apply_metadata_keeps_source_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let captured = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        for path in [
            fresh_jpeg(dir.path(), "dated.jpg"),
            fresh_heic(dir.path(), "dated.heic"),
        ] {
            let before = fs::read(&path).unwrap();
            // Windows needs a writable handle to set the fixture timestamp.
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(captured)
                .unwrap();
            apply_metadata_with_default_suffix(
                &path,
                &MetadataWrite {
                    rating: Some(5),
                    ..MetadataWrite::default()
                },
            )
            .unwrap();
            assert_ne!(fs::read(&path).unwrap(), before, "{}", path.display());
            assert_eq!(
                fs::metadata(&path).unwrap().modified().unwrap(),
                captured,
                "{}",
                path.display()
            );
        }
    }

    #[test]
    fn apply_metadata_noop_when_empty() {
        let dir = test_tmp_dir("meta_tests");
        let path = fresh_jpeg(&dir, "noop.jpg");
        let before = fs::read(&path).unwrap();
        apply_metadata_with_default_suffix(&path, &MetadataWrite::default()).unwrap();
        let after = fs::read(&path).unwrap();
        assert_eq!(before, after, "empty write must not touch the file");
        fs::remove_file(&path).ok();
    }

    /// A rewrite publishes through the folder its temporary file was
    /// created in, opened from the download folder. When that folder is
    /// replaced by a link after the rewrite was prepared, publication
    /// refuses, and neither the copy nor a file at the link's target is
    /// replaced.
    #[cfg(unix)]
    #[test]
    fn contract_publish_stays_below_download_folder_metadata_publishes_through_the_open_folder() {
        let root = tempfile::tempdir().unwrap();
        let album = root.path().join("album");
        let media = fresh_jpeg(&album, "IMG_0001.JPG");
        let temp = album.join(".kei-metadata-1-1.kei-tmp");
        let reserved = crate::fs_util::ConfinedPath::open(
            root.path(),
            &temp,
            crate::fs_util::ConfinedRoot::Exact,
        )
        .unwrap();
        let original = fs::read(&media).unwrap();
        let prepared = super::prepare_metadata_with_expected_fingerprint(
            &media,
            &MetadataWrite {
                rating: Some(4),
                ..Default::default()
            },
            super::EmbedTemp::Reserved(&reserved),
            current_fingerprint(&media),
        )
        .unwrap();

        // The same files in a folder outside, then the album swapped for a
        // link to it: a lookup by path would land there.
        let outside = tempfile::tempdir().unwrap();
        fs::copy(&media, outside.path().join("IMG_0001.JPG")).unwrap();
        fs::copy(&temp, outside.path().join(".kei-metadata-1-1.kei-tmp")).unwrap();
        let moved = root.path().join("album-moved");
        fs::rename(&album, &moved).unwrap();
        std::os::unix::fs::symlink(outside.path(), &album).unwrap();

        prepared.publish_through(&reserved, &media).unwrap_err();
        assert_eq!(
            fs::read(outside.path().join("IMG_0001.JPG")).unwrap(),
            original
        );
        assert_eq!(fs::read(moved.join("IMG_0001.JPG")).unwrap(), original);
    }
}
