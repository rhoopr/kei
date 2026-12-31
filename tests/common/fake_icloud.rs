//! A local fake iCloud and a fixture that runs the real `kei` binary
//! against it, for the process-kill tests, the benchmark and offline tests of
//! whole commands.
//!
//! Downloads need the `__test_kill_points` feature, which lets download URLs
//! point at the local server; commands that download nothing run without it.
//! Authentication is a saved session and a fresh
//! validation cache naming the local server as the CloudKit endpoint, so no
//! sign-in is attempted. Include it with
//! `#[path = "common/fake_icloud.rs"] mod fake_icloud;` beside `mod common;`.

#![allow(dead_code, reason = "each test target uses part of the fixture")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

pub const USERNAME: &str = "kill-test@example.invalid";
pub const ZONE: &str = "PrimarySync";
/// 2023-11-14 UTC.
pub const CAPTURED_MS: i64 = 1_700_000_000_000;

#[derive(Clone)]
pub struct Photo {
    pub name: String,
    pub filename: String,
    pub item_type: &'static str,
    pub bytes: Vec<u8>,
    /// iCloud removed the photo for good: its page only says so.
    pub removed: bool,
}

pub fn corpus(file: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data/media")
            .join(file),
    )
    .unwrap()
}

/// The `fileChecksum` iCloud gives a file holding `bytes`.
pub fn icloud_checksum(bytes: &[u8]) -> String {
    let hash = Sha1::new_with_prefix(b"com.apple.XattrObjectSalt\0com.apple.DataObjectSalt\0")
        .chain_update(bytes)
        .finalize();
    base64::engine::general_purpose::STANDARD.encode([&[0x01], hash.as_slice()].concat())
}

pub fn photo(name: &str, filename: &str, file: &str) -> Photo {
    let item_type = match file.rsplit('.').next() {
        Some("heic") => "public.heic",
        Some("png") => "public.png",
        _ => "public.jpeg",
    };
    Photo {
        name: name.to_owned(),
        filename: filename.to_owned(),
        item_type,
        bytes: corpus(file),
        removed: false,
    }
}

/// A JPEG of exactly `size` bytes: a corpus JPEG padded with zeros after
/// its end, and `name` written into the padding so every photo's bytes
/// differ. `size` is at least the corpus file's length plus the name's.
pub fn jpeg_of_size(name: &str, filename: &str, size: usize) -> Photo {
    let mut bytes = corpus("pattern.jpg");
    bytes.extend_from_slice(name.as_bytes());
    bytes.resize(size.max(bytes.len()), 0);
    Photo {
        name: name.to_owned(),
        filename: filename.to_owned(),
        item_type: "public.jpeg",
        bytes,
        removed: false,
    }
}

/// What the fake has served, for assertions on repeat work.
#[derive(Default)]
pub struct Served {
    pub media: BTreeMap<String, usize>,
    /// The `Range` header of each media request, in order.
    pub ranges: Vec<Option<String>>,
    pub lookups: usize,
    pub positions: Vec<Option<String>>,
    pub unexpected: Vec<String>,
    /// Requests by endpoint, such as `changes/zone` or `media`.
    pub requests: BTreeMap<&'static str, usize>,
    /// When the last page of the listing was served.
    pub last_page_at: Option<Instant>,
}

/// The endpoint a request went to, for [`Served::requests`].
fn endpoint(request: &Request) -> &'static str {
    let path = request.url.path();
    let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
    if path.starts_with("/media/") {
        "media"
    } else if body.pointer("/query/recordType").and_then(Value::as_str)
        == Some("CheckIndexingState")
    {
        "indexing"
    } else {
        [
            "zones/list",
            "changes/database",
            "changes/zone",
            "records/lookup",
            "records/query/batch",
            "records/query",
        ]
        .into_iter()
        .find(|endpoint| path.ends_with(endpoint))
        .unwrap_or("other")
    }
}

/// One zone, `page_size` record pairs (master and asset) per listing page. A new
/// version of a photo is a later page with the same record names; lookups
/// and downloads serve the latest version.
#[derive(Clone)]
pub struct FakeICloud {
    pub base: String,
    pub photos: Arc<Mutex<Vec<Photo>>>,
    pub served: Arc<Mutex<Served>>,
    /// Photo versions per listing page.
    pub page_size: usize,
    /// While a test holds this, media requests are counted but not answered.
    pub media_gate: Arc<Mutex<()>>,
}

