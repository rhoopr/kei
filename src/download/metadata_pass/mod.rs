//! Metadata writes for copies kei already saved.
//!
//! The sync core decides which copies to visit and records the outcome.
//! This module builds each copy's payload from the catalog, plans the
//! embedded write against what the file already holds, and drives the
//! guarded writers in [`super::metadata`]. An embedded rewrite replaces the
//! media only while both the file and the prepared output still match the
//! fingerprints it was planned from; a sidecar is replaced only while it
//! still matches the writer's initial read.

mod planning;

use std::path::Path;

use chrono::{DateTime, FixedOffset};
use sha2::{Digest, Sha256};

use super::file::ExistingFileFingerprint;
use super::filter::MetadataPayload;
use crate::icloud::photos::PhotoAsset;
use crate::state::types::{EmbeddedMetadataFields, VersionSizeKey};

#[cfg(feature = "xmp")]
use planning::gps_from_payload;
pub(crate) use planning::{CaptureTimestampRepair, MetadataFlags};
use planning::{offset_time_original, plan_metadata_write_with_repair};

/// Which metadata the user enabled, and how to write it.
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    /// Fields written into the media file.
    pub(crate) embed: MetadataFlags,
    /// Fields written into the `.xmp` sidecar. A sidecar field not listed
    /// is left as it is, as an embedded one is.
    pub(crate) sidecar: MetadataFlags,
    pub(crate) repair: CaptureTimestampRepair,
    pub(crate) temp_suffix: String,
}

impl Settings {
    /// `None` when no metadata writer is enabled.
    // CONTRACT: METADATA_WRITES_REQUIRE_OPT_IN
    // Without an enabled writer there are no settings, so the pass never runs.
    pub(crate) fn from_config(
        metadata: &crate::config::MetadataConfig,
        repair: CaptureTimestampRepair,
        temp_suffix: &str,
    ) -> Option<Self> {
        metadata.writes_anything().then(|| Self {
            embed: metadata.embed,
            sidecar: metadata.sidecar,
            repair,
            temp_suffix: temp_suffix.to_owned(),
        })
    }

    /// Changes here make every saved copy's metadata worth checking again.
    ///
    /// Output that the v1 switches describe keeps the fingerprint those
    /// switches gave, so moving between the switches and the lists that
    /// write the same output does not re-check every copy.
    pub(crate) fn fingerprint(&self) -> String {
        let config = crate::config::MetadataConfig {
            embed: self.embed,
            sidecar: self.sidecar,
        };
        match planning::legacy_flag_bits(config) {
            Some(bits) => format!("{}:{bits}:{:?}", planning::POLICY_REVISION, self.repair),
            None => format!(
                "{}:embed={}:sidecar={}:{:?}",
                planning::POLICY_REVISION,
                self.embed.bits(),
                self.sidecar.bits(),
                self.repair
            ),
        }
    }

    fn embeds(&self) -> bool {
        !self.embed.is_empty()
    }

    pub(crate) fn writes_sidecar(&self) -> bool {
        !self.sidecar.is_empty()
    }
}

/// What to write for one saved copy.
pub(crate) struct Payload {
    /// The fields for the media file.
    embed: MetadataPayload,
    /// The fields for the sidecar.
    #[cfg_attr(
        not(feature = "xmp"),
        expect(dead_code, reason = "sidecars need the xmp feature")
    )]
    sidecar: MetadataPayload,
    /// `None` for a photo iCloud sent without a capture date: no capture
    /// date is written for it.
    created_local: Option<DateTime<FixedOffset>>,
    /// Identifies the values this payload writes, not the file's state.
    pub(crate) hash: String,
}

/// `base` with the keywords and people `fields` lists: the photo's own
/// keywords only with `KEYWORDS`, album names only with `ALBUMS`.
fn output_payload(
    base: &MetadataPayload,
    fields: MetadataFlags,
    albums: &[String],
) -> MetadataPayload {
    let mut payload = base.clone();
    if !fields.contains(MetadataFlags::KEYWORDS) {
        payload.keywords.clear();
    }
    payload.with_asset_groupings(
        albums,
        &[],
        (
            fields.contains(MetadataFlags::ALBUMS),
            fields.contains(MetadataFlags::PEOPLE),
        ),
    )
}

