//! XMP Toolkit preparation for native format handlers.

use super::movie_layout::{
    is_movie_file, validate_movie_metadata_layout, validate_movie_rewrite_preserves_media,
};
use super::prepared::{
    EmbedTemp, PreparedMetadataFile, TmpGuard, copy_fingerprinted, create_embed_temp,
    finish_prepared_file, handle_identity, lasting_unless_io,
};
use super::values::MetadataWrite;
use super::xmp_fields::{apply_to_xmp, ensure_initialized};
use crate::download::file::ExistingFileFingerprint;
use anyhow::{Context, Result};
use std::path::Path;
use xmp_toolkit::{OpenFileOptions, XmpError, XmpErrorType, XmpFile, XmpMeta, xmp_ns};

/// XMP properties the toolkit maps onto `mvhd` creation and modification times.
const MOVIE_HEADER_DATES: [&str; 2] = ["CreateDate", "ModifyDate"];

#[cfg(test)]
pub(crate) type ToolkitWriteHook = Box<dyn FnOnce(&Path, &Path) + Send>;
/// Test hooks keyed by destination path. Each runs once, after the toolkit
/// writes the temporary copy and before the preservation check. Keyed by path
/// rather than thread so sync-level tests can reach the blocking write task.
#[cfg(test)]
static AFTER_TOOLKIT_WRITE: std::sync::Mutex<Vec<(std::path::PathBuf, ToolkitWriteHook)>> =
    std::sync::Mutex::new(Vec::new());

/// Run `hook(destination, temp)` after the next toolkit write for `destination`.
#[cfg(test)]
pub(crate) fn after_toolkit_write(destination: &Path, hook: ToolkitWriteHook) {
    AFTER_TOOLKIT_WRITE
        .lock()
        .unwrap()
        .push((destination.to_path_buf(), hook));
}

/// Remove an unused hook for `destination`; true when one was still waiting,
/// which proves no toolkit write reached that destination.
#[cfg(test)]
pub(crate) fn take_after_toolkit_write(destination: &Path) -> bool {
    let mut hooks = AFTER_TOOLKIT_WRITE.lock().unwrap();
    let before = hooks.len();
    hooks.retain(|(path, _)| path != destination);
    hooks.len() != before
}

#[cfg(test)]
fn run_after_toolkit_write(destination: &Path, temp: &Path) {
    let hook = {
        let mut hooks = AFTER_TOOLKIT_WRITE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        hooks
            .iter()
            .position(|(path, _)| path == destination)
            .map(|index| hooks.remove(index).1)
    };
    if let Some(hook) = hook {
        hook(destination, temp);
    }
}

pub(super) fn prepare_metadata_xmp_toolkit<'a>(
    path: &Path,
    write: &MetadataWrite,
    temp: impl Into<EmbedTemp<'a>>,
    expected_fingerprint: ExistingFileFingerprint,
) -> Result<PreparedMetadataFile> {
    ensure_initialized();

    let (mut file, tmp_path) = create_embed_temp(path, temp.into())?;
    let guard = TmpGuard::new(&tmp_path);
    // One read of the source both copies and fingerprints it, so the copy is
    // exactly the bytes that are checked against the approved fingerprint.
    let (expected, source_permissions) = copy_fingerprinted(path, &mut file)?;
    drop(file);
    if expected_fingerprint != expected {
        return Err(
            crate::download::file::ConditionalPublishTargetChanged::AfterPlanning {
                path: path.to_path_buf(),
            }
            .into(),
        );
    }

    let movie = is_movie_file(&tmp_path)?;
    if movie {
        validate_movie_metadata_layout(&tmp_path).map_err(lasting_unless_io)?;
    }
    let clearing = write.clear_embedded != Default::default();
    let png = super::png_layout::is_png(&tmp_path)?;
    let png_has_xmp = png
        .then(|| super::png_layout::validate_source(&tmp_path))
        .transpose()
        .map_err(lasting_unless_io)?
        .unwrap_or(false);
    let native_before = if clearing
        || adds_native_companions(write)
        || write.prior_embedded.native_description.is_some()
        || write.clear_embedded.gps.iter().any(Option::is_some)
        || write.prior_embedded.native_gps.iter().any(Option::is_some)
    {
        native_gps(&tmp_path)?
    } else {
        None
    };
    // #1352: a native EXIF block that little_exif cannot read still gets
    // kei's XMP, but kei can neither check nor remove values in that block.
    let native_unreadable = matches!(native_before, Some(NativeCompanions::Unreadable));
    // The toolkit copies the description into the native block and moves GPS
    // there. Removing either from the XMP alone would leave the file saying
    // two things, so such a write is refused and the file left as it is.
    if native_unreadable
        && (write
            .clear_embedded
            .gps
            .iter()
            .chain(&write.clear_embedded.native_gps)
            .any(Option::is_some)
            || write.clear_embedded.description.is_some()
            || write.clear_embedded.native_description.is_some())
    {
        return Err(lasting_unless_io(anyhow::anyhow!(
            "Cannot remove the location or description from {}: kei cannot read the file's EXIF metadata, so it leaves the file as it is",
            path.display()
        )));
    }
    let result: Result<(
        crate::photo_metadata::EmbeddedMetadataFields,
        crate::photo_metadata::EmbeddedMetadataFields,
        Option<String>,
    )> = (|| {
        let mut file = XmpFile::new().context("Could not create XMP handle")?;
        file.open_file(
            &tmp_path,
            // Smart handlers reconcile XMP deletions into native TIFF, IPTC,
            // and container fields. PNG's handler writes only its XMP chunk,
            // and supports growing a packet. Use packet scanning elsewhere so
            // companion fields can be cleared only with matching ownership.
            if clearing && !png {
                OpenFileOptions::default()
                    .for_update()
                    .use_packet_scanning()
            } else {
                OpenFileOptions::default().for_update().use_smart_handler()
            },
        )
        .with_context(|| {
            format!(
                "Could not open a copy of {} to update its metadata",
                path.display()
            )
        })?;

        let mut meta = match (png_has_xmp, file.xmp()) {
            (true, None) => {
                return Err(lasting_unless_io(anyhow::anyhow!(
                    "This PNG's XMP metadata is unreadable"
                )));
            }
            (_, Some(meta)) => meta,
            (false, None) => XmpMeta::new()?,
        };
        let before = super::xmp_fields::embedded_fields(&meta);
        // The toolkit maps these two properties onto the movie header's
        // native creation and modification times, importing them on open and
        // exporting them on save. Keeping the imported values leaves `mvhd`
        // untouched; kei's capture date still lands in the other date fields.
        let movie_dates =
            movie.then(|| MOVIE_HEADER_DATES.map(|name| meta.property(xmp_ns::XMP, name)));
        apply_to_xmp(&mut meta, write)?;
        super::xmp_fields::remove_retired_embedded_fields(&mut meta)?;
        if let Some(dates) = movie_dates {
            for (name, value) in MOVIE_HEADER_DATES.into_iter().zip(dates) {
                match value {
                    Some(value) => meta.set_property(xmp_ns::XMP, name, &value)?,
                    None => meta.delete_property(xmp_ns::XMP, name)?,
                }
            }
        }
        let after = super::xmp_fields::embedded_fields(&meta);
        let expected_xmp = png.then(|| meta.to_string());

        if !file.can_put_xmp(&meta) {
            return Err(lasting_unless_io(anyhow::anyhow!(
                "Cannot write XMP metadata into {}: its format or layout does not allow it",
                path.display()
            )));
        }
        file.put_xmp(&meta).with_context(|| {
            format!(
                "Could not write XMP metadata into a copy of {}",
                path.display()
            )
        })?;
        file.try_close().with_context(|| {
            format!(
                "Could not finish writing the updated copy of {}",
                path.display()
            )
        })?;
        Ok((before, after, expected_xmp))
    })();

    let (mut before, mut after, expected_xmp) = result.map_err(lasting_if_malformed)?;
    if let Some(NativeCompanions::Readable(file_type, original)) = native_before {
        native_companion_values(&original, &mut before);
        if clearing {
            let bytes = std::fs::read(&tmp_path)?;
            let mut native = match super::exif_bounds::decode_native(&bytes, file_type) {
                Ok(native) => native,
                Err(error) if super::is_missing_native_metadata(&error) => {
                    little_exif::metadata::Metadata::new()
                }
                Err(error) => return Err(error.into()),
            };
            let mut removed = false;
            for ((tag, prior), actual) in original
                .iter()
                .zip(
                    write
                        .clear_embedded
                        .native_gps
                        .iter()
                        .chain(std::iter::once(&write.clear_embedded.native_description)),
                )
                .zip(
                    before
                        .native_gps
                        .iter()
                        .chain(std::iter::once(&before.native_description)),
                )
            {
                if let Some(tag) = tag
                    && prior.is_some()
                    && prior == actual
                {
                    native.remove_tag(tag.clone());
                    removed = true;
                }
            }
            if removed {
                let mut bytes = bytes;
                native.write_to_vec(&mut bytes, file_type)?;
                std::fs::write(&tmp_path, bytes)?;
            }
        }
        match native_gps(&tmp_path)? {
            Some(NativeCompanions::Readable(_, tags)) => {
                native_companion_values(&tags, &mut after);
            }
            Some(NativeCompanions::Unreadable) => anyhow::bail!(
                "Could not read back the EXIF metadata in the updated copy of {}",
                path.display()
            ),
            None => {}
        }
    }
    // With the native block unreadable, `before` and `after` both leave the
    // native companions unset, so kei claims no new ones. Claims recorded
    // earlier are carried over below, so a removal is still refused rather
    // than the value being forgotten.
    #[cfg(test)]
    run_after_toolkit_write(path, &tmp_path);
    // Each format check compares the rewrite with the live destination.
    let refuse = |error| refuse_rewrite(path, expected, error);
    let checked_output = if png {
        let intended_xmp = expected_xmp
            .as_deref()
            .context("PNG write did not capture its intended XMP")?;
        Some(super::png_layout::validate_rewrite(path, &tmp_path, intended_xmp).map_err(refuse)?)
    } else if movie {
        validate_movie_rewrite_preserves_media(path, &tmp_path).map_err(refuse)?
    } else {
        validate_still_rewrite(path, &tmp_path, refuse)?
    };
    let mut embedded_fields = write.ownership_after(&before, &after);
    if native_unreadable {
        // kei cannot see whether its earlier native values are still there.
        // Keep the earlier claims so a later removal in iCloud is refused
        // instead of silently leaving kei's location or caption in the file.
        embedded_fields
            .native_gps
            .clone_from(&write.prior_embedded.native_gps);
        embedded_fields
            .native_description
            .clone_from(&write.prior_embedded.native_description);
    }
    // Later runs read the file's XMP the way the probe does. A rewrite whose
    // values the probe cannot read back would look unwritten every run, so
    // it is refused and the file left as it is.
    let read_back = super::probe::read_xmp_packet_with(
        &mut XmpFile::new().context("Could not create XMP handle")?,
        &tmp_path,
    )
    .map(|meta| super::xmp_fields::embedded_fields(&meta))
    .unwrap_or_default();
    if !holds_owned_xmp(&embedded_fields, &read_back) {
        return Err(refuse_rewrite(
            path,
            expected,
            anyhow::anyhow!(
                "Cannot write metadata into {}: kei could not read back what it wrote, so it leaves the file as it is",
                path.display()
            ),
        ));
    }
    // The toolkit replaces the file kei created with its own on close, so
    // the file is opened once more for its identity.
    let mut temp = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&tmp_path)
        .with_context(|| format!("Could not reopen the updated copy of {}", path.display()))?;
    // The toolkit's file has default permissions, so it takes the source's
    // here, after the toolkit is done with it.
    finish_prepared_file(&temp, path, source_permissions)?;
    let temp_identity = handle_identity(&temp);
    // Nothing writes the file's bytes after the format check hashed them. A
    // format with no check is hashed here.
    let output = match checked_output {
        Some(checked) => checked,
        None => {
            super::prepared::fingerprint_open_file(&mut temp, &tmp_path).with_context(|| {
                format!("Could not read back the updated copy of {}", path.display())
            })?
        }
    };
    drop(temp);
    Ok(PreparedMetadataFile {
        embedded_fields: Box::new(embedded_fields),
        guard,
        expected_input: expected,
        expected_output: output,
        temp_identity,
    })
}

