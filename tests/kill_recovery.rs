//! Process-kill recovery: the real `kei sync` binary against a local fake
//! iCloud, stopped with SIGKILL (TerminateProcess on Windows) at named points,
//! then run again normally.
//!
//! Built only with the `__test_kill_points` feature, which adds the named points
//! (`src/kill_point.rs`) and lets download URLs point at the local server.
//! Authentication is a saved session and a fresh validation cache naming the
//! local server as the CloudKit endpoint, so no login is attempted.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::print_stderr,
    reason = "test fixtures use panics and controlled numeric conversions"
)]

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const USERNAME: &str = "kill-test@example.invalid";
const ZONE: &str = "PrimarySync";
/// 2023-11-14 UTC.
const CAPTURED_MS: i64 = 1_700_000_000_000;

#[derive(Clone)]
struct Photo {
    name: &'static str,
    filename: &'static str,
    item_type: &'static str,
    bytes: Vec<u8>,
}

fn corpus(file: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data/media")
            .join(file),
    )
    .unwrap()
}

fn photo(name: &'static str, filename: &'static str, file: &str) -> Photo {
    let item_type = match file.rsplit('.').next() {
        Some("heic") => "public.heic",
        Some("png") => "public.png",
        _ => "public.jpeg",
    };
    Photo {
        name,
        filename,
        item_type,
        bytes: corpus(file),
    }
}

/// What the fake has served, for assertions on repeat work.
#[derive(Default)]
struct Served {
    media: BTreeMap<String, usize>,
    /// The `Range` header of each media request, in order.
    ranges: Vec<Option<String>>,
    lookups: usize,
    positions: Vec<Option<String>>,
    unexpected: Vec<String>,
}

/// One zone, one record pair (master and asset) per listing page. A new
/// version of a photo is a later page with the same record names; lookups
/// and downloads serve the latest version.
#[derive(Clone)]
struct FakeICloud {
    base: String,
    photos: Arc<Mutex<Vec<Photo>>>,
    served: Arc<Mutex<Served>>,
}

impl FakeICloud {
    /// The latest version of the photo called `name`.
    fn latest(&self, name: &str) -> Option<Photo> {
        let photos = self.photos.lock().unwrap();
        photos
            .iter()
            .rev()
            .find(|photo| photo.name == name)
            .cloned()
    }

    /// How many photos there are, counting each version once.
    fn photo_count(&self) -> usize {
        let photos = self.photos.lock().unwrap();
        let names: std::collections::BTreeSet<_> = photos.iter().map(|photo| photo.name).collect();
        names.len()
    }

    /// List a new version of `name` with these bytes on the next page.
    fn new_version(&self, name: &str, bytes: Vec<u8>) {
        let mut photo = self.latest(name).unwrap();
        photo.bytes = bytes;
        self.photos.lock().unwrap().push(photo);
    }