/// Build the payload for `rendition` of `asset`. `owned` are the embedded
/// fields kei wrote into this file before; only those may be cleared.
pub(crate) fn payload(
    settings: &Settings,
    asset: &PhotoAsset,
    rendition: &str,
    albums: &[String],
    owned: EmbeddedMetadataFields,
) -> anyhow::Result<Payload> {
    let version = VersionSizeKey::from_str(rendition)
        .ok_or_else(|| anyhow::anyhow!("Unknown rendition {rendition}"))?;
    let metadata = asset.metadata_arc(version);
    let mut base = MetadataPayload::from_metadata(&metadata);
    if settings.embed.contains(MetadataFlags::ORIENTATION) {
        let checksum = asset
            .versions()
            .iter()
            .find(|(key, _)| VersionSizeKey::from(*key) == version)
            .map(|(_, resource)| resource.checksum.to_string())
            .unwrap_or_default();
        base.original_orientation =
            crate::icloud::photos::metadata::original_orientation(&metadata, version, &checksum);
    }
    // The hash covers the catalog values with the groupings either output
    // adds, as one payload did before the outputs had separate lists. The
    // fingerprint covers which output takes which field.
    let both = settings.embed | settings.sidecar;
    let hashed = base.clone().with_asset_groupings(
        albums,
        &[],
        (
            both.contains(MetadataFlags::ALBUMS),
            both.contains(MetadataFlags::PEOPLE),
        ),
    );
    let created_local = asset.created_local();
    let mut digest = Sha256::new();
    digest.update(settings.fingerprint().as_bytes());
    digest.update(
        created_local
            .map_or_else(|| "undated".to_owned(), |created| created.to_rfc3339())
            .as_bytes(),
    );
    digest.update(serde_json::to_vec(&hashed)?);
    let mut embed = output_payload(&base, settings.embed, albums);
    embed.prior_embedded = owned;
    Ok(Payload {
        sidecar: output_payload(&base, settings.sidecar, albums),
        embed,
        created_local,
        hash: format!("{:x}", digest.finalize()),
    })
}

/// How a write ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome<T> {
    /// Written; carries the result.
    Written(T),
    /// The file already holds these values.
    Unchanged,
    /// The file changed after it was checked. Nothing was replaced.
    Changed,
    /// The write failed; retry later.
    Failed,
    /// The writer refused these bytes for their layout. Retrying the same
    /// bytes with the same values gives the same answer.
    Refused,
}

/// A prepared embedded rewrite, not yet published.
pub(crate) struct PreparedEmbed {
    prepared: super::metadata::PreparedMetadataFile,
    temp_identity: Option<crate::fs_util::FileIdentity>,
}

impl PreparedEmbed {
    /// SHA-256 of the bytes publication installs, which are the bytes of
    /// the temporary file.
    pub(crate) fn output_sha256(&self) -> String {
        super::core_io::hex(&self.prepared.output_fingerprint().sha256)
    }

    /// Size of the bytes publication installs.
    pub(crate) fn output_size(&self) -> u64 {
        self.prepared.output_fingerprint().size
    }

    /// The temporary file's identity once it was written, where the
    /// filesystem gives one.
    pub(crate) fn temp_identity(&self) -> Option<crate::fs_util::FileIdentity> {
        self.temp_identity
    }

    /// The embedded fields kei owns after publication, as JSON.
    pub(crate) fn fields_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string(&*self.prepared.embedded_fields)?)
    }
}

/// Whether `path`'s format takes embedded metadata at all.
pub(crate) fn embeds_into(settings: &Settings, path: &Path) -> bool {
    settings.embeds() && super::metadata::is_embed_writable_path(path)
}

/// A path beside `path` for an embedded rewrite's temporary file that
/// nothing is at now. The caller records it before [`prepare_embed`]
/// creates the file there.
pub(crate) async fn reserve_embed_temp(
    settings: &Settings,
    path: &Path,
) -> anyhow::Result<std::path::PathBuf> {
    let path = path.to_path_buf();
    let suffix = settings.temp_suffix.clone();
    tokio::task::spawn_blocking(move || super::metadata::free_embed_temp_path(&path, &suffix))
        .await?
}

/// An embedded rewrite planned from reading the file only. Preparing it
/// checks again that the file still has the bytes it was planned against.
pub(crate) struct PlannedEmbed {
    write: super::metadata::MetadataWrite,
    expected: ExistingFileFingerprint,
}

