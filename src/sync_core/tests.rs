//! Cycle-level acceptance tests: a fake iCloud zone feed, a local HTTP server
//! for file bytes, and a real state file on disk that is reopened between runs.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use wiremock::matchers::path as url_path;
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::config::resolve_path_derivation_fields;
use crate::icloud::photos::StubIndexing;
use crate::icloud::photos::{PhotoLibrary, PhotosSession};

mod adjacent_import;
mod adoption;
mod album_moves;
mod changed_folder;
mod content_import;
mod cycle;
mod dangling;
mod download_folder;
mod faults;
/// Libraries written by icloudpd are adopted in place by `import-existing`.
/// Paths, sizes and names come from icloudpd's own test fixtures; nothing is
/// downloaded, so a divergence shows up as an owed copy.
mod icloudpd_layout;
mod library_view;
/// The opt-in metadata pass runs after downloads and only on copies that
/// still hold the bytes kei recorded.
#[cfg(feature = "xmp")]
mod metadata_pass;
/// The metadata pass in builds without XMP support, which write embedded
/// metadata into JPEG and TIFF files with little_exif alone.
#[cfg(not(feature = "xmp"))]
mod metadata_pass_without_xmp;
mod paths;
mod replacement;
mod reset;
/// `kei reset state` while a watch-mode sync waits between cycles.
mod reset_while_watching;
mod selection;
/// iCloud refuses the session during a cycle; the runner signs in again.
mod session_refusal;
#[cfg(feature = "xmp")]
mod stress;
mod upgrade_folders;
mod upgrade_leftovers;
mod upgrade_state;
mod upgrade_takeover;

#[cfg(target_os = "linux")]
mod storage_faults;