    fn records(&self, photo: &Photo) -> [Value; 2] {
        let zone = json!({"zoneName": ZONE, "ownerRecordName": "_defaultOwner"});
        let checksum =
            base64::engine::general_purpose::STANDARD.encode(Sha256::digest(&photo.bytes));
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

    fn cloudkit(&self, request: &Request) -> Value {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let path = request.url.path();
        let kind = body.pointer("/query/recordType").and_then(Value::as_str);
        let zone = json!({"zoneName": ZONE, "ownerRecordName": "_defaultOwner"});
        let photos = self.photos.lock().unwrap().clone();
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
            let records = photos
                .get(start)
                .map(|photo| self.records(photo).to_vec())
                .unwrap_or_default();
            let end = (start + 1).min(photos.len());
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
            let records: Vec<Value> = names
                .iter()
                .map(|name| {
                    photos
                        .iter()
                        .rev()
                        .flat_map(|photo| self.records(photo))
                        .find(|record| record["recordName"] == *name)
                        .unwrap_or_else(|| {
                            json!({"recordName": name, "zoneID": zone, "serverErrorCode": "NOT_FOUND"})
                        })
                })
                .collect();
            json!({"records": records})
        } else if path.ends_with("/internal/records/query/batch") {
            let count = photos
                .iter()
                .map(|photo| photo.name)
                .collect::<std::collections::BTreeSet<_>>()
                .len();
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
        if let Some(name) = request.url.path().strip_prefix("/media/") {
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

/// The fingerprint of the synthetic iCloud account the validation cache names.
fn provider_key() -> String {
    let mut hash = Sha256::new();
    hash.update(b"authenticated-provider-v1");
    for value in ["com", "synthetic-kill-test-provider"] {
        hash.update(value.len().to_string().as_bytes());
        hash.update(b":");
        hash.update(value.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

/// The account namespace kei uses for file names, for the com realm.
fn namespace(username: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"configured-account-v1");
    for value in ["com", username] {
        hash.update(value.len().to_string().as_bytes());
        hash.update(b":");
        hash.update(value.as_bytes());
    }
    format!("account-v1-{:x}", hash.finalize())
}

struct Fixture {
    _root: tempfile::TempDir,
    data: PathBuf,
    photos_dir: PathBuf,
    config: PathBuf,
    /// The password file and metadata setting the config is written with.
    password: PathBuf,
    metadata: bool,
    marker: PathBuf,
    fake: FakeICloud,
    _server: MockServer,
    /// Replace files as on a Linux filesystem that cannot swap two files.
    move_aside: bool,
}

impl Fixture {
    async fn new(photos: Vec<Photo>, metadata: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let photos_dir = root.path().join("photos");
        std::fs::create_dir_all(&data).unwrap();
        let server = MockServer::start().await;
        let fake = FakeICloud {
            base: server.uri(),
            photos: Arc::new(Mutex::new(photos)),
            served: Arc::default(),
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
        };
        fixture.write_config();
        fixture.refresh_validation();
        fixture
    }

    /// Write the config, with `photos_dir` as the download folder.
    fn write_config(&self) {
        let metadata = if self.metadata {
            "[metadata]\nembed = [\"rating\"]\n"
        } else {
            ""
        };
        std::fs::write(
            &self.config,
            format!(
                "config_version = 2\n[auth]\nusername = {}\npassword_file = {}\n\
                 [download]\ndirectory = {}\nthreads = 1\n\
                 [ui]\nfriendly = false\nprogress_bar = false\n{metadata}",
                common::toml_string(USERNAME),
                common::toml_string(self.password.to_str().unwrap()),
                common::toml_string(self.photos_dir.to_str().unwrap()),
            ),
        )
        .unwrap();
    }

    /// The state file, and the previous release's state file beside it.
    fn state_path(&self) -> PathBuf {
        self.data.join(format!("{}.sync.db", namespace(USERNAME)))
    }

    fn legacy_path(&self) -> PathBuf {
        self.data.join(format!("{}.db", namespace(USERNAME)))
    }

    /// Replace the state with a previous release's state file recording the
    /// copies the state records now, as `kei migrate-state` leaves it bound
    /// to this account.
    fn downgrade_to_previous_release(&self) {
        let rows = self.rows();
        let state = self.state_path();
        for suffix in ["", "-wal", "-shm"] {
            let mut path = state.clone().into_os_string();
            path.push(suffix);
            let _ = std::fs::remove_file(path);
        }
        let conn = Connection::open(self.legacy_path()).unwrap();
        conn.execute_batch(include_str!("data/released-v0240-schema.sql"))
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
                .find(|photo| row.path.ends_with(photo.filename))
                .cloned()
                .unwrap();
            let checksum =
                base64::engine::general_purpose::STANDARD.encode(Sha256::digest(&photo.bytes));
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
    fn refresh_validation(&self) {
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

    fn command_for(&self, args: &[&str]) -> Command {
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
    fn sync(&self) -> String {
        self.run(&["sync"])
    }

    /// Run kei with `args` to the end and require success.
    fn run(&self, args: &[&str]) -> String {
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
    fn kill_at(&self, point: &str, ready: impl Fn(&Self) -> bool) {
        self.kill_running(&["sync"], point, ready);
    }

    /// Run kei with `args` until it reaches `point`, then kill it.
    fn kill_running(&self, args: &[&str], point: &str, ready: impl Fn(&Self) -> bool) {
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

    fn state(&self) -> Connection {
        Connection::open_with_flags(
            self.state_path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }

    /// A `kv` value from the state.
    fn kv(&self, key: &str) -> Option<String> {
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
    fn rows(&self) -> Vec<Row> {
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

    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        common::walkdir(&self.photos_dir)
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

    fn media_requests(&self) -> usize {
        self.fake.served.lock().unwrap().media.values().sum()
    }

    fn take_positions(&self) -> Vec<Option<String>> {
        std::mem::take(&mut self.fake.served.lock().unwrap().positions)
    }

    /// After a normal run: every wanted row is saved, its file holds the bytes
    /// the row records, no receipt is left and nothing else is in the download
    /// folder. A download's temporary file is taken up again and is gone once
    /// its copy is saved; a metadata rewrite's temporary file the killed run
    /// left is removed from its receipt.
    fn assert_settled(&self) -> BTreeMap<String, Vec<u8>> {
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
    fn assert_quiet_repeat(&self, settled: &BTreeMap<String, Vec<u8>>) {
        let times = self.modified_times();
        let media = self.media_requests();
        let lookups = self.fake.served.lock().unwrap().lookups;
        self.sync();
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

    fn modified_times(&self) -> Vec<std::time::SystemTime> {
        common::walkdir(&self.photos_dir)
            .iter()
            .map(|path| std::fs::metadata(path).unwrap().modified().unwrap())
            .collect()
    }

    /// The latest version of the photo called `name`.
    fn photo(&self, name: &str) -> Photo {
        self.fake.latest(name).unwrap()
    }
}

#[derive(Debug)]
#[allow(
    dead_code,
    reason = "fields are read through Debug in failure messages"
)]
struct Row {
    path: String,
    state: String,
    sha256: Option<String>,
    pending_sha: Option<String>,
    meta_hash: Option<String>,
    meta_temp: Option<String>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn is_temporary(path: &str) -> bool {
    path.ends_with(".kei-tmp")
}

/// Killed while the body was being written: nothing is at the final path,
/// the next run resumes from the partial file with a `Range` request, and no
/// temporary file is left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_killed_mid_download_leaves_no_partial_copy() {
    let fixture = Fixture::new(
        vec![photo("still", "IMG_0001.HEIC", "icloud-still.heic")],
        false,
    )
    .await;
    tokio::task::spawn_blocking(move || {
        // Kill once the chunk kei wrote before stopping is on disk.
        fixture.kill_at("download-body-partly-written", |fixture| {
            fixture
                .files()
                .iter()
                .any(|(path, bytes)| is_temporary(path) && !bytes.is_empty())
        });
        let full = fixture.photo("still").bytes.clone();
        let files = fixture.files();
        assert_eq!(files.len(), 1, "{:?}", files.keys().collect::<Vec<_>>());
        let (staging, partial) = files.iter().next().unwrap();
        assert!(
            is_temporary(staging),
            "only the download's temporary file exists"
        );
        assert!(!partial.is_empty() && partial.len() < full.len());
        assert_eq!(
            partial[..],
            full[..partial.len()],
            "the partial is a prefix"
        );
        let resume_from = partial.len();
        let rows = fixture.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].state.as_str(), &rows[0].sha256),
            ("pending", &None)
        );

        fixture.sync();
        assert_eq!(
            fixture.fake.served.lock().unwrap().ranges,
            [None, Some(format!("bytes={resume_from}-"))],
            "the next run resumed from the partial file"
        );
        let settled = fixture.assert_settled();
        assert_eq!(settled.values().collect::<Vec<_>>(), [&full]);
        fixture.assert_quiet_repeat(&settled);
    })
    .await
    .unwrap();
}

/// Killed after the file was published but before its row was recorded: the
/// next run records the copy without replacing the file it finds, and the
/// copy that was still owed is saved too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_killed_after_publication_keeps_and_records_the_file() {
    let fixture = Fixture::new(
        vec![
            photo("one", "IMG_0001.JPG", "pattern.jpg"),
            photo("two", "IMG_0002.PNG", "pattern.png"),
        ],
        false,
    )
    .await;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("published-before-recorded", |_| true);
        let files = fixture.files();
        assert_eq!(files.len(), 1, "{:?}", files.keys().collect::<Vec<_>>());
        let (published, bytes) = files.iter().next().unwrap();
        assert!(!is_temporary(published));
        assert_eq!(bytes, &fixture.photo("one").bytes);
        let before = std::fs::metadata(fixture.photos_dir.join(published)).unwrap();
        assert!(
            fixture
                .rows()
                .iter()
                .all(|row| row.state == "pending" && row.sha256.is_none()),
            "{:?}",
            fixture.rows()
        );

        fixture.sync();
        let settled = fixture.assert_settled();
        assert_eq!(settled.len(), 2);
        assert_eq!(settled[published.as_str()], fixture.photo("one").bytes);
        let after = std::fs::metadata(fixture.photos_dir.join(published)).unwrap();
        assert_eq!(after.modified().unwrap(), before.modified().unwrap());
        // Only Unix exposes a stable file identity (the inode); the modified
        // time above is checked everywhere.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            assert_eq!(
                after.ino(),
                before.ino(),
                "the published file was not replaced"
            );
        }
        fixture.assert_quiet_repeat(&settled);
    })
    .await
    .unwrap();
}

/// Killed after the metadata receipt was written, before the rewrite was
/// published: the copy keeps kei's downloaded bytes, the next run removes
/// the full-size temporary file the killed run prepared, writes the metadata
/// once and records it, and nothing is taken for a local edit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_metadata_completes_after_restart_killed_after_a_metadata_receipt() {
    let fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "metadata.jpg")], true).await;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("metadata-receipt-written", |_| true);
        let downloaded = fixture.photo("one").bytes.clone();
        let rows = fixture.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].state, "done");
        assert_eq!(rows[0].sha256, Some(sha256_hex(&downloaded)));
        assert!(rows[0].pending_sha.is_some(), "the receipt is recorded");
        let (media, temporary): (Vec<_>, Vec<_>) = fixture
            .files()
            .into_iter()
            .partition(|(path, _)| !is_temporary(path));
        let media: Vec<Vec<u8>> = media.into_iter().map(|(_, bytes)| bytes).collect();
        assert_eq!(
            media,
            std::slice::from_ref(&downloaded),
            "the media is not rewritten yet"
        );
        // The prepared rewrite, a full-size copy, is beside the photo, and
        // the row recorded it with the bytes kei wrote.
        assert_eq!(temporary.len(), 1, "{temporary:?}");
        let (temp_path, temp_bytes) = &temporary[0];
        assert!(
            temp_path
                .rsplit('/')
                .next()
                .unwrap()
                .starts_with(".kei-metadata-"),
            "{temp_path}"
        );
        assert!(!temp_bytes.is_empty() && temp_bytes != &downloaded);
        assert_eq!(rows[0].pending_sha, Some(sha256_hex(temp_bytes)));
        let receipt: Value = serde_json::from_str(rows[0].meta_temp.as_deref().unwrap()).unwrap();
        assert_eq!(receipt["path"], json!(temp_path));
        assert_eq!(receipt["written"]["sha256"], json!(sha256_hex(temp_bytes)));
        assert_eq!(receipt["written"]["size"], json!(temp_bytes.len()));

