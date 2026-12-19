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

use sha2::{Digest, Sha256};

use super::file::ExistingFileFingerprint;
use super::filter::MetadataPayload;
use crate::icloud::photos::PhotoAsset;
use crate::photo_metadata::EmbeddedMetadataFields;
use crate::types::AssetVersionSize;

use planning::gps_from_payload;
pub(crate) use planning::{CaptureTimestampRepair, MetadataFlags, current_fingerprint};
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
    /// A fingerprint saved in the pre-v0.30 switch encoding is read through
    /// [`planning::current_fingerprint`].
    pub(crate) fn fingerprint(&self) -> String {
        let config = crate::config::MetadataConfig {
            embed: self.embed,
            sidecar: self.sidecar,
        };
        planning::fingerprint_of(
            planning::POLICY_REVISION,
            config,
            format!("{:?}", self.repair),
        )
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
    created_local: Option<crate::dates::LocalTime>,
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
/// fields kei wrote into this file before; only those may be cleared. `key`
/// is the saved settings fingerprint the payload's hash is made from.
pub(crate) fn payload(
    (settings, key): (&Settings, &str),
    asset: &PhotoAsset,
    rendition: &str,
    albums: &[String],
    owned: EmbeddedMetadataFields,
) -> anyhow::Result<Payload> {
    let version = AssetVersionSize::from_str(rendition)
        .ok_or_else(|| anyhow::anyhow!("Unknown rendition {rendition}"))?;
    let metadata = asset.metadata_arc();
    let mut base = MetadataPayload::from_metadata(&metadata);
    if settings.embed.contains(MetadataFlags::ORIENTATION) {
        let checksum = asset
            .versions()
            .iter()
            .find(|(key, _)| *key == version)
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
    digest.update(key.as_bytes());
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
    /// Not written now and still due: a file an interrupted replacement
    /// left beside it blocks replacing it.
    #[cfg_attr(
        not(feature = "xmp"),
        expect(dead_code, reason = "only the sidecar writer defers")
    )]
    Deferred,
}

/// A prepared embedded rewrite, not yet published.
pub(crate) struct PreparedEmbed {
    prepared: super::metadata::PreparedMetadataFile,
    temp_identity: Option<crate::fs_util::FileIdentity>,
    /// The temporary file, opened below the download folder; kept until
    /// publication, as a download keeps its `.part` file.
    temp: crate::fs_util::ConfinedPath,
}