/// A fake `PrimarySync` zone: an append-only change log with integer
/// positions, current records for lookup, and switches for failure cases.
#[derive(Default)]
struct World {
    log: Vec<Value>,
    /// Change logs of other zones, such as a Shared Library.
    other_logs: HashMap<String, Vec<Value>>,
    /// Queried smart folder members, by the folder's `smartAlbum` value or index.
    smart: HashMap<String, Vec<String>>,
    smart_queries: usize,
    /// What the library index count reports, when it disagrees with the
    /// library view's members in `smart`.
    library_count: Option<u64>,
    library_count_reads: usize,
    /// A library view rank whose page is empty although photos follow it.
    library_gap: Option<usize>,
    /// A zone whose smart folder queries fail.
    smart_fails_in: Option<String>,
    /// A zone whose changes cannot be read.
    feed_fails_in: Option<String>,
    current: HashMap<String, Value>,
    page_size: usize,
    /// Positions iCloud refuses with `BAD_REQUEST`.
    rejected: HashSet<String>,
    /// Lookups that return a URL the server refuses, per record name.
    expire_next_lookups: HashMap<String, usize>,
    /// Cancel this token once the given number of pages has been served.
    cancel_after_pages: Option<(usize, CancellationToken)>,
    /// Rename the first folder to the second once the last page has been
    /// served, as when a drive is unmounted during a listing.
    unmount_after_listing: Option<(PathBuf, PathBuf)>,
    pages_served: usize,
    /// Changes cannot be read once this many more pages have been served.
    feed_fails_after: Option<(&'static str, usize)>,
    requested_positions: Vec<Option<String>>,
    looked_up: Vec<String>,
    /// Record lookup requests served so far, and how many succeed before
    /// the rest fail.
    lookup_requests: usize,
    lookups_fail_after: Option<usize>,
    /// `changes/zone` requests to refuse with HTTP 401 before serving any.
    refuse_feed: usize,
}

/// The index behind the Photos app's library view, as a key of `World::smart`.
const LIBRARY_VIEW: &str = "CPLAssetAndMasterByAssetDateWithoutHiddenOrDeleted";

#[derive(Clone)]
struct FakeICloud(Arc<Mutex<World>>);

impl FakeICloud {
    /// The reply to one request, as `post` gives it.
    async fn answer(
        &self,
        url: &str,
        body: String,
        _headers: &[(&str, &str)],
    ) -> anyhow::Result<Value> {
        let body: Value = serde_json::from_str(&body)?;
        let mut world = self.0.lock().unwrap();
        if url.contains("/changes/zone") {
            let zone = body["zones"][0]["zoneID"]["zoneName"]
                .as_str()
                .unwrap()
                .to_owned();
            anyhow::ensure!(
                world.feed_fails_in.as_ref() != Some(&zone),
                "changes cannot be read"
            );
            if let Some((failing, left)) = &mut world.feed_fails_after
                && *failing == zone
            {
                anyhow::ensure!(*left > 0, "the connection dropped");
                *left -= 1;
            }
            let position = body["zones"][0]["syncToken"]
                .as_str()
                .map(ToOwned::to_owned);
            // Like iCloud, return only the fields the request names.
            let keys: Option<HashSet<String>> =
                body["zones"][0]["desiredKeys"].as_array().map(|keys| {
                    keys.iter()
                        .filter_map(|k| k.as_str().map(ToOwned::to_owned))
                        .collect()
                });
            let project = |records: &[Value]| -> Vec<Value> {
                records
                    .iter()
                    .map(|record| {
                        let mut record = record.clone();
                        if let (Some(keys), Some(fields)) = (
                            &keys,
                            record.get_mut("fields").and_then(Value::as_object_mut),
                        ) {
                            fields.retain(|key, _| keys.contains(key));
                        }
                        record
                    })
                    .collect()
            };
            if zone != "PrimarySync" {
                let log = world.other_logs.get(&zone).cloned().unwrap_or_default();
                let start = position.as_deref().map_or(0, |position| {
                    position
                        .rsplit_once('@')
                        .unwrap()
                        .1
                        .parse::<usize>()
                        .unwrap()
                });
                let end = (start + world.page_size).min(log.len());
                return Ok(json!({"zones": [{
                    "zoneID": {"zoneName": zone},
                    "syncToken": format!("{zone}@{end}"),
                    "moreComing": end < log.len(),
                    "records": project(log.get(start..end).unwrap_or_default()),
                }]}));
            }
            world.requested_positions.push(position.clone());
            if let Some(position) = &position
                && world.rejected.contains(position)
            {
                // As iCloud answers: no position and no moreComing.
                return Ok(json!({"zones": [{
                    "zoneID": {"zoneName": "PrimarySync"},
                    "serverErrorCode": "BAD_REQUEST", "reason": "Unknown sync continuation type"
                }]}));
            }
            let start = position.as_deref().map_or(0, |position| {
                position.trim_start_matches('p').parse::<usize>().unwrap()
            });
            let end = (start + world.page_size).min(world.log.len());
            let records = project(world.log.get(start..end).unwrap_or_default());
            world.pages_served += 1;
            if let Some((after, token)) = &world.cancel_after_pages
                && world.pages_served >= *after
            {
                token.cancel();
            }
            if end == world.log.len()
                && let Some((from, to)) = world.unmount_after_listing.take()
            {
                std::fs::rename(from, to).unwrap();
            }
            return Ok(json!({"zones": [{
                "zoneID": {"zoneName": "PrimarySync"},
                "syncToken": format!("p{end}"),
                "moreComing": end < world.log.len(),
                "records": records,
            }]}));
        }
        if url.contains("/internal/records/query/batch") {
            world.library_count_reads += 1;
            let index = body["batch"][0]["query"]["filterBy"]["fieldValue"]["value"][0].clone();
            assert_eq!(index, json!("CPLAssetByAssetDateWithoutHiddenOrDeleted"));
            let listed = world.smart.get(LIBRARY_VIEW).map_or(0, Vec::len) as u64;
            let count = world.library_count.unwrap_or(listed);
            return Ok(json!({"batch": [{"records": [{
                "recordName": "count", "recordType": "HyperionIndexCountLookup",
                "fields": {"itemCount": {"value": count}}
            }]}]}));
        }
        if url.contains("/records/query") {
            if body["query"]["recordType"] != json!(LIBRARY_VIEW)
                && world.smart_fails_in.as_deref() == body["zoneID"]["zoneName"].as_str()
            {
                anyhow::bail!("smart folder query failed");
            }
            world.smart_queries += 1;
            let filters = body["query"]["filterBy"].as_array().unwrap();
            let offset = filters[0]["fieldValue"]["value"].as_u64().unwrap() as usize;
            let key = filters
                .get(2)
                .and_then(|filter| filter["fieldValue"]["value"].as_str())
                .unwrap_or_else(|| body["query"]["recordType"].as_str().unwrap())
                .to_owned();
            let members = world.smart.get(&key).cloned().unwrap_or_default();
            let library_view = key == LIBRARY_VIEW;
            // Like iCloud: past the end of a list shorter than its count, the
            // rank after the last photo is empty and later ones start over.
            let wraps = library_view
                && offset > members.len()
                && world
                    .library_count
                    .is_some_and(|count| (offset as u64) < count);
            let offset = if wraps { 0 } else { offset };
            let served = if library_view && world.library_gap == Some(offset) {
                0
            } else {
                2
            };
            let records: Vec<Value> = members
                .iter()
                .skip(offset)
                .take(served)
                .map(|name| json!({"recordName": name, "recordType": "CPLAsset", "fields": {}}))
                .collect();
            return Ok(json!({"records": records}));
        }
        if url.contains("/records/lookup") {
            world.lookup_requests += 1;
            if world
                .lookups_fail_after
                .is_some_and(|limit| world.lookup_requests > limit)
            {
                anyhow::bail!("lookup failed");
            }
            let mut records = Vec::new();
            for name in body["records"].as_array().unwrap() {
                let name = name["recordName"].as_str().unwrap().to_owned();
                world.looked_up.push(name.clone());
                match world.current.get(&name).cloned() {
                    Some(mut record) => {
                        let remaining = world.expire_next_lookups.entry(name.clone()).or_default();
                        if *remaining > 0 {
                            *remaining -= 1;
                            if let Some(res) = record.pointer_mut("/fields/resOriginalRes/value") {
                                let url = res["downloadURL"]
                                    .as_str()
                                    .unwrap()
                                    .replace("/media/", "/expired/");
                                res["downloadURL"] = json!(url);
                            }
                        }
                        records.push(record);
                    }
                    None => {
                        records.push(json!({"recordName": name, "serverErrorCode": "NOT_FOUND"}))
                    }
                }
            }
            return Ok(json!({"records": records}));
        }
        anyhow::bail!("unexpected request {url}")
    }
}

#[async_trait::async_trait]
impl PhotosSession for FakeICloud {
    async fn post(
        &self,
        url: &str,
        body: String,
        _headers: &[(&str, &str)],
    ) -> Result<Value, crate::icloud::photos::session::PhotosRequestError> {
        if url.contains("/changes/zone") {
            let mut world = self.0.lock().unwrap();
            if world.refuse_feed > 0 {
                world.refuse_feed -= 1;
                return Err(crate::icloud::photos::session::PhotosRequestError::Status(
                    crate::icloud::photos::session::HttpStatusError {
                        status: 401,
                        url: url.to_owned(),
                        retry_after: None,
                        body: None,
                    },
                ));
            }
        }
        self.answer(url, body, _headers)
            .await
            .map_err(crate::icloud::photos::session::PhotosRequestError::failed)
    }