        let media_before = fixture.media_requests();
        fixture.sync();
        assert_eq!(
            fixture.media_requests(),
            media_before,
            "nothing is downloaded again"
        );
        let settled = fixture.assert_settled();
        assert!(
            !fixture.photos_dir.join(temp_path).exists(),
            "the killed run's temporary file is removed"
        );
        let written = settled.values().next().unwrap();
        assert_ne!(written, &downloaded, "the rating was embedded");
        assert!(fixture.rows()[0].meta_hash.is_some());
        fixture.assert_quiet_repeat(&settled);
    })
    .await
    .unwrap();
}

/// Killed after an embedded rewrite was published, before it was recorded:
/// the next run recognises kei's own bytes from the receipt, records them and
/// does not mark the copy locally modified or write it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_metadata_completes_after_restart_killed_after_an_embedded_publish() {
    let fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "metadata.jpg")], true).await;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("embedded-published-before-recorded", |_| true);
        let downloaded = fixture.photo("one").bytes.clone();
        let files = fixture.files();
        assert_eq!(files.len(), 1, "{:?}", files.keys().collect::<Vec<_>>());
        let (path, published) = files.into_iter().next().unwrap();
        assert_ne!(published, downloaded, "the rewrite was published");
        let rows = fixture.rows();
        assert_eq!(rows[0].sha256, Some(sha256_hex(&downloaded)));
        assert_eq!(rows[0].pending_sha, Some(sha256_hex(&published)));

        let media_before = fixture.media_requests();
        fixture.sync();
        assert_eq!(
            fixture.media_requests(),
            media_before,
            "nothing is downloaded again"
        );
        let settled = fixture.assert_settled();
        // kei may write the same values into its own copy once more, since
        // the copy still holds the bytes it recorded; the copy is never
        // treated as a local edit.
        assert_ne!(
            settled[path.as_str()],
            downloaded,
            "the rating stays embedded"
        );
        fixture.assert_quiet_repeat(&settled);
    })
    .await
    .unwrap();
}