impl FakeICloud {
    /// The latest version of the photo called `name`.
    pub fn latest(&self, name: &str) -> Option<Photo> {
        let photos = self.photos.lock().unwrap();
        photos
            .iter()
            .rev()
            .find(|photo| photo.name == name)
            .cloned()
    }

    /// How many photos there are, counting each version once.
    pub fn photo_count(&self) -> usize {
        distinct_photos(&self.photos.lock().unwrap())
    }

    /// List a new version of `name` with these bytes on the next page.
    pub fn new_version(&self, name: &str, bytes: Vec<u8>) {
        let mut photo = self.latest(name).unwrap();
        photo.bytes = bytes;
        self.photos.lock().unwrap().push(photo);
    }

    /// Remove `name` for good: the next page says so.
    pub fn remove(&self, name: &str) {
        let mut photo = self.latest(name).unwrap();
        photo.removed = true;
        self.photos.lock().unwrap().push(photo);
    }

    /// List `name` no more, not even as removed, as iCloud does in a later
    /// listing from the start.
    pub fn forget(&self, name: &str) {
        self.photos
            .lock()
            .unwrap()
            .retain(|photo| photo.name != name);
    }

    pub fn records(&self, photo: &Photo) -> [Value; 2] {
        let zone = json!({"zoneName": ZONE, "ownerRecordName": "_defaultOwner"});
        if photo.removed {
            let gone = |name: String| json!({"recordName": name, "zoneID": zone, "deleted": true});
            return [
                gone(format!("{}-master", photo.name)),
                gone(photo.name.clone()),
            ];
        }
        let checksum = icloud_checksum(&photo.bytes);
        [
            json!({"recordName": format!("{}-master", photo.name), "recordType": "CPLMaster", "zoneID": zone,
            "fields": {
                "filenameEnc": {"value": photo.filename, "type": "STRING"},
                "itemType": {"value": photo.item_type},
                "resOriginalRes": {"value": {
                    "size": photo.bytes.len(), "fileChecksum": checksum,
                    "downloadURL": format!("{}/media/{}", self.base, photo.name)
                }},
                "resOriginalFileType": {"value": photo.item_type}
            }}),
            json!({"recordName": photo.name, "recordType": "CPLAsset", "zoneID": zone,
            "fields": {
                "masterRef": {"value": {"recordName": format!("{}-master", photo.name), "zoneID": zone}, "type": "REFERENCE"},
                "assetDate": {"value": CAPTURED_MS, "type": "TIMESTAMP"},
                "addedDate": {"value": CAPTURED_MS, "type": "TIMESTAMP"},
                "isFavorite": {"value": 1}
            }}),
        ]
    }

    pub fn cloudkit(&self, request: &Request) -> Value {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let path = request.url.path();
        let kind = body.pointer("/query/recordType").and_then(Value::as_str);
        let zone = json!({"zoneName": ZONE, "ownerRecordName": "_defaultOwner"});
        // Locked in this order everywhere: photos, then served.
        let photos = self.photos.lock().unwrap();
        let mut served = self.served.lock().unwrap();
        if path.ends_with("/zones/list") {
            let zones = if path.contains("/private/") {
                vec![json!({"zoneID": zone})]
            } else {
                vec![]
            };
            json!({"zones": zones})
        } else if path.ends_with("/changes/database") {
            json!({"syncToken": "database-cursor", "moreComing": false, "zones": []})
        } else if kind == Some("CheckIndexingState") {
            json!({"records": [{"fields": {"state": {"value": "FINISHED"}}}]})
        } else if path.ends_with("/changes/zone") {
            let position = body
                .pointer("/zones/0/syncToken")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            served.positions.push(position.clone());
            let start = position
                .as_deref()
                .and_then(|token| token.strip_prefix("page-"))
                .map_or(0, |n| n.parse::<usize>().unwrap());
            let end = (start + self.page_size).min(photos.len());
            let records: Vec<Value> = photos
                .get(start..end)
                .unwrap_or_default()
                .iter()
                .flat_map(|photo| self.records(photo))
                .collect();
            if end == photos.len() {
                served.last_page_at = Some(Instant::now());
            }
            json!({"zones": [{"zoneID": zone, "records": records,
                "syncToken": format!("page-{end}"), "moreComing": end < photos.len()}]})
        } else if path.ends_with("/records/lookup") {
            served.lookups += 1;
            let names: Vec<&str> = body["records"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|record| record["recordName"].as_str())
                .collect();
            // One pass over the photos, latest version first, so a large
            // library is not walked once per name.
            let wanted: std::collections::BTreeSet<&str> = names.iter().copied().collect();
            let mut found: BTreeMap<String, Value> = BTreeMap::new();
            for photo in photos.iter().rev() {
                let master = format!("{}-master", photo.name);
                if !wanted.contains(photo.name.as_str()) && !wanted.contains(master.as_str()) {
                    continue;
                }
                for record in self.records(photo) {
                    let name = record["recordName"].as_str().unwrap().to_owned();
                    found.entry(name).or_insert(record);
                }
            }
            let records: Vec<Value> = names
                .iter()
                .map(|name| {
                    found.get(*name).cloned().unwrap_or_else(|| {
                        json!({"recordName": name, "zoneID": zone, "serverErrorCode": "NOT_FOUND"})
                    })
                })
                .collect();
            json!({"records": records})
        } else if path.ends_with("/internal/records/query/batch") {
            let count = distinct_photos(&photos);
            json!({"batch": [{"records": [{"fields": {"itemCount": {"value": count}}}]}]})
        } else if path.ends_with("/records/query") {
            json!({"records": []})
        } else {
            served.unexpected.push(path.to_owned());
            json!({})
        }
    }
}