    fn clone_box(&self) -> Box<dyn PhotosSession> {
        Box::new(self.clone())
    }
}

struct Harness {
    world: FakeICloud,
    zones: Mutex<Vec<String>>,
    /// What `CheckIndexingState` answers for every zone.
    indexing: Mutex<StubIndexing>,
    tweak: Mutex<Option<fn(&mut CoreConfig)>>,
    server: MockServer,
    /// The data folder: the state file and anything else outside the
    /// download folder. `KEI_TEST_STATE_ROOT` puts it there instead of the
    /// temp folder; see `Harness::new`.
    root: tempfile::TempDir,
    /// Holds the download folder when `KEI_TEST_STATE_ROOT` moves `root`
    /// away from the temp folder.
    downloads: Option<tempfile::TempDir>,
    /// The download folder, when it is not `photos` under `root`.
    photos_at: Option<PathBuf>,
    /// The state file, when it is not `state.sync.db` under `root`.
    state_at: Option<PathBuf>,
    bytes: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

impl Harness {
    async fn new() -> Self {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::path_regex("^/expired/.*"))
            .respond_with(ResponseTemplate::new(410))
            .mount(&server)
            .await;
        let world = World {
            page_size: 3,
            ..World::default()
        };
        // With KEI_TEST_STATE_ROOT, only the download folder is in the temp
        // folder; see `state_dir`.
        let root = crate::test_helpers::state_dir();
        let downloads =
            std::env::var_os("KEI_TEST_STATE_ROOT").map(|_| tempfile::tempdir().unwrap());
        Self {
            world: FakeICloud(Arc::new(Mutex::new(world))),
            zones: Mutex::new(vec!["PrimarySync".to_owned()]),
            indexing: Mutex::new(StubIndexing::Finished),
            tweak: Mutex::new(None),
            server,
            root,
            downloads,
            photos_at: None,
            state_at: None,
            bytes: Arc::default(),
        }
    }

    fn pages_served(&self) -> usize {
        self.world.0.lock().unwrap().pages_served
    }

    fn photos(&self) -> PathBuf {
        self.photos_at.clone().unwrap_or_else(|| {
            self.downloads
                .as_ref()
                .unwrap_or(&self.root)
                .path()
                .join("photos")
        })
    }

    fn zone_names(&self) -> Vec<String> {
        self.zones.lock().unwrap().clone()
    }

    fn libraries(&self) -> Vec<PhotoLibrary> {
        self.zones
            .lock()
            .unwrap()
            .iter()
            .map(|zone| {
                PhotoLibrary::new_stub_with_zone(Box::new(self.world.clone()), zone)
                    .with_stub_indexing(*self.indexing.lock().unwrap())
            })
            .collect()
    }

    fn config(&self) -> CoreConfig {
        let directory = self.photos();
        let fields = resolve_path_derivation_fields(None).unwrap();
        let mut paths = PathDerivationConfig::from_path_fields(
            Arc::from(directory.as_path()),
            fields,
            crate::config::MediaSelection::default(),
        );
        paths.folder_structure = "%Y".into();
        let mut config = CoreConfig {
            directory,
            paths,
            albums: AlbumSelector::default(),
            smart_folders: crate::selection::SmartFolderSelector::None,
            unfiled: true,
            temp_suffix: ".kei-part".into(),
            concurrency: 4,
            retry: RetryConfig {
                max_retries: 0,
                base_delay_secs: 0,
                max_delay_secs: 0,
            },
            transfer: Transfer::All,
            bandwidth: None,
            metadata: None,
            refresh_metadata: false,
            min_free_bytes: 0,
            personality: crate::personality::Mode::Off,
        };
        if let Some(tweak) = *self.tweak.lock().unwrap() {
            tweak(&mut config);
        }
        config
    }

    fn state_path(&self) -> PathBuf {
        self.state_at
            .clone()
            .unwrap_or_else(|| self.root.path().join("state.sync.db"))
    }

    async fn state(&self) -> State {
        State::open(&self.state_path()).await.unwrap()
    }

    async fn run(&self) -> CycleReport {
        self.run_with(&CancellationToken::new()).await
    }

    async fn run_with(&self, cancel: &CancellationToken) -> CycleReport {
        self.try_run(cancel).await.unwrap()
    }