/// The file a replacement moves aside on a Linux filesystem that cannot
/// swap two files, such as NFS.
#[cfg(target_os = "linux")]
fn aside_name(name: &str) -> String {
    format!(".kei-moved-aside-{}", sha256_hex(name.as_bytes()))
}

/// On a filesystem that cannot swap two files, killed after the old version
/// was moved aside and before the new one was in place: nothing is at the
/// copy's path. The next run puts the old version back, removes the killed
/// run's temporary file, writes the metadata again and records it.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_metadata_completes_after_restart_killed_after_moving_the_old_version_aside() {
    let mut fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "metadata.jpg")], true).await;
    fixture.move_aside = true;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("replacement-moved-aside", |_| true);
        let downloaded = fixture.photo("one").bytes.clone();
        let files = fixture.files();
        let path = fixture.rows()[0].path.clone();
        assert!(!files.contains_key(&path), "{:?}", files.keys());
        let (folder, name) = path.rsplit_once('/').unwrap();
        let aside = format!("{folder}/{}", aside_name(name));
        assert_eq!(files.get(&aside), Some(&downloaded), "{:?}", files.keys());

        let media_before = fixture.media_requests();
        fixture.sync();
        assert_eq!(fixture.media_requests(), media_before);
        let settled = fixture.assert_settled();
        assert_ne!(
            settled[path.as_str()],
            downloaded,
            "the rating was embedded"
        );
        fixture.assert_quiet_repeat(&settled);
    })
    .await
    .unwrap();
}