/// Whether `read` holds every XMP value `owned` records as kei's.
fn holds_owned_xmp(
    owned: &crate::photo_metadata::EmbeddedMetadataFields,
    read: &crate::photo_metadata::EmbeddedMetadataFields,
) -> bool {
    fn held<T: PartialEq>(owned: &Option<T>, read: &Option<T>) -> bool {
        owned.is_none() || owned == read
    }
    held(&owned.rating, &read.rating)
        && held(&owned.rating_percent, &read.rating_percent)
        && held(&owned.title, &read.title)
        && held(&owned.description, &read.description)
        && held(&owned.keywords, &read.keywords)
        && held(&owned.people, &read.people)
        && owned
            .gps
            .iter()
            .zip(&read.gps)
            .all(|(owned, read)| held(owned, read))
}

/// Mark `error` as a lasting refusal when the toolkit rejected the file's
/// contents (#1468).
fn lasting_if_malformed(error: anyhow::Error) -> anyhow::Error {
    match error.downcast_ref::<XmpError>() {
        Some(toolkit) if is_about_contents(&toolkit.error_type) => lasting_unless_io(error),
        _ => error,
    }
}

/// Whether the toolkit reports this for a file, or metadata in it, that it
/// cannot parse or fit. It reports a failed read or write, a full disk and
/// missing memory as other types, which a later sync can get past.
fn is_about_contents(error: &XmpErrorType) -> bool {
    use XmpErrorType as Type;
    matches!(
        error,
        Type::BadFileFormat
            | Type::NoFileHandler
            | Type::TooLargeForJpeg
            | Type::BadBlockFormat
            | Type::BadXml
            | Type::BadRdf
            | Type::BadXmp
            | Type::BadUnicode
            | Type::BadTiff
            | Type::BadJpeg
            | Type::BadPsd
            | Type::BadPsir
            | Type::BadIptc
            | Type::BadMpeg
            | Type::BadPng
    )
}

/// The error for a rewrite a format check refused: the destination changed
/// since the copy, or, when it did not, a lasting refusal of this rewrite.
fn refuse_rewrite(
    path: &Path,
    expected: ExistingFileFingerprint,
    error: anyhow::Error,
) -> anyhow::Error {
    let current = crate::download::file::fingerprint_regular_file_snapshot_blocking(path)
        .map(|snapshot| snapshot.fingerprint)
        .ok();
    if current == Some(expected) {
        lasting_unless_io(error)
    } else {
        crate::download::file::ConditionalPublishTargetChanged::AfterPlanning {
            path: path.to_path_buf(),
        }
        .into()
    }
}