    async fn try_run(&self, cancel: &CancellationToken) -> anyhow::Result<CycleReport> {
        let state = State::open(&self.state_path()).await?;
        let config = self.config();
        run_cycle(
            &state,
            &self.libraries(),
            &config,
            &reqwest::Client::new(),
            cancel,
        )
        .await
    }

    fn push(&self, record: Value) {
        self.push_to("PrimarySync", record);
    }

    fn push_to(&self, zone: &str, record: Value) {
        let mut world = self.world.0.lock().unwrap();
        let name = record["recordName"].as_str().unwrap().to_owned();
        if record.get("deleted") == Some(&json!(true)) {
            assert!(
                record.get("recordType").is_none(),
                "iCloud sends no type with a record deleted for good; use `purged`"
            );
            world.current.remove(&name);
        } else {
            world.current.insert(name, record.clone());
        }
        if zone == "PrimarySync" {
            world.log.push(record);
        } else {
            world
                .other_logs
                .entry(zone.to_owned())
                .or_default()
                .push(record);
        }
    }

    /// Serve `bytes` for a master and return its record.
    async fn master(&self, name: &str, filename: &str, bytes: &[u8]) -> Value {
        self.master_delayed(name, filename, bytes, std::time::Duration::ZERO)
            .await
    }

    /// Like [`Self::master`], with each download taking at least `delay`.
    async fn master_delayed(
        &self,
        name: &str,
        filename: &str,
        bytes: &[u8],
        delay: std::time::Duration,
    ) -> Value {
        let version = format!("{name}-{}", self.bytes.lock().unwrap().len());
        self.bytes
            .lock()
            .unwrap()
            .insert(version.clone(), bytes.to_vec());
        Mock::given(url_path(format!("/media/{version}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_bytes(bytes.to_vec())
                    .set_delay(delay),
            )
            .mount(&self.server)
            .await;
        let checksum = crate::download::file::icloud_checksum_for_tests(bytes);
        json!({
            "recordName": name, "recordType": "CPLMaster",
            "fields": {
                "filenameEnc": {"value": filename, "type": "STRING"},
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {
                    "size": bytes.len(), "fileChecksum": checksum,
                    "downloadURL": format!("{}/media/{version}", self.server.uri())
                }},
                "resOriginalFileType": {"value": "public.jpeg"}
            }
        })
    }

    fn file(&self, relative: &str) -> Option<Vec<u8>> {
        std::fs::read(self.photos().join(relative)).ok()
    }

    fn take_positions(&self) -> Vec<Option<String>> {
        std::mem::take(&mut self.world.0.lock().unwrap().requested_positions)
    }

    fn take_lookups(&self) -> Vec<String> {
        std::mem::take(&mut self.world.0.lock().unwrap().looked_up)
    }
}

fn jpeg(tag: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
    bytes.extend_from_slice(tag.as_bytes());
    bytes
}

/// 2023-11-14 UTC.
const CAPTURED_MS: f64 = 1_700_000_000_000.0;

fn asset(name: &str, master: &str) -> Value {
    json!({
        "recordName": name, "recordType": "CPLAsset",
        "fields": {
            "masterRef": {"value": {"recordName": master, "zoneID": {"zoneName": "PrimarySync"}}},
            "assetDate": {"value": CAPTURED_MS},
            "addedDate": {"value": CAPTURED_MS}
        }
    })
}

fn album(name: &str, title: &str) -> Value {
    json!({
        "recordName": name, "recordType": "CPLAlbum",
        "fields": {"albumNameEnc": {"value": title, "type": "STRING"}, "albumType": {"value": 0}}
    })
}

fn member(asset: &str, album: &str) -> Value {
    json!({
        "recordName": format!("{asset}-IN-{album}"), "recordType": "CPLContainerRelation",
        "fields": {"containerId": {"value": album}, "itemId": {"value": asset}}
    })
}

fn sorted_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    out.sort();
    out
}

async fn library_with_album(h: &Harness) {
    h.push(album("AL", "Trip"));
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    h.push(asset("A2", "M2"));
    h.push(member("A2", "AL"));
    h.push(m2);
}

async fn media_requests(h: &Harness) -> usize {
    h.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.url.path().starts_with("/media/"))
        .count()
}

/// The asset record with an adjusted rendition served as `bytes`, as iCloud
/// reports a photo edited on a device.
async fn edited_asset(h: &Harness, name: &str, master: &str, bytes: &[u8]) -> Value {
    let served = h.master(&format!("{name}-edit"), "unused.JPG", bytes).await;
    with_fields(
        asset(name, master),
        json!({
            "resJPEGFullRes": served["fields"]["resOriginalRes"].clone(),
            "resJPEGFullFileType": {"value": "public.jpeg"},
            "adjustmentType": {"value": "com.apple.photo"}
        }),
    )
}

/// QuickTime bytes: an `ftyp` atom, then `tag`.
fn mov(tag: &str) -> Vec<u8> {
    let mut bytes = vec![0, 0, 0, 0x14];
    bytes.extend_from_slice(b"ftypqt  \0\0\0\0qt  ");
    bytes.extend_from_slice(tag.as_bytes());
    bytes
}