/// On a filesystem that cannot swap two files, killed after the new version
/// was in place and before the old one was removed: the next run removes
/// the old version, which still holds the bytes the row recorded, and
/// records the new one.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_metadata_completes_after_restart_killed_before_removing_the_old_version() {
    let mut fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "metadata.jpg")], true).await;
    fixture.move_aside = true;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("replacement-installed", |_| true);
        let downloaded = fixture.photo("one").bytes.clone();
        let files = fixture.files();
        let rows = fixture.rows();
        let row = &rows[0];
        let published = files[&row.path].clone();
        assert_ne!(published, downloaded, "the rewrite was published");
        assert_eq!(row.pending_sha, Some(sha256_hex(&published)));
        let (folder, name) = row.path.rsplit_once('/').unwrap();
        let aside = format!("{folder}/{}", aside_name(name));
        assert_eq!(files.get(&aside), Some(&downloaded), "{:?}", files.keys());

        let media_before = fixture.media_requests();
        fixture.sync();
        assert_eq!(fixture.media_requests(), media_before);
        let settled = fixture.assert_settled();
        // As after any interrupted embedded write, kei may write the same
        // values once more; the copy is never taken for a local edit.
        assert_ne!(
            settled[row.path.as_str()],
            downloaded,
            "the rating stays embedded"
        );
        fixture.assert_quiet_repeat(&settled);
    })
    .await
    .unwrap();
}

/// Killed between two pages of the first listing: the next run resumes from
/// the saved page instead of listing from the start, and saves every copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_killed_between_listing_pages() {
    let fixture = Fixture::new(
        vec![
            photo("one", "IMG_0001.JPG", "pattern.jpg"),
            photo("two", "IMG_0002.PNG", "pattern.png"),
            photo("three", "IMG_0003.HEIC", "pattern.heic"),
        ],
        false,
    )
    .await;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("listing-page-committed", |_| true);
        assert_eq!(fixture.take_positions(), [None]);
        assert!(
            fixture.files().is_empty(),
            "downloads come after the listing"
        );
        let position: String = fixture
            .state()
            .query_row(
                "SELECT position FROM zones WHERE zone = ?1",
                [ZONE],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            position, "page-1",
            "the first page was saved with its position"
        );

        fixture.sync();
        assert_eq!(
            fixture.take_positions(),
            [Some("page-1".to_owned()), Some("page-2".to_owned())],
            "the listing resumed from the saved page"
        );
        let settled = fixture.assert_settled();
        assert_eq!(settled.len(), 3);
        fixture.assert_quiet_repeat(&settled);
    })
    .await
    .unwrap();
}

/// Killed while the first sync was creating its state, after the account was
/// recorded and before the file was put in place: nothing is at the state
/// path, so the next run creates the state again instead of refusing it as
/// another Apple ID's, and saves every copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_killed_while_creating_the_state() {
    let fixture = Fixture::new(
        vec![
            photo("one", "IMG_0001.JPG", "pattern.jpg"),
            photo("two", "IMG_0002.PNG", "pattern.png"),
        ],
        false,
    )
    .await;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("state-built-before-installed", |_| true);
        let state = fixture
            .data
            .join(format!("{}.sync.db", namespace(USERNAME)));
        assert!(!state.exists(), "no unbound state at the state path");
        assert!(fixture.files().is_empty(), "nothing is downloaded yet");

        fixture.sync();
        let settled = fixture.assert_settled();
        assert_eq!(settled.len(), 2);
        fixture.assert_quiet_repeat(&settled);
    })
    .await
    .unwrap();
}

/// An empty state file, as a first sync of a v0.30 beta or release candidate
/// left when it stopped before it recorded the account, is replaced: the
/// next run saves every copy instead of refusing the file as another Apple
/// ID's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_after_an_empty_state_file() {
    let fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "pattern.jpg")], false).await;
    tokio::task::spawn_blocking(move || {
        let state = fixture
            .data
            .join(format!("{}.sync.db", namespace(USERNAME)));
        std::fs::write(&state, b"").unwrap();

        fixture.sync();
        let settled = fixture.assert_settled();
        assert_eq!(settled.len(), 1);
        fixture.assert_quiet_repeat(&settled);
    })
    .await
    .unwrap();
}

/// The bytes of every file in the download folder that is not at `path`.
fn others(files: &BTreeMap<String, Vec<u8>>, path: &str) -> Vec<Vec<u8>> {
    files
        .iter()
        .filter(|(other, _)| other.as_str() != path)
        .map(|(_, bytes)| bytes.clone())
        .collect()
}

