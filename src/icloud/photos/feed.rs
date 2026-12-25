//! Zone change feed for the sync core.
//!
//! `changes/zone` without a sync position enumerates the whole zone, so full
//! and incremental listings share this one path. Each page is parsed into
//! typed observations here, at the provider boundary. Download URLs are never
//! part of an observation: they expire, and the download step refreshes them
//! with [`lookup_records`].

use std::collections::{HashSet, VecDeque};
use std::sync::LazyLock;

use anyhow::Context;
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use serde_json::{Map, Value, json};

use super::PhotoLibrary;
use super::asset::{PhotoAsset, SparseShareEvidence, classify_change_reason};
use super::cloudkit::{ChangesZoneResponse, Record};
use super::queries::{
    DESIRED_KEYS, DESIRED_KEYS_VALUES, FEED_KEYS_VALUES, build_changes_zone_request,
};
use super::session::{
    PhotosRequestError, check_changes_zone_error, retry_post, retry_post_allowing_record_errors,
};
use super::types::ChangeReason;

/// CloudKit serves at most 200 records per `changes/zone` page.
const PAGE_LIMIT: u32 = 200;
/// Records per `records/lookup` request.
pub(crate) const LOOKUP_BATCH: usize = 100;

const ROOT_FOLDER: &str = "----Root-Folder----";
const PROJECT_ROOT_FOLDER: &str = "----Project-Root-Folder----";
/// `albumType` for a folder that holds other albums.
const FOLDER_ALBUM_TYPE: i64 = 3;
/// The index behind the Photos app's library view, and its count.
const LIBRARY_VIEW_LIST: &str = "CPLAssetAndMasterByAssetDateWithoutHiddenOrDeleted";
const LIBRARY_VIEW_COUNT: &str = "CPLAssetByAssetDateWithoutHiddenOrDeleted";
/// Photos per index page.
const INDEX_PAGE: u64 = 200;
/// Index pages requested at once while reading a counted index.
const INDEX_READS_IN_FLIGHT: usize = 8;
/// Pages one index read may take before kei gives up on it.
const MAX_INDEX_PAGES: usize = 100_000;

static DESIRED_KEY_SET: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| DESIRED_KEYS.iter().copied().collect());

/// One validated `changes/zone` page.
#[derive(Debug)]
pub(crate) struct FeedPage {
    pub(crate) observations: Vec<Observation>,
    /// Position after this page. Store it with the page's observations.
    pub(crate) sync_token: String,
    pub(crate) more_coming: bool,
    /// Names of malformed records left out of `observations`. The position
    /// still advances past them, so one bad record cannot stall a library.
    pub(crate) skipped: Vec<String>,
    /// Names of the records kei could read, kept or ignored.
    pub(crate) read: Vec<String>,
}

/// A record from the feed, reduced to what the catalog stores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Observation {
    /// A `CPLAsset`. `body` is a URL-free stored record.
    Asset {
        name: String,
        master: Option<String>,
        body: String,
        deleted: bool,
        hidden: bool,
        /// A personal-library stand-in for a photo in the Shared Library.
        /// It has no media of its own here.
        sparse: Option<SparseLink>,
    },
    /// A `CPLMaster`. `body` is a URL-free stored record.
    Master { name: String, body: String },
    Album {
        name: String,
        parent: Option<String>,
        title: Option<String>,
        is_folder: bool,
        deleted: bool,
    },
    Membership {
        relation: String,
        album: String,
        asset: String,
        present: bool,
    },
    /// A purged record whose type iCloud no longer reports.
    Purged { name: String },
}

/// Where a sparse stand-in's photo lives, when its link is usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SparseLink {
    pub(crate) target: Option<(String, String)>,
}

#[derive(Debug)]
pub(crate) enum FeedError {
    /// iCloud no longer accepts the saved sync position. A full listing
    /// from no position can establish a new one.
    PositionRejected(String),
    /// The request for the page failed. A refusal of the session stays
    /// typed here, so `is_session_error` finds it however this error
    /// becomes an `anyhow::Error`.
    Request(PhotosRequestError),
    Other(anyhow::Error),
}

impl From<PhotosRequestError> for FeedError {
    fn from(error: PhotosRequestError) -> Self {
        Self::Request(error)
    }
}

impl From<anyhow::Error> for FeedError {
    fn from(error: anyhow::Error) -> Self {
        Self::Other(error)
    }
}

/// `Request` and `Other` show the error they hold and its causes, as the
/// `anyhow::Error` that error converts into would.
impl std::fmt::Display for FeedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PositionRejected(reason) => f.write_str(reason),
            Self::Request(error) => std::fmt::Display::fmt(error, f),
            Self::Other(error) => std::fmt::Display::fmt(error, f),
        }
    }
}

impl std::error::Error for FeedError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::PositionRejected(_) => None,
            Self::Request(error) => error.as_error().source(),
            Self::Other(error) => std::error::Error::source(&**error),
        }
    }
}