/// Plan an embedded rewrite of `path`, which must still have the `expected`
/// bytes, reading it only. `Written` when the rewrite would change the file.
/// `source_sha256` names the bytes kei downloaded, the only proof that the
/// file holds the untransformed original.
pub(crate) async fn plan_embed(
    settings: &Settings,
    path: &Path,
    expected: (u64, [u8; 32]),
    source_sha256: Option<&str>,
    payload: &Payload,
) -> Outcome<PlannedEmbed> {
    let request = embed_request(settings, expected, source_sha256, payload);
    let path = path.to_path_buf();
    let dispatcher = tracing::dispatcher::get_default(Clone::clone);
    tokio::task::spawn_blocking(move || {
        tracing::dispatcher::with_default(&dispatcher, || {
            match plan_embed_blocking(&path, &request) {
                Outcome::Written(write) => Outcome::Written(PlannedEmbed {
                    write,
                    expected: request.expected,
                }),
                Outcome::Unchanged => Outcome::Unchanged,
                Outcome::Changed => Outcome::Changed,
                Outcome::Failed => Outcome::Failed,
                Outcome::Refused => Outcome::Refused,
            }
        })
    })
    .await
    .unwrap_or_else(|error| {
        tracing::warn!(error = %error, "Metadata planning task panicked");
        Outcome::Failed
    })
}

/// Prepare a planned rewrite of `path` in a temporary file created at
/// `temp`.
pub(crate) async fn prepare_embed(
    path: &Path,
    planned: PlannedEmbed,
    temp: &Path,
) -> Outcome<PreparedEmbed> {
    let path = path.to_path_buf();
    let temp = temp.to_path_buf();
    let dispatcher = tracing::dispatcher::get_default(Clone::clone);
    tokio::task::spawn_blocking(move || {
        tracing::dispatcher::with_default(&dispatcher, || {
            prepare_embed_blocking(&path, planned, &temp)
        })
    })
    .await
    .unwrap_or_else(|error| {
        tracing::warn!(error = %error, "Metadata preparation task panicked");
        Outcome::Failed
    })
}

/// Whether an embedded rewrite of `path` would change it, without preparing
/// one: `Written(())` when it would. Reads the file only.
pub(crate) async fn embed_needed(
    settings: &Settings,
    path: &Path,
    expected: (u64, [u8; 32]),
    source_sha256: Option<&str>,
    payload: &Payload,
) -> Outcome<()> {
    let request = embed_request(settings, expected, source_sha256, payload);
    let path = path.to_path_buf();
    let dispatcher = tracing::dispatcher::get_default(Clone::clone);
    tokio::task::spawn_blocking(move || {
        tracing::dispatcher::with_default(&dispatcher, || {
            match plan_embed_blocking(&path, &request) {
                Outcome::Written(_) => Outcome::Written(()),
                Outcome::Unchanged => Outcome::Unchanged,
                Outcome::Changed => Outcome::Changed,
                Outcome::Failed => Outcome::Failed,
                Outcome::Refused => Outcome::Refused,
            }
        })
    })
    .await
    .unwrap_or_else(|error| {
        tracing::warn!(error = %error, "Metadata planning task panicked");
        Outcome::Failed
    })
}

fn embed_request(
    settings: &Settings,
    expected: (u64, [u8; 32]),
    source_sha256: Option<&str>,
    payload: &Payload,
) -> EmbedRequest {
    let expected = ExistingFileFingerprint {
        size: expected.0,
        sha256: expected.1,
    };
    let original_bytes =
        source_sha256.is_some_and(|source| super::core_io::hex(&expected.sha256) == source);
    EmbedRequest {
        expected,
        original_bytes,
        payload: payload.embed.clone(),
        created_local: payload.created_local,
        flags: settings.embed,
        repair: settings.repair,
    }
}

struct EmbedRequest {
    expected: ExistingFileFingerprint,
    original_bytes: bool,
    payload: MetadataPayload,
    created_local: Option<DateTime<FixedOffset>>,
    flags: MetadataFlags,
    repair: CaptureTimestampRepair,
}