/// A library a previous release saved, whose state is now that release's
/// file: the next run upgrades it.
async fn previous_release() -> Fixture {
    let fixture = Fixture::new(
        vec![
            photo("one", "IMG_0001.JPG", "pattern.jpg"),
            photo("two", "IMG_0002.PNG", "pattern.png"),
        ],
        false,
    )
    .await;
    fixture.sync();
    fixture.downgrade_to_previous_release();
    fixture
}

/// After a killed upgrade and one normal run: no copy was downloaded again,
/// the previous release's file is gone, and a repeat run is quiet.
fn assert_upgraded(
    fixture: &Fixture,
    media_before: usize,
    files_before: &BTreeMap<String, Vec<u8>>,
) {
    fixture.sync();
    assert_eq!(
        fixture.media_requests(),
        media_before,
        "no saved copy is downloaded again"
    );
    let settled = fixture.assert_settled();
    assert_eq!(&settled, files_before, "no saved copy changed");
    assert!(
        !fixture.legacy_path().exists(),
        "the previous state is removed"
    );
    assert_eq!(fixture.kv("legacy_state"), None);
    fixture.assert_quiet_repeat(&settled);
}

/// Killed while the upgrade was carrying the previous release's copies into
/// the new state: nothing is at the state path and the previous file is
/// unchanged, so the next run upgrades again and takes every copy over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_upgrade_keeps_saved_copies_killed_while_carrying_copies_over() {
    let fixture = previous_release().await;
    tokio::task::spawn_blocking(move || {
        let (media, files) = (fixture.media_requests(), fixture.files());
        let previous = std::fs::read(fixture.legacy_path()).unwrap();
        fixture.kill_at("upgrade-copies-carried", |_| true);
        assert!(!fixture.state_path().exists(), "no state at the state path");
        assert_eq!(std::fs::read(fixture.legacy_path()).unwrap(), previous);
        assert_eq!(fixture.files(), files);
        assert_upgraded(&fixture, media, &files);
    })
    .await
    .unwrap();
}

/// Killed after the upgraded state was built and checked, before it was
/// renamed into place: the same as above, at the last moment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_upgrade_keeps_saved_copies_killed_before_installing_the_upgraded_state() {
    let fixture = previous_release().await;
    tokio::task::spawn_blocking(move || {
        let (media, files) = (fixture.media_requests(), fixture.files());
        let previous = std::fs::read(fixture.legacy_path()).unwrap();
        fixture.kill_at("upgrade-built-before-installed", |_| true);
        assert!(!fixture.state_path().exists(), "no state at the state path");
        assert_eq!(std::fs::read(fixture.legacy_path()).unwrap(), previous);
        assert_eq!(fixture.files(), files);
        assert_upgraded(&fixture, media, &files);
    })
    .await
    .unwrap();
}

/// Killed after the cleanup removed the previous release's file, before it
/// recorded that: the state still waits for the cleanup, and the next run
/// finishes it without downloading or changing anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_upgrade_cleanup_requires_validated_state_killed_after_removing_the_previous_state()
 {
    let fixture = previous_release().await;
    tokio::task::spawn_blocking(move || {
        let (media, files) = (fixture.media_requests(), fixture.files());
        fixture.kill_at("upgrade-previous-removed", |_| true);
        assert!(!fixture.legacy_path().exists());
        assert!(
            fixture.kv("legacy_state").is_some(),
            "the cleanup is still recorded as pending"
        );
        assert_eq!(fixture.media_requests(), media);
        assert_eq!(fixture.files(), files);
        assert_upgraded(&fixture, media, &files);
    })
    .await
    .unwrap();
}

/// Killed in `kei reset state` at `point`: the state is the one before the
/// reset, a second reset finishes, and the next sync takes every copy over.
fn reset_killed_at(fixture: &Fixture, point: &str) {
    fixture.sync();
    let (media, files) = (fixture.media_requests(), fixture.files());
    let position = fixture.kv("download_directory");
    let rows = format!("{:?}", fixture.rows());
    fixture.kill_running(&["reset", "state", "--yes"], point, |_| true);
    assert_eq!(
        format!("{:?}", fixture.rows()),
        rows,
        "the state is unchanged"
    );
    assert_eq!(fixture.kv("download_directory"), position);
    assert_eq!(fixture.files(), files);

    fixture.run(&["reset", "state", "--yes"]);
    fixture.sync();
    assert_eq!(
        fixture.media_requests(),
        media,
        "nothing is downloaded again"
    );
    let settled = fixture.assert_settled();
    assert_eq!(settled, files);
    fixture.assert_quiet_repeat(&settled);
}