impl PhotoLibrary {
    /// Read one page of the zone change feed from `position`, or from the
    /// start of the zone when `position` is `None`.
    pub(crate) async fn feed_page(&self, position: Option<&str>) -> Result<FeedPage, FeedError> {
        let mut request = build_changes_zone_request(self.zone_id(), position, PAGE_LIMIT);
        if let Some(zone) = request
            .get_mut("zones")
            .and_then(|zones| zones.get_mut(0))
            .and_then(Value::as_object_mut)
        {
            // Include the sparse-share fields so stand-ins are recognized,
            // and the album fields so albums arrive with their names.
            zone.insert("desiredKeys".into(), Value::Array(FEED_KEYS_VALUES.clone()));
        }
        let response = retry_post(
            self.session(),
            &self.endpoint_url("changes/zone"),
            &request.to_string(),
            &[("Content-type", "text/plain")],
            self.retry_config(),
        )
        .await?;
        let mut response: ChangesZoneResponse = serde_json::from_value(response)
            .context("iCloud sent an unreadable list of library changes")?;
        if response.zones.len() != 1 {
            return Err(anyhow::anyhow!(
                "iCloud sent changes for {} libraries when kei asked for one",
                response.zones.len()
            )
            .into());
        }
        let zone = response.zones.remove(0);
        if let Err(error) = check_changes_zone_error(
            zone.server_error_code.as_deref(),
            zone.reason.as_deref(),
            self.zone_name(),
        ) {
            if error.should_fallback_to_full() && position.is_some() {
                return Err(FeedError::PositionRejected(error.to_string()));
            }
            return Err(FeedError::Other(error.into()));
        }
        if zone.sync_token.trim().is_empty() {
            return Err(
                anyhow::anyhow!("iCloud returned a changes page without a sync position").into(),
            );
        }
        let (observations, skipped, read) = observe_page(zone.records);
        Ok(FeedPage {
            observations,
            sync_token: zone.sync_token,
            more_coming: zone.more_coming,
            skipped,
            read,
        })
    }

    /// `CPLAsset` record names in a queried smart folder, from iCloud's index.
    /// `on_page` gets the number listed so far after each page.
    pub(crate) async fn smart_folder_members(
        &self,
        name: &str,
        on_page: &mut (dyn FnMut(usize) + Send),
    ) -> anyhow::Result<HashSet<String>> {
        let folders = super::smart_folders::smart_folders();
        let (_, folder) = folders
            .iter()
            .find(|(known, _)| *known == name)
            .with_context(|| format!("Unknown smart folder {name}"))?;
        self.index_members(
            folder.list_type,
            folder.query_filter.as_deref(),
            None,
            on_page,
        )
        .await
        .with_context(|| format!("Could not read smart folder {name}"))
    }

    /// `CPLAsset` record names in the Photos app's library view: what iCloud's
    /// index lists as neither hidden nor deleted. That index also leaves out
    /// duplicates merged into another photo and the burst frames nobody
    /// picked, which `changes/zone` still returns.
    ///
    /// Fails unless the read covers every photo the index counts, so a short
    /// read is never taken to mean a photo is not shown. `on_page` gets the
    /// photos listed so far and the count after each page, since a large
    /// library takes hundreds of requests.
    pub(crate) async fn library_view_members(
        &self,
        on_page: &mut (dyn FnMut(usize, u64) + Send),
    ) -> anyhow::Result<HashSet<String>> {
        let counted = self.index_count(LIBRARY_VIEW_COUNT).await?;
        let members = self
            .index_members(LIBRARY_VIEW_LIST, None, Some(counted), &mut |listed| {
                on_page(listed, counted)
            })
            .await?;
        let listed = u64::try_from(members.len())?;
        anyhow::ensure!(
            listed >= counted,
            "iCloud's library index listed {listed} of the {counted} photos it counts"
        );
        Ok(members)
    }

    /// Every `CPLAsset` record name an index lists. `on_page` gets the
    /// number listed so far after each page.
    ///
    /// With the index's count as `expected`, the ranks below it are split
    /// into ranges of a page each, read [`INDEX_READS_IN_FLIGHT`] at a time.
    /// Each range keeps only its own ranks, so ranges never overlap. A page
    /// that returns fewer records than its range holds is continued from where
    /// it stopped, so a short page leaves no gap, and an empty one fails the
    /// read, since the index then holds fewer photos than it counts. The
    /// ranks from `expected` on, and the whole index without a count, are
    /// read one page at a time until a page comes back empty.
    async fn index_members(
        &self,
        list_type: &str,
        query_filter: Option<&Value>,
        expected: Option<u64>,
        on_page: &mut (dyn FnMut(usize) + Send),
    ) -> anyhow::Result<HashSet<String>> {
        let mut members = HashSet::new();
        let mut pages = 0usize;
        // The count comes from iCloud: a page per range must stay within
        // what one read may take before any range is built.
        anyhow::ensure!(
            expected.unwrap_or(0).div_ceil(INDEX_PAGE) <= u64::try_from(MAX_INDEX_PAGES)?,
            "iCloud's photo list is longer than kei can read"
        );
        let mut ranges: VecDeque<(u64, u64)> = VecDeque::new();
        let mut start = 0;
        while start < expected.unwrap_or(0) {
            let end = expected.unwrap_or(0).min(start + INDEX_PAGE);
            ranges.push_back((start, end));
            start = end;
        }
        let mut running = FuturesUnordered::new();
        loop {
            while running.len() < INDEX_READS_IN_FLIGHT
                && let Some((start, end)) = ranges.pop_front()
            {
                running.push(async move {
                    let page = self.index_page(list_type, query_filter, start).await;
                    (start, end, page)
                });
            }
            let Some((start, end, page)) = running.next().await else {
                break;
            };
            // Records past `end` belong to the next range, which reads them.
            let mut page = page?;
            page.truncate(usize::try_from(end - start)?);
            let listed = add_index_page(&mut members, page, &mut pages)?;
            anyhow::ensure!(
                listed > 0,
                "iCloud's photo list stopped after {start} of the {} photos it counts",
                expected.unwrap_or(0)
            );
            on_page(members.len());
            if start + listed < end {
                ranges.push_back((start + listed, end));
            }
        }
        let mut offset = expected.unwrap_or(0);
        loop {
            let page = self.index_page(list_type, query_filter, offset).await?;
            let listed = add_index_page(&mut members, page, &mut pages)?;
            if listed == 0 {
                return Ok(members);
            }
            offset += listed;
            on_page(members.len());
        }
    }