/// The embedded write `request` asks of `path`, from reading it only.
fn plan_embed_blocking(
    path: &Path,
    request: &EmbedRequest,
) -> Outcome<super::metadata::MetadataWrite> {
    let EmbedRequest {
        original_bytes,
        payload,
        created_local,
        flags,
        repair,
        ..
    } = request;
    let repair_requested = matches!(repair, CaptureTimestampRepair::ReplaceWithCaptureLocal);
    let repair_offset = repair_requested
        .then(|| offset_time_original(payload))
        .flatten();
    if repair_requested && repair_offset.is_none() {
        tracing::warn!(path = %path.display(), "Capture timestamp repair has no usable offset; leaving the file as it is");
        return Outcome::Failed;
    }
    let mut probe = match super::metadata::probe_exif(path) {
        Ok(probe) => probe,
        Err(error) => {
            crate::support::metadata_error(path, "metadata_probe", &error, Some(false));
            tracing::warn!(path = %path.display(), error = %error, "Failed to read EXIF");
            #[cfg(feature = "xmp")]
            if super::heif::classify_heif_metadata_limit(&error) {
                return Outcome::Failed;
            }
            super::metadata::ExifProbe::default()
        }
    };
    if flags.contains(MetadataFlags::ORIENTATION) && payload.original_orientation.is_some() {
        // A checksum or filename alone does not prove the local pixels are the
        // original resource; require the exact downloaded bytes.
        probe.orientation_missing =
            *original_bytes && super::metadata::original_orientation_missing(path).unwrap_or(false);
    }
    let mut write =
        plan_metadata_write_with_repair(*flags, payload, created_local.as_ref(), *repair, &probe);
    // Set only when a capture date is known.
    if write.require_native_heif_capture_time
        && let Some(created_local) = created_local
    {
        let Some(expected_offset) = repair_offset else {
            return Outcome::Failed;
        };
        match probe.native_heif_capture_time_repair_required(created_local, &expected_offset) {
            Ok(Some(_)) => {
                write.datetime = Some(created_local.format("%Y:%m:%d %H:%M:%S").to_string());
                let millis = created_local.timestamp_subsec_millis();
                write.datetime_subseconds = (millis != 0).then(|| format!("{millis:03}"));
                write.offset_time_original = Some(expected_offset);
                write.clear_datetime_offsets = probe.has_any_datetime_offset();
            }
            Ok(None) => {}
            Err(reason) => {
                tracing::warn!(path = %path.display(), reason, "Cannot safely repair the native HEIF capture timestamp; leaving the file as it is");
                return Outcome::Failed;
            }
        }
    }
    crate::support::observe_metadata(
        path,
        "support_metadata_v1",
        serde_json::json!({
            "operation": "prepare",
            "source_fractional": created_local.is_some_and(|created| created.timestamp_subsec_nanos() != 0),
            "planned_fractional": write.datetime.as_ref().is_some_and(|v| v.contains('.')),
            "timestamp_planned": write.datetime.is_some()}),
    );
    if write.is_empty() {
        return Outcome::Unchanged;
    }
    Outcome::Written(write)
}

fn prepare_embed_blocking(
    path: &Path,
    planned: PlannedEmbed,
    temp: &Path,
) -> Outcome<PreparedEmbed> {
    let prepared = match super::metadata::prepare_metadata_with_expected_fingerprint(
        path,
        &planned.write,
        super::metadata::EmbedTemp::Reserved(temp),
        Some(planned.expected),
    ) {
        Ok(prepared) => prepared,
        Err(error) => {
            crate::support::metadata_error(path, "metadata_prepare", &error, Some(false));
            let disposition = super::file::classify_conditional_publish_error(&error);
            tracing::warn!(
                path = %path.display(),
                error = %format!("{error:#}"),
                retained_paths = ?disposition.retained_paths,
                "Failed to prepare metadata"
            );
            return if disposition.target_changed {
                Outcome::Changed
            } else if super::metadata::is_lasting_refusal(&error) {
                Outcome::Refused
            } else {
                Outcome::Failed
            };
        }
    };
    identify_prepared(
        path,
        prepared,
        super::metadata::PreparedMetadataFile::temp_identity,
    )
}