/// Killed after the reset built its new state, before it replaced anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_killed_while_resetting_before_installing() {
    let fixture = Fixture::new(
        vec![
            photo("one", "IMG_0001.JPG", "pattern.jpg"),
            photo("two", "IMG_0002.PNG", "pattern.png"),
        ],
        false,
    )
    .await;
    tokio::task::spawn_blocking(move || reset_killed_at(&fixture, "reset-built-before-installed"))
        .await
        .unwrap();
}

/// Killed after the reset removed the old state's companion files, just
/// before it renamed the new state into place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_killed_while_resetting_before_the_rename() {
    let fixture = Fixture::new(
        vec![
            photo("one", "IMG_0001.JPG", "pattern.jpg"),
            photo("two", "IMG_0002.PNG", "pattern.png"),
        ],
        false,
    )
    .await;
    tokio::task::spawn_blocking(move || reset_killed_at(&fixture, "reset-previous-removed"))
        .await
        .unwrap();
}

/// Killed inside a schema step, before it committed: the file keeps its
/// earlier version, and the next run takes the step again and syncs quietly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_killed_in_a_schema_step() {
    let fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "pattern.jpg")], false).await;
    tokio::task::spawn_blocking(move || {
        fixture.sync();
        let version = |fixture: &Fixture| -> i64 {
            fixture
                .state()
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap()
        };
        let current = version(&fixture);
        // Each step only adds what is missing, so a file put back one version
        // runs the last step again.
        Connection::open(fixture.state_path())
            .unwrap()
            .pragma_update(None, "user_version", current - 1)
            .unwrap();
        let (media, files) = (fixture.media_requests(), fixture.files());
        fixture.kill_at("schema-step-before-commit", |_| true);
        assert_eq!(version(&fixture), current - 1, "the step did not commit");
        assert_eq!(fixture.files(), files);

        fixture.sync();
        assert_eq!(version(&fixture), current);
        assert_eq!(
            fixture.media_requests(),
            media,
            "nothing is downloaded again"
        );
        let settled = fixture.assert_settled();
        fixture.assert_quiet_repeat(&settled);
    })
    .await
    .unwrap();
}

/// A saved photo with a new version in iCloud, killed at `point` while the
/// new version replaced the copy: the next run records the new version
/// without downloading it again and removes the old version it displaced.
fn new_version_killed_at(fixture: &Fixture, point: &str, recorded_before_kill: bool) {
    fixture.sync();
    let old = fixture.photo("one").bytes;
    let new = corpus("metadata.jpg");
    assert_ne!(old, new);
    fixture.fake.new_version("one", new.clone());
    let path = fixture.rows()[0].path.clone();

    fixture.kill_at(point, |_| true);
    let files = fixture.files();
    assert_eq!(files.get(&path), Some(&new), "the new version is in place");
    let row = &fixture.rows()[0];
    assert_eq!(
        row.sha256,
        Some(sha256_hex(&old)),
        "the old version is still recorded"
    );
    assert_eq!(row.pending_sha, Some(sha256_hex(&new)), "{row:?}");
    let displaced = others(&files, &path);
    if recorded_before_kill {
        assert_eq!(displaced, [old], "the old version waits to be removed");
    } else {
        assert!(displaced.is_empty(), "{:?}", files.keys());
    }

    let media = fixture.media_requests();
    fixture.sync();
    assert_eq!(
        fixture.media_requests(),
        media,
        "the new version is not downloaded again"
    );
    let settled = fixture.assert_settled();
    assert_eq!(settled.get(&path), Some(&new));
    fixture.assert_quiet_repeat(&settled);
}

/// Killed after the new version was swapped in, with the old version still
/// beside it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_replace_requires_recorded_bytes_killed_after_swapping_in_a_new_version() {
    let fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "pattern.jpg")], false).await;
    tokio::task::spawn_blocking(move || {
        new_version_killed_at(&fixture, "replacement-swapped", true)
    })
    .await
    .unwrap();
}

/// Killed after the new version replaced the copy and the old one was
/// removed, before the copy's row recorded it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_replace_requires_recorded_bytes_killed_after_replacing_before_recording() {
    let fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "pattern.jpg")], false).await;
    tokio::task::spawn_blocking(move || {
        new_version_killed_at(&fixture, "published-before-recorded", false);
    })
    .await
    .unwrap();
}