    /// The `CPLAsset` record names on one page of an index, from `offset`.
    async fn index_page(
        &self,
        list_type: &str,
        query_filter: Option<&Value>,
        offset: u64,
    ) -> anyhow::Result<Vec<String>> {
        let mut filter = vec![
            json!({"fieldName": "startRank", "fieldValue": {"type": "INT64", "value": offset}, "comparator": "EQUALS"}),
            json!({"fieldName": "direction", "fieldValue": {"type": "STRING", "value": "ASCENDING"}, "comparator": "EQUALS"}),
        ];
        if let Some(extra) = query_filter.and_then(Value::as_array) {
            filter.extend(extra.iter().cloned());
        }
        let body = json!({
            "query": {"filterBy": filter, "recordType": list_type},
            "resultsLimit": INDEX_PAGE * 2,
            "desiredKeys": ["recordName", "recordType"],
            "zoneID": self.zone_id(),
        });
        let response = retry_post(
            self.session(),
            &self.endpoint_url("records/query"),
            &body.to_string(),
            &[("Content-type", "text/plain")],
            self.retry_config(),
        )
        .await?;
        let records: Vec<Record> = serde_json::from_value(
            response
                .get("records")
                .cloned()
                .unwrap_or(Value::Array(Vec::new())),
        )
        .context("iCloud returned a malformed index page")?;
        Ok(records
            .into_iter()
            .filter(|record| record.record_type == "CPLAsset" && !record.record_name.is_empty())
            .map(|record| record.record_name)
            .collect())
    }

    /// How many photos an index holds, from `HyperionIndexCountLookup`.
    async fn index_count(&self, index: &str) -> anyhow::Result<u64> {
        let body = json!({"batch": [{
            "resultsLimit": 1,
            "query": {
                "filterBy": {
                    "fieldName": "indexCountID",
                    "fieldValue": {"type": "STRING_LIST", "value": [index]},
                    "comparator": "IN",
                },
                "recordType": "HyperionIndexCountLookup",
            },
            "zoneWide": true,
            "zoneID": self.zone_id(),
        }]});
        let response = retry_post(
            self.session(),
            &self.endpoint_url("internal/records/query/batch"),
            &body.to_string(),
            &[("Content-type", "text/plain")],
            self.retry_config(),
        )
        .await?;
        response
            .pointer("/batch/0/records/0/fields/itemCount/value")
            .and_then(Value::as_u64)
            .context("iCloud did not return a photo count for its library index")
    }

    /// Fetch current records by name, with download URLs. Names iCloud no
    /// longer knows are omitted from the result.
    pub(crate) async fn lookup_records(&self, names: &[String]) -> anyhow::Result<Vec<Record>> {
        anyhow::ensure!(names.len() <= LOOKUP_BATCH, "Lookup batch is too large");
        let body = json!({
            "records": names.iter().map(|name| json!({"recordName": name})).collect::<Vec<_>>(),
            "zoneID": self.zone_id(),
            "desiredKeys": &*DESIRED_KEYS_VALUES,
        });
        let response = retry_post_allowing_record_errors(
            self.session(),
            &self.endpoint_url("records/lookup"),
            &body.to_string(),
            &[("Content-type", "text/plain")],
            self.retry_config(),
        )
        .await?;
        let records = response
            .get("records")
            .and_then(Value::as_array)
            .context("iCloud sent unreadable photo details")?;
        let mut found = Vec::with_capacity(records.len());
        for record in records {
            if record.get("serverErrorCode").is_some() {
                continue;
            }
            let record: Record = serde_json::from_value(record.clone())
                .context("iCloud sent unreadable details for a photo")?;
            if record.deleted != Some(true) && !record.record_name.is_empty() {
                found.push(record);
            }
        }
        Ok(found)
    }
}

/// Add one index page to `members`, returning how many ranks it covered.
/// A page that adds no new name means iCloud served it twice, and a read
/// that takes more than [`MAX_INDEX_PAGES`] pages never ends.
fn add_index_page(
    members: &mut HashSet<String>,
    page: Vec<String>,
    pages: &mut usize,
) -> anyhow::Result<u64> {
    *pages += 1;
    anyhow::ensure!(
        *pages <= MAX_INDEX_PAGES,
        "iCloud's photo list is longer than kei can read"
    );
    let listed = u64::try_from(page.len())?;
    let before = members.len();
    members.extend(page);
    anyhow::ensure!(
        listed == 0 || members.len() > before,
        "iCloud repeated an index page"
    );
    Ok(listed)
}

/// How the core knows a smart folder's members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SmartRule {
    Favorites,
    Hidden,
    RecentlyDeleted,
    Videos,
    Live,
    /// Membership comes from iCloud's own index for the folder.
    Queried,
}

/// The rule for a smart folder kei recognizes, by its display name.
pub(crate) fn smart_rule(name: &str) -> Option<SmartRule> {
    let known = super::smart_folders::smart_folders()
        .iter()
        .any(|(known, _)| *known == name);
    let rule = match name {
        "Favorites" => SmartRule::Favorites,
        "Hidden" => SmartRule::Hidden,
        "Recently Deleted" => SmartRule::RecentlyDeleted,
        "Videos" => SmartRule::Videos,
        "Live" => SmartRule::Live,
        _ => SmartRule::Queried,
    };
    known.then_some(rule)
}