/// Record the prepared temporary file's identity. Only the temporary file,
/// not the media, is read here, so a failure says nothing about the media
/// and is never taken for a local edit: the rewrite fails, its file is
/// removed and it is retried next cycle.
fn identify_prepared(
    path: &Path,
    prepared: super::metadata::PreparedMetadataFile,
    identify: impl FnOnce(
        &super::metadata::PreparedMetadataFile,
    ) -> anyhow::Result<Option<crate::fs_util::FileIdentity>>,
) -> Outcome<PreparedEmbed> {
    match identify(&prepared) {
        Ok(temp_identity) => Outcome::Written(PreparedEmbed {
            prepared,
            temp_identity,
        }),
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                error = %format!("{error:#}"),
                "Could not identify a prepared metadata rewrite; it is retried next cycle"
            );
            Outcome::Failed
        }
    }
}

/// Install a prepared rewrite over `path` while it still has the bytes it
/// was prepared from. Returns the installed bytes' SHA-256.
pub(crate) async fn publish_embed(path: &Path, embed: PreparedEmbed) -> Outcome<String> {
    let target = path.to_path_buf();
    let published = tokio::task::spawn_blocking(move || embed.prepared.publish(&target)).await;
    match published {
        Ok(Ok(output)) => {
            if let Err(error) = crate::fs_util::fsync_parent_dir_async(path).await {
                tracing::warn!(path = %path.display(), error = %error, "Could not sync the folder after a metadata write");
                return Outcome::Failed;
            }
            crate::kill_point::reached("embedded-published-before-recorded");
            Outcome::Written(super::core_io::hex(&output.sha256))
        }
        Ok(Err(error)) => {
            crate::support::metadata_error(path, "metadata_publish", &error, None);
            let disposition = super::file::classify_conditional_publish_error(&error);
            tracing::warn!(
                path = %path.display(),
                error = %format!("{error:#}"),
                retained_paths = ?disposition.retained_paths,
                "Failed to publish metadata"
            );
            if disposition.target_changed {
                Outcome::Changed
            } else {
                Outcome::Failed
            }
        }
        Err(error) => {
            tracing::warn!(error = %error, "Metadata publication task panicked");
            Outcome::Failed
        }
    }
}

/// Write or update the `.xmp` sidecar next to `path`. Fields another tool
/// put in an existing sidecar stay; only kei's fields change.
#[cfg(feature = "xmp")]
pub(crate) async fn write_sidecar(
    settings: &Settings,
    path: &Path,
    source_sha256: Option<&str>,
    payload: &Payload,
) -> Outcome<()> {
    let media = path.to_path_buf();
    let source = source_sha256.map(ToOwned::to_owned);
    let plan_payload = payload.sidecar.clone();
    let fields = settings.sidecar;
    let created_local = payload.created_local;
    let planned = tokio::task::spawn_blocking(move || {
        plan_sidecar_write(
            &media,
            &plan_payload,
            fields,
            created_local.as_ref(),
            source.as_deref(),
        )
    })
    .await;
    let (write, source_error) = match planned {
        Ok(planned) => planned,
        Err(error) => {
            tracing::warn!(error = %error, "XMP sidecar planning task panicked");
            return Outcome::Failed;
        }
    };
    if let Some(error) = &source_error {
        crate::support::metadata_error(path, "source_gps", error, Some(false));
        tracing::warn!(path = %path.display(), error = %format!("{error:#}"), "Could not read the photo's GPS for its sidecar; will retry");
        return Outcome::Failed;
    }
    crate::support::observe_metadata(
        path,
        "support_metadata_v1",
        serde_json::json!({
            "operation": "sidecar",
            "source_fractional": created_local.is_some_and(|created| created.timestamp_subsec_nanos() != 0),
            "planned_fractional": write.datetime.as_ref().is_some_and(|v| v.contains('.')),
            "timestamp_planned": write.datetime.is_some()}),
    );
    match Box::pin(super::metadata::write_sidecar(
        path,
        &write,
        &settings.temp_suffix,
    ))
    .await
    {
        Ok(true) => Outcome::Written(()),
        Ok(false) => Outcome::Unchanged,
        Err(error) => {
            crate::support::metadata_error(path, "sidecar_write", &error, None);
            tracing::warn!(path = %path.display(), error = %format!("{error:#}"), "Failed to write XMP sidecar");
            Outcome::Failed
        }
    }
}

#[cfg(not(feature = "xmp"))]
pub(crate) async fn write_sidecar(
    _settings: &Settings,
    _path: &Path,
    _source_sha256: Option<&str>,
    _payload: &Payload,
) -> Outcome<()> {
    Outcome::Unchanged
}