impl PreparedEmbed {
    /// SHA-256 of the bytes publication installs, which are the bytes of
    /// the temporary file.
    pub(crate) fn output_sha256(&self) -> String {
        data_encoding::HEXLOWER.encode(&self.prepared.output_fingerprint().sha256)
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

/// A path beside the copy at `path` for an embedded rewrite's temporary
/// file that nothing is at now, opened below the download folder `root`.
/// The caller records it before [`prepare_embed`] creates the file there.
// CONTRACT: PUBLISH_STAYS_BELOW_DOWNLOAD_FOLDER
// No folder between `root` and the copy is followed when it is a link, so
// the temporary file is created through the copy's own folder.
pub(crate) async fn reserve_embed_temp(
    settings: &Settings,
    root: &Path,
    path: &Path,
) -> anyhow::Result<crate::fs_util::ConfinedPath> {
    use crate::fs_util::{ConfinedPath, ConfinedRoot, linked_folder_context};

    let (root, path) = (root.to_path_buf(), path.to_path_buf());
    let suffix = settings.temp_suffix.clone();
    tokio::task::spawn_blocking(move || {
        let copy = ConfinedPath::open(&root, &path, ConfinedRoot::Trusted).map_err(|error| {
            linked_folder_context(error, &root, &path, "write metadata into files")
        })?;
        let temp = super::metadata::free_embed_temp_path(&path, &suffix)?;
        Ok(copy.sibling(&temp)?)
    })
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
                Outcome::Deferred => Outcome::Deferred,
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
/// `temp`, which was opened below the download folder.
pub(crate) async fn prepare_embed(
    path: &Path,
    planned: PlannedEmbed,
    temp: crate::fs_util::ConfinedPath,
) -> Outcome<PreparedEmbed> {
    let path = path.to_path_buf();
    let dispatcher = tracing::dispatcher::get_default(Clone::clone);
    tokio::task::spawn_blocking(move || {
        tracing::dispatcher::with_default(&dispatcher, || {
            prepare_embed_blocking(&path, planned, temp)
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
                Outcome::Deferred => Outcome::Deferred,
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
    let original_bytes = source_sha256
        .is_some_and(|source| data_encoding::HEXLOWER.encode(&expected.sha256) == source);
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
    created_local: Option<crate::dates::LocalTime>,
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
        tracing::warn!(path = %path.display(), "--repair-capture-timestamps skipped this photo because iCloud has no time zone for it; kei leaves the file as it is");
        return Outcome::Failed;
    }
    let mut probe = match super::metadata::probe_exif(path) {
        Ok(probe) => probe,
        Err(error) => {
            crate::support::metadata_error(path, "metadata_probe", &error, Some(false));
            tracing::warn!(path = %path.display(), error = %error, "Could not read the photo's existing EXIF metadata");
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
    if let Some(found) = probe.heif_exif_rejected_by_little_exif() {
        // #1352: one line for what an unreadable HEIC EXIF block leaves out,
        // and none when the settings or the photo would not have had it
        // written anyway.
        let dated = flags.contains(MetadataFlags::CAPTURE_DATE) && created_local.is_some();
        let repair_skipped = repair_requested && dated && found.has_capture_date;
        let left_out = [
            ("capture date", dated && !found.has_capture_date),
            (
                "location",
                flags.contains(MetadataFlags::LOCATION)
                    && gps_from_payload(payload).is_some()
                    && !found.has_location,
            ),
        ]
        .into_iter()
        .filter_map(|(field, skipped)| skipped.then_some(field))
        .collect::<Vec<_>>()
        .join(" or ");
        let what = match (repair_skipped, left_out.is_empty()) {
            (false, true) => None,
            (true, true) => Some(
                "--repair-capture-timestamps did not fix the capture time of this photo".to_owned(),
            ),
            (false, false) => Some(format!("Not adding the {left_out} to this photo")),
            (true, false) => Some(format!(
                "--repair-capture-timestamps did not fix the capture time of this photo, and kei is not adding its {left_out}"
            )),
        };
        if let Some(what) = what {
            let next = if write.is_empty() {
                "The file is left as it is"
            } else {
                "kei still writes the other metadata"
            };
            tracing::info!(path = %path.display(), "{what}: kei cannot read its EXIF metadata. {next}; no action is needed");
        }
    }
    // Set only when a capture date is known.
    if write.require_native_heif_capture_time
        && let Some(created_local) = created_local
    {
        let Some(expected_offset) = repair_offset else {
            return Outcome::Failed;
        };
        match probe.native_heif_capture_time_repair_required(created_local, &expected_offset) {
            Ok(Some(_)) => {
                write.datetime = Some(created_local.exif_date_time());
                let millis = created_local.subsec_millis();
                write.datetime_subseconds = (millis != 0).then(|| format!("{millis:03}"));
                write.offset_time_original = Some(expected_offset);
                write.clear_datetime_offsets = probe.has_any_datetime_offset();
            }
            Ok(None) => {}
            Err(reason) => {
                tracing::warn!(path = %path.display(), reason, "Could not safely fix the capture time in this HEIC photo; kei leaves the file as it is");
                return Outcome::Failed;
            }
        }
    }
    crate::support::observe_metadata(
        path,
        "support_metadata_v1",
        serde_json::json!({
            "operation": "prepare",
            "source_fractional": created_local.is_some_and(|created| created.subsec_nanos() != 0),
            "planned_fractional": write.datetime.as_ref().is_some_and(|v| v.contains('.')),
            "timestamp_planned": write.datetime.is_some()}),
    );
    // #1352: XMP Toolkit stores a location and caption in the photo's
    // native EXIF block too. When little_exif cannot read that block, kei
    // could never remove them later, so it does not add them.
    #[cfg(feature = "xmp")]
    if (write.has_location() || write.description.is_some())
        && super::metadata::native_exif_unreadable(path)
    {
        write.clear_location();
        write.description = None;
        if write.is_empty() {
            tracing::info!(path = %path.display(), "Not adding the location or caption to this photo: kei cannot read its EXIF metadata, so it could not remove them later. The file is left as it is; no action is needed");
        } else {
            tracing::info!(path = %path.display(), "Not adding the location or caption to this photo: kei cannot read its EXIF metadata, so it could not remove them later. kei still writes the other metadata; no action is needed");
        }
    }
    if write.is_empty() {
        return Outcome::Unchanged;
    }
    Outcome::Written(write)
}

#[cfg(test)]
pub(crate) type BeforePrepareHook = Box<dyn FnOnce(&Path) + Send>;
/// Test hooks keyed by media path. Each runs once, after the visit planned an
/// embedded rewrite and before the writer reads the file, so sync-level tests
/// can change the copy in that window.
#[cfg(test)]
static BEFORE_PREPARE: std::sync::Mutex<Vec<(std::path::PathBuf, BeforePrepareHook)>> =
    std::sync::Mutex::new(Vec::new());

/// Run `hook(path)` before the next embedded rewrite of `path` is prepared.
#[cfg(all(test, feature = "xmp"))]
pub(crate) fn before_prepare(path: &Path, hook: BeforePrepareHook) {
    BEFORE_PREPARE
        .lock()
        .unwrap()
        .push((path.to_path_buf(), hook));
}

fn prepare_embed_blocking(
    path: &Path,
    planned: PlannedEmbed,
    temp: crate::fs_util::ConfinedPath,
) -> Outcome<PreparedEmbed> {
    #[cfg(test)]
    {
        let hook = {
            let mut hooks = BEFORE_PREPARE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            hooks
                .iter()
                .position(|(hooked, _)| hooked == path)
                .map(|index| hooks.remove(index).1)
        };
        if let Some(hook) = hook {
            hook(path);
        }
    }
    let prepared = match super::metadata::prepare_metadata_with_expected_fingerprint(
        path,
        &planned.write,
        super::metadata::EmbedTemp::Reserved(&temp),
        planned.expected,
    ) {
        Ok(prepared) => prepared,
        Err(error) => {
            crate::support::metadata_error(path, "metadata_prepare", &error, Some(false));
            let disposition = super::file::classify_conditional_publish_error(&error);
            let (outcome, message) = if disposition.target_changed {
                (
                    Outcome::Changed,
                    "Did not write metadata into the file because it changed or kei could not check it; kei leaves it as it is and counts it as locally modified",
                )
            } else if super::metadata::is_lasting_refusal(&error) {
                (
                    Outcome::Refused,
                    "Could not write metadata into the file, so it is left unchanged; kei tries again only after the photo's iCloud details, the metadata settings or the kei version change",
                )
            } else {
                (
                    Outcome::Failed,
                    "Could not write metadata into the file, so it is left unchanged; kei tries again on the next sync",
                )
            };
            tracing::warn!(
                path = %path.display(),
                error = %format!("{error:#}"),
                retained_paths = ?disposition.retained_paths,
                "{message}"
            );
            return outcome;
        }
    };
    let temp_identity = prepared.temp_identity();
    Outcome::Written(PreparedEmbed {
        prepared,
        temp_identity,
        temp,
    })
}

/// Install a prepared rewrite over `path` while it still has the bytes it
/// was prepared from. Returns the installed bytes' SHA-256.
pub(crate) async fn publish_embed(path: &Path, embed: PreparedEmbed) -> Outcome<String> {
    let target = path.to_path_buf();
    let published = tokio::task::spawn_blocking(move || {
        // CONTRACT: PUBLISH_STAYS_BELOW_DOWNLOAD_FOLDER
        // Checked again just before publication: no folder on the way
        // became a link, and the prepared file is still the one written.
        let still_below = match embed.temp_identity {
            Some(identity) => embed.temp.validate_identity(identity).map(drop),
            None => embed.temp.open_regular().map(drop),
        };
        if let Err(error) = still_below {
            // Not removed by its path, which may now lead elsewhere; the
            // recorded receipt lets a later visit remove it.
            embed.prepared.keep_temp();
            // Not wrapped as an `io::Error`: a `NotFound` from this check
            // (a folder moved or replaced) would read as a changed copy, but
            // the copy is untouched and the write stays owed.
            return Err(anyhow::anyhow!(
                "A folder on the way to the file changed while kei updated its metadata: {error}"
            ));
        }
        // Published through the folder the temporary file was created in,
        // opened from the download folder: no folder on the way is looked
        // up by path again.
        let output = embed.prepared.publish_through(&embed.temp, &target)?;
        Ok((output, embed.temp.sync_folder()))
    })
    .await;
    match published {
        Ok(Ok((output, synced))) => {
            if let Err(error) = synced {
                tracing::warn!(path = %path.display(), error = %error, "Could not flush the folder to disk after writing metadata");
                return Outcome::Failed;
            }
            crate::kill_point::reached("embedded-published-before-recorded");
            Outcome::Written(data_encoding::HEXLOWER.encode(&output.sha256))
        }
        Ok(Err(error)) => {
            crate::support::metadata_error(path, "metadata_publish", &error, None);
            let disposition = super::file::classify_conditional_publish_error(&error);
            let (outcome, message) = if disposition.read_only {
                (
                    Outcome::Failed,
                    "Did not save the metadata changes into the file because it became read-only; kei leaves it as it is until it is writable again",
                )
            } else if disposition.target_changed {
                (
                    Outcome::Changed,
                    "Could not save the metadata changes into the file because it changed or kei could not check it; kei counts it as locally modified",
                )
            } else {
                (
                    Outcome::Failed,
                    "Could not save the metadata changes into the file; kei tries again on the next sync",
                )
            };
            tracing::warn!(
                path = %path.display(),
                error = %format!("{error:#}"),
                retained_paths = ?disposition.retained_paths,
                "{message}"
            );
            outcome
        }
        Err(error) => {
            tracing::warn!(error = %error, "Metadata publication task panicked");
            Outcome::Failed
        }
    }
}

/// Write or update the `.xmp` sidecar next to `path`. Fields another tool
/// put in an existing sidecar stay; only kei's fields change.
/// `root` is the download folder `path` is below.
#[cfg(feature = "xmp")]
pub(crate) async fn write_sidecar(
    settings: &Settings,
    root: &Path,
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
            "source_fractional": created_local.is_some_and(|created| created.subsec_nanos() != 0),
            "planned_fractional": write.datetime.as_ref().is_some_and(|v| v.contains('.')),
            "timestamp_planned": write.datetime.is_some()}),
    );
    match Box::pin(super::metadata::write_sidecar(
        root,
        path,
        &write,
        &settings.temp_suffix,
    ))
    .await
    {
        Ok(true) => Outcome::Written(()),
        Ok(false) => Outcome::Unchanged,
        // Recovery already warned about the file beside it.
        Err(error) if error.is::<super::metadata::SidecarReplacementBlocked>() => {
            tracing::debug!(path = %path.display(), error = %format!("{error:#}"), "XMP sidecar update waits");
            Outcome::Deferred
        }
        Err(error) => {
            crate::support::metadata_error(path, "sidecar_write", &error, None);
            tracing::warn!(path = %path.display(), error = %format!("{error:#}"), "Could not write the XMP sidecar; kei tries again on the next sync");
            Outcome::Failed
        }
    }
}

#[cfg(not(feature = "xmp"))]
pub(crate) async fn write_sidecar(
    _settings: &Settings,
    _root: &Path,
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
    created_local: Option<&crate::dates::LocalTime>,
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
                Ok(actual) => {
                    data_encoding::HEXLOWER.encode(&actual.fingerprint.sha256) == expected
                }
                Err(error) => {
                    source_error = Some(error);
                    false
                }
            }
        });
    let mut write = super::metadata::MetadataWrite {
        datetime: created_local.map(|created| created.xmp_date_time()),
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
        write.clear_location();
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

    /// The saved metadata hash includes the capture time as text. These
    /// values were computed by kei before it moved from chrono to jiff, so a
    /// library upgraded in place sees the same hash and owes no metadata
    /// rewrite.
    #[test]
    fn payload_hash_matches_what_kei_saved_before_jiff() {
        let config = crate::config::MetadataConfig {
            embed: MetadataFlags::RATING,
            sidecar: MetadataFlags::empty(),
        };
        let settings =
            Settings::from_config(&config, CaptureTimestampRepair::Preserve, ".part").unwrap();
        let hash = |fields: serde_json::Value| {
            let asset = crate::icloud::photos::asset::PhotoAsset::new(
                serde_json::json!({"recordName": "M1"}),
                serde_json::json!({"recordName": "A1", "fields": fields}),
            );
            payload(
                (&settings, "key"),
                &asset,
                "original",
                &[],
                EmbeddedMetadataFields::default(),
            )
            .unwrap()
            .hash
        };
        let hashes = [
            // Milliseconds at +05:30.
            hash(serde_json::json!({
                "assetDate": {"value": 1_736_937_000_629.0_f64},
                "timeZoneOffset": {"value": 19_800},
            })),
            // A whole second at UTC.
            hash(serde_json::json!({
                "assetDate": {"value": 1_736_937_000_000.0_f64},
                "timeZoneOffset": {"value": 0},
            })),
            // Half a second at -05:00.
            hash(serde_json::json!({
                "assetDate": {"value": 1_736_937_000_500.0_f64},
                "timeZoneOffset": {"value": -18_000},
            })),
            // Before 1970, with an offset in seconds.
            hash(serde_json::json!({
                "assetDate": {"value": -1_500.0_f64},
                "timeZoneOffset": {"value": 19_831},
            })),
            // No capture date.
            hash(serde_json::json!({})),
        ];
        assert_eq!(
            hashes,
            [
                "56feb7fcb122ff6c0b738c07cb2afd4d143967f6f8174fc4b59252a4fc2a537c",
                "cfbdd5c73b003ec0b4b6885c1839d2ae8cd8e5bf398ec69d49e26bd8d534fc46",
                "2357ff97e8ee5a582962372caa5ddbaf4b6b74123c21abb580013d94581e085c",
                "2e797ae62a0e2311cec79ad98ead440413a6a87a8e64295e1a0d3f374a2d1e9d",
                "32c1700cfcaeffcbf56996cbcbde5f223d23e84defe7b97a183f060f32e342a5",
            ]
        );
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
        // With the pre-v0.30 switches, album names alone enrich a writer;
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
        let downloaded = data_encoding::HEXLOWER.encode(&{
            use sha2::Digest;
            Sha256::digest(&bytes)
        });
        let source = super::super::metadata::read_source_gps(&path).unwrap();
        let payload = |latitude, longitude| MetadataPayload {
            latitude: Some(latitude),
            longitude: Some(longitude),
            ..MetadataPayload::default()
        };
        let created = crate::dates::LocalTime::new(
            "2024-06-15T10:00:00Z".parse().unwrap(),
            crate::dates::Offset::UTC,
        );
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
        let created = crate::dates::LocalTime::new(
            "2024-06-15T10:00:00Z".parse().unwrap(),
            crate::dates::Offset::UTC,
        );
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

    /// #1352: planning an embedded write into a HEIC whose EXIF little_exif
    /// rejects says in one INFO line what kei leaves out, only what the
    /// settings would have written and the photo does not already have, and
    /// never warns: kei handles the photo.
    #[test]
    fn heic_little_exif_rejection_logs_one_info_line_for_what_it_leaves_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("IMG_0001.HEIC");
        let created_local = crate::dates::LocalTime::new(
            "2019-05-04T10:02:01+11:00".parse().unwrap(),
            crate::dates::capture_offset(39_600).unwrap(),
        );
        let plan = |bytes: &[u8], flags: MetadataFlags, repair: CaptureTimestampRepair| {
            std::fs::write(&path, bytes).unwrap();
            let request = EmbedRequest {
                expected: ExistingFileFingerprint {
                    size: bytes.len() as u64,
                    sha256: Sha256::digest(bytes).into(),
                },
                original_bytes: true,
                payload: MetadataPayload {
                    timezone_offset: Some(39_600),
                    rating: Some(5),
                    latitude: Some(37.5),
                    longitude: Some(-122.25),
                    ..MetadataPayload::default()
                },
                created_local: Some(created_local),
                flags,
                repair,
            };
            let (capture, _guard) = crate::test_helpers::TracingCapture::install();
            let outcome = plan_embed_blocking(&path, &request);
            assert!(matches!(outcome, Outcome::Written(_)));
            let events = capture.events();
            assert!(
                events
                    .iter()
                    .all(|event| event.level != tracing::Level::WARN),
                "{events:?}"
            );
            events
                .into_iter()
                .filter(|event| event.level == tracing::Level::INFO)
                .filter_map(|event| event.message().map(ToOwned::to_owned))
                .collect::<Vec<_>>()
        };
        let line = |what: &str| {
            vec![format!(
                "{what}: kei cannot read its EXIF metadata. kei still writes the other metadata; no action is needed"
            )]
        };
        let dated = crate::download::heif::heic_with_short_scene_type();
        let undated = crate::download::heif::heic_with_short_scene_type_and(false, None);
        let located = crate::download::heif::heic_with_short_scene_type_and(
            true,
            Some(
                br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:exif="http://ns.adobe.com/exif/1.0/" exif:GPSLatitude="37,30.0N" exif:GPSLongitude="122,15.0W"/></rdf:RDF></x:xmpmeta>"#,
            ),
        );
        let rating = MetadataFlags::RATING | MetadataFlags::CAPTURE_DATE;
        let location = rating | MetadataFlags::LOCATION;
        let preserve = CaptureTimestampRepair::Preserve;
        let repair = CaptureTimestampRepair::ReplaceWithCaptureLocal;

        // The camera's capture time is there, so nothing is left out.
        assert_eq!(plan(&dated, rating, preserve), Vec::<String>::new());
        // Without `capture-date` there is no repair to skip.
        assert_eq!(
            plan(&dated, MetadataFlags::RATING, repair),
            Vec::<String>::new()
        );
        // The XMP already has a location, so kei would not add one anyway.
        assert_eq!(plan(&located, location, preserve), Vec::<String>::new());
        assert_eq!(
            plan(&dated, location, preserve),
            line("Not adding the location to this photo")
        );
        assert_eq!(
            plan(&dated, rating, repair),
            line("--repair-capture-timestamps did not fix the capture time of this photo")
        );
        assert_eq!(
            plan(&dated, location, repair),
            line(
                "--repair-capture-timestamps did not fix the capture time of this photo, and kei is not adding its location"
            )
        );
        // With no capture time to fix, kei says it adds none.
        assert_eq!(
            plan(&undated, rating, repair),
            line("Not adding the capture date to this photo")
        );
        assert_eq!(
            plan(&undated, location, preserve),
            line("Not adding the capture date or location to this photo")
        );
    }
}