/// A resource field pointing at a fresh server URL for `bytes`.
async fn served_resource(h: &Harness, tag: &str, bytes: &[u8]) -> Value {
    h.master(tag, "unused.JPG", bytes).await["fields"]["resOriginalRes"].clone()
}

/// An unedited Live Photo: master `master` with still and motion.
async fn live_photo_named(h: &Harness, master: &str, name: &str, filename: &str) {
    let mut record = h
        .master(master, filename, &jpeg(&format!("{master} still")))
        .await;
    record["fields"]["resOriginalVidComplRes"] = served_resource(
        h,
        &format!("{master}-mov"),
        &mov(&format!("{master} motion")),
    )
    .await;
    record["fields"]["resOriginalVidComplFileType"] = json!({"value": "com.apple.quicktime-movie"});
    h.push(record);
    h.push(asset(name, master));
}

/// Every file under `root` with its bytes and modification time.
pub(super) fn snapshot(
    root: &Path,
) -> std::collections::BTreeMap<String, (Vec<u8>, std::time::SystemTime)> {
    sorted_files(root)
        .into_iter()
        .map(|file| {
            let path = root.join(&file);
            let bytes = std::fs::read(&path).unwrap();
            let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
            (file, (bytes, modified))
        })
        .collect()
}

fn backup_reasons(report: &CycleReport) -> Vec<(&'static str, u64)> {
    report
        .backup()
        .reasons
        .iter()
        .map(|reason| (reason.reason, reason.count))
        .collect()
}

async fn last_outcome(h: &Harness) -> Option<String> {
    h.state().await.last_run().await.unwrap().unwrap().outcome
}

const SHARED: &str = "SharedSync-ABCDEF12-0000";

fn with_fields(mut record: Value, fields: Value) -> Value {
    for (key, value) in fields.as_object().unwrap() {
        record["fields"][key] = value.clone();
    }
    record
}

/// An asset record iCloud sent without a capture date.
fn undated(name: &str, master: &str) -> Value {
    let mut record = asset(name, master);
    record["fields"]
        .as_object_mut()
        .unwrap()
        .remove("assetDate");
    record
}

fn account(user: &str) -> AccountOwner {
    AccountOwner::authenticated(
        user,
        "com",
        &serde_json::from_value(json!({"dsInfo": {"dsid": format!("dsid-{user}")}})).unwrap(),
    )
    .unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

fn checksum_of(record: &Value) -> String {
    record["fields"]["resOriginalRes"]["value"]["fileChecksum"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn favorite(name: &str, master: &str, on: bool) -> Value {
    let mut record = asset(name, master);
    record["fields"]["isFavorite"] = json!({"value": i64::from(on)});
    record
}

fn located(name: &str, master: &str) -> Value {
    with_fields(
        favorite(name, master, true),
        json!({"locationLatitude": {"value": 37.5}, "locationLongitude": {"value": -122.25}}),
    )
}

/// The recorded SHA-256 and state of the saved copy at `path`.
async fn recorded(h: &Harness, path: &str) -> (Option<String>, super::state::FileState) {
    let row = h.state().await.file_at(path).await.unwrap().unwrap();
    (row.sha256, row.state)
}

/// An owned previous-engine database recording copies as downloaded:
/// `(library, photo identity, absolute path, bytes, iCloud checksum)`. A
/// photo's second copy is recorded as an extra path, as album copies were.
fn legacy_copies(
    path: &Path,
    owner: &AccountOwner,
    copies: &[(&str, &str, PathBuf, Vec<u8>, String)],
) {
    crate::test_helpers::legacy_state_db(path, owner);
    let conn = rusqlite::Connection::open(path).unwrap();
    for (library, id, local, bytes, checksum) in copies {
        let inserted = conn
            .execute(
                "INSERT OR IGNORE INTO assets (library, id, version_size, checksum, filename,
                     created_at, size_bytes, media_type, status, local_path, last_seen_at,
                     local_checksum)
                 VALUES (?1, ?2, 'original', ?3, 'x.jpg', 0, ?4, 'photo', 'downloaded', ?5, 0, ?6)",
                rusqlite::params![
                    library,
                    id,
                    checksum,
                    bytes.len() as i64,
                    local.to_string_lossy(),
                    sha256_hex(bytes)
                ],
            )
            .unwrap();
        if inserted == 0 {
            conn.execute(
                "INSERT INTO asset_metadata_paths (library, id, version_size, local_path,
                     provider_checksum, local_checksum)
                 VALUES (?1, ?2, 'original', ?3, ?4, ?5)",
                rusqlite::params![
                    library,
                    id,
                    local.to_string_lossy(),
                    checksum,
                    sha256_hex(bytes)
                ],
            )
            .unwrap();
        }
    }
}

/// An owned previous-engine database recording `copies` as downloaded:
/// `(master, absolute path, size, sha256, iCloud checksum)`.
async fn legacy_state(
    path: &Path,
    owner: &AccountOwner,
    copies: &[(&str, PathBuf, u64, String, String)],
) {
    crate::test_helpers::legacy_state_db(path, owner);
    let conn = rusqlite::Connection::open(path).unwrap();
    for (master, local, size, sha256, checksum) in copies {
        conn.execute(
            "INSERT INTO assets (library, id, version_size, checksum, filename, created_at, size_bytes,
                 media_type, status, local_path, last_seen_at, local_checksum)
             VALUES ('PrimarySync', ?1, 'original', ?2, 'x.jpg', 0, ?3, 'photo', 'downloaded', ?4, 0, ?5)",
            rusqlite::params![master, checksum, *size as i64, local.to_string_lossy(), sha256],
        )
        .unwrap();
    }
}