/// The sidecar fields `fields` lists. Fields it does not list are left as
/// the sidecar holds them, neither written nor cleared. Source GPS facts are
/// read from the media on each attempt that writes the location. Native
/// horizontal accuracy needs the exact downloaded bytes and matching
/// coordinates.
#[cfg(feature = "xmp")]
fn plan_sidecar_write(
    path: &Path,
    payload: &MetadataPayload,
    fields: MetadataFlags,
    created_local: Option<&DateTime<FixedOffset>>,
    source_sha256: Option<&str>,
) -> (super::metadata::MetadataWrite, Option<anyhow::Error>) {
    let location = fields.contains(MetadataFlags::LOCATION);
    let (source_gps, mut source_error) = if location {
        match super::metadata::read_source_gps(path) {
            Ok(metadata) => (metadata, None),
            Err(error) => (super::metadata::SourceGpsMetadata::default(), Some(error)),
        }
    } else {
        (super::metadata::SourceGpsMetadata::default(), None)
    };
    // CONTRACT: XMP_GPS_ACCURACY_REQUIRES_MATCHING_LOCATION
    // Exact decoded-coordinate equality is conservative: rounding differences
    // omit accuracy rather than using proximity as evidence of the same fix.
    let accuracy_matches_location =
        source_gps
            .latitude
            .zip(source_gps.longitude)
            .is_some_and(|(latitude, longitude)| {
                payload.latitude == Some(latitude) && payload.longitude == Some(longitude)
            });
    // An earlier embed may have inserted these coordinates, so only the bytes
    // kei downloaded establish native provenance.
    let original_source = accuracy_matches_location
        && source_gps.horizontal_positioning_error.is_some()
        && source_sha256.is_some_and(|expected| {
            match super::file::fingerprint_regular_file_snapshot_blocking(path) {
                Ok(actual) => super::core_io::hex(&actual.fingerprint.sha256) == expected,
                Err(error) => {
                    source_error = Some(error);
                    false
                }
            }
        });
    let mut write = super::metadata::MetadataWrite {
        datetime: created_local.map(|created| created.format("%Y-%m-%dT%H:%M:%S%.f").to_string()),
        // An offset describes a timestamp; an undated photo has none.
        offset_time_original: created_local.and_then(|_| offset_time_original(payload)),
        gps_datetime: source_gps.datetime,
        gps_speed: source_gps.speed,
        gps_speed_ref: source_gps.speed_ref,
        gps_h_positioning_error: source_gps
            .horizontal_positioning_error
            .filter(|_| original_source),
        preserve_source_gps: source_error.is_some(),
        rating: payload.rating,
        gps: gps_from_payload(payload),
        ..super::metadata::MetadataWrite::default()
    };
    write.title.clone_from(&payload.title);
    write.description.clone_from(&payload.description);
    write.keywords.clone_from(&payload.keywords);
    write.people.clone_from(&payload.people);
    limit_sidecar_write(&mut write, fields);
    (write, source_error)
}

/// Drop the fields `fields` does not list from a sidecar write and mark
/// them untouched, so the writer neither sets nor clears them.
#[cfg(feature = "xmp")]
fn limit_sidecar_write(write: &mut super::metadata::MetadataWrite, fields: MetadataFlags) {
    if !fields.contains(MetadataFlags::CAPTURE_DATE) {
        write.datetime = None;
        write.datetime_subseconds = None;
        write.offset_time_original = None;
    }
    if !fields.contains(MetadataFlags::LOCATION) {
        write.gps = None;
        write.gps_datetime = None;
        write.gps_speed = None;
        write.gps_speed_ref = None;
        write.gps_h_positioning_error = None;
        write.preserve_source_gps = false;
    }
    if !fields.contains(MetadataFlags::RATING) {
        write.rating = None;
    }
    if !fields.contains(MetadataFlags::TITLE) {
        write.title = None;
    }
    if !fields.contains(MetadataFlags::DESCRIPTION) {
        write.description = None;
    }
    if !fields.intersects(MetadataFlags::KEYWORDS | MetadataFlags::ALBUMS) {
        write.keywords.clear();
    }
    if !fields.contains(MetadataFlags::PEOPLE) {
        write.people.clear();
    }
    write.untouched = MetadataFlags::all().difference(fields);
}