impl Respond for FakeICloud {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        *self
            .served
            .lock()
            .unwrap()
            .requests
            .entry(endpoint(request))
            .or_default() += 1;
        if let Some(name) = request.url.path().strip_prefix("/media/") {
            drop(self.media_gate.lock().unwrap());
            let latest = self.latest(name);
            let mut served = self.served.lock().unwrap();
            *served.media.entry(name.to_owned()).or_default() += 1;
            let range = request
                .headers
                .get("range")
                .and_then(|value| value.to_str().ok())
                .map(ToOwned::to_owned);
            served.ranges.push(range.clone());
            let Some(photo) = latest else {
                return ResponseTemplate::new(404);
            };
            // Like iCloud's CDN, answer `bytes=N-` with the rest of the file.
            let start = range
                .as_deref()
                .and_then(|range| range.strip_prefix("bytes="))
                .and_then(|range| range.strip_suffix('-'))
                .and_then(|start| start.parse::<usize>().ok());
            return match start {
                Some(start) if start < photo.bytes.len() => ResponseTemplate::new(206)
                    .insert_header(
                        "Content-Range",
                        format!(
                            "bytes {start}-{}/{}",
                            photo.bytes.len() - 1,
                            photo.bytes.len()
                        )
                        .as_str(),
                    )
                    .set_body_bytes(photo.bytes[start..].to_vec()),
                _ => ResponseTemplate::new(200).set_body_bytes(photo.bytes.clone()),
            };
        }
        ResponseTemplate::new(200).set_body_json(self.cloudkit(request))
    }
}

/// How many photos there are, counting each version once.
pub fn distinct_photos(photos: &[Photo]) -> usize {
    let names: std::collections::BTreeSet<_> =
        photos.iter().map(|photo| photo.name.as_str()).collect();
    names.len()
}

/// The fingerprint of the synthetic iCloud account the validation cache names.
pub fn provider_key() -> String {
    crate::common::fingerprint(
        "authenticated-provider-v1",
        &["com", "synthetic-kill-test-provider"],
    )
}

/// The account namespace kei uses for file names, for the com realm.
pub fn namespace(username: &str) -> String {
    crate::common::account_namespace(username, "com")
}

pub struct Fixture {
    pub _root: tempfile::TempDir,
    pub data: PathBuf,
    pub photos_dir: PathBuf,
    pub config: PathBuf,
    /// The password file and metadata setting the config is written with.
    pub password: PathBuf,
    pub metadata: bool,
    pub marker: PathBuf,
    pub fake: FakeICloud,
    pub _server: MockServer,
    /// Replace files as on a Linux filesystem that cannot swap two files.
    pub move_aside: bool,
    /// `[download].threads` in the config.
    pub threads: usize,
}

/// How [`Fixture::with`] sets up the fake and the config.
pub struct Options {
    /// Embed the rating, so the metadata pass runs.
    pub metadata: bool,
    /// `[download].threads`.
    pub threads: usize,
    /// Photo versions per listing page.
    pub page_size: usize,
}