/// Write `files` under the harness's download folder.
fn write_files(h: &Harness, files: &[(&str, Vec<u8>)]) {
    for (relative, bytes) in files {
        let path = h.photos().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
}

/// Build the new state from a previous-engine database, as the first
/// command after an upgrade does.
async fn upgrade_from(
    h: &Harness,
    copies: &[(&str, &str, PathBuf, Vec<u8>, String)],
) -> upgrade::ImportReport {
    legacy_copies(
        &h.root.path().join("state.db"),
        &account("upgrade@example.invalid"),
        copies,
    );
    prepare_upgrade(h).await
}

/// Build the new state from the previous-engine database at `state.db`.
async fn prepare_upgrade(h: &Harness) -> upgrade::ImportReport {
    upgrade::prepare(
        &h.root.path().join("state.db"),
        &h.root.path().join("state.sync.db"),
        &account("upgrade@example.invalid"),
        &h.photos(),
    )
    .await
    .unwrap()
    .unwrap()
}

fn downloads(report: &CycleReport) -> u64 {
    report.zones.iter().map(|zone| zone.drain.downloaded).sum()
}

async fn album_folders(h: &Harness) -> Vec<(String, Option<Vec<String>>)> {
    let mut folders: Vec<_> = h
        .state()
        .await
        .albums()
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.name, row.folder))
        .collect();
    folders.sort();
    folders
}

fn folder(name: &str) -> Option<Vec<String>> {
    Some(vec![name.to_owned()])
}

/// The path of each copy row, by asset.
fn row_paths(h: &Harness) -> Vec<(String, String)> {
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    let mut stmt = db
        .prepare("SELECT asset, path FROM files ORDER BY asset, path")
        .unwrap();
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// Photos for an upgrade test: `(n, albums, folders)` is `IMG_000n.JPG`,
/// asset `An`, in `albums`, saved by the previous release in each of
/// `folders`. Returns the copies that release recorded.
async fn saved_album_photos(
    h: &Harness,
    photos: &[(u32, &[&str], &[&str])],
) -> Vec<(&'static str, String, PathBuf, Vec<u8>, String)> {
    let mut recorded = Vec::new();
    for (index, albums, folders) in photos {
        let name = format!("IMG_000{index}.JPG");
        let bytes = jpeg(&name);
        let record = h.master(&format!("M{index}"), &name, &bytes).await;
        let checksum = checksum_of(&record);
        h.push(record);
        let id = format!("A{index}");
        h.push(asset(&id, &format!("M{index}")));
        for album_name in *albums {
            h.push(member(&id, album_name));
        }
        for dir in *folders {
            let relative = format!("{dir}/{name}");
            write_files(h, &[(&relative, bytes.clone())]);
            recorded.push((
                "PrimarySync",
                id.clone(),
                h.photos().join(&relative),
                bytes.clone(),
                checksum.clone(),
            ));
        }
    }
    recorded
}

/// An album iCloud sent without its name.
fn nameless_album(name: &str) -> Value {
    json!({
        "recordName": name, "recordType": "CPLAlbum",
        "fields": {"albumType": {"value": 0}}
    })
}

/// A folder that holds albums.
fn album_folder(name: &str, title: &str) -> Value {
    with_fields(album(name, title), json!({"albumType": {"value": 3}}))
}

/// `record`, an album or a folder, in the folder `parent`.
fn inside(record: Value, parent: &str) -> Value {
    with_fields(record, json!({"parentId": {"value": parent}}))
}

/// The photo `A1` with its master, in the album `AL`.
async fn photo_in_album(h: &Harness) -> Vec<Value> {
    vec![
        h.master("M1", "IMG_0001.JPG", &jpeg("one")).await,
        asset("A1", "M1"),
        member("A1", "AL"),
    ]
}

/// A record of any kind deleted for good, as iCloud sends it: the name is
/// all that is left. `Harness::push` refuses one that still has a type.
fn purged(name: &str) -> Value {
    json!({"recordName": name, "deleted": true})
}

fn deleted(record: Value) -> Value {
    with_fields(record, json!({"isDeleted": {"value": 1}}))
}

/// Names of the photos the catalog records as deleted, sorted.
async fn deleted_names(h: &Harness) -> Vec<String> {
    let deletions = h.state().await.deletions().await.unwrap();
    let mut names: Vec<String> = deletions.into_iter().map(|photo| photo.name).collect();
    names.sort();
    names
}

/// The one row of `asset`, as `(path, album, state, wanted)`.
async fn only_row(h: &Harness, asset: &str) -> (String, String, state::FileState, bool) {
    let state = h.state().await;
    let rows = state.files_for_asset("PrimarySync", asset).await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    (row.path.clone(), row.album.clone(), row.state, row.wanted)
}

/// The account lock `kei reset state` takes beside `location`'s files.
fn reset_lock(location: &access::Location) -> access::AccountLock<'_> {
    access::AccountLock {
        cookie_dir: location.current.parent().expect("state folder"),
        username: "me@example.invalid",
        realm: "com",
    }
}