#[cfg(all(test, feature = "xmp"))]
mod tests {
    use super::*;
    use crate::test_helpers::{exif_with_source_gps, ur64};
    use chrono::TimeZone;

    /// A JPEG whose EXIF fixes 37.7 N, 122.4 W with a 1.5 m horizontal error.
    fn jpeg_with_location() -> Vec<u8> {
        use little_exif::exif_tag::ExifTag;
        let mut metadata = exif_with_source_gps();
        metadata.set_tag(ExifTag::GPSLatitudeRef("N".into()));
        metadata.set_tag(ExifTag::GPSLatitude(vec![
            ur64(37, 1),
            ur64(42, 1),
            ur64(0, 1),
        ]));
        metadata.set_tag(ExifTag::GPSLongitudeRef("W".into()));
        metadata.set_tag(ExifTag::GPSLongitude(vec![
            ur64(122, 1),
            ur64(24, 1),
            ur64(0, 1),
        ]));
        let mut bytes = vec![
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00,
            0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9,
        ];
        metadata
            .write_to_vec(&mut bytes, little_exif::filetype::FileExtension::JPEG)
            .unwrap();
        bytes
    }

    /// #1048: a prepared temporary file that cannot be identified, as when
    /// something removed it, fails the rewrite. The missing file is never
    /// read as a change to the media.
    #[test]
    fn an_unidentifiable_prepared_file_fails_without_marking_the_media_changed() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("IMG_0001.JPG");
        std::fs::write(&media, jpeg_with_location()).unwrap();
        let prepared = super::super::metadata::prepare_metadata_with_expected_fingerprint(
            &media,
            &super::super::metadata::MetadataWrite {
                rating: Some(4),
                ..Default::default()
            },
            super::super::metadata::EmbedTemp::Unique(".kei-tmp"),
            None,
        )
        .unwrap();
        let outcome = identify_prepared(&media, prepared, |_| {
            Err(std::io::Error::from(std::io::ErrorKind::NotFound).into())
        });
        assert!(matches!(outcome, Outcome::Failed));
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "the prepared file is removed and the media kept"
        );
        assert_eq!(std::fs::read(&media).unwrap(), jpeg_with_location());
    }

    #[test]
    fn contract_metadata_writes_require_opt_in_default_config_writes_nothing() {
        let off = crate::config::MetadataConfig::default();
        assert!(Settings::from_config(&off, CaptureTimestampRepair::Preserve, ".part").is_none());
        let rating = crate::config::MetadataConfig {
            embed: MetadataFlags::RATING,
            sidecar: MetadataFlags::empty(),
        };
        let settings =
            Settings::from_config(&rating, CaptureTimestampRepair::Preserve, ".part").unwrap();
        assert!(settings.embed.contains(MetadataFlags::RATING));
        assert!(!settings.writes_sidecar());
        // In a config_version = 1 file, album names alone enrich a writer;
        // they do not enable one.
        let albums =
            crate::config::MetadataConfig::from_switches(crate::config::MetadataSwitches {
                include_albums: true,
                include_people: true,
                ..crate::config::MetadataSwitches::default()
            });
        assert!(
            Settings::from_config(&albums, CaptureTimestampRepair::Preserve, ".part").is_none()
        );
        // A sidecar-only list writes sidecars and leaves media bytes alone.
        let sidecar = crate::config::MetadataConfig {
            embed: MetadataFlags::empty(),
            sidecar: MetadataFlags::RATING,
        };
        let settings =
            Settings::from_config(&sidecar, CaptureTimestampRepair::Preserve, ".part").unwrap();
        assert!(!settings.embeds());
        assert!(settings.writes_sidecar());
    }

    #[test]
    fn contract_xmp_gps_accuracy_requires_matching_location_and_downloaded_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        let bytes = jpeg_with_location();
        std::fs::write(&path, &bytes).unwrap();
        let downloaded = super::super::core_io::hex(&{
            use sha2::Digest;
            Sha256::digest(&bytes).into()
        });
        let source = super::super::metadata::read_source_gps(&path).unwrap();
        let payload = |latitude, longitude| MetadataPayload {
            latitude: Some(latitude),
            longitude: Some(longitude),
            ..MetadataPayload::default()
        };
        let created = FixedOffset::east_opt(0)
            .unwrap()
            .with_ymd_and_hms(2024, 6, 15, 10, 0, 0)
            .unwrap();
        let (latitude, longitude) = (source.latitude.unwrap(), source.longitude.unwrap());

        let (write, error) = plan_sidecar_write(
            &path,
            &payload(latitude, longitude),
            MetadataFlags::LEGACY_SIDECAR,
            Some(&created),
            Some(&downloaded),
        );
        assert!(error.is_none());
        assert!(write.gps_h_positioning_error.is_some());

        // Coordinates that differ from the file's fix carry no accuracy.
        let (write, _) = plan_sidecar_write(
            &path,
            &payload(latitude + 0.001, longitude),
            MetadataFlags::LEGACY_SIDECAR,
            Some(&created),
            Some(&downloaded),
        );
        assert!(write.gps_h_positioning_error.is_none());

        // Without the downloaded bytes, kei cannot tell its own embed from the camera's.
        let (write, _) = plan_sidecar_write(
            &path,
            &payload(latitude, longitude),
            MetadataFlags::LEGACY_SIDECAR,
            Some(&created),
            None,
        );
        assert!(write.gps_h_positioning_error.is_none());
        let (write, _) = plan_sidecar_write(
            &path,
            &payload(latitude, longitude),
            MetadataFlags::LEGACY_SIDECAR,
            Some(&created),
            Some(&"0".repeat(64)),
        );
        assert!(write.gps_h_positioning_error.is_none());
    }

    /// Each output gets the keywords its list names: the photo's own with
    /// `keywords`, album names with `albums`, both, or neither.
    #[test]
    fn each_output_gets_only_the_keywords_it_lists() {
        let base = MetadataPayload {
            keywords: vec!["coast".into()],
            ..MetadataPayload::default()
        };
        let albums = ["Trip".to_owned()];
        for (fields, expected) in [
            (MetadataFlags::KEYWORDS, vec!["coast"]),
            (MetadataFlags::ALBUMS, vec!["Trip"]),
            (
                MetadataFlags::KEYWORDS | MetadataFlags::ALBUMS,
                vec!["coast", "Trip"],
            ),
            (MetadataFlags::RATING, vec![]),
        ] {
            assert_eq!(
                output_payload(&base, fields, &albums).keywords,
                expected,
                "{fields:?}"
            );
        }
    }

    /// A sidecar field the list leaves out is neither written nor cleared,
    /// and the media's GPS is not even read for it.
    #[test]
    fn a_sidecar_writes_only_the_fields_it_lists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        std::fs::write(&path, jpeg_with_location()).unwrap();
        let payload = MetadataPayload {
            latitude: Some(37.7),
            longitude: Some(-122.4),
            rating: Some(5),
            title: Some("Bridge".into()),
            description: Some("Fog".into()),
            keywords: vec!["coast".into()],
            ..MetadataPayload::default()
        };
        let created = FixedOffset::east_opt(0)
            .unwrap()
            .with_ymd_and_hms(2024, 6, 15, 10, 0, 0)
            .unwrap();
        let without_location = MetadataFlags::LEGACY_SIDECAR.difference(MetadataFlags::LOCATION);
        let (write, error) =
            plan_sidecar_write(&path, &payload, without_location, Some(&created), None);
        assert!(error.is_none());
        assert!(write.gps.is_none());
        assert!(write.gps_datetime.is_none());
        assert!(write.gps_h_positioning_error.is_none());
        assert!(!write.preserve_source_gps);
        assert!(write.untouched.contains(MetadataFlags::LOCATION));
        assert_eq!(write.rating, Some(5));
        assert!(write.datetime.is_some());
        assert_eq!(write.title.as_deref(), Some("Bridge"));

        let (write, _) =
            plan_sidecar_write(&path, &payload, MetadataFlags::RATING, Some(&created), None);
        assert_eq!(write.rating, Some(5));
        assert!(write.datetime.is_none() && write.title.is_none() && write.description.is_none());
        assert!(write.keywords.is_empty());
        assert!(write.untouched.contains(
            MetadataFlags::CAPTURE_DATE
                | MetadataFlags::TITLE
                | MetadataFlags::DESCRIPTION
                | MetadataFlags::KEYWORDS
                | MetadataFlags::ALBUMS
        ));
        assert!(!write.untouched.contains(MetadataFlags::RATING));
    }
}