/// Check a JPEG or TIFF rewrite at `tmp_path` against `path` with
/// [`super::still_layout`], returning the bytes it checked. Other formats
/// are not read.
fn validate_still_rewrite(
    path: &Path,
    tmp_path: &Path,
    refuse: impl FnOnce(anyhow::Error) -> anyhow::Error,
) -> Result<Option<ExistingFileFingerprint>> {
    use std::io::Read;

    let read = |file: &Path, head: Option<u64>| {
        let mut bytes = Vec::new();
        let file = crate::fs_util::open_regular_for_reading(file)?;
        match head {
            Some(limit) => file.take(limit).read_to_end(&mut bytes),
            None => (&file).read_to_end(&mut bytes),
        }?;
        std::io::Result::Ok(bytes)
    };
    let source_context = || format!("Could not read {} to check the update", path.display());
    if !super::still_layout::checks(&read(path, Some(4)).with_context(source_context)?) {
        return Ok(None);
    }
    let source = read(path, None).with_context(source_context)?;
    let rewritten = read(tmp_path, None)
        .with_context(|| format!("Could not read back the updated copy of {}", path.display()))?;
    super::still_layout::validate_rewrite(&source, &rewritten).map_err(refuse)?;
    Ok(Some(super::prepared::fingerprint_bytes(&rewritten)?))
}

/// Whether `write` sets a location or caption, which the XMP handler also
/// stores in the native EXIF block.
fn adds_native_companions(write: &MetadataWrite) -> bool {
    write.has_location() || write.description.is_some()
}

/// Whether `path` is a JPEG, TIFF or PNG whose native EXIF block little_exif
/// rejects (#1352). A file kei cannot read at all counts as readable here;
/// the writer reports that itself.
pub(crate) fn native_exif_unreadable(path: &Path) -> bool {
    matches!(native_gps(path), Ok(Some(NativeCompanions::Unreadable)))
}

/// The native EXIF values the XMP handler reconciles with kei's XMP: GPS
/// latitude, longitude and altitude with their refs, then the description.
enum NativeCompanions {
    Readable(
        little_exif::filetype::FileExtension,
        Box<[Option<little_exif::exif_tag::ExifTag>; 7]>,
    ),
    /// little_exif rejected the native EXIF block, for example a tag stored
    /// in a type the EXIF standard does not allow (#1352). Its contents are
    /// unknown, so none of them can be claimed as kei's.
    Unreadable,
}

fn native_gps(path: &Path) -> Result<Option<NativeCompanions>> {
    use little_exif::{exif_tag::ExifTag, filetype::FileExtension, metadata::Metadata};
    use std::io::Read;
    let mut source = std::fs::File::open(path)?;
    let mut head = [0; 12];
    let count = source.read(&mut head)?;
    let head = head.get(..count).unwrap_or_default();
    let kind = if head.starts_with(&[0xff, 0xd8, 0xff]) {
        FileExtension::JPEG
    } else if head.starts_with(b"II*\0") || head.starts_with(b"MM\0*") {
        FileExtension::TIFF
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        FileExtension::PNG {
            as_zTXt_chunk: false,
        }
    } else {
        return Ok(None);
    };
    let mut bytes = head.to_vec();
    source.read_to_end(&mut bytes)?;
    // The bytes are already in memory: every error here is little_exif
    // rejecting their contents, not a failed read.
    let native = match super::exif_bounds::decode_native(&bytes, kind) {
        Ok(native) => native,
        Err(error) if super::is_missing_native_metadata(&error) => Metadata::new(),
        Err(error) => {
            tracing::debug!(target: "kei::download::metadata",
                path = %path.display(),
                %error,
                "little_exif cannot read this file's EXIF block; kei writes XMP only and claims no native EXIF values"
            );
            return Ok(Some(NativeCompanions::Unreadable));
        }
    };
    let tags = [
        ExifTag::GPSLatitude(vec![]),
        ExifTag::GPSLongitude(vec![]),
        ExifTag::GPSAltitude(vec![]),
        ExifTag::GPSLatitudeRef(String::new()),
        ExifTag::GPSLongitudeRef(String::new()),
        ExifTag::GPSAltitudeRef(vec![]),
        ExifTag::ImageDescription(String::new()),
    ];
    Ok(Some(NativeCompanions::Readable(
        kind,
        Box::new(tags.map(|tag| native.get_tag(&tag).next().cloned())),
    )))
}

fn native_companion_values(
    tags: &[Option<little_exif::exif_tag::ExifTag>; 7],
    fields: &mut crate::photo_metadata::EmbeddedMetadataFields,
) {
    for (value, tag) in fields
        .native_gps
        .iter_mut()
        .chain(std::iter::once(&mut fields.native_description))
        .zip(tags)
    {
        *value = tag.as_ref().map(|tag| {
            data_encoding::HEXLOWER
                .encode(&tag.value_as_u8_vec(&little_exif::endian::Endian::Little))
        });
    }
}

#[cfg(test)]
#[allow(clippy::unused_result_ok, reason = "test cleanup is best-effort")]
mod tests {
    #[cfg(test)]
    use super::super::embedded::apply_metadata;
    use super::super::prepared::publish_prepared_embed;
    use super::super::probe::probe_exif;
    use super::super::test_support::{
        OTHER_APP_NS, apply_metadata_with_default_suffix, assert_location, embed_temp_entries,
        fresh_jpeg, has_retired_kei_fields, minimal_jpeg, native_location,
        packet_with_retired_kei_fields, read_meta, test_tmp_dir,
    };
    use super::super::values::{GpsCoords, MetadataWrite};
    use super::prepare_metadata_xmp_toolkit;
    use crate::download::metadata::test_support::current_fingerprint;
    use crate::test_helpers::ur64;
    use little_exif::exif_tag::ExifTag;
    use little_exif::metadata::Metadata;
    use std::fs;

    use xmp_toolkit::xmp_ns;