/// Killed after an embedded rewrite was swapped in, before the old version
/// it displaced was removed. The swap leaves the old version at the
/// temporary file's name. It holds the bytes the row recorded, not the ones
/// the receipt names, so the next run keeps it and lists it as a leftover,
/// records the rewrite, and downloads nothing. Windows keeps the old version
/// in a `.repair-backup` file instead, so this runs on Unix.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_metadata_completes_after_restart_killed_after_swapping_before_removing_the_old_version()
 {
    let fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "metadata.jpg")], true).await;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("replacement-swapped", |_| true);
        let downloaded = fixture.photo("one").bytes;
        let files = fixture.files();
        let row = &fixture.rows()[0];
        let published = files[&row.path].clone();
        assert_ne!(published, downloaded, "the rewrite was swapped in");
        assert_eq!(row.pending_sha, Some(sha256_hex(&published)));
        let receipt: Value = serde_json::from_str(row.meta_temp.as_deref().unwrap()).unwrap();
        let temp = receipt["path"].as_str().unwrap().to_owned();
        assert_eq!(
            files.get(&temp),
            Some(&downloaded),
            "the old version is at the temporary name"
        );

        let media = fixture.media_requests();
        let check = |fixture: &Fixture| {
            assert_eq!(
                fixture.media_requests(),
                media,
                "nothing is downloaded again"
            );
            let files = fixture.files();
            assert_eq!(files.len(), 2, "{:?}", files.keys());
            // As after any interrupted embedded write, kei may write the
            // same values once more; the copy is never taken for a local edit.
            let current = &files[&row.path];
            assert_ne!(current, &downloaded, "the rating stays embedded");
            assert_eq!(files[&temp], downloaded, "the old version is kept");
            let rows = fixture.rows();
            assert_eq!(rows[0].state, "done");
            assert_eq!(rows[0].sha256, Some(sha256_hex(current)));
            assert_eq!((&rows[0].pending_sha, &rows[0].meta_temp), (&None, &None));
            let listed: Vec<String> = fixture
                .state()
                .prepare("SELECT path FROM leftovers")
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert_eq!(
                listed,
                std::slice::from_ref(&temp),
                "status lists the kept file"
            );
        };
        fixture.sync();
        check(&fixture);
        let times = fixture.modified_times();
        fixture.sync();
        check(&fixture);
        assert_eq!(
            fixture.modified_times(),
            times,
            "a repeat run changes nothing"
        );
    })
    .await
    .unwrap();
}

/// Two saved photos, then the download folder moved by hand to a new place
/// without one of them, and the setting changed to it. Killed at `point`
/// while the cycle recorded the move: the next run owes and downloads only
/// the missing copy.
fn folder_move_killed_at(fixture: &mut Fixture, point: &str, recorded_before_kill: bool) {
    fixture.sync();
    let old = fixture.photos_dir.clone();
    let moved = old.with_file_name("moved-photos");
    std::fs::rename(&old, &moved).unwrap();
    let rows = fixture.rows();
    std::fs::remove_file(moved.join(&rows[1].path)).unwrap();
    fixture.photos_dir = moved.clone();
    fixture.write_config();

    fixture.kill_at(point, |_| true);
    let recorded = fixture.kv("download_directory").map(PathBuf::from);
    let states: Vec<String> = fixture.rows().into_iter().map(|row| row.state).collect();
    if recorded_before_kill {
        assert_eq!(recorded.as_deref(), Some(moved.as_path()));
        assert_eq!(states, ["done", "pending"]);
    } else {
        assert_eq!(
            recorded.as_deref(),
            Some(old.as_path()),
            "nothing was recorded"
        );
        assert_eq!(states, ["done", "done"]);
    }
    assert!(!old.exists(), "the old folder is not created again");

    let media = fixture.media_requests();
    fixture.sync();
    assert_eq!(
        fixture.media_requests(),
        media + 1,
        "only the missing copy is downloaded"
    );
    assert_eq!(
        fixture.kv("download_directory").map(PathBuf::from),
        Some(moved)
    );
    let settled = fixture.assert_settled();
    assert_eq!(settled.len(), 2);
    fixture.assert_quiet_repeat(&settled);
}

/// Killed inside the transaction that records the move, before it
/// committed: nothing of the move is recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_download_folder_must_hold_saved_copies_killed_while_recording_a_moved_folder() {
    let mut fixture = Fixture::new(
        vec![
            photo("one", "IMG_0001.JPG", "pattern.jpg"),
            photo("two", "IMG_0002.PNG", "pattern.png"),
        ],
        false,
    )
    .await;
    tokio::task::spawn_blocking(move || {
        folder_move_killed_at(&mut fixture, "folder-move-before-commit", false);
    })
    .await
    .unwrap();
}

/// Killed just after the move was recorded: the missing copy is owed, and
/// the new folder is the one recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_download_folder_must_hold_saved_copies_killed_after_recording_a_moved_folder() {
    let mut fixture = Fixture::new(
        vec![
            photo("one", "IMG_0001.JPG", "pattern.jpg"),
            photo("two", "IMG_0002.PNG", "pattern.png"),
        ],
        false,
    )
    .await;
    tokio::task::spawn_blocking(move || {
        folder_move_killed_at(&mut fixture, "folder-move-recorded", true);
    })
    .await
    .unwrap();
}