impl Fixture {
    /// One photo version per listing page and one download at a time, so a
    /// kill point is reached at a known step.
    pub async fn new(photos: Vec<Photo>, metadata: bool) -> Self {
        Self::with(
            photos,
            Options {
                metadata,
                threads: 1,
                page_size: 1,
            },
        )
        .await
    }

    pub async fn with(photos: Vec<Photo>, options: Options) -> Self {
        let Options {
            metadata,
            threads,
            page_size,
        } = options;
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let photos_dir = root.path().join("photos");
        std::fs::create_dir_all(&data).unwrap();
        let server = MockServer::start().await;
        let fake = FakeICloud {
            base: server.uri(),
            photos: Arc::new(Mutex::new(photos)),
            served: Arc::default(),
            page_size,
            media_gate: Arc::default(),
        };
        Mock::given(method("POST"))
            .respond_with(fake.clone())
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .respond_with(fake.clone())
            .mount(&server)
            .await;
        let namespace = namespace(USERNAME);
        std::fs::write(
            data.join(format!("{namespace}.session")),
            br#"{"session_token":"synthetic-session"}"#,
        )
        .unwrap();
        let password = root.path().join("empty-password");
        std::fs::write(&password, "").unwrap();
        let fixture = Self {
            marker: root.path().join("kill-point-reached"),
            config: root.path().join("kei.toml"),
            _root: root,
            data,
            photos_dir,
            password,
            metadata,
            fake,
            _server: server,
            move_aside: false,
            threads,
        };
        fixture.write_config();
        fixture.refresh_validation();
        fixture
    }

    /// Write the config, with `photos_dir` as the download folder.
    pub fn write_config(&self) {
        let metadata = if self.metadata {
            "[metadata]\nembed = [\"rating\"]\n"
        } else {
            ""
        };
        std::fs::write(
            &self.config,
            format!(
                "config_version = 2\n[auth]\nusername = {}\npassword_file = {}\n\
                 [download]\ndirectory = {}\nthreads = {}\n\
                 [ui]\nfriendly = false\nprogress_bar = false\n{metadata}",
                crate::common::toml_string(USERNAME),
                crate::common::toml_string(self.password.to_str().unwrap()),
                crate::common::toml_string(self.photos_dir.to_str().unwrap()),
                self.threads,
            ),
        )
        .unwrap();
    }

    /// The state file, and the previous release's state file beside it.
    pub fn state_path(&self) -> PathBuf {
        self.data.join(format!("{}.sync.db", namespace(USERNAME)))
    }

    pub fn legacy_path(&self) -> PathBuf {
        self.data.join(format!("{}.db", namespace(USERNAME)))
    }