/// A signed-in `kei sync` against the harness, as `runner::run` enters it:
/// a saved session, iCloud's sign-in endpoints on `apple`, whose
/// `/validate` answers with HTTP `validate` (200 accepts the session), and
/// the config the runner reads.
/// A test adjusts `config` before it calls [`SyncRun::run`].
struct SyncRun {
    apple: MockServer,
    data: tempfile::TempDir,
    username: &'static str,
    owner: AccountOwner,
    session: crate::auth::SharedSession,
    config: crate::config::Config,
    password: crate::password::PasswordProvider,
    notifier: crate::notifications::Notifier,
    shutdown: CancellationToken,
}

impl SyncRun {
    async fn new(h: &Harness, username: &'static str, validate: u16) -> Self {
        use wiremock::matchers::method;

        let apple = MockServer::start().await;
        let account_data: crate::auth::AccountLoginResponse = serde_json::from_value(json!({
            "dsInfo": {"dsid": "synthetic-principal"},
            "webservices": {"ckdatabasews": {"url": apple.uri()}},
            "hsaChallengeRequired": false,
            "hsaTrustedBrowser": true,
            "hasError": false,
            "serviceErrors": [],
            "iCDPEnabled": false,
        }))
        .unwrap();
        let data = crate::test_helpers::state_dir();
        std::fs::write(
            crate::auth::session_file_path(data.path(), username, "com"),
            serde_json::to_vec(&json!({
                "session_token": "synthetic-session-token",
                "trust_token": "synthetic-trust-token",
                "client_id": "synthetic-client",
            }))
            .unwrap(),
        )
        .unwrap();
        Mock::given(method("POST"))
            .and(url_path("/setup/ws/1/validate"))
            .respond_with(if validate == 200 {
                ResponseTemplate::new(200).set_body_json(&account_data)
            } else {
                ResponseTemplate::new(validate).set_body_string("{}")
            })
            .mount(&apple)
            .await;
        Mock::given(method("POST"))
            .and(url_path("/setup/ws/1/accountLogin"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&account_data))
            .mount(&apple)
            .await;

        let owner = AccountOwner::authenticated(username, "com", &account_data).unwrap();
        let mut session = crate::auth::session::Session::new(
            data.path(),
            username,
            "https://www.icloud.com",
            None,
        )
        .await
        .unwrap();
        session.bind_principal(&account_data, None).unwrap();

        let globals = crate::config::GlobalArgs {
            config_source: Default::default(),
            username: Some(username.to_owned()),
            domain: None,
            data_dir: Some(data.path().to_string_lossy().into_owned()),
        };
        let mut config = crate::config::Config::build(
            &globals,
            &crate::cli::PasswordArgs::default(),
            crate::cli::SyncArgs::default(),
            None,
        )
        .unwrap();
        config.download.directory = h.photos();
        config.auth.cookie_directory = data.path().to_path_buf();
        config.runtime.dry_run = false;
        Self {
            apple,
            data,
            username,
            owner,
            session: Arc::new(tokio::sync::RwLock::new(session)),
            config,
            password: Arc::new(|| panic!("the saved session is used; no password is read")),
            notifier: crate::notifications::Notifier::new(None),
            shutdown: CancellationToken::new(),
        }
    }

    /// Run `kei sync` until it finishes, or in watch mode until `shutdown`.
    async fn run(&self, h: &Harness) -> anyhow::Result<()> {
        let uri = self.apple.uri();
        let run = runner::run(runner::Run {
            config: &self.config,
            libraries: h.libraries(),
            session: self.session.clone(),
            owner: &self.owner,
            retry: RetryConfig {
                max_retries: 0,
                base_delay_secs: 0,
                max_delay_secs: 0,
            },
            shutdown: &self.shutdown,
            notifier: &self.notifier,
            metrics: None,
            password: &self.password,
            input_mode: crate::InputMode::NoInput,
            systemd: crate::systemd::SystemdNotifier::new(false),
            service_mode: false,
        });
        Box::pin(crate::auth::endpoints::with_test_endpoint(&uri, run)).await
    }

    /// The account's state files.
    async fn location(&self) -> access::Location {
        access::Location::resolve(self.data.path(), self.username, "com")
            .await
            .unwrap()
    }

    /// The account lock, as an offline command takes it.
    fn lock(&self) -> access::AccountLock<'_> {
        access::AccountLock {
            cookie_dir: self.data.path(),
            username: self.username,
            realm: "com",
        }
    }
}

/// The harness's state files, as `kei reset state` finds them.
fn harness_location(h: &Harness) -> access::Location {
    access::Location {
        legacy: h.root.path().join("state.db"),
        current: h.root.path().join("state.sync.db"),
    }
}

/// Bind the harness's state to `owner`, as a signed-in sync does.
async fn bind_harness(h: &Harness, owner: &AccountOwner) {
    let state = h.state().await;
    access::bind(&state, owner.key(), owner.provider_key())
        .await
        .unwrap();
    state.close().await.unwrap();
}

