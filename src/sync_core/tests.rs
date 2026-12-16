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
use crate::icloud::photos::{PhotoLibrary, PhotosSession};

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
    /// A zone whose smart folder queries fail.
    smart_fails_in: Option<String>,
    current: HashMap<String, Value>,
    page_size: usize,
    /// Positions iCloud refuses with `BAD_REQUEST`.
    rejected: HashSet<String>,
    /// Lookups that return a URL the server refuses, per record name.
    expire_next_lookups: HashMap<String, usize>,
    /// Cancel this token once the given number of pages has been served.
    cancel_after_pages: Option<(usize, CancellationToken)>,
    pages_served: usize,
    requested_positions: Vec<Option<String>>,
    looked_up: Vec<String>,
    /// Added to every record lookup, as network latency.
    lookup_delay: std::time::Duration,
    /// Record lookup requests served so far, and how many succeed before
    /// the rest fail.
    lookup_requests: usize,
    lookups_fail_after: Option<usize>,
}

/// The index behind the Photos app's library view, as a key of `World::smart`.
const LIBRARY_VIEW: &str = "CPLAssetAndMasterByAssetDateWithoutHiddenOrDeleted";

#[derive(Clone)]
struct FakeICloud(Arc<Mutex<World>>);

#[async_trait::async_trait]
impl PhotosSession for FakeICloud {
    async fn post(
        &self,
        url: &str,
        body: String,
        _headers: &[(&str, &str)],
    ) -> anyhow::Result<Value> {
        let body: Value = serde_json::from_str(&body)?;
        if url.contains("/records/lookup") {
            let delay = self.0.lock().unwrap().lookup_delay;
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
        }
        let mut world = self.0.lock().unwrap();
        if url.contains("/changes/zone") {
            let zone = body["zones"][0]["zoneID"]["zoneName"]
                .as_str()
                .unwrap()
                .to_owned();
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
            let records: Vec<Value> = members
                .iter()
                .skip(offset)
                .take(2)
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

    fn clone_box(&self) -> Box<dyn PhotosSession> {
        Box::new(self.clone())
    }
}

struct Harness {
    world: FakeICloud,
    zones: Mutex<Vec<String>>,
    /// What `CheckIndexingState` reports for every zone.
    indexing_finished: Mutex<bool>,
    /// Report a state kei does not recognize instead, as iCloud's `FAILED`.
    indexing_unavailable: Mutex<bool>,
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
            indexing_finished: Mutex::new(true),
            indexing_unavailable: Mutex::new(false),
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

    fn libraries(&self) -> Vec<PhotoLibrary> {
        self.zones
            .lock()
            .unwrap()
            .iter()
            .map(|zone| {
                let library = PhotoLibrary::new_stub_with_zone(Box::new(self.world.clone()), zone)
                    .with_stub_indexing(*self.indexing_finished.lock().unwrap());
                if *self.indexing_unavailable.lock().unwrap() {
                    library.with_stub_indexing_unavailable()
                } else {
                    library
                }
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
        let checksum = base64::engine::general_purpose::STANDARD.encode(version.as_bytes());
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

#[tokio::test]
async fn contract_repeat_cycle_is_quiet_after_a_full_listing_saves_unfiled_and_album_copies() {
    let h = Harness::new().await;
    library_with_album(&h).await;

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 2);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two"));
    assert_eq!(h.take_positions()[0], None);

    let second = h.run().await;
    assert!(second.complete());
    assert_eq!(second.zones[0].pages, 1);
    assert_eq!(second.zones[0].drain.downloaded, 0);
    assert_eq!(h.take_positions(), [Some("p6".to_owned())]);
    h.take_lookups();
    let third = h.run().await;
    assert_eq!(third.zones[0].drain.downloaded, 0);
    assert!(
        h.take_lookups().is_empty(),
        "a quiet cycle looks nothing up"
    );
}

fn no_albums(config: &mut CoreConfig) {
    config.albums = AlbumSelector::None;
}

fn all_but_trip(config: &mut CoreConfig) {
    config.albums = AlbumSelector::All {
        excluded: ["Trip".to_owned()].into(),
    };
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

/// Wait until the file server has received `count` media downloads, so a
/// test can act while they are in flight instead of after a guessed sleep.
#[cfg(unix)]
async fn media_requests_reach(h: &Harness, count: usize) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let seen = media_requests(h).await;
        if seen >= count {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "only {seen} of {count} media downloads reached the server"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

/// With no album selected, a photo in an album is saved with the photos
/// outside albums, as earlier releases did (#1150).
#[tokio::test]
async fn with_no_album_selected_album_photos_are_saved_as_unfiled() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(no_albums);
    library_with_album(&h).await;

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 2);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0002.JPG"]
    );
    assert_eq!(h.file("2023/IMG_0002.JPG").unwrap(), jpeg("two"));

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0002.JPG"]
    );
}

/// Only a selected album takes a photo out of the unfiled pass: a photo
/// whose only album is excluded is saved as unfiled, and a photo also in a
/// selected album is saved only there (#1150).
#[tokio::test]
async fn a_photo_only_in_excluded_albums_is_saved_as_unfiled() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(all_but_trip);
    library_with_album(&h).await;
    h.push(album("AH", "Home"));
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    h.push(member("A3", "AL"));
    h.push(member("A3", "AH"));

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 3);
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/IMG_0001.JPG",
            "2023/IMG_0002.JPG",
            "Home/IMG_0003.JPG"
        ]
    );

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

/// beta.4 planned album photos with no copy when their album was not
/// selected, and its upgrade then dropped their carried-over copies. The
/// next cycle re-plans every photo and takes over the file still on disk
/// instead of downloading it again (#1150).
#[tokio::test]
async fn a_state_planned_under_the_old_album_rule_takes_over_the_file_on_disk() {
    use sha2::Digest as _;

    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(no_albums);
    library_with_album(&h).await;
    assert!(h.run().await.complete());

    // The state beta.4 left: no row for the album photo, its file still on
    // disk from the previous release, and every photo planned under the
    // fingerprint beta.4 computed, which had no planner rules version.
    let config = h.config();
    let beta4 = format!(
        "{:x}",
        sha2::Sha256::digest(
            format!(
                "{:?}|{:?}|{:?}|{:?}|{}",
                config.paths,
                config.albums,
                config.smart_folders,
                config.unfiled,
                config.directory.display()
            )
            .as_bytes()
        )
    );
    assert_ne!(beta4, config.plan_fingerprint());
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    db.execute("DELETE FROM files WHERE asset = 'A2'", [])
        .unwrap();
    db.execute(
        "UPDATE kv SET value = ?1 WHERE key = 'plan_config'",
        [&beta4],
    )
    .unwrap();
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM assets WHERE dirty = 1", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap(),
        0
    );
    drop(db);
    let before = media_requests(&h).await;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.zones[0].drain.adopted, 1);
    assert_eq!(media_requests(&h).await, before, "nothing downloaded again");
    let state = h.state().await;
    let rows = state.files_for_asset("PrimarySync", "A2").await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].path, "2023/IMG_0002.JPG");
    assert_eq!(rows[0].album, "");
    drop(state);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0002.JPG"]
    );

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(media_requests(&h).await, before);
}

/// `verify` and `reconcile` fall back to the folder the last sync recorded
/// when no config names one, as the previous release's absolute paths did.
#[tokio::test]
async fn a_sync_records_the_folder_its_saved_paths_are_under() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let state = h.state().await;
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(h.photos())
    );
}

#[tokio::test]
async fn a_new_photo_needs_only_its_own_work() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    h.take_lookups();

    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    let report = h.run().await;
    assert!(report.complete());
    assert_eq!(report.zones[0].drain.downloaded, 1);
    let mut lookups = h.take_lookups();
    lookups.sort();
    assert_eq!(lookups, ["A3", "M3"]);
    assert_eq!(h.file("2023/IMG_0003.JPG").unwrap(), jpeg("three"));
}

/// Requests the media server received under `prefix`, per path.
async fn requests_under(h: &Harness, prefix: &str) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for request in h.server.received_requests().await.unwrap() {
        let path = request.url.path();
        if path.starts_with(prefix) {
            *counts.entry(path.to_owned()).or_default() += 1;
        }
    }
    counts
}

/// A master whose download URL always answers HTTP 500.
fn broken_master(h: &Harness, name: &str, filename: &str) -> Value {
    let checksum = base64::engine::general_purpose::STANDARD.encode(name.as_bytes());
    json!({
        "recordName": name, "recordType": "CPLMaster",
        "fields": {
            "filenameEnc": {"value": filename, "type": "STRING"},
            "itemType": {"value": "public.jpeg"},
            "resOriginalRes": {"value": {
                "size": 10, "fileChecksum": checksum,
                "downloadURL": format!("{}/broken/{name}", h.server.uri())
            }},
            "resOriginalFileType": {"value": "public.jpeg"}
        }
    })
}

/// `(id, state, attempts)` of every row whose path contains `needle`, in id order.
fn row_states(h: &Harness, needle: &str) -> Vec<(i64, String, i64)> {
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    let mut statement = db
        .prepare("SELECT id, state, attempts FROM files WHERE instr(path, ?1) > 0 ORDER BY id")
        .unwrap();
    statement
        .query_map([needle], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// A drain that stops with an error still reports the copies that failed
/// before it stopped, so the failure counter matches the copies marked
/// failed.
#[tokio::test]
async fn a_drain_that_stops_early_reports_the_failures_it_recorded() {
    let h = Harness::new().await;
    Mock::given(wiremock::matchers::path_regex("^/broken/.*"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&h.server)
        .await;
    for index in 0..super::drain::ASSETS_PER_BATCH * 3 {
        h.push(broken_master(
            &h,
            &format!("M1B{index:03}"),
            &format!("IMG_B{index:03}.JPG"),
        ));
        h.push(asset(&format!("A1B{index:03}"), &format!("M1B{index:03}")));
    }
    // The first batch's lookup works; the next one fails and stops the drain.
    h.world.0.lock().unwrap().lookups_fail_after = Some(1);
    let report = h.run().await;
    assert!(report.zones[0].error.is_some(), "{report:?}");
    let marked = row_states(&h, "IMG_B")
        .iter()
        .filter(|row| row.1 == "failed")
        .count() as u64;
    assert!(marked > 0, "{report:?}");
    assert_eq!(report.zones[0].drain.failed, marked, "{report:?}");
}

/// Copies that keep failing never hold up other work: a backlog of failed
/// copies larger than one page of the work queue, with retry times that
/// have come, is tried in the same cycle as new photos and new versions of
/// saved ones, whichever comes first in the queue. A queue that put failures
/// first and stopped after a page would skip the replacements; one that put
/// new work first and stopped after a page would skip failures.
#[tokio::test]
async fn contract_failed_copy_never_blocks_others_due_failures_and_new_work_share_a_cycle() {
    const BROKEN: usize = 205;
    let h = Harness::new().await;
    Mock::given(wiremock::matchers::path_regex("^/broken/.*"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&h.server)
        .await;
    // Initial durable state: three saved photos, planned first, then more
    // failing photos than one page of owed work holds.
    for index in 1..=3 {
        let master = h
            .master(
                &format!("M0G{index}"),
                &format!("IMG_G{index}.JPG"),
                &jpeg(&format!("g{index}")),
            )
            .await;
        h.push(master);
        h.push(asset(&format!("A0G{index}"), &format!("M0G{index}")));
    }
    for index in 0..BROKEN {
        h.push(broken_master(
            &h,
            &format!("M1B{index:03}"),
            &format!("IMG_B{index:03}.JPG"),
        ));
        h.push(asset(&format!("A1B{index:03}"), &format!("M1B{index:03}")));
    }
    let first = h.run().await;
    assert_eq!(first.zones[0].drain.downloaded, 3, "{first:?}");
    assert_eq!(first.zones[0].drain.failed, BROKEN as u64);
    let saved = row_states(&h, "IMG_G");
    let failing = row_states(&h, "IMG_B");
    assert_eq!(failing.len(), BROKEN);
    assert!(
        saved.iter().map(|row| row.0).max() < failing.iter().map(|row| row.0).min(),
        "the saved copies come before every failure in the queue"
    );
    assert!(failing.iter().all(|row| row.1 == "failed" && row.2 == 1));
    // More owed copies than one page of the work queue holds.
    const { assert!(BROKEN + 3 > super::drain::ROWS_PER_QUERY) };

    // Mutation: new versions of the saved photos and new photos arrive while
    // every failure is due again.
    for index in 1..=3 {
        let master = h
            .master(
                &format!("M0G{index}"),
                &format!("IMG_G{index}.JPG"),
                &jpeg(&format!("g{index} v2")),
            )
            .await;
        h.push(master);
    }
    for index in 1..=3 {
        let master = h
            .master(
                &format!("M2N{index}"),
                &format!("IMG_N{index}.JPG"),
                &jpeg(&format!("n{index}")),
            )
            .await;
        h.push(master);
        h.push(asset(&format!("A2N{index}"), &format!("M2N{index}")));
    }
    let second = h.run().await;
    assert_eq!(second.zones[0].drain.downloaded, 6, "{second:?}");
    assert_eq!(second.zones[0].drain.failed, BROKEN as u64);
    for index in 1..=3 {
        assert_eq!(
            h.file(&format!("2023/IMG_G{index}.JPG")).unwrap(),
            jpeg(&format!("g{index} v2"))
        );
        assert_eq!(
            h.file(&format!("2023/IMG_N{index}.JPG")).unwrap(),
            jpeg(&format!("n{index}"))
        );
    }
    let tried = requests_under(&h, "/broken/").await;
    assert_eq!(tried.len(), BROKEN);
    assert!(
        tried.values().all(|count| *count == 2),
        "every due failure was tried again"
    );
    assert!(row_states(&h, "IMG_G").iter().all(|row| row.1 == "done"));
    assert!(row_states(&h, "IMG_N").iter().all(|row| row.1 == "done"));
    assert!(
        row_states(&h, "IMG_B")
            .iter()
            .all(|row| row.1 == "failed" && row.2 == 2)
    );

    // Steady state: nothing new downloads, the failures are retried while
    // they are still due each cycle, then wait out their backoff without
    // holding up a photo that arrives meanwhile.
    let saved_files = snapshot(&h.photos());
    let third = h.run().await;
    assert_eq!(third.zones[0].drain.downloaded, 0);
    assert_eq!(snapshot(&h.photos()), saved_files);
    h.run().await;
    assert!(row_states(&h, "IMG_B").iter().all(|row| row.2 == 4));
    let master = h.master("M3N4", "IMG_N4.JPG", &jpeg("n4")).await;
    h.push(master);
    h.push(asset("A3N4", "M3N4"));
    let before = requests_under(&h, "/broken/").await;
    let backoff = h.run().await;
    assert_eq!(backoff.zones[0].drain.downloaded, 1);
    assert_eq!(
        backoff.zones[0].drain.failed, 0,
        "failures wait out their backoff"
    );
    assert_eq!(requests_under(&h, "/broken/").await, before);
    assert_eq!(h.file("2023/IMG_N4.JPG").unwrap(), jpeg("n4"));
}

/// Downloads stopped part way, as a stop request does, stay owed in the
/// state file: the next cycle, on a reopened state file, saves exactly the
/// copies still owed, and the one after downloads nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_after_downloads_stop_part_way() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config: &mut CoreConfig| config.concurrency = 1);
    for index in 1..=4 {
        let master = h
            .master_delayed(
                &format!("M{index}"),
                &format!("IMG_000{index}.JPG"),
                &jpeg(&format!("photo {index}")),
                std::time::Duration::from_millis(200),
            )
            .await;
        h.push(master);
        h.push(asset(&format!("A{index}"), &format!("M{index}")));
    }
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let photos = h.photos();
    // Stop the cycle once the first copy is saved, or after 30 seconds.
    let watcher = tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while sorted_files(&photos).iter().all(|f| !f.ends_with(".JPG")) {
            if tokio::time::Instant::now() >= deadline {
                stop.cancel();
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        stop.cancel();
        true
    });
    let first = h.run_with(&cancel).await;
    assert!(watcher.await.unwrap(), "a copy was saved before the stop");
    let saved_first = first.zones[0].drain.downloaded;
    assert!((1..4).contains(&saved_first), "{first:?}");
    assert_eq!(first.completeness.done, saved_first);
    assert_eq!(first.completeness.pending, 4 - saved_first);

    let second = h.run().await;
    assert!(second.complete(), "{second:?}");
    assert_eq!(second.zones[0].drain.downloaded, 4 - saved_first);
    for index in 1..=4 {
        assert_eq!(
            h.file(&format!("2023/IMG_000{index}.JPG")).unwrap(),
            jpeg(&format!("photo {index}"))
        );
    }
    assert_eq!(
        sorted_files(&h.photos()).len(),
        4,
        "no temporary file is left"
    );
    let completed = requests_under(&h, "/media/").await;
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(requests_under(&h, "/media/").await, completed);
}

/// The media corpus in `tests/data`, served as iCloud masters and saved
/// through the real planning, download and publication path. Each saved
/// copy holds the corpus bytes, matching the manifest's SHA-256 and the
/// hash kei recorded; a reopened state file then makes an unchanged cycle
/// download nothing.
#[tokio::test]
async fn the_media_corpus_is_saved_byte_for_byte_then_stays_quiet() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(data.join("media-manifest.json")).unwrap()).unwrap();
    let expected: HashMap<String, String> = manifest["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|file| !file["path"].as_str().unwrap().starts_with("heif-rewrite/"))
        .map(|file| {
            let path = file["path"].as_str().unwrap();
            let name = path.rsplit('/').next().unwrap().to_owned();
            (name, file["sha256"].as_str().unwrap().to_owned())
        })
        .collect();
    assert_eq!(expected.len(), 13, "the corpus guide counts 13 media files");
    let bytes = |name: &str| {
        let path = manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap())
            .find(|path| path.rsplit('/').next() == Some(name))
            .unwrap();
        std::fs::read(data.join(path)).unwrap()
    };
    let item_type = |name: &str| match name.rsplit('.').next().unwrap() {
        "heic" => "public.heic",
        "avif" => "public.avif",
        "png" => "public.png",
        "dng" => "com.adobe.raw-image",
        "mov" => "com.apple.quicktime-movie",
        "mp4" => "public.mpeg-4",
        _ => "public.jpeg",
    };

    let h = Harness::new().await;
    let mut names: Vec<&String> = expected.keys().collect();
    names.sort();
    for (index, name) in names.into_iter().enumerate() {
        if name == "apple-live.mov" {
            continue;
        }
        let master_name = format!("M{index:02}");
        let mut master = h.master(&master_name, name, &bytes(name)).await;
        master["fields"]["itemType"] = json!({"value": item_type(name)});
        master["fields"]["resOriginalFileType"] = json!({"value": item_type(name)});
        if name == "apple-live.heic" {
            // The Live Photo pair: its motion is the paired movie.
            master["fields"]["resOriginalVidComplRes"] =
                served_resource(&h, "live-motion", &bytes("apple-live.mov")).await;
            master["fields"]["resOriginalVidComplFileType"] =
                json!({"value": "com.apple.quicktime-movie"});
        }
        h.push(master);
        h.push(asset(&format!("A{index:02}"), &master_name));
    }

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 13, "{first:?}");
    let files = sorted_files(&h.photos());
    assert_eq!(files.len(), 13, "{files:?}");
    let mut seen: Vec<String> = Vec::new();
    let state = h.state().await;
    for file in &files {
        let saved = h.file(file).unwrap();
        let sha = sha256_hex(&saved);
        let corpus = expected
            .iter()
            .find(|(_, manifest_sha)| **manifest_sha == sha)
            .map(|(name, _)| name.clone())
            .unwrap_or_else(|| panic!("{file} does not hold corpus bytes"));
        seen.push(corpus);
        let row = state.file_at(file).await.unwrap().unwrap();
        assert_eq!(row.sha256.as_deref(), Some(sha.as_str()), "{file}");
        assert_eq!(row.state, state::FileState::Done);
    }
    drop(state);
    seen.sort();
    let mut all: Vec<String> = expected.keys().cloned().collect();
    all.sort();
    assert_eq!(seen, all, "every corpus file is saved once");

    let before = snapshot(&h.photos());
    let media = requests_under(&h, "/media/").await;
    let repeat = h.run().await;
    assert!(repeat.complete(), "{repeat:?}");
    assert_eq!(repeat.zones[0].drain.downloaded, 0);
    assert_eq!(requests_under(&h, "/media/").await, media);
    assert_eq!(snapshot(&h.photos()), before);
}

#[tokio::test]
async fn an_interrupted_listing_resumes_from_its_last_saved_page() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    let cancel = CancellationToken::new();
    h.world.0.lock().unwrap().cancel_after_pages = Some((1, cancel.clone()));
    let first = h.run_with(&cancel).await;
    assert!(!first.zones[0].caught_up);
    assert!(sorted_files(&h.photos()).is_empty());
    h.world.0.lock().unwrap().cancel_after_pages = None;
    h.take_positions();

    let second = h.run().await;
    assert!(second.complete(), "{second:?}");
    assert_eq!(h.take_positions()[0].as_deref(), Some("p3"));
    assert_eq!(sorted_files(&h.photos()).len(), 2);
}

#[tokio::test]
async fn listing_carries_on_while_icloud_indexes_then_repeats_once() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    *h.indexing_finished.lock().unwrap() = false;

    let first = h.run().await;
    assert!(first.zones[0].indexing);
    assert!(first.zones[0].caught_up);
    assert!(
        !first.complete(),
        "a listing during indexing is provisional"
    );
    assert_eq!(first.zones[0].drain.downloaded, 2);
    assert_eq!(h.take_positions()[0], None);

    // Still indexing: read changes as usual.
    h.run().await;
    assert_eq!(h.take_positions(), [Some("p6".to_owned())]);

    // Indexing finished: list from the start once, interrupted part way.
    *h.indexing_finished.lock().unwrap() = true;
    let cancel = CancellationToken::new();
    h.world.0.lock().unwrap().cancel_after_pages = Some((h.pages_served() + 1, cancel.clone()));
    let interrupted = h.run_with(&cancel).await;
    assert!(interrupted.zones[0].indexing);
    assert_eq!(h.take_positions(), [None]);
    h.world.0.lock().unwrap().cancel_after_pages = None;

    // The restart continues that listing instead of starting it again.
    let resumed = h.run().await;
    assert!(resumed.complete(), "{resumed:?}");
    assert!(!resumed.zones[0].indexing);
    assert_eq!(resumed.zones[0].drain.downloaded, 0);
    assert_eq!(h.take_positions(), [Some("p3".to_owned())]);

    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(h.take_positions(), [Some("p6".to_owned())]);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
}

#[tokio::test]
async fn an_index_icloud_reports_as_failed_does_not_hold_the_library() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.smart_folders = crate::selection::SmartFolderSelector::Named {
            included: ["Screenshots".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    for (asset_name, master, file) in [("A1", "M1", "PLAIN.JPG"), ("A2", "M2", "SHOT.JPG")] {
        let record = h.master(master, file, &jpeg(file)).await;
        h.push(record);
        h.push(asset(asset_name, master));
    }
    h.world
        .0
        .lock()
        .unwrap()
        .smart
        .insert("SCREENSHOT".into(), vec!["A2".into()]);
    // iCloud reports FAILED for good while the library reads normally.
    *h.indexing_unavailable.lock().unwrap() = true;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert!(!report.zones[0].indexing);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/PLAIN.JPG", "Screenshots/SHOT.JPG"]
    );
    h.take_positions();
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(h.take_positions(), [Some("p4".to_owned())], "no relist");
}

#[tokio::test]
async fn a_listing_taken_while_indexing_is_repeated_once_when_the_state_turns_failed() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    *h.indexing_finished.lock().unwrap() = false;
    let first = h.run().await;
    assert!(first.zones[0].indexing);
    h.take_positions();

    *h.indexing_unavailable.lock().unwrap() = true;
    let relisted = h.run().await;
    assert!(relisted.complete(), "{relisted:?}");
    assert!(!relisted.zones[0].indexing);
    assert_eq!(h.take_positions()[0], None, "listed again from the start");
    assert_eq!(relisted.zones[0].drain.downloaded, 0);

    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(h.take_positions(), [Some("p6".to_owned())]);
}

#[tokio::test]
async fn queried_smart_folders_wait_for_indexing_before_new_photos_are_placed() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.smart_folders = crate::selection::SmartFolderSelector::Named {
            included: ["Screenshots".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    for (asset_name, master, file) in [("A1", "M1", "PLAIN.JPG"), ("A2", "M2", "SHOT.JPG")] {
        let record = h.master(master, file, &jpeg(file)).await;
        h.push(record);
        h.push(asset(asset_name, master));
    }
    h.world
        .0
        .lock()
        .unwrap()
        .smart
        .insert("SCREENSHOT".into(), vec!["A2".into()]);
    *h.indexing_finished.lock().unwrap() = false;

    let waiting = h.run().await;
    assert!(waiting.zones[0].caught_up);
    assert_eq!(h.world.0.lock().unwrap().smart_queries, 0);
    assert!(
        sorted_files(&h.photos()).is_empty(),
        "a screenshot placed now would also be saved as unfiled"
    );

    *h.indexing_finished.lock().unwrap() = true;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/PLAIN.JPG", "Screenshots/SHOT.JPG"]
    );

    // Indexing again later: the stored members are kept and used.
    *h.indexing_finished.lock().unwrap() = false;
    let m3 = h.master("M3", "NEW.JPG", &jpeg("NEW.JPG")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    let report = h.run().await;
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/NEW.JPG", "2023/PLAIN.JPG", "Screenshots/SHOT.JPG"]
    );
}

#[tokio::test]
async fn a_malformed_record_does_not_hold_up_the_library() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.push(json!({"recordName": "BROKEN", "recordType": "CPLContainerRelation", "fields": {}}));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].skipped_records, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].skipped_records, 0);
}

#[test]
fn health_counts_new_failures_without_progress_not_repeated_ones() {
    let zone = |error: Option<&str>, drain: drain::DrainStats| ZoneReport {
        error: error.map(ToOwned::to_owned),
        drain,
        ..ZoneReport::default()
    };
    let report = |zones| CycleReport {
        zones,
        ..CycleReport::default()
    };
    let repeated = drain::DrainStats {
        failed: 1,
        ..Default::default()
    };
    assert_eq!(report(vec![zone(None, repeated)]).health_problem(), None);
    let new_with_progress = drain::DrainStats {
        failed: 2,
        newly_failed: 2,
        downloaded: 1,
        ..Default::default()
    };
    assert_eq!(
        report(vec![zone(None, new_with_progress)]).health_problem(),
        None
    );
    let stuck = drain::DrainStats {
        failed: 3,
        newly_failed: 3,
        ..Default::default()
    };
    assert!(report(vec![zone(None, stuck)]).health_problem().is_some());
    assert_eq!(
        report(vec![zone(Some("iCloud refused"), repeated)])
            .health_problem()
            .as_deref(),
        Some("iCloud refused")
    );

    // #1117: a copy whose metadata write failed does not count, however
    // often it fails; a metadata pass that stopped early does.
    let mut metadata_failed = zone(None, drain::DrainStats::default());
    metadata_failed.metadata.failed = 4;
    assert_eq!(report(vec![metadata_failed.clone()]).health_problem(), None);
    let mut metadata_stopped = metadata_failed;
    metadata_stopped.metadata_error = Some("database is locked".into());
    let problem = report(vec![metadata_stopped]).health_problem().unwrap();
    assert!(problem.contains("Metadata writes for"), "{problem}");
    assert!(problem.contains("database is locked"), "{problem}");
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

#[tokio::test]
async fn primary_naming_hands_the_plain_name_to_the_edit_and_back() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.edited_naming = crate::types::EditedNaming::Primary;
    });
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("original")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.run().await;
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
    let mtime = |relative: &str| {
        std::fs::metadata(h.photos().join(relative))
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
    };
    let first = mtime("2023/IMG_0001.JPG");
    assert!(
        (first - CAPTURED_MS / 1000.0).abs() < 2.0,
        "the first copy's time is {first}, not the capture time {}",
        CAPTURED_MS / 1000.0
    );

    // Edited on a device: the plain name takes the edit and the original
    // is kept beside it.
    let edited = edited_asset(&h, "A1", "M1", &jpeg("edit one")).await;
    h.push(edited);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0001_original.JPG"]
    );
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("edit one"));
    assert_eq!(
        h.file("2023/IMG_0001_original.JPG").unwrap(),
        jpeg("original")
    );
    // Scanners see the plain name change; the original keeps its capture time.
    assert!(mtime("2023/IMG_0001.JPG") > CAPTURED_MS / 1000.0 + 86_400.0);
    let original = mtime("2023/IMG_0001_original.JPG");
    assert!(
        (original - CAPTURED_MS / 1000.0).abs() < 2.0,
        "the original's time is {original}, not the capture time {}",
        CAPTURED_MS / 1000.0
    );

    // Edited again: only the plain name changes.
    let edited = edited_asset(&h, "A1", "M1", &jpeg("edit two")).await;
    h.push(edited);
    let report = h.run().await;
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("edit two"));

    // Reverted: the plain name holds the original again, and the copy
    // beside it stays.
    h.push(asset("A1", "M1"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0001_original.JPG"]
    );
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("original"));
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(sorted_files(&h.photos()).len(), 2);

    // Edited again after a local change to the plain name: the local file
    // is kept and reported, and the original beside it is reused.
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), jpeg("changed here")).unwrap();
    let edited = edited_asset(&h, "A1", "M1", &jpeg("edit three")).await;
    h.push(edited);
    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1);
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("changed here"));
    assert_eq!(
        h.file("2023/IMG_0001_original.JPG").unwrap(),
        jpeg("original")
    );
}

#[tokio::test]
async fn a_new_download_folder_gets_every_copy_not_moved_along() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    // Move one copy along by hand; the other stays behind.
    let moved = h.photos().with_file_name("moved");
    std::fs::create_dir_all(moved.join("2023")).unwrap();
    std::fs::rename(
        h.photos().join("2023/IMG_0001.JPG"),
        moved.join("2023/IMG_0001.JPG"),
    )
    .unwrap();
    *h.tweak.lock().unwrap() = Some(|config| {
        let moved = config.directory.with_file_name("moved");
        config.directory = moved.clone();
        config.paths.directory = std::sync::Arc::from(moved.as_path());
    });

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(
        sorted_files(&moved),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    assert_eq!(
        sorted_files(&h.photos()),
        ["Trip/IMG_0002.JPG"],
        "the old folder is left as it was"
    );
    let state = h.state().await;
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(moved)
    );
    state.close().await.unwrap();
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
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

/// A Live Photo in album `AL`: master `M1` with still and motion; the asset
/// optionally carries an edit of both.
async fn live_photo(h: &Harness, edit: Option<(&[u8], &[u8])>) {
    let mut master = h.master("M1", "IMG_0001.JPG", &jpeg("still")).await;
    master["fields"]["resOriginalVidComplRes"] = served_resource(h, "M1-mov", &mov("motion")).await;
    master["fields"]["resOriginalVidComplFileType"] = json!({"value": "com.apple.quicktime-movie"});
    h.push(master);
    let mut record = asset("A1", "M1");
    if let Some((still, motion)) = edit {
        record["fields"]["resJPEGFullRes"] = served_resource(h, "A1-still", still).await;
        record["fields"]["resJPEGFullFileType"] = json!({"value": "public.jpeg"});
        record["fields"]["resVidComplRes"] = served_resource(h, "A1-mov", motion).await;
        record["fields"]["resVidComplFileType"] = json!({"value": "com.apple.quicktime-movie"});
        record["fields"]["adjustmentType"] = json!({"value": "com.apple.photo"});
    }
    h.push(record);
}

fn contents(h: &Harness) -> Vec<(String, String)> {
    sorted_files(&h.photos())
        .into_iter()
        .map(|f| {
            let bytes = h.file(&f).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            let tag = text.rsplit(['\u{FFFD}', ' ']).next().unwrap_or_default();
            (f, tag.to_owned())
        })
        .collect()
}

#[tokio::test]
async fn a_handover_of_the_plain_name_published_before_a_simulated_crash_is_recorded_as_kei_s_own()
{
    fn primary(config: &mut CoreConfig) {
        config.paths.edited_naming = crate::types::EditedNaming::Primary;
    }
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(primary);
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("original")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.run().await;

    // Plan the edit without downloading it.
    let edit = jpeg("edit");
    let edited = edited_asset(&h, "A1", "M1", &edit).await;
    h.push(edited);
    *h.tweak.lock().unwrap() = Some(|config| {
        primary(config);
        config.transfer = Transfer::None;
    });
    h.run().await;
    // kei wrote its receipt, published the edit, then stopped.
    let state = h.state().await;
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    assert_eq!(row.rendition, "adjusted");
    state
        .set_pending(row.id, &sha256_hex(&edit), None)
        .await
        .unwrap();
    drop(state);
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), &edit).unwrap();

    *h.tweak.lock().unwrap() = Some(primary);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.completeness.modified, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), edit);
    assert_eq!(
        h.file("2023/IMG_0001_original.JPG").unwrap(),
        jpeg("original")
    );
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.sha256, Some(sha256_hex(&edit)));
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

#[tokio::test]
async fn primary_naming_moves_a_live_photos_still_and_motion_together_in_an_album() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.edited_naming = crate::types::EditedNaming::Primary;
    });
    h.push(album("AL", "Trip"));
    live_photo(&h, None).await;
    h.push(member("A1", "AL"));
    h.run().await;
    let pair = |still: &str, motion: &str| {
        [
            ("Trip/IMG_0001.JPG", still),
            ("Trip/IMG_0001.MOV", motion),
            ("Trip/IMG_0001_original.JPG", "still"),
            ("Trip/IMG_0001_original.MOV", "motion"),
        ]
        .map(|(path, tag)| (path.to_owned(), tag.to_owned()))
        .to_vec()
    };
    assert_eq!(
        contents(&h),
        pair("still", "motion")[..2].to_vec(),
        "no edit: plain names hold the originals"
    );

    live_photo(&h, Some((&jpeg("stilledit"), &mov("motionedit")))).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(contents(&h), pair("stilledit", "motionedit"));

    live_photo(&h, None).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_eq!(contents(&h), pair("still", "motion"));

    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(contents(&h), pair("still", "motion"));
}

/// A tiny valid JPEG whose pixel density encodes `n`, so every photo's
/// bytes differ.
#[cfg(feature = "xmp")]
fn tiny_jpeg(n: u16) -> Vec<u8> {
    let [hi, lo] = n.to_be_bytes();
    vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, hi, lo,
        0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9,
    ]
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

/// Run by `scripts/test-copies-stress.sh`. 300 photos, each in two albums,
/// give 600 copies with XMP sidecars across six cycles that each reopen the
/// state. Unrelated feed records, a settings change that plans every photo
/// again, and one photo joining an unselected album must download nothing
/// and rewrite only that photo's two sidecars; every other file keeps its
/// bytes and modification time.
#[cfg(feature = "xmp")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "copies stress; run by scripts/test-copies-stress.sh"]
async fn copies_stress_600_album_copies_with_sidecars_stay_quiet_across_reopens() {
    use crate::download::metadata_pass::{CaptureTimestampRepair, MetadataFlags, Settings};
    const PHOTOS: u16 = 300;
    const COPIES: u64 = 2 * PHOTOS as u64;

    fn selection(config: &mut CoreConfig) {
        config.albums = AlbumSelector::Named {
            included: ["Album A".to_owned(), "Album B".to_owned()].into(),
            excluded: Default::default(),
        };
        config.metadata = Some(Settings {
            embed: MetadataFlags::empty(),
            sidecar: MetadataFlags::LEGACY_SIDECAR | MetadataFlags::ALBUMS,
            repair: CaptureTimestampRepair::Preserve,
            temp_suffix: ".kei-part".into(),
        });
    }
    fn replanned(config: &mut CoreConfig) {
        selection(config);
        // Changes the planning fingerprint; no copy's path depends on it.
        config.unfiled = false;
    }

    let h = Harness::new().await;
    h.world.0.lock().unwrap().page_size = 200;
    *h.tweak.lock().unwrap() = Some(selection);
    h.push(album("ALA", "Album A"));
    h.push(album("ALB", "Album B"));
    for n in 0..PHOTOS {
        let (asset_name, master) = (format!("A{n:04}"), format!("M{n:04}"));
        let record = h
            .master(&master, &format!("IMG_{n:04}.JPG"), &tiny_jpeg(n + 1))
            .await;
        h.push(record);
        h.push(asset(&asset_name, &master));
        h.push(member(&asset_name, "ALA"));
        h.push(member(&asset_name, "ALB"));
    }
    let media_requests = async || {
        h.server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.url.path().starts_with("/media/"))
            .count()
    };

    // Cycle 1: every copy is downloaded once and gets its sidecar.
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, COPIES);
    assert_eq!(first.zones[0].metadata.written, COPIES, "{first:?}");
    let saved = snapshot(&h.photos());
    assert_eq!(saved.len(), 2 * COPIES as usize);
    for n in 0..PHOTOS {
        for album_folder in ["Album A", "Album B"] {
            let media = format!("{album_folder}/IMG_{n:04}.JPG");
            assert_eq!(saved[&media].0, tiny_jpeg(n + 1), "{media}");
            let xmp = String::from_utf8(saved[&format!("{media}.xmp")].0.clone()).unwrap();
            assert!(
                xmp.contains("Album A") && xmp.contains("Album B"),
                "{media}: {xmp}"
            );
        }
    }
    let downloads = media_requests().await;
    h.take_lookups();

    let quiet = |report: &CycleReport, cycle: &str| {
        assert!(report.complete(), "{cycle}: {report:?}");
        assert_eq!(
            report.zones[0].drain,
            drain::DrainStats::default(),
            "{cycle}"
        );
        assert_eq!(report.zones[0].metadata.written, 0, "{cycle}");
    };

    // Cycle 2: unrelated records arrive.
    h.push(json!({"recordName": "OPAQUE-1", "recordType": "FutureOpaque", "fields": {}}));
    h.push(album("ALC", "Album C"));
    let report = h.run().await;
    quiet(&report, "unrelated records");
    assert!(h.take_lookups().is_empty());
    assert_eq!(media_requests().await, downloads);
    assert_eq!(
        snapshot(&h.photos()),
        saved,
        "unrelated records rewrote files"
    );

    // Cycle 3: a settings change plans every photo again.
    *h.tweak.lock().unwrap() = Some(replanned);
    let report = h.run().await;
    quiet(&report, "replanned");
    assert_eq!(report.zones[0].plan.planned, u64::from(PHOTOS));
    assert_eq!(report.zones[0].metadata.unchanged, COPIES, "{report:?}");
    assert!(h.take_lookups().is_empty());
    assert_eq!(media_requests().await, downloads);
    assert_eq!(snapshot(&h.photos()), saved, "planning again rewrote files");

    // Cycle 4: one photo joins an unselected album. Only its sidecars change.
    h.push(member("A0000", "ALC"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain, drain::DrainStats::default());
    assert_eq!(report.zones[0].metadata.written, 2, "{report:?}");
    assert_eq!(media_requests().await, downloads);
    let changed = snapshot(&h.photos());
    let differing: Vec<&String> = saved
        .keys()
        .filter(|file| saved[*file] != changed[*file])
        .collect();
    assert_eq!(
        differing,
        ["Album A/IMG_0000.JPG.xmp", "Album B/IMG_0000.JPG.xmp"]
    );
    assert!(String::from_utf8_lossy(&changed["Album A/IMG_0000.JPG.xmp"].0).contains("Album C"));

    // Cycles 5 and 6: nothing changes, nothing is touched.
    for cycle in ["quiet", "quiet again"] {
        let report = h.run().await;
        quiet(&report, cycle);
        assert_eq!(report.zones[0].plan.planned, 0, "{cycle}");
        assert!(h.take_lookups().is_empty(), "{cycle}");
        assert_eq!(media_requests().await, downloads, "{cycle}");
        assert_eq!(snapshot(&h.photos()), changed, "{cycle}");
    }
}

/// Throughput under network latency. Prints the time to list and plan, and
/// files per second for downloads: 400 photos, each download taking 20 ms
/// and one in fifty taking 1.5 s like a large video, with 150 ms lookups.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "throughput benchmark; run with --ignored --nocapture"]
async fn bench_throughput_under_latency() {
    use std::time::{Duration, Instant};
    const PHOTOS: usize = 400;
    let h = Harness::new().await;
    {
        let mut world = h.world.0.lock().unwrap();
        world.page_size = 500;
        world.lookup_delay = Duration::from_millis(150);
    }
    for index in 0..PHOTOS {
        let delay = if index % 50 == 7 {
            Duration::from_millis(1500)
        } else {
            Duration::from_millis(20)
        };
        let master = format!("M{index:04}");
        let record = h
            .master_delayed(
                &master,
                &format!("IMG_{index:04}.JPG"),
                &jpeg(&master),
                delay,
            )
            .await;
        h.push(record);
        h.push(asset(&format!("A{index:04}"), &master));
    }

    *h.tweak.lock().unwrap() = Some(|config| {
        config.concurrency = 10;
        config.transfer = Transfer::None;
    });
    let start = Instant::now();
    h.run().await;
    let plan = start.elapsed();

    *h.tweak.lock().unwrap() = Some(|config| config.concurrency = 10);
    let start = Instant::now();
    let report = h.run().await;
    let drain = start.elapsed();
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, PHOTOS as u64);
    #[expect(clippy::cast_precision_loss, reason = "a small count")]
    let rate = PHOTOS as f64 / drain.as_secs_f64();
    eprintln!(
        "BENCH list+plan={:.2}s downloads={:.2}s files_per_sec={rate:.1} files_per_hour={:.0}",
        plan.as_secs_f64(),
        drain.as_secs_f64(),
        rate * 3600.0
    );
}

#[tokio::test]
async fn photos_with_one_name_planned_together_get_distinct_paths() {
    let h = Harness::new().await;
    // Three photos named alike on one day, planned in one batch; two have
    // the same size, so the size suffix collides too.
    for (asset_name, master, bytes) in [
        ("A1", "M1", jpeg("one")),
        ("A2", "M2", jpeg("two")),
        ("A3", "M3", jpeg("three")),
    ] {
        let record = h.master(master, "IMG_0001.JPG", &bytes).await;
        h.push(record);
        h.push(asset(asset_name, master));
    }
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 3);
    let files = sorted_files(&h.photos());
    assert_eq!(files.len(), 3, "{files:?}");
    let mut contents: Vec<Vec<u8>> = files.iter().map(|f| h.file(f).unwrap()).collect();
    contents.sort();
    let mut expected = vec![jpeg("one"), jpeg("two"), jpeg("three")];
    expected.sort();
    assert_eq!(contents, expected);
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(sorted_files(&h.photos()), files);
}

#[tokio::test]
#[tracing_test::traced_test]
async fn a_photo_in_an_album_without_a_name_waits_instead_of_vanishing() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.albums = AlbumSelector::All {
            excluded: Default::default(),
        };
    });
    h.push(json!({
        "recordName": "AL", "recordType": "CPLAlbum",
        "fields": {"albumType": {"value": 0}}
    }));
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.push(member("A1", "AL"));

    let report = h.run().await;
    assert_eq!(report.zones[0].plan.waiting, 1, "{report:?}");
    assert!(sorted_files(&h.photos()).is_empty());
    assert!(logs_contain(
        "Some albums arrived without a name; their photos wait until iCloud reports it"
    ));

    // The name arrives: the photo is saved in its album.
    h.push(album("AL", "Trip"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Trip/IMG_0001.JPG"]);
}

#[tokio::test]
async fn a_catalog_saved_without_album_names_is_listed_again_once() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    // A catalog from a build that did not ask for album fields.
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    db.execute("UPDATE albums SET title = NULL, folder = NULL", [])
        .unwrap();
    drop(db);
    h.take_positions();

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(h.take_positions()[0], None, "listed from the start");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(
        h.state().await.unnamed_albums("PrimarySync").await.unwrap(),
        0
    );

    // Once is enough.
    let quiet = h.run().await;
    assert_eq!(h.take_positions(), [Some("p6".to_owned())]);
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

#[tokio::test]
async fn a_rejected_position_relists_without_downloading_again() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let before = std::fs::metadata(h.photos().join("2023/IMG_0001.JPG")).unwrap();
    h.world.0.lock().unwrap().rejected.insert("p6".into());

    let report = h.run().await;
    assert!(report.zones[0].position_reset);
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    let after = std::fs::metadata(h.photos().join("2023/IMG_0001.JPG")).unwrap();
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());
    assert_eq!(sorted_files(&h.photos()).len(), 2);
}

#[tokio::test]
async fn an_expired_url_is_refreshed_once_in_the_same_cycle() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.world
        .0
        .lock()
        .unwrap()
        .expire_next_lookups
        .insert("M1".into(), 1);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));

    let h = Harness::new().await;
    library_with_album(&h).await;
    h.world
        .0
        .lock()
        .unwrap()
        .expire_next_lookups
        .insert("M1".into(), 5);
    let report = h.run().await;
    assert_eq!(report.completeness.failed, 1);
    assert_eq!(report.completeness.done, 1);
    h.world.0.lock().unwrap().expire_next_lookups.clear();
    let retried = h.run().await;
    assert!(retried.complete(), "{retried:?}");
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

/// `report.json`'s `backup` and the run's recorded outcome come from one
/// owner: the backup is complete exactly when the run is recorded complete.
#[tokio::test]
async fn the_backup_is_complete_exactly_when_the_run_is_recorded_complete() {
    let h = Harness::new().await;
    library_with_album(&h).await;

    // Interrupted after the first page: the listing is unfinished.
    let cancel = CancellationToken::new();
    h.world.0.lock().unwrap().cancel_after_pages = Some((1, cancel.clone()));
    let stopped = h.run_with(&cancel).await;
    assert_eq!(
        backup_reasons(&stopped),
        [("interrupted", 1), ("listing_unfinished", 1)]
    );
    assert_eq!(last_outcome(&h).await.as_deref(), Some("interrupted"));
    h.world.0.lock().unwrap().cancel_after_pages = None;

    // One copy keeps failing.
    h.world
        .0
        .lock()
        .unwrap()
        .expire_next_lookups
        .insert("M1".into(), 5);
    let failing = h.run().await;
    assert_eq!(backup_reasons(&failing), [("failed", 1)]);
    assert_eq!(failing.backup().as_str(), "incomplete");
    assert_eq!(last_outcome(&h).await.as_deref(), Some("incomplete"));

    // iCloud is indexing: the copy is saved, but the listing is provisional.
    h.world.0.lock().unwrap().expire_next_lookups.clear();
    *h.indexing_finished.lock().unwrap() = false;
    let indexing = h.run().await;
    assert_eq!(backup_reasons(&indexing), [("indexing", 1)]);
    assert_eq!(last_outcome(&h).await.as_deref(), Some("incomplete"));

    *h.indexing_finished.lock().unwrap() = true;
    let finished = h.run().await;
    assert!(finished.backup().is_complete(), "{finished:?}");
    assert_eq!(finished.backup().as_str(), "complete");
    assert_eq!(last_outcome(&h).await.as_deref(), Some("complete"));

    let quiet = h.run().await;
    assert!(quiet.backup().is_complete(), "{quiet:?}");
    assert_eq!(last_outcome(&h).await.as_deref(), Some("complete"));
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
}

/// The metadata backlog counts only copies the pass visits: in a selected
/// library and with a catalog record. Others are not "retried on its own".
#[tokio::test]
async fn the_metadata_backlog_counts_only_copies_the_pass_visits() {
    let root = crate::test_helpers::state_dir();
    let path = root.path().join("state.sync.db");
    let state = State::open(&path).await.unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "INSERT INTO assets (zone, name, body, deleted, hidden) VALUES
             ('PrimarySync', 'A1', '{}', 0, 0),
             ('SharedSync-X', 'S1', '{}', 0, 0);
         INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256, state)
             VALUES ('PrimarySync', 'A1', 'original', '', 'a.jpg', 4, 'c', 's', 'done'),
                    ('PrimarySync', 'GONE', 'original', '', 'b.jpg', 4, 'c', 's', 'done'),
                    ('SharedSync-X', 'S1', 'original', '', 'c.jpg', 4, 'c', 's', 'done');",
    )
    .unwrap();
    let backlog = |zones: &[&str]| {
        let state = state.clone();
        let zones = zones.iter().map(|zone| (*zone).to_owned()).collect();
        async move { super::metadata::backlog(&state, zones).await.unwrap() }
    };
    let counts = |owed, refused| super::state::MetadataBacklog { owed, refused };
    assert_eq!(backlog(&["PrimarySync"]).await, counts(1, 0));
    assert_eq!(
        backlog(&["PrimarySync", "SharedSync-X"]).await,
        counts(2, 0)
    );
    assert_eq!(backlog(&[]).await, counts(0, 0));
    assert_eq!(backlog(&["PrimarySync"]).await, counts(1, 0), "unchanged");
}

#[test]
fn an_owed_copy_leaves_the_backup_incomplete_with_its_count() {
    let mut report = CycleReport::default();
    report.zones.push(ZoneReport {
        caught_up: true,
        ..ZoneReport::default()
    });
    assert!(report.backup().is_complete());
    report.completeness.pending = 4;
    assert_eq!(backup_reasons(&report), [("owed", 4)]);
    assert_eq!(report.backup().reasons_line(), "owed=4");
}

#[tokio::test]
async fn contract_replace_requires_recorded_bytes_new_versions_replace_only_untouched_files() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let edited = h.photos().join("Trip/IMG_0002.JPG");
    std::fs::write(&edited, jpeg("edited locally")).unwrap();

    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v2")).await;
    h.push(m1);
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two v2")).await;
    h.push(m2);
    let report = h.run().await;
    assert_eq!(report.zones[0].drain.downloaded, 1, "{report:?}");
    assert_eq!(report.zones[0].drain.modified, 1, "{report:?}");
    assert_eq!(report.completeness.modified, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("edited locally"));
    assert_eq!(sorted_files(&h.photos()).len(), 2);
}

/// #1308: a locally modified copy whose file holds the bytes kei recorded
/// again is kei's again. The next cycle saves the version it held back, and
/// the cycle after that has nothing to do.
#[tokio::test]
async fn a_locally_modified_copy_restored_to_its_recorded_bytes_is_updated_again() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let path = h.photos().join("Trip/IMG_0002.JPG");
    let saved = std::fs::read(&path).unwrap();
    std::fs::write(&path, jpeg("edited locally")).unwrap();
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two v2")).await;
    h.push(m2);
    let report = h.run().await;
    assert_eq!(report.zones[0].drain.modified, 1);
    assert_eq!(
        row_at(&h, "Trip/IMG_0002.JPG").await.state,
        state::FileState::Modified
    );

    // Still changed: kept, nothing downloaded.
    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("edited locally"));

    // Restored: the held-back version replaces it.
    std::fs::write(&path, &saved).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.completeness.modified, 0);
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two v2"));
    let row = row_at(&h, "Trip/IMG_0002.JPG").await;
    assert_eq!(row.state, state::FileState::Done);
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("two v2"))));
    assert_eq!(sorted_files(&h.photos()).len(), 2);

    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two v2"));
}

/// #1308: a locally modified copy kei did not write stays locally modified
/// when its file holds the recorded bytes again; only the user hands it to
/// kei (#1048).
#[tokio::test]
async fn a_restored_copy_kei_did_not_write_is_not_taken_back() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let path = h.photos().join("Trip/IMG_0002.JPG");
    let saved = std::fs::read(&path).unwrap();
    std::fs::write(&path, jpeg("edited locally")).unwrap();
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two v2")).await;
    h.push(m2);
    h.run().await;
    edit_state(
        &h,
        "UPDATE files SET may_replace = 0 WHERE path = ?1",
        ["Trip/IMG_0002.JPG"],
    );
    std::fs::write(&path, &saved).unwrap();

    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.zones[0].drain.held, 0);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), saved);
    assert_eq!(
        row_at(&h, "Trip/IMG_0002.JPG").await.state,
        state::FileState::Modified
    );
}

/// #1308: a locally modified copy whose file is gone stays locally
/// modified; only a file holding the recorded bytes is taken back.
#[tokio::test]
async fn a_missing_locally_modified_copy_is_not_taken_back() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let path = h.photos().join("Trip/IMG_0002.JPG");
    std::fs::write(&path, jpeg("edited locally")).unwrap();
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two v2")).await;
    h.push(m2);
    h.run().await;
    std::fs::remove_file(&path).unwrap();

    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert!(!path.exists());
    assert_eq!(
        row_at(&h, "Trip/IMG_0002.JPG").await.state,
        state::FileState::Modified
    );
}

/// On a Linux filesystem that cannot swap two files, a new version's
/// replacement moves the old copy aside first. When a run stopped with it
/// there, the next cycle finishes the job. With nothing at the copy's path,
/// the old copy goes back and the new version then replaces it. With the new
/// version already in place, the old copy goes because it holds the bytes
/// the row recorded, and the new version is recorded without a request.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn contract_replace_requires_recorded_bytes_a_stopped_move_aside_is_finished_next_cycle() {
    use sha2::Digest as _;
    let aside = |copy: &Path| {
        let name = copy.file_name().unwrap().as_encoded_bytes();
        copy.with_file_name(format!(".kei-moved-aside-{:x}", sha2::Sha256::digest(name)))
    };
    for installed in [false, true] {
        let h = Harness::new().await;
        library_with_album(&h).await;
        h.run().await;
        let files = sorted_files(&h.photos());
        let copy = h.photos().join("2023/IMG_0001.JPG");
        let moved = aside(&copy);
        std::fs::rename(&copy, &moved).unwrap();
        if installed {
            std::fs::write(&copy, jpeg("one v2")).unwrap();
            edit_state(
                &h,
                "UPDATE files SET pending_sha = ?1 WHERE path = '2023/IMG_0001.JPG'",
                rusqlite::params![sha256_hex(&jpeg("one v2"))],
            );
        }
        let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v2")).await;
        h.push(m1);
        let requests = media_requests(&h).await;

        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        // A replacement found finished counts as saved, with no request.
        assert_eq!(report.zones[0].drain.downloaded, 1);
        assert_eq!(
            media_requests(&h).await - requests,
            usize::from(!installed),
            "installed={installed}"
        );
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
        assert!(!moved.exists(), "installed={installed}");
        let row = row_at(&h, "2023/IMG_0001.JPG").await;
        assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one v2"))));
        assert_eq!(row.pending_sha, None);
        assert_eq!(sorted_files(&h.photos()), files);

        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(sorted_files(&h.photos()), files);
    }
}

/// A file an interrupted replacement left beside a copy, that kei cannot
/// identify, blocks replacing the copy. A new version then waits without a
/// download, every cycle, instead of being downloaded and refused. Once the
/// file is gone, the next cycle downloads and saves the new version.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_new_version_waits_without_downloading_while_an_unidentified_file_blocks_it() {
    use sha2::Digest as _;
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let copy = h.photos().join("2023/IMG_0001.JPG");
    let name = copy.file_name().unwrap().as_encoded_bytes();
    let left = copy.with_file_name(format!(".kei-moved-aside-{:x}", sha2::Sha256::digest(name)));
    std::fs::write(&left, b"bytes no row recorded").unwrap();
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v2")).await;
    h.push(m1);
    let last_error = || {
        rusqlite::Connection::open(h.root.path().join("state.sync.db"))
            .unwrap()
            .query_row(
                "SELECT last_error FROM files WHERE path = '2023/IMG_0001.JPG'",
                [],
                |row| row.get::<_, Option<String>>(0),
            )
            .unwrap()
    };

    for _ in 0..2 {
        let requests = media_requests(&h).await;
        let report = h.run().await;
        assert_eq!(media_requests(&h).await, requests, "nothing downloaded");
        assert_eq!(report.zones[0].drain.downloaded, 0);
        assert_eq!(report.zones[0].drain.failed, 0);
        assert_eq!(report.zones[0].drain.waiting, 1);
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
        assert_eq!(std::fs::read(&left).unwrap(), b"bytes no row recorded");
        assert_eq!(
            last_error().as_deref(),
            Some(super::drain::BLOCKED_BY_MOVED_ASIDE)
        );
    }

    std::fs::remove_file(&left).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
}

#[tokio::test]
async fn contract_sync_never_deletes_album_paths_are_stable_and_departed_copies_stay() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;

    h.push(album("AL", "Renamed Trip"));
    let m4 = h.master("M4", "IMG_0004.JPG", &jpeg("four")).await;
    h.push(m4);
    h.push(asset("A4", "M4"));
    h.push(member("A4", "AL"));
    h.push(json!({"recordName": "A2-IN-AL", "deleted": true}));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/IMG_0001.JPG",
            "2023/IMG_0002.JPG",
            "Trip/IMG_0002.JPG",
            "Trip/IMG_0004.JPG"
        ]
    );
    // The departed copy stays on disk but is no longer owed.
    assert_eq!(report.completeness.done, 3);
    let second = h.run().await;
    assert_eq!(second.zones[0].drain.downloaded, 0);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two"));
}

/// A copy that stops being wanted keeps its file, and the user may remove
/// it. When the photo comes back, kei checks for the file and downloads it
/// again if it is gone (#1160).
#[tokio::test]
async fn an_album_copy_wanted_again_after_its_file_was_removed_is_downloaded_again() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    h.push(json!({"recordName": "A2-IN-AL", "deleted": true}));
    let left = h.run().await;
    assert!(left.complete(), "{left:?}");
    std::fs::remove_file(h.photos().join("Trip/IMG_0002.JPG")).unwrap();
    let before = media_requests(&h).await;

    h.push(member("A2", "AL"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(media_requests(&h).await, before + 1);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two"));
    let state = h.state().await;
    let row = state.file_at("Trip/IMG_0002.JPG").await.unwrap().unwrap();
    assert!(row.wanted);
    assert_eq!(row.state, state::FileState::Done);
    assert!(
        super::missing_saved_copies(&state, &h.photos())
            .await
            .unwrap()
            .is_empty(),
        "nothing is left for reconcile"
    );
    drop(state);

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(media_requests(&h).await, before + 1);
}

/// A Live Photo restored from Recently Deleted gets back only the half whose
/// file was removed; the other half is left as it is.
#[tokio::test]
async fn a_restored_live_photo_gets_back_only_the_removed_half() {
    let h = Harness::new().await;
    live_photo_named(&h, "M1", "A1", "IMG_0001.JPG").await;
    h.run().await;
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0001.MOV"]
    );
    h.push(with_fields(
        asset("A1", "M1"),
        json!({"isDeleted": {"value": 1}}),
    ));
    let deleted = h.run().await;
    assert_eq!(deleted.completeness.done, 0, "{deleted:?}");
    std::fs::remove_file(h.photos().join("2023/IMG_0001.MOV")).unwrap();
    let still = std::fs::metadata(h.photos().join("2023/IMG_0001.JPG"))
        .unwrap()
        .modified()
        .unwrap();
    let before = media_requests(&h).await;

    h.push(asset("A1", "M1"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.completeness.done, 2);
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(media_requests(&h).await, before + 1);
    assert_eq!(h.file("2023/IMG_0001.MOV").unwrap(), mov("M1 motion"));
    assert_eq!(
        std::fs::metadata(h.photos().join("2023/IMG_0001.JPG"))
            .unwrap()
            .modified()
            .unwrap(),
        still,
        "the still was not touched"
    );

    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(media_requests(&h).await, before + 1);
}

/// A copy whose whole album folder was removed while it was not wanted is
/// downloaded again when it is wanted again.
#[tokio::test]
async fn an_album_copy_wanted_again_after_its_folder_was_removed_is_downloaded_again() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    h.push(json!({"recordName": "A2-IN-AL", "deleted": true}));
    let left = h.run().await;
    assert!(left.complete(), "{left:?}");
    std::fs::remove_dir_all(h.photos().join("Trip")).unwrap();

    h.push(member("A2", "AL"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two"));

    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
}

/// A copy whose path cannot be checked when it is wanted again stays saved,
/// so the error does not hold up other downloads in the zone.
#[tokio::test]
async fn a_copy_wanted_again_at_a_path_that_cannot_be_checked_stays_saved() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    h.push(json!({"recordName": "A2-IN-AL", "deleted": true}));
    h.run().await;
    // The album folder is replaced by a file, so checking the copy's path
    // fails with "not a directory" rather than "not found".
    std::fs::remove_dir_all(h.photos().join("Trip")).unwrap();
    std::fs::write(h.photos().join("Trip"), b"not a folder").unwrap();

    h.push(member("A2", "AL"));
    let m4 = h.master("M4", "IMG_0004.JPG", &jpeg("four")).await;
    h.push(m4);
    h.push(asset("A4", "M4"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        report.zones[0].drain.downloaded, 1,
        "the new photo still downloads"
    );
    assert_eq!(h.file("2023/IMG_0004.JPG").unwrap(), jpeg("four"));
    let state = h.state().await;
    let row = state.file_at("Trip/IMG_0002.JPG").await.unwrap().unwrap();
    assert!(row.wanted);
    assert_eq!(row.state, state::FileState::Done);
    drop(state);
    assert_eq!(
        h.file("Trip").unwrap(),
        b"not a folder",
        "nothing is replaced"
    );

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
}

/// An unhidden photo whose file is still there is saved as it was: the check
/// downloads nothing.
#[tokio::test]
async fn an_unhidden_photo_with_its_file_in_place_downloads_nothing() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    h.push(with_fields(
        asset("A1", "M1"),
        json!({"isHidden": {"value": 1}}),
    ));
    h.run().await;
    let before = media_requests(&h).await;

    h.push(asset("A1", "M1"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.completeness.done, 2);
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(media_requests(&h).await, before);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
}

#[tokio::test]
async fn contract_unknown_provider_identity_remains_pending_until_its_master_arrives() {
    let h = Harness::new().await;
    h.push(asset("A1", "M1"));
    let report = h.run().await;
    assert_eq!(report.zones[0].plan.waiting, 1);
    assert!(sorted_files(&h.photos()).is_empty());

    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(m1);
    let other = h
        .master("M9", "IMG_0001.JPG", &jpeg("a different photo"))
        .await;
    h.push(other);
    h.push(asset("A9", "M9"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let files = sorted_files(&h.photos());
    assert_eq!(files.len(), 2);
    assert!(files.contains(&"2023/IMG_0001.JPG".to_owned()));
}

#[tokio::test]
async fn an_existing_file_with_the_same_size_is_adopted() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    std::fs::create_dir_all(h.photos().join("2023")).unwrap();
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), jpeg("one")).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.adopted, 1);
    assert_eq!(report.zones[0].drain.downloaded, 1);
}

const SHARED: &str = "SharedSync-ABCDEF12-0000";

fn stand_in(name: &str, target: &str) -> Value {
    json!({
        "recordName": name, "recordType": "CPLAsset",
        "fields": {
            "assetDate": {"value": CAPTURED_MS},
            "isSparsePrivateRecord": {"value": 1, "type": "INT64"},
            "linkedShareRecordName": {"value": target, "type": "STRING"},
            "linkedShareZoneName": {"value": SHARED, "type": "STRING"},
            "linkedShareZoneOwner": {"value": {"recordName": "_owner"}, "type": "REFERENCE"}
        }
    })
}

fn with_fields(mut record: Value, fields: Value) -> Value {
    for (key, value) in fields.as_object().unwrap() {
        record["fields"][key] = value.clone();
    }
    record
}

#[tokio::test]
async fn shared_library_photos_follow_their_personal_library_albums() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    h.push(album("AL", "Trip"));
    h.push(stand_in("P1", "S1"));
    h.push(member("P1", "AL"));
    let s1 = h.master("MS1", "IMG_S1.JPG", &jpeg("shared one")).await;
    h.push_to(SHARED, s1);
    h.push_to(SHARED, asset("S1", "MS1"));
    let s2 = h.master("MS2", "IMG_S2.JPG", &jpeg("shared two")).await;
    h.push_to(SHARED, s2);
    h.push_to(SHARED, asset("S2", "MS2"));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_S2.JPG", "Trip/IMG_S1.JPG"]
    );
    assert_eq!(
        report
            .zones
            .iter()
            .map(|zone| zone.plan.waiting)
            .sum::<u64>(),
        0
    );

    // The stand-in leaves the album: its shared photo becomes unfiled and
    // the album copy stays.
    h.push(json!({"recordName": "P1-IN-AL", "deleted": true}));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_S1.JPG", "2023/IMG_S2.JPG", "Trip/IMG_S1.JPG"]
    );
}

#[tokio::test]
async fn a_shared_photo_with_two_stand_ins_in_one_album_gets_one_album_copy() {
    // Regression for #1145: each stand-in's membership listed the album
    // again, and the second copy broke the files key.
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    h.push(album("AL", "Trip"));
    h.push(stand_in("P1", "S1"));
    h.push(stand_in("P2", "S1"));
    h.push(member("P1", "AL"));
    h.push(member("P2", "AL"));
    let s1 = h.master("MS1", "IMG_S1.JPG", &jpeg("shared one")).await;
    h.push_to(SHARED, s1);
    h.push_to(SHARED, asset("S1", "MS1"));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Trip/IMG_S1.JPG"]);
    let rows = h.state().await.files_for_asset(SHARED, "S1").await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].album.as_str(), rows[0].path.as_str()),
        ("AL", "Trip/IMG_S1.JPG")
    );

    // An unchanged cycle owes nothing and adds no row.
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let drained: u64 = report.zones.iter().map(|zone| zone.drain.downloaded).sum();
    assert_eq!(drained, 0);
    assert_eq!(sorted_files(&h.photos()), ["Trip/IMG_S1.JPG"]);
    assert_eq!(
        h.state()
            .await
            .files_for_asset(SHARED, "S1")
            .await
            .unwrap()
            .len(),
        1
    );

    // One stand-in leaving keeps the photo in the album through the other.
    h.push(json!({"recordName": "P1-IN-AL", "deleted": true}));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Trip/IMG_S1.JPG"]);
}

#[tokio::test]
async fn smart_folders_take_their_photos_out_of_unfiled() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.smart_folders = crate::selection::SmartFolderSelector::Named {
            included: [
                "Favorites".to_owned(),
                "Screenshots".to_owned(),
                "Hidden".to_owned(),
            ]
            .into(),
            excluded: Default::default(),
        };
    });
    for (asset_name, master, file) in [
        ("A1", "M1", "FAV.JPG"),
        ("A2", "M2", "SHOT.JPG"),
        ("A3", "M3", "HIDDEN.JPG"),
        ("A4", "M4", "PLAIN.JPG"),
    ] {
        let record = h.master(master, file, &jpeg(file)).await;
        h.push(record);
        let record = match asset_name {
            "A1" => with_fields(asset("A1", "M1"), json!({"isFavorite": {"value": 1}})),
            "A3" => with_fields(asset("A3", "M3"), json!({"isHidden": {"value": 1}})),
            _ => asset(asset_name, master),
        };
        h.push(record);
    }
    h.world
        .0
        .lock()
        .unwrap()
        .smart
        .insert("SCREENSHOT".into(), vec!["A2".into()]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/PLAIN.JPG",
            "Favorites/FAV.JPG",
            "Hidden/HIDDEN.JPG",
            "Screenshots/SHOT.JPG"
        ]
    );

    let report = h.run().await;
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert!(report.complete());

    // Leaving a queried folder makes the photo unfiled; its old copy stays.
    h.world
        .0
        .lock()
        .unwrap()
        .smart
        .insert("SCREENSHOT".into(), Vec::new());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert!(sorted_files(&h.photos()).contains(&"2023/SHOT.JPG".to_owned()));
    assert!(sorted_files(&h.photos()).contains(&"Screenshots/SHOT.JPG".to_owned()));
}

fn merged_into(name: &str, master: &str, survivor: &str) -> Value {
    with_fields(
        asset(name, master),
        json!({"remappedRef": {"value": {"recordName": survivor, "zoneID": {"zoneName": "PrimarySync"}}}}),
    )
}

/// `burstFlags` as libraries compared with the Photos app carry them.
const BURST_UNPICKED: i64 = 2;
const BURST_KEPT: i64 = 8;
const BURST_KEY: i64 = 16;

fn burst_frame(name: &str, master: &str, burst: &str, flags: i64) -> Value {
    with_fields(
        asset(name, master),
        json!({"burstId": {"value": burst}, "burstFlags": {"value": flags}}),
    )
}

/// Plain `KEEP`, `DUP` merged into it, and a burst of its key frame `PICK`
/// and the unpicked `FRAME`, with `FRAME` also in the album "Trip".
async fn merged_and_burst_library(h: &Harness) {
    h.push(album("AL", "Trip"));
    for (master, file) in [
        ("M1", "KEEP.JPG"),
        ("M2", "DUP.JPG"),
        ("M3", "PICK.JPG"),
        ("M4", "FRAME.JPG"),
    ] {
        let record = h.master(master, file, &jpeg(file)).await;
        h.push(record);
    }
    h.push(asset("A1", "M1"));
    h.push(merged_into("A2", "M2", "A1"));
    h.push(burst_frame("A3", "M3", "B1", BURST_KEY));
    h.push(burst_frame("A4", "M4", "B1", BURST_UNPICKED));
    h.push(member("A4", "AL"));
}

fn set_library_view(h: &Harness, members: &[&str]) {
    h.world.0.lock().unwrap().smart.insert(
        LIBRARY_VIEW.into(),
        members.iter().map(|name| (*name).to_owned()).collect(),
    );
}

fn library_view_reads(h: &Harness) -> usize {
    h.world.0.lock().unwrap().library_count_reads
}

#[tokio::test]
#[tracing_test::traced_test]
async fn merged_duplicates_and_unpicked_burst_frames_follow_the_photos_library_view() {
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    set_library_view(&h, &["A1", "A3"]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].plan.folded, 2);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/KEEP.JPG", "2023/PICK.JPG"]
    );
    assert_eq!(report.completeness.done, 2);
    assert_eq!(library_view_reads(&h), 1);
    assert!(logs_contain(
        "Reading the Photos library view zone=\"PrimarySync\" listed=2 counted=2"
    ));

    // Nothing changed: the library view is not read again.
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(quiet.zones[0].plan, plan::PlanStats::default());
    assert_eq!(library_view_reads(&h), 1);

    // Keeping the second frame in Photos changes its record and puts it in
    // the library view. It is saved to its album, so it has no unfiled copy.
    h.push(burst_frame("A4", "M4", "B1", BURST_KEPT));
    set_library_view(&h, &["A1", "A3", "A4"]);
    let picked = h.run().await;
    assert!(picked.complete(), "{picked:?}");
    assert_eq!(picked.zones[0].plan.folded, 0);
    assert_eq!(picked.zones[0].drain.downloaded, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/KEEP.JPG", "2023/PICK.JPG", "Trip/FRAME.JPG"]
    );
    assert_eq!(library_view_reads(&h), 2);

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(library_view_reads(&h), 2);
}

#[tokio::test]
async fn merged_duplicates_and_burst_frames_are_saved_when_the_library_view_is_unconfirmed() {
    // A short read: iCloud counts more photos than its index listed.
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    set_library_view(&h, &["A1", "A3"]);
    h.world.0.lock().unwrap().library_count = Some(5);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].plan.folded, 0);
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/DUP.JPG",
            "2023/KEEP.JPG",
            "2023/PICK.JPG",
            "Trip/FRAME.JPG"
        ]
    );
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(library_view_reads(&h), 1);

    // While iCloud is still indexing, the library view is not read at all.
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    set_library_view(&h, &["A1", "A3"]);
    *h.indexing_finished.lock().unwrap() = false;
    let report = h.run().await;
    assert_eq!(report.zones[0].plan.folded, 0);
    assert_eq!(report.zones[0].drain.downloaded, 4);
    assert_eq!(library_view_reads(&h), 0);
}

#[tokio::test]
async fn contract_sync_never_deletes_copies_saved_before_the_library_view_check_stay() {
    // A catalog planned by a build that did not check the library view.
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    set_library_view(&h, &["A1", "A3"]);
    h.world.0.lock().unwrap().library_count = Some(5);
    let seeded = h.run().await;
    assert_eq!(seeded.completeness.done, 4);
    let before = snapshot(&h.photos());
    let state = h.state().await;
    state.delete_kv(LIBRARY_VIEW_KEY).await.unwrap();
    state.close().await.unwrap();
    h.world.0.lock().unwrap().library_count = None;

    // The next cycle plans those photos again against the library view.
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    // Only the merged and burst records: both left out, and the picked frame.
    assert_eq!(report.zones[0].plan.folded, 2);
    assert_eq!(report.zones[0].plan.planned, 3);
    assert_eq!(report.zones[0].drain.downloaded, 0);
    // Their files stay as they were, and stop being wanted copies.
    assert_eq!(snapshot(&h.photos()), before);
    assert_eq!(report.completeness.done, 2);
    let state = h.state().await;
    let wanted: Vec<(String, bool)> = state
        .list_files(&[])
        .await
        .unwrap()
        .into_iter()
        .map(|file| (file.path, file.wanted))
        .collect();
    state.close().await.unwrap();
    assert_eq!(
        wanted,
        [
            ("2023/DUP.JPG".to_owned(), false),
            ("2023/KEEP.JPG".to_owned(), true),
            ("2023/PICK.JPG".to_owned(), true),
            ("Trip/FRAME.JPG".to_owned(), false),
        ]
    );

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].plan, plan::PlanStats::default());
    assert_eq!(quiet.completeness.done, 2);
    assert_eq!(snapshot(&h.photos()), before);
    assert_eq!(library_view_reads(&h), 2);
}

fn wanted_paths(files: Vec<state::ListedFile>) -> Vec<(String, bool)> {
    files
        .into_iter()
        .map(|file| (file.path, file.wanted))
        .collect()
}

async fn push_masters(h: &Harness, files: &[(&str, &str)]) {
    for (master, file) in files {
        let record = h.master(master, file, &jpeg(file)).await;
        h.push(record);
    }
}

#[tokio::test]
async fn a_left_out_record_whose_photo_no_other_record_saves_is_saved() {
    // As in #1155's live run: the library view leaves out bursts that kept
    // a single frame, and merged copies whose photo is in no catalog.
    let h = Harness::new().await;
    push_masters(
        &h,
        &[("M1", "LONE.JPG"), ("M2", "LAST.JPG"), ("M3", "ORPHAN.JPG")],
    )
    .await;
    h.push(burst_frame("A1", "M1", "B1", 0));
    h.push(burst_frame("A2", "M2", "B2", BURST_UNPICKED));
    h.push(merged_into("A3", "M3", "GONE"));
    set_library_view(&h, &[]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].plan.folded, 0);
    assert_eq!(report.zones[0].plan.unmatched, 3);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/LAST.JPG", "2023/LONE.JPG", "2023/ORPHAN.JPG"]
    );
    assert_eq!(library_view_reads(&h), 1);

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].plan, plan::PlanStats::default());
    assert_eq!(library_view_reads(&h), 1);
}

#[tokio::test]
async fn every_frame_kept_from_a_burst_is_saved() {
    // A burst of six: its key frame, three frames kept in Photos (one of
    // them left out of the index) and two nobody picked.
    let h = Harness::new().await;
    push_masters(
        &h,
        &[
            ("M1", "KEY.JPG"),
            ("M2", "KEPT1.JPG"),
            ("M3", "KEPT2.JPG"),
            ("M4", "KEPT3.JPG"),
            ("M5", "SKIP1.JPG"),
            ("M6", "SKIP2.JPG"),
        ],
    )
    .await;
    h.push(burst_frame("A1", "M1", "B1", BURST_KEY | 4));
    h.push(burst_frame("A2", "M2", "B1", BURST_KEPT));
    h.push(burst_frame("A3", "M3", "B1", BURST_KEPT));
    h.push(burst_frame("A4", "M4", "B1", BURST_KEPT));
    h.push(burst_frame("A5", "M5", "B1", BURST_UNPICKED));
    h.push(burst_frame("A6", "M6", "B1", 4));
    set_library_view(&h, &["A1", "A2", "A3"]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].plan.folded, 2);
    assert_eq!(report.zones[0].plan.unmatched, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/KEPT1.JPG",
            "2023/KEPT2.JPG",
            "2023/KEPT3.JPG",
            "2023/KEY.JPG"
        ]
    );
}

#[tokio::test]
async fn two_frames_the_library_view_leaves_out_never_stand_for_each_other() {
    // A burst whose key frame is gone: a frame saved earlier does not let a
    // later one be left out, because the view lists neither.
    let h = Harness::new().await;
    push_masters(&h, &[("M1", "FIRST.JPG"), ("M2", "SECOND.JPG")]).await;
    h.push(burst_frame("A1", "M1", "B1", BURST_UNPICKED));
    set_library_view(&h, &[]);
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].plan.unmatched, 1);

    h.push(burst_frame("A2", "M2", "B1", BURST_UNPICKED));
    let second = h.run().await;
    assert!(second.complete(), "{second:?}");
    assert_eq!(
        (second.zones[0].plan.folded, second.zones[0].plan.unmatched),
        (0, 1)
    );
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/FIRST.JPG", "2023/SECOND.JPG"]
    );
}

#[tokio::test]
async fn a_merged_copy_stands_for_a_photo_saved_in_another_library() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    for (master, file) in [("MS1", "SHARED1.JPG"), ("MS2", "SHARED2.JPG")] {
        let record = h.master(master, file, &jpeg(file)).await;
        h.push_to(SHARED, record);
    }
    h.push_to(SHARED, asset("S1", "MS1"));
    // Hidden, so the Shared Library saves no copy of it.
    h.push_to(
        SHARED,
        with_fields(asset("S2", "MS2"), json!({"isHidden": {"value": 1}})),
    );
    push_masters(&h, &[("M1", "COPY1.JPG"), ("M2", "COPY2.JPG")]).await;
    for (name, master, target) in [("A1", "M1", "S1"), ("A2", "M2", "S2")] {
        h.push(with_fields(
            asset(name, master),
            json!({"remappedRef": {"value": {"recordName": target, "zoneID": {"zoneName": SHARED}}}}),
        ));
    }
    set_library_view(&h, &["S1"]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let primary = report
        .zones
        .iter()
        .find(|zone| zone.zone == "PrimarySync")
        .unwrap();
    assert_eq!((primary.plan.folded, primary.plan.unmatched), (1, 1));
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/COPY2.JPG", "2023/SHARED1.JPG"]
    );

    // Once that library is no longer selected, its copies are not kept up,
    // so they stand for nothing: the copy left out because of it is
    // planned again and saved, as is a new one.
    h.zones.lock().unwrap().retain(|zone| zone != SHARED);
    push_masters(&h, &[("M3", "COPY3.JPG")]).await;
    h.push(with_fields(
        asset("A3", "M3"),
        json!({"remappedRef": {"value": {"recordName": "S1", "zoneID": {"zoneName": SHARED}}}}),
    ));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        (report.zones[0].plan.folded, report.zones[0].plan.unmatched),
        (0, 3)
    );
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/COPY1.JPG",
            "2023/COPY2.JPG",
            "2023/COPY3.JPG",
            "2023/SHARED1.JPG"
        ]
    );

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].plan, plan::PlanStats::default());
}

/// Run cycles until one plans nothing, and return how many ran.
async fn settle(h: &Harness) -> usize {
    for cycles in 1..=4 {
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        if report
            .zones
            .iter()
            .all(|zone| zone.plan == plan::PlanStats::default())
        {
            return cycles;
        }
    }
    panic!("planning did not settle");
}

#[tokio::test]
async fn a_copy_left_out_because_of_a_record_that_is_left_out_later_is_saved() {
    // COPY is merged into the kept frame T. T is later unpicked and drops
    // out of the library view, so it no longer stands for COPY.
    let h = Harness::new().await;
    push_masters(
        &h,
        &[
            ("M1", "KEY.JPG"),
            ("M2", "T.JPG"),
            ("M3", "COPY.JPG"),
            ("M4", "B.JPG"),
            ("M5", "A.JPG"),
        ],
    )
    .await;
    h.push(burst_frame("C", "M1", "B1", BURST_KEY));
    h.push(burst_frame("T", "M2", "B1", BURST_KEPT));
    h.push(merged_into("COPY", "M3", "T"));
    // A second burst: frame B left out because of the kept frame A.
    h.push(burst_frame("A", "M5", "B2", BURST_KEPT));
    h.push(burst_frame("B", "M4", "B2", BURST_UNPICKED));
    set_library_view(&h, &["C", "T", "A"]);
    settle(&h).await;
    let state = h.state().await;
    assert!(
        state
            .files_for_asset("PrimarySync", "COPY")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        state
            .files_for_asset("PrimarySync", "B")
            .await
            .unwrap()
            .is_empty()
    );
    state.close().await.unwrap();

    // T is unpicked and C stands for it; A is unpicked too but stays saved,
    // as no frame of its burst is in the view.
    h.push(burst_frame("T", "M2", "B1", BURST_UNPICKED));
    h.push(burst_frame("A", "M5", "B2", BURST_UNPICKED));
    set_library_view(&h, &["C"]);
    settle(&h).await;
    let state = h.state().await;
    let saved = |rows: Vec<state::FileRow>| rows.iter().any(|row| row.wanted);
    assert!(saved(
        state.files_for_asset("PrimarySync", "COPY").await.unwrap()
    ));
    assert!(saved(
        state.files_for_asset("PrimarySync", "B").await.unwrap()
    ));
    assert!(!saved(
        state.files_for_asset("PrimarySync", "T").await.unwrap()
    ));
    state.close().await.unwrap();
    assert!(sorted_files(&h.photos()).contains(&"2023/COPY.JPG".to_owned()));
    assert!(sorted_files(&h.photos()).contains(&"2023/B.JPG".to_owned()));
}

#[tokio::test]
async fn a_record_saved_while_its_stand_in_waited_is_left_out_once_it_is_saved() {
    // KEEP and the key frame PICK wait for their masters, so the merged
    // copy and the unpicked frame are saved for now.
    let h = Harness::new().await;
    push_masters(&h, &[("M2", "DUP.JPG"), ("M4", "FRAME.JPG")]).await;
    h.push(asset("A1", "M1"));
    h.push(merged_into("A2", "M2", "A1"));
    h.push(burst_frame("A3", "M3", "B1", BURST_KEY));
    h.push(burst_frame("A4", "M4", "B1", BURST_UNPICKED));
    set_library_view(&h, &["A1", "A3"]);
    let first = h.run().await;
    assert_eq!(first.zones[0].plan.unmatched, 2);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/DUP.JPG", "2023/FRAME.JPG"]
    );

    // The masters arrive: once the photos they stand for are saved, both
    // are left out. Their files stay.
    push_masters(&h, &[("M1", "KEEP.JPG"), ("M3", "PICK.JPG")]).await;
    settle(&h).await;
    let state = h.state().await;
    let wanted = wanted_paths(state.list_files(&[]).await.unwrap());
    state.close().await.unwrap();
    assert_eq!(
        wanted,
        [
            ("2023/DUP.JPG".to_owned(), false),
            ("2023/FRAME.JPG".to_owned(), false),
            ("2023/KEEP.JPG".to_owned(), true),
            ("2023/PICK.JPG".to_owned(), true),
        ]
    );
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/DUP.JPG",
            "2023/FRAME.JPG",
            "2023/KEEP.JPG",
            "2023/PICK.JPG"
        ]
    );
}

#[tokio::test]
async fn a_merged_copy_waits_while_the_library_of_its_photo_cannot_be_planned() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.smart_folders = crate::selection::SmartFolderSelector::Named {
            included: ["Screenshots".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    h.zones.lock().unwrap().push(SHARED.into());
    let s1 = h.master("MS1", "SHARED1.JPG", &jpeg("SHARED1.JPG")).await;
    h.push_to(SHARED, s1);
    h.push_to(SHARED, asset("S1", "MS1"));
    set_library_view(&h, &["S1"]);
    settle(&h).await;
    assert_eq!(sorted_files(&h.photos()), ["2023/SHARED1.JPG"]);

    // The Shared Library's smart folders cannot be read yet, so its
    // photos are not planned this cycle; the new merged copy waits rather
    // than being saved.
    let state = h.state().await;
    let folder = plan::queried_smart_folders(&h.config().smart_folders).remove(0);
    state
        .delete_kv(&smart_read_key(SHARED, &folder))
        .await
        .unwrap();
    state.close().await.unwrap();
    h.world.0.lock().unwrap().smart_fails_in = Some(SHARED.into());
    push_masters(&h, &[("M1", "COPY.JPG")]).await;
    h.push(with_fields(
        asset("A1", "M1"),
        json!({"remappedRef": {"value": {"recordName": "S1", "zoneID": {"zoneName": SHARED}}}}),
    ));
    let waiting = h.run().await;
    let primary = waiting
        .zones
        .iter()
        .find(|zone| zone.zone == "PrimarySync")
        .unwrap();
    assert_eq!((primary.plan.waiting, primary.plan.unmatched), (1, 0));
    assert_eq!(sorted_files(&h.photos()), ["2023/SHARED1.JPG"]);

    // Once it can be read, the copy is left out.
    h.world.0.lock().unwrap().smart_fails_in = None;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let primary = report
        .zones
        .iter()
        .find(|zone| zone.zone == "PrimarySync")
        .unwrap();
    assert_eq!(primary.plan.folded, 1);
    assert_eq!(sorted_files(&h.photos()), ["2023/SHARED1.JPG"]);
}

#[tokio::test]
async fn contract_sync_never_deletes_a_left_out_copy_is_saved_again_when_its_photo_is_not() {
    // Initial state: every copy saved by a build that did not check the
    // library view, then the merged copy and the unpicked frame left out.
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    set_library_view(&h, &["A1", "A3"]);
    h.world.0.lock().unwrap().library_count = Some(5);
    let seeded = h.run().await;
    assert_eq!(seeded.completeness.done, 4);
    h.world.0.lock().unwrap().library_count = None;
    let state = h.state().await;
    state.delete_kv(LIBRARY_VIEW_KEY).await.unwrap();
    state.close().await.unwrap();
    let folded = h.run().await;
    assert!(folded.complete(), "{folded:?}");
    assert_eq!(folded.zones[0].plan.folded, 2);
    assert_eq!(folded.completeness.done, 2);
    // A cleanup removes the left-out merged copy's file.
    std::fs::remove_file(h.photos().join("2023/DUP.JPG")).unwrap();
    let kept = h.file("2023/KEEP.JPG").unwrap();
    let pick = h.file("2023/PICK.JPG").unwrap();
    let frame = h.file("Trip/FRAME.JPG").unwrap();

    // Mutation: the photo the merged copy stands for goes to Recently
    // Deleted, and the burst's key frame is hidden. Neither is saved now,
    // and the library view lists neither.
    h.push(with_fields(
        asset("A1", "M1"),
        json!({"isDeleted": {"value": 1}}),
    ));
    h.push(with_fields(
        burst_frame("A3", "M3", "B1", BURST_KEY),
        json!({"isHidden": {"value": 1}}),
    ));
    set_library_view(&h, &[]);

    // Production cycle.
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");

    // Durable outcome: both left-out records are wanted again. The removed
    // file is downloaded again, and no file is replaced or removed.
    assert_eq!(report.zones[0].plan.folded, 0);
    assert_eq!(report.zones[0].plan.unmatched, 2);
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/DUP.JPG").unwrap(), jpeg("DUP.JPG"));
    assert_eq!(h.file("2023/KEEP.JPG").unwrap(), kept);
    assert_eq!(h.file("2023/PICK.JPG").unwrap(), pick);
    assert_eq!(h.file("Trip/FRAME.JPG").unwrap(), frame);
    assert_eq!(report.completeness.done, 2);
    let state = h.state().await;
    let wanted = wanted_paths(state.list_files(&[]).await.unwrap());
    state.close().await.unwrap();
    assert_eq!(
        wanted,
        [
            ("2023/DUP.JPG".to_owned(), true),
            ("2023/KEEP.JPG".to_owned(), false),
            ("2023/PICK.JPG".to_owned(), false),
            ("Trip/FRAME.JPG".to_owned(), true),
        ]
    );

    // Steady state: nothing more to plan, download or read.
    let reads = library_view_reads(&h);
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].plan, plan::PlanStats::default());
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(library_view_reads(&h), reads);
}

#[tokio::test]
async fn the_date_range_limits_which_photos_are_saved() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.skip_created_before = Some(crate::config::CreatedDateFilter::CaptureDate(
            jiff::civil::date(2024, 1, 1),
        ));
    });
    let old = h.master("M1", "OLD.JPG", &jpeg("old")).await;
    h.push(old);
    h.push(asset("A1", "M1"));
    let new = h.master("M2", "NEW.JPG", &jpeg("new")).await;
    h.push(new);
    h.push(with_fields(
        asset("A2", "M2"),
        // 2025-06-15 12:00 UTC: 2025 in every time zone.
        json!({"assetDate": {"value": 1_749_988_800_000.0_f64}}),
    ));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["2025/NEW.JPG"]);

    // Widening the range plans the earlier photo without a new listing.
    *h.tweak.lock().unwrap() = None;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].pages, 1);
    assert_eq!(sorted_files(&h.photos()), ["2023/OLD.JPG", "2025/NEW.JPG"]);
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

fn modified_secs(path: &Path) -> i64 {
    let modified = std::fs::metadata(path).unwrap().modified().unwrap();
    i64::try_from(
        modified
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

#[tokio::test]
async fn an_undated_photo_gets_an_unknown_date_folder_its_download_time_and_passes_date_limits() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.folder_structure = "%Y/%m".into();
        config.paths.skip_created_before = Some(crate::config::CreatedDateFilter::CaptureDate(
            jiff::civil::date(2024, 1, 1),
        ));
        config.paths.skip_created_after = Some(crate::config::CreatedDateFilter::CaptureDate(
            jiff::civil::date(2024, 12, 31),
        ));
    });
    // Dated 2023: left out by the date limits.
    let old = h.master("M1", "OLD.JPG", &jpeg("old")).await;
    h.push(old);
    h.push(asset("A1", "M1"));
    // No capture date: kept by both limits, with no date made up.
    let nodate = h.master("M2", "NODATE.JPG", &jpeg("nodate")).await;
    h.push(nodate);
    h.push(undated("A2", "M2"));

    let started = crate::dates::now_unix_seconds();
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].plan.undated, 1, "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 1);
    assert_eq!(sorted_files(&h.photos()), ["unknown-date/NODATE.JPG"]);
    assert_eq!(h.file("unknown-date/NODATE.JPG").unwrap(), jpeg("nodate"));
    // The file keeps its download time rather than 1 Jan 1970.
    let modified = modified_secs(&h.photos().join("unknown-date/NODATE.JPG"));
    assert!(
        modified >= started - 5,
        "modified {modified}, started {started}"
    );
    let row = h
        .state()
        .await
        .file_at("unknown-date/NODATE.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, crate::sync_core::state::FileState::Done);

    // Unchanged: nothing is planned, downloaded or counted again.
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].plan, Default::default(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(sorted_files(&h.photos()), ["unknown-date/NODATE.JPG"]);
}

#[tokio::test]
async fn an_undated_copy_saved_before_keeps_its_path() {
    let h = Harness::new().await;
    // A literal folder stands in for the 1970 folder of earlier releases.
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "1970".into());
    let nodate = h.master("M1", "NODATE.JPG", &jpeg("nodate")).await;
    h.push(nodate);
    h.push(undated("A1", "M1"));
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(sorted_files(&h.photos()), ["1970/NODATE.JPG"]);
    let before = snapshot(&h.photos());

    // With a date template, a re-listed undated photo keeps its saved copy.
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y".into());
    h.push(undated("A1", "M1"));
    let replanned = h.run().await;
    assert!(replanned.complete(), "{replanned:?}");
    assert_eq!(replanned.zones[0].plan.undated, 1, "{replanned:?}");
    assert_eq!(replanned.zones[0].drain.downloaded, 0);
    assert_eq!(snapshot(&h.photos()), before);

    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// A named album that matches nothing once the library is listed is a
/// mistake in the selection: the sync stops before downloading and says
/// which name, instead of quietly leaving that album's photos out.
#[tokio::test]
async fn a_named_album_that_matches_nothing_stops_the_sync_before_downloading() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.albums = AlbumSelector::Named {
            included: ["Trip".to_owned(), "Tirp".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    let error = run_cycle(
        &h.state().await,
        &h.libraries(),
        &h.config(),
        &reqwest::Client::new(),
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains(r#"Album "Tirp" not found"#), "{message}");
    assert_eq!(
        crate::classify_exit_error(&error).exit_code(),
        1,
        "kei could not run the cycle"
    );
    assert!(!message.contains(r#""Trip""#), "{message}");
    assert!(
        sorted_files(&h.photos()).is_empty(),
        "nothing is downloaded"
    );
    let state = h.state().await;
    assert!(
        state.listed("PrimarySync").await.unwrap(),
        "the listing is kept"
    );
    assert_eq!(
        state.last_run().await.unwrap().unwrap().outcome.as_deref(),
        Some("failed")
    );
    drop(state);

    // Fixing the name syncs from the saved listing.
    *h.tweak.lock().unwrap() = Some(|config| {
        config.albums = AlbumSelector::Named {
            included: ["Trip".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    let pages = h.pages_served();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(h.pages_served() - pages, 1, "no new listing");
    assert!(sorted_files(&h.photos()).contains(&"Trip/IMG_0002.JPG".to_owned()));
}

/// While an album's name is unknown the check waits: the missing name may
/// be that album's.
#[tokio::test]
async fn a_named_album_is_not_reported_missing_while_an_album_name_is_unknown() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.push(json!({
        "recordName": "NAMELESS", "recordType": "CPLAlbum",
        "fields": {"albumType": {"value": 0}}
    }));
    *h.tweak.lock().unwrap() = Some(|config| {
        config.albums = AlbumSelector::Named {
            included: ["Elsewhere".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    let report = h.run().await;
    assert!(report.zones[0].error.is_none(), "{report:?}");
}

#[tokio::test]
async fn stand_ins_for_an_unselected_shared_library_are_counted() {
    let h = Harness::new().await;
    h.push(stand_in("P1", "S1"));
    h.push(stand_in("P2", "S2"));
    // A stand-in without a readable link names no library, so it is counted
    // apart, whether or not the Shared Library is selected.
    let mut unlinked = stand_in("P3", "S3");
    unlinked["fields"] = json!({
        "assetDate": {"value": CAPTURED_MS},
        "isSparsePrivateRecord": {"value": 1, "type": "INT64"}
    });
    h.push(unlinked);
    let report = h.run().await;
    assert_eq!(
        (report.unselected_shared, report.unlinked_stand_ins),
        (2, 1)
    );
    assert!(sorted_files(&h.photos()).is_empty());

    h.zones.lock().unwrap().push(SHARED.into());
    let report = h.run().await;
    assert_eq!(
        (report.unselected_shared, report.unlinked_stand_ins),
        (0, 1)
    );
}

fn account(user: &str) -> crate::state::db::account::AccountOwner {
    crate::state::db::account::AccountOwner::authenticated(
        user,
        "com",
        &serde_json::from_value(json!({"dsInfo": {"dsid": format!("dsid-{user}")}})).unwrap(),
    )
    .unwrap()
}

/// An owned previous-engine database recording `copies` as downloaded:
/// `(master, absolute path, size, sha256, iCloud checksum)`.
async fn legacy_state(
    path: &Path,
    owner: &crate::state::db::account::AccountOwner,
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

#[tokio::test]
async fn contract_upgrade_cleanup_requires_validated_state_reuses_copies_then_removes_old_state() {
    let h = Harness::new().await;
    h.push(album("AL", "Trip"));
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    let (c1, c2) = (checksum_of(&m1), checksum_of(&m2));
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.push(m2);
    h.push(asset("A2", "M2"));
    h.push(member("A2", "AL"));

    let photos = h.photos();
    std::fs::create_dir_all(photos.join("2023")).unwrap();
    std::fs::create_dir_all(photos.join("Trip")).unwrap();
    std::fs::write(photos.join("2023/IMG_0001.JPG"), jpeg("one")).unwrap();
    // The previous engine named this copy differently, in the same folder.
    std::fs::write(photos.join("Trip/IMG_0002-old.JPG"), jpeg("two")).unwrap();

    let owner = account("upgrade@example.invalid");
    let legacy = h.root.path().join("account.db");
    let size = jpeg("one").len() as u64;
    legacy_state(
        &legacy,
        &owner,
        &[
            (
                "M1",
                photos.join("2023/IMG_0001.JPG"),
                size,
                sha256_hex(&jpeg("one")),
                c1,
            ),
            (
                "M2",
                photos.join("Trip/IMG_0002-old.JPG"),
                size,
                sha256_hex(&jpeg("two")),
                c2,
            ),
            (
                "M9",
                photos.join("2023/GONE.JPG"),
                size,
                sha256_hex(b"gone"),
                "AQID".into(),
            ),
        ],
    )
    .await;
    let ours = h.root.path().join(".kei-schema-backup-ours");
    let theirs = h.root.path().join(".kei-schema-backup-theirs");
    for (bundle, database) in [
        (&ours, legacy.clone()),
        (&theirs, h.root.path().join("other.db")),
    ] {
        std::fs::create_dir_all(bundle).unwrap();
        std::fs::write(bundle.join("state.db"), b"snapshot").unwrap();
        std::fs::write(
            bundle.join("manifest.json"),
            json!({"database_path_display": std::path::absolute(&database).unwrap().display().to_string()})
                .to_string(),
        )
        .unwrap();
    }
    let legacy_before = std::fs::read(&legacy).unwrap();

    let target = State::path_for(&legacy);
    let import = upgrade::prepare(&legacy, &target, &owner, &photos)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(import.recorded, 3);
    assert_eq!(import.imported, 3);
    assert_eq!(import.changed_on_disk, 1);
    assert_eq!(std::fs::read(&legacy).unwrap(), legacy_before);
    // The upgraded state is private, like the state file it came from.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(
        upgrade::prepare(&legacy, &target, &owner, &photos)
            .await
            .unwrap()
            .is_none()
    );

    let state = State::open(&target).await.unwrap();
    let report = run_cycle(
        &state,
        &h.libraries(),
        &h.config(),
        &reqwest::Client::new(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.completeness.done, 2);
    assert_eq!(
        sorted_files(&photos),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002-old.JPG"]
    );

    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert!(finished.freed >= legacy_before.len() as u64);
    // The copy whose file is gone is not reported as left over.
    assert_eq!(finished.leftovers, 0);
    assert!(state.list_leftovers().await.unwrap().is_empty());
    assert!(!legacy.exists());
    assert!(!ours.exists());
    assert!(theirs.join("state.db").exists());
    assert!(upgrade::finish(&state, &photos).await.unwrap().is_none());
}

#[tokio::test]
async fn an_upgrade_skips_rows_it_cannot_read_and_keeps_the_rest() {
    let root = crate::test_helpers::state_dir();
    let photos = root.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    std::fs::write(photos.join("GOOD.JPG"), jpeg("good")).unwrap();
    let owner = account("upgrade@example.invalid");
    let legacy = root.path().join("account.db");
    legacy_state(
        &legacy,
        &owner,
        &[(
            "M1",
            photos.join("GOOD.JPG"),
            jpeg("good").len() as u64,
            sha256_hex(&jpeg("good")),
            "AQID".into(),
        )],
    )
    .await;
    // Values the old schema's column types allowed but this reader cannot
    // use: a size with a fraction, and a negative size.
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    for (master, size) in [("M2", "3.5"), ("M3", "-1")] {
        conn.execute(
            &format!(
                "INSERT INTO assets (library, id, version_size, checksum, filename, created_at,
                     size_bytes, media_type, status, local_path, last_seen_at)
                 VALUES ('PrimarySync', ?1, 'original', 'AQID', 'x.jpg', 0.5, {size}, 'photo',
                     'downloaded', ?2, 0)"
            ),
            rusqlite::params![
                master,
                photos.join(format!("{master}.JPG")).to_string_lossy()
            ],
        )
        .unwrap();
    }
    drop(conn);

    let import = upgrade::prepare(&legacy, &State::path_for(&legacy), &owner, &photos)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(import.recorded, 3);
    assert_eq!(import.unreadable, 2);
    assert_eq!(import.imported, 1);
}

#[tokio::test]
async fn a_path_the_old_state_gave_two_photos_goes_to_the_one_whose_bytes_it_holds() {
    let h = Harness::new().await;
    // Two photos with the same name and size; the file on disk is B's.
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    let (c1, c2) = (checksum_of(&m1), checksum_of(&m2));
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.push(m2);
    h.push(asset("A2", "M2"));
    let photos = h.photos();
    std::fs::create_dir_all(photos.join("2023")).unwrap();
    std::fs::write(photos.join("2023/IMG_0001.JPG"), &b).unwrap();

    // A stale record says the file is A's; another says it is B's.
    let owner = account("upgrade@example.invalid");
    let legacy = h.root.path().join("account.db");
    let shared = photos.join("2023/IMG_0001.JPG");
    legacy_state(
        &legacy,
        &owner,
        &[
            ("M1", shared.clone(), a.len() as u64, sha256_hex(&a), c1),
            ("M2", shared, b.len() as u64, sha256_hex(&b), c2),
        ],
    )
    .await;
    let target = State::path_for(&legacy);
    let import = upgrade::prepare(&legacy, &target, &owner, &photos)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((import.imported, import.ambiguous), (1, 1));

    let state = State::open(&target).await.unwrap();
    let run = async || {
        run_cycle(
            &state,
            &h.libraries(),
            &h.config(),
            &reqwest::Client::new(),
            &CancellationToken::new(),
        )
        .await
        .unwrap()
    };
    let report = run().await;
    assert!(report.complete(), "{report:?}");
    // B keeps its file; A is downloaded beside it instead of being
    // credited with B's bytes.
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), b);
    let files = sorted_files(&photos);
    assert_eq!(files.len(), 2, "{files:?}");
    let other = files.iter().find(|f| *f != "2023/IMG_0001.JPG").unwrap();
    assert_eq!(h.file(other).unwrap(), a);

    let quiet = run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(sorted_files(&photos).len(), 2);
}

#[tokio::test]
async fn an_upgrade_keeps_a_previous_primary_layout_and_follows_later_reverts() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.edited_naming = crate::types::EditedNaming::Primary;
    });
    let (original, edit) = (jpeg("original"), jpeg("the edit"));
    let m1 = h.master("M1", "IMG_0001.JPG", &original).await;
    let original_checksum = checksum_of(&m1);
    h.push(m1);
    let edited = edited_asset(&h, "A1", "M1", &edit).await;
    let edit_checksum = edited["fields"]["resJPEGFullRes"]["value"]["fileChecksum"]
        .as_str()
        .unwrap()
        .to_owned();
    h.push(edited);

    // The previous engine's layout: the edit at the plain name.
    let photos = h.photos();
    std::fs::create_dir_all(photos.join("2023")).unwrap();
    std::fs::write(photos.join("2023/IMG_0001.JPG"), &edit).unwrap();
    std::fs::write(photos.join("2023/IMG_0001_original.JPG"), &original).unwrap();
    let owner = account("upgrade@example.invalid");
    let legacy = h.root.path().join("account.db");
    legacy_state(
        &legacy,
        &owner,
        &[(
            "M1",
            photos.join("2023/IMG_0001_original.JPG"),
            original.len() as u64,
            sha256_hex(&original),
            original_checksum,
        )],
    )
    .await;
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.execute(
        "INSERT INTO assets (library, id, version_size, checksum, filename, created_at, size_bytes,
             media_type, status, local_path, last_seen_at, local_checksum)
         VALUES ('PrimarySync', 'M1', 'adjusted', ?1, 'IMG_0001.JPG', 0, ?2, 'photo', 'downloaded', ?3, 0, ?4)",
        rusqlite::params![
            edit_checksum,
            edit.len() as i64,
            photos.join("2023/IMG_0001.JPG").to_string_lossy(),
            sha256_hex(&edit)
        ],
    )
    .unwrap();
    drop(conn);
    let target = State::path_for(&legacy);
    upgrade::prepare(&legacy, &target, &owner, &photos)
        .await
        .unwrap()
        .unwrap();

    let state = State::open(&target).await.unwrap();
    let run = async || {
        run_cycle(
            &state,
            &h.libraries(),
            &h.config(),
            &reqwest::Client::new(),
            &CancellationToken::new(),
        )
        .await
        .unwrap()
    };
    let report = run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.completeness.done, 2);
    assert_eq!(
        sorted_files(&photos),
        ["2023/IMG_0001.JPG", "2023/IMG_0001_original.JPG"]
    );

    // A revert after the upgrade puts the original at the plain name.
    h.push(asset("A1", "M1"));
    let report = run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), original);
    assert_eq!(h.file("2023/IMG_0001_original.JPG").unwrap(), original);
    let quiet = run().await;
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(sorted_files(&photos).len(), 2);
}

#[tokio::test]
async fn only_bytes_kei_downloaded_count_as_original_after_an_upgrade() {
    let h = Harness::new().await;
    let photos = h.photos();
    std::fs::create_dir_all(photos.join("2023")).unwrap();
    let mut legacy_rows = Vec::new();
    for (master, name) in [
        ("M1", "ONE"),
        ("M2", "TWO"),
        ("M3", "THREE"),
        ("M4", "FOUR"),
    ] {
        let bytes = jpeg(name);
        let record = h.master(master, &format!("{name}.JPG"), &bytes).await;
        let checksum = checksum_of(&record);
        h.push(record);
        h.push(asset(&format!("A-{master}"), master));
        std::fs::write(photos.join(format!("2023/{name}.JPG")), &bytes).unwrap();
        if master != "M4" {
            legacy_rows.push((
                master,
                photos.join(format!("2023/{name}.JPG")),
                bytes.len() as u64,
                sha256_hex(&bytes),
                checksum,
            ));
        }
    }
    let owner = account("upgrade@example.invalid");
    let legacy = h.root.path().join("account.db");
    legacy_state(&legacy, &owner, &legacy_rows).await;
    // M1: the previous state proved it downloaded these bytes. M3: what it
    // downloaded differs from what is on disk now. M2 has no proof at all.
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    for (master, name, source) in [
        ("M1", "ONE", sha256_hex(&jpeg("ONE"))),
        (
            "M3",
            "THREE",
            sha256_hex(b"downloaded before a metadata write"),
        ),
    ] {
        conn.execute(
            "INSERT INTO asset_metadata_paths (library, id, version_size, local_path,
                 provider_checksum, local_checksum, source_checksum)
             SELECT library, id, version_size, local_path, checksum, local_checksum, ?2
             FROM assets WHERE id = ?1",
            rusqlite::params![master, source],
        )
        .unwrap();
        let _ = name;
    }
    drop(conn);
    let target = State::path_for(&legacy);
    upgrade::prepare(&legacy, &target, &owner, &photos)
        .await
        .unwrap()
        .unwrap();
    let state = State::open(&target).await.unwrap();
    let report = run_cycle(
        &state,
        &h.libraries(),
        &h.config(),
        &reqwest::Client::new(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.zones[0].drain.adopted, 1, "M4 had no record");
    drop(state);

    let db = rusqlite::Connection::open(&target).unwrap();
    let source = |path: &str| -> Option<String> {
        db.query_row(
            "SELECT source_sha FROM files WHERE path = ?1",
            [path],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(source("2023/ONE.JPG"), Some(sha256_hex(&jpeg("ONE"))));
    assert_eq!(source("2023/TWO.JPG"), None);
    assert_eq!(source("2023/THREE.JPG"), None);
    assert_eq!(
        source("2023/FOUR.JPG"),
        None,
        "an adopted file was not downloaded by kei"
    );
}

/// Zone, asset, master, rendition, path, size, SHA-256 and iCloud checksum.
type SavedCopy = (String, String, String, String, String, i64, String, String);

/// Record every copy in `state` the way v0.30.0-beta.3 did: `assets` and
/// `asset_metadata_paths` keyed by the asset record name, and a verified
/// `provider_active_destinations` row naming both the asset and its master,
/// with the path stored as JSON.
fn record_as_beta3(state: &Path, legacy: &Path, directory: &Path) -> usize {
    let new = rusqlite::Connection::open(state).unwrap();
    let mut stmt = new
        .prepare(
            "SELECT f.zone, f.asset, a.master, f.rendition, f.path, f.size, f.sha256, f.checksum
             FROM files f JOIN assets a ON a.zone = f.zone AND a.name = f.asset
             WHERE f.state = 'done'",
        )
        .unwrap();
    let copies: Vec<SavedCopy> = stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let old = rusqlite::Connection::open(legacy).unwrap();
    // The generation and decision rows a destination references hold
    // nothing the upgrade reads.
    old.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
    for (zone, asset, master, rendition, path, size, sha256, checksum) in &copies {
        let absolute = directory.join(path).to_string_lossy().into_owned();
        old.execute(
            "INSERT OR IGNORE INTO assets (library, id, version_size, checksum, filename, created_at,
                 size_bytes, media_type, status, local_path, last_seen_at, local_checksum,
                 download_checksum)
             VALUES (?1, ?2, ?3, ?4, 'x', 0, ?5, 'photo', 'downloaded', ?6, 0, ?7, ?7)",
            rusqlite::params![zone, asset, rendition, checksum, size, absolute, sha256],
        )
        .unwrap();
        old.execute(
            "INSERT INTO asset_metadata_paths (library, id, version_size, local_path,
                 provider_checksum, local_checksum, download_checksum, source_checksum)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?6)",
            rusqlite::params![zone, asset, rendition, absolute, checksum, sha256],
        )
        .unwrap();
        old.execute(
            "INSERT INTO provider_active_destinations (generation, pass_key, child, library,
                 asset_id, master, version_size, path, compat_path, checksum, size_bytes,
                 created_at, metadata_hash, admitted, verified_media, verified_metadata,
                 local_checksum, source_checksum, current_publication)
             VALUES ('g1', 'p1', ?2, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 'h', 1, 1, 1, ?9, ?9, 1)",
            rusqlite::params![
                zone,
                asset,
                master,
                rendition,
                json!({"encoding": "utf8", "path": absolute}).to_string(),
                absolute,
                checksum,
                size,
                sha256
            ],
        )
        .unwrap();
    }
    copies.len()
}

#[tokio::test]
async fn contract_upgrade_keeps_saved_copies_the_released_beta_recorded() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    live_photo_named(&h, "M3", "A3", "IMG_0003.JPG").await;
    let m4 = h.master("M4", "IMG_0004.JPG", &jpeg("four")).await;
    h.push(m4);
    h.push(edited_asset(&h, "A4", "M4", &jpeg("four edited")).await);
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    let photos = h.photos();
    let before = snapshot(&photos);
    assert_eq!(before.len(), 6, "{:?}", before.keys());

    // Replace the new state with what the released beta recorded for the
    // same files.
    let target = h.root.path().join("state.sync.db");
    let legacy = h.root.path().join("state.db");
    let owner = account("upgrade@example.invalid");
    crate::test_helpers::beta3_state_db(&legacy, &owner);
    let recorded = record_as_beta3(&target, &legacy, &photos);
    assert_eq!(recorded, 6);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", target.display()));
    }

    let import = upgrade::prepare(&legacy, &target, &owner, &photos)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(import.recorded, 3 * recorded as u64);
    assert_eq!(import.imported, recorded as u64);
    assert_eq!(import.duplicates, 2 * recorded as u64);
    assert_eq!(
        (import.unreadable, import.ambiguous, import.changed_on_disk),
        (0, 0, 0)
    );

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.zones[0].drain.adopted, 0);
    assert_eq!(report.completeness.done, recorded as u64);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");
    let state = h.state().await;
    assert!(state.list_imported().await.unwrap().is_empty());
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    assert!(!legacy.exists());
    drop(state);
    let db = rusqlite::Connection::open(&target).unwrap();
    // Each table proved the bytes kei downloaded.
    let unproven: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM files WHERE source_sha IS NULL OR source_sha != sha256",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unproven, 0);
}

#[test]
fn a_destination_path_decodes_from_the_released_beta_encoding() {
    use super::upgrade::destination_path;
    assert_eq!(
        destination_path(r#"{"encoding":"utf8","path":"/photos/a \"b\".jpg"}"#).as_deref(),
        Some("/photos/a \"b\".jpg")
    );
    assert_eq!(
        destination_path(r#"{"encoding":"unix_bytes","path":[47,97]}"#).as_deref(),
        Some("/a")
    );
    assert_eq!(
        destination_path(r#"{"encoding":"unix_bytes","path":[255]}"#),
        None
    );
    assert_eq!(
        destination_path(r#"{"encoding":"windows_units","path":[67,58]}"#).as_deref(),
        Some("C:")
    );
    assert_eq!(
        destination_path("/photos/plain.jpg").as_deref(),
        Some("/photos/plain.jpg")
    );
    assert_eq!(destination_path("{not json"), None);
}

#[tokio::test]
async fn an_upgrade_refuses_another_accounts_state() {
    let root = crate::test_helpers::state_dir();
    let legacy = root.path().join("account.db");
    legacy_state(&legacy, &account("a@example.invalid"), &[]).await;
    let before = std::fs::read(&legacy).unwrap();
    let target = State::path_for(&legacy);
    let error = upgrade::prepare(&legacy, &target, &account("b@example.invalid"), root.path())
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("belongs to a different Apple ID"),
        "{error:#}"
    );
    assert_eq!(std::fs::read(&legacy).unwrap(), before);
    assert!(!target.exists());
}

#[tokio::test]
async fn an_upgrade_reads_the_released_v0240_schema_after_ownership_is_bound() {
    let root = crate::test_helpers::state_dir();
    let media = root.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let legacy = root.path().join("account.db");
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.execute_batch(include_str!("../../tests/data/released-v0240-schema.sql"))
        .unwrap();
    // `kei migrate-state` binds this header to a released, unowned file.
    let owner = account("released@example.invalid");
    conn.execute_batch(
        "CREATE TABLE account_owner (singleton INTEGER PRIMARY KEY CHECK(singleton=1),
             version INTEGER NOT NULL, account_key TEXT NOT NULL, provider_key TEXT NOT NULL);",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO account_owner VALUES (1, 1, ?1, ?2)",
        rusqlite::params![owner.key(), owner.provider_key().unwrap()],
    )
    .unwrap();
    for (id, name, bytes) in [
        ("same", "original.jpg", b"original".as_slice()),
        ("other", "other.jpg", b"other bytes"),
    ] {
        let path = media.join(name);
        std::fs::write(&path, bytes).unwrap();
        conn.execute(
            "INSERT INTO assets (library, id, version_size, checksum, filename, created_at, size_bytes,
                 media_type, status, local_path, last_seen_at, local_checksum)
             VALUES ('PrimarySync', ?1, 'original', 'AQID', ?2, 0, ?3, 'photo', 'downloaded', ?4, 0, ?5)",
            rusqlite::params![id, name, bytes.len() as i64, path.to_string_lossy(), sha256_hex(bytes)],
        )
        .unwrap();
    }
    drop(conn);

    let target = State::path_for(&legacy);
    let import = upgrade::prepare(&legacy, &target, &owner, &media)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (import.recorded, import.imported, import.changed_on_disk),
        (2, 2, 0)
    );
    let state = State::open(&target).await.unwrap();
    let copies = state.list_imported().await.unwrap();
    assert_eq!(
        copies
            .iter()
            .map(|copy| copy.path.as_str())
            .collect::<Vec<_>>(),
        ["original.jpg", "other.jpg"]
    );
    assert_eq!(
        copies[0].sha256.as_deref(),
        Some(sha256_hex(b"original").as_str())
    );

    // Another download directory leaves the recorded copies outside it.
    let elsewhere = root.path().join("new-destination");
    let other_target = root.path().join("other.sync.db");
    let import = upgrade::prepare(&legacy, &other_target, &owner, &elsewhere)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((import.imported, import.outside), (0, 2));
}

/// Record `media/IMG_0001.JPG` (`b"one"`) as downloaded in `conn`.
fn record_legacy_copy(conn: &rusqlite::Connection, media: &Path) {
    let path = media.join("IMG_0001.JPG");
    std::fs::write(&path, b"one").unwrap();
    conn.execute(
        "INSERT INTO assets (library, id, version_size, checksum, filename, created_at, size_bytes,
             media_type, status, local_path, last_seen_at, local_checksum)
         VALUES ('PrimarySync', 'M1', 'original', 'AQID', 'IMG_0001.JPG', 0, 3, 'photo', 'downloaded', ?1, 0, ?2)",
        rusqlite::params![path.to_string_lossy(), sha256_hex(b"one")],
    )
    .unwrap();
}

#[tokio::test]
async fn an_upgrade_reads_the_previous_state_without_writing_beside_it() {
    // A dry run upgrades into a scratch file. Reading a WAL-mode file that
    // a previous release closed cleanly must leave its folder as it was,
    // without the `-wal` and `-shm` a read-only connection would create.
    let data = crate::test_helpers::state_dir();
    let elsewhere = crate::test_helpers::state_dir();
    let media = elsewhere.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let owner = account("previous@example.invalid");
    let legacy = data.path().join("account.db");
    crate::test_helpers::legacy_state_db(&legacy, &owner);
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    record_legacy_copy(&conn, &media);
    drop(conn);
    assert_eq!(entries(data.path()), ["account.db"]);
    let before = std::fs::read(&legacy).unwrap();

    // Each dry run builds a fresh scratch file; the second finds the folder
    // exactly as the first left it.
    for run in ["first", "second"] {
        let target = elsewhere.path().join(format!("{run}-preview.db"));
        let import = upgrade::prepare(&legacy, &target, &owner, &media)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((import.recorded, import.imported), (1, 1), "{run}");
        assert_eq!(entries(data.path()), ["account.db"], "{run}");
        assert_eq!(std::fs::read(&legacy).unwrap(), before, "{run}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_upgrade_reads_the_wal_beside_a_linked_previous_state() {
    // SQLite keeps `-wal` beside the file a link points to, so the check for
    // committed changes there must follow the link too.
    let data = crate::test_helpers::state_dir();
    let elsewhere = crate::test_helpers::state_dir();
    let media = elsewhere.path().join("media");
    let volume = elsewhere.path().join("volume");
    std::fs::create_dir_all(&media).unwrap();
    std::fs::create_dir_all(&volume).unwrap();
    let owner = account("linked@example.invalid");
    let real = volume.join("account.db");
    crate::test_helpers::legacy_state_db(&real, &owner);
    let conn = rusqlite::Connection::open(&real).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )
    .unwrap();
    record_legacy_copy(&conn, &media);
    drop(conn);
    assert!(
        std::fs::metadata(volume.join("account.db-wal"))
            .unwrap()
            .len()
            > 0
    );
    let legacy = data.path().join("account.db");
    std::os::unix::fs::symlink(&real, &legacy).unwrap();

    let target = elsewhere.path().join("preview.db");
    let import = upgrade::prepare(&legacy, &target, &owner, &media)
        .await
        .unwrap()
        .unwrap();

    assert_eq!((import.recorded, import.imported), (1, 1));
    assert_eq!(entries(data.path()), ["account.db"]);
}

#[tokio::test]
async fn an_upgrade_reads_copies_a_stopped_previous_release_left_in_its_wal() {
    // A previous release that stopped before its WAL was checkpointed left
    // committed rows only there. The upgrade must still read them, and must
    // not write them into the previous release's file.
    let data = crate::test_helpers::state_dir();
    let elsewhere = crate::test_helpers::state_dir();
    let media = elsewhere.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let owner = account("stopped@example.invalid");
    let legacy = data.path().join("account.db");
    crate::test_helpers::legacy_state_db(&legacy, &owner);
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )
    .unwrap();
    let before = std::fs::read(&legacy).unwrap();
    record_legacy_copy(&conn, &media);
    drop(conn);
    let wal = data.path().join("account.db-wal");
    assert!(std::fs::metadata(&wal).unwrap().len() > 0);
    assert_eq!(std::fs::read(&legacy).unwrap(), before);

    let target = elsewhere.path().join("preview.db");
    let import = upgrade::prepare(&legacy, &target, &owner, &media)
        .await
        .unwrap()
        .unwrap();

    assert_eq!((import.recorded, import.imported), (1, 1));
    assert_eq!(std::fs::read(&legacy).unwrap(), before);
}

#[tokio::test]
async fn confirmed_damage_is_replaced_by_the_next_sync_only_while_unchanged() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let path = h.photos().join("2023/IMG_0001.JPG");
    std::fs::write(&path, b"\xFF\xD8\xFF\xE0damaged").unwrap();
    let state = h.state().await;
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    // What `reconcile --confirm-damage` records: the exact damaged bytes.
    state
        .owe_again(row.id, Some(&sha256_hex(b"\xFF\xD8\xFF\xE0damaged")))
        .await
        .unwrap();
    drop(state);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));

    // A file edited again after confirmation is kept.
    let state = h.state().await;
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    state
        .owe_again(row.id, Some(&sha256_hex(b"confirmed")))
        .await
        .unwrap();
    drop(state);
    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
}

/// Libraries written by icloudpd are adopted in place by `import-existing`.
/// Paths, sizes and names come from icloudpd's own test fixtures; nothing is
/// downloaded, so a divergence shows up as an owed copy.
mod icloudpd_layout {
    use super::*;
    use crate::download::paths;

    /// Capture time that renders as `folder` (`Y/M/D`) in local time; 18:00
    /// keeps daylight-saving changes from crossing midnight.
    fn local_day_ms(folder: &str) -> f64 {
        let parts: Vec<u32> = folder.split('/').map(|s| s.parse().unwrap()).collect();
        let civil =
            jiff::civil::date(parts[0] as i16, parts[1] as i8, parts[2] as i8).at(18, 0, 0, 0);
        crate::dates::host_local_instant(civil)
            .unwrap()
            .as_millisecond() as f64
    }

    fn item_type(filename: &str) -> &'static str {
        let lower = filename.to_lowercase();
        if lower.ends_with(".heic") {
            "public.heic"
        } else if lower.ends_with(".mov") {
            "com.apple.quicktime-movie"
        } else if lower.ends_with(".mp4") {
            "public.mpeg-4"
        } else if lower.ends_with(".dng") {
            "com.adobe.raw-image"
        } else {
            "public.jpeg"
        }
    }

    fn photo(h: &Harness, name: &str, filename: &str, size: u64, folder: &str, mov: Option<u64>) {
        let kind = item_type(filename);
        let mut fields = json!({
            "filenameEnc": {"value": filename, "type": "STRING"},
            "itemType": {"value": kind},
            "resOriginalFileType": {"value": kind},
            "resOriginalRes": {"value": {
                "size": size, "fileChecksum": format!("ck-{name}"),
                "downloadURL": "https://p01.icloud-content.com/never-fetched"
            }}
        });
        if let Some(mov) = mov {
            fields["resOriginalVidComplRes"] = json!({"value": {
                "size": mov, "fileChecksum": format!("ck-{name}-mov"),
                "downloadURL": "https://p01.icloud-content.com/never-fetched-mov"
            }});
            fields["resOriginalVidComplFileType"] = json!({"value": "com.apple.quicktime-movie"});
        }
        h.push(json!({"recordName": name, "recordType": "CPLMaster", "fields": fields}));
        let mut child = asset(&format!("{name}-asset"), name);
        child["fields"]["assetDate"] = json!({"value": local_day_ms(folder)});
        h.push(child);
    }

    fn stage(h: &Harness, relative: &str, size: u64) {
        let path = h.photos().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![0_u8; usize::try_from(size).unwrap()]).unwrap();
    }

    fn dated(config: &mut CoreConfig) {
        config.transfer = Transfer::AdoptOnly;
        config.paths.folder_structure = "%Y/%m/%d".into();
    }

    fn dated_id7(config: &mut CoreConfig) {
        dated(config);
        config.paths.file_match_policy = crate::types::FileMatchPolicy::NameId7;
    }

    fn flat(config: &mut CoreConfig) {
        config.transfer = Transfer::AdoptOnly;
        config.paths.folder_structure = String::new();
    }

    fn yearly(config: &mut CoreConfig) {
        config.transfer = Transfer::AdoptOnly;
        config.paths.folder_structure = "%Y".into();
    }

    /// Adopt every staged file and download nothing.
    async fn adopts_all(h: &Harness, tweak: fn(&mut CoreConfig), copies: u64) {
        *h.tweak.lock().unwrap() = Some(tweak);
        let before = sorted_files(&h.photos());
        let report = h.run().await;
        assert_eq!(report.zones[0].drain.downloaded, 0);
        assert_eq!(
            (report.completeness.done, report.completeness.pending),
            (copies, 0),
            "{report:?}"
        );
        assert_eq!(sorted_files(&h.photos()), before);
    }

    #[tokio::test]
    async fn default_layout_and_size_suffixed_collisions() {
        let h = Harness::new().await;
        for (name, folder, filename, size) in [
            ("DEF0", "2018/07/30", "IMG_7408.JPG", 1_151_066),
            ("DEF1", "2018/07/30", "IMG_7407.JPG", 656_257),
            ("DEF2", "2018/07/31", "IMG_7409.JPG", 100_000),
            ("DUP1", "2018/07/30", "IMG_DUP.JPG", 100_000),
            ("DUP2", "2018/07/30", "IMG_DUP.JPG", 200_000),
        ] {
            photo(&h, name, filename, size, folder, None);
        }
        for (relative, size) in [
            ("2018/07/30/IMG_7408.JPG", 1_151_066),
            ("2018/07/30/IMG_7407.JPG", 656_257),
            ("2018/07/31/IMG_7409.JPG", 100_000),
            ("2018/07/30/IMG_DUP.JPG", 100_000),
            ("2018/07/30/IMG_DUP-200000.JPG", 200_000),
        ] {
            stage(&h, relative, size);
        }
        adopts_all(&h, dated, 5).await;
    }

    #[tokio::test]
    async fn name_id7_layout() {
        let h = Harness::new().await;
        for (name, folder, filename, size) in [
            ("REC_FOR_7408", "2018/07/30", "IMG_7408.JPG", 1_151_066),
            ("REC_FOR_7409", "2018/07/31", "IMG_7409.JPG", 100_000),
        ] {
            photo(&h, name, filename, size, folder, None);
            stage(
                &h,
                &format!("{folder}/{}", paths::apply_name_id7(filename, name)),
                size,
            );
        }
        adopts_all(&h, dated_id7, 2).await;
    }

    #[tokio::test]
    async fn live_photo_layouts() {
        let h = Harness::new().await;
        photo(
            &h,
            "LIVEJ",
            "IMG_7408.JPG",
            1_151_066,
            "2018/07/30",
            Some(2_000_000),
        );
        photo(
            &h,
            "LIVEH",
            "IMG_5000.HEIC",
            800_000,
            "2018/07/30",
            Some(3_000_000),
        );
        for (relative, size) in [
            ("2018/07/30/IMG_7408.JPG", 1_151_066),
            ("2018/07/30/IMG_7408.MOV", 2_000_000),
            ("2018/07/30/IMG_5000.HEIC", 800_000),
            ("2018/07/30/IMG_5000_HEVC.MOV", 3_000_000),
        ] {
            stage(&h, relative, size);
        }
        adopts_all(&h, dated, 4).await;

        let h = Harness::new().await;
        photo(
            &h,
            "REC_LIVE_HEIC",
            "IMG_5000.HEIC",
            800_000,
            "2018/07/30",
            Some(3_000_000),
        );
        let image = paths::apply_name_id7("IMG_5000.HEIC", "REC_LIVE_HEIC");
        let movie = paths::live_photo_mov_path_suffix(&image);
        stage(&h, &format!("2018/07/30/{image}"), 800_000);
        stage(&h, &format!("2018/07/30/{movie}"), 3_000_000);
        adopts_all(&h, dated_id7, 2).await;
    }

    #[tokio::test]
    async fn video_raw_and_folder_structure_layouts() {
        let h = Harness::new().await;
        photo(&h, "VID0", "IMG_VID1.MOV", 5_000_000, "2018/07/30", None);
        photo(&h, "VID1", "IMG_VID2.MP4", 10_000_000, "2018/07/31", None);
        photo(&h, "RAW0", "IMG_RAW.DNG", 25_000_000, "2018/07/31", None);
        stage(&h, "2018/07/30/IMG_VID1.MOV", 5_000_000);
        stage(&h, "2018/07/31/IMG_VID2.MP4", 10_000_000);
        stage(&h, "2018/07/31/IMG_RAW.DNG", 25_000_000);
        adopts_all(&h, dated, 3).await;

        let h = Harness::new().await;
        photo(&h, "FLAT1", "IMG_FLAT1.JPG", 100_000, "2018/07/30", None);
        photo(&h, "FLAT2", "IMG_FLAT2.JPG", 200_000, "2018/07/30", None);
        stage(&h, "IMG_FLAT1.JPG", 100_000);
        stage(&h, "IMG_FLAT2.JPG", 200_000);
        adopts_all(&h, flat, 2).await;

        let h = Harness::new().await;
        photo(&h, "Y1", "IMG_Y1.JPG", 100_000, "2018/07/30", None);
        photo(&h, "Y2", "IMG_Y2.JPG", 200_000, "2018/12/31", None);
        stage(&h, "2018/IMG_Y1.JPG", 100_000);
        stage(&h, "2018/IMG_Y2.JPG", 200_000);
        adopts_all(&h, yearly, 2).await;
    }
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

/// The opt-in metadata pass runs after downloads and only on copies that
/// still hold the bytes kei recorded.
#[cfg(feature = "xmp")]
mod metadata_pass {
    use super::*;
    use crate::download::metadata_pass::{CaptureTimestampRepair, MetadataFlags, Settings};
    use crate::sync_core::state::FileState;

    /// SOI + APP0 JFIF + EOI: a JPEG the XMP toolkit can write into.
    fn small_jpeg() -> Vec<u8> {
        vec![
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00,
            0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9,
        ]
    }

    fn rating(config: &mut CoreConfig) {
        config.metadata = Some(Settings {
            embed: MetadataFlags::RATING | MetadataFlags::CAPTURE_DATE,
            sidecar: MetadataFlags::empty(),
            repair: CaptureTimestampRepair::Preserve,
            temp_suffix: ".kei-part".into(),
        });
    }

    /// Embeds metadata, as [`rating`] does, into `new-folder` beside the
    /// photos.
    fn rating_in_new_folder(config: &mut CoreConfig) {
        rating(config);
        super::new_folder(config);
    }

    /// #1325: a copy kei rewrote with embedded metadata no longer has the
    /// length iCloud gave, so a changed folder is checked by the bytes of a
    /// few copies instead. A file with the length iCloud gave, such as the
    /// same photo in another backup without metadata, is not kei's copy.
    #[tokio::test]
    async fn contract_download_folder_must_hold_saved_copies_checks_copies_kei_rewrote_by_their_bytes()
     {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(rating);
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(first.zones[0].metadata.written, 1, "{first:?}");
        let saved = h.file("2023/IMG_0001.JPG").unwrap();
        assert_ne!(saved, small_jpeg(), "the rating was embedded");

        *h.tweak.lock().unwrap() = Some(rating_in_new_folder);
        let moved = h.photos().with_file_name("new-folder");
        std::fs::create_dir_all(moved.join("2023")).unwrap();
        std::fs::write(moved.join("2023/IMG_0001.JPG"), small_jpeg()).unwrap();
        let report = h.run().await;
        let error = report.stopped.clone().expect("the cycle stops");
        assert!(error.contains("holds none of them"), "{error}");
        assert_eq!(
            std::fs::read(moved.join("2023/IMG_0001.JPG")).unwrap(),
            small_jpeg()
        );
        let state = h.state().await;
        assert_eq!(
            super::super::recorded_directory(&state).await.unwrap(),
            Some(h.photos())
        );
        state.close().await.unwrap();

        // The backup itself, moved, holds the bytes kei recorded.
        std::fs::remove_dir_all(&moved).unwrap();
        std::fs::rename(h.photos(), &moved).unwrap();
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.zones[0].drain.downloaded, 0);
        assert_eq!(report.zones[0].metadata.written, 0, "{report:?}");
        assert_eq!(report.zones[0].metadata.modified, 0, "{report:?}");
        let state = h.state().await;
        assert_eq!(
            super::super::recorded_directory(&state).await.unwrap(),
            Some(moved.clone())
        );
        assert_eq!(state.completeness().await.unwrap().done, 1);
        state.close().await.unwrap();
        assert_eq!(
            std::fs::read(moved.join("2023/IMG_0001.JPG")).unwrap(),
            saved
        );
    }

    /// #1325: copies kei rewrote count too when the lengths alone would
    /// stop a moved backup: a few files another program changed do not
    /// outvote the copies only their bytes can confirm.
    #[tokio::test]
    async fn contract_download_folder_must_hold_saved_copies_compares_rewritten_copies_before_refusing()
     {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(rating);
        for (master, asset_name, name) in
            [("M1", "A1", "IMG_0001.JPG"), ("M2", "A2", "IMG_0002.JPG")]
        {
            let m = h.master(master, name, &small_jpeg()).await;
            h.push(m);
            h.push(favorite(asset_name, master, true));
        }
        for (master, asset_name, name, tag) in [
            ("M3", "A3", "IMG_0003.JPG", "three"),
            ("M4", "A4", "IMG_0004.JPG", "four"),
            ("M5", "A5", "IMG_0005.JPG", "five"),
        ] {
            let m = h.master(master, name, &jpeg(tag)).await;
            h.push(m);
            h.push(asset(asset_name, master));
        }
        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(first.zones[0].metadata.written, 2, "{first:?}");

        *h.tweak.lock().unwrap() = Some(rating_in_new_folder);
        let moved = h.photos().with_file_name("new-folder");
        std::fs::rename(h.photos(), &moved).unwrap();
        // Two of the three copies kei can check by length were changed.
        std::fs::write(moved.join("2023/IMG_0003.JPG"), jpeg("three, retagged")).unwrap();
        std::fs::write(moved.join("2023/IMG_0004.JPG"), jpeg("four, retagged")).unwrap();
        let report = h.run().await;
        assert_eq!(report.stopped, None, "{report:?}");
        assert_eq!(report.zones[0].drain.downloaded, 0);
        let state = h.state().await;
        assert_eq!(
            super::super::recorded_directory(&state).await.unwrap(),
            Some(moved.clone())
        );
        let completeness = state.completeness().await.unwrap();
        assert_eq!((completeness.done, completeness.modified), (3, 2));
        state.close().await.unwrap();
    }

    /// A library of `rewritten` photos kei embeds a rating into, so only
    /// their bytes identify them, and `downloaded` photos it keeps as
    /// downloaded, synced into the photos folder. Returns the downloaded
    /// copies' paths and their tags.
    async fn rewritten_and_downloaded(
        h: &Harness,
        rewritten: usize,
        downloaded: usize,
    ) -> (Vec<String>, Vec<String>) {
        *h.tweak.lock().unwrap() = Some(rating);
        for n in 0..rewritten {
            let (master, name) = (format!("RM{n}"), format!("IMG_1{n:03}.JPG"));
            let m = h.master(&master, &name, &small_jpeg()).await;
            h.push(m);
            h.push(favorite(&format!("RA{n}"), &master, true));
        }
        let mut paths = Vec::new();
        let mut tags = Vec::new();
        for n in 0..downloaded {
            let (master, name, tag) = (
                format!("DM{n}"),
                format!("IMG_2{n:03}.JPG"),
                format!("downloaded {n}"),
            );
            let m = h.master(&master, &name, &jpeg(&tag)).await;
            h.push(m);
            h.push(asset(&format!("DA{n}"), &master));
            paths.push(format!("2023/{name}"));
            tags.push(tag);
        }
        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(
            first.zones[0].metadata.written,
            u64::try_from(rewritten).unwrap(),
            "{first:?}"
        );
        (paths, tags)
    }

    /// The paths of the copies [`rewritten_and_downloaded`] rewrote.
    fn rewritten_paths(rewritten: usize) -> Vec<String> {
        (0..rewritten)
            .map(|n| format!("2023/IMG_1{n:03}.JPG"))
            .collect()
    }

    /// Moves the photos folder to `new-folder` and points the config at it.
    fn move_rewritten_backup(h: &Harness) -> PathBuf {
        *h.tweak.lock().unwrap() = Some(rating_in_new_folder);
        let moved = h.photos().with_file_name("new-folder");
        std::fs::rename(h.photos(), &moved).unwrap();
        moved
    }

    /// #1325 follow-up: more files that differ by length than the copies
    /// kei hashes do not stop a moved backup when every hashed copy matches.
    /// The copies left unhashed count as matching too.
    #[tokio::test]
    async fn contract_download_folder_must_hold_saved_copies_counts_unhashed_rewritten_copies_at_the_sampled_rate()
     {
        let h = Harness::new().await;
        let (downloaded, tags) = rewritten_and_downloaded(&h, 12, 10).await;
        let moved = move_rewritten_backup(&h);
        for (path, tag) in downloaded.iter().zip(&tags) {
            std::fs::write(moved.join(path), jpeg(&format!("{tag}, retagged"))).unwrap();
        }
        let before = snapshot(&moved);

        let report = h.run().await;
        assert_eq!(report.stopped, None, "{report:?}");
        assert_eq!(report.zones[0].drain.downloaded, 0);
        assert_eq!(report.zones[0].metadata.written, 0, "{report:?}");
        let state = h.state().await;
        assert_eq!(
            super::super::recorded_directory(&state).await.unwrap(),
            Some(moved.clone())
        );
        let completeness = state.completeness().await.unwrap();
        assert_eq!((completeness.done, completeness.modified), (12, 10));
        state.close().await.unwrap();
        let after: Vec<_> = snapshot(&moved)
            .into_iter()
            .map(|(p, (b, _))| (p, b))
            .collect();
        let before: Vec<_> = before.into_iter().map(|(p, (b, _))| (p, b)).collect();
        assert_eq!(after, before, "no file was written");

        let quiet = h.run().await;
        assert_eq!(quiet.stopped, None, "{quiet:?}");
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(quiet.completeness.modified, 10);
    }

    /// #1325 follow-up: when some hashed copies match and some differ, kei
    /// hashes more until it can tell, instead of deciding on the first few.
    #[tokio::test]
    async fn contract_download_folder_must_hold_saved_copies_hashes_more_rewritten_copies_when_the_sample_is_mixed()
     {
        let h = Harness::new().await;
        let (downloaded, tags) = rewritten_and_downloaded(&h, 12, 6).await;
        let moved = move_rewritten_backup(&h);
        for (path, tag) in downloaded.iter().zip(&tags) {
            std::fs::write(moved.join(path), jpeg(&format!("{tag}, retagged"))).unwrap();
        }
        // Shorter than the rest, so they are among the first hashed.
        for path in &rewritten_paths(3) {
            std::fs::write(moved.join(path), b"short").unwrap();
        }

        let report = h.run().await;
        assert_eq!(report.stopped, None, "{report:?}");
        assert_eq!(report.zones[0].drain.downloaded, 0);
        let state = h.state().await;
        assert_eq!(
            super::super::recorded_directory(&state).await.unwrap(),
            Some(moved.clone())
        );
        let completeness = state.completeness().await.unwrap();
        assert_eq!((completeness.done, completeness.modified), (9, 9));
        state.close().await.unwrap();
        for path in &rewritten_paths(3) {
            assert_eq!(std::fs::read(moved.join(path)).unwrap(), b"short");
        }
    }

    /// #1325 follow-up: when every hashed copy differs, the copies left
    /// unhashed do not count as matching, and the message says kei did not
    /// compare them.
    #[tokio::test]
    async fn contract_download_folder_must_hold_saved_copies_says_which_rewritten_copies_it_did_not_compare()
     {
        let h = Harness::new().await;
        let (downloaded, tags) = rewritten_and_downloaded(&h, 9, 4).await;
        let moved = move_rewritten_backup(&h);
        for (path, tag) in downloaded.iter().zip(&tags).skip(1) {
            std::fs::write(moved.join(path), jpeg(&format!("{tag}, retagged"))).unwrap();
        }
        for (n, path) in rewritten_paths(9).iter().enumerate() {
            // The one left unhashed is the longest.
            let bytes = if n == 8 {
                vec![b'x'; 4096]
            } else {
                vec![b'x'; n + 1]
            };
            std::fs::write(moved.join(path), bytes).unwrap();
        }
        let before = snapshot(&moved);

        let report = h.run().await;
        let error = report.stopped.clone().expect("the cycle stops");
        assert!(error.contains("11 differ"), "{error}");
        assert!(error.contains("only 1 matches"), "{error}");
        assert!(error.contains("did not compare the other 1"), "{error}");
        assert!(error.contains("none of them would"), "{error}");
        assert_eq!(report.zones[0].drain.downloaded, 0);
        assert_eq!(snapshot(&moved), before, "the new folder is left as it was");
        let state = h.state().await;
        assert_eq!(
            super::super::recorded_directory(&state).await.unwrap(),
            Some(h.photos())
        );
        state.close().await.unwrap();
        let again = h.run().await;
        assert_eq!(again.stopped, report.stopped);
    }

    #[tokio::test]
    async fn metadata_is_written_after_download_then_stays_quiet_until_icloud_changes() {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(rating);
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));

        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(first.zones[0].drain.downloaded, 1);
        assert_eq!(first.zones[0].metadata.written, 1, "{first:?}");
        let bytes = h.file("2023/IMG_0001.JPG").unwrap();
        assert_ne!(bytes, small_jpeg(), "the rating was embedded");
        // kei's own rewrite is the recorded copy, not a local edit.
        assert_eq!(
            recorded(&h, "2023/IMG_0001.JPG").await,
            (Some(sha256_hex(&bytes)), FileState::Done)
        );

        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default());
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), bytes);

        // A change in iCloud reaches the file without a download.
        h.push(favorite("A1", "M1", false));
        let changed = h.run().await;
        assert!(changed.complete(), "{changed:?}");
        assert_eq!(changed.zones[0].drain.downloaded, 0);
        assert_eq!(changed.zones[0].metadata.written, 1, "{changed:?}");
        let rewritten = h.file("2023/IMG_0001.JPG").unwrap();
        assert_ne!(rewritten, bytes);
        assert_eq!(
            recorded(&h, "2023/IMG_0001.JPG").await,
            (Some(sha256_hex(&rewritten)), FileState::Done)
        );
    }

    /// #1192: a visit reads a copy whole once before the embedded writer, for
    /// its hash; the writer's checks (one read for XMP, two for HEIF) and
    /// publication's one, of the old version after the swap, follow. Only
    /// the writer then proves the copy still
    /// holds those bytes: an edit after the hash leaves the copy as edited,
    /// counted as changed locally with no temporary file, and the next cycle
    /// leaves it alone.
    #[tokio::test]
    async fn an_embedded_write_reads_once_before_the_writer_which_catches_edits() {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(rating);
        let heic = include_bytes!("../../tests/data/sample.heic").to_vec();
        for (m, a, name, bytes) in [
            ("M1", "A1", "1.JPG", small_jpeg()),
            ("M2", "A2", "2.HEIC", heic),
        ] {
            let record = h.master(m, name, &bytes).await;
            h.push(record);
            h.push(favorite(a, m, true));
        }
        assert_eq!(h.run().await.zones[0].metadata.written, 2);
        let files = h.state().await.list_files(&[]).await.unwrap();
        let copies: Vec<_> = files
            .iter()
            .map(|file| h.photos().join(&file.path))
            .collect();
        copies
            .iter()
            .for_each(|path| _ = crate::download::file::full_reads::take(path));
        let set = |on| {
            ["A1", "A2"]
                .into_iter()
                .zip(["M1", "M2"])
                .for_each(|(a, m)| h.push(favorite(a, m, on)))
        };
        set(false);
        assert_eq!(h.run().await.zones[0].metadata.written, 2);
        for path in &copies {
            let heif = crate::download::heif::is_heif_content(&std::fs::read(path).unwrap()[..12]);
            let reads = crate::download::file::full_reads::take(path);
            assert_eq!(
                reads,
                1 + if heif { 2 } else { 1 } + 1,
                "{}",
                path.display()
            );
        }

        let mut edited = Vec::new();
        for path in &copies {
            let bytes = [std::fs::read(path).unwrap(), b"edited".to_vec()].concat();
            let write = bytes.clone();
            let hook = Box::new(move |path: &Path| std::fs::write(path, write).unwrap());
            crate::download::metadata_pass::before_prepare(path, hook);
            edited.push(bytes);
        }
        let names: Vec<_> = snapshot(&h.photos()).into_keys().collect();
        set(true);
        let report = h.run().await;
        assert_eq!(
            (
                report.zones[0].metadata.modified,
                report.zones[0].metadata.written
            ),
            (2, 0)
        );
        assert_eq!(snapshot(&h.photos()).into_keys().collect::<Vec<_>>(), names);
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata.written, 0, "{quiet:?}");
        for (path, bytes) in copies.iter().zip(&edited) {
            assert_eq!(&std::fs::read(path).unwrap(), bytes, "{}", path.display());
        }
    }

    /// #942, #941: a catalog an earlier build wrote holds fields kei no
    /// longer requests and lacks the importer fields. An unchanged cycle
    /// fills nothing in; after `kei reset sync-token` the listing stores the
    /// photo's record without the unread fields and with the importer, and
    /// neither downloads nor rewrites the copy. The next cycle is quiet.
    #[tokio::test]
    async fn a_relisting_refreshes_stored_fields_without_a_rewrite() {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(rating);
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        let unread = [
            ("adjustmentType", json!({"value": "com.apple.photo"})),
            ("resOriginalWidth", json!({"value": 4000})),
            ("resOriginalFingerprint", json!({"value": "fingerprint"})),
            ("duration", json!({"value": 2.5})),
        ];
        let mut record = favorite("A1", "M1", true);
        record["fields"]["importedByDisplayNameEnc"] =
            json!({"value": "WhatsApp", "type": "STRING"});
        record["fields"]["importedByBundleIdentifierEnc"] =
            json!({"value": "bmV0LndoYXRzYXBwLldoYXRzQXBw", "type": "ENCRYPTED_BYTES"});
        for (key, value) in &unread {
            record["fields"][*key] = value.clone();
        }
        h.push(record);
        let relative = "2023/IMG_0001.JPG";
        let db = || rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
        let body = || -> Value {
            let text: String = db()
                .query_row("SELECT body FROM assets WHERE name = 'A1'", [], |row| {
                    row.get(0)
                })
                .unwrap();
            serde_json::from_str(&text).unwrap()
        };
        let importer = || async {
            let files = h.state().await.list_files(&[]).await.unwrap();
            let file = files
                .into_iter()
                .find(|file| file.path == relative)
                .unwrap();
            (file.imported_by_name, file.imported_by_bundle_id)
        };
        let known = (
            Some("WhatsApp".to_owned()),
            Some("net.whatsapp.WhatsApp".to_owned()),
        );

        let first = h.run().await;
        assert_eq!(first.zones[0].metadata.written, 1, "{first:?}");
        assert_eq!(importer().await, known);
        for (key, _) in &unread {
            assert!(body()["fields"].get(*key).is_none(), "{key} was requested");
        }
        let bytes = h.file(relative).unwrap();

        // The catalog as a build that requested the unread fields and not
        // the importer left it.
        let mut old = body();
        let fields = old["fields"].as_object_mut().unwrap();
        fields.remove("importedByDisplayNameEnc");
        fields.remove("importedByBundleIdentifierEnc");
        fields.extend(
            unread
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.clone())),
        );
        db().execute(
            "UPDATE assets SET body = ?1 WHERE name = 'A1'",
            [old.to_string()],
        )
        .unwrap();
        let unchanged = h.run().await;
        assert!(unchanged.complete(), "{unchanged:?}");
        assert_eq!(importer().await, (None, None));

        // `kei reset sync-token`.
        h.state().await.forget_positions().await.unwrap();
        let relisted = h.run().await;
        assert!(relisted.complete(), "{relisted:?}");
        assert_eq!(relisted.zones[0].drain.downloaded, 0, "{relisted:?}");
        assert_eq!(relisted.zones[0].metadata.written, 0, "{relisted:?}");
        // Every photo is planned again, so its copy is checked once.
        assert_eq!(relisted.zones[0].metadata.unchanged, 1, "{relisted:?}");
        assert_eq!(importer().await, known);
        for (key, _) in &unread {
            assert!(
                body()["fields"].get(*key).is_none(),
                "{key} is still stored"
            );
        }
        assert_eq!(h.file(relative).unwrap(), bytes);
        assert_eq!(
            recorded(&h, relative).await,
            (Some(sha256_hex(&bytes)), FileState::Done)
        );

        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(h.file(relative).unwrap(), bytes);
    }

    /// An undated photo gets no made-up capture date, embedded or in its
    /// sidecar; its other fields are still written, once.
    #[tokio::test]
    async fn an_undated_photo_gets_no_capture_date_written() {
        fn dated_and_sidecar(config: &mut CoreConfig) {
            config.metadata = Some(Settings {
                embed: MetadataFlags::RATING | MetadataFlags::CAPTURE_DATE,
                sidecar: MetadataFlags::LEGACY_SIDECAR,
                repair: CaptureTimestampRepair::Preserve,
                temp_suffix: ".kei-part".into(),
            });
        }
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(dated_and_sidecar);
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        let mut record = favorite("A1", "M1", true);
        record["fields"]
            .as_object_mut()
            .unwrap()
            .remove("assetDate");
        // A time zone alone gives no capture time to write.
        record["fields"]["timeZoneOffset"] = json!({"value": 39_600});
        h.push(record);

        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(first.zones[0].plan.undated, 1, "{first:?}");
        assert!(first.zones[0].metadata.written >= 1, "{first:?}");
        let media = h.photos().join("unknown-date/IMG_0001.JPG");
        let probe = crate::download::metadata::probe_exif(&media).unwrap();
        assert_eq!(probe.datetime_original, None, "no capture date embedded");
        assert_ne!(
            std::fs::read(&media).unwrap(),
            small_jpeg(),
            "the rating is still written"
        );
        let sidecar = String::from_utf8(h.file("unknown-date/IMG_0001.JPG.xmp").unwrap()).unwrap();
        for absent in [
            "DateTimeOriginal",
            "CreateDate",
            "DateCreated",
            "OffsetTimeOriginal",
            "1970",
        ] {
            assert!(
                !sidecar.contains(absent),
                "sidecar has {absent}:\n{sidecar}"
            );
        }
        assert!(sidecar.contains("Rating"), "{sidecar}");

        let before = snapshot(&h.photos());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(snapshot(&h.photos()), before);
    }

    /// A movie rewrite that damages anything outside the XMP packet is
    /// refused: the copy keeps the downloaded bytes kei recorded. The refusal
    /// is lasting, so unchanged cycles count it without rewriting again; a
    /// change in iCloud retries it, and a clean retry is recorded as kei's own
    /// bytes.
    #[tokio::test]
    async fn contract_movie_embed_rewrite_preserves_media_refuses_then_retries() {
        // Simulate #947: the toolkit overwrites the track's `hdlr` handler type.
        fn damage_track_handler() -> crate::download::metadata::ToolkitWriteHook {
            Box::new(|_destination, temp| {
                let mut bytes = std::fs::read(temp).unwrap();
                let at = bytes.windows(4).rposition(|w| w == b"mdta").unwrap();
                bytes[at..at + 4].copy_from_slice(&[0, 0, 1, 0xe7]);
                std::fs::write(temp, bytes).unwrap();
            })
        }
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(rating);
        let original = crate::test_helpers::quicktime_user_data_movie(&[]);
        let mut m1 = h.master("M1", "IMG_0001.MOV", &original).await;
        m1["fields"]["itemType"] = json!({"value": "com.apple.quicktime-movie"});
        m1["fields"]["resOriginalFileType"] = json!({"value": "com.apple.quicktime-movie"});
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        let relative = "2023/IMG_0001.MOV";
        let destination = h.photos().join(relative);
        crate::download::metadata::after_toolkit_write(&destination, damage_track_handler());

        let refused = h.run().await;
        assert_eq!(refused.zones[0].drain.downloaded, 1, "{refused:?}");
        assert_eq!(refused.zones[0].metadata.refused, 1, "{refused:?}");
        assert_eq!(refused.zones[0].metadata.failed, 0, "{refused:?}");
        assert_eq!(
            super::runner::cycle_status(&refused, false),
            "success",
            "a refusal needs the user but is not a failed cycle"
        );
        assert_eq!(refused.zones[0].metadata.written, 0, "{refused:?}");
        let backlog = |owed, refused| crate::sync_core::state::MetadataBacklog { owed, refused };
        assert_eq!(
            super::metadata::backlog(&h.state().await, vec!["PrimarySync".into()])
                .await
                .unwrap(),
            backlog(0, 1),
            "the refusal is recorded as needing the user"
        );
        assert!(
            refused.backup().is_complete(),
            "metadata never holds back the backup: {refused:?}"
        );
        assert_eq!(h.file(relative).unwrap(), original);
        assert_eq!(
            recorded(&h, relative).await,
            (Some(sha256_hex(&original)), FileState::Done)
        );

        // Unchanged: still counted, but the toolkit is not run again.
        crate::download::metadata::after_toolkit_write(&destination, damage_track_handler());
        let unchanged = h.run().await;
        assert_eq!(unchanged.zones[0].metadata.refused, 1, "{unchanged:?}");
        assert_eq!(unchanged.zones[0].metadata.failed, 0, "{unchanged:?}");
        assert_eq!(unchanged.zones[0].metadata.written, 0, "{unchanged:?}");
        assert_eq!(
            super::metadata::backlog(&h.state().await, vec!["PrimarySync".into()])
                .await
                .unwrap(),
            backlog(0, 1)
        );
        assert_eq!(unchanged.zones[0].drain.downloaded, 0, "{unchanged:?}");
        assert!(
            crate::download::metadata::take_after_toolkit_write(&destination),
            "no rewrite was attempted"
        );
        assert_eq!(h.file(relative).unwrap(), original);

        // The photo changes in iCloud: the new values are tried again.
        h.push(favorite("A1", "M1", false));
        let retried = h.run().await;
        assert_eq!(retried.zones[0].drain.downloaded, 0, "{retried:?}");
        assert_eq!(retried.zones[0].metadata.written, 1, "{retried:?}");
        assert_eq!(retried.zones[0].metadata.failed, 0, "{retried:?}");
        let written = h.file(relative).unwrap();
        assert_ne!(written, original, "the capture date was embedded");
        for kept in [&b"unchanged media"[..], b"mdta", b"kept"] {
            assert!(
                written.windows(kept.len()).any(|w| w == kept),
                "{}",
                String::from_utf8_lossy(kept)
            );
        }
        assert_eq!(
            recorded(&h, relative).await,
            (Some(sha256_hex(&written)), FileState::Done)
        );

        assert_eq!(
            super::metadata::backlog(&h.state().await, vec!["PrimarySync".into()])
                .await
                .unwrap(),
            backlog(0, 0)
        );

        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default());
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(h.file(relative).unwrap(), written);
        assert_eq!(
            super::metadata::backlog(&h.state().await, vec!["PrimarySync".into()])
                .await
                .unwrap(),
            backlog(0, 0)
        );
    }

    #[tokio::test]
    async fn primary_naming_hands_over_a_copy_kei_wrote_metadata_into() {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(|config| {
            rating(config);
            config.paths.edited_naming = crate::types::EditedNaming::Primary;
        });
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        let first = h.run().await;
        assert_eq!(first.zones[0].metadata.written, 1, "{first:?}");

        // The edit replaces the plain name even though kei rewrote it for
        // metadata: those bytes are kei's own.
        let mut edit = small_jpeg();
        edit[15] = 0x02; // another valid JPEG: a different pixel density
        let mut edited = edited_asset(&h, "A1", "M1", &edit).await;
        edited["fields"]["isFavorite"] = json!({"value": 1});
        h.push(edited);
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.completeness.modified, 0);
        assert_eq!(report.zones[0].drain.downloaded, 2);
        assert_eq!(report.zones[0].metadata.written, 2, "{report:?}");
        for path in ["2023/IMG_0001.JPG", "2023/IMG_0001_original.JPG"] {
            let bytes = h.file(path).unwrap();
            assert_eq!(
                recorded(&h, path).await,
                (Some(sha256_hex(&bytes)), FileState::Done),
                "{path}"
            );
        }
        let plain = h.file("2023/IMG_0001.JPG").unwrap();
        assert_ne!(plain, edit, "the edit got its rating too");
        assert_eq!(plain[15], 0x02, "the plain name holds the edit");

        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default());
        assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    }

    fn sidecar(config: &mut CoreConfig) {
        config.metadata = Some(Settings {
            embed: MetadataFlags::empty(),
            sidecar: MetadataFlags::LEGACY_SIDECAR | MetadataFlags::ALBUMS,
            repair: CaptureTimestampRepair::Preserve,
            temp_suffix: ".kei-part".into(),
        });
    }

    #[tokio::test]
    async fn a_sidecar_carries_album_names_and_the_media_is_untouched() {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(sidecar);
        h.push(album("AL", "Trip"));
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        h.push(member("A1", "AL"));

        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
        assert_eq!(h.file("Trip/IMG_0001.JPG").unwrap(), small_jpeg());
        let xmp = String::from_utf8(h.file("Trip/IMG_0001.JPG.xmp").unwrap()).unwrap();
        assert!(xmp.contains("Trip"), "{xmp}");
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default());

        // A refresh visits the copy again. A sidecar that already holds the
        // packet, even in another element order, is counted unchanged and
        // keeps its bytes and time, as after an upgrade carries over
        // sidecars the previous release wrote.
        let before = snapshot(&h.photos());
        *h.tweak.lock().unwrap() = Some(|config| {
            sidecar(config);
            config.refresh_metadata = true;
        });
        let refreshed = h.run().await;
        assert_eq!(refreshed.zones[0].metadata.written, 0, "{refreshed:?}");
        assert_eq!(refreshed.zones[0].metadata.unchanged, 1, "{refreshed:?}");
        assert_eq!(snapshot(&h.photos()), before);
    }

    /// #1117: a metadata write that keeps failing after the copy is saved
    /// fails the cycle and a one-shot sync, every cycle until it succeeds,
    /// but leaves health and the backup alone. The copy stays saved and its
    /// metadata owed; once the write can succeed it is written, and the
    /// next cycle is quiet.
    #[tokio::test]
    async fn a_metadata_write_that_keeps_failing_fails_the_run_until_it_is_written() {
        // The JSON report's status, and a one-shot sync's exit code.
        let outcome = |report: &CycleReport| {
            let exit = super::runner::one_shot_end(report).err();
            let code = exit.map_or(0, |error| crate::classify_exit_error(&error).exit_code());
            (super::runner::cycle_status(report, false), code)
        };
        async fn owed(h: &Harness) -> u64 {
            let state = h.state().await;
            let backlog = super::metadata::backlog(&state, vec!["PrimarySync".into()]);
            backlog.await.unwrap().owed
        }
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(sidecar);
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        // A directory where the sidecar goes: the writer cannot read or
        // replace it, on any platform, until it is gone.
        let obstacle = h.photos().join("2023/IMG_0001.JPG.xmp");
        std::fs::create_dir_all(&obstacle).unwrap();

        for cycle in ["first", "repeated"] {
            let report = h.run().await;
            let m = report.zones[0].metadata;
            assert_eq!((m.failed, m.written), (1, 0), "{cycle}: {report:?}");
            assert_eq!(outcome(&report), ("partial_failure", 5), "{cycle}");
            assert_eq!(report.health_problem(), None, "{cycle}: {report:?}");
            assert!(report.complete(), "metadata never holds back the backup");
            assert_eq!(
                recorded(&h, "2023/IMG_0001.JPG").await,
                (Some(sha256_hex(&small_jpeg())), FileState::Done),
                "{cycle}"
            );
            assert_eq!(owed(&h).await, 1, "{cycle}: the write stays owed");
            assert!(obstacle.is_dir(), "{cycle}: nothing replaced it");
        }

        std::fs::remove_dir(&obstacle).unwrap();
        let fixed = h.run().await;
        let m = fixed.zones[0].metadata;
        assert_eq!((m.failed, m.written), (0, 1), "{fixed:?}");
        assert_eq!(fixed.zones[0].drain.downloaded, 0, "{fixed:?}");
        assert_eq!(outcome(&fixed), ("success", 0));
        assert!(h.file("2023/IMG_0001.JPG.xmp").is_some());
        assert_eq!(owed(&h).await, 0);

        let before = snapshot(&h.photos());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(snapshot(&h.photos()), before);
    }

    /// A failed embedded write still writes the sidecar, and leaves the
    /// media as it was with the write owed for the next cycle.
    #[tokio::test]
    async fn a_failed_embedded_write_still_writes_the_sidecar() {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(|config| {
            rating(config);
            config.metadata.as_mut().unwrap().sidecar = MetadataFlags::RATING;
        });
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        let relative = "2023/IMG_0001.JPG";
        let destination = h.photos().join(relative);
        // A folder takes the prepared copy's place: kei cannot read it back.
        let block = |_: &Path, temp: &Path| {
            std::fs::remove_file(temp).unwrap();
            std::fs::create_dir(temp).unwrap();
        };
        crate::download::metadata::after_toolkit_write(&destination, Box::new(block));

        let failed = h.run().await;
        let m = failed.zones[0].metadata;
        assert_eq!((m.failed, m.written, m.refused), (1, 0, 0), "{failed:?}");
        assert_eq!(h.file(relative).unwrap(), small_jpeg());
        let sidecar = String::from_utf8(h.file("2023/IMG_0001.JPG.xmp").unwrap()).unwrap();
        assert!(sidecar.contains("Rating"), "{sidecar}");
        let folder = h.photos().join("2023");
        for entry in std::fs::read_dir(&folder).unwrap() {
            let entry = entry.unwrap().path();
            if entry.is_dir() {
                std::fs::remove_dir(entry).unwrap();
            }
        }

        let retried = h.run().await;
        assert_eq!(retried.zones[0].metadata.written, 1, "{retried:?}");
        assert_ne!(h.file(relative).unwrap(), small_jpeg());
    }

    #[tokio::test]
    async fn metadata_less_png_gets_embedded_metadata_and_sidecar_then_stays_quiet() {
        fn png_metadata(config: &mut CoreConfig) {
            let fields =
                MetadataFlags::CAPTURE_DATE | MetadataFlags::LOCATION | MetadataFlags::RATING;
            config.metadata = Some(Settings {
                embed: fields,
                sidecar: fields,
                repair: CaptureTimestampRepair::Preserve,
                temp_suffix: ".kei-part".into(),
            });
        }

        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(png_metadata);
        let original = std::fs::read("assets/logo3.png").unwrap();
        assert!(
            !original
                .windows(b"eXIf".len())
                .any(|value| value == b"eXIf"),
            "fixture must not have native EXIF"
        );
        let mut master = h.master("M1", "IMG_0001.PNG", &original).await;
        master["fields"]["itemType"] = json!({"value": "public.png"});
        master["fields"]["resOriginalFileType"] = json!({"value": "public.png"});
        h.push(master);
        h.push(located("A1", "M1"));

        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(first.zones[0].metadata.failed, 0, "{first:?}");
        assert_eq!(first.zones[0].metadata.written, 1, "{first:?}");
        let relative = "2023/IMG_0001.PNG";
        let rewritten = h.file(relative).unwrap();
        assert_ne!(rewritten, original);
        let probe = crate::download::metadata::probe_exif(&h.photos().join(relative)).unwrap();
        assert!(probe.datetime_original.is_some());
        assert!(probe.has_gps);
        let sidecar = String::from_utf8(h.file(&format!("{relative}.xmp")).unwrap()).unwrap();
        assert!(sidecar.contains("DateTimeOriginal"), "{sidecar}");
        assert!(sidecar.contains("GPSLatitude"), "{sidecar}");
        assert!(
            h.state()
                .await
                .metadata_work("PrimarySync", 0, 1)
                .await
                .unwrap()
                .is_empty(),
            "successful metadata must clear dirty state"
        );

        let before = snapshot(&h.photos());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(snapshot(&h.photos()), before);

        h.push(favorite("A1", "M1", false));
        let cleared = h.run().await;
        assert!(cleared.complete(), "{cleared:?}");
        assert_eq!(cleared.zones[0].metadata.failed, 0, "{cleared:?}");
        assert_eq!(cleared.zones[0].metadata.written, 1, "{cleared:?}");
        let cleared_bytes = h.file(relative).unwrap();
        let mut embedded = xmp_toolkit::XmpFile::new().unwrap();
        embedded
            .open_file(
                h.photos().join(relative),
                xmp_toolkit::OpenFileOptions::default().for_read(),
            )
            .unwrap();
        assert!(
            embedded
                .xmp()
                .unwrap()
                .property(xmp_toolkit::xmp_ns::XMP, "Rating")
                .is_none()
        );
        let sidecar = std::fs::read_to_string(h.photos().join(format!("{relative}.xmp"))).unwrap();
        let sidecar = sidecar.parse::<xmp_toolkit::XmpMeta>().unwrap();
        assert!(
            sidecar
                .property(xmp_toolkit::xmp_ns::XMP, "Rating")
                .is_none(),
            "{sidecar}"
        );

        let cleared_files = snapshot(&h.photos());
        let quiet_after_clear = h.run().await;
        assert_eq!(
            quiet_after_clear.zones[0].metadata,
            Default::default(),
            "{quiet_after_clear:?}"
        );
        assert_eq!(snapshot(&h.photos()), cleared_files);
        assert_eq!(h.file(relative).unwrap(), cleared_bytes);
    }

    #[tokio::test]
    async fn png_readback_mismatch_is_refused_once_for_unchanged_input() {
        fn png_rating(config: &mut CoreConfig) {
            config.metadata = Some(Settings {
                embed: MetadataFlags::RATING,
                sidecar: MetadataFlags::empty(),
                repair: CaptureTimestampRepair::Preserve,
                temp_suffix: ".kei-part".into(),
            });
        }
        fn mismatch() -> crate::download::metadata::ToolkitWriteHook {
            Box::new(|_destination, temp| {
                let mut file = xmp_toolkit::XmpFile::new().unwrap();
                file.open_file(
                    temp,
                    xmp_toolkit::OpenFileOptions::default()
                        .for_update()
                        .use_smart_handler(),
                )
                .unwrap();
                let mut meta = file.xmp().unwrap().clone();
                meta.set_property_i32(
                    xmp_toolkit::xmp_ns::XMP,
                    "Rating",
                    &xmp_toolkit::XmpValue::new(4),
                )
                .unwrap();
                file.put_xmp(&meta).unwrap();
                file.try_close().unwrap();
            })
        }

        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(png_rating);
        let original = std::fs::read("assets/logo3.png").unwrap();
        let mut master = h.master("M1", "IMG_0001.PNG", &original).await;
        master["fields"]["itemType"] = json!({"value": "public.png"});
        master["fields"]["resOriginalFileType"] = json!({"value": "public.png"});
        h.push(master);
        h.push(favorite("A1", "M1", true));
        let relative = "2023/IMG_0001.PNG";
        let destination = h.photos().join(relative);
        crate::download::metadata::after_toolkit_write(&destination, mismatch());

        let refused = h.run().await;
        assert_eq!(refused.zones[0].metadata.refused, 1, "{refused:?}");
        assert_eq!(refused.zones[0].metadata.failed, 0, "{refused:?}");
        assert_eq!(refused.zones[0].metadata.written, 0, "{refused:?}");
        assert_eq!(h.file(relative).unwrap(), original);
        let backlog = |owed, refused| crate::sync_core::state::MetadataBacklog { owed, refused };
        assert_eq!(
            super::metadata::backlog(&h.state().await, vec!["PrimarySync".into()])
                .await
                .unwrap(),
            backlog(0, 1)
        );

        crate::download::metadata::after_toolkit_write(&destination, mismatch());
        let unchanged = h.run().await;
        assert_eq!(unchanged.zones[0].metadata.refused, 1, "{unchanged:?}");
        assert_eq!(unchanged.zones[0].metadata.failed, 0, "{unchanged:?}");
        assert_eq!(unchanged.zones[0].metadata.written, 0, "{unchanged:?}");
        assert!(
            crate::download::metadata::take_after_toolkit_write(&destination),
            "the lasting refusal must not run the toolkit again"
        );
        assert_eq!(h.file(relative).unwrap(), original);
        assert!(
            std::fs::read_dir(destination.parent().unwrap())
                .unwrap()
                .map(Result::unwrap)
                .all(|entry| !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".kei-metadata-")),
            "the refused rewrite must clean its temporary file"
        );
    }

    /// #1352: a JPEG whose EXIF stores `SceneType` as a SHORT, which
    /// little_exif rejects. Pre-seeded state: none; the destination starts
    /// empty. kei downloads it and writes its rating in the same run,
    /// keeping the camera's capture date and adding no location or caption,
    /// which it could never remove from that EXIF. The next run is quiet. A
    /// later rating change is written; removing the caption in iCloud then
    /// needs no write, and the photo still gets later changes.
    #[tokio::test]
    async fn exif_little_exif_rejects_gets_metadata_without_location_or_caption() {
        fn embed(config: &mut CoreConfig) {
            config.metadata = Some(Settings {
                embed: MetadataFlags::CAPTURE_DATE
                    | MetadataFlags::LOCATION
                    | MetadataFlags::RATING
                    | MetadataFlags::DESCRIPTION,
                sidecar: MetadataFlags::empty(),
                repair: CaptureTimestampRepair::Preserve,
                temp_suffix: ".kei-part".into(),
            });
        }
        let captioned = |on: bool| {
            with_fields(
                located("A1", "M1"),
                json!({
                    "isFavorite": {"value": i64::from(on)},
                    "captionEnc": {"value": "Beach day", "type": "STRING"}
                }),
            )
        };
        let rating = |h: &Harness| {
            let mut embedded = xmp_toolkit::XmpFile::new().unwrap();
            embedded
                .open_file(
                    h.photos().join("2023/IMG_0001.JPG"),
                    xmp_toolkit::OpenFileOptions::default().for_read(),
                )
                .unwrap();
            let xmp = embedded.xmp().unwrap();
            assert!(
                xmp.property(xmp_toolkit::xmp_ns::EXIF, "GPSLatitude")
                    .is_none(),
                "no location kei could not remove later"
            );
            assert!(
                xmp.localized_text(xmp_toolkit::xmp_ns::DC, "description", None, "x-default")
                    .is_none(),
                "no caption kei could not remove later"
            );
            xmp.property(xmp_toolkit::xmp_ns::XMP, "Rating")
                .map(|value| value.value)
        };
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(embed);
        let original = crate::test_helpers::jpeg_with_short_scene_type();
        let m1 = h.master("M1", "IMG_0001.JPG", &original).await;
        h.push(m1);
        h.push(captioned(true));
        let relative = "2023/IMG_0001.JPG";

        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(first.zones[0].drain.downloaded, 1);
        let m = first.zones[0].metadata;
        assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{first:?}");
        let written = h.file(relative).unwrap();
        assert_ne!(written, original);
        assert_eq!(
            recorded(&h, relative).await,
            (Some(sha256_hex(&written)), FileState::Done)
        );
        assert_eq!(rating(&h).as_deref(), Some("5"));
        let probe = crate::download::metadata::probe_exif(&h.photos().join(relative)).unwrap();
        assert_eq!(
            probe.datetime_original.as_deref(),
            Some("2019-05-04T03:02:01"),
            "the camera's capture date stays"
        );

        let before = snapshot(&h.photos());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(snapshot(&h.photos()), before);

        h.push(captioned(false));
        let rerated = h.run().await;
        let m = rerated.zones[0].metadata;
        assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{rerated:?}");
        let rerated_bytes = h.file(relative).unwrap();
        assert_ne!(rerated_bytes, written);
        assert_eq!(rating(&h), None);
        assert_eq!(
            recorded(&h, relative).await,
            (Some(sha256_hex(&rerated_bytes)), FileState::Done)
        );

        // kei never added the caption, so removing it changes nothing.
        let uncaptioned = |on: bool| {
            with_fields(
                captioned(on),
                json!({"captionEnc": {"value": null}, "extendedDescEnc": {"value": null}}),
            )
        };
        h.push(uncaptioned(false));
        let removed = h.run().await;
        let m = removed.zones[0].metadata;
        assert_eq!(
            (m.written, m.unchanged, m.failed, m.refused),
            (0, 1, 0, 0),
            "{removed:?}"
        );
        assert_eq!(h.file(relative).unwrap(), rerated_bytes);

        // Later changes still reach the photo.
        h.push(uncaptioned(true));
        let favorited = h.run().await;
        let m = favorited.zones[0].metadata;
        assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{favorited:?}");
        assert_eq!(rating(&h).as_deref(), Some("5"));

        let before = snapshot(&h.photos());
        let settled = h.run().await;
        assert_eq!(settled.zones[0].metadata, Default::default(), "{settled:?}");
        assert_eq!(snapshot(&h.photos()), before);
    }

    /// #1352: when the location is all kei would write into a photo whose
    /// EXIF little_exif rejects, the photo is left exactly as downloaded,
    /// not rewritten with nothing new, and the next run is quiet.
    #[tokio::test]
    async fn exif_little_exif_rejects_with_only_a_location_is_left_as_downloaded() {
        fn embed(config: &mut CoreConfig) {
            config.metadata = Some(Settings {
                embed: MetadataFlags::LOCATION,
                sidecar: MetadataFlags::empty(),
                repair: CaptureTimestampRepair::Preserve,
                temp_suffix: ".kei-part".into(),
            });
        }
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(embed);
        let original = crate::test_helpers::jpeg_with_short_scene_type();
        let m1 = h.master("M1", "IMG_0001.JPG", &original).await;
        h.push(m1);
        h.push(located("A1", "M1"));
        let relative = "2023/IMG_0001.JPG";

        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(first.zones[0].drain.downloaded, 1);
        let m = first.zones[0].metadata;
        assert_eq!(
            (m.written, m.unchanged, m.failed, m.refused),
            (0, 1, 0, 0),
            "{first:?}"
        );
        assert_eq!(h.file(relative).unwrap(), original);
        assert_eq!(
            recorded(&h, relative).await,
            (Some(sha256_hex(&original)), FileState::Done)
        );

        let before = snapshot(&h.photos());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(snapshot(&h.photos()), before);
    }

    /// #1352: a HEIC whose EXIF stores `SceneType` as a SHORT, which
    /// little_exif rejects, with `--repair-capture-timestamps` on. Pre-seeded
    /// state: none; the destination starts empty. kei cannot check a capture
    /// time it writes into that EXIF, so it leaves the camera's capture time
    /// as it is and still writes the rating, in the same run as the
    /// download. The next run is quiet, and a later rating change is written.
    #[tokio::test]
    async fn heic_exif_little_exif_rejects_skips_capture_repair_and_writes_the_rest() {
        fn repair(config: &mut CoreConfig) {
            config.metadata = Some(Settings {
                embed: MetadataFlags::RATING | MetadataFlags::CAPTURE_DATE,
                sidecar: MetadataFlags::empty(),
                repair: CaptureTimestampRepair::ReplaceWithCaptureLocal,
                temp_suffix: ".kei-part".into(),
            });
        }
        let in_sydney = |on: bool| {
            with_fields(
                favorite("A1", "M1", on),
                json!({"timeZoneOffset": {"value": 39_600}}),
            )
        };
        let camera_capture = b"2019:05:04 03:02:01\0+03:00\0".as_slice();
        let keeps_camera_capture = |bytes: &[u8]| {
            bytes
                .windows(camera_capture.len())
                .any(|window| window == camera_capture)
        };
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(repair);
        let original = push_short_scene_type_heic(&h).await;
        h.push(in_sydney(true));
        let relative = "2023/IMG_0001.HEIC";

        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(first.zones[0].drain.downloaded, 1);
        let m = first.zones[0].metadata;
        assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{first:?}");
        let written = h.file(relative).unwrap();
        assert_ne!(written, original);
        assert!(
            keeps_camera_capture(&written),
            "the camera's capture time stays as it was"
        );
        assert_eq!(
            recorded(&h, relative).await,
            (Some(sha256_hex(&written)), FileState::Done)
        );
        let meta = heic_xmp(&h);
        assert_eq!(
            meta.property(xmp_toolkit::xmp_ns::XMP, "Rating")
                .map(|value| value.value)
                .as_deref(),
            Some("5")
        );
        assert!(
            meta.property(xmp_toolkit::xmp_ns::EXIF, "DateTimeOriginal")
                .is_none(),
            "no second capture time beside the camera's"
        );

        let before = snapshot(&h.photos());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(snapshot(&h.photos()), before);

        h.push(in_sydney(false));
        let rerated = h.run().await;
        let m = rerated.zones[0].metadata;
        assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{rerated:?}");
        let rerated_bytes = h.file(relative).unwrap();
        assert_ne!(rerated_bytes, written);
        assert!(keeps_camera_capture(&rerated_bytes));
        assert_eq!(
            recorded(&h, relative).await,
            (Some(sha256_hex(&rerated_bytes)), FileState::Done)
        );

        let before = snapshot(&h.photos());
        let settled = h.run().await;
        assert_eq!(settled.zones[0].metadata, Default::default(), "{settled:?}");
        assert_eq!(snapshot(&h.photos()), before);
    }

    /// #1352: a HEIC whose EXIF little_exif rejects, with a location in
    /// iCloud and `location` embedded. Pre-seeded state: none. kei cannot
    /// tell whether the photo already has a location, so it adds none and
    /// still writes the rating. The next run is quiet.
    #[tokio::test]
    async fn heic_exif_little_exif_rejects_adds_no_location_and_writes_the_rest() {
        fn embed(config: &mut CoreConfig) {
            config.metadata = Some(Settings {
                embed: MetadataFlags::RATING | MetadataFlags::LOCATION,
                sidecar: MetadataFlags::empty(),
                repair: CaptureTimestampRepair::Preserve,
                temp_suffix: ".kei-part".into(),
            });
        }
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(embed);
        let original = push_short_scene_type_heic(&h).await;
        h.push(located("A1", "M1"));
        let relative = "2023/IMG_0001.HEIC";

        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        let m = first.zones[0].metadata;
        assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{first:?}");
        let written = h.file(relative).unwrap();
        assert_ne!(written, original);
        let meta = heic_xmp(&h);
        assert_eq!(
            meta.property(xmp_toolkit::xmp_ns::XMP, "Rating")
                .map(|value| value.value)
                .as_deref(),
            Some("5")
        );
        assert!(
            meta.property(xmp_toolkit::xmp_ns::EXIF, "GPSLatitude")
                .is_none(),
            "no location beside one kei cannot read"
        );

        let before = snapshot(&h.photos());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(snapshot(&h.photos()), before);
    }

    /// #1352: when the capture time is all kei would fix in a HEIC whose
    /// EXIF little_exif rejects, the photo is left exactly as downloaded,
    /// not rewritten with nothing new, and the next run is quiet.
    #[tokio::test]
    async fn heic_exif_little_exif_rejects_with_only_capture_repair_is_left_as_downloaded() {
        fn repair(config: &mut CoreConfig) {
            config.metadata = Some(Settings {
                embed: MetadataFlags::CAPTURE_DATE,
                sidecar: MetadataFlags::empty(),
                repair: CaptureTimestampRepair::ReplaceWithCaptureLocal,
                temp_suffix: ".kei-part".into(),
            });
        }
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(repair);
        let original = push_short_scene_type_heic(&h).await;
        h.push(with_fields(
            asset("A1", "M1"),
            json!({"timeZoneOffset": {"value": 39_600}}),
        ));
        let relative = "2023/IMG_0001.HEIC";

        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(first.zones[0].drain.downloaded, 1);
        let m = first.zones[0].metadata;
        assert_eq!(
            (m.written, m.unchanged, m.failed, m.refused),
            (0, 1, 0, 0),
            "{first:?}"
        );
        assert_eq!(h.file(relative).unwrap(), original);
        assert_eq!(
            recorded(&h, relative).await,
            (Some(sha256_hex(&original)), FileState::Done)
        );

        let before = snapshot(&h.photos());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(snapshot(&h.photos()), before);
    }

    /// The XMP packet in the saved `2023/IMG_0001.HEIC`, read with kei's
    /// own HEIF reader.
    fn heic_xmp(h: &Harness) -> xmp_toolkit::XmpMeta {
        let mut file = std::fs::File::open(h.photos().join("2023/IMG_0001.HEIC")).unwrap();
        let len = file.metadata().unwrap().len();
        let layout = crate::download::heif::FileLayout::read(&mut file, len).unwrap();
        String::from_utf8(layout.xmp(&mut file).unwrap().unwrap())
            .unwrap()
            .parse::<xmp_toolkit::XmpMeta>()
            .unwrap()
    }

    /// Serve `heif::heic_with_short_scene_type` as master `M1`,
    /// `IMG_0001.HEIC`, and return its bytes.
    async fn push_short_scene_type_heic(h: &Harness) -> Vec<u8> {
        let original = crate::download::heif::heic_with_short_scene_type();
        let mut m1 = h.master("M1", "IMG_0001.HEIC", &original).await;
        m1["fields"]["itemType"] = json!({"value": "public.heic"});
        m1["fields"]["resOriginalFileType"] = json!({"value": "public.heic"});
        h.push(m1);
        original
    }

    /// Taking `location` out of the sidecar list stops new GPS output and
    /// leaves the GPS kei already wrote, as dropping an embedded field
    /// does: the existing sidecar keeps its bytes, a new photo's sidecar has
    /// no GPS, and the next cycle is quiet.
    #[tokio::test]
    async fn dropping_location_from_sidecars_keeps_existing_gps_and_writes_no_new_gps() {
        fn with_location(config: &mut CoreConfig) {
            config.metadata = Some(Settings {
                embed: MetadataFlags::empty(),
                sidecar: MetadataFlags::LEGACY_SIDECAR,
                repair: CaptureTimestampRepair::Preserve,
                temp_suffix: ".kei-part".into(),
            });
        }
        fn without_location(config: &mut CoreConfig) {
            config.metadata = Some(Settings {
                embed: MetadataFlags::empty(),
                sidecar: MetadataFlags::LEGACY_SIDECAR.difference(MetadataFlags::LOCATION),
                repair: CaptureTimestampRepair::Preserve,
                temp_suffix: ".kei-part".into(),
            });
        }
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(with_location);
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(located("A1", "M1"));
        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(first.zones[0].metadata.written, 1, "{first:?}");
        let old = String::from_utf8(h.file("2023/IMG_0001.JPG.xmp").unwrap()).unwrap();
        assert!(old.contains("GPSLatitude"), "{old}");
        let before = snapshot(&h.photos());

        // The list changes and a new photo arrives.
        *h.tweak.lock().unwrap() = Some(without_location);
        let m2 = h.master("M2", "IMG_0002.JPG", &small_jpeg()).await;
        h.push(m2);
        h.push(located("A2", "M2"));
        let changed = h.run().await;
        assert!(changed.complete(), "{changed:?}");
        assert_eq!(changed.zones[0].metadata.written, 1, "{changed:?}");
        let after = snapshot(&h.photos());
        for kept in ["2023/IMG_0001.JPG", "2023/IMG_0001.JPG.xmp"] {
            assert_eq!(after[kept], before[kept], "{kept} keeps its bytes and time");
        }
        let new = String::from_utf8(h.file("2023/IMG_0002.JPG.xmp").unwrap()).unwrap();
        assert!(!new.contains("GPS"), "{new}");
        assert!(new.contains("Rating"), "{new}");
        assert_eq!(h.file("2023/IMG_0002.JPG").unwrap(), small_jpeg());

        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(snapshot(&h.photos()), after);
    }

    /// #1192: a settings fingerprint the previous release saved in the switch
    /// encoding stays the key its copy hashes were made from, so a copy due
    /// again is not rewritten. One for other settings re-checks every copy.
    #[tokio::test]
    async fn a_v1_settings_fingerprint_keeps_its_copies_quiet() {
        let (h, key) = (Harness::new().await, "metadata_config");
        *h.tweak.lock().unwrap() = Some(rating);
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        let state = h.state().await;
        // `rating` is switch bits 0 and 1, as the previous release saved it.
        state.set_kv(key, "4:3:Preserve").await.unwrap();
        assert_eq!(h.run().await.zones[0].metadata.written, 1);
        let written = h.file("2023/IMG_0001.JPG").unwrap();
        state.mark_all_metadata_dirty(false).await.unwrap();
        assert_eq!(h.run().await.zones[0].metadata.unchanged, 1);
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), written);
        assert_eq!(state.get_kv(key).await.unwrap().unwrap(), "4:3:Preserve");
        state.set_kv(key, "4:1:Preserve").await.unwrap();
        assert_eq!(h.run().await.zones[0].metadata.written, 1);
        assert!(
            state
                .get_kv(key)
                .await
                .unwrap()
                .unwrap()
                .contains(":embed=")
        );
        assert_eq!(h.run().await.zones[0].metadata, Default::default());
    }

    #[tokio::test]
    async fn a_locally_edited_copy_gets_no_metadata() {
        let h = Harness::new().await;
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        h.run().await;
        let edited = [small_jpeg(), b"edited".to_vec()].concat();
        std::fs::write(h.photos().join("2023/IMG_0001.JPG"), &edited).unwrap();

        *h.tweak.lock().unwrap() = Some(rating);
        let report = h.run().await;
        assert_eq!(report.zones[0].metadata.modified, 1, "{report:?}");
        assert_eq!(report.completeness.modified, 1);
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), edited);
    }

    /// #1308: a copy the metadata pass found changed gets its metadata
    /// once the file holds the bytes kei recorded again. kei cannot tell
    /// whether those bytes are the current version, so it saves the
    /// version again before writing the metadata.
    #[tokio::test]
    async fn a_locally_edited_copy_restored_to_its_recorded_bytes_gets_metadata() {
        let h = Harness::new().await;
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        h.run().await;
        let path = h.photos().join("2023/IMG_0001.JPG");
        let saved = std::fs::read(&path).unwrap();
        std::fs::write(&path, [small_jpeg(), b"edited".to_vec()].concat()).unwrap();
        *h.tweak.lock().unwrap() = Some(rating);
        let report = h.run().await;
        assert_eq!(report.zones[0].metadata.modified, 1, "{report:?}");

        std::fs::write(&path, &saved).unwrap();
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.completeness.modified, 0);
        assert_eq!(report.zones[0].drain.downloaded, 1);
        assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
        let (sha, state) = recorded(&h, "2023/IMG_0001.JPG").await;
        assert_eq!(state, FileState::Done);
        let written = h.file("2023/IMG_0001.JPG").unwrap();
        assert_ne!(written, saved);
        assert_eq!(sha, Some(sha256_hex(&written)));

        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
        assert_eq!(quiet.zones[0].metadata, Default::default());
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), written);
    }

    #[tokio::test]
    async fn contract_metadata_completes_after_restart_kei_bytes_published_before_a_simulated_crash_are_not_taken_for_an_edit()
     {
        let h = Harness::new().await;
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        h.run().await;
        // A metadata rewrite was published, then kei stopped before recording it.
        let published = [small_jpeg(), b"kei-written".to_vec()].concat();
        let state = h.state().await;
        let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
        state
            .set_pending(row.id, &sha256_hex(&published), Some("{}".into()))
            .await
            .unwrap();
        drop(state);
        std::fs::write(h.photos().join("2023/IMG_0001.JPG"), &published).unwrap();

        *h.tweak.lock().unwrap() = Some(rating);
        let report = h.run().await;
        assert_eq!(report.zones[0].metadata.modified, 0, "{report:?}");
        assert_eq!(report.completeness.modified, 0);
        let (sha, state) = recorded(&h, "2023/IMG_0001.JPG").await;
        assert_eq!(state, FileState::Done);
        assert_eq!(sha, Some(sha256_hex(&h.file("2023/IMG_0001.JPG").unwrap())));
        assert!(
            super::metadata_record(&h, "2023/IMG_0001.JPG").1.is_some(),
            "the interrupted metadata write was finished and recorded"
        );
        // The published bytes carry no rating, so the pass writes it into
        // them as kei's own copy rather than treating them as an edit.
        assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
        let saved = h.file("2023/IMG_0001.JPG").unwrap();
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default());
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), saved);
    }

    /// Where a run killed mid-rewrite of `2023/IMG_0001.JPG` left its
    /// temporary file, relative to the download folder.
    const KILLED_TEMP: &str = "2023/.kei-metadata-999-0.kei-part";

    /// One photo, downloaded with no metadata written.
    async fn downloaded_photo(h: &Harness) {
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
    }

    /// What a run killed after preparing an embedded rewrite of the photo
    /// left: the temporary file beside it holding `bytes`, and the receipts
    /// the row recorded for it, as `set_pending_embed` writes them.
    async fn killed_after_preparing(h: &Harness, bytes: &[u8]) -> PathBuf {
        let temp = h.photos().join(KILLED_TEMP);
        std::fs::write(&temp, bytes).unwrap();
        let identity = crate::fs_util::file_identity(&std::fs::File::open(&temp).unwrap()).unwrap();
        let receipt = json!({
            "path": KILLED_TEMP,
            "written": {"size": bytes.len(), "sha256": sha256_hex(bytes), "identity": identity},
        });
        let state = h.state().await;
        let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
        state
            .set_pending_embed(row.id, &sha256_hex(bytes), "{}".into(), receipt.to_string())
            .await
            .unwrap();
        temp
    }

    fn prepared() -> Vec<u8> {
        [small_jpeg(), b"prepared by a killed run".to_vec()].concat()
    }

    async fn temp_receipt(h: &Harness) -> Option<String> {
        super::row_at(h, "2023/IMG_0001.JPG").await.meta_temp
    }

    /// The temporary metadata files `kei status --leftovers` lists (#1296),
    /// as `(path, size)`.
    async fn listed_temps(h: &Harness) -> Vec<(String, u64)> {
        let state = h.state().await;
        upgrade::leftovers_on_disk(&state, Some(&h.photos()))
            .await
            .unwrap()
            .into_iter()
            .filter(|leftover| leftover.temporary)
            .map(|leftover| (leftover.path, leftover.size))
            .collect()
    }

    /// The rating is embedded and recorded as kei's bytes, with no receipt
    /// left, and a repeat cycle changes nothing on disk.
    async fn assert_written_then_quiet(h: &Harness, report: &CycleReport) {
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
        assert_eq!(report.zones[0].metadata.modified, 0, "{report:?}");
        let written = h.file("2023/IMG_0001.JPG").unwrap();
        assert_ne!(written, small_jpeg(), "the rating was embedded");
        let row = super::row_at(h, "2023/IMG_0001.JPG").await;
        assert_eq!(row.sha256, Some(sha256_hex(&written)));
        assert_eq!((row.pending_sha, row.meta_temp), (None, None));
        let before = snapshot(&h.photos());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(snapshot(&h.photos()), before);
        assert_eq!(temp_receipt(h).await, None);
    }

    /// #1048: a run killed between preparing an embedded rewrite and
    /// publishing it left a full-size copy beside the photo. The next sync
    /// proves it is the file kei recorded, removes it, then writes the
    /// metadata once.
    #[tokio::test]
    async fn contract_temp_file_delete_requires_durable_ownership_a_recorded_temporary_file_is_removed()
     {
        let h = Harness::new().await;
        downloaded_photo(&h).await;
        let temp = killed_after_preparing(&h, &prepared()).await;

        *h.tweak.lock().unwrap() = Some(rating);
        let report = h.run().await;
        assert!(!temp.exists(), "the recorded temporary file is removed");
        assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
        assert_written_then_quiet(&h, &report).await;
    }

    /// #1048: whatever else is at the recorded path is kept as it is: another
    /// file with the bytes kei wrote, or kei's file with other bytes. The
    /// receipt is forgotten, `kei status` lists the file (#1296), and the
    /// metadata is still written.
    #[tokio::test]
    async fn contract_temp_file_delete_requires_durable_ownership_another_file_at_the_recorded_path_is_kept()
     {
        fn another_file(temp: &Path) {
            let other = temp.with_file_name("other");
            std::fs::write(&other, prepared()).unwrap();
            std::fs::rename(&other, temp).unwrap();
        }
        fn changed_bytes(temp: &Path) {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new().append(true).open(temp).unwrap();
            file.write_all(b" and edited").unwrap();
        }
        for change in [another_file as fn(&Path), changed_bytes] {
            let h = Harness::new().await;
            downloaded_photo(&h).await;
            let temp = killed_after_preparing(&h, &prepared()).await;
            change(&temp);
            let kept = std::fs::read(&temp).unwrap();

            *h.tweak.lock().unwrap() = Some(rating);
            let report = h.run().await;
            assert_eq!(
                std::fs::read(&temp).unwrap(),
                kept,
                "the file is left alone"
            );
            assert_eq!(
                sorted_files(&h.photos()),
                ["2023/.kei-metadata-999-0.kei-part", "2023/IMG_0001.JPG"]
            );
            assert_written_then_quiet(&h, &report).await;
            assert_eq!(std::fs::read(&temp).unwrap(), kept);
            let size = u64::try_from(kept.len()).unwrap();
            assert_eq!(
                listed_temps(&h).await,
                [(KILLED_TEMP.to_owned(), size)],
                "#1296: status lists the kept file"
            );
        }
    }

    /// #1048: a recorded temporary file that is already gone is forgotten.
    #[tokio::test]
    async fn contract_temp_file_delete_requires_durable_ownership_a_missing_temporary_file_is_forgotten()
     {
        let h = Harness::new().await;
        downloaded_photo(&h).await;
        let temp = killed_after_preparing(&h, &prepared()).await;
        std::fs::remove_file(&temp).unwrap();

        *h.tweak.lock().unwrap() = Some(rating);
        let report = h.run().await;
        assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
        assert_written_then_quiet(&h, &report).await;
        assert_eq!(listed_temps(&h).await, [], "nothing to list");
    }

    /// #1048: the receipt survives restarts that do not visit the copy, and
    /// the first visit after them removes the file.
    #[tokio::test]
    async fn contract_temp_file_delete_requires_durable_ownership_survives_a_restart_without_metadata()
     {
        let h = Harness::new().await;
        downloaded_photo(&h).await;
        let temp = killed_after_preparing(&h, &prepared()).await;

        // Metadata is off for this run, so nothing visits the copy.
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(std::fs::read(&temp).unwrap(), prepared());
        assert!(temp_receipt(&h).await.is_some(), "the receipt is kept");

        *h.tweak.lock().unwrap() = Some(rating);
        let report = h.run().await;
        assert!(!temp.exists(), "the recorded temporary file is removed");
        assert_written_then_quiet(&h, &report).await;
    }

    /// #1048: kei records the temporary file before creating it but its bytes
    /// only once they are written. A file it stopped while writing cannot be
    /// proven to be kei's, so it is kept, and `kei status` lists it (#1296).
    #[tokio::test]
    async fn contract_temp_file_delete_requires_durable_ownership_a_file_kei_stopped_writing_is_kept()
     {
        let h = Harness::new().await;
        downloaded_photo(&h).await;
        let temp = h.photos().join(KILLED_TEMP);
        std::fs::write(&temp, prepared()).unwrap();
        let state = h.state().await;
        let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
        state
            .set_meta_temp(row.id, Some(json!({"path": KILLED_TEMP}).to_string()))
            .await
            .unwrap();
        drop(state);

        *h.tweak.lock().unwrap() = Some(rating);
        let report = h.run().await;
        assert_eq!(std::fs::read(&temp).unwrap(), prepared(), "kept");
        assert_written_then_quiet(&h, &report).await;

        // #1296: `kei status` keeps reporting the file after the receipt
        // is forgotten, until it is deleted or the list is dismissed.
        let size = u64::try_from(prepared().len()).unwrap();
        assert_eq!(listed_temps(&h).await, [(KILLED_TEMP.to_owned(), size)]);
        h.run().await;
        assert_eq!(listed_temps(&h).await, [(KILLED_TEMP.to_owned(), size)]);
        assert_eq!(std::fs::read(&temp).unwrap(), prepared(), "still kept");
        std::fs::remove_file(&temp).unwrap();
        assert_eq!(listed_temps(&h).await, []);
    }

    /// #1048 review: a receipt that cannot be settled stays, and no new
    /// rewrite replaces it: the sidecar is still written and the embedded
    /// write waits. Once the receipt can be settled, the write happens.
    #[cfg(unix)]
    #[tokio::test]
    async fn contract_temp_file_delete_requires_durable_ownership_an_unsettled_receipt_waits_and_keeps_the_sidecar()
     {
        let h = Harness::new().await;
        downloaded_photo(&h).await;
        let temp = killed_after_preparing(&h, &prepared()).await;
        // A socket cannot be opened, so the recorded path cannot be checked.
        use std::os::unix::fs::FileTypeExt as _;
        std::fs::remove_file(&temp).unwrap();
        let socket = crate::test_helpers::bind_unix_socket(&temp);
        let receipt = temp_receipt(&h).await;

        *h.tweak.lock().unwrap() = Some(rating_and_sidecar);
        let report = h.run().await;
        assert_eq!(report.zones[0].metadata.deferred, 1, "{report:?}");
        assert_eq!(report.zones[0].metadata.failed, 0, "{report:?}");
        assert_eq!(report.zones[0].metadata.written, 0, "{report:?}");
        assert_eq!(
            super::runner::cycle_status(&report, false),
            "success",
            "a write that waits is not a failure"
        );
        assert_eq!(
            h.file("2023/IMG_0001.JPG").unwrap(),
            small_jpeg(),
            "not embedded"
        );
        assert!(
            h.file("2023/IMG_0001.JPG.xmp").is_some(),
            "the sidecar is written"
        );
        assert!(
            std::fs::symlink_metadata(&temp)
                .unwrap()
                .file_type()
                .is_socket()
        );
        assert_eq!(temp_receipt(&h).await, receipt, "the receipt is kept");

        drop(socket);
        std::fs::remove_file(&temp).unwrap();
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
        assert_ne!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
        assert_eq!(temp_receipt(&h).await, None);
        assert_eq!(
            sorted_files(&h.photos()),
            ["2023/IMG_0001.JPG", "2023/IMG_0001.JPG.xmp"]
        );
    }

    /// A file an interrupted replacement left beside the copy, that kei
    /// cannot identify, blocks the embedded rewrite: kei prepares nothing,
    /// still writes the sidecar, and writes into the file once it is gone.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_embedded_write_waits_while_an_unidentified_file_blocks_replacing_the_copy() {
        use sha2::Digest as _;
        let h = Harness::new().await;
        downloaded_photo(&h).await;
        let copy = h.photos().join("2023/IMG_0001.JPG");
        let name = copy.file_name().unwrap().as_encoded_bytes();
        let left =
            copy.with_file_name(format!(".kei-moved-aside-{:x}", sha2::Sha256::digest(name)));
        std::fs::write(&left, b"bytes no row recorded").unwrap();

        *h.tweak.lock().unwrap() = Some(rating_and_sidecar);
        let report = h.run().await;
        assert_eq!(report.zones[0].metadata.deferred, 1, "{report:?}");
        assert_eq!(report.zones[0].metadata.failed, 0, "{report:?}");
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
        assert!(h.file("2023/IMG_0001.JPG.xmp").is_some(), "sidecar written");
        assert_eq!(temp_receipt(&h).await, None, "nothing prepared");
        assert_eq!(std::fs::read(&left).unwrap(), b"bytes no row recorded");

        std::fs::remove_file(&left).unwrap();
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
        assert_ne!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
    }

    /// A file an interrupted replacement left beside a sidecar, that kei
    /// cannot identify, keeps the sidecar's update due without failing it.
    /// Once the file is gone, the next cycle writes the sidecar.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_sidecar_update_waits_while_an_unidentified_file_blocks_replacing_it() {
        use sha2::Digest as _;
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(sidecar);
        downloaded_photo(&h).await;
        let before = h.file("2023/IMG_0001.JPG.xmp").expect("sidecar written");
        let path = h.photos().join("2023/IMG_0001.JPG.xmp");
        let name = path.file_name().unwrap().as_encoded_bytes();
        let left =
            path.with_file_name(format!(".kei-moved-aside-{:x}", sha2::Sha256::digest(name)));
        std::fs::write(&left, b"bytes no row recorded").unwrap();

        h.push(favorite("A1", "M1", false));
        for _ in 0..2 {
            let report = h.run().await;
            assert_eq!(report.zones[0].metadata.deferred, 1, "{report:?}");
            assert_eq!(report.zones[0].metadata.failed, 0, "{report:?}");
            assert_eq!(h.file("2023/IMG_0001.JPG.xmp").unwrap(), before);
            assert_eq!(std::fs::read(&left).unwrap(), b"bytes no row recorded");
        }

        std::fs::remove_file(&left).unwrap();
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
        assert_ne!(h.file("2023/IMG_0001.JPG.xmp").unwrap(), before);
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
    }

    /// #1048: a new iCloud version replacing the copy settles the receipt
    /// too, where the copy's interrupted replacements are settled, without
    /// the metadata pass.
    #[tokio::test]
    async fn contract_temp_file_delete_requires_durable_ownership_a_new_version_removes_the_recorded_file()
     {
        let h = Harness::new().await;
        downloaded_photo(&h).await;
        let temp = killed_after_preparing(&h, &prepared()).await;
        super::new_version_of_the_first_photo(&h).await;

        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.zones[0].drain.downloaded, 1, "{report:?}");
        assert!(!temp.exists(), "the recorded temporary file is removed");
        assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
        assert_eq!(temp_receipt(&h).await, None);
        let before = snapshot(&h.photos());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(snapshot(&h.photos()), before);
    }

    fn rating_and_sidecar(config: &mut CoreConfig) {
        config.metadata = Some(Settings {
            embed: MetadataFlags::RATING | MetadataFlags::CAPTURE_DATE,
            sidecar: MetadataFlags::LEGACY_SIDECAR,
            repair: CaptureTimestampRepair::Preserve,
            temp_suffix: ".kei-part".into(),
        });
    }

    async fn held(h: &Harness) -> state::HeldCopies {
        h.state().await.held_copies().await.unwrap()
    }

    /// #1048: kei does not embed metadata into a file sync found in place;
    /// its sidecar is still written. After `kei import-existing` the next
    /// sync embeds it.
    #[tokio::test]
    async fn contract_adopted_copy_replace_requires_explicit_import_embedded_metadata_waits_for_import_existing()
     {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(rating_and_sidecar);
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        write_files(&h, &[("2023/IMG_0001.JPG", small_jpeg())]);

        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.zones[0].drain.adopted, 1);
        assert_eq!(report.zones[0].metadata.held, 1, "{report:?}");
        assert_eq!(report.zones[0].metadata.failed, 0, "{report:?}");
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
        assert_eq!(
            sorted_files(&h.photos()),
            ["2023/IMG_0001.JPG", "2023/IMG_0001.JPG.xmp"],
            "the sidecar is written and no prepared copy is left"
        );
        assert_eq!(
            recorded(&h, "2023/IMG_0001.JPG").await,
            (Some(sha256_hex(&small_jpeg())), FileState::Done)
        );
        assert_eq!(held(&h).await.not_written_by_kei, 1);
        let before = snapshot(&h.photos());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(snapshot(&h.photos()), before);
        assert_eq!(held(&h).await.not_written_by_kei, 1);

        let (_, granted) = import_existing(&h).await;
        assert_eq!(
            granted,
            state::Granted {
                copies: 1,
                released: 1
            }
        );
        let report = h.run().await;
        assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
        let written = h.file("2023/IMG_0001.JPG").unwrap();
        assert_ne!(written, small_jpeg());
        assert_eq!(
            recorded(&h, "2023/IMG_0001.JPG").await,
            (Some(sha256_hex(&written)), FileState::Done)
        );
        assert_eq!(held(&h).await, state::HeldCopies::default());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
    }

    /// #1048: kei does not embed metadata into a read-only copy, even one it
    /// downloaded, until the copy is writable again.
    #[cfg(unix)]
    #[tokio::test]
    async fn contract_read_only_copy_is_never_replaced_embedded_metadata_waits_until_it_is_writable()
     {
        let h = Harness::new().await;
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        h.run().await;
        let path = h.photos().join("2023/IMG_0001.JPG");
        set_mode(&path, 0o444);

        *h.tweak.lock().unwrap() = Some(rating);
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.zones[0].metadata.held, 1, "{report:?}");
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
        assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
        assert_eq!(held(&h).await.read_only, 1);
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());

        set_mode(&path, 0o644);
        let report = h.run().await;
        assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
        assert_ne!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
        assert_eq!(held(&h).await, state::HeldCopies::default());
        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
    }

    /// #1048: a copy kept from an iCloud update leaves the backup
    /// incomplete with `needs_you`, and the recorded run follows. A copy
    /// whose embedded metadata was held stays complete: metadata never
    /// affects the backup. Neither is a failure. Handing the copy over and
    /// the next sync make the backup complete again.
    #[tokio::test]
    async fn a_copy_kept_from_a_newer_version_leaves_the_backup_incomplete_until_handed_over() {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(rating_and_sidecar);
        let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
        h.push(m1);
        h.push(favorite("A1", "M1", true));
        write_files(&h, &[("2023/IMG_0001.JPG", small_jpeg())]);

        // Sync adopts the file on its own and holds only its metadata rewrite.
        let report = h.run().await;
        assert_eq!(report.zones[0].drain.adopted, 1, "{report:?}");
        assert_eq!(report.zones[0].metadata.held, 1, "{report:?}");
        assert_eq!(held(&h).await.not_written_by_kei, 1);
        assert_eq!(report.completeness.needs_you, 0);
        assert!(report.backup().is_complete(), "{report:?}");
        assert_eq!(super::last_outcome(&h).await.as_deref(), Some("complete"));

        // iCloud publishes a newer version: the file is kept as it is.
        let mut newer = small_jpeg();
        newer[15] = 0x48;
        let m1 = h.master("M1", "IMG_0001.JPG", &newer).await;
        h.push(m1);
        let media = media_requests(&h).await;
        let report = h.run().await;
        assert_eq!(report.zones[0].drain.held, 1, "{report:?}");
        assert_eq!(
            super::backup_reasons(&report),
            [("needs_you", 1)],
            "{report:?}"
        );
        assert_eq!(report.backup().reasons_line(), "needs_you=1");
        assert_eq!(
            crate::sync_core::runner::cycle_status(&report, false),
            "success",
            "a held copy is not a failure"
        );
        assert_eq!(report.health_problem(), None);
        assert_eq!(media_requests(&h).await, media, "nothing was downloaded");
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
        assert_eq!(super::last_outcome(&h).await.as_deref(), Some("incomplete"));
        let state = h.state().await;
        assert_eq!(state.completeness().await.unwrap().needs_you, 1);
        assert_eq!(
            state
                .file_at("2023/IMG_0001.JPG")
                .await
                .unwrap()
                .unwrap()
                .state,
            FileState::Modified
        );
        drop(state);
        // A restart reads the same: the hold is durable.
        let again = h.run().await;
        assert_eq!(super::backup_reasons(&again), [("needs_you", 1)]);
        assert_eq!(again.zones[0].drain, drain::DrainStats::default());

        // `kei import-existing` hands the file to kei; the next sync
        // downloads the newer version and embeds its metadata.
        let (_, granted) = import_existing(&h).await;
        assert_eq!(
            granted,
            state::Granted {
                copies: 1,
                released: 1
            }
        );
        let report = h.run().await;
        assert_eq!(report.zones[0].drain.downloaded, 1, "{report:?}");
        assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
        assert!(report.backup().is_complete(), "{report:?}");
        assert_eq!(super::last_outcome(&h).await.as_deref(), Some("complete"));
        assert_eq!(held(&h).await, state::HeldCopies::default());
        let written = h.file("2023/IMG_0001.JPG").unwrap();
        assert_ne!(written, small_jpeg());
        assert_eq!(
            recorded(&h, "2023/IMG_0001.JPG").await,
            (Some(sha256_hex(&written)), FileState::Done)
        );

        let media = media_requests(&h).await;
        let quiet = h.run().await;
        assert!(quiet.backup().is_complete(), "{quiet:?}");
        assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
        assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
        assert_eq!(media_requests(&h).await, media);
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), written);
        assert_eq!(super::last_outcome(&h).await.as_deref(), Some("complete"));
    }
}

#[tokio::test]
async fn contract_temp_file_delete_requires_durable_ownership_a_replacement_published_before_a_crash_settles_its_displaced_copy()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v2")).await;
    h.push(m1);
    // The new version landed, then kei stopped before recording it.
    let state = h.state().await;
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    state
        .set_pending(row.id, &sha256_hex(&jpeg("one v2")), None)
        .await
        .unwrap();
    drop(state);
    let copy = h.photos().join("2023/IMG_0001.JPG");
    std::fs::write(&copy, jpeg("one v2")).unwrap();
    // The exchange left the displaced old copy at a staging path for this
    // destination: the `.part` path on Linux and macOS, a `.repair-backup`
    // beside it on Windows. Another staging file holds other bytes.
    let staging =
        crate::download::core_io::staging_path_for_tests(&copy, &row.checksum, ".kei-part");
    let mut backup = staging.clone().into_os_string();
    backup.push(".repair-backup");
    let backup = PathBuf::from(backup);
    let other = crate::download::core_io::staging_path_for_tests(&copy, "AAAA", ".kei-part");
    std::fs::write(&staging, jpeg("one")).unwrap();
    std::fs::write(&backup, jpeg("one")).unwrap();
    std::fs::write(&other, jpeg("partial download")).unwrap();

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.completeness.modified, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    // The displaced copies held the bytes the row recorded, so they go;
    // the staging file with other bytes stays.
    assert!(!staging.exists(), "the displaced copy is removed");
    assert!(!backup.exists(), "the displaced backup is removed");
    assert_eq!(std::fs::read(&other).unwrap(), jpeg("partial download"));
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one v2"))));
    assert_quiet(&h, 0).await;
    assert_eq!(std::fs::read(&other).unwrap(), jpeg("partial download"));
}

#[tokio::test]
#[tracing_test::traced_test]
async fn long_steps_report_progress_with_what_is_saved_and_what_remains() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    // A quiet second cycle lists one page and owes nothing, so it adds none
    // of these lines.
    h.run().await;
    logs_assert(|lines: &[&str]| {
        let once = |needle: &str, fields: &[&str]| {
            let found: Vec<&&str> = lines.iter().filter(|line| line.contains(needle)).collect();
            match found.as_slice() {
                [line] if fields.iter().all(|field| line.contains(field)) => Ok(()),
                _ => Err(format!(
                    "expected one {needle:?} line with {fields:?}: {found:?}"
                )),
            }
        };
        once("Listing the whole library", &[])?;
        once("Listing library: progress saved", &["pages=1"])?;
        once("Saving owed copies", &["owed=2"])?;
        once("Saved copies", &["downloaded=2", "remaining=0"])
    });
}

/// An owned previous-engine database recording copies as downloaded:
/// `(library, photo identity, absolute path, bytes, iCloud checksum)`. A
/// photo's second copy is recorded as an extra path, as album copies were.
fn legacy_copies(
    path: &Path,
    owner: &crate::state::db::account::AccountOwner,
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
    let owner = account("upgrade@example.invalid");
    let legacy = h.root.path().join("state.db");
    legacy_copies(&legacy, &owner, copies);
    upgrade::prepare(
        &legacy,
        &h.root.path().join("state.sync.db"),
        &owner,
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

/// #1146: a release before beta.4 named a colliding Shared Library photo
/// with its asset ID and recorded it under the personal library's zone.
#[tokio::test]
async fn an_upgrade_takes_over_a_copy_recorded_under_another_zone_in_the_same_folder() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    let personal = h.master("M1", "IMG_9999.JPG", &jpeg("personal")).await;
    let personal_checksum = checksum_of(&personal);
    h.push(personal);
    h.push(asset("A1", "M1"));
    let shared = h.master("MS1", "IMG_9999.JPG", &jpeg("shared")).await;
    let shared_checksum = checksum_of(&shared);
    h.push_to(SHARED, shared);
    let id = "S1-UUID";
    h.push_to(SHARED, asset(id, "MS1"));
    let old_name = format!("2023/IMG_9999-{id}.JPG");
    write_files(
        &h,
        &[
            ("2023/IMG_9999.JPG", jpeg("personal")),
            (&old_name, jpeg("shared")),
        ],
    );
    let photos = h.photos();
    let import = upgrade_from(
        &h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_9999.JPG"),
                jpeg("personal"),
                personal_checksum,
            ),
            (
                "PrimarySync",
                id,
                photos.join(&old_name),
                jpeg("shared"),
                shared_checksum,
            ),
        ],
    )
    .await;
    assert_eq!(import.imported, 2);
    let before = snapshot(&photos);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 2);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);

    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&photos), before);
}

/// The name a release before beta.4 gave A2's copy under
/// `name-size-dedup-with-suffix`: a content hash after the stem.
const HASH_NAME: &str = "2023/IMG_9999-9a3eb5f5a4bccb8a.JPG";

/// #1307: two photos named `IMG_9999.JPG`. A1's copy has the plain name;
/// A2's has [`HASH_NAME`]. The old state also recorded A2 under its size
/// name, which sorts before [`HASH_NAME`]. `size_name_file` is what is at
/// the size name now, if anything. Returns the size name.
async fn upgrade_with_a_second_record(
    h: &Harness,
    size_name_file: Option<Vec<u8>>,
    a2_deleted: bool,
) -> String {
    let plain = h.master("M1", "IMG_9999.JPG", &jpeg("plain")).await;
    let plain_checksum = checksum_of(&plain);
    h.push(plain);
    h.push(asset("A1", "M1"));
    let bytes = jpeg("hash-suffixed copy");
    let other = h.master("M2", "IMG_9999.JPG", &bytes).await;
    let other_checksum = checksum_of(&other);
    h.push(other);
    let a2 = asset("A2", "M2");
    h.push(if a2_deleted { deleted(a2) } else { a2 });
    let size_name = format!("2023/IMG_9999-{}.JPG", bytes.len());
    assert!(size_name.as_str() < HASH_NAME, "the size name sorts first");
    write_files(
        h,
        &[
            ("2023/IMG_9999.JPG", jpeg("plain")),
            (HASH_NAME, bytes.clone()),
        ],
    );
    if let Some(found) = size_name_file {
        write_files(h, &[(&size_name, found)]);
    }
    let photos = h.photos();
    let import = upgrade_from(
        h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_9999.JPG"),
                jpeg("plain"),
                plain_checksum,
            ),
            (
                "PrimarySync",
                "A2",
                photos.join(HASH_NAME),
                bytes.clone(),
                other_checksum.clone(),
            ),
            // An extra path, as `asset_metadata_paths` held it.
            (
                "PrimarySync",
                "A2",
                photos.join(&size_name),
                bytes,
                other_checksum,
            ),
        ],
    )
    .await;
    assert_eq!(import.imported, 3);
    size_name
}

/// Run a cycle that must download nothing and leave every file as it was.
async fn run_changes_nothing(h: &Harness) -> CycleReport {
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(
        snapshot(&h.photos()),
        before,
        "no file was added or changed"
    );
    report
}

/// A copy taken over at `path`, as [`only_row`] gives it.
fn taken_over(path: &str, wanted: bool) -> (String, String, state::FileState, bool) {
    (path.into(), String::new(), state::FileState::Done, wanted)
}

async fn leftover_paths(state: &State) -> Vec<String> {
    state
        .list_leftovers()
        .await
        .unwrap()
        .into_iter()
        .map(|leftover| leftover.path)
        .collect()
}

/// #1307: the old state recorded a photo under two names in its folder and
/// the file under the first name is gone. The copy under the other name is
/// taken over, nothing is downloaded, and nothing is left over.
#[tokio::test]
async fn an_upgrade_takes_over_a_copy_when_another_name_recorded_for_it_is_gone() {
    let h = Harness::new().await;
    let size_name = upgrade_with_a_second_record(&h, None, false).await;

    let first = run_changes_nothing(&h).await;
    assert_eq!(first.completeness.done, 2);
    assert_eq!(only_row(&h, "A2").await, taken_over(HASH_NAME, true));
    let state = h.state().await;
    let waiting: Vec<_> = state
        .list_imported()
        .await
        .unwrap()
        .into_iter()
        .map(|copy| copy.path)
        .collect();
    assert_eq!(waiting, [size_name], "only the record without a file");
    let finished = upgrade::finish(&state, &h.photos()).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);

    run_changes_nothing(&h).await;
    assert_eq!(only_row(&h, "A2").await, taken_over(HASH_NAME, true));
}

/// #1307: the file under the first recorded name changed size since, so it
/// is not the photo's copy. The copy under the other name is taken over,
/// and the changed file stays as it is, listed as a leftover.
#[tokio::test]
async fn an_upgrade_takes_over_a_copy_when_another_name_recorded_for_it_changed_size() {
    let h = Harness::new().await;
    let size_name = upgrade_with_a_second_record(&h, Some(jpeg("rewritten, longer")), false).await;

    run_changes_nothing(&h).await;
    assert_eq!(only_row(&h, "A2").await, taken_over(HASH_NAME, true));
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos()).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 1);
    assert_eq!(leftover_paths(&state).await, [size_name]);
    drop(state);

    run_changes_nothing(&h).await;
}

/// #1307 with #1166: a photo deleted in iCloud keeps its copy under the
/// other recorded name, not wanted, instead of leaving it over.
#[tokio::test]
async fn an_upgrade_keeps_a_deleted_photos_copy_when_another_name_recorded_for_it_is_gone() {
    let h = Harness::new().await;
    upgrade_with_a_second_record(&h, None, true).await;

    let first = run_changes_nothing(&h).await;
    assert_eq!(first.completeness.done, 1, "only the live photo is wanted");
    assert_eq!(only_row(&h, "A2").await, taken_over(HASH_NAME, false));
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos()).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);

    run_changes_nothing(&h).await;
}

/// #1307 guard: when both recorded names still hold the photo's bytes, the
/// first in path order is taken over and the other is listed as a
/// leftover, as before. Neither file changes.
#[tokio::test]
async fn an_upgrade_takes_over_one_copy_when_two_recorded_names_both_hold_it() {
    let h = Harness::new().await;
    let size_name = upgrade_with_a_second_record(&h, Some(jpeg("hash-suffixed copy")), false).await;

    run_changes_nothing(&h).await;
    assert_eq!(only_row(&h, "A2").await, taken_over(&size_name, true));
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos()).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 1);
    assert_eq!(leftover_paths(&state).await, [HASH_NAME]);
}

/// #1307: the old state recorded a photo at its planned path, where the
/// file is gone, and under another name in the same folder, where it is
/// still there. That copy is taken over instead of a new download.
#[tokio::test]
async fn an_upgrade_takes_over_a_copy_when_the_one_at_the_planned_path_is_gone() {
    let h = Harness::new().await;
    let bytes = jpeg("one");
    let master = h.master("M1", "IMG_0001.JPG", &bytes).await;
    let checksum = checksum_of(&master);
    h.push(master);
    h.push(asset("A1", "M1"));
    let other = "2023/IMG_0001-0c1d2e3f.JPG";
    write_files(&h, &[(other, bytes.clone())]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_0001.JPG"),
                bytes.clone(),
                checksum.clone(),
            ),
            ("PrimarySync", "A1", photos.join(other), bytes, checksum),
        ],
    )
    .await;

    run_changes_nothing(&h).await;
    assert_eq!(only_row(&h, "A1").await, taken_over(other, true));
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);

    run_changes_nothing(&h).await;
}

/// The upgrade's cleanup runs while two photos still wait for their master
/// records. Their carried-over copies stay carried over, so when the
/// masters arrive both are taken over as kei's own: the one at its planned
/// path is not adopted as a file kei did not write, and the one under an
/// older name is not downloaded again.
#[tokio::test]
async fn contract_upgrade_keeps_saved_copies_while_a_photo_waits_for_its_master() {
    let h = Harness::new().await;
    let first = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let second = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    h.push(asset("A1", "M1"));
    h.push(asset("A2", "M2"));
    let older = "2023/IMG_0002-old.JPG";
    write_files(
        &h,
        &[("2023/IMG_0001.JPG", jpeg("one")), (older, jpeg("two"))],
    );
    let photos = h.photos();
    let import = upgrade_from(
        &h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_0001.JPG"),
                jpeg("one"),
                checksum_of(&first),
            ),
            (
                "PrimarySync",
                "A2",
                photos.join(older),
                jpeg("two"),
                checksum_of(&second),
            ),
        ],
    )
    .await;
    assert_eq!(import.imported, 2);
    let before = snapshot(&photos);

    let report = h.run().await;
    assert_eq!(report.zones[0].plan.waiting, 2);
    assert_eq!(downloads(&report), 0);
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert!(finished.removed_previous);
    assert_eq!(finished.leftovers, 0);
    let waiting: Vec<_> = state
        .list_imported()
        .await
        .unwrap()
        .into_iter()
        .map(|copy| copy.path)
        .collect();
    assert_eq!(waiting, ["2023/IMG_0001.JPG", older]);
    // A later cycle's cleanup keeps them while the photos still wait.
    let again = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert!(!again.removed_previous);
    assert_eq!(again.leftovers, 0);
    assert_eq!(state.list_imported().await.unwrap().len(), 2);
    drop(state);

    h.push(first);
    h.push(second);
    run_changes_nothing(&h).await;
    assert_eq!(snapshot(&photos), before);
    assert_eq!(
        only_row(&h, "A1").await,
        taken_over("2023/IMG_0001.JPG", true)
    );
    assert_eq!(only_row(&h, "A2").await, taken_over(older, true));
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);
    assert!(row_at(&h, older).await.may_replace);
    let state = h.state().await;
    assert!(upgrade::finish(&state, &photos).await.unwrap().is_none());
    assert!(state.list_leftovers().await.unwrap().is_empty());
    drop(state);

    run_changes_nothing(&h).await;
}

/// A photo purged while it waited for its master record is never placed,
/// so the next cleanup lists its carried-over copy as a leftover.
#[tokio::test]
async fn an_upgrade_leaves_over_the_copy_of_a_photo_purged_while_it_waited() {
    let h = Harness::new().await;
    let master = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("one"))]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[(
            "PrimarySync",
            "A1",
            photos.join("2023/IMG_0001.JPG"),
            jpeg("one"),
            checksum_of(&master),
        )],
    )
    .await;
    h.run().await;
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    assert!(state.has_imported().await.unwrap());
    drop(state);
    edit_state(
        &h,
        "UPDATE assets SET purged = 1 WHERE zone = 'PrimarySync' AND name = ?1",
        ["A1"],
    );

    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 1);
    assert!(!state.has_imported().await.unwrap());
    assert_eq!(leftover_paths(&state).await, ["2023/IMG_0001.JPG"]);
    assert!(upgrade::finish(&state, &photos).await.unwrap().is_none());
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
}

/// #1074: earlier releases saved selected smart folders from every
/// library, so an upgrade can carry over copies from a library that is not
/// selected. They are counted, the cleanup lists them as leftovers, and
/// adding the library later adopts only the files at their planned paths.
#[tokio::test]
async fn copies_carried_over_from_an_unselected_library_are_counted_then_left_over() {
    let h = Harness::new().await;
    *h.zones.lock().unwrap() = vec![SHARED.into()];
    let personal = h.master("M1", "IMG_0001.JPG", &jpeg("personal")).await;
    let personal_checksum = checksum_of(&personal);
    h.push(personal);
    h.push(asset("A1", "M1"));
    // Saved under an older name than the one current naming plans.
    let renamed = h.master("M2", "IMG_0002.JPG", &jpeg("renamed")).await;
    let renamed_checksum = checksum_of(&renamed);
    h.push(renamed);
    h.push(asset("A2", "M2"));
    // A Shared Library photo the old state recorded under the personal
    // library: the Shared Library's plan takes it over, so it is not counted.
    let shared = h.master("MS1", "IMG_9999.JPG", &jpeg("shared")).await;
    let shared_checksum = checksum_of(&shared);
    h.push_to(SHARED, shared);
    h.push_to(SHARED, asset("S1", "MS1"));
    write_files(
        &h,
        &[
            ("2023/IMG_0001.JPG", jpeg("personal")),
            ("2023/IMG_0002-old.JPG", jpeg("renamed")),
            ("2023/IMG_9999.JPG", jpeg("shared")),
        ],
    );
    let photos = h.photos();
    let import = upgrade_from(
        &h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_0001.JPG"),
                jpeg("personal"),
                personal_checksum,
            ),
            (
                "PrimarySync",
                "A2",
                photos.join("2023/IMG_0002-old.JPG"),
                jpeg("renamed"),
                renamed_checksum,
            ),
            (
                "PrimarySync",
                "S1",
                photos.join("2023/IMG_9999.JPG"),
                jpeg("shared"),
                shared_checksum,
            ),
        ],
    )
    .await;
    assert_eq!(import.imported, 3);
    let before = snapshot(&photos);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 1);
    assert_eq!(report.unselected_imported, 2);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");
    // The runner removes the old state after this fully listed cycle.
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 2);
    drop(state);

    // Adding the library: the file at its planned path is adopted, the one
    // under the older name is downloaded again, and both old files stay.
    h.zones.lock().unwrap().insert(0, "PrimarySync".into());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(report.completeness.done, 3);
    assert_eq!(report.unselected_imported, 0);
    assert_eq!(
        sorted_files(&photos),
        [
            "2023/IMG_0001.JPG",
            "2023/IMG_0002-old.JPG",
            "2023/IMG_0002.JPG",
            "2023/IMG_9999.JPG"
        ]
    );
    for (path, unchanged) in &before {
        assert_eq!(
            snapshot(&photos).get(path),
            Some(unchanged),
            "{path} changed"
        );
    }

    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.unselected_imported, 0);
}

/// The recorded zone is not reliable, so only copies whose photo the
/// selected libraries do not hold, and whose file is still there, count.
#[tokio::test]
async fn only_copies_outside_the_selected_catalog_with_their_file_on_disk_are_counted() {
    let h = Harness::new().await;
    // A hidden photo in the selected library, with Hidden not selected: it
    // gets no copy, but it is not in another library.
    let hidden = h.master("M1", "HIDDEN.JPG", &jpeg("hidden")).await;
    let hidden_checksum = checksum_of(&hidden);
    h.push(hidden);
    h.push(with_fields(
        asset("A1", "M1"),
        json!({"isHidden": {"value": 1}}),
    ));
    write_files(
        &h,
        &[
            ("2023/HIDDEN.JPG", jpeg("hidden")),
            ("2023/ELSEWHERE.JPG", jpeg("elsewhere")),
            ("2023/REMOVED.JPG", jpeg("removed")),
            ("2023/CHANGED.JPG", jpeg("changed")),
        ],
    );
    let photos = h.photos();
    let unknown = |id: &str, name: &str| {
        (
            SHARED,
            id.to_owned(),
            photos.join(format!("2023/{name}")),
            jpeg(&name.to_lowercase().replace(".jpg", "")),
            "c".to_owned(),
        )
    };
    let copies = [
        (
            SHARED,
            "A1".to_owned(),
            photos.join("2023/HIDDEN.JPG"),
            jpeg("hidden"),
            hidden_checksum,
        ),
        unknown("X1", "ELSEWHERE.JPG"),
        unknown("X2", "REMOVED.JPG"),
        unknown("X3", "CHANGED.JPG"),
    ];
    let copies: Vec<_> = copies
        .iter()
        .map(|(zone, id, path, bytes, checksum)| {
            (
                *zone,
                id.as_str(),
                path.clone(),
                bytes.clone(),
                checksum.clone(),
            )
        })
        .collect();
    assert_eq!(upgrade_from(&h, &copies).await.imported, 4);
    std::fs::remove_file(photos.join("2023/REMOVED.JPG")).unwrap();
    std::fs::write(photos.join("2023/CHANGED.JPG"), b"different length").unwrap();

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.unselected_imported, 1, "only ELSEWHERE.JPG");
}

/// A copy recorded under an unselected library may belong to a photo a
/// selected library has not listed yet, so nothing is counted until every
/// selected library has been listed.
#[tokio::test]
async fn carried_over_copies_are_not_counted_before_every_selected_library_is_listed() {
    let h = Harness::new().await;
    // Three records fill the first page, so the photo arrives on the second.
    h.push(album("AL1", "One"));
    h.push(album("AL2", "Two"));
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("one"))]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[(
            SHARED,
            "A1",
            photos.join("2023/IMG_0001.JPG"),
            jpeg("one"),
            checksum,
        )],
    )
    .await;

    let cancel = CancellationToken::new();
    h.world.0.lock().unwrap().cancel_after_pages = Some((1, cancel.clone()));
    let report = h.run_with(&cancel).await;
    assert!(!report.zones[0].caught_up);
    assert_eq!(report.unselected_imported, 0);
    h.world.0.lock().unwrap().cancel_after_pages = None;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 1);
    assert_eq!(report.unselected_imported, 0);
}

/// #1146: albums that share a name never share a folder, whatever the case.
#[tokio::test]
async fn albums_with_the_same_name_get_their_own_folders() {
    let h = Harness::new().await;
    for (album_name, title, master, asset_name, file) in [
        ("AL1", "Trip", "M1", "A1", "IMG_0001.JPG"),
        ("AL2", "Trip", "M2", "A2", "IMG_0002.JPG"),
        ("AL3", "TRIP", "M3", "A3", "IMG_0003.JPG"),
    ] {
        h.push(album(album_name, title));
        let record = h.master(master, file, &jpeg(file)).await;
        h.push(record);
        h.push(asset(asset_name, master));
        h.push(member(asset_name, album_name));
    }
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.shared_album_folders, 0);
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "TRIP (2)/IMG_0003.JPG",
            "Trip (1)/IMG_0002.JPG",
            "Trip/IMG_0001.JPG"
        ]
    );
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Trip")),
            ("AL2".into(), folder("Trip (1)")),
            ("AL3".into(), folder("TRIP (2)")),
        ]
    );

    // A new album with the same name, sorting first, takes the next free
    // folder; the fixed ones stay.
    h.push(album("AL0", "Trip"));
    let record = h.master("M4", "IMG_0004.JPG", &jpeg("four")).await;
    h.push(record);
    h.push(asset("A4", "M4"));
    h.push(member("A4", "AL0"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert!(h.file("Trip (3)/IMG_0004.JPG").is_some());
    assert_eq!(
        album_folders(&h).await[0],
        ("AL0".into(), folder("Trip (3)"))
    );

    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1048: albums whose names differ only by Unicode form, or only by case
/// as before, never share a folder: storage that ignores either would mix
/// their copies.
#[tokio::test]
async fn albums_whose_names_differ_only_by_unicode_form_or_case_get_their_own_folders() {
    let h = Harness::new().await;
    for (album_name, title, master, asset_name, file) in [
        ("AL1", "Caf\u{e9}", "M1", "A1", "IMG_0001.JPG"),
        ("AL2", "Cafe\u{301}", "M2", "A2", "IMG_0002.JPG"),
        ("AL3", "CAF\u{c9}", "M3", "A3", "IMG_0003.JPG"),
    ] {
        h.push(album(album_name, title));
        let record = h.master(master, file, &jpeg(file)).await;
        h.push(record);
        h.push(asset(asset_name, master));
        h.push(member(asset_name, album_name));
    }
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.shared_album_folders, 0);
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Caf\u{e9}")),
            ("AL2".into(), folder("Cafe\u{301} (1)")),
            ("AL3".into(), folder("CAF\u{c9} (2)")),
        ]
    );
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "CAF\u{c9} (2)/IMG_0003.JPG",
            "Cafe\u{301} (1)/IMG_0002.JPG",
            "Caf\u{e9}/IMG_0001.JPG",
        ]
    );
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// Every saved path's [`paths::path_key`], with how many paths share it.
fn path_key_counts(root: &Path) -> std::collections::BTreeMap<String, usize> {
    let mut counts = std::collections::BTreeMap::new();
    for file in sorted_files(root) {
        *counts
            .entry(crate::download::paths::path_key(&file))
            .or_insert(0) += 1;
    }
    counts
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

/// #1048: on case- or normalisation-insensitive storage (APFS, NTFS, SMB
/// shares) two names that differ only by case or Unicode form are one file,
/// so the second photo was adopted with the first one's bytes or failed every
/// cycle. On every platform each new photo now gets a path no other path
/// shares a key with: in one planning batch, and against the saved rows in a
/// later cycle after a restart.
#[tokio::test]
async fn contract_new_paths_never_share_a_folded_name_across_case_and_unicode_form() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.keep_unicode_in_filenames = true);
    // Each file is six bytes, so the size suffix is `-6`. A JPEG gets the
    // `.JPG` extension whatever its name had.
    for (asset_name, master, filename) in [
        ("A1", "M1", "IMG_0001.JPG"),
        ("A2", "M2", "img_0001.jpg"),
        ("A3", "M3", "Caf\u{e9}.jpg"),
        ("A4", "M4", "Cafe\u{301}.jpg"),
    ] {
        let record = h.master(master, filename, &jpeg(asset_name)).await;
        h.push(record);
        h.push(asset(asset_name, master));
    }
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 4);
    assert_eq!(report.zones[0].drain.adopted, 0);
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/img_0001-6.JPG".to_owned()),
            ("A3".to_owned(), "2023/Caf\u{e9}.JPG".to_owned()),
            ("A4".to_owned(), "2023/Cafe\u{301}-6.JPG".to_owned()),
        ]
    );
    for (path, tag) in [
        ("2023/IMG_0001.JPG", "A1"),
        ("2023/img_0001-6.JPG", "A2"),
        ("2023/Caf\u{e9}.JPG", "A3"),
        ("2023/Cafe\u{301}-6.JPG", "A4"),
    ] {
        assert_eq!(h.file(path), Some(jpeg(tag)), "{path}");
    }
    assert!(path_key_counts(&h.photos()).values().all(|n| *n == 1));

    // A restart, then an unchanged cycle: nothing moves or downloads.
    let before = snapshot(&h.photos());
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(snapshot(&h.photos()), before);

    // A later photo with a third spelling is planned against the saved rows:
    // its name and its size suffix are both taken by key.
    let record = h.master("M5", "Img_0001.Jpg", &jpeg("A5")).await;
    h.push(record);
    h.push(asset("A5", "M5"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    let rows = row_paths(&h);
    let (_, fifth) = rows.iter().find(|(asset, _)| asset == "A5").unwrap();
    assert!(
        fifth.starts_with("2023/Img_0001-") && fifth != "2023/Img_0001-6.JPG",
        "{fifth}"
    );
    assert_eq!(h.file(fifth), Some(jpeg("A5")));
    assert!(path_key_counts(&h.photos()).values().all(|n| *n == 1));
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

/// #1048: an archive saved on case-sensitive storage by an earlier build can
/// hold two paths that share a key. Paths already chosen never move, so both
/// keep theirs when their photos are planned again; only a new photo must
/// avoid the key.
///
/// Not built for macOS and Windows: their default volumes ignore case, so
/// renaming `img_0001-6.JPG` to `img_0001.JPG` replaces `IMG_0001.JPG` and
/// the two saved paths this test needs cannot both exist there. For the same
/// reason it does nothing on other storage that ignores case, such as
/// case-folded ext4 and SMB shares.
#[cfg(not(any(windows, target_os = "macos")))]
#[tokio::test]
async fn saved_paths_that_already_share_a_folded_name_keep_them() {
    let h = Harness::new().await;
    if !crate::test_helpers::keeps_spellings_apart(&h.photos(), "IMG_0001.JPG", "img_0001.JPG") {
        return;
    }
    for (asset_name, master, filename) in
        [("A1", "M1", "IMG_0001.JPG"), ("A2", "M2", "img_0001.jpg")]
    {
        let record = h.master(master, filename, &jpeg(asset_name)).await;
        h.push(record);
        h.push(asset(asset_name, master));
    }
    assert!(h.run().await.complete());
    // Give A2 the path an earlier build chose for it, as that build saved it.
    std::fs::rename(
        h.photos().join("2023/img_0001-6.JPG"),
        h.photos().join("2023/img_0001.JPG"),
    )
    .unwrap();
    {
        let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
        db.execute(
            "UPDATE files SET path = '2023/img_0001.JPG', path_key = '2023/img_0001.jpg'
             WHERE asset = 'A2'",
            [],
        )
        .unwrap();
        // Every photo is planned again, as after a config change.
        db.execute("UPDATE assets SET dirty = 1", []).unwrap();
    }
    let saved = snapshot(&h.photos());

    // A third photo with the same name arrives.
    let record = h.master("M3", "IMG_0001.JPG", &jpeg("A3")).await;
    h.push(record);
    h.push(asset("A3", "M3"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(report.zones[0].drain.adopted, 0);
    let rows = row_paths(&h);
    assert_eq!(rows[0], ("A1".to_owned(), "2023/IMG_0001.JPG".to_owned()));
    assert_eq!(rows[1], ("A2".to_owned(), "2023/img_0001.JPG".to_owned()));
    let third = &rows[2].1;
    assert_eq!(h.file(third), Some(jpeg("A3")));
    let after = snapshot(&h.photos());
    for (path, entry) in &saved {
        assert_eq!(after.get(path), Some(entry), "{path}");
    }
    let keys = path_key_counts(&h.photos());
    assert_eq!(keys.get("2023/img_0001.jpg"), Some(&2));
    assert_eq!(keys.get(&crate::download::paths::path_key(third)), Some(&1));

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(snapshot(&h.photos()), after);
    assert_eq!(row_paths(&h), rows);
}

/// #1146: after an upgrade, each album with a shared name keeps the folder
/// the previous release saved its copies in, even when the record-name
/// order would give it another.
#[tokio::test]
async fn an_upgrade_keeps_same_named_albums_in_the_folders_their_copies_are_in() {
    let h = Harness::new().await;
    h.push(album("AL1", "Trip"));
    h.push(album("AL2", "Trip"));
    let photos = h.photos();
    let mut recorded = Vec::new();
    let mut files = Vec::new();
    // Photo 4 is in both albums and was saved in both folders.
    for (index, albums) in [
        (1, vec!["AL1"]),
        (2, vec!["AL2"]),
        (3, vec!["AL2"]),
        (4, vec!["AL1", "AL2"]),
    ] {
        let name = format!("IMG_000{index}.JPG");
        let bytes = jpeg(&name);
        let record = h.master(&format!("M{index}"), &name, &bytes).await;
        let checksum = checksum_of(&record);
        h.push(record);
        let id = format!("A{index}");
        h.push(asset(&id, &format!("M{index}")));
        for album_name in albums {
            h.push(member(&id, album_name));
            let dir = if album_name == "AL1" {
                "Trip (1)"
            } else {
                "Trip"
            };
            let relative = format!("{dir}/{name}");
            recorded.push((
                id.clone(),
                photos.join(&relative),
                bytes.clone(),
                checksum.clone(),
            ));
            files.push((relative, bytes.clone()));
        }
    }
    let files: Vec<(&str, Vec<u8>)> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.clone()))
        .collect();
    write_files(&h, &files);
    let copies: Vec<_> = recorded
        .iter()
        .map(|(id, path, bytes, checksum)| {
            (
                "PrimarySync",
                id.as_str(),
                path.clone(),
                bytes.clone(),
                checksum.clone(),
            )
        })
        .collect();
    assert_eq!(upgrade_from(&h, &copies).await.imported, 5);
    let before = snapshot(&photos);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 5);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Trip (1)")),
            ("AL2".into(), folder("Trip")),
        ]
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);

    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&photos), before);
}

/// #1048: a previous-release copy in a folder spelled differently from its
/// album only by case is taken over where it is, not downloaded again under
/// a collision suffix.
#[tokio::test]
async fn an_upgrade_takes_over_a_copy_in_a_folder_spelled_by_another_case() {
    let h = Harness::new().await;
    h.push(album("AL1", "Trip"));
    let recorded = saved_album_photos(&h, &[(1, &["AL1"], &["trip"])]).await;
    upgrade_without_downloads(&h, &recorded).await;
    assert_eq!(album_folders(&h).await, [("AL1".into(), folder("Trip"))]);
    assert_eq!(
        row_paths(&h),
        [("A1".to_owned(), "trip/IMG_0001.JPG".to_owned())]
    );
}

/// A photo taken at 2023-11-15 02:00 UTC, `offset` seconds east of UTC, with
/// a copy an earlier release saved in `folder`.
async fn dated_copy(
    h: &Harness,
    index: u32,
    offset: i64,
    folder: &str,
) -> (&'static str, String, PathBuf, Vec<u8>, String) {
    let name = format!("IMG_000{index}.JPG");
    let bytes = jpeg(&name);
    let record = h.master(&format!("M{index}"), &name, &bytes).await;
    let checksum = checksum_of(&record);
    h.push(record);
    let id = format!("A{index}");
    h.push(with_fields(
        asset(&id, &format!("M{index}")),
        json!({"assetDate": {"value": 1_700_013_600_000.0_f64}, "timeZoneOffset": {"value": offset}}),
    ));
    let relative = format!("{folder}/{name}");
    write_files(h, &[(&relative, bytes.clone())]);
    (
        "PrimarySync",
        id,
        h.photos().join(relative),
        bytes,
        checksum,
    )
}

/// #1220: releases before 0.24 dated folders by the machine's clock. A copy
/// they saved for the day before or after the capture date is taken over
/// where it is, not downloaded again into the capture date's folder.
#[tokio::test]
async fn contract_upgrade_keeps_saved_copies_filed_under_another_day() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m/%d".into());
    // 21:00 on the 14th in New York, saved under the UTC date.
    let evening = dated_copy(&h, 1, -5 * 3600, "2023/11/15").await;
    // 11:00 on the 15th in Tokyo, saved on a clock west of UTC.
    let morning = dated_copy(&h, 2, 9 * 3600, "2023/11/14").await;
    upgrade_without_downloads(&h, &[evening, morning]).await;
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/11/15/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/11/14/IMG_0002.JPG".to_owned()),
        ]
    );
}

/// #1220: no UTC offset gives a folder two days off, so a copy there is not
/// taken over, and a file the old state did not record is never taken over.
#[tokio::test]
async fn an_upgrade_does_not_take_over_a_copy_beyond_any_time_zone() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m/%d".into());
    let far = dated_copy(&h, 1, -5 * 3600, "2023/11/16").await;
    let unrecorded = dated_copy(&h, 2, -5 * 3600, "2023/11/15").await;
    let (zone, id, path, bytes, checksum) = far;
    upgrade_from(&h, &[(zone, &id, path, bytes, checksum)]).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 2);
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/11/14/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/11/14/IMG_0002.JPG".to_owned()),
        ]
    );
    assert_eq!(h.file("2023/11/15/IMG_0002.JPG"), Some(unrecorded.3));
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos()).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 1, "the copy two days off is left over");
}

/// #1048: two albums whose names differ only by Unicode form, which an
/// earlier release saved in two folders, keep both folders: the download
/// folder lists both spellings, so they are separate on this storage.
///
/// Not built for macOS: APFS ignores Unicode form, so both spellings open
/// one folder there and the two folders this test needs cannot exist. For
/// the same reason it does nothing on other storage that ignores Unicode
/// form, such as case-folded ext4.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn an_upgrade_keeps_albums_whose_folders_differ_only_by_unicode_form_apart() {
    let h = Harness::new().await;
    if !crate::test_helpers::keeps_spellings_apart(&h.photos(), "Caf\u{e9}", "Cafe\u{301}") {
        return;
    }
    h.push(album("AL1", "Caf\u{e9}"));
    h.push(album("AL2", "Cafe\u{301}"));
    let recorded = saved_album_photos(
        &h,
        &[
            (1, &["AL1"], &["Caf\u{e9}"]),
            (2, &["AL2"], &["Cafe\u{301}"]),
        ],
    )
    .await;
    upgrade_without_downloads(&h, &recorded).await;
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Caf\u{e9}")),
            ("AL2".into(), folder("Cafe\u{301}")),
        ]
    );
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "Caf\u{e9}/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "Cafe\u{301}/IMG_0002.JPG".to_owned()),
        ]
    );
    // A new photo in the second album goes to its folder.
    let record = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(record);
    h.push(asset("A3", "M3"));
    h.push(member("A3", "AL2"));
    let report = h.run().await;
    assert_eq!(downloads(&report), 1);
    assert_eq!(report.shared_album_folders, 0);
    assert_eq!(h.file("Cafe\u{301}/IMG_0003.JPG"), Some(jpeg("three")));
}

/// #1146: beta.4 fixed two same-named albums to one folder. kei reports it
/// and keeps placing both albums' copies there rather than moving any.
#[tokio::test]
async fn albums_that_already_share_a_folder_are_reported_and_left_alone() {
    let h = Harness::new().await;
    h.push(album("AL1", "Trip"));
    h.push(album("AL2", "Trip"));
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    h.push(member("A1", "AL1"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    // The state as beta.4 left it: the second album fixed to the same folder.
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    db.execute(
        "UPDATE albums SET folder = '[\"Trip\"]' WHERE name = 'AL2'",
        [],
    )
    .unwrap();
    drop(db);

    let record = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    h.push(record);
    h.push(asset("A2", "M2"));
    h.push(member("A2", "AL2"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(report.shared_album_folders, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        ["Trip/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    assert_eq!(
        plan::shared_album_folders(&h.state().await).await.unwrap(),
        [(vec!["Trip".to_owned()], 2)]
    );

    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.shared_album_folders, 1);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1146: a photo the previous release saved only by date is saved again in
/// its album's folder. The date copy is kept, and listed as a leftover until
/// the list is dismissed.
#[tokio::test]
async fn upgrade_leftovers_are_listed_until_dismissed() {
    let h = Harness::new().await;
    h.push(album("AL", "Trip"));
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(asset("A1", "M1"));
    h.push(member("A1", "AL"));
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("one"))]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[(
            "PrimarySync",
            "A1",
            photos.join("2023/IMG_0001.JPG"),
            jpeg("one"),
            checksum,
        )],
    )
    .await;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(
        sorted_files(&photos),
        ["2023/IMG_0001.JPG", "Trip/IMG_0001.JPG"]
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 1);
    assert!(state.list_imported().await.unwrap().is_empty());
    drop(state);

    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    let state = h.state().await;
    let leftovers = upgrade::leftovers_on_disk(&state, Some(&photos))
        .await
        .unwrap();
    assert_eq!(leftovers.len(), 1);
    assert_eq!(leftovers[0].path, "2023/IMG_0001.JPG");
    assert_eq!(state.forget_leftovers().await.unwrap(), 1);
    assert!(state.list_leftovers().await.unwrap().is_empty());
    assert_eq!(h.file("2023/IMG_0001.JPG"), Some(jpeg("one")));
}

/// #1146 review: a leftover the user has removed is no longer listed.
#[tokio::test]
async fn a_removed_leftover_is_no_longer_listed() {
    let h = Harness::new().await;
    h.push(album("AL", "Trip"));
    let recorded =
        saved_album_photos(&h, &[(1, &["AL"], &["2023"]), (2, &["AL"], &["2023"])]).await;
    let copies: Vec<_> = recorded
        .iter()
        .map(|(zone, id, path, bytes, checksum)| {
            (
                *zone,
                id.as_str(),
                path.clone(),
                bytes.clone(),
                checksum.clone(),
            )
        })
        .collect();
    upgrade_from(&h, &copies).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let photos = h.photos();
    let state = h.state().await;
    assert_eq!(
        upgrade::finish(&state, &photos)
            .await
            .unwrap()
            .unwrap()
            .leftovers,
        2
    );
    std::fs::remove_file(photos.join("2023/IMG_0001.JPG")).unwrap();
    let listed: Vec<String> = upgrade::leftovers_on_disk(&state, Some(&photos))
        .await
        .unwrap()
        .into_iter()
        .map(|leftover| leftover.path)
        .collect();
    assert_eq!(listed, ["2023/IMG_0002.JPG"]);
    // Without a known folder the recorded list stands.
    assert_eq!(
        upgrade::leftovers_on_disk(&state, None)
            .await
            .unwrap()
            .len(),
        2
    );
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

/// Upgrade from `recorded`, run a cycle and finish the upgrade, then run
/// again. Neither cycle may download or change a file.
async fn upgrade_without_downloads(
    h: &Harness,
    recorded: &[(&'static str, String, PathBuf, Vec<u8>, String)],
) {
    let copies: Vec<_> = recorded
        .iter()
        .map(|(zone, id, path, bytes, checksum)| {
            (
                *zone,
                id.as_str(),
                path.clone(),
                bytes.clone(),
                checksum.clone(),
            )
        })
        .collect();
    assert_eq!(upgrade_from(h, &copies).await.imported, copies.len() as u64);
    let photos = h.photos();
    let before = snapshot(&photos);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, copies.len() as u64);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&photos), before);
}

/// #1146 review: the other album with the name is gone, so this one has no
/// rival, yet its copies are in `Trip (1)/`.
#[tokio::test]
async fn an_upgrade_keeps_a_lone_album_in_the_numbered_folder_its_copies_are_in() {
    let h = Harness::new().await;
    h.push(album("AL2", "Trip"));
    let recorded = saved_album_photos(
        &h,
        &[(1, &["AL2"], &["Trip (1)"]), (2, &["AL2"], &["Trip (1)"])],
    )
    .await;
    upgrade_without_downloads(&h, &recorded).await;
    assert_eq!(
        album_folders(&h).await,
        [("AL2".into(), folder("Trip (1)"))]
    );
}

/// #1146 review: copies of a nested album with the same name do not count
/// for the top-level album, even when they outnumber its own.
#[tokio::test]
async fn an_upgrade_does_not_count_a_nested_album_s_copies_for_its_namesake() {
    let h = Harness::new().await;
    h.push(album("AL1", "Trip"));
    h.push(album("AL2", "Trip"));
    h.push(with_fields(
        album("F", "Europe"),
        json!({"albumType": {"value": 3}}),
    ));
    h.push(with_fields(
        album("AL3", "Trip"),
        json!({"parentId": {"value": "F", "type": "STRING"}}),
    ));
    let recorded = saved_album_photos(
        &h,
        &[
            (1, &["AL1", "AL3"], &["Trip (1)", "Europe/Trip"]),
            (2, &["AL1", "AL3"], &["Trip (1)", "Europe/Trip"]),
            (3, &["AL1", "AL3"], &["Trip (1)", "Europe/Trip"]),
            (4, &["AL2"], &["Trip"]),
        ],
    )
    .await;
    upgrade_without_downloads(&h, &recorded).await;
    let folders = album_folders(&h).await;
    assert!(
        folders.contains(&("AL1".into(), folder("Trip (1)"))),
        "{folders:?}"
    );
    assert!(
        folders.contains(&("AL2".into(), folder("Trip"))),
        "{folders:?}"
    );
    assert!(
        folders.contains(&("AL3".into(), Some(vec!["Europe".into(), "Trip".into()]))),
        "{folders:?}"
    );
}

/// #1146 review: the previous release numbered past the albums that are
/// left, because the others were deleted since.
#[tokio::test]
async fn an_upgrade_keeps_an_album_in_a_high_numbered_folder() {
    let h = Harness::new().await;
    h.push(album("AL1", "Trip"));
    h.push(album("AL5", "Trip"));
    let recorded = saved_album_photos(
        &h,
        &[(1, &["AL1"], &["Trip"]), (2, &["AL5"], &["Trip (5)"])],
    )
    .await;
    upgrade_without_downloads(&h, &recorded).await;
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Trip")),
            ("AL5".into(), folder("Trip (5)")),
        ]
    );
}

/// #1146 review: an album named like a numbered variant keeps its name, and
/// the second `Trip` takes the next number instead.
#[tokio::test]
async fn an_album_named_like_a_numbered_folder_keeps_its_name() {
    let h = Harness::new().await;
    for (album_name, title, index) in [
        ("AL1", "Trip", 1),
        ("AL2", "Trip", 2),
        ("AL3", "Trip (1)", 3),
    ] {
        h.push(album(album_name, title));
        let file = format!("IMG_000{index}.JPG");
        let record = h.master(&format!("M{index}"), &file, &jpeg(&file)).await;
        h.push(record);
        h.push(asset(&format!("A{index}"), &format!("M{index}")));
        h.push(member(&format!("A{index}"), album_name));
    }
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Trip")),
            ("AL2".into(), folder("Trip (2)")),
            ("AL3".into(), folder("Trip (1)")),
        ]
    );
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

fn deleted(record: Value) -> Value {
    with_fields(record, json!({"isDeleted": {"value": 1}}))
}

/// The one row of `asset`, as `(path, album, state, wanted)`.
async fn only_row(h: &Harness, asset: &str) -> (String, String, state::FileState, bool) {
    let state = h.state().await;
    let rows = state.files_for_asset("PrimarySync", asset).await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    (row.path.clone(), row.album.clone(), row.state, row.wanted)
}

/// #1166: beta.4 gave a photo deleted in iCloud no placement, so the copy
/// the previous release saved was never taken over: beta.4 dropped it when
/// its cleanup ran, and later `main` builds before #1174 made it a leftover.
/// The copy is kept as a row that is not wanted, the upgrade leaves no
/// leftover, and restoring the photo in iCloud wants the same copy again
/// without downloading it.
#[tokio::test]
async fn an_upgrade_keeps_the_copy_of_a_photo_deleted_in_icloud() {
    let h = Harness::new().await;
    let gone = h.master("M1", "IMG_0001.JPG", &jpeg("gone")).await;
    let gone_checksum = checksum_of(&gone);
    h.push(gone);
    h.push(deleted(asset("A1", "M1")));
    let kept = h.master("M2", "IMG_0002.JPG", &jpeg("kept")).await;
    let kept_checksum = checksum_of(&kept);
    h.push(kept);
    h.push(asset("A2", "M2"));
    write_files(
        &h,
        &[
            ("2023/IMG_0001.JPG", jpeg("gone")),
            ("2023/IMG_0002.JPG", jpeg("kept")),
        ],
    );
    let photos = h.photos();
    let report = upgrade_from(
        &h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_0001.JPG"),
                jpeg("gone"),
                gone_checksum,
            ),
            (
                "PrimarySync",
                "A2",
                photos.join("2023/IMG_0002.JPG"),
                jpeg("kept"),
                kept_checksum,
            ),
        ],
    )
    .await;
    assert_eq!(report.imported, 2);
    let before = snapshot(&photos);
    let requests = media_requests(&h).await;

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(downloads(&first), 0);
    assert_eq!(first.completeness.done, 1, "only the live photo is wanted");
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );
    let state = h.state().await;
    assert!(state.list_imported().await.unwrap().is_empty());
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    let deletions = state.deletions().await.unwrap();
    assert_eq!(deletions.len(), 1, "{deletions:?}");
    assert_eq!(deletions[0].name, "A1");
    drop(state);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");

    let quiet = h.run().await;
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(quiet.zones[0].plan.linked, 0);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );

    // Restored from Recently Deleted: the kept copy is wanted again as it is.
    h.push(asset("A1", "M1"));
    let restored = h.run().await;
    assert!(restored.complete(), "{restored:?}");
    assert_eq!(downloads(&restored), 0);
    assert_eq!(restored.completeness.done, 2);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            true
        )
    );
    assert_eq!(media_requests(&h).await, requests, "nothing downloaded");
    assert_eq!(snapshot(&photos), before);
}

/// #1166: the reported copies were in the Hidden smart folder. A photo that
/// is both hidden and deleted is in no smart folder but Recently Deleted,
/// so its copy in the Hidden folder is kept under that folder's key.
#[tokio::test]
async fn an_upgrade_keeps_the_hidden_folder_copy_of_a_deleted_hidden_photo() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.smart_folders = crate::selection::SmartFolderSelector::Named {
            included: ["Hidden".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    let record = h.master("M1", "IMG_0001.HEIC", &jpeg("hidden")).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(with_fields(
        asset("A1", "M1"),
        json!({"isDeleted": {"value": 1}, "isHidden": {"value": 1}}),
    ));
    write_files(&h, &[("Hidden/IMG_0001.HEIC", jpeg("hidden"))]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[(
            "PrimarySync",
            "A1",
            photos.join("Hidden/IMG_0001.HEIC"),
            jpeg("hidden"),
            checksum,
        )],
    )
    .await;
    let before = snapshot(&photos);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "Hidden/IMG_0001.HEIC".into(),
            "smart:Hidden".into(),
            state::FileState::Done,
            false
        )
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);
    let quiet = h.run().await;
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(snapshot(&photos), before);
}

/// #1266: a photo iCloud has expunged, such as the Live Photo from #1044, is
/// never listed again, so nothing takes over the copies the previous release
/// recorded for it. They wait while the upgrade is pending, then the first
/// cleanup lists them as leftovers, as it does a deleted photo's copy in a
/// folder kei would not place it in. While the copies wait, a new photo with
/// the expunged still's name and size is saved under another name. No file
/// is moved or changed.
#[tokio::test]
async fn an_upgrade_lists_the_copies_of_expunged_photos_as_leftovers() {
    let h = Harness::new().await;
    let moved = h.master("M4", "IMG_0004.JPG", &jpeg("moved")).await;
    let moved_checksum = checksum_of(&moved);
    h.push(moved);
    h.push(deleted(asset("A4", "M4")));
    // Not the expunged photo: another photo with the same name and size.
    assert_eq!(jpeg("other").len(), jpeg("three").len());
    let newer = h.master("M5", "IMG_0003.JPG", &jpeg("other")).await;
    h.push(newer);
    h.push(asset("A5", "M5"));
    let files = [
        ("2023/IMG_0003.JPG", jpeg("three")),
        ("2023/IMG_0003.MOV", mov("three")),
        ("Old/IMG_0004.JPG", jpeg("moved")),
    ];
    write_files(&h, &files);
    let photos = h.photos();
    let recorded: Vec<_> = [
        ("A3", "expunged"),
        ("A3", "expunged"),
        ("A4", &moved_checksum),
    ]
    .iter()
    .zip(&files)
    .map(|((id, checksum), (path, bytes))| {
        (
            "PrimarySync",
            *id,
            photos.join(path),
            bytes.clone(),
            (*checksum).to_owned(),
        )
    })
    .collect();
    let import = upgrade_from(&h, &recorded).await;
    assert_eq!(import.imported, 3, "{import:?}");
    let before = snapshot(&photos);

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(downloads(&first), 1, "only the new photo is downloaded");
    assert_eq!(first.unselected_imported, 0, "the library is selected");
    let (newer_path, _, _, wanted) = only_row(&h, "A5").await;
    assert!(wanted);
    assert_ne!(newer_path, "2023/IMG_0003.JPG", "the copy keeps its path");
    assert_eq!(h.file(&newer_path), Some(jpeg("other")));

    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 3);
    drop(state);
    // Later cycles leave the leftovers as they are.
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(only_row(&h, "A5").await.0, newer_path);
    let state = h.state().await;
    let leftovers: Vec<String> = upgrade::leftovers_on_disk(&state, Some(&photos))
        .await
        .unwrap()
        .into_iter()
        .map(|leftover| leftover.path)
        .collect();
    assert_eq!(leftovers, files.map(|(path, _)| path));
    drop(state);
    for (path, unchanged) in &before {
        assert_eq!(snapshot(&photos).get(path), Some(unchanged), "{path}");
    }
}

/// #1166: a state from a `main` build with #1159 but not #1174, whose upgrade
/// already finished, keeps the copies of deleted photos as leftovers, which
/// record no photo. (beta.4 itself kept no leftovers; #1230.) The next cycle
/// gives a leftover back to its deleted photo when it is at the path that photo's
/// copy would have, with the same size, and no other deleted photo claims
/// it. A path two deleted photos could own, or a file whose size differs,
/// stays a leftover. No file is touched, and the check runs once. Only the
/// path and size were matched, so the linked copy is hashed when its photo
/// is restored and wanted again.
#[tokio::test]
async fn leftovers_of_deleted_photos_are_given_back_once() {
    let h = Harness::new().await;
    let one = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(one);
    h.push(deleted(asset("A1", "M1")));
    // Two deleted photos with the same name and size in the same folder.
    for (asset_name, master) in [("A3", "M3"), ("A4", "M4")] {
        let record = h.master(master, "IMG_0003.JPG", &jpeg("three")).await;
        h.push(record);
        h.push(deleted(asset(asset_name, master)));
    }
    let five = h.master("M5", "IMG_0005.JPG", &jpeg("five")).await;
    h.push(five);
    h.push(deleted(asset("A5", "M5")));
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.completeness.done, 0);

    // The state such a build left after its upgrade finished.
    let photos = h.photos();
    write_files(
        &h,
        &[
            ("2023/IMG_0001.JPG", jpeg("one")),
            ("2023/IMG_0003.JPG", jpeg("three")),
            ("2023/IMG_0005.JPG", jpeg("five, edited")),
        ],
    );
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    for (path, bytes) in [
        ("2023/IMG_0001.JPG", jpeg("one")),
        ("2023/IMG_0003.JPG", jpeg("three")),
        ("2023/IMG_0005.JPG", jpeg("five")),
    ] {
        db.execute(
            "INSERT INTO leftovers (path, zone, rendition, size, sha256)
             VALUES (?1, 'PrimarySync', 'original', ?2, ?3)",
            rusqlite::params![path, bytes.len() as i64, sha256_hex(&bytes)],
        )
        .unwrap();
    }
    drop(db);
    let before = snapshot(&photos);
    let requests = media_requests(&h).await;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].plan.linked, 1);
    assert_eq!(downloads(&report), 0);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Adopt,
            false
        )
    );
    let state = h.state().await;
    let row = &state.files_for_asset("PrimarySync", "A1").await.unwrap()[0];
    assert_eq!(row.sha256, None, "nothing hashed while not wanted");
    for unlinked in ["A3", "A4", "A5"] {
        assert!(
            state
                .files_for_asset("PrimarySync", unlinked)
                .await
                .unwrap()
                .is_empty()
        );
    }
    let left: Vec<String> = state
        .list_leftovers()
        .await
        .unwrap()
        .into_iter()
        .map(|leftover| leftover.path)
        .collect();
    assert_eq!(left, ["2023/IMG_0003.JPG", "2023/IMG_0005.JPG"]);
    assert_eq!(
        state.get_kv("leftovers_linked").await.unwrap().as_deref(),
        Some("1")
    );
    drop(state);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");

    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].plan.linked, 0);
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(media_requests(&h).await, requests);
    assert_eq!(snapshot(&photos), before);

    // Restored in iCloud: the linked copy is hashed, not downloaded again.
    h.push(asset("A1", "M1"));
    let restored = h.run().await;
    assert!(restored.complete(), "{restored:?}");
    assert_eq!(downloads(&restored), 0);
    assert_eq!(restored.zones[0].drain.adopted, 1);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            true
        )
    );
    let state = h.state().await;
    let row = &state.files_for_asset("PrimarySync", "A1").await.unwrap()[0];
    assert_eq!(
        row.sha256.as_deref(),
        Some(sha256_hex(&jpeg("one")).as_str())
    );
    drop(state);
    assert_eq!(media_requests(&h).await, requests);
    assert_eq!(snapshot(&photos), before);
}

/// A photo deleted in iCloud after its copy was saved keeps the copy's row,
/// not wanted, and the catalog records the deletion with iCloud's date.
#[tokio::test]
async fn a_photo_deleted_after_its_copy_was_saved_is_recorded_as_deleted() {
    let h = Harness::new().await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    assert!(h.run().await.complete());
    let before = snapshot(&h.photos());

    h.push(with_fields(
        asset("A1", "M1"),
        json!({"isDeleted": {"value": 1}, "dateExpunged": {"value": 1_700_000_000_000_f64}}),
    ));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );
    let deletions = h.state().await.deletions().await.unwrap();
    assert_eq!(deletions.len(), 1, "{deletions:?}");
    assert_eq!(
        deletions[0].deleted_at.map(|date| date.as_second()),
        Some(1_700_000_000)
    );
    assert_eq!(snapshot(&h.photos()), before);
    let quiet = h.run().await;
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1166: under beta.4, a deleted photo was already planned with no copy
/// while its carried-over copy still waited, because the upgrade had not
/// finished. The next cycle plans deleted photos once more and keeps it.
#[tokio::test]
async fn a_deleted_photo_planned_by_beta4_keeps_its_waiting_carried_over_copy() {
    let h = Harness::new().await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("gone")).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(deleted(asset("A1", "M1")));
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("gone"))]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[(
            "PrimarySync",
            "A1",
            photos.join("2023/IMG_0001.JPG"),
            jpeg("gone"),
            checksum.clone(),
        )],
    )
    .await;
    assert!(h.run().await.complete());

    // The state beta.4 left: no row, the copy still carried over, nothing
    // marked for planning, and no record of planning deleted photos again.
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    db.execute("DELETE FROM files WHERE asset = 'A1'", [])
        .unwrap();
    db.execute(
        "INSERT INTO imported (path, zone, master, rendition, size, sha256, checksum)
         VALUES ('2023/IMG_0001.JPG', 'PrimarySync', 'A1', 'original', ?1, ?2, ?3)",
        rusqlite::params![
            jpeg("gone").len() as i64,
            sha256_hex(&jpeg("gone")),
            checksum
        ],
    )
    .unwrap();
    db.execute("DELETE FROM kv WHERE key = 'deleted_copies_rule'", [])
        .unwrap();
    db.execute("UPDATE assets SET dirty = 0", []).unwrap();
    drop(db);
    let before = snapshot(&photos);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);
    let quiet = h.run().await;
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(snapshot(&photos), before);
}

/// Seed a leftover the way an upgrade on a `main` build with #1159 but not
/// #1174 recorded it.
fn seed_leftover(h: &Harness, path: &str, zone: &str, bytes: &[u8]) {
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    db.execute(
        "INSERT INTO leftovers (path, zone, rendition, size, sha256)
         VALUES (?1, ?2, 'original', ?3, ?4)",
        rusqlite::params![path, zone, bytes.len() as i64, sha256_hex(bytes)],
    )
    .unwrap();
}

/// #1166 review: while a deleted photo cannot be placed yet, here because
/// its master record has not arrived, no leftover is linked and the check
/// is not marked done, since that photo could claim a path too. Once the
/// master arrives, both leftovers are linked.
#[tokio::test]
async fn leftovers_wait_while_a_deleted_photo_cannot_be_placed() {
    let h = Harness::new().await;
    let one = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(one);
    h.push(deleted(asset("A1", "M1")));
    h.push(deleted(asset("A2", "M2")));
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    write_files(
        &h,
        &[
            ("2023/IMG_0001.JPG", jpeg("one")),
            ("2023/IMG_0002.JPG", jpeg("two")),
        ],
    );
    seed_leftover(&h, "2023/IMG_0001.JPG", "PrimarySync", &jpeg("one"));
    seed_leftover(&h, "2023/IMG_0002.JPG", "PrimarySync", &jpeg("two"));
    let before = snapshot(&h.photos());

    let waiting = h.run().await;
    assert_eq!(waiting.zones[0].plan.linked, 0);
    let state = h.state().await;
    assert!(state.get_kv("leftovers_linked").await.unwrap().is_none());
    assert_eq!(state.list_leftovers().await.unwrap().len(), 2);
    drop(state);

    let two = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    h.push(two);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].plan.linked, 2);
    assert_eq!(downloads(&report), 0);
    for (asset_name, path) in [("A1", "2023/IMG_0001.JPG"), ("A2", "2023/IMG_0002.JPG")] {
        assert_eq!(
            only_row(&h, asset_name).await,
            (path.into(), String::new(), state::FileState::Adopt, false)
        );
    }
    let state = h.state().await;
    assert!(state.list_leftovers().await.unwrap().is_empty());
    drop(state);
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].plan.linked, 0);
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1166 review: an older release could record a Shared Library photo's
/// copy under the personal library (#1146), so such a leftover names the
/// wrong zone. The leftover is still given back to the deleted Shared
/// Library photo, under that photo's zone.
#[tokio::test]
async fn a_leftover_recorded_under_another_zone_is_given_back() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    let shared = h.master("MS1", "IMG_0001.JPG", &jpeg("shared")).await;
    h.push_to(SHARED, shared);
    h.push_to(SHARED, deleted(asset("S1", "MS1")));
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("shared"))]);
    seed_leftover(&h, "2023/IMG_0001.JPG", "PrimarySync", &jpeg("shared"));
    let before = snapshot(&h.photos());

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let linked: u64 = report.zones.iter().map(|zone| zone.plan.linked).sum();
    assert_eq!(linked, 1);
    let state = h.state().await;
    let rows = state.files_for_asset(SHARED, "S1").await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].path, "2023/IMG_0001.JPG");
    assert!(!rows[0].wanted);
    assert!(state.list_leftovers().await.unwrap().is_empty());
    drop(state);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1166 review: while carried-over copies wait, a saved photo deleted in
/// iCloud whose album has no name yet stops being wanted at once. Only the
/// search for its carried-over copies waits; it runs again next cycle.
#[tokio::test]
async fn a_deleted_photo_stops_being_wanted_while_its_album_name_is_unknown() {
    let h = Harness::new().await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    // A carried-over copy no photo takes over keeps the upgrade open.
    let other = h.master("M9", "IMG_0009.JPG", &jpeg("nine")).await;
    let other_checksum = checksum_of(&other);
    write_files(&h, &[("old/IMG_0009.JPG", jpeg("nine"))]);
    upgrade_from(
        &h,
        &[(
            "PrimarySync",
            "A9",
            h.photos().join("old/IMG_0009.JPG"),
            jpeg("nine"),
            other_checksum,
        )],
    )
    .await;
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            true
        )
    );
    let before = snapshot(&h.photos());

    // Deleted, and now in an album whose name iCloud has not sent.
    h.push(json!({
        "recordName": "AL", "recordType": "CPLAlbum",
        "fields": {"albumType": {"value": 0}}
    }));
    h.push(member("A1", "AL"));
    h.push(deleted(asset("A1", "M1")));
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 0, "{report:?}");
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    let dirty: i64 = db
        .query_row("SELECT dirty FROM assets WHERE name = 'A1'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(dirty, 1, "planned again next cycle");
    drop(db);

    let again = h.run().await;
    assert_eq!(downloads(&again), 0);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );
    assert_eq!(snapshot(&h.photos()), before);
}

/// The account lock `kei reset state` takes beside `location`'s files.
fn reset_lock(location: &access::Location) -> access::AccountLock<'_> {
    access::AccountLock {
        cookie_dir: location.current.parent().expect("state folder"),
        username: "me@example.invalid",
        realm: "com",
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
async fn bind_harness(h: &Harness, owner: &crate::state::db::account::AccountOwner) {
    let state = h.state().await;
    access::bind(&state, owner.key(), owner.provider_key())
        .await
        .unwrap();
    state.close().await.unwrap();
}

/// #1168: after `kei reset state`, a copy an earlier sync saved under a
/// collision suffix is taken over by its photo once the plain name is free,
/// instead of being downloaded again.
#[tokio::test]
async fn a_reset_takes_over_a_copy_saved_under_a_collision_suffix() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    assert!(h.run().await.complete());
    let second = jpeg("a second photo with the same name");
    let record = h.master("M2", "IMG_0001.JPG", &second).await;
    h.push(record);
    h.push(asset("A2", "M2"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let suffixed = format!("2023/IMG_0001-{}.JPG", second.len());
    assert_eq!(
        sorted_files(&h.photos()),
        [suffixed.as_str(), "2023/IMG_0001.JPG"]
    );

    // The photo under the plain name goes away, in iCloud and on disk.
    h.push(json!({"recordName": "A1", "deleted": true}));
    std::fs::remove_file(h.photos().join("2023/IMG_0001.JPG")).unwrap();
    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(
        reset.carried, 1,
        "the removed plain-name copy is not carried"
    );
    assert_eq!(reset.leftovers, 0);
    let before = snapshot(&h.photos());
    h.take_positions();

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        h.take_positions().first(),
        Some(&None),
        "the reset forgot the saved position, so the zone is listed from the start"
    );
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 1);
    assert_eq!(
        snapshot(&h.photos()),
        before,
        "no file was added or changed"
    );
    let state = h.state().await;
    let row = state.file_at(&suffixed).await.unwrap().unwrap();
    assert_eq!(row.state, state::FileState::Done);
    assert_eq!(row.sha256.as_deref(), Some(sha256_hex(&second).as_str()));
    assert!(state.file_at("2023/IMG_0001.JPG").await.unwrap().is_none());
    let finished = upgrade::finish(&state, &h.photos()).await.unwrap().unwrap();
    assert!(!finished.removed_previous);
    assert_eq!(finished.leftovers, 0, "the plain-name file is gone");
    assert!(
        upgrade::finish(&state, &h.photos())
            .await
            .unwrap()
            .is_none()
    );
    drop(state);

    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 1);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1168: `kei reset state` separates albums beta.4 put in one folder. The
/// album with more copies there keeps it, the other is downloaded into its
/// own folder, and its copies in the shared folder are listed as leftovers.
#[tokio::test]
async fn a_reset_splits_a_shared_album_folder_and_lists_what_moved_as_leftovers() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    h.push(album("AL1", "Trip"));
    h.push(album("AL2", "Trip"));
    for index in [1, 3] {
        let name = format!("IMG_000{index}.JPG");
        let record = h.master(&format!("M{index}"), &name, &jpeg(&name)).await;
        h.push(record);
        h.push(asset(&format!("A{index}"), &format!("M{index}")));
        h.push(member(&format!("A{index}"), "AL1"));
    }
    assert!(h.run().await.complete());
    // The state as beta.4 left it: the second album fixed to the same folder.
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    db.execute(
        "UPDATE albums SET folder = '[\"Trip\"]' WHERE name = 'AL2'",
        [],
    )
    .unwrap();
    drop(db);
    let record = h.master("M2", "IMG_0002.JPG", &jpeg("IMG_0002.JPG")).await;
    h.push(record);
    h.push(asset("A2", "M2"));
    h.push(member("A2", "AL2"));
    let report = h.run().await;
    assert_eq!(report.shared_album_folders, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "Trip/IMG_0001.JPG",
            "Trip/IMG_0002.JPG",
            "Trip/IMG_0003.JPG"
        ]
    );

    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(reset.carried, 3);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(report.completeness.done, 3);
    assert_eq!(report.shared_album_folders, 0);
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Trip")),
            ("AL2".into(), folder("Trip (1)")),
        ]
    );
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "Trip (1)/IMG_0002.JPG",
            "Trip/IMG_0001.JPG",
            "Trip/IMG_0002.JPG",
            "Trip/IMG_0003.JPG"
        ]
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos()).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 1);
    let leftovers = upgrade::leftovers_on_disk(&state, Some(&h.photos()))
        .await
        .unwrap();
    assert_eq!(
        leftovers,
        [state::Leftover {
            path: "Trip/IMG_0002.JPG".into(),
            size: u64::try_from(jpeg("IMG_0002.JPG").len()).unwrap(),
            temporary: false,
        }]
    );
    drop(state);

    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.shared_album_folders, 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1168: a reset keeps the account binding, the recorded download folder
/// and the leftover list, and forgets everything iCloud reported.
#[tokio::test]
async fn a_reset_keeps_the_account_the_folder_and_the_leftover_list() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let state = h.state().await;
    let saved = state.saved_copies().await.unwrap().len();
    assert!(saved > 0);
    let leftover = state::LeftoverRecord {
        path: "2022/IMG_0009.JPG".into(),
        zone: "PrimarySync".into(),
        rendition: "original".into(),
        size: 9,
        sha256: None,
    };
    // A leftover a copy has claimed since is that copy's file.
    let claimed = state::LeftoverRecord {
        path: state.saved_copies().await.unwrap()[0].path.clone(),
        ..leftover.clone()
    };
    state
        .insert_leftovers(vec![leftover.clone(), claimed])
        .await
        .unwrap();
    let directory = recorded_directory(&state).await.unwrap();
    assert!(directory.is_some());
    state.close().await.unwrap();

    let location = harness_location(&h);
    let reset = upgrade::reset(&location, &owner, None, reset_lock(&location))
        .await
        .unwrap();
    assert_eq!(reset.carried, u64::try_from(saved).unwrap());
    assert_eq!(reset.leftovers, 1);
    assert!(!h.root.path().join("state.sync.db.resetting").exists());

    let state = h.state().await;
    access::check(&state, &owner).await.unwrap();
    assert!(
        access::check(&state, &account("other@example.invalid"))
            .await
            .is_err()
    );
    assert_eq!(recorded_directory(&state).await.unwrap(), directory);
    assert_eq!(state.leftover_records().await.unwrap(), [leftover]);
    assert!(state.zones().await.unwrap().is_empty());
    assert!(state.albums().await.unwrap().is_empty());
    assert!(state.list_files(&[]).await.unwrap().is_empty());
    assert_eq!(state.list_imported().await.unwrap().len(), saved);
}

/// #1168: a reset refuses state that belongs to another account and leaves
/// it as it was.
#[tokio::test]
async fn a_reset_refuses_another_accounts_state() {
    let h = Harness::new().await;
    bind_harness(&h, &account("mine@example.invalid")).await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let before = h.state().await.list_files(&[]).await.unwrap();
    assert!(!before.is_empty());
    assert!(
        upgrade::reset(
            &harness_location(&h),
            &account("other@example.invalid"),
            None,
            reset_lock(&harness_location(&h))
        )
        .await
        .is_err()
    );
    let state = h.state().await;
    assert_eq!(state.list_files(&[]).await.unwrap(), before);
    assert!(!state.zones().await.unwrap().is_empty());
    assert!(!h.root.path().join("state.sync.db.resetting").exists());
}

/// #1168: when only a previous release's state exists, a reset reads its
/// copies against the download folder. Without one it changes nothing,
/// rather than lose the list of saved files.
#[tokio::test]
async fn a_reset_of_a_previous_releases_state_keeps_its_copies_when_it_can_read_them() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    let photos = h.photos();
    let bytes = jpeg("one");
    let record = h.master("M1", "IMG_0001.JPG", &bytes).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001-old.JPG", bytes.clone())]);
    let location = harness_location(&h);
    legacy_copies(
        &location.legacy,
        &owner,
        &[(
            "PrimarySync",
            "A1",
            photos.join("2023/IMG_0001-old.JPG"),
            bytes.clone(),
            checksum.clone(),
        )],
    );

    let reset = upgrade::reset(&location, &owner, Some(&photos), reset_lock(&location))
        .await
        .unwrap();
    assert_eq!(reset.carried, 1);
    assert!(!location.legacy.exists());
    let before = snapshot(&photos);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&photos), before);

    // Without a download folder the old copies cannot be read.
    std::fs::remove_file(&location.current).unwrap();
    legacy_copies(
        &location.legacy,
        &owner,
        &[(
            "PrimarySync",
            "A1",
            photos.join("2023/IMG_0001-old.JPG"),
            bytes,
            checksum,
        )],
    );
    let legacy_before = std::fs::read(&location.legacy).unwrap();
    let error = upgrade::reset(&location, &owner, None, reset_lock(&location))
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("[download].directory"),
        "{error:#}"
    );
    assert_eq!(std::fs::read(&location.legacy).unwrap(), legacy_before);
    assert!(!location.current.exists());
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

/// A one-photo library, saved once, with its state bound to `owner`.
async fn saved_photo(h: &Harness, owner: &crate::state::db::account::AccountOwner) {
    bind_harness(h, owner).await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    assert!(h.run().await.complete());
}

/// #1048 review: `kei reset state` does not carry a metadata rewrite's
/// temporary-file receipt, so it settles it first: the recorded file goes,
/// and the reset state records no receipt.
#[tokio::test]
async fn contract_temp_file_delete_requires_durable_ownership_a_reset_removes_the_recorded_file() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    let temp = reset_ready_with_a_temp_receipt(&h, &owner).await;

    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(reset.carried, 1);
    assert!(!temp.exists(), "the recorded temporary file is removed");
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
    assert_eq!(row_at(&h, "2023/IMG_0001.JPG").await.meta_temp, None);
}

/// A copy saved by a reset-ready state, with the receipt a run killed after
/// preparing a metadata rewrite left for `2023/.kei-metadata-999-0.kei-part`.
async fn reset_ready_with_a_temp_receipt(
    h: &Harness,
    owner: &crate::state::db::account::AccountOwner,
) -> PathBuf {
    saved_photo(h, owner).await;
    let temp_rel = "2023/.kei-metadata-999-0.kei-part";
    let temp = h.photos().join(temp_rel);
    let prepared = [jpeg("one"), b"prepared by a killed run".to_vec()].concat();
    std::fs::write(&temp, &prepared).unwrap();
    let identity = crate::fs_util::file_identity(&std::fs::File::open(&temp).unwrap()).unwrap();
    let receipt = json!({
        "path": temp_rel,
        "written": {"size": prepared.len(), "sha256": sha256_hex(&prepared), "identity": identity},
    });
    edit_state(
        h,
        "UPDATE files SET pending_sha = ?1, pending_fields = '{}', meta_temp = ?2",
        rusqlite::params![sha256_hex(&prepared), receipt.to_string()],
    );
    temp
}

/// #1048 review: a reset whose copy is missing still finishes, and the
/// temporary file is left behind, as the warning says. Files an interrupted
/// replacement left that kei cannot identify stay too.
#[tokio::test]
async fn contract_temp_file_delete_requires_durable_ownership_a_reset_that_cannot_settle_leaves_the_file()
 {
    // The copy is gone, so nothing beside it is removed.
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    let temp = reset_ready_with_a_temp_receipt(&h, &owner).await;
    std::fs::remove_file(h.photos().join("2023/IMG_0001.JPG")).unwrap();
    upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert!(temp.exists(), "left behind");
    // #1296: the reset state lists it, though it does not carry the receipt.
    let state = h.state().await;
    let listed = upgrade::leftovers_on_disk(&state, Some(&h.photos()))
        .await
        .unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|leftover| (leftover.path.as_str(), leftover.temporary))
            .collect::<Vec<_>>(),
        [("2023/.kei-metadata-999-0.kei-part", true)]
    );
    drop(state);

    // A file an interrupted replacement moved aside that kei cannot
    // identify, and a folder an earlier kei left, are kept.
    #[cfg(target_os = "linux")]
    {
        use sha2::Digest as _;
        let h = Harness::new().await;
        reset_ready_with_a_temp_receipt(&h, &owner).await;
        let digest = format!("{:x}", sha2::Sha256::digest(b"IMG_0001.JPG"));
        let aside = h
            .photos()
            .join("2023")
            .join(format!(".kei-moved-aside-{digest}"));
        let journal = h
            .photos()
            .join("2023")
            .join(format!(".kei-replace-{digest}"));
        std::fs::write(&aside, b"not kei's").unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::write(journal.join("original"), b"earlier").unwrap();
        upgrade::reset(
            &harness_location(&h),
            &owner,
            None,
            reset_lock(&harness_location(&h)),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&aside).unwrap(), b"not kei's");
        assert_eq!(std::fs::read(journal.join("original")).unwrap(), b"earlier");
    }
}

/// #1168 review: an embedded metadata write changes a copy's size. Through
/// a reset the copy is still its photo's, with the bytes and fields kei
/// recorded, instead of being downloaded again under a suffixed name.
#[tokio::test]
async fn a_reset_takes_over_a_copy_kei_wrote_metadata_into() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    saved_photo(&h, &owner).await;
    let written = [jpeg("one"), b"-with-metadata".to_vec()].concat();
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), &written).unwrap();
    edit_state(
        &h,
        "UPDATE files SET sha256 = ?1, meta_fields = ?2, meta_hash = 'payload'",
        rusqlite::params![sha256_hex(&written), r#"{"title":"Trip"}"#],
    );

    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(reset.carried, 1);
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(
        snapshot(&h.photos()),
        before,
        "no file was added or changed"
    );
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, state::FileState::Done);
    assert_eq!(row.sha256, Some(sha256_hex(&written)));
    assert_eq!(
        metadata_record(&h, "2023/IMG_0001.JPG"),
        (
            Some(r#"{"title":"Trip"}"#.to_owned()),
            Some("payload".to_owned())
        )
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos()).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1168 review: kei published a metadata write and stopped before
/// recording it. The reset records those bytes as kei's, as the metadata
/// pass would, so the copy is not later taken for a local edit.
#[tokio::test]
async fn a_reset_records_a_write_kei_published_but_did_not_record() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    saved_photo(&h, &owner).await;
    let written = [jpeg("one"), b"-with-metadata".to_vec()].concat();
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), &written).unwrap();
    edit_state(
        &h,
        "UPDATE files SET pending_sha = ?1, pending_fields = ?2",
        rusqlite::params![sha256_hex(&written), r#"{"title":"Trip"}"#],
    );

    upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, state::FileState::Done);
    assert_eq!(row.sha256, Some(sha256_hex(&written)));
    assert_eq!(row.pending_sha, None);
    assert_eq!(
        metadata_record(&h, "2023/IMG_0001.JPG").0.as_deref(),
        Some(r#"{"title":"Trip"}"#)
    );
}

/// #1168 review: a copy still owed a new iCloud version comes back owed
/// through a reset. The new version replaces it in place, since the file
/// still holds the bytes kei recorded, rather than landing beside it.
#[tokio::test]
async fn a_reset_keeps_a_copy_owed_a_new_version_owed() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    saved_photo(&h, &owner).await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one, edited")).await;
    h.push(record);
    fn adopt_only(config: &mut CoreConfig) {
        config.transfer = Transfer::AdoptOnly;
    }
    *h.tweak.lock().unwrap() = Some(adopt_only);
    h.run().await;
    *h.tweak.lock().unwrap() = None;
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, state::FileState::Pending);
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one"))));

    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(reset.carried, 1);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one, edited"));
    let state = h.state().await;
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    assert_eq!(row.state, state::FileState::Done);
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one, edited"))));
    let finished = upgrade::finish(&state, &h.photos()).await.unwrap().unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1168 review: a locally modified copy stays its photo's copy through a
/// reset and is kept as it is, marked locally modified again, with no
/// second copy beside it.
#[tokio::test]
async fn a_reset_keeps_a_locally_modified_copy_and_its_edits() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    saved_photo(&h, &owner).await;
    let edited = b"edited by hand, another size".to_vec();
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), &edited).unwrap();
    edit_state(&h, "UPDATE files SET state = 'modified'", []);

    upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1, "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), edited);
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, state::FileState::Modified);
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one"))));
    let before = snapshot(&h.photos());
    h.run().await;
    assert_eq!(snapshot(&h.photos()), before);
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
}

/// #1168 review: a reset during an upgrade removes the previous release's
/// state file, and its schema backups wait for the first cycle that lists
/// every zone, as after an upgrade.
#[tokio::test]
async fn a_reset_during_an_upgrade_leaves_the_backups_for_the_first_full_listing() {
    let h = Harness::new().await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    upgrade_from(&h, &[]).await;
    let location = harness_location(&h);
    let bundle = h.root.path().join(".kei-schema-backup-reset");
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::write(bundle.join("state.db"), b"snapshot").unwrap();
    std::fs::write(
        bundle.join("manifest.json"),
        json!({"database_path_display": std::path::absolute(&location.legacy).unwrap().display().to_string()})
            .to_string(),
    )
    .unwrap();

    upgrade::reset(
        &location,
        &account("upgrade@example.invalid"),
        None,
        reset_lock(&location),
    )
    .await
    .unwrap();
    assert!(!location.legacy.exists());
    assert!(bundle.exists(), "backups wait for a full listing");
    assert!(h.run().await.complete());
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos()).await.unwrap().unwrap();
    assert!(finished.removed_previous);
    assert!(!bundle.exists());
}

/// Twenty photos, planned in name order.
async fn twenty_photos(h: &Harness) {
    for index in 1..=20 {
        let file = format!("IMG_{index:04}.JPG");
        let record = h
            .master(
                &format!("M{index:02}"),
                &file,
                &jpeg(&format!("photo {index}")),
            )
            .await;
        h.push(record);
        h.push(asset(&format!("A{index:02}"), &format!("M{index:02}")));
    }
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

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_missing_folder_stops_the_cycle() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    // The share is unmounted, and its mount point is gone with it.
    let away = h.photos().with_file_name("unmounted");
    std::fs::rename(h.photos(), &away).unwrap();
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let (location, owner) = bound_location(&h).await;
    let super::FolderAtStart::Stop(before_start) =
        super::unmounted_folder_before_start(location.clone(), owner.clone(), h.photos()).await
    else {
        panic!("startup sees the missing folder");
    };
    assert!(before_start.contains("is missing"), "{before_start}");

    let report = h.run().await;
    let error = report.stopped.clone().unwrap();
    assert!(error.contains("is missing"), "{error}");
    assert!(error.contains("2 saved copies"), "{error}");
    assert!(error.contains("kei reconcile"), "{error}");
    assert_cycle_failed(&report, &error);
    assert!(!h.photos().exists(), "the folder is not created");
    assert_eq!(h.pages_served(), pages, "iCloud is not read");
    assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
    let state = h.state().await;
    let run = state.last_run().await.unwrap().unwrap();
    assert_eq!(run.outcome.as_deref(), Some("failed"));
    assert_eq!(state.completeness().await.unwrap().done, 2);
    assert_eq!(
        state
            .file_at("2023/IMG_0001.JPG")
            .await
            .unwrap()
            .unwrap()
            .state,
        state::FileState::Done,
        "saved copies are not owed again"
    );
    state.close().await.unwrap();

    // The share is back: the cycle runs and saves only the new photo.
    std::fs::rename(&away, h.photos()).unwrap();
    assert_eq!(
        super::unmounted_folder_before_start(location, owner, h.photos()).await,
        super::FolderAtStart::Ready
    );
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/IMG_0001.JPG",
            "2023/IMG_0003.JPG",
            "Trip/IMG_0002.JPG"
        ]
    );
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_an_empty_mount_point_stops_the_cycle() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    // The share is unmounted; the empty mount point stays.
    let share = h.photos().with_file_name("share");
    std::fs::rename(h.photos(), &share).unwrap();
    std::fs::create_dir(h.photos()).unwrap();
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    let media = media_requests(&h).await;

    let report = h.run().await;
    let error = report.stopped.clone().unwrap();
    assert!(error.contains("is empty, so it looks unmounted"), "{error}");
    assert!(error.contains("2 saved copies"), "{error}");
    assert_cycle_failed(&report, &error);
    assert!(entries(&h.photos()).is_empty(), "nothing is written there");
    assert_eq!(media_requests(&h).await, media);

    // The share is mounted again.
    std::fs::remove_dir(h.photos()).unwrap();
    std::fs::rename(&share, h.photos()).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1, "only the new photo");
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/IMG_0001.JPG",
            "2023/IMG_0003.JPG",
            "Trip/IMG_0002.JPG"
        ]
    );
    let before = snapshot(&h.photos());
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(snapshot(&h.photos()), before);
}

/// A download folder on a filesystem with neither hard links nor a
/// no-replace rename, such as exFAT on macOS, stops the cycle before iCloud
/// is read: every download would fail, and none may replace a file. Nothing
/// is written to the folder, and the copies are saved once the folder can
/// take them. The test runs on the first cycle, after a cycle it stopped,
/// and when the folder's filesystem changes, as when another drive is
/// mounted there. The macOS platform tests run the real case on an exFAT
/// disk image.
/// A linked folder inside the download folder is never followed: not the
/// album folder a copy goes straight into, and not a year folder whose
/// month folder kei would create through it. The copies stay owed and
/// fail each cycle, nothing lands outside, and once real folders take the
/// links' place the next cycle saves them.
#[cfg(unix)]
#[tokio::test]
async fn contract_publish_stays_below_download_folder_linked_folders_are_never_followed() {
    use std::os::unix::fs::symlink;

    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m".into());
    library_with_album(&h).await;
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(outside.path().join("year")).unwrap();
    std::fs::create_dir(outside.path().join("album")).unwrap();
    std::fs::create_dir(h.photos()).unwrap();
    symlink(outside.path().join("year"), h.photos().join("2023")).unwrap();
    symlink(outside.path().join("album"), h.photos().join("Trip")).unwrap();

    for _cycle in 0..2 {
        let report = h.run().await;
        assert!(!report.complete(), "{report:?}");
        assert_eq!(report.zones[0].drain.downloaded, 0, "{report:?}");
        assert_eq!(sorted_files(outside.path()), Vec::<String>::new());
        assert_eq!(
            std::fs::read_dir(outside.path().join("year"))
                .unwrap()
                .count(),
            0,
            "no month folder is created through the link"
        );
        let state = h.state().await;
        let failed = state.list_files(&[state::FileState::Failed]).await.unwrap();
        assert_eq!(failed.len(), 2, "{failed:?}");
        for file in &failed {
            let error = file.last_error.as_deref().unwrap_or_default();
            assert!(error.contains("is a link"), "{}: {error}", file.path);
        }
        assert_eq!(state.completeness().await.unwrap().done, 0);
        state.close().await.unwrap();
    }

    std::fs::remove_file(h.photos().join("2023")).unwrap();
    std::fs::remove_file(h.photos().join("Trip")).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_eq!(sorted_files(outside.path()), Vec::<String>::new());
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two"));
    assert_quiet(&h, 0).await;
}

/// A download folder that is itself a link, to another disk say, is
/// followed; only the folders inside it must be real.
#[cfg(unix)]
#[tokio::test]
async fn a_download_folder_that_is_a_link_is_followed() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = String::new());
    library_with_album(&h).await;
    let disk = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(disk.path(), h.photos()).unwrap();

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_eq!(
        sorted_files(disk.path()),
        ["IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    assert_quiet(&h, 0).await;
}

#[tokio::test]
async fn contract_download_folder_must_publish_without_replacing_stops_the_cycle() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    // A new backup: the folder does not exist yet, so its parent is tested.
    assert!(!h.photos().exists());
    let refused = crate::download::file::refuse_publication_for_tests(h.photos().parent().unwrap());
    let pages = h.pages_served();
    let media = media_requests(&h).await;
    let report = h.run().await;
    let error = report.stopped.clone().unwrap();
    assert!(
        error.contains("cannot save a file without risking replacing one already there"),
        "{error}"
    );
    assert_cycle_failed(&report, &error);
    assert_eq!(h.pages_served(), pages, "iCloud is not read");
    assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
    assert!(!h.photos().exists(), "the folder is not created");
    let state = h.state().await;
    assert_eq!(
        state.last_run().await.unwrap().unwrap().outcome.as_deref(),
        Some("failed")
    );
    state.close().await.unwrap();
    // A stopped cycle tests again.
    let report = h.run().await;
    assert_eq!(report.stopped.as_deref(), Some(error.as_str()));

    drop(refused);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_quiet(&h, 0).await;

    // Another drive mounted at the folder that cannot take copies.
    #[cfg(unix)]
    {
        let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
        h.push(m3);
        h.push(asset("A3", "M3"));
        let media = media_requests(&h).await;
        let before = snapshot(&h.photos());
        let device = crate::fs_util::device_id(&h.photos()).unwrap();
        crate::fs_util::set_test_device(&h.photos(), Some(device + 1));
        let refused = crate::download::file::refuse_publication_for_tests(&h.photos());
        let report = h.run().await;
        assert_eq!(report.stopped.as_deref(), Some(error.as_str()));
        assert_cycle_failed(&report, &error);
        assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
        assert_eq!(snapshot(&h.photos()), before, "nothing is written there");
        assert_eq!(h.state().await.completeness().await.unwrap().done, 2);

        drop(refused);
        crate::fs_util::set_test_device(&h.photos(), None);
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.zones[0].drain.downloaded, 1, "only the new photo");
        assert_eq!(
            sorted_files(&h.photos()),
            [
                "2023/IMG_0001.JPG",
                "2023/IMG_0003.JPG",
                "Trip/IMG_0002.JPG"
            ]
        );
        assert_quiet(&h, 0).await;
    }
}

/// Points `config`'s download folder at `new-folder` beside the photos.
fn new_folder(config: &mut CoreConfig) {
    let moved = config.directory.with_file_name("new-folder");
    config.directory = moved.clone();
    config.paths.directory = std::sync::Arc::from(moved.as_path());
}

/// Points the download folder setting at `new-folder` beside the photos.
fn use_new_folder(h: &Harness) -> PathBuf {
    *h.tweak.lock().unwrap() = Some(new_folder);
    h.photos().with_file_name("new-folder")
}

/// The copies [`library_with_album`] saves.
const SAVED: [&str; 2] = ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"];

/// The cycle stopped for a changed folder setting before reading iCloud or
/// touching either folder, and kei still records the old folder with its
/// saved copies.
async fn assert_change_refused(h: &Harness, report: &CycleReport, pages: usize, media: usize) {
    assert_change_refused_with(h, report, pages, media, &SAVED).await;
}

/// [`assert_change_refused`] for a library that saved `saved`.
async fn assert_change_refused_with(
    h: &Harness,
    report: &CycleReport,
    pages: usize,
    media: usize,
    saved: &[&str],
) {
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(
        error.contains(&format!("{} saved copies", saved.len())),
        "{error}"
    );
    // Every refusal offers `kei reconcile`, except for a file kei cannot
    // check: reconcile would stop on the same file.
    assert_eq!(
        error.contains("kei reconcile"),
        !error.contains("has a file kei cannot check"),
        "{error}"
    );
    assert!(
        error.contains(&h.photos().display().to_string()),
        "names the old folder: {error}"
    );
    assert_cycle_failed(report, &error);
    assert_eq!(h.pages_served(), pages, "iCloud is not read");
    assert_eq!(media_requests(h).await, media, "nothing is downloaded");
    assert_eq!(
        sorted_files(&h.photos()),
        saved,
        "the old folder is left as it was"
    );
    let state = h.state().await;
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(h.photos()),
        "the old folder stays recorded"
    );
    let completeness = state.completeness().await.unwrap();
    assert_eq!(
        (
            completeness.done,
            completeness.modified,
            completeness.pending
        ),
        (u64::try_from(saved.len()).unwrap(), 0, 0)
    );
    state.close().await.unwrap();
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_changed_folder_that_does_not_exist_stops()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    let (location, owner) = bound_location(&h).await;
    let super::FolderAtStart::Stop(before_start) =
        super::unmounted_folder_before_start(location.clone(), owner.clone(), moved.clone()).await
    else {
        panic!("startup sees the missing folder");
    };
    assert!(before_start.contains("does not exist"), "{before_start}");
    assert!(before_start.contains("2 saved copies"), "{before_start}");
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let report = h.run().await;
    assert!(
        report
            .stopped
            .as_deref()
            .unwrap()
            .contains("does not exist"),
        "{report:?}"
    );
    assert_change_refused(&h, &report, pages, media).await;
    assert!(!moved.exists(), "the new folder is not created");
    // Nothing was recorded, so the next cycle stops the same way.
    let again = h.run().await;
    assert_eq!(again.stopped, report.stopped);
    assert_change_refused(&h, &again, pages, media).await;
    assert!(!moved.exists());

    // Starting over: `kei reconcile` against the configured folder owes
    // every copy again, which leaves no saved copy to look for.
    let state = h.state().await;
    let missing = super::missing_saved_copies(&state, &moved).await.unwrap();
    assert_eq!(missing.len(), 2);
    assert_eq!(state.owe_again_at(missing, Vec::new()).await.unwrap(), 2);
    state.close().await.unwrap();
    assert_eq!(
        super::unmounted_folder_before_start(location, owner, moved.clone()).await,
        super::FolderAtStart::Ready
    );
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_eq!(
        sorted_files(&moved),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    let state = h.state().await;
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(moved)
    );
    state.close().await.unwrap();
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_changed_folder_without_the_copies_stops()
{
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::create_dir_all(&moved).unwrap();
    let (location, owner) = bound_location(&h).await;
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    // An empty folder, such as an unmounted mount point, stops at startup.
    let super::FolderAtStart::Stop(before_start) =
        super::unmounted_folder_before_start(location.clone(), owner.clone(), moved.clone()).await
    else {
        panic!("startup sees the empty folder");
    };
    assert!(before_start.contains("is empty"), "{before_start}");
    let report = h.run().await;
    assert!(
        report.stopped.as_deref().unwrap().contains("is empty"),
        "{report:?}"
    );
    assert_change_refused(&h, &report, pages, media).await;

    // A folder with other files, such as a mistyped path, needs every copy
    // looked for, so only the cycle stops.
    std::fs::create_dir_all(moved.join("2023")).unwrap();
    std::fs::write(moved.join("2023/IMG_9999.JPG"), b"someone else's").unwrap();
    std::fs::write(moved.join("notes.txt"), b"notes").unwrap();
    assert_eq!(
        super::unmounted_folder_before_start(location.clone(), owner.clone(), moved.clone()).await,
        super::FolderAtStart::Ready
    );
    let report = h.run().await;
    assert!(
        report
            .stopped
            .as_deref()
            .unwrap()
            .contains("holds none of them"),
        "{report:?}"
    );
    assert_change_refused(&h, &report, pages, media).await;
    assert_eq!(
        sorted_files(&moved),
        ["2023/IMG_9999.JPG", "notes.txt"],
        "the new folder is left as it was"
    );

    // Setting the folder back syncs on as before.
    *h.tweak.lock().unwrap() = None;
    assert_eq!(
        super::unmounted_folder_before_start(location, owner, h.photos()).await,
        super::FolderAtStart::Ready
    );
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
}

/// A path kei cannot look at in the new folder stops the cycle like any
/// other folder problem instead of failing it, so watch mode keeps running.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_changed_folder_kei_cannot_check_stops() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::create_dir_all(&moved).unwrap();
    // A folder that links to itself: looking up a photo below it fails
    // with an error that is not "not found". Root can read anything, so a
    // permission error cannot stand in for it here.
    std::os::unix::fs::symlink("2023", moved.join("2023")).unwrap();
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let report = h.run().await;
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(error.contains("has a file kei cannot check"), "{error}");
    assert!(error.contains("2023/IMG_0001.JPG"), "{error}");
    assert!(error.contains("mounted and responding"), "{error}");
    assert_change_refused(&h, &report, pages, media).await;
    let again = h.run().await;
    assert_eq!(
        again.stopped, report.stopped,
        "the next cycle stops the same way"
    );
    assert_change_refused(&h, &again, pages, media).await;
    // `kei reconcile` stops on the same file, which is why the message
    // does not offer it.
    let state = h.state().await;
    let error = super::changed_folder(&state, &moved).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("2023/IMG_0001.JPG"),
        "{error:#}"
    );
    state.close().await.unwrap();
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_shutdown_ends_the_look_in_a_changed_folder()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::write(moved.join("notes.txt"), b"notes").unwrap();
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let cancel = CancellationToken::new();
    cancel.cancel();
    let report = h.run_with(&cancel).await;
    assert!(report.interrupted, "{report:?}");
    assert_eq!(report.stopped, None);
    assert_eq!(h.pages_served(), pages, "iCloud is not read");
    assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
    let state = h.state().await;
    assert_eq!(
        state.last_run().await.unwrap().unwrap().outcome.as_deref(),
        Some("interrupted")
    );
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(h.photos()),
        "nothing is recorded"
    );
    let completeness = state.completeness().await.unwrap();
    assert_eq!((completeness.done, completeness.pending), (2, 0));
    state.close().await.unwrap();

    // The next run looks again, and stops for the folder.
    let report = h.run().await;
    assert!(
        report
            .stopped
            .as_deref()
            .unwrap()
            .contains("holds none of them"),
        "{report:?}"
    );
    assert_change_refused(&h, &report, pages, media).await;
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_lets_a_moved_backup_sync_on() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::rename(h.photos(), &moved).unwrap();
    let (location, owner) = bound_location(&h).await;
    assert_eq!(
        super::unmounted_folder_before_start(location, owner, moved.clone()).await,
        super::FolderAtStart::Ready
    );
    let media = media_requests(&h).await;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(media_requests(&h).await, media);
    let state = h.state().await;
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(moved.clone())
    );
    assert_eq!(state.completeness().await.unwrap().done, 2);
    state.close().await.unwrap();
    assert_eq!(
        sorted_files(&moved),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
}

/// #1325: a folder that holds other photos at some of the saved copies'
/// paths, such as a camera import or another backup with the same layout,
/// is not a moved backup.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_changed_folder_with_other_photos_at_the_saved_paths_stops()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::create_dir_all(moved.join("2023")).unwrap();
    let other = jpeg("another camera's photo");
    std::fs::write(moved.join("2023/IMG_0001.JPG"), &other).unwrap();
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let report = h.run().await;
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(error.contains("holds none of them"), "{error}");
    assert!(
        error.contains("different from the copies kei saved"),
        "{error}"
    );
    assert_change_refused(&h, &report, pages, media).await;
    assert_eq!(sorted_files(&moved), ["2023/IMG_0001.JPG"]);
    assert_eq!(
        std::fs::read(moved.join("2023/IMG_0001.JPG")).unwrap(),
        other
    );
    // Nothing was recorded, so the next cycle stops the same way.
    let again = h.run().await;
    assert_eq!(again.stopped, report.stopped);
    assert_change_refused(&h, &again, pages, media).await;

    // `kei reconcile` against the configured folder uses it as it is: the
    // file that differs is kept and counted as locally modified, and the
    // missing copy is owed again, with the folder recorded at once.
    let state = h.state().await;
    let (previous, look) = super::changed_folder(&state, &moved)
        .await
        .unwrap()
        .expect("the folder setting changed");
    assert_eq!(previous, h.photos().display().to_string());
    assert_eq!(look.missing, ["Trip/IMG_0002.JPG"]);
    assert_eq!(look.changed, ["2023/IMG_0001.JPG"]);
    assert_eq!(
        super::use_folder(&state, &moved, look.missing, look.changed)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(moved.clone())
    );
    state.close().await.unwrap();

    let report = h.run().await;
    assert_eq!(report.stopped, None, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(report.completeness.modified, 1);
    assert_eq!(
        std::fs::read(moved.join("2023/IMG_0001.JPG")).unwrap(),
        other
    );
    assert_eq!(
        std::fs::read(moved.join("Trip/IMG_0002.JPG")).unwrap(),
        jpeg("two")
    );
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"],
        "the old folder is left as it was"
    );
    let quiet = h.run().await;
    assert_eq!(quiet.stopped, None, "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(quiet.completeness.modified, 1);
    assert_eq!(
        std::fs::read(moved.join("2023/IMG_0001.JPG")).unwrap(),
        other
    );
}

/// #1325: in a moved backup, a file whose length is not the length of the
/// copy kei saved, such as one another program rewrote, is kept as it is
/// and counted as locally modified instead of as a saved copy.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_moved_backup_keeps_a_changed_file_as_locally_modified()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::rename(h.photos(), &moved).unwrap();
    let edited = jpeg("two, tagged by another program");
    std::fs::write(moved.join("Trip/IMG_0002.JPG"), &edited).unwrap();
    let media = media_requests(&h).await;

    let report = h.run().await;
    assert_eq!(report.stopped, None, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
    let state = h.state().await;
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(moved.clone())
    );
    let completeness = state.completeness().await.unwrap();
    assert_eq!(
        (
            completeness.done,
            completeness.modified,
            completeness.pending
        ),
        (1, 1, 0)
    );
    state.close().await.unwrap();
    assert_eq!(
        std::fs::read(moved.join("Trip/IMG_0002.JPG")).unwrap(),
        edited
    );

    let quiet = h.run().await;
    assert_eq!(quiet.stopped, None, "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(quiet.completeness.modified, 1);
    assert_eq!(
        std::fs::read(moved.join("Trip/IMG_0002.JPG")).unwrap(),
        edited
    );
}

/// #1325: one file that matches by chance does not make a folder full of
/// other photos a moved backup.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_changed_folder_with_more_files_that_differ_than_match_stops()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    assert!(h.run().await.complete());
    let saved = [
        "2023/IMG_0001.JPG",
        "2023/IMG_0003.JPG",
        "Trip/IMG_0002.JPG",
    ];
    assert_eq!(sorted_files(&h.photos()), saved);
    let moved = use_new_folder(&h);
    std::fs::create_dir_all(moved.join("2023")).unwrap();
    std::fs::create_dir_all(moved.join("Trip")).unwrap();
    // The same length as the saved copy, so it matches.
    std::fs::write(moved.join("2023/IMG_0001.JPG"), jpeg("eno")).unwrap();
    std::fs::write(moved.join("2023/IMG_0003.JPG"), jpeg("someone's three")).unwrap();
    std::fs::write(moved.join("Trip/IMG_0002.JPG"), jpeg("someone's two")).unwrap();
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let report = h.run().await;
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(error.contains("2 differ"), "{error}");
    assert!(error.contains("only 1 matches"), "{error}");
    assert_change_refused_with(&h, &report, pages, media, &saved).await;
    assert_eq!(
        sorted_files(&moved),
        saved,
        "the new folder is left as it was"
    );
    let again = h.run().await;
    assert_eq!(again.stopped, report.stopped);
}

/// #1325 follow-up: kei always hashes the sample, keeps hashing while the
/// sample is mixed and the folder is not yet shown to match, and stops at
/// the file and byte limits.
#[test]
fn hashing_a_changed_folder_stops_when_it_can_tell_or_at_its_limits() {
    let look = |matched: usize, changed: usize| super::FolderLook {
        matched,
        changed: vec![String::new(); changed],
        ..super::FolderLook::default()
    };
    let sample = |compared, matched, read| super::ByteSample {
        compared,
        matched,
        rest: 0,
        read,
    };
    let sample_size = super::HASH_SAMPLE;
    let mixed = sample(sample_size, 4, 0);
    // The sample itself is always hashed.
    assert!(!sample(3, 0, 0).enough(3, &look(0, 9)));
    // Unanimous samples decide; a mixed one goes on until the folder's
    // matches reach its differences.
    assert!(sample(sample_size, sample_size, 0).enough(sample_size, &look(8, 20)));
    assert!(sample(sample_size, 0, 0).enough(sample_size, &look(1, 20)));
    assert!(!mixed.enough(sample_size, &look(4, 9)));
    assert!(mixed.enough(sample_size, &look(9, 9)));
    // The limits end a mixed sample.
    assert!(mixed.enough(super::HASH_LIMIT_FILES, &look(4, 9)));
    assert!(sample(sample_size, 4, super::HASH_LIMIT_BYTES).enough(sample_size, &look(4, 9)));
    // The copies left unhashed are expected to match at the sample's rate.
    let rated = super::ByteSample { rest: 100, ..mixed };
    assert_eq!(rated.expected(), 50);
    assert_eq!(super::ByteSample::default().expected(), 0);
}

#[test]
fn a_changed_folder_that_cannot_be_read_is_worded_by_its_error() {
    let problem = super::new_folder_stop(
        Path::new("/new"),
        "/old",
        3,
        "cannot be read: permission denied",
        Some("Check that the user kei runs as can read and write it (in Docker, PUID and PGID)."),
    );
    assert!(
        problem.starts_with(
            "The download folder changed from /old to /new, but /new cannot be read: permission denied."
        ),
        "{problem}"
    );
    assert!(problem.contains("PUID"), "{problem}");
    assert!(!problem.contains("reconcile"), "{problem}");
    let problem = super::new_folder_stop(Path::new("/new"), "/old", 3, "is empty", None);
    assert!(
        problem.contains("3 saved copies recorded in /old"),
        "{problem}"
    );
    assert!(
        problem.contains("set [download].directory back to /old"),
        "{problem}"
    );
    assert!(problem.contains("kei reconcile"), "{problem}");
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_lets_copies_deleted_on_purpose_sync_on() {
    let h = Harness::new().await;
    twenty_photos(&h).await;
    assert!(h.run().await.complete());
    // Every copy but one is deleted on purpose.
    let files = sorted_files(&h.photos());
    let keep = files[10].clone();
    for file in &files {
        if *file != keep {
            std::fs::remove_file(h.photos().join(file)).unwrap();
        }
    }

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.stopped, None);
    // A normal sync does not check saved copies; `kei reconcile` does.
    assert_eq!(report.zones[0].drain, drain::DrainStats::default());
    assert_eq!(sorted_files(&h.photos()), std::slice::from_ref(&keep));
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(sorted_files(&h.photos()), [keep]);
}

/// An importer such as Immich or PhotoPrism that moves photos out of the
/// download folder leaves its year and album folders behind. That folder is
/// not empty, so syncing carries on, as it did before the check.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_lets_an_importer_empty_the_folders() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    for file in sorted_files(&h.photos()) {
        std::fs::remove_file(h.photos().join(file)).unwrap();
    }
    assert_eq!(entries(&h.photos()), ["2023", "Trip"]);
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.stopped, None);
    assert_eq!(report.zones[0].drain.downloaded, 1, "only the new photo");
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0003.JPG"]);
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0003.JPG"]);
}

/// The folder goes away while downloads run: kei does not create it again
/// on the local disk, stops the cycle, and finishes once it is back.
// Unix only: the test simulates the unmount by renaming the download folder
// while downloads hold files open in it, and Windows refuses to rename a
// folder with open files. The Windows test below removes a drive instead.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_folder_unmounted_mid_cycle_is_not_recreated()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    for index in 3..=12 {
        let file = format!("IMG_{index:04}.JPG");
        let record = h
            .master_delayed(
                &format!("M{index:02}"),
                &file,
                &jpeg(&file),
                std::time::Duration::from_millis(800),
            )
            .await;
        h.push(record);
        h.push(asset(&format!("A{index:02}"), &format!("M{index:02}")));
    }
    let away = h.photos().with_file_name("unmounted");
    let before = media_requests(&h).await;
    let unmount = async {
        // Each download takes 800 ms, so the first is still writing.
        media_requests_reach(&h, before + 1).await;
        std::fs::rename(h.photos(), &away).unwrap();
    };
    let (report, ()) = tokio::join!(h.run(), unmount);
    let problem = report.stopped.clone().expect("the cycle stops");
    assert!(problem.contains("went away during the sync"), "{problem}");
    assert!(!h.photos().exists(), "the folder is not created again");
    let state = h.state().await;
    assert_eq!(
        state.last_run().await.unwrap().unwrap().outcome.as_deref(),
        Some("failed")
    );
    state.close().await.unwrap();

    std::fs::rename(&away, h.photos()).unwrap();
    // Copies that failed mid-write are retried on the next cycle.
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()).len(), 12);
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

/// A drive letter that `subst` maps to a folder, removed when dropped.
#[cfg(windows)]
struct SubstDrive(char);

/// The name of the folder a [`SubstDrive`] maps, so a mapping left by an
/// aborted run can be told apart from the user's own.
#[cfg(windows)]
const SUBST_FOLDER: &str = "kei-subst-drive";

#[cfg(windows)]
impl SubstDrive {
    /// Map the last free letter from D to Z to `folder`, which is named
    /// [`SUBST_FOLDER`]. Mappings an aborted run left to a deleted folder of
    /// that name are removed first.
    fn map(folder: &Path) -> Self {
        assert!(folder.ends_with(SUBST_FOLDER), "{}", folder.display());
        let mut mapped = HashSet::new();
        for (letter, target) in subst_mappings() {
            if target.ends_with(SUBST_FOLDER) && !target.exists() && subst(letter, "/d".as_ref()) {
                continue;
            }
            mapped.insert(letter);
        }
        let free = ('D'..='Z')
            .rev()
            .find(|letter| !mapped.contains(letter) && !Path::new(&format!("{letter}:\\")).exists())
            .expect("a drive letter is free");
        assert!(subst(free, folder.as_os_str()), "subst maps {free}:");
        Self(free)
    }

    fn root(&self) -> PathBuf {
        PathBuf::from(format!("{}:\\", self.0))
    }
}

#[cfg(windows)]
impl Drop for SubstDrive {
    fn drop(&mut self) {
        subst(self.0, "/d".as_ref());
    }
}

/// Run `subst <letter>: <arg>`, as a user maps or removes a drive.
#[cfg(windows)]
fn subst(letter: char, arg: &std::ffi::OsStr) -> bool {
    std::process::Command::new("subst")
        .arg(format!("{letter}:"))
        .arg(arg)
        .status()
        .is_ok_and(|status| status.success())
}

/// The letters `subst` has mapped, and their folders. It lists each as
/// `Z:\: => C:\folder`.
#[cfg(windows)]
fn subst_mappings() -> Vec<(char, PathBuf)> {
    let output = std::process::Command::new("subst").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (drive, target) = line.split_once(" => ")?;
            let letter = drive.chars().next()?.to_ascii_uppercase();
            Some((letter, PathBuf::from(target.trim())))
        })
        .collect()
}

/// The Windows form of the test above: the download folder is on a drive
/// letter, and the drive goes away while downloads run and a saved copy on
/// it is open. `subst` stands in for the removed drive.
#[cfg(windows)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_drive_removed_mid_cycle_is_not_recreated()
 {
    let mut h = Harness::new().await;
    let backing = h.root.path().join(SUBST_FOLDER);
    std::fs::create_dir(&backing).unwrap();
    let drive = SubstDrive::map(&backing);
    h.photos_at = Some(drive.root().join("photos"));
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    assert_eq!(
        sorted_files(&backing.join("photos")),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"],
        "the copies went through the drive letter"
    );
    delayed_photos(&h, 3, 12, 800).await;
    let open = std::fs::File::open(h.photos().join("2023/IMG_0001.JPG")).unwrap();
    let letter = drive.0;
    let requested = media_requests(&h).await;
    let remove = async {
        // Remove the drive once the first new download is under way.
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while media_requests(&h).await == requested {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a download starts");
        let removed = tokio::task::spawn_blocking(move || subst(letter, "/d".as_ref()))
            .await
            .unwrap();
        assert!(removed, "subst removes a drive with open files");
    };
    let (report, ()) = tokio::join!(h.run(), remove);
    drop(open);
    let problem = report.stopped.clone().expect("the cycle stops");
    assert!(problem.contains("went away during the sync"), "{problem}");
    // The folder behind the drive holds only what the first cycle
    // published: no new folder, no new copy and no partial file.
    assert_eq!(entries(&backing), ["photos"]);
    assert_eq!(entries(&backing.join("photos")), ["2023", "Trip"]);
    assert_eq!(
        sorted_files(&backing.join("photos")),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    let state = h.state().await;
    assert_eq!(
        state.last_run().await.unwrap().unwrap().outcome.as_deref(),
        Some("failed")
    );
    state.close().await.unwrap();

    // The drive is back: copies that failed mid-write are retried.
    assert!(subst(letter, backing.as_os_str()), "map the drive again");
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()).len(), 12);
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

#[tokio::test]
async fn the_startup_folder_check_reads_only_its_own_account() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let (location, _owner) = bound_location(&h).await;
    std::fs::rename(h.photos(), h.photos().with_file_name("unmounted")).unwrap();
    let other = AccountOwner::configured("other@example.invalid", "com");
    assert_eq!(
        super::unmounted_folder_before_start(location.clone(), other, h.photos()).await,
        super::FolderAtStart::Unknown,
        "another account's state is no proof of a new backup"
    );
    let missing = access::Location {
        legacy: h.root.path().join("none.db"),
        current: h.root.path().join("none.sync.db"),
    };
    assert_eq!(
        super::unmounted_folder_before_start(
            missing,
            AccountOwner::configured("me@example.invalid", "com"),
            h.photos()
        )
        .await,
        super::FolderAtStart::Ready,
        "no state: a new backup"
    );
}

/// Photos `first..=last`, each download taking `delay`.
async fn delayed_photos(h: &Harness, first: usize, last: usize, delay: u64) {
    for index in first..=last {
        let file = format!("IMG_{index:04}.JPG");
        let record = h
            .master_delayed(
                &format!("M{index:02}"),
                &file,
                &jpeg(&file),
                std::time::Duration::from_millis(delay),
            )
            .await;
        h.push(record);
        h.push(asset(&format!("A{index:02}"), &format!("M{index:02}")));
    }
}

/// The folder goes away while every download is already writing: each one
/// fails on its own and the drain finishes, and the cycle still stops.
// Unix only: the test simulates the unmount by renaming the download folder
// while downloads hold files open in it, and Windows refuses to rename a
// folder with open files.
// `contract_download_folder_must_hold_saved_copies_a_drive_removed_mid_cycle_is_not_recreated`
// covers a removed Windows drive.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_folder_gone_after_every_download_started_stops_the_cycle()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    delayed_photos(&h, 3, 4, 800).await;
    let away = h.photos().with_file_name("unmounted");
    let before = media_requests(&h).await;
    let unmount = async {
        // Both downloads have started and each takes 800 ms.
        media_requests_reach(&h, before + 2).await;
        std::fs::rename(h.photos(), &away).unwrap();
    };
    let (report, ()) = tokio::join!(h.run(), unmount);
    assert!(
        report
            .stopped
            .as_deref()
            .is_some_and(|problem| problem.contains("went away")),
        "{report:?}"
    );
    assert!(!h.photos().exists(), "the folder is not created again");

    std::fs::rename(&away, h.photos()).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()).len(), 4);
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

/// An empty mount point replaces the drive while downloads run: the folder
/// still exists, but on another filesystem, so no folder is created in it.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_folder_on_another_filesystem_mid_cycle_gets_nothing()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    delayed_photos(&h, 3, 12, 800).await;
    let device = crate::fs_util::device_id(&h.photos()).unwrap_or(0);
    let before = media_requests(&h).await;
    let unmount = async {
        // Each download takes 800 ms, so the first is still writing.
        media_requests_reach(&h, before + 1).await;
        crate::fs_util::set_test_device(&h.photos(), Some(device + 1));
    };
    let (report, ()) = tokio::join!(h.run(), unmount);
    crate::fs_util::set_test_device(&h.photos(), None);
    assert!(
        report
            .stopped
            .as_deref()
            .is_some_and(|problem| problem.contains("went away")),
        "{report:?}"
    );
    // Downloads that had not started stay owed.
    assert!(report.completeness.pending > 0, "{report:?}");

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()).len(), 12);
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

/// Something wrote into the mount point after an unmount, so the folder is
/// not empty, but it is on another filesystem than the last cycle saw and
/// holds none of the saved copies: the cycle stops.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_mount_point_on_another_filesystem_stops_the_cycle()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let share = h.photos().with_file_name("share");
    std::fs::rename(h.photos(), &share).unwrap();
    std::fs::create_dir_all(h.photos().join("Trip")).unwrap();
    let device = crate::fs_util::device_id(&share).unwrap_or(0);
    crate::fs_util::set_test_device(&h.photos(), Some(device + 1));
    let report = h.run().await;
    crate::fs_util::set_test_device(&h.photos(), None);
    let problem = report.stopped.clone().expect("the cycle stops");
    assert!(problem.contains("another filesystem"), "{problem}");
    assert_eq!(entries(&h.photos()), ["Trip"], "nothing is written there");

    // The share is mounted again.
    std::fs::remove_dir_all(h.photos()).unwrap();
    std::fs::rename(&share, h.photos()).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain, drain::DrainStats::default());
}

/// A share mounted again under a new filesystem id, as NFS and FUSE mounts
/// can be, still holds the saved copies, so syncing carries on and the new
/// id is remembered.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_remount_with_a_new_id_keeps_syncing() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let device = crate::fs_util::device_id(&h.photos()).unwrap_or(0);
    crate::fs_util::set_test_device(&h.photos(), Some(device + 1));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.stopped, None);
    let state = h.state().await;
    assert_eq!(
        state.get_kv(super::DEVICE_KEY).await.unwrap(),
        Some((device + 1).to_string())
    );
    state.close().await.unwrap();
    crate::fs_util::set_test_device(&h.photos(), None);
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

#[test]
fn an_unreadable_download_folder_is_worded_by_its_error() {
    let (problem, advice) =
        super::unreadable_folder(&std::io::Error::from(std::io::ErrorKind::PermissionDenied));
    assert!(problem.contains("permission denied"), "{problem}");
    assert!(advice.contains("PUID"), "{advice}");
    assert!(
        !advice.contains("reconcile") && !advice.contains("mounted"),
        "{advice}"
    );
    let (problem, advice) = super::unreadable_folder(&std::io::Error::other("stale file handle"));
    assert!(problem.contains("stale file handle"), "{problem}");
    assert!(
        advice.contains("mounted") && !advice.contains("reconcile"),
        "{advice}"
    );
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
        false,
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

/// #1048: a file sync found in place keeps its bytes when iCloud publishes a
/// new version. Nothing is downloaded for it, then or on later cycles, it is
/// not a failure, and every restart reports it as not written by kei.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_a_new_version_keeps_the_found_file()
{
    let h = Harness::new().await;
    found_in_place(&h).await;
    assert!(!row_at(&h, "2023/IMG_0001.JPG").await.may_replace);
    assert!(row_at(&h, "Trip/IMG_0002.JPG").await.may_replace);

    new_version_of_the_first_photo(&h).await;
    let media = media_requests(&h).await;
    let report = h.run().await;
    assert_eq!(backup_reasons(&report), [("needs_you", 1)], "{report:?}");
    assert_eq!(last_outcome(&h).await.as_deref(), Some("incomplete"));
    assert_eq!(
        super::runner::cycle_status(&report, false),
        "success",
        "a held copy is not a failure"
    );
    let drain = report.zones[0].drain;
    assert_eq!((drain.held, drain.downloaded, drain.failed), (1, 0, 0));
    assert_eq!(report.health_problem(), None);
    assert_eq!(
        report.completeness.modified, 0,
        "not counted as locally modified"
    );
    assert_eq!(media_requests(&h).await, media, "nothing was downloaded");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("uno"));
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"],
        "no partial download is left"
    );
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(row.state, state::FileState::Modified);
    assert_eq!(
        row.sha256.as_deref(),
        Some(sha256_hex(&jpeg("uno")).as_str())
    );
    assert_eq!(
        held(&h).await,
        state::HeldCopies {
            not_written_by_kei: 1,
            read_only: 0
        }
    );

    assert_quiet(&h, 1).await;
    assert_eq!(held(&h).await.not_written_by_kei, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("uno"));
}

/// #1048: with `edited_as_primary`, a plain filename sync found in place
/// keeps its bytes when the photo is edited; the original is still saved
/// beside it.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_the_plain_name_keeps_a_found_file()
{
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.edited_naming = crate::types::EditedNaming::Primary;
    });
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("original")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("origin@l"))]);
    assert_eq!(h.run().await.zones[0].drain.adopted, 1);

    let edited = edited_asset(&h, "A1", "M1", &jpeg("edit one")).await;
    h.push(edited);
    let report = h.run().await;
    assert_eq!(backup_reasons(&report), [("needs_you", 1)], "{report:?}");
    assert_eq!(report.zones[0].drain.held, 1);
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("origin@l"));
    assert_eq!(
        h.file("2023/IMG_0001_original.JPG").unwrap(),
        jpeg("original")
    );
    assert_eq!(held(&h).await.not_written_by_kei, 1);
    assert_quiet(&h, 1).await;
}

/// #1048: `kei import-existing` hands kei the files sync found in place
/// earlier. The version kept back is then downloaded over them, while they
/// still hold the bytes kei recorded.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_import_existing_hands_found_files_to_kei()
 {
    let h = Harness::new().await;
    found_in_place(&h).await;
    new_version_of_the_first_photo(&h).await;
    assert_eq!(h.run().await.zones[0].drain.held, 1);

    let (import, granted) = import_existing(&h).await;
    assert_eq!(downloads(&import), 0);
    // The copy downloaded by kei had the permission already.
    assert_eq!(
        granted,
        state::Granted {
            copies: 1,
            released: 1
        }
    );
    assert_eq!(held(&h).await, state::HeldCopies::default());

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(row.state, state::FileState::Done);
    assert!(row.may_replace);
    assert_eq!(
        row.sha256.as_deref(),
        Some(sha256_hex(&jpeg("one v2")).as_str())
    );
    assert_quiet(&h, 0).await;
    assert_eq!(import_existing(&h).await.1, state::Granted::default());
}

/// #1048: a file `kei import-existing` adopts is kei's to update.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_a_file_import_existing_adopts_follows_new_versions()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("uno"))]);
    let (import, granted) = import_existing(&h).await;
    assert_eq!((import.zones[0].drain.adopted, downloads(&import)), (1, 0));
    assert_eq!(granted, state::Granted::default(), "adopted as kei's");
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);

    new_version_of_the_first_photo(&h).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.held, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_quiet(&h, 0).await;
}

/// #1048: `kei reconcile --confirm-damage` hands one file sync found in
/// place to kei, so the next sync replaces exactly the confirmed bytes.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_confirmed_damage_hands_over_one_copy()
 {
    let h = Harness::new().await;
    found_in_place(&h).await;
    new_version_of_the_first_photo(&h).await;
    assert_eq!(h.run().await.zones[0].drain.held, 1);

    // `kei reconcile --inspect-path` and `--confirm-damage` with the
    // fingerprint it printed.
    let path = h.photos().join("2023/IMG_0001.JPG");
    let token = format!("{}:7", sha256_hex(&jpeg("uno")));
    let state = h.state().await;
    crate::commands::reconcile::inspect(&state, &h.photos(), &path, Some(&token))
        .await
        .unwrap();
    drop(state);
    assert_eq!(held(&h).await, state::HeldCopies::default());

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);
    assert_quiet(&h, 0).await;
}

/// #1048: a copy the previous release carried over is kei's, even when kei
/// had to hash it on takeover.
#[tokio::test]
async fn a_carried_over_copy_hashed_on_takeover_still_follows_new_versions() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("uno"))]);
    let state = h.state().await;
    state
        .insert_imported(vec![state::ImportedCopy {
            path: "2023/IMG_0001.JPG".into(),
            zone: "PrimarySync".into(),
            master: "M1".into(),
            rendition: "original".into(),
            size: 7,
            sha256: None,
            checksum: "old".into(),
            source_sha: None,
            meta_fields: None,
            meta_hash: None,
            may_replace: true,
        }])
        .await
        .unwrap();
    drop(state);
    let first = h.run().await;
    assert_eq!(first.zones[0].drain.adopted, 1);
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);

    new_version_of_the_first_photo(&h).await;
    let report = h.run().await;
    assert_eq!(report.zones[0].drain.held, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
}

/// #1048: a state file from before the permission existed cannot tell a
/// file sync found in place from one kei downloaded, so its copies keep
/// being replaced by new versions as before.
#[tokio::test]
async fn a_file_found_in_place_before_schema_five_still_follows_new_versions() {
    let h = Harness::new().await;
    found_in_place(&h).await;
    // The same rows as a schema 4 build recorded them.
    rusqlite::Connection::open(h.root.path().join("state.sync.db"))
        .unwrap()
        .execute_batch(
            "ALTER TABLE files DROP COLUMN held;
             ALTER TABLE files DROP COLUMN may_replace;
             ALTER TABLE imported DROP COLUMN may_replace;
             PRAGMA user_version = 4;",
        )
        .unwrap();
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);

    new_version_of_the_first_photo(&h).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.held, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_quiet(&h, 0).await;
}

/// #1048: `kei reset state` keeps a file sync found in place the user's.
#[tokio::test]
async fn a_reset_keeps_a_file_sync_found_in_place_the_users() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    found_in_place(&h).await;
    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(reset.carried, 2);
    let taken = h.run().await;
    assert_eq!(downloads(&taken), 0);
    assert!(!row_at(&h, "2023/IMG_0001.JPG").await.may_replace);
    assert!(row_at(&h, "Trip/IMG_0002.JPG").await.may_replace);

    new_version_of_the_first_photo(&h).await;
    let report = h.run().await;
    assert_eq!(report.zones[0].drain.held, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("uno"));
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    // exFAT accepts a mode it cannot keep and leaves the file writable.
    let kept = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(
        kept & 0o200,
        mode & 0o200,
        "the filesystem did not keep mode {mode:o} on {} (it has {:o}), so it cannot hold a read-only copy",
        path.display(),
        kept & 0o777
    );
}

/// #1048: a read-only copy is never replaced, even one kei downloaded. It
/// waits without downloading anything until it is writable again.
#[cfg(unix)]
#[tokio::test]
async fn contract_read_only_copy_is_never_replaced_a_new_version_waits_until_it_is_writable() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert_eq!(downloads(&h.run().await), 2);
    let path = h.photos().join("2023/IMG_0001.JPG");
    set_mode(&path, 0o444);

    new_version_of_the_first_photo(&h).await;
    let media = media_requests(&h).await;
    let report = h.run().await;
    assert_eq!(backup_reasons(&report), [("needs_you", 1)], "{report:?}");
    assert_eq!(report.zones[0].drain.held, 1);
    assert_eq!(report.completeness.modified, 0);
    assert_eq!(media_requests(&h).await, media);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
    assert_eq!(
        held(&h).await,
        state::HeldCopies {
            not_written_by_kei: 0,
            read_only: 1
        }
    );
    assert_quiet(&h, 1).await;
    assert_eq!(held(&h).await.read_only, 1);

    set_mode(&path, 0o644);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_eq!(held(&h).await, state::HeldCopies::default());
    assert_quiet(&h, 0).await;
}

/// #1048: a hardlinked copy is replaced like any other. The replacement is
/// a new file at the path, so the other links keep the old bytes.
#[cfg(unix)]
#[tokio::test]
async fn a_hardlinked_copy_is_replaced_and_its_other_links_keep_their_bytes() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let link = h.photos().with_file_name("elsewhere.jpg");
    std::fs::hard_link(h.photos().join("2023/IMG_0001.JPG"), &link).unwrap();

    new_version_of_the_first_photo(&h).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_eq!(std::fs::read(&link).unwrap(), jpeg("one"));
    assert_eq!(held(&h).await, state::HeldCopies::default());
    assert_quiet(&h, 0).await;
}

/// #1048: a file kept as not written by kei that is then deleted is saved
/// again: reconcile and verify still see it, and the next sync downloads
/// the current version to its path.
#[tokio::test]
async fn a_kept_file_that_is_deleted_is_downloaded_again() {
    let h = Harness::new().await;
    found_in_place(&h).await;
    new_version_of_the_first_photo(&h).await;
    assert_eq!(h.run().await.zones[0].drain.held, 1);
    std::fs::remove_file(h.photos().join("2023/IMG_0001.JPG")).unwrap();
    let state = h.state().await;
    assert_eq!(
        missing_saved_copies(&state, &h.photos()).await.unwrap(),
        ["2023/IMG_0001.JPG"]
    );
    drop(state);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(row.state, state::FileState::Done);
    assert!(row.may_replace);
    assert_eq!(held(&h).await, state::HeldCopies::default());
    assert_quiet(&h, 0).await;
}

/// #1048: a copy made read-only while its new version downloads is kept;
/// the download is discarded rather than published over it.
#[cfg(unix)]
#[tokio::test]
async fn contract_read_only_copy_is_never_replaced_once_it_turns_read_only_during_its_download() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let path = h.photos().join("2023/IMG_0001.JPG");
    let m1 = h
        .master_delayed(
            "M1",
            "IMG_0001.JPG",
            &jpeg("one v2"),
            std::time::Duration::from_millis(500),
        )
        .await;
    h.push(m1);
    let media = media_requests(&h).await;

    let chmod = async {
        // The batch was prepared once its download has been requested.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while media_requests(&h).await == media {
            assert!(tokio::time::Instant::now() < deadline, "a download starts");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        set_mode(&path, 0o444);
    };
    let (report, ()) = tokio::join!(h.run(), chmod);
    assert_eq!(backup_reasons(&report), [("needs_you", 1)], "{report:?}");
    let drain = report.zones[0].drain;
    assert_eq!((drain.held, drain.downloaded, drain.failed), (1, 0, 0));
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"],
        "the download was discarded"
    );
    assert_eq!(held(&h).await.read_only, 1);
    assert_quiet(&h, 1).await;
}

/// Two photos named `IMG_0001.JPG` with the same size, and a file at that
/// name that holds the second one's bytes (#1321).
async fn two_photos_one_name_and_size(h: &Harness) -> (Vec<u8>, Vec<u8>) {
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    write_files(h, &[("2023/IMG_0001.JPG", b.clone())]);
    (a, b)
}

/// The saved files that hold `bytes`.
fn files_holding(h: &Harness, bytes: &[u8]) -> Vec<String> {
    sorted_files(&h.photos())
        .into_iter()
        .filter(|file| h.file(file).as_deref() == Some(bytes))
        .collect()
}

/// #1321: a file at a planned name was adopted for the first of two photos
/// that share the name and size, so the other photo's bytes stood in for it
/// and it was never downloaded. Neither photo adopts the file now: it stays
/// as it is, untracked, and both photos are downloaded under other names.
#[tokio::test]
#[tracing_test::traced_test]
async fn contract_adoption_needs_one_claimant_two_photos_with_one_name_and_size_are_both_downloaded()
 {
    let h = Harness::new().await;
    let (a, b) = two_photos_one_name_and_size(&h).await;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let drain = report.zones[0].drain;
    assert_eq!((drain.adopted, drain.downloaded), (0, 2), "{report:?}");
    assert_eq!(report.zones[0].plan.contested, 1);
    assert!(logs_contain("could belong to more than one photo"));
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/IMG_0001-M1.JPG".to_owned()),
            ("A2".to_owned(), "2023/IMG_0001-8.JPG".to_owned()),
        ]
    );
    assert_eq!(h.file("2023/IMG_0001-M1.JPG").unwrap(), a);
    assert_eq!(h.file("2023/IMG_0001-8.JPG").unwrap(), b);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), b, "left as it was");
    assert!(
        h.state()
            .await
            .file_at("2023/IMG_0001.JPG")
            .await
            .unwrap()
            .is_none(),
        "no photo claims the file"
    );
    for path in ["2023/IMG_0001-M1.JPG", "2023/IMG_0001-8.JPG"] {
        let row = row_at(&h, path).await;
        assert_eq!(row.state, state::FileState::Done);
        assert!(row.may_replace, "kei downloaded {path}");
    }

    let files = sorted_files(&h.photos());
    assert_eq!(files.len(), 3, "{files:?}");
    assert_quiet(&h, 0).await;
    assert_eq!(sorted_files(&h.photos()), files);
}

/// #1321: once two photos left a file alone, a third photo with the same
/// name and size, listed in a later cycle, does not adopt it either. Its
/// path is free by then, since no row holds it.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_third_photo_does_not_adopt_the_file_left_alone() {
    let h = Harness::new().await;
    let (_, b) = two_photos_one_name_and_size(&h).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");

    let c = jpeg("cccc");
    let m3 = h.master("M3", "IMG_0001.JPG", &c).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let drain = report.zones[0].drain;
    assert_eq!((drain.adopted, drain.downloaded), (0, 1), "{report:?}");
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/IMG_0001-M1.JPG".to_owned()),
            ("A2".to_owned(), "2023/IMG_0001-8.JPG".to_owned()),
            ("A3".to_owned(), "2023/IMG_0001-M3.JPG".to_owned()),
        ]
    );
    assert_eq!(h.file("2023/IMG_0001-M3.JPG").unwrap(), c);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), b, "left as it was");
    assert!(
        h.state()
            .await
            .file_at("2023/IMG_0001.JPG")
            .await
            .unwrap()
            .is_none(),
        "no photo claims the file"
    );
    assert_quiet(&h, 0).await;
}

/// #1321: the first photo was planned in an earlier batch, here another
/// library's, so its claim is a row waiting to be hashed.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_claim_planned_earlier_in_the_cycle_is_given_up() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push_to(SHARED, m2);
    h.push_to(SHARED, asset("A2", "M2"));
    write_files(&h, &[("2023/IMG_0001.JPG", b.clone())]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 2, "{report:?}");
    assert_eq!(
        report
            .zones
            .iter()
            .map(|zone| zone.drain.adopted)
            .sum::<u64>(),
        0
    );
    assert_eq!(files_holding(&h, &a), ["2023/IMG_0001-M1.JPG"]);
    assert_eq!(
        files_holding(&h, &b),
        ["2023/IMG_0001-8.JPG", "2023/IMG_0001.JPG"]
    );
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(sorted_files(&h.photos()).len(), 3);
}

/// #1321: sync adopted the file on its own in an earlier cycle, and the
/// second photo is listed later. The first photo's claim is given up, its
/// own bytes are downloaded, and the file is left as it was.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_photo_listed_later_contests_a_file_sync_found() {
    let h = Harness::new().await;
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001.JPG", b.clone())]);
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.adopted, 1);
    let found = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(found.asset, "A1");
    assert!(!found.may_replace);

    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let drain = report.zones[0].drain;
    assert_eq!((drain.adopted, drain.downloaded), (0, 2), "{report:?}");
    assert_eq!(files_holding(&h, &a), ["2023/IMG_0001-M1.JPG"]);
    assert_eq!(
        files_holding(&h, &b),
        ["2023/IMG_0001-8.JPG", "2023/IMG_0001.JPG"]
    );
    let row = row_at(&h, "2023/IMG_0001-M1.JPG").await;
    assert_eq!(
        (row.asset.as_str(), row.state),
        ("A1", state::FileState::Done)
    );
    assert_eq!(row.sha256.as_deref(), Some(sha256_hex(&a).as_str()));
    assert!(row.may_replace);
    assert_quiet(&h, 0).await;
}

/// #1321: `kei import-existing` adopted the file for the first photo and
/// could replace it afterwards. With the second photo deleted in iCloud and
/// a new version of the first, the next sync replaced the only local copy
/// of the second photo. Now the import adopts the file for neither, and the
/// sync leaves it as it was.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_import_existing_never_hands_over_a_contested_file() {
    let h = Harness::new().await;
    let (_a, b) = two_photos_one_name_and_size(&h).await;

    let (import, granted) = import_existing(&h).await;
    assert_eq!(
        (import.zones[0].drain.adopted, downloads(&import)),
        (0, 0),
        "{import:?}"
    );
    assert_eq!(granted, state::Granted::default());
    assert_eq!(import.completeness.pending, 2, "both photos are owed");
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);

    // The second photo is deleted in iCloud and the first gets a new
    // version before the next sync.
    h.push(with_fields(
        asset("A2", "M2"),
        json!({"isDeleted": {"value": 1}}),
    ));
    let v2 = jpeg("aaaa v2");
    let m1 = h.master("M1", "IMG_0001.JPG", &v2).await;
    h.push(m1);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1, "{report:?}");
    assert_eq!(
        h.file("2023/IMG_0001.JPG").unwrap(),
        b,
        "the second photo's only local copy"
    );
    assert_eq!(files_holding(&h, &v2), ["2023/IMG_0001-M1.JPG"]);
    assert_eq!(sorted_files(&h.photos()).len(), 2);
    assert_quiet(&h, 0).await;
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), b);
}

/// A photo saved twice in iCloud is two records of one version: iCloud
/// gives both the same checksum. The file is that version's bytes whichever
/// record adopts it, so it is still adopted, as before #1321.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_two_records_of_one_version_still_adopt() {
    let h = Harness::new().await;
    let bytes = jpeg("same");
    let m1 = h.master("M1", "IMG_0001.JPG", &bytes).await;
    let mut m2 = h.master("M2", "IMG_0001.JPG", &bytes).await;
    m2["fields"]["resOriginalRes"]["value"]["fileChecksum"] =
        m1["fields"]["resOriginalRes"]["value"]["fileChecksum"].clone();
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.push(m2);
    h.push(asset("A2", "M2"));
    write_files(&h, &[("2023/IMG_0001.JPG", bytes.clone())]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let drain = report.zones[0].drain;
    assert_eq!((drain.adopted, drain.downloaded), (1, 1), "{report:?}");
    assert_eq!(report.zones[0].plan.contested, 0);
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/IMG_0001-8.JPG".to_owned()),
        ]
    );
    assert_quiet(&h, 0).await;
}

/// A copy the previous release recorded for its photo is not a claim by
/// name and size, so a new photo with the same name and size leaves it
/// saved (`UPGRADE_KEEPS_SAVED_COPIES`).
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_carried_over_copy_is_not_contested() {
    let h = Harness::new().await;
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    let checksum = checksum_of(&m1);
    h.push(m1);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    write_files(&h, &[("2023/IMG_0001.JPG", a.clone())]);
    let state = h.state().await;
    state
        .insert_imported(vec![state::ImportedCopy {
            path: "2023/IMG_0001.JPG".into(),
            zone: "PrimarySync".into(),
            master: "M1".into(),
            rendition: "original".into(),
            size: 8,
            sha256: Some(sha256_hex(&a)),
            checksum,
            source_sha: None,
            meta_fields: None,
            meta_hash: None,
            may_replace: true,
        }])
        .await
        .unwrap();
    drop(state);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1, "only the new photo");
    assert_eq!(report.zones[0].plan.contested, 0);
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/IMG_0001-8.JPG".to_owned()),
        ]
    );
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), a);
}

/// A set of album or smart folder names.
fn names(names: &[&str]) -> std::collections::BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// The settings the planning fingerprint covers, each away from its default.
fn every_placement_setting_changed(config: &mut CoreConfig) {
    config.paths.folder_structure = "%Y/%m".into();
    config.paths.folder_structure_albums = "Albums/{album}".into();
    config.paths.folder_structure_smart_folders = "Smart/{smart-folder}".into();
    config.paths.media = crate::config::MediaSelection {
        photos: true,
        videos: false,
        live_photos: true,
    };
    config.paths.skip_created_before = Some(crate::config::CreatedDateFilter::CaptureDate(
        jiff::civil::date(2020, 1, 2),
    ));
    config.paths.skip_created_after = Some(crate::config::CreatedDateFilter::Instant(
        jiff::Timestamp::from_second(1_700_000_000).unwrap(),
    ));
    config.paths.live_photo_mode = crate::types::LivePhotoMode::ImageOnly;
    config.paths.live_photo_mov_filename_policy =
        crate::types::LivePhotoMovFilenamePolicy::Original;
    config.paths.edited_naming = crate::types::EditedNaming::Primary;
    config.paths.file_match_policy = crate::types::FileMatchPolicy::NameId7;
    config.paths.keep_unicode_in_filenames = true;
    config.albums = AlbumSelector::Named {
        included: names(&["Trip", "Travel/Paris"]),
        excluded: names(&["Work"]),
    };
    config.smart_folders = crate::selection::SmartFolderSelector::All {
        include_sensitive: true,
        excluded: names(&["Videos"]),
    };
    config.unfiled = false;
}

/// The other variant of each setting the planning fingerprint covers, with
/// names that need escaping.
fn every_other_placement_variant(config: &mut CoreConfig) {
    let directory = PathBuf::from("/Fotos/\"Ana's\" Bibliothèque");
    config.paths.directory = Arc::from(directory.as_path());
    config.directory = directory;
    config.paths.media = crate::config::MediaSelection {
        photos: false,
        videos: true,
        live_photos: false,
    };
    config.paths.skip_created_before = Some(crate::config::CreatedDateFilter::Instant(
        jiff::Timestamp::from_second(1_600_000_000).unwrap(),
    ));
    config.paths.skip_created_after = Some(crate::config::CreatedDateFilter::CaptureDate(
        jiff::civil::date(2024, 12, 31),
    ));
    config.paths.live_photo_mode = crate::types::LivePhotoMode::VideoOnly;
    config.paths.album_name = Some("Trip".into());
    config.paths.library = "SharedSync-0123".into();
    config.albums = AlbumSelector::None;
    config.smart_folders = crate::selection::SmartFolderSelector::Named {
        included: names(&["Favorites", "Tab\there \"quoted\" \\ ü"]),
        excluded: names(&[]),
    };
}

/// The remaining live photo mode, and an album selector that only excludes.
fn remaining_placement_variants(config: &mut CoreConfig) {
    config.paths.live_photo_mode = crate::types::LivePhotoMode::Skip;
    config.albums = AlbumSelector::All {
        excluded: names(&["Screenshots", "Work"]),
    };
    config.smart_folders = crate::selection::SmartFolderSelector::All {
        include_sensitive: false,
        excluded: names(&[]),
    };
}

/// #1304: when the planning fingerprint changes, every user's next sync
/// plans every photo again, which takes minutes on a large library, so it
/// must change only on purpose. The texts are the `Debug` text v0.30 hashed;
/// `plan_fingerprint.rs` now writes it field by field.
///
/// If this fails after a change that leaves placement as it was, such as a
/// renamed or removed field, change `plan_fingerprint.rs` so the text stays
/// as it is here. If a placement rule or setting changed, bump `PLAN_RULES`
/// for a rule, update the text and the hash below, and say in the changelog
/// that the next sync plans every photo again.
#[test]
fn the_planning_fingerprint_changes_only_on_purpose() {
    type Tweak = Option<fn(&mut CoreConfig)>;
    let config = |tweak: Tweak| {
        let directory = PathBuf::from("/photos");
        let mut config = CoreConfig {
            directory: directory.clone(),
            paths: PathDerivationConfig::from_path_fields(
                Arc::from(directory.as_path()),
                resolve_path_derivation_fields(None).unwrap(),
                crate::config::MediaSelection::default(),
            ),
            albums: AlbumSelector::default(),
            smart_folders: crate::selection::SmartFolderSelector::None,
            unfiled: true,
            temp_suffix: ".kei-tmp".into(),
            concurrency: 1,
            retry: RetryConfig {
                max_retries: 0,
                base_delay_secs: 0,
                max_delay_secs: 0,
            },
            transfer: Transfer::All,
            bandwidth: None,
            metadata: None,
            refresh_metadata: false,
        };
        if let Some(tweak) = tweak {
            tweak(&mut config);
        }
        config
    };
    let pinned: [(Tweak, &str, &str); 4] = [
        (
            None,
            "2|PathDerivationConfig { directory: \"/photos\", folder_structure: \"%Y/%m/%d\", folder_structure_albums: \"{album}\", folder_structure_smart_folders: \"{smart-folder}\", media: MediaSelection { photos: true, videos: true, live_photos: true }, skip_created_before: None, skip_created_after: None, live_photo_mode: Both, live_photo_mov_filename_policy: Suffix, edited_naming: Suffix, file_match_policy: NameSizeDedupWithSuffix, keep_unicode_in_filenames: false, album_name: None, library: \"PrimarySync\" }|All { excluded: {} }|None|true|/photos",
            "bfe2621a99ad836be378874e3c5c0291197c1177568a4271da1e5ec74489f008",
        ),
        (
            Some(every_placement_setting_changed),
            "2|PathDerivationConfig { directory: \"/photos\", folder_structure: \"%Y/%m\", folder_structure_albums: \"Albums/{album}\", folder_structure_smart_folders: \"Smart/{smart-folder}\", media: MediaSelection { photos: true, videos: false, live_photos: true }, skip_created_before: Some(CaptureDate(2020-01-02)), skip_created_after: Some(Instant(2023-11-14T22:13:20Z)), live_photo_mode: ImageOnly, live_photo_mov_filename_policy: Original, edited_naming: Primary, file_match_policy: NameId7, keep_unicode_in_filenames: true, album_name: None, library: \"PrimarySync\" }|Named { included: {\"Travel/Paris\", \"Trip\"}, excluded: {\"Work\"} }|All { include_sensitive: true, excluded: {\"Videos\"} }|false|/photos",
            "ee574a8bc3a7c3564d69d640df58662c3a94dd15bc8c7064f21cbadfc28be074",
        ),
        (
            Some(every_other_placement_variant),
            "2|PathDerivationConfig { directory: \"/Fotos/\\\"Ana's\\\" Bibliothèque\", folder_structure: \"%Y/%m/%d\", folder_structure_albums: \"{album}\", folder_structure_smart_folders: \"{smart-folder}\", media: MediaSelection { photos: false, videos: true, live_photos: false }, skip_created_before: Some(Instant(2020-09-13T12:26:40Z)), skip_created_after: Some(CaptureDate(2024-12-31)), live_photo_mode: VideoOnly, live_photo_mov_filename_policy: Suffix, edited_naming: Suffix, file_match_policy: NameSizeDedupWithSuffix, keep_unicode_in_filenames: false, album_name: Some(\"Trip\"), library: \"SharedSync-0123\" }|None|Named { included: {\"Favorites\", \"Tab\\there \\\"quoted\\\" \\\\ ü\"}, excluded: {} }|true|/Fotos/\"Ana's\" Bibliothèque",
            "bdb082cd357251922c083a4c1df82b7415c9e2ed2e0ee870365a73fb2f740088",
        ),
        (
            Some(remaining_placement_variants),
            "2|PathDerivationConfig { directory: \"/photos\", folder_structure: \"%Y/%m/%d\", folder_structure_albums: \"{album}\", folder_structure_smart_folders: \"{smart-folder}\", media: MediaSelection { photos: true, videos: true, live_photos: true }, skip_created_before: None, skip_created_after: None, live_photo_mode: Skip, live_photo_mov_filename_policy: Suffix, edited_naming: Suffix, file_match_policy: NameSizeDedupWithSuffix, keep_unicode_in_filenames: false, album_name: None, library: \"PrimarySync\" }|All { excluded: {\"Screenshots\", \"Work\"} }|All { include_sensitive: false, excluded: {} }|true|/photos",
            "eca9de5e6ba249aa98e0aa035009fcab861de6f9b669dc0fea8d372747ad9b07",
        ),
    ];
    for (tweak, text, fingerprint) in pinned {
        let config = config(tweak);
        assert_eq!(config.plan_fingerprint_text(), text);
        assert_eq!(config.plan_fingerprint(), fingerprint);
    }
}

/// The metadata pass in builds without XMP support, which write embedded
/// metadata into JPEG and TIFF files with little_exif alone.
#[cfg(not(feature = "xmp"))]
mod metadata_pass_without_xmp {
    use super::*;
    use crate::download::metadata_pass::{CaptureTimestampRepair, MetadataFlags, Settings};
    use crate::sync_core::state::{FileState, MetadataBacklog};

    /// #1352: a JPEG whose EXIF stores `SceneType` as a SHORT, which
    /// little_exif rejects. Pre-seeded state: none; the destination starts
    /// empty. Without XMP Toolkit kei cannot write into that EXIF, so it
    /// downloads the photo, refuses the write once and leaves the file
    /// exactly as downloaded. Later syncs count it as refused and do not
    /// retry it; a change in iCloud tries once more, with the same result.
    #[tokio::test]
    async fn exif_little_exif_rejects_is_refused_once_and_left_as_downloaded() {
        fn embed(config: &mut CoreConfig) {
            config.metadata = Some(Settings {
                embed: MetadataFlags::CAPTURE_DATE
                    | MetadataFlags::LOCATION
                    | MetadataFlags::RATING
                    | MetadataFlags::DESCRIPTION,
                sidecar: MetadataFlags::empty(),
                repair: CaptureTimestampRepair::Preserve,
                temp_suffix: ".kei-part".into(),
            });
        }
        let record = |on: bool| {
            with_fields(
                located("A1", "M1"),
                json!({
                    "isFavorite": {"value": i64::from(on)},
                    "extendedDescEnc": {"value": "Beach day", "type": "STRING"}
                }),
            )
        };
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(embed);
        let original = crate::test_helpers::jpeg_with_short_scene_type();
        let m1 = h.master("M1", "IMG_0001.JPG", &original).await;
        h.push(m1);
        h.push(record(true));
        let relative = "2023/IMG_0001.JPG";

        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(first.zones[0].drain.downloaded, 1);
        let m = first.zones[0].metadata;
        assert_eq!((m.written, m.failed, m.refused), (0, 0, 1), "{first:?}");
        assert_eq!(h.file(relative).unwrap(), original);
        assert_eq!(
            recorded(&h, relative).await,
            (Some(sha256_hex(&original)), FileState::Done)
        );
        assert_eq!(
            backlog(&h).await,
            MetadataBacklog {
                owed: 0,
                refused: 1
            }
        );

        let before = snapshot(&h.photos());
        for _ in 0..2 {
            let again = h.run().await;
            let m = again.zones[0].metadata;
            assert_eq!((m.written, m.failed, m.refused), (0, 0, 1), "{again:?}");
            assert_eq!(snapshot(&h.photos()), before);
        }

        h.push(record(false));
        let changed = h.run().await;
        let m = changed.zones[0].metadata;
        assert_eq!((m.written, m.failed, m.refused), (0, 0, 1), "{changed:?}");
        assert_eq!(snapshot(&h.photos()), before);
        assert_eq!(
            backlog(&h).await,
            MetadataBacklog {
                owed: 0,
                refused: 1
            }
        );
    }

    async fn backlog(h: &Harness) -> MetadataBacklog {
        super::metadata::backlog(&h.state().await, vec!["PrimarySync".into()])
            .await
            .unwrap()
    }
}