    #[test]
    fn quicktime_rewrite_embeds_metadata_and_preserves_bare_track_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.mov.kei-tmp");
        let original = crate::test_helpers::bare_track_meta_movie();
        fs::write(&path, &original).unwrap();
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(3),
                ..MetadataWrite::default()
            },
        )
        .unwrap();
        let rewritten = fs::read(&path).unwrap();
        for kind in [b"trak", b"mdat"] {
            let atom = |bytes: &[u8]| {
                let start = bytes.windows(4).position(|value| value == kind).unwrap() - 4;
                let size = u32::from_be_bytes(bytes[start..start + 4].try_into().unwrap());
                bytes[start..start + usize::try_from(size).unwrap()].to_vec()
            };
            assert_eq!(atom(&rewritten), atom(&original), "{kind:?}");
        }
        assert_eq!(
            read_meta(&path)
                .property_i32(xmp_ns::XMP, "Rating")
                .unwrap()
                .value,
            3
        );
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

    #[test]
    fn quicktime_user_data_terminator_preserves_metadata_and_media() {
        for tail in [&[][..], &[0; 4][..]] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("live.mov.kei-tmp");
            let original = crate::test_helpers::quicktime_user_data_movie(tail);
            fs::write(&path, &original).unwrap();
            apply_metadata_with_default_suffix(
                &path,
                &MetadataWrite {
                    rating: Some(3),
                    ..MetadataWrite::default()
                },
            )
            .unwrap();
            let rewritten = fs::read(&path).unwrap();
            for kind in [b"hdlr", b"name", b"mdat"] {
                let atom = |bytes: &[u8]| {
                    let start = bytes.windows(4).position(|value| value == kind).unwrap() - 4;
                    let size = u32::from_be_bytes(bytes[start..start + 4].try_into().unwrap());
                    bytes[start..start + usize::try_from(size).unwrap()].to_vec()
                };
                assert_eq!(atom(&rewritten), atom(&original), "{kind:?}");
            }
            assert_eq!(
                read_meta(&path)
                    .property_i32(xmp_ns::XMP, "Rating")
                    .unwrap()
                    .value,
                3
            );
            assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
        }
    }

    #[test]
    fn quicktime_user_data_terminator_does_not_allow_truncated_boxes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.mov");
        for tail in [&[0; 3][..], &[0, 0, 0, 1][..], &[0; 5][..]] {
            let original = crate::test_helpers::quicktime_user_data_movie(tail);
            fs::write(&path, &original).unwrap();
            assert!(
                apply_metadata_with_default_suffix(
                    &path,
                    &MetadataWrite {
                        rating: Some(3),
                        ..MetadataWrite::default()
                    }
                )
                .is_err()
            );
            assert_eq!(fs::read(&path).unwrap(), original);
            assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
        }
        for parent in [b"trak", b"meta", b"moov"] {
            let mut original = crate::test_helpers::quicktime_user_data_movie(&[0; 4]);
            let user_data = original
                .windows(4)
                .position(|value| value == b"udta")
                .unwrap();
            original[user_data..user_data + 4].copy_from_slice(parent);
            fs::write(&path, &original).unwrap();
            assert!(
                super::validate_movie_metadata_layout(&path).is_err(),
                "{parent:?}"
            );
        }
    }

    #[test]
    fn quicktime_layout_check_accepts_fullbox_and_rejects_invalid_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("movie.part");
        let mut bytes = crate::test_helpers::bare_track_meta_movie();
        let meta_type = bytes.windows(4).position(|value| value == b"meta").unwrap();
        bytes.splice(meta_type + 4..meta_type + 4, [0; 4]);
        for kind in [b"moov", b"trak", b"meta"] {
            let start = bytes.windows(4).position(|value| value == kind).unwrap() - 4;
            let size = u32::from_be_bytes(bytes[start..start + 4].try_into().unwrap());
            bytes[start..start + 4].copy_from_slice(&(size + 4).to_be_bytes());
        }
        fs::write(&path, &bytes).unwrap();
        super::validate_movie_metadata_layout(&path).unwrap();
        // A terminal size-zero media box is bounded by the file, not loaded.
        let mdat = bytes.windows(4).position(|value| value == b"mdat").unwrap() - 4;
        bytes[mdat..mdat + 4].copy_from_slice(&0u32.to_be_bytes());
        fs::write(&path, &bytes).unwrap();
        super::validate_movie_metadata_layout(&path).unwrap();
        bytes[mdat..mdat + 4].copy_from_slice(&u32::MAX.to_be_bytes());
        fs::write(&path, &bytes).unwrap();
        assert!(super::validate_movie_metadata_layout(&path).is_err());
        fs::write(&path, b"\0\0\0\x01moov").unwrap();
        assert!(super::validate_movie_metadata_layout(&path).is_err());
    }

    /// The toolkit saves a new file; the update keeps the source's mode.
    #[cfg(unix)]
    #[test]
    fn apply_metadata_jpeg_preserves_unix_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = test_tmp_dir("meta_tests");
        let path = fresh_jpeg(&dir, "mode.jpg");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(5),
                ..MetadataWrite::default()
            },
        )
        .unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_file(&path).ok();
    }

    #[test]
    fn apply_metadata_datetime_roundtrips() {
        let dir = test_tmp_dir("meta_tests");
        let path = fresh_jpeg(&dir, "dt.jpg");
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                datetime: Some("2024:06:15 10:00:00".to_string()),
                ..MetadataWrite::default()
            },
        )
        .unwrap();
        let probe = probe_exif(&path).unwrap();
        assert_eq!(
            probe.datetime_original.as_deref(),
            Some("2024-06-15T10:00:00")
        );
        fs::remove_file(&path).ok();
    }

    #[test]
    fn metadata_less_png_can_clear_embedded_rating() {
        let gps = GpsCoords {
            latitude: 37.5,
            longitude: -122.25,
            altitude: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rating.png");
        fs::write(&path, include_bytes!("../../../assets/logo3.png")).unwrap();
        let prepared = prepare_metadata_xmp_toolkit(
            &path,
            &MetadataWrite {
                datetime: Some("2024:06:15 10:00:00".to_string()),
                gps: Some(gps),
                rating: Some(4),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .unwrap();
        let owned = (*prepared.embedded_fields).clone();
        prepared.publish(&path).unwrap();
        assert_eq!(
            read_meta(&path)
                .property_i32(xmp_ns::XMP, "Rating")
                .unwrap()
                .value,
            4
        );

        let mut cleared_fields = crate::photo_metadata::EmbeddedMetadataFields::default();
        cleared_fields.rating.clone_from(&owned.rating);
        let caption = "caption ".repeat(512);
        let cleared = prepare_metadata_xmp_toolkit(
            &path,
            &MetadataWrite {
                datetime: Some("2024:06:15 10:00:00".to_string()),
                gps: Some(gps),
                description: Some(caption.clone()),
                prior_embedded: owned.clone(),
                clear_embedded: cleared_fields,
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .unwrap();
        cleared.publish(&path).unwrap();
        let meta = read_meta(&path);
        assert!(meta.property(xmp_ns::XMP, "Rating").is_none());
        assert!(meta.property(xmp_ns::EXIF, "GPSLatitude").is_some());
        assert_eq!(
            meta.localized_text(xmp_ns::DC, "description", None, "x-default")
                .unwrap()
                .0
                .value,
            caption
        );
    }

    #[test]
    fn png_with_trailing_bytes_is_refused_without_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trailing.png");
        let mut original = include_bytes!("../../../assets/logo3.png").to_vec();
        original.extend_from_slice(b"tail");
        fs::write(&path, &original).unwrap();

        let error = prepare_metadata_xmp_toolkit(
            &path,
            &MetadataWrite {
                rating: Some(4),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .err()
        .unwrap();
        assert!(super::super::is_lasting_refusal(&error), "{error:#}");
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

    #[test]
    fn png_with_bad_ancillary_crc_preserves_that_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad-crc.png");
        let mut original = include_bytes!("../../../assets/logo3.png").to_vec();
        let kind = original
            .windows(4)
            .position(|window| window == b"caBX")
            .unwrap();
        let chunk_start = kind - 4;
        let length = u32::from_be_bytes(original[chunk_start..kind].try_into().unwrap()) as usize;
        let chunk_end = kind + 4 + length + 4;
        original[kind + 4 + length] ^= 1;
        let bad_chunk = original[chunk_start..chunk_end].to_vec();
        fs::write(&path, &original).unwrap();

        prepare_metadata_xmp_toolkit(
            &path,
            &MetadataWrite {
                rating: Some(4),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .unwrap()
        .publish(&path)
        .unwrap();

        let rewritten = fs::read(&path).unwrap();
        let rewritten_kind = rewritten
            .windows(4)
            .position(|window| window == b"caBX")
            .unwrap();
        let rewritten_start = rewritten_kind - 4;
        let rewritten_length = u32::from_be_bytes(
            rewritten[rewritten_start..rewritten_kind]
                .try_into()
                .unwrap(),
        ) as usize;
        let rewritten_end = rewritten_kind + 4 + rewritten_length + 4;
        assert_eq!(&rewritten[rewritten_start..rewritten_end], bad_chunk);
        assert_eq!(
            read_meta(&path)
                .property_i32(xmp_ns::XMP, "Rating")
                .unwrap()
                .value,
            4
        );
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

    #[test]
    fn png_title_accepts_a_rating_without_reordering_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("title.png");
        let original = include_bytes!("../../../assets/logo3.png");
        fs::write(&path, original).unwrap();
        prepare_metadata_xmp_toolkit(
            &path,
            &MetadataWrite {
                title: Some("Existing title".into()),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .unwrap()
        .publish(&path)
        .unwrap();
        prepare_metadata_xmp_toolkit(
            &path,
            &MetadataWrite {
                rating: Some(5),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .unwrap()
        .publish(&path)
        .unwrap();
        let meta = read_meta(&path);
        assert_eq!(meta.property_i32(xmp_ns::XMP, "Rating").unwrap().value, 5);
        assert_eq!(
            meta.localized_text(xmp_ns::DC, "title", None, "x-default")
                .unwrap()
                .0
                .value,
            "Existing title"
        );
        let source = png_media_chunks(original);
        assert!(source.iter().any(|chunk| chunk[4..8] == *b"IDAT"));
        assert!(
            png_media_chunks(&fs::read(&path).unwrap()) == source,
            "every chunk but the XMP must keep its bytes and its order"
        );
    }

    /// Every chunk but kei's XMP, whole, in file order.
    fn png_media_chunks(bytes: &[u8]) -> Vec<&[u8]> {
        let mut rest = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n").unwrap();
        let mut chunks = Vec::new();
        while !rest.is_empty() {
            let length = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            let (chunk, after) = rest.split_at(length + 12);
            if !chunk[4..].starts_with(b"iTXtXML:com.adobe.xmp\0") {
                chunks.push(chunk);
            }
            rest = after;
        }
        chunks
    }

    /// Prepare a rewrite of `path` whose temporary copy `damage` changes, and
    /// check that it is refused for good with the photo left as it was.
    fn assert_damaged_rewrite_is_refused(
        path: &std::path::Path,
        damage: fn(&mut Vec<u8>),
        why: &str,
    ) {
        let original = fs::read(path).unwrap();
        super::after_toolkit_write(
            path,
            Box::new(move |_destination, temp| {
                let mut bytes = fs::read(temp).unwrap();
                damage(&mut bytes);
                fs::write(temp, bytes).unwrap();
            }),
        );
        let error = prepare_metadata_xmp_toolkit(
            path,
            &MetadataWrite {
                description: Some("Another caption".into()),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(path),
        )
        .err()
        .expect("a damaged rewrite must be refused");
        assert!(format!("{error:#}").contains(why), "{error:#}");
        assert!(super::super::is_lasting_refusal(&error), "{error:#}");
        assert_eq!(fs::read(path).unwrap(), original);
        assert!(embed_temp_entries(path.parent().unwrap(), ".meta-tmp").is_empty());
    }

    #[test]
    fn png_rewrite_with_damaged_image_data_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("damaged.png");
        fs::write(&path, include_bytes!("../../../assets/logo3.png")).unwrap();
        assert_damaged_rewrite_is_refused(
            &path,
            |bytes| {
                let idat = bytes
                    .windows(4)
                    .position(|window| window == b"IDAT")
                    .unwrap();
                bytes[idat + 4 + 100] ^= 1;
            },
            "PNG rewrite changed non-XMP chunk bytes",
        );
    }

    /// The XMP latitude and longitude in signed degrees, from `D,M.mH`.
    fn xmp_location(meta: &xmp_toolkit::XmpMeta) -> (f64, f64) {
        let degrees = |name, positive, negative| {
            let value = meta.property(xmp_ns::EXIF, name).unwrap().value;
            let (number, sign) = if let Some(number) = value.strip_suffix(positive) {
                (number, 1.0)
            } else {
                (value.strip_suffix(negative).unwrap(), -1.0)
            };
            let (degrees, minutes) = number.split_once(',').unwrap();
            sign * (degrees.parse::<f64>().unwrap() + minutes.parse::<f64>().unwrap() / 60.0)
        };
        (
            degrees("GPSLatitude", 'N', 'S'),
            degrees("GPSLongitude", 'E', 'W'),
        )
    }

    #[test]
    fn apply_metadata_gps_roundtrips() {
        const ALTITUDE: f64 = 9.250_123_456_789;
        const ALTITUDE_RATIONAL: &str = "2032686204/219746927";

        let dir = test_tmp_dir("meta_tests");
        let path = fresh_jpeg(&dir, "gps.jpg");
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                gps: Some(GpsCoords {
                    latitude: 37.7749,
                    longitude: -122.4194,
                    altitude: Some(ALTITUDE),
                }),
                ..MetadataWrite::default()
            },
        )
        .unwrap();
        let probe = probe_exif(&path).unwrap();
        assert!(probe.has_gps);
        let meta = read_meta(&path);
        assert_location(xmp_location(&meta), (37.7749, -122.4194));
        assert_location(native_location(&path), (37.7749, -122.4194));
        assert_eq!(
            meta.property(xmp_ns::EXIF, "GPSAltitude").unwrap().value,
            ALTITUDE_RATIONAL
        );

        let native = Metadata::new_from_path(&path).unwrap();
        let native_altitude = native
            .get_tag(&ExifTag::GPSAltitude(Vec::new()))
            .next()
            .and_then(|tag| match tag {
                ExifTag::GPSAltitude(values) => values.first(),
                _ => None,
            });
        assert_eq!(native_altitude, Some(&ur64(2_032_686_204, 219_746_927)));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn apply_metadata_description_roundtrips() {
        let dir = test_tmp_dir("meta_tests");
        let path = fresh_jpeg(&dir, "desc.jpg");
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                description: Some("Beach day".to_string()),
                ..MetadataWrite::default()
            },
        )
        .unwrap();
        let meta = read_meta(&path);
        let (desc, _lang) = meta
            .localized_text(xmp_ns::DC, "description", None, "x-default")
            .unwrap();
        assert_eq!(desc.value, "Beach day");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn apply_metadata_title_and_keywords_roundtrip() {
        let dir = test_tmp_dir("meta_tests");
        let path = fresh_jpeg(&dir, "tags.jpg");
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                title: Some("Vacation shot".to_string()),
                keywords: vec!["vacation".into(), "beach".into(), "Favorites".into()],
                ..MetadataWrite::default()
            },
        )
        .unwrap();
        let meta = read_meta(&path);
        let (title, _lang) = meta
            .localized_text(xmp_ns::DC, "title", None, "x-default")
            .unwrap();
        assert_eq!(title.value, "Vacation shot");
        let subjects: Vec<String> = meta
            .property_array(xmp_ns::DC, "subject")
            .map(|v| v.value)
            .collect();
        assert_eq!(subjects.len(), 3);
        assert!(subjects.contains(&"vacation".to_string()));
        assert!(subjects.contains(&"beach".to_string()));
        assert!(subjects.contains(&"Favorites".to_string()));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn apply_metadata_people_roundtrips() {
        let dir = test_tmp_dir("meta_tests");
        let path = fresh_jpeg(&dir, "people.jpg");
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                people: vec!["Alice".into(), "Bob".into()],
                ..MetadataWrite::default()
            },
        )
        .unwrap();
        let meta = read_meta(&path);
        let names: Vec<String> = meta
            .property_array(xmp_ns::IPTC_EXT, "PersonInImage")
            .map(|v| v.value)
            .collect();
        assert_eq!(names, vec!["Alice".to_string(), "Bob".to_string()]);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn apply_metadata_all_fields_single_pass() {
        let dir = test_tmp_dir("meta_tests");
        let path = fresh_jpeg(&dir, "all.jpg");
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                datetime: Some("2024:06:15 10:00:00".to_string()),
                offset_time_original: None,
                clear_datetime_offsets: false,
                rating: Some(5),
                gps: Some(GpsCoords {
                    latitude: 1.0,
                    longitude: 2.0,
                    altitude: None,
                }),
                title: Some("T".into()),
                description: Some("D".into()),
                keywords: vec!["k".into()],
                people: vec!["Alice".into()],
                ..MetadataWrite::default()
            },
        )
        .unwrap();
        let probe = probe_exif(&path).unwrap();
        assert_eq!(
            probe.datetime_original.as_deref(),
            Some("2024-06-15T10:00:00")
        );
        let meta = read_meta(&path);
        assert_location(xmp_location(&meta), (1.0, 2.0));
        assert_eq!(meta.property_i32(xmp_ns::XMP, "Rating").unwrap().value, 5);
        for (name, expected) in [("title", "T"), ("description", "D")] {
            let (value, _language) = meta
                .localized_text(xmp_ns::DC, name, None, "x-default")
                .unwrap();
            assert_eq!(value.value, expected, "{name}");
        }
        for (namespace, name, expected) in [
            (xmp_ns::DC, "subject", "k"),
            (xmp_ns::IPTC_EXT, "PersonInImage", "Alice"),
        ] {
            let values: Vec<_> = meta
                .property_array(namespace, name)
                .map(|value| value.value)
                .collect();
            assert_eq!(values, [expected], "{name}");
        }
        fs::remove_file(&path).ok();
    }

    #[test]
    fn apply_metadata_cleans_up_tmp_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("corrupt.jpg");
        fs::write(&path, b"not a jpeg").unwrap();
        let result = apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(3),
                ..MetadataWrite::default()
            },
        );
        assert!(result.is_err(), "corrupt file should fail metadata write");
        assert_eq!(fs::read(&path).unwrap(), b"not a jpeg");
        assert!(
            embed_temp_entries(dir.path(), ".meta-tmp").is_empty(),
            "the temporary copy must be cleaned up after a failed write"
        );
    }

    #[test]
    fn contract_metadata_embed_rewrite_requires_stable_input() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let path = fresh_jpeg(&dir, "concurrent_edit.jpg");
        let external = b"external edit".to_vec();

        let prepared = prepare_metadata_xmp_toolkit(
            &path,
            &MetadataWrite {
                rating: Some(3),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .unwrap();
        let result = prepared.publish_with(&path, |src, dst, expected, expected_replacement| {
            fs::write(dst, &external)?;
            publish_prepared_embed(src, dst, expected, expected_replacement)
        });

        let error = result.expect_err("a concurrent edit must block metadata publication");
        assert!(crate::download::file::classify_conditional_publish_error(&error).target_changed);
        assert_eq!(fs::read(&path).unwrap(), external);
        assert!(embed_temp_entries(&dir, ".meta-tmp").is_empty());
    }

    #[test]
    fn apply_metadata_dispatches_xmp_toolkit_on_extension_less_jpeg_part_file() {
        // Negative case: extension-less ≠ HEIF. A JPEG-bearing part file
        // must still route to XMP Toolkit and succeed.
        let dir = test_tmp_dir("meta_tests");
        let path = dir.join("BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB.kei-tmp");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, minimal_jpeg()).unwrap();
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(2),
                ..MetadataWrite::default()
            },
        )
        .expect("JPEG metadata write must succeed on .kei-tmp part file");
        let meta = read_meta(&path);
        assert_eq!(
            meta.property(xmp_ns::XMP, "Rating").map(|v| v.value),
            Some("2".to_string()),
        );
        fs::remove_file(&path).ok();
    }

    // ── Movie preservation (MOVIE_EMBED_REWRITE_PRESERVES_MEDIA) ───────

    /// QuickTime user data with native text items next to kei's XMP.
    fn quicktime_text_items_movie() -> Vec<u8> {
        let item = |kind: &[u8; 4], text: &str| {
            let mut body = u16::try_from(text.len()).unwrap().to_be_bytes().to_vec();
            body.extend_from_slice(&[0x15, 0xc7]);
            body.extend_from_slice(text.as_bytes());
            let mut bytes = u32::try_from(body.len() + 8)
                .unwrap()
                .to_be_bytes()
                .to_vec();
            bytes.extend_from_slice(kind);
            bytes.extend(body);
            bytes
        };
        let mut tail = item(b"\xa9nam", "Native title");
        tail.extend(item(b"\xa9des", "Native description"));
        tail.extend(item(b"\xa9day", "2001-01-01"));
        tail.extend(item(b"\xa9xyz", "+10.0000+020.0000/"));
        crate::test_helpers::quicktime_user_data_movie(&tail)
    }

    fn movie_fixtures() -> Vec<(&'static str, Vec<u8>)> {
        vec![
            (
                "apple-live.mov",
                include_bytes!("../../../tests/data/media/apple-live.mov").to_vec(),
            ),
            (
                "pattern.mov",
                include_bytes!("../../../tests/data/media/pattern.mov").to_vec(),
            ),
            (
                "pattern.mp4",
                include_bytes!("../../../tests/data/media/pattern.mp4").to_vec(),
            ),
            (
                "bare-track-meta.mov",
                crate::test_helpers::bare_track_meta_movie(),
            ),
            ("text-items.mov", quicktime_text_items_movie()),
            ("dated.mp4", dated_mp4()),
            ("preview-first.mov", preview_first_movie()),
            ("creator-tool.mov", creator_tool_movie()),
            ("copyright.mov", copyright_movie()),
        ]
    }

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut bytes = u32::try_from(body.len() + 8)
            .unwrap()
            .to_be_bytes()
            .to_vec();
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(body);
        bytes
    }

    /// pattern.mp4 with real `mvhd` creation and modification times.
    fn dated_mp4() -> Vec<u8> {
        let mut bytes = include_bytes!("../../../tests/data/media/pattern.mp4").to_vec();
        let mvhd = bytes.windows(4).position(|w| w == b"mvhd").unwrap() + 4;
        // 2023-01-02 and 2023-01-03, in seconds since 1904.
        bytes[mvhd + 4..mvhd + 8].copy_from_slice(&3_755_548_800_u32.to_be_bytes());
        bytes[mvhd + 8..mvhd + 12].copy_from_slice(&3_755_635_200_u32.to_be_bytes());
        bytes
    }

    /// Classic QuickTime: no `ftyp`, a `pnot` preview first.
    fn preview_first_movie() -> Vec<u8> {
        let movie = crate::test_helpers::bare_track_meta_movie();
        let ftyp = usize::try_from(u32::from_be_bytes(movie[..4].try_into().unwrap())).unwrap();
        [atom(b"pnot", &[0; 12]), movie[ftyp..].to_vec()].concat()
    }

    /// QuickTime movie whose XMP names a creator tool, which the toolkit
    /// mirrors into a new `Cr8r` atom.
    fn creator_tool_movie() -> Vec<u8> {
        let packet = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:CreatorTool="Editor 1.0"/></rdf:RDF></x:xmpmeta>"#;
        crate::test_helpers::quicktime_user_data_movie(&atom(b"XMP_", packet))
    }

    /// QuickTime movie with an ISO `cprt` atom, which the toolkit reconciles
    /// with `dc:rights`.
    fn copyright_movie() -> Vec<u8> {
        // version/flags, packed language "eng", then the text.
        crate::test_helpers::quicktime_user_data_movie(&atom(
            b"cprt",
            b"\0\0\0\0\x15\xc7(c) Someone\0",
        ))
    }

    fn every_movie_field() -> MetadataWrite {
        MetadataWrite {
            rating: Some(4),
            datetime: Some("2024:05:06 07:08:09".into()),
            offset_time_original: Some("+02:00".into()),
            gps: Some(GpsCoords {
                latitude: 1.5,
                longitude: 2.5,
                altitude: Some(3.0),
            }),
            title: Some("Title".into()),
            description: Some("Description".into()),
            keywords: vec!["one".into(), "two".into()],
            ..MetadataWrite::default()
        }
    }

    /// Independent top-level walk: (kind, offset, bytes) for every box.
    fn top_level_boxes(bytes: &[u8]) -> Vec<([u8; 4], usize, Vec<u8>)> {
        let mut boxes = Vec::new();
        let mut offset = 0;
        while offset + 8 <= bytes.len() {
            let size = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap());
            let size = match size {
                0 => bytes.len() - offset,
                1 => usize::try_from(u64::from_be_bytes(
                    bytes[offset + 8..offset + 16].try_into().unwrap(),
                ))
                .unwrap(),
                size => usize::try_from(size).unwrap(),
            };
            let kind = bytes[offset + 4..offset + 8].try_into().unwrap();
            boxes.push((kind, offset, bytes[offset..offset + size].to_vec()));
            offset += size;
        }
        boxes
    }

    fn atom_bytes(bytes: &[u8], kind: &[u8; 4]) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        let mut from = 0;
        while let Some(at) = bytes[from..].windows(4).position(|window| window == kind) {
            let start = from + at - 4;
            let size = u32::from_be_bytes(bytes[start..start + 4].try_into().unwrap());
            found.push(bytes[start..start + usize::try_from(size).unwrap()].to_vec());
            from = from + at + 4;
        }
        found
    }

    #[test]
    fn contract_movie_embed_rewrite_preserves_media_across_real_toolkit_rewrites() {
        for (name, original) in movie_fixtures() {
            for write in [
                MetadataWrite {
                    rating: Some(3),
                    ..MetadataWrite::default()
                },
                every_movie_field(),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join(format!("{name}.kei-tmp"));
                fs::write(&path, &original).unwrap();
                apply_metadata_with_default_suffix(&path, &write).unwrap();
                // A second, larger packet forces the toolkit to grow `moov` again.
                let mut again = write.clone();
                again.rating = Some(5);
                again.description = Some("A longer description ".repeat(200));
                apply_metadata_with_default_suffix(&path, &again).unwrap();
                let rewritten = fs::read(&path).unwrap();

                assert_eq!(
                    read_meta(&path)
                        .property_i32(xmp_ns::XMP, "Rating")
                        .unwrap()
                        .value,
                    5,
                    "{name}"
                );
                let media = |bytes: &[u8]| {
                    top_level_boxes(bytes)
                        .into_iter()
                        .filter(|(kind, _, _)| kind == b"mdat" || kind == b"ftyp")
                        .collect::<Vec<_>>()
                };
                assert_eq!(media(&rewritten), media(&original), "{name}: media moved");
                // Old `moov` bytes may survive inside `free`; inspect the live one.
                let live_moov = |bytes: &[u8]| {
                    let moov = top_level_boxes(bytes)
                        .into_iter()
                        .filter(|(kind, _, _)| kind == b"moov")
                        .collect::<Vec<_>>();
                    assert_eq!(moov.len(), 1, "{name}: one moov");
                    moov.into_iter().next().unwrap().2
                };
                let (before_moov, after_moov) = (live_moov(&original), live_moov(&rewritten));
                for kind in [
                    b"mvhd", b"trak", b"\xa9nam", b"\xa9des", b"\xa9day", b"\xa9xyz", b"name",
                ] {
                    assert_eq!(
                        atom_bytes(&after_moov, kind),
                        atom_bytes(&before_moov, kind),
                        "{name}: {kind:?}"
                    );
                }
                assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
            }
        }
    }

    #[test]
    fn contract_movie_embed_rewrite_preserves_media_refuses_damaged_rewrites() {
        type Damage = fn(&mut Vec<u8>);
        let damages: [(&str, Damage); 5] = [
            ("track handler (#947)", |bytes| {
                // The old `moov` may survive as `free` padding; damage the live one.
                let at = bytes
                    .windows(4)
                    .rposition(|window| window == b"mdta")
                    .unwrap();
                bytes[at..at + 4].copy_from_slice(&[0, 0, 1, 0xe7]);
            }),
            ("media byte", |bytes| {
                let at = bytes
                    .windows(15)
                    .position(|window| window == b"unchanged media")
                    .unwrap();
                bytes[at] ^= 1;
            }),
            ("media offset", |bytes| {
                let at = bytes
                    .windows(4)
                    .position(|window| window == b"mdat")
                    .unwrap()
                    - 4;
                bytes.splice(at..at, *b"\0\0\0\x08free");
            }),
            ("movie timescale", |bytes| {
                let mvhd = bytes
                    .windows(4)
                    .rposition(|window| window == b"mvhd")
                    .unwrap();
                // version/flags (4) + creation/modification times (8).
                bytes[mvhd + 4 + 12] ^= 1;
            }),
            ("native user data", |bytes| {
                let at = bytes
                    .windows(4)
                    .rposition(|window| window == b"kept")
                    .unwrap();
                bytes[at..at + 4].copy_from_slice(b"lost");
            }),
        ];
        for (label, damage) in damages {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("live.mov");
            let original = quicktime_text_items_movie();
            fs::write(&path, &original).unwrap();
            super::after_toolkit_write(
                &path,
                Box::new(move |_destination, temp| {
                    let mut bytes = fs::read(temp).unwrap();
                    damage(&mut bytes);
                    fs::write(temp, bytes).unwrap();
                }),
            );
            let error = match prepare_metadata_xmp_toolkit(
                &path,
                &every_movie_field(),
                ".meta-tmp",
                current_fingerprint(&path),
            ) {
                Ok(_) => panic!("{label}: damaged rewrite was accepted"),
                Err(error) => error,
            };
            assert!(
                error
                    .to_string()
                    .contains("Writing metadata into this video"),
                "{label}: {error:#}"
            );
            assert!(
                super::super::is_lasting_refusal(&error),
                "{label}: the same bytes would be refused again"
            );
            assert_eq!(fs::read(&path).unwrap(), original, "{label}");
            assert!(
                embed_temp_entries(dir.path(), ".meta-tmp").is_empty(),
                "{label}"
            );
        }
    }

    #[test]
    fn contract_movie_embed_rewrite_preserves_media_creator_tool_gains_cr8r() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("creator.mov");
        fs::write(&path, creator_tool_movie()).unwrap();
        apply_metadata_with_default_suffix(&path, &every_movie_field()).unwrap();
        let rewritten = fs::read(&path).unwrap();
        assert!(
            rewritten.windows(4).any(|w| w == b"Cr8r"),
            "the toolkit owns and wrote the creator atom"
        );
    }

    #[test]
    fn movie_check_reports_a_concurrent_edit_as_a_changed_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.mov");
        fs::write(&path, quicktime_text_items_movie()).unwrap();
        super::after_toolkit_write(
            &path,
            Box::new(|destination, _temp| {
                // An edit to the destination during the rewrite.
                let mut bytes = fs::read(destination).unwrap();
                let at = bytes
                    .windows(15)
                    .position(|w| w == b"unchanged media")
                    .unwrap();
                bytes[at] ^= 1;
                fs::write(destination, bytes).unwrap();
            }),
        );
        let error = match prepare_metadata_xmp_toolkit(
            &path,
            &every_movie_field(),
            ".meta-tmp",
            current_fingerprint(&path),
        ) {
            Ok(_) => panic!("an edited destination was accepted"),
            Err(error) => error,
        };
        assert!(
            crate::download::file::classify_conditional_publish_error(&error).target_changed,
            "{error:#}"
        );
        assert!(!super::super::is_lasting_refusal(&error));
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

    /// kei 0.10 to 0.26 wrote `kei:hidden` and three other provider values
    /// into the photo with `embed_xmp` on. The next metadata write removes
    /// them and keeps everything else.
    #[test]
    fn apply_metadata_removes_retired_kei_fields_from_a_jpeg() {
        let dir = test_tmp_dir("meta_retired_kei");
        let path = fresh_jpeg(&dir, "retired_kei.jpg");
        {
            let mut file = xmp_toolkit::XmpFile::new().unwrap();
            file.open_file(&path, xmp_toolkit::OpenFileOptions::default().for_update())
                .unwrap();
            file.put_xmp(&packet_with_retired_kei_fields()).unwrap();
            file.try_close().unwrap();
        }
        assert!(has_retired_kei_fields(&read_meta(&path)), "seeded");

        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(4),
                ..MetadataWrite::default()
            },
        )
        .expect("JPEG metadata update");

        let meta = read_meta(&path);
        assert!(!has_retired_kei_fields(&meta));
        assert_eq!(meta.property_i32(xmp_ns::XMP, "Rating").unwrap().value, 4);
        assert_eq!(
            meta.localized_text(xmp_ns::DC, "title", None, "x-default")
                .unwrap()
                .0
                .value,
            "Old title"
        );
        assert_eq!(
            meta.property(OTHER_APP_NS, "label").unwrap().value,
            "keep me"
        );
        fs::remove_file(&path).ok();
    }

    /// #1352: little_exif rejects a JPEG whose EXIF stores `SceneType` as a
    /// SHORT. kei still writes its XMP and keeps the camera's own capture
    /// date and the odd tag, and claims no native values.
    #[test]
    fn unreadable_native_exif_still_gets_xmp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scene.jpg");
        let original = crate::test_helpers::jpeg_with_short_scene_type();
        fs::write(&path, &original).unwrap();
        assert!(
            Metadata::new_from_vec(&original, little_exif::filetype::FileExtension::JPEG)
                .unwrap_err()
                .to_string()
                .contains("SceneType"),
            "fixture must be one little_exif rejects"
        );

        let prepared = prepare_metadata_xmp_toolkit(
            &path,
            &MetadataWrite {
                rating: Some(4),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .unwrap();
        assert_eq!(
            prepared.embedded_fields.native_gps,
            <[Option<String>; 6]>::default()
        );
        assert_eq!(prepared.embedded_fields.native_description, None);
        prepared.publish(&path).unwrap();

        let meta = read_meta(&path);
        assert_eq!(meta.property(xmp_ns::XMP, "Rating").unwrap().value, "4");
        let probe = probe_exif(&path).unwrap();
        assert_eq!(
            probe.datetime_original.as_deref(),
            Some("2019-05-04T03:02:01"),
            "the camera's capture date stays"
        );
        let rewritten = fs::read(&path).unwrap();
        assert!(
            rewritten
                .windows(4)
                .any(|entry| entry == [0x01, 0xa3, 0x03, 0x00]),
            "the SceneType entry is kept as the camera wrote it"
        );
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

    /// #1352: the toolkit copies a description into the EXIF block, where
    /// kei cannot remove it, so removing one is refused for good and the
    /// file is left as it is, never half cleared.
    #[test]
    fn unreadable_native_exif_refuses_to_remove_a_description() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scene.jpg");
        let original = crate::test_helpers::jpeg_with_short_scene_type();
        fs::write(&path, &original).unwrap();
        let mut write = MetadataWrite {
            rating: Some(2),
            ..MetadataWrite::default()
        };
        write.clear_embedded.description = Some("Beach day".into());

        let error =
            prepare_metadata_xmp_toolkit(&path, &write, ".meta-tmp", current_fingerprint(&path))
                .err()
                .expect("removing a description from unreadable EXIF is refused");
        assert!(
            super::super::prepared::is_lasting_refusal(&error),
            "{error:#}"
        );
        assert!(
            error
                .to_string()
                .contains("cannot read the file's EXIF metadata"),
            "{error:#}"
        );
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

    /// #1468: only the toolkit rejects a next-IFD offset past the end of the
    /// EXIF block, so its answer is a refusal, not a failure to try again.
    #[test]
    fn a_damaged_exif_offset_is_a_lasting_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("damaged.jpg");
        let original = crate::test_helpers::jpeg_with_bad_next_ifd_offset();
        fs::write(&path, &original).unwrap();
        let write = MetadataWrite {
            datetime: Some("2023-11-14T22:13:20".into()),
            ..MetadataWrite::default()
        };

        let error =
            prepare_metadata_xmp_toolkit(&path, &write, ".meta-tmp", current_fingerprint(&path))
                .err()
                .expect("the toolkit rejects the offset");
        assert!(format!("{error:#}").contains("Bad IFD offset"), "{error:#}");
        assert!(super::super::is_lasting_refusal(&error), "{error:#}");
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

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

    /// A toolkit rewrite of a real JPEG passes the structure check, and
    /// one that damages anything but metadata is refused for good, with
    /// the photo left as it was.
    #[test]
    fn jpeg_rewrites_keep_everything_but_metadata() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/media");
        for name in ["pattern.jpg", "metadata.jpg"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(name);
            fs::copy(fixture.join(name), &path).unwrap();
            let write = MetadataWrite {
                description: Some("A caption".into()),
                ..MetadataWrite::default()
            };
            apply_metadata(&path, &write, ".meta-tmp").unwrap();

            let original = fs::read(&path).unwrap();
            super::after_toolkit_write(
                &path,
                Box::new(|_destination, temp| {
                    let mut bytes = fs::read(temp).unwrap();
                    let last = bytes.len() - 3;
                    bytes[last] ^= 0xFF;
                    fs::write(temp, bytes).unwrap();
                }),
            );
            let write = MetadataWrite {
                description: Some("Another caption".into()),
                ..MetadataWrite::default()
            };
            let error = match prepare_metadata_xmp_toolkit(
                &path,
                &write,
                ".meta-tmp",
                current_fingerprint(&path),
            ) {
                Ok(_) => panic!("{name}: damaged rewrite was accepted"),
                Err(error) => error,
            };
            assert!(
                format!("{error:#}").contains("would change its image data"),
                "{name}: {error:#}"
            );
            assert!(super::super::is_lasting_refusal(&error), "{name}");
            assert_eq!(fs::read(&path).unwrap(), original, "{name}");
            assert!(
                embed_temp_entries(dir.path(), ".meta-tmp").is_empty(),
                "{name}"
            );
        }
    }

    /// A rewrite whose XMP the probe cannot read back is refused, since
    /// every later run would see the values as unwritten. The toolkit writes
    /// an XMP segment into this fuzzed JPEG, whose scan header is cut short,
    /// but cannot read the result.
    #[test]
    fn a_rewrite_kei_cannot_read_back_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cut.jpg");
        let original = fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/data/jpeg-rewrite/regression-unreadable-xmp.jpg"),
        )
        .unwrap();
        fs::write(&path, &original).unwrap();
        let write = MetadataWrite {
            title: Some("A title".into()),
            ..MetadataWrite::default()
        };
        let error = match prepare_metadata_xmp_toolkit(
            &path,
            &write,
            ".meta-tmp",
            current_fingerprint(&path),
        ) {
            Ok(_) => panic!("a rewrite kei cannot read back was accepted"),
            Err(error) => error,
        };
        assert!(
            format!("{error:#}").contains("could not read back what it wrote"),
            "{error:#}"
        );
        assert!(super::super::is_lasting_refusal(&error));
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

    /// A toolkit rewrite of a TIFF keeps its strip, wherever it puts it.
    #[test]
    fn tiff_rewrites_keep_their_image_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scan.tif");
        fs::write(
            &path,
            super::super::still_layout::tests::tiff(b"caption", 100, b"px", 2),
        )
        .unwrap();
        let write = MetadataWrite {
            description: Some("A much longer caption than before".into()),
            ..MetadataWrite::default()
        };
        apply_metadata(&path, &write, ".meta-tmp").unwrap();
        assert!(read_meta(&path).contains_property(xmp_ns::DC, "description"));
        let rewritten = fs::read(&path).unwrap();
        assert_eq!(&rewritten[tiff_strip(&rewritten)], b"px");

        assert_damaged_rewrite_is_refused(
            &path,
            |bytes| {
                let strip = tiff_strip(bytes);
                bytes[strip.start] ^= 1;
            },
            "would change its image data",
        );
    }

    /// Where a little-endian TIFF's first directory says its one strip is.
    fn tiff_strip(bytes: &[u8]) -> std::ops::Range<usize> {
        let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let directory = u32_at(4);
        let count = usize::from(u16::from_le_bytes([bytes[directory], bytes[directory + 1]]));
        let value = |tag: u16| {
            (0..count)
                .map(|index| directory + 2 + index * 12)
                .find(|&entry| bytes[entry..entry + 2] == tag.to_le_bytes())
                .map(|entry| u32_at(entry + 8))
                .unwrap()
        };
        let start = value(273);
        start..start + value(279)
    }
}