/// Run `sql` against the harness's state file, as an earlier sync left it.
fn edit_state(h: &Harness, sql: &str, params: impl rusqlite::Params) {
    rusqlite::Connection::open(h.root.path().join("state.sync.db"))
        .unwrap()
        .execute(sql, params)
        .unwrap();
}

/// `(meta_fields, meta_hash)` of the copy at `path`.
fn metadata_record(h: &Harness, path: &str) -> (Option<String>, Option<String>) {
    rusqlite::Connection::open(h.root.path().join("state.sync.db"))
        .unwrap()
        .query_row(
            "SELECT meta_fields, meta_hash FROM files WHERE path = ?1",
            [path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

/// Owner of the harness's state, as the startup check reads it.
async fn bound_location(h: &Harness) -> (access::Location, AccountOwner) {
    let owner = AccountOwner::configured("me@example.invalid", "com");
    let state = h.state().await;
    access::bind(&state, owner.key(), None).await.unwrap();
    state.close().await.unwrap();
    let location = access::Location {
        legacy: h.root.path().join("state.db"),
        current: h.root.path().join("state.sync.db"),
    };
    (location, owner)
}

fn entries(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The folder stop fails the cycle as a whole: health and the JSON report
/// count it as a failure, and a one-time sync exits 1 ("kei could not run
/// the cycle"). No library carries the error, so it is not reported as a
/// library that could not be read, and no library is caught up.
fn assert_cycle_failed(report: &CycleReport, problem: &str) {
    assert!(
        report
            .zones
            .iter()
            .all(|zone| zone.error.is_none() && !zone.caught_up),
        "{report:?}"
    );
    assert_eq!(report.health_problem().as_deref(), Some(problem));
    assert!(!report.complete());
    assert_eq!(
        super::runner::cycle_status(report, false),
        "partial_failure"
    );
    let failure = super::runner::cycle_failure(report).expect("the cycle failed");
    assert_eq!(failure.to_string(), problem);
    assert_eq!(crate::classify_exit_error(&failure).exit_code(), 1);
}

/// Photos in no selected album are left out.
fn only_albums(config: &mut CoreConfig) {
    config.unfiled = false;
}

/// Points `config`'s download folder at `new-folder` beside the photos.
fn new_folder(config: &mut CoreConfig) {
    let moved = config.directory.with_file_name("new-folder");
    config.directory = moved.clone();
    config.paths.directory = std::sync::Arc::from(moved.as_path());
}

/// A library where sync finds `2023/IMG_0001.JPG` already on disk with the
/// expected size but other bytes, as icloudpd or the user may have left it,
/// and downloads `Trip/IMG_0002.JPG` itself (#1048).
async fn found_in_place(h: &Harness) {
    library_with_album(h).await;
    write_files(h, &[("2023/IMG_0001.JPG", jpeg("uno"))]);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        (
            report.zones[0].drain.adopted,
            report.zones[0].drain.downloaded
        ),
        (1, 1)
    );
}

/// iCloud publishes a new version of `IMG_0001.JPG`.
async fn new_version_of_the_first_photo(h: &Harness) {
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v2")).await;
    h.push(m1);
}

/// `kei import-existing`: its adopt-only cycle and the hand-over after it.
async fn import_existing(h: &Harness) -> (CycleReport, state::Granted) {
    let mut core = h.config();
    core.transfer = Transfer::AdoptOnly;
    let state = h.state().await;
    crate::commands::import::import_cycle(
        &state,
        &h.libraries(),
        &core,
        &reqwest::Client::new(),
        &CancellationToken::new(),
    )
    .await
    .unwrap()
}

async fn row_at(h: &Harness, path: &str) -> state::FileRow {
    h.state().await.file_at(path).await.unwrap().unwrap()
}

async fn held(h: &Harness) -> state::HeldCopies {
    h.state().await.held_copies().await.unwrap()
}

/// A later cycle does nothing for a copy kept as it is. `needs_you` copies
/// kept from an iCloud update still leave the backup incomplete.
async fn assert_quiet(h: &Harness, needs_you: u64) {
    let media = media_requests(h).await;
    h.take_lookups();
    let quiet = h.run().await;
    let expected: &[(&str, u64)] = if needs_you == 0 {
        &[]
    } else {
        &[("needs_you", needs_you)]
    };
    assert_eq!(backup_reasons(&quiet), expected, "{quiet:?}");
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert!(
        h.take_lookups().is_empty(),
        "a quiet cycle looks nothing up"
    );
    assert_eq!(media_requests(h).await, media);
}

/// Make the copy at `path` read-only, or writable again: on Unix by its
/// owner write bit, on Windows by its read-only attribute, the two marks
/// kei reads.
fn set_read_only(path: &Path, read_only: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if read_only { 0o444 } else { 0o644 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    {
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_readonly(read_only);
        std::fs::set_permissions(path, permissions).unwrap();
    }
    // exFAT on Linux accepts a mode it cannot keep and leaves the file
    // writable. With the modes above, no write bit is the owner's clear.
    let kept = std::fs::metadata(path).unwrap().permissions().readonly();
    assert_eq!(
        kept,
        read_only,
        "the filesystem did not keep {} {}, so it cannot hold a read-only copy",
        if read_only { "read-only" } else { "writable" },
        path.display()
    );
}

/// A set of album or smart folder names.
fn names(names: &[&str]) -> std::collections::BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}