/// Whether a derived smart folder contains a photo. Queried folders answer
/// `false` here; their members come from [`PhotoLibrary::smart_folder_members`].
pub(crate) fn in_derived_smart_folder(
    rule: SmartRule,
    photo: &PhotoAsset,
    hidden: bool,
    deleted: bool,
) -> bool {
    match rule {
        SmartRule::Hidden => hidden && !deleted,
        SmartRule::RecentlyDeleted => deleted,
        _ if hidden || deleted => false,
        SmartRule::Favorites => photo.metadata().is_favorite,
        SmartRule::Videos => photo.item_type() == Some(super::types::AssetItemType::Movie),
        SmartRule::Live => photo.is_live_photo(),
        SmartRule::Queried => false,
    }
}

/// Build an asset from two stored catalog bodies. Its versions have no URLs.
pub(crate) fn stored_asset(master: &str, asset: &str) -> anyhow::Result<PhotoAsset> {
    let master: Record = serde_json::from_str(master)
        .context("kei's saved iCloud details for a photo are damaged")?;
    let asset: Record = serde_json::from_str(asset)
        .context("kei's saved iCloud details for a photo are damaged")?;
    Ok(PhotoAsset::from_stored_records(master, &asset))
}

/// Build an asset from freshly looked-up records, with download URLs.
pub(crate) fn current_asset(master: Record, asset: &Record) -> PhotoAsset {
    PhotoAsset::from_records(master, asset)
}

/// Reduce a page's records, leaving out any that are malformed. A skipped
/// record is not a deletion: nothing it named is changed locally. Returns
/// the observations, the names of the records skipped and the names of the
/// records read.
fn observe_page(records: Vec<Value>) -> (Vec<Observation>, Vec<String>, Vec<String>) {
    let mut observations = Vec::with_capacity(records.len());
    let mut skipped = Vec::new();
    let mut read = Vec::with_capacity(records.len());
    for record in records {
        // The type is not an identifier; the record name stays out of logs.
        let text = |key| {
            let value = record.get(key).and_then(Value::as_str);
            value.unwrap_or_default().to_owned()
        };
        let (record_type, name) = (text("recordType"), text("recordName"));
        match serde_json::from_value(record)
            .map_err(anyhow::Error::from)
            .and_then(observe)
        {
            Ok(Some(observation)) => {
                observations.push(observation);
                read.push(name);
            }
            Ok(None) => read.push(name),
            Err(error) => {
                skipped.push(name);
                tracing::warn!(
                    record_type = %record_type,
                    error = %format!("{error:#}"),
                    "Skipping an item iCloud sent with missing details; nothing changes locally for it"
                );
            }
        }
    }
    (observations, skipped, read)
}

fn observe(record: Record) -> anyhow::Result<Option<Observation>> {
    anyhow::ensure!(
        !record.record_name.trim().is_empty(),
        "iCloud sent an item without an ID"
    );
    let reason = classify_change_reason(&record);
    if reason == ChangeReason::HardDeleted {
        return Ok(Some(match relation_parts(&record.record_name) {
            Some((asset, album))
                if record.record_type.is_empty()
                    || record.record_type == "CPLContainerRelation" =>
            {
                Observation::Membership {
                    relation: record.record_name.clone(),
                    album: album.to_owned(),
                    asset: asset.to_owned(),
                    present: false,
                }
            }
            _ if record.record_type == "CPLAlbum" => Observation::Album {
                name: record.record_name,
                parent: None,
                title: None,
                is_folder: false,
                deleted: true,
            },
            _ => Observation::Purged {
                name: record.record_name,
            },
        }));
    }
    Ok(match record.record_type.as_str() {
        "CPLAsset" => Some(Observation::Asset {
            master: reference(&record.fields, "masterRef"),
            deleted: reason == ChangeReason::SoftDeleted,
            hidden: flag(&record.fields, "isHidden"),
            sparse: SparseShareEvidence::from_fields(&record.fields).map(|evidence| SparseLink {
                target: match evidence {
                    SparseShareEvidence::Linked(link) => {
                        let (zone, record) = link.target();
                        Some((zone.to_owned(), record.to_owned()))
                    }
                    SparseShareEvidence::Malformed => None,
                },
            }),
            body: stored_body(&record)?,
            name: record.record_name,
        }),
        "CPLMaster" => Some(Observation::Master {
            body: stored_body(&record)?,
            name: record.record_name,
        }),
        "CPLAlbum" => {
            if record.record_name == ROOT_FOLDER || record.record_name == PROJECT_ROOT_FOLDER {
                return Ok(None);
            }
            Some(Observation::Album {
                parent: string_value(&record.fields, "parentId")
                    .filter(|parent| parent != ROOT_FOLDER && parent != PROJECT_ROOT_FOLDER),
                title: super::enc::album_name(&record.fields),
                is_folder: record
                    .fields
                    .pointer("/albumType/value")
                    .and_then(Value::as_i64)
                    == Some(FOLDER_ALBUM_TYPE),
                deleted: reason == ChangeReason::SoftDeleted,
                name: record.record_name,
            })
        }
        "CPLContainerRelation" => {
            // The record name also carries both ends as `<asset>-IN-<album>`.
            let named = relation_parts(&record.record_name);
            let album = string_value(&record.fields, "containerId")
                .or_else(|| named.map(|(_, album)| album.to_owned()));
            let asset = string_value(&record.fields, "itemId")
                .or_else(|| named.map(|(asset, _)| asset.to_owned()));
            let (Some(album), Some(asset)) = (album, asset) else {
                anyhow::bail!("iCloud returned an album membership without its album or photo");
            };
            Some(Observation::Membership {
                relation: record.record_name,
                album,
                asset,
                present: reason != ChangeReason::SoftDeleted,
            })
        }
        _ => None,
    })
}