    /// Replace the state with a previous release's state file recording the
    /// copies the state records now, as `kei migrate-state` leaves it bound
    /// to this account.
    pub fn downgrade_to_previous_release(&self) {
        let rows = self.rows();
        let state = self.state_path();
        for suffix in ["", "-wal", "-shm"] {
            let mut path = state.clone().into_os_string();
            path.push(suffix);
            let _ = std::fs::remove_file(path);
        }
        let conn = Connection::open(self.legacy_path()).unwrap();
        conn.execute_batch(include_str!("../data/released-v0240-schema.sql"))
            .unwrap();
        conn.execute_batch(
            "CREATE TABLE account_owner (singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                 version INTEGER NOT NULL, account_key TEXT NOT NULL, provider_key TEXT NOT NULL);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO account_owner VALUES (1, 1, ?1, ?2)",
            rusqlite::params![namespace(USERNAME), provider_key()],
        )
        .unwrap();
        for row in &rows {
            let photo = self
                .fake
                .photos
                .lock()
                .unwrap()
                .iter()
                .find(|photo| row.path.ends_with(&photo.filename))
                .cloned()
                .unwrap();
            let checksum = icloud_checksum(&photo.bytes);
            let local = self.photos_dir.join(&row.path);
            conn.execute(
                "INSERT INTO assets(library, id, version_size, checksum, filename, created_at,
                     size_bytes, media_type, status, local_path, last_seen_at, local_checksum,
                     download_checksum)
                 VALUES (?1, ?2, 'original', ?3, ?4, 1000, ?5, 'photo', 'downloaded', ?6, 1000,
                     ?7, ?7)",
                rusqlite::params![
                    ZONE,
                    photo.name,
                    checksum,
                    photo.filename,
                    photo.bytes.len() as i64,
                    local.to_str().unwrap(),
                    sha256_hex(&photo.bytes),
                ],
            )
            .unwrap();
        }
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    }

    /// A validation cache younger than kei's grace period, naming the local
    /// server as the CloudKit endpoint, so kei skips Apple's sign-in.
    pub fn refresh_validation(&self) {
        std::fs::write(
            self.data.join(format!("{}.cache", namespace(USERNAME))),
            serde_json::to_vec(&json!({
                "validated_at": jiff::Timestamp::now().as_second(),
                "account_data": {
                    "dsInfo": {"dsid": "synthetic-kill-test-provider"},
                    "webservices": {"ckdatabasews": {"url": self.fake.base}}
                }
            }))
            .unwrap(),
        )
        .unwrap();
    }

    pub fn command_for(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kei"));
        for (key, _) in std::env::vars_os() {
            let key = key.to_string_lossy();
            if key.starts_with("KEI_") || key.starts_with("ICLOUD_") || key == "RUST_LOG" {
                command.env_remove(key.as_ref());
            }
        }
        if self.move_aside {
            command.env("KEI_TEST_FORCE_MOVE_ASIDE", "1");
        }
        command
            .env("KEI_DATA_DIR", &self.data)
            .args(["--config", self.config.to_str().unwrap()])
            .args(args)
            .stdin(Stdio::null());
        command
    }

    /// Run `kei sync` to the end and require success.
    pub fn sync(&self) -> String {
        self.run(&["sync"])
    }

    /// Run kei with `args` to the end and require success.
    pub fn run(&self, args: &[&str]) -> String {
        self.refresh_validation();
        let output = self.command_for(args).output().unwrap();
        let text = format!(
            "status={:?}\nstdout={}\nstderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{text}");
        text
    }

    /// Run `kei sync` until it reaches `point`, then kill it.
    ///
    /// kei's output goes to files, never to a pipe nobody reads while the
    /// test waits: a full pipe would block kei on a log write before it
    /// reaches the point. `ready` is checked while kei waits at the point,
    /// before the kill.
    pub fn kill_at(&self, point: &str, ready: impl Fn(&Self) -> bool) {
        self.kill_running(&["sync"], point, ready);
    }

    /// Run kei with `args` until it reaches `point`, then kill it.
    pub fn kill_running(&self, args: &[&str], point: &str, ready: impl Fn(&Self) -> bool) {
        self.refresh_validation();
        let dir = self.marker.parent().unwrap();
        let (stdout, stderr) = (dir.join("killed-run.stdout"), dir.join("killed-run.stderr"));
        let mut child = self
            .command_for(args)
            .env("KEI_TEST_KILL_AT", point)
            .env("KEI_TEST_KILL_MARKER", &self.marker)
            .stdout(std::fs::File::create(&stdout).unwrap())
            .stderr(std::fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        let output = || {
            format!(
                "stdout={}\nstderr={}",
                std::fs::read_to_string(&stdout).unwrap_or_default(),
                std::fs::read_to_string(&stderr).unwrap_or_default()
            )
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        while !(self.marker.exists() && ready(self)) {
            if let Some(status) = child.try_wait().unwrap() {
                panic!(
                    "kei exited with {status} before reaching {point}: {}",
                    output()
                );
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("kei did not reach {point} in time: {}", output());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // SIGKILL on Unix, TerminateProcess on Windows.
        child.kill().unwrap();
        let status = child.wait().unwrap();
        assert!(!status.success(), "kei was killed at {point}");
        std::fs::remove_file(&self.marker).unwrap();
    }

    pub fn state(&self) -> Connection {
        Connection::open_with_flags(
            self.state_path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }

    /// A `kv` value from the state.
    pub fn kv(&self, key: &str) -> Option<String> {
        use rusqlite::OptionalExtension as _;
        self.state()
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
            .unwrap()
    }

    /// Every copy row: path, state, recorded SHA-256, pending receipt and
    /// temporary-file receipt.
    pub fn rows(&self) -> Vec<Row> {
        let conn = self.state();
        let mut statement = conn
            .prepare(
                "SELECT path, state, sha256, pending_sha, meta_hash, meta_temp FROM files
                 WHERE wanted = 1 ORDER BY path",
            )
            .unwrap();
        statement
            .query_map([], |row| {
                Ok(Row {
                    path: row.get(0)?,
                    state: row.get(1)?,
                    sha256: row.get(2)?,
                    pending_sha: row.get(3)?,
                    meta_hash: row.get(4)?,
                    meta_temp: row.get(5)?,
                })
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    pub fn files(&self) -> BTreeMap<String, Vec<u8>> {
        crate::common::walkdir(&self.photos_dir)
            .into_iter()
            .map(|path| {
                let relative = path
                    .strip_prefix(&self.photos_dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                (relative, std::fs::read(&path).unwrap())
            })
            .collect()
    }

    pub fn media_requests(&self) -> usize {
        self.fake.served.lock().unwrap().media.values().sum()
    }

    pub fn take_positions(&self) -> Vec<Option<String>> {
        std::mem::take(&mut self.fake.served.lock().unwrap().positions)
    }

    /// After a normal run: every wanted row is saved, its file holds the bytes
    /// the row records, no receipt is left and nothing else is in the download
    /// folder. A download's temporary file is taken up again and is gone once
    /// its copy is saved; a metadata rewrite's temporary file the killed run
    /// left is removed from its receipt.
    pub fn assert_settled(&self) -> BTreeMap<String, Vec<u8>> {
        let files = self.files();
        let rows = self.rows();
        assert_eq!(rows.len(), self.fake.photo_count(), "{rows:?}");
        for row in &rows {
            assert_eq!(row.state, "done", "{row:?}");
            assert_eq!(row.pending_sha, None, "{row:?}");
            assert_eq!(row.meta_temp, None, "{row:?}");
            let bytes = files
                .get(&row.path)
                .unwrap_or_else(|| panic!("{} is recorded but missing", row.path));
            assert_eq!(row.sha256.as_deref(), Some(sha256_hex(bytes).as_str()));
        }
        let recorded: Vec<&String> = rows.iter().map(|row| &row.path).collect();
        let present: Vec<&String> = files.keys().collect();
        assert_eq!(present, recorded, "only recorded copies are on disk");
        assert!(
            self.fake.served.lock().unwrap().unexpected.is_empty(),
            "{:?}",
            self.fake.served.lock().unwrap().unexpected
        );
        files
    }

    /// An unchanged repeat run downloads and looks up nothing and leaves every
    /// file as it was.
    pub fn assert_quiet_repeat(&self, settled: &BTreeMap<String, Vec<u8>>) {
        let times = self.modified_times();
        let media = self.media_requests();
        let lookups = self.fake.served.lock().unwrap().lookups;
        let before = self.requests();
        self.sync();
        let grew: Vec<&str> = self
            .requests()
            .into_iter()
            .filter(|(endpoint, count)| before.get(endpoint) != Some(count))
            .map(|(endpoint, _)| endpoint)
            .collect();
        assert!(
            grew.iter()
                .all(|endpoint| !matches!(*endpoint, "media" | "records/lookup" | "other")),
            "a repeat run only reads the listing and the library's state: {grew:?}"
        );
        assert_eq!(
            self.media_requests(),
            media,
            "a repeat run downloads nothing"
        );
        assert_eq!(
            self.fake.served.lock().unwrap().lookups,
            lookups,
            "a repeat run looks nothing up"
        );
        assert_eq!(&self.assert_settled(), settled);
        assert_eq!(self.modified_times(), times);
    }

    /// Requests served so far, by endpoint.
    pub fn requests(&self) -> BTreeMap<&'static str, usize> {
        self.fake.served.lock().unwrap().requests.clone()
    }

    pub fn modified_times(&self) -> Vec<std::time::SystemTime> {
        crate::common::walkdir(&self.photos_dir)
            .iter()
            .map(|path| std::fs::metadata(path).unwrap().modified().unwrap())
            .collect()
    }

    /// The latest version of the photo called `name`.
    pub fn photo(&self, name: &str) -> Photo {
        self.fake.latest(name).unwrap()
    }
}

#[derive(Debug, PartialEq)]
#[allow(
    dead_code,
    reason = "fields are read through Debug in failure messages"
)]
pub struct Row {
    pub path: String,
    pub state: String,
    pub sha256: Option<String>,
    pub pending_sha: Option<String>,
    pub meta_hash: Option<String>,
    pub meta_temp: Option<String>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