/// Relation record names have the form `<asset>-IN-<album>`.
fn relation_parts(name: &str) -> Option<(&str, &str)> {
    name.rsplit_once("-IN-")
        .filter(|(asset, album)| !asset.is_empty() && !album.is_empty())
}

fn string_value(fields: &Value, key: &str) -> Option<String> {
    fields
        .get(key)?
        .get("value")?
        .as_str()
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn reference(fields: &Value, key: &str) -> Option<String> {
    let value = fields.get(key)?.get("value")?;
    value
        .get("recordName")
        .and_then(Value::as_str)
        .or_else(|| value.as_str())
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
}

fn flag(fields: &Value, key: &str) -> bool {
    super::metadata::change_flag_is_set(fields, key)
}

/// Keep the fields the catalog needs and drop download URLs and wrapping
/// keys from every resource. The result is what the catalog stores.
fn stored_body(record: &Record) -> anyhow::Result<String> {
    let mut fields = Map::new();
    if let Some(source) = record.fields.as_object() {
        for (key, value) in source {
            if !DESIRED_KEY_SET.contains(key.as_str()) {
                continue;
            }
            let mut value = value.clone();
            if key.ends_with("Res")
                && let Some(resource) = value.get_mut("value").and_then(Value::as_object_mut)
            {
                resource.remove("downloadURL");
                resource.remove("wrappingKey");
            }
            fields.insert(key.clone(), value);
        }
    }
    Ok(serde_json::to_string(&json!({
        "recordName": record.record_name,
        "recordType": record.record_type,
        "fields": fields,
    }))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(value: Value) -> Record {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn stored_bodies_drop_urls_and_unknown_fields() {
        let master = record(json!({
            "recordName": "M1",
            "recordType": "CPLMaster",
            "fields": {
                "filenameEnc": {"value": "IMG_0001.JPG", "type": "STRING"},
                "resOriginalRes": {"value": {
                    "size": 3, "fileChecksum": "AQID",
                    "downloadURL": "https://cvws.icloud-content.com/x", "wrappingKey": "k"
                }},
                "unrelated": {"value": 1}
            }
        }));
        let body = stored_body(&master).unwrap();
        assert!(!body.contains("downloadURL"));
        assert!(!body.contains("wrappingKey"));
        assert!(!body.contains("unrelated"));
        assert!(body.contains("fileChecksum"));
    }

    #[test]
    fn observations_classify_feed_records() {
        let asset = observe(record(json!({
            "recordName": "A1", "recordType": "CPLAsset",
            "fields": {"masterRef": {"value": {"recordName": "M1"}}, "isHidden": {"value": 1}}
        })))
        .unwrap()
        .unwrap();
        assert!(matches!(
            asset,
            Observation::Asset { ref master, hidden: true, deleted: false, .. } if master.as_deref() == Some("M1")
        ));
        let purged = observe(record(json!({"recordName": "X", "deleted": true}))).unwrap();
        assert_eq!(purged, Some(Observation::Purged { name: "X".into() }));
        let removed = observe(record(json!({"recordName": "A1-IN-AL1", "deleted": true}))).unwrap();
        assert_eq!(
            removed,
            Some(Observation::Membership {
                relation: "A1-IN-AL1".into(),
                album: "AL1".into(),
                asset: "A1".into(),
                present: false
            })
        );
        let root = observe(record(
            json!({"recordName": ROOT_FOLDER, "recordType": "CPLAlbum", "fields": {}}),
        ));
        assert_eq!(root.unwrap(), None);
        assert!(
            observe(record(
                json!({"recordName": "R", "recordType": "CPLContainerRelation", "fields": {}})
            ))
            .is_err()
        );
        let named = observe(record(
            json!({"recordName": "A2-IN-AL2", "recordType": "CPLContainerRelation", "fields": {}}),
        ))
        .unwrap();
        assert_eq!(
            named,
            Some(Observation::Membership {
                relation: "A2-IN-AL2".into(),
                album: "AL2".into(),
                asset: "A2".into(),
                present: true
            })
        );
    }

    #[test]
    fn a_malformed_record_is_skipped_and_the_rest_of_the_page_kept() {
        let (observations, skipped, read) = observe_page(vec![
            json!({"recordName": "R", "recordType": "CPLContainerRelation", "fields": {}}),
            json!({"recordName": "", "recordType": "CPLMaster", "fields": {}}),
            json!({"recordName": "D", "recordType": "CPLMaster", "deleted": "no"}),
            json!({"recordName": null, "recordType": "CPLMaster", "fields": {}}),
            json!({"recordName": "M1", "recordType": "CPLMaster", "fields": {}}),
        ]);
        assert_eq!(skipped, ["R", "", "D", ""]);
        assert_eq!(read, ["M1"]);
        assert!(matches!(
            observations.as_slice(),
            [Observation::Master { name, .. }] if name == "M1"
        ));
    }

    #[test]
    fn sparse_stand_ins_keep_their_link() {
        let linked = observe(record(json!({
            "recordName": "P1", "recordType": "CPLAsset",
            "fields": {
                "isSparsePrivateRecord": {"value": 1, "type": "INT64"},
                "linkedShareRecordName": {"value": "S1", "type": "STRING"},
                "linkedShareZoneName": {"value": "SharedSync-ABC", "type": "STRING"},
                "linkedShareZoneOwner": {"value": {"recordName": "_owner"}, "type": "REFERENCE"}
            }
        })))
        .unwrap()
        .unwrap();
        let Observation::Asset {
            sparse: Some(link), ..
        } = linked
        else {
            panic!("expected a sparse asset");
        };
        assert_eq!(link.target, Some(("SharedSync-ABC".into(), "S1".into())));
    }

    #[test]
    fn smart_rules_cover_every_known_folder() {
        let rules: std::collections::HashMap<_, _> =
            super::super::smart_folders::smart_folder_names()
                .map(|name| (name, smart_rule(name)))
                .collect();
        let expected = [
            ("Favorites", SmartRule::Favorites),
            ("Hidden", SmartRule::Hidden),
            ("Recently Deleted", SmartRule::RecentlyDeleted),
            ("Videos", SmartRule::Videos),
            ("Live", SmartRule::Live),
            ("Time-lapse", SmartRule::Queried),
            ("Slo-mo", SmartRule::Queried),
            ("Bursts", SmartRule::Queried),
            ("Panoramas", SmartRule::Queried),
            ("Screenshots", SmartRule::Queried),
        ];
        assert_eq!(
            rules,
            expected.map(|(name, rule)| (name, Some(rule))).into()
        );
        assert_eq!(smart_rule("Holiday"), None);
    }

    #[test]
    fn stored_assets_keep_versions_without_urls() {
        let master = record(json!({
            "recordName": "M1", "recordType": "CPLMaster",
            "fields": {
                "filenameEnc": {"value": "IMG_0001.JPG", "type": "STRING"},
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {"size": 3, "fileChecksum": "AQID", "downloadURL": "https://cvws.icloud-content.com/x"}},
                "resOriginalFileType": {"value": "public.jpeg"}
            }
        }));
        let asset = record(json!({
            "recordName": "A1", "recordType": "CPLAsset",
            "fields": {"masterRef": {"value": {"recordName": "M1"}}, "assetDate": {"value": 1_700_000_000_000.0_f64}}
        }));
        let stored = stored_asset(
            &stored_body(&master).unwrap(),
            &stored_body(&asset).unwrap(),
        )
        .unwrap();
        let original = stored
            .get_version(crate::icloud::photos::types::AssetVersionSize::Original)
            .unwrap();
        assert_eq!(original.size, 3);
        assert_eq!(&*original.url, "kei-stored:AQID");
        assert_eq!(stored.filename(), Some("IMG_0001.JPG"));
    }

    /// An iCloud index for `index_members`: serves `names` from `startRank`,
    /// half of `resultsLimit` per page as asset and master pairs, and counts
    /// the requests in flight at once.
    #[derive(Clone, Default)]
    struct FakeIndex(std::sync::Arc<FakeIndexState>);

    #[derive(Default)]
    struct FakeIndexState {
        names: Vec<String>,
        count: Option<u64>,
        /// Records served from these ranks, at most.
        short: std::collections::HashMap<u64, usize>,
        /// Ranks whose page fails, and ranks that serve the first page again.
        fails: HashSet<u64>,
        repeats: HashSet<u64>,
        /// Ranks whose page answers last.
        slow: HashSet<u64>,
        in_flight: std::sync::atomic::AtomicUsize,
        most_in_flight: std::sync::atomic::AtomicUsize,
        pages: std::sync::atomic::AtomicUsize,
    }

    impl FakeIndex {
        fn new(len: usize, edit: impl FnOnce(&mut FakeIndexState)) -> Self {
            let mut state = FakeIndexState {
                names: (0..len).map(|rank| format!("A{rank}")).collect(),
                ..FakeIndexState::default()
            };
            edit(&mut state);
            Self(std::sync::Arc::new(state))
        }

        fn library(&self) -> PhotoLibrary {
            PhotoLibrary::new_stub(Box::new(self.clone()))
        }
    }

    impl FakeIndex {
        /// The reply to one request, as `post` gives it.
        async fn answer(
            &self,
            url: &str,
            body: String,
            _headers: &[(&str, &str)],
        ) -> anyhow::Result<Value> {
            use std::sync::atomic::Ordering::SeqCst;
            let state = &self.0;
            let body: Value = serde_json::from_str(&body)?;
            if url.contains("/internal/records/query/batch") {
                let count = state.count.unwrap_or(state.names.len() as u64);
                return Ok(json!({"batch": [{"records": [{
                    "recordName": "count", "recordType": "HyperionIndexCountLookup",
                    "fields": {"itemCount": {"value": count}}
                }]}]}));
            }
            anyhow::ensure!(url.contains("/records/query"), "unexpected request {url}");
            let now = state.in_flight.fetch_add(1, SeqCst) + 1;
            state.most_in_flight.fetch_max(now, SeqCst);
            state.pages.fetch_add(1, SeqCst);
            let rank = body["query"]["filterBy"][0]["fieldValue"]["value"]
                .as_u64()
                .unwrap_or_default();
            let wait = if state.slow.contains(&rank) { 100 } else { 5 };
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            state.in_flight.fetch_sub(1, SeqCst);
            anyhow::ensure!(!state.fails.contains(&rank), "index page failed");
            let from = if state.repeats.contains(&rank) {
                0
            } else {
                rank
            };
            let limit = body["resultsLimit"].as_u64().unwrap_or_default() / 2;
            let take = state
                .short
                .get(&rank)
                .copied()
                .unwrap_or(usize::MAX)
                .min(usize::try_from(limit)?);
            let records: Vec<Value> = state
                .names
                .iter()
                .skip(usize::try_from(from)?)
                .take(take)
                .flat_map(|name| {
                    [
                        json!({"recordName": name, "recordType": "CPLAsset"}),
                        json!({"recordName": format!("M-{name}"), "recordType": "CPLMaster"}),
                    ]
                })
                .collect();
            Ok(json!({"records": records}))
        }
    }

    #[async_trait::async_trait]
    impl super::super::session::PhotosSession for FakeIndex {
        async fn post(
            &self,
            url: &str,
            body: String,
            _headers: &[(&str, &str)],
        ) -> Result<Value, crate::icloud::photos::session::PhotosRequestError> {
            self.answer(url, body, _headers)
                .await
                .map_err(crate::icloud::photos::session::PhotosRequestError::Other)
        }

        fn clone_box(&self) -> Box<dyn super::super::session::PhotosSession> {
            Box::new(self.clone())
        }
    }

    fn names(len: usize) -> HashSet<String> {
        (0..len).map(|rank| format!("A{rank}")).collect()
    }

    #[tokio::test]
    async fn library_view_reads_counted_pages_in_parallel() {
        use std::sync::atomic::Ordering::SeqCst;
        let index = FakeIndex::new(1_650, |_| {});
        let mut seen = Vec::new();
        let members = index
            .library()
            .library_view_members(&mut |listed, counted| seen.push((listed, counted)))
            .await
            .unwrap();
        assert_eq!(members, names(1_650));
        let most = index.0.most_in_flight.load(SeqCst);
        assert!(most > 1, "the counted pages are read at once, not {most}");
        assert!(most <= INDEX_READS_IN_FLIGHT);
        // 9 pages for 1,650 photos, and the empty page after them.
        assert_eq!(index.0.pages.load(SeqCst), 10);
        assert_eq!(seen.last(), Some(&(1_650, 1_650)));
    }

    #[tokio::test]
    async fn a_short_index_page_is_continued_where_it_stopped() {
        let index = FakeIndex::new(1_650, |state| {
            state.short.insert(200, 150);
            state.short.insert(350, 10);
            // The page after a short one runs into the last range, which
            // answers after it and still adds its own photos.
            state.short.insert(1_400, 150);
            state.slow.insert(1_600);
        });
        let members = index.library().library_view_members(&mut |_, _| {}).await;
        assert_eq!(members.unwrap(), names(1_650));
    }

    #[tokio::test]
    async fn an_index_longer_than_its_count_is_read_to_its_end() {
        // The last range is shorter than a page, and its page also returns
        // every photo past the count. The tail reads those, from the count.
        let index = FakeIndex::new(350, |state| state.count = Some(237));
        let members = index.library().library_view_members(&mut |_, _| {}).await;
        assert_eq!(members.unwrap(), names(350));
    }

    #[tokio::test]
    async fn an_incomplete_library_view_read_fails() {
        let shorter = FakeIndex::new(500, |state| state.count = Some(700));
        let error = shorter.library().library_view_members(&mut |_, _| {}).await;
        assert!(format!("{:#}", error.unwrap_err()).contains("stopped after"));

        // The index holds every counted photo, but one page comes back
        // empty: only that page can fail the read.
        let short_page = FakeIndex::new(600, |state| {
            state.count = Some(501);
            state.short.insert(400, 0);
        });
        let error = short_page
            .library()
            .library_view_members(&mut |_, _| {})
            .await;
        assert!(
            format!("{:#}", error.unwrap_err()).contains("stopped after 400"),
            "a page that ends early is not the end"
        );

        let absurd = FakeIndex::new(10, |state| state.count = Some(u64::MAX));
        let error = absurd.library().library_view_members(&mut |_, _| {}).await;
        assert!(format!("{:#}", error.unwrap_err()).contains("longer than kei can read"));

        let failed = FakeIndex::new(1_000, |state| {
            state.fails.insert(600);
        });
        let error = failed.library().library_view_members(&mut |_, _| {}).await;
        assert!(format!("{:#}", error.unwrap_err()).contains("index page failed"));

        let repeated = FakeIndex::new(1_000, |state| {
            state.repeats.insert(400);
        });
        let error = repeated
            .library()
            .library_view_members(&mut |_, _| {})
            .await;
        assert!(format!("{:#}", error.unwrap_err()).contains("repeated an index page"));
    }

    #[tokio::test]
    async fn a_smart_folder_is_read_one_page_at_a_time_with_progress() {
        use std::sync::atomic::Ordering::SeqCst;
        let (name, _) = super::super::smart_folders::smart_folders()
            .into_iter()
            .find(|(_, folder)| folder.query_filter.is_some())
            .unwrap();
        let index = FakeIndex::new(450, |_| {});
        let mut seen = Vec::new();
        let members = index
            .library()
            .smart_folder_members(name, &mut |listed| seen.push(listed))
            .await
            .unwrap();
        assert_eq!(members, names(450));
        assert_eq!(seen, [200, 400, 450]);
        assert_eq!(index.0.most_in_flight.load(SeqCst), 1);
    }

    /// How a stub session answers a request to `url`.
    type Answer = fn(&str) -> Result<Value, PhotosRequestError>;

    /// A session that answers every request the same way.
    #[derive(Clone)]
    struct Answering(Answer);

    #[async_trait::async_trait]
    impl super::super::PhotosSession for Answering {
        async fn post(
            &self,
            url: &str,
            _body: String,
            _headers: &[(&str, &str)],
        ) -> Result<Value, PhotosRequestError> {
            (self.0)(url)
        }

        fn clone_box(&self) -> Box<dyn super::super::PhotosSession> {
            Box::new(self.clone())
        }
    }

    fn http(url: &str, status: u16) -> PhotosRequestError {
        PhotosRequestError::Status(super::super::session::HttpStatusError {
            status,
            url: url.to_owned(),
            retry_after: None,
            body: None,
        })
    }

    fn icloud(error: crate::icloud::error::ICloudError) -> PhotosRequestError {
        PhotosRequestError::Other(error.into())
    }

    /// Every way iCloud refuses the session, as a request's error.
    const REFUSALS: [(&str, Answer); 5] = [
        ("HTTP 401", |url| Err(http(url, 401))),
        ("HTTP 403", |url| Err(http(url, 403))),
        ("HTTP 421", |url| Err(http(url, 421))),
        ("session expired", |_| {
            Err(icloud(crate::icloud::error::ICloudError::SessionExpired {
                status: 401,
            }))
        }),
        ("misdirected request", |_| {
            Err(icloud(
                crate::icloud::error::ICloudError::MisdirectedRequest,
            ))
        }),
    ];

    /// Failures that are not a refusal of the session.
    const NOT_REFUSALS: [(&str, Answer); 3] = [
        ("HTTP 400", |url| Err(http(url, 400))),
        ("HTTP 404", |url| Err(http(url, 404))),
        ("other", |_| {
            Err(PhotosRequestError::Other(anyhow::anyhow!(
                "something else failed"
            )))
        }),
    ];

    async fn page_error(answer: Answer) -> FeedError {
        PhotoLibrary::new_stub(Box::new(Answering(answer)))
            .feed_page(Some("saved-position"))
            .await
            .unwrap_err()
    }

    /// The match a caller like the sync core's `observe` writes.
    fn by_match(error: FeedError) -> anyhow::Error {
        match error {
            FeedError::Request(error) => error.into(),
            FeedError::Other(error) => error,
            error @ FeedError::PositionRejected(_) => error.into(),
        }
    }

    fn by_question_mark(error: FeedError) -> anyhow::Result<()> {
        Err(error)?;
        Ok(())
    }

    /// One way a `FeedError` becomes an `anyhow::Error`.
    type Route = fn(FeedError) -> anyhow::Error;

    /// Each way a `FeedError` becomes an `anyhow::Error`.
    const ROUTES: [(&str, Route); 5] = [
        ("match", by_match),
        ("?", |error| by_question_mark(error).unwrap_err()),
        (".into()", Into::into),
        (".context()", |error| {
            Err::<(), _>(error)
                .context("Could not read iCloud changes")
                .unwrap_err()
        }),
        ("anyhow .context()", |error| {
            anyhow::Error::from(error).context("Could not read iCloud changes")
        }),
    ];

    #[tokio::test]
    async fn a_refused_feed_page_is_a_session_error_however_it_is_converted() {
        use super::super::session::is_session_error;
        for (refusal, answer) in REFUSALS {
            assert!(
                matches!(page_error(answer).await, FeedError::Request(_)),
                "{refusal}: the refusal stays typed"
            );
            for (route, convert) in ROUTES {
                let error = convert(page_error(answer).await);
                assert!(is_session_error(&error), "{refusal} through {route}");
            }
        }
        for (failure, answer) in NOT_REFUSALS {
            for (route, convert) in ROUTES {
                let error = convert(page_error(answer).await);
                assert!(!is_session_error(&error), "{failure} through {route}");
            }
        }
    }

    /// The text is the same through every route as through the match,
    /// which converts the request's own error directly, as before.
    #[tokio::test]
    async fn a_failed_feed_page_reads_the_same_however_it_is_converted() {
        let answers: [Answer; 2] = [
            |url| Err(http(url, 401)),
            |_| {
                Err(PhotosRequestError::Other(
                    anyhow::anyhow!("the cause").context("what failed"),
                ))
            },
        ];
        for answer in answers {
            let expected = by_match(page_error(answer).await);
            // The routes that keep the error as it is; `.context()` adds text.
            let plain = ROUTES
                .into_iter()
                .filter(|(route, _)| matches!(*route, "?" | ".into()"));
            for (route, convert) in plain {
                let error = convert(page_error(answer).await);
                assert_eq!(format!("{error}"), format!("{expected}"), "{route}");
                assert_eq!(format!("{error:#}"), format!("{expected:#}"), "{route}");
            }
        }
    }

    /// A rejected position is reported as before and is not a refusal.
    #[tokio::test]
    async fn a_rejected_position_is_not_a_session_error() {
        use super::super::session::is_session_error;
        let answer: Answer = |_| {
            Ok(json!({"zones": [{
                "zoneID": {"zoneName": "PrimarySync"},
                "serverErrorCode": "BAD_REQUEST", "reason": "Unknown sync continuation type"
            }]}))
        };
        let error = page_error(answer).await;
        let FeedError::PositionRejected(reason) = &error else {
            panic!("expected a rejected position, got {error:?}");
        };
        assert_eq!(
            reason,
            "iCloud rejected the saved sync position: Unknown sync continuation type"
        );
        for (route, convert) in ROUTES {
            let error = convert(page_error(answer).await);
            assert!(!is_session_error(&error), "{route}");
            assert!(format!("{error:#}").contains(reason.as_str()), "{route}");
        }
    }
}
