//! Process-kill recovery: the real `kei sync` binary against a local fake
//! iCloud, stopped with SIGKILL (TerminateProcess on Windows) at named points,
//! then run again normally.
//!
//! Built only with the `__test_kill_points` feature, which adds the named points
//! (`src/kill_point.rs`) and lets download URLs point at the local server.
//! Authentication is a saved session and a fresh validation cache naming the
//! local server as the CloudKit endpoint, so no login is attempted.

#![allow(
    clippy::disallowed_methods,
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
#[path = "common/fake_icloud.rs"]
mod fake_icloud;

use std::collections::BTreeMap;
use std::path::PathBuf;

use rusqlite::Connection;
use serde_json::{Value, json};

use fake_icloud::{Fixture, USERNAME, ZONE, corpus, jpeg_of_size, namespace, photo, sha256_hex};

fn is_temporary(path: &str) -> bool {
    path.ends_with(".kei-tmp")
}

/// Killed while the body was being written: nothing is at the final path,
/// the next run downloads the file again, because its few bytes may not have
/// reached the disk, and no temporary file is left.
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
        let rows = fixture.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].state.as_str(), &rows[0].sha256),
            ("pending", &None)
        );

        fixture.sync();
        assert_eq!(
            fixture.fake.served.lock().unwrap().ranges,
            [None, None],
            "the next run did not build on bytes that may not be on disk"
        );
        let settled = fixture.assert_settled();
        assert_eq!(settled.values().collect::<Vec<_>>(), [&full]);
        fixture.assert_quiet_repeat(&settled);
    })
    .await
    .unwrap();
}

/// #1391: `kei status` said a killed sync was still in progress until the
/// next one started. It tells the two apart by the account lock, and does
/// not get in the way of either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_tells_a_killed_sync_from_a_running_one() {
    let fixture = two_photos().await;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("published-before-recorded", |fixture| {
            let running = fixture.run(&["status"]);
            assert!(running.contains("Sync in progress:   started"), "{running}");
            assert!(
                running.contains("Backup record: sync is currently in progress"),
                "{running}"
            );
            true
        });
        let killed = fixture.run(&["status"]);
        assert!(!killed.contains("in progress"), "{killed}");
        assert!(
            killed.contains("Last sync:           stopped before it finished (started"),
            "{killed}"
        );
        assert!(
            killed.contains(
                "Backup record: last sync stopped before it finished; 2 owed copies remain"
            ),
            "{killed}"
        );

        fixture.sync();
        let finished = fixture.run(&["status"]);
        assert!(finished.contains("Last sync finished:"), "{finished}");
    })
    .await
    .unwrap();
}

/// A power cut stopped a long download: the end of the partial file came back
/// as zeros. The next run resumes with a `Range` request from before that end
/// and saves the whole photo.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_killed_mid_download_resumes_a_long_one() {
    const MIB: usize = 1024 * 1024;
    let mut long = jpeg_of_size("long", "IMG_0001.JPG", 20 * MIB);
    long.bytes[MIB..].fill(7);
    let fixture = Fixture::new(vec![long], false).await;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("download-body-partly-written", |fixture| {
            fixture.files().keys().any(|path| is_temporary(path))
        });
        let full = fixture.photo("long").bytes.clone();
        let staging = fixture.files().into_keys().next().unwrap();
        // As if kei had got further before the power cut.
        let mut partial = full[..18 * MIB].to_vec();
        partial[2 * MIB..].fill(0);
        std::fs::write(fixture.photos_dir.join(&staging), partial).unwrap();

        fixture.sync();
        assert_eq!(
            fixture.fake.served.lock().unwrap().ranges,
            [None, Some(format!("bytes={}-", 2 * MIB))]
        );
        let settled = fixture.assert_settled();
        assert_eq!(settled.values().collect::<Vec<_>>(), [&full]);
    })
    .await
    .unwrap();
}

/// Killed after the file was published but before its row was recorded: the
/// next run records the copy without replacing the file it finds, and the
/// copy that was still owed is saved too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_killed_after_publication_keeps_and_records_the_file() {
    let fixture = two_photos().await;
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
                .starts_with("kei-metadata-"),
            "{temp_path}"
        );
        assert!(!temp_bytes.is_empty() && temp_bytes != &downloaded);
        assert_eq!(rows[0].pending_sha, Some(sha256_hex(temp_bytes)));
        let receipt: Value = serde_json::from_str(rows[0].meta_temp.as_deref().unwrap()).unwrap();
        assert_eq!(receipt["path"], json!(temp_path));
        assert_eq!(receipt["written"]["sha256"], json!(sha256_hex(temp_bytes)));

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

/// Killed after the rewrite was written into its temporary file and before
/// its bytes were recorded, on a row that knows only the file's name. The file
/// is cut short here, as when the kill came during the write, and replaced
/// by a copy, as after a restore, so its file number is another one. The next
/// run removes it, writes the metadata once and leaves nothing to clean up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_temp_file_delete_requires_durable_ownership_killed_while_writing_a_metadata_rewrite()
 {
    let fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "metadata.jpg")], true).await;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("metadata-temp-written", |_| true);
        let downloaded = fixture.photo("one").bytes.clone();
        let rows = fixture.rows();
        assert_eq!(rows[0].sha256, Some(sha256_hex(&downloaded)));
        assert_eq!(rows[0].pending_sha, None, "the bytes are not recorded yet");
        let receipt: Value = serde_json::from_str(rows[0].meta_temp.as_deref().unwrap()).unwrap();
        let temp_path = receipt["path"].as_str().unwrap();
        assert_eq!(receipt, json!({"path": temp_path}));
        let files = fixture.files();
        assert_eq!(files.len(), 2, "{:?}", files.keys());
        assert_eq!(files[&rows[0].path], downloaded, "the photo is untouched");
        let written = &files[temp_path];
        let temp = fixture.photos_dir.join(temp_path);
        let restored = temp.with_file_name("restored");
        std::fs::write(&restored, &written[..written.len() / 2]).unwrap();
        std::fs::rename(&restored, &temp).unwrap();

        let media_before = fixture.media_requests();
        fixture.sync();
        assert_eq!(fixture.media_requests(), media_before);
        // Only recorded copies are on disk: the partial file is gone.
        let settled = fixture.assert_settled();
        assert_ne!(
            settled[rows[0].path.as_str()],
            downloaded,
            "the rating was embedded"
        );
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

/// Killed after an embedded rewrite was swapped in, on Linux or macOS, and
/// before the photo's previous bytes were removed from the temporary path:
/// the next run proves the copy holds the bytes kei wrote and the file the
/// bytes the row recorded before the rewrite, removes the file and records
/// the copy, instead of reporting it as a file kei did not write.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_temp_file_delete_requires_durable_ownership_killed_after_swapping_in_a_metadata_rewrite()
 {
    let fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "metadata.jpg")], true).await;
    tokio::task::spawn_blocking(move || {
        fixture.kill_at("replacement-swapped", |_| true);
        let downloaded = fixture.photo("one").bytes.clone();
        let rows = fixture.rows();
        let row = &rows[0];
        let (temporary, media): (Vec<_>, Vec<_>) = fixture
            .files()
            .into_iter()
            .partition(|(path, _)| is_temporary(path));
        assert_eq!(media.len(), 1, "{media:?}");
        let published = &media[0].1;
        assert_ne!(published, &downloaded, "the rewrite was swapped in");
        assert_eq!(row.pending_sha, Some(sha256_hex(published)));
        // The previous bytes are at the path the receipt names.
        assert_eq!(temporary.len(), 1, "{temporary:?}");
        let (temp_path, temp_bytes) = &temporary[0];
        assert_eq!(temp_bytes, &downloaded);
        let receipt: Value = serde_json::from_str(row.meta_temp.as_deref().unwrap()).unwrap();
        assert_eq!(receipt["path"], json!(temp_path));

        let media_before = fixture.media_requests();
        fixture.sync();
        assert_eq!(fixture.media_requests(), media_before);
        // Only recorded copies are on disk: the previous bytes are gone.
        let settled = fixture.assert_settled();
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
    let fixture = two_photos().await;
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

/// A library of two photos, a JPEG and a PNG, without metadata writes.
async fn two_photos() -> Fixture {
    Fixture::new(
        vec![
            photo("one", "IMG_0001.JPG", "pattern.jpg"),
            photo("two", "IMG_0002.PNG", "pattern.png"),
        ],
        false,
    )
    .await
}

/// A library a previous release saved, whose state is now that release's
/// file: the next run upgrades it.
async fn previous_release() -> Fixture {
    let fixture = two_photos().await;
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

/// Killed while the upgrade builds its new state, at `point`: nothing is at
/// the state path and the previous file is unchanged, so the next run
/// upgrades again and takes every copy over.
fn upgrade_killed_at(fixture: &Fixture, point: &str) {
    let (media, files) = (fixture.media_requests(), fixture.files());
    let previous = std::fs::read(fixture.legacy_path()).unwrap();
    fixture.kill_at(point, |_| true);
    assert!(!fixture.state_path().exists(), "no state at the state path");
    assert_eq!(std::fs::read(fixture.legacy_path()).unwrap(), previous);
    assert_eq!(fixture.files(), files);
    assert_upgraded(fixture, media, &files);
}

/// Killed while the upgrade was carrying the previous release's copies into
/// the new state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_upgrade_keeps_saved_copies_killed_while_carrying_copies_over() {
    let fixture = previous_release().await;
    tokio::task::spawn_blocking(move || upgrade_killed_at(&fixture, "upgrade-copies-carried"))
        .await
        .unwrap();
}

/// Killed after the upgraded state was built and checked, before it was
/// renamed into place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_upgrade_keeps_saved_copies_killed_before_installing_the_upgraded_state() {
    let fixture = previous_release().await;
    tokio::task::spawn_blocking(move || {
        upgrade_killed_at(&fixture, "upgrade-built-before-installed");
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
    let rows = fixture.rows();
    fixture.kill_running(&["reset", "state", "--yes"], point, |_| true);
    assert_eq!(fixture.rows(), rows, "the state is unchanged");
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
    let fixture = two_photos().await;
    tokio::task::spawn_blocking(move || reset_killed_at(&fixture, "reset-built-before-installed"))
        .await
        .unwrap();
}

/// Killed after the reset removed the old state's companion files, just
/// before it renamed the new state into place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_restart_resumes_owed_work_killed_while_resetting_before_the_rename() {
    let fixture = two_photos().await;
    tokio::task::spawn_blocking(move || reset_killed_at(&fixture, "reset-previous-removed"))
        .await
        .unwrap();
}

/// #1479: the copy of a photo iCloud removed for good survives `kei reset
/// state`, also when the reset is killed first. `kei verify` still checks it
/// and `kei manifest` still lists it as a deleted photo's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reset_keeps_the_copy_of_a_removed_photo_for_verify_and_the_manifest() {
    let fixture = two_photos().await;
    tokio::task::spawn_blocking(move || {
        fixture.sync();
        fixture.fake.remove("one");
        fixture.sync();
        let (media, files) = (fixture.media_requests(), fixture.files());
        let row = |manifest: &str| {
            manifest
                .lines()
                .find(|line| line.contains("IMG_0001.JPG"))
                .map(ToOwned::to_owned)
        };
        let listed = row(&fixture.run(&["manifest", "--format", "csv"])).unwrap();
        assert!(listed.contains(",saved,false,true,"), "{listed}");
        let verified = "Deleted in iCloud, kept by kei: 1 (may be your only copies: 1 verified; iCloud checksum: 1 matched)";
        let out = fixture.run(&["verify", "--checksums"]);
        assert!(out.contains(verified), "{out}");

        fixture.fake.forget("one");
        for point in ["reset-built-before-installed", "reset-previous-removed"] {
            fixture.kill_running(&["reset", "state", "--yes"], point, |_| true);
        }
        let out = fixture.run(&["reset", "state", "--yes"]);
        assert!(out.contains("1 saved file is kept"), "{out}");
        assert!(
            out.contains("record of 1 saved file of photos deleted in iCloud"),
            "{out}"
        );
        for _ in 0..2 {
            fixture.sync();
            let out = fixture.run(&["verify", "--checksums"]);
            assert!(out.contains(verified), "{out}");
            let manifest = fixture.run(&["manifest", "--format", "csv"]);
            assert_eq!(row(&manifest).as_ref(), Some(&listed), "{manifest}");
            let out = fixture.run(&["status", "--leftovers"]);
            assert!(!out.contains("Leftover"), "{out}");
        }
        assert_eq!(fixture.media_requests(), media);
        assert_eq!(fixture.files(), files);

        // Damage to it no longer goes unnoticed after a reset.
        let path = files
            .keys()
            .find(|path| path.ends_with("IMG_0001.JPG"))
            .unwrap();
        std::fs::write(fixture.photos_dir.join(path), b"damaged").unwrap();
        let output = fixture
            .command_for(&["verify", "--checksums"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{output:?}");
    })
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
    let mut fixture = two_photos().await;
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
    let mut fixture = two_photos().await;
    tokio::task::spawn_blocking(move || {
        folder_move_killed_at(&mut fixture, "folder-move-recorded", true);
    })
    .await
    .unwrap();
}

/// #1297: a watch-mode sync told to stop during a cycle ended its log with
/// "Waiting before next cycle", as if it were still running.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_watching_sync_stopped_during_a_cycle_does_not_say_it_waits() {
    let fixture = two_photos().await;
    let mut config = std::fs::read_to_string(&fixture.config).unwrap();
    config.push_str("[watch]\ninterval = 60\n[server]\nbind = \"127.0.0.1\"\nport = 0\n");
    std::fs::write(&fixture.config, config).unwrap();
    tokio::task::spawn_blocking(move || {
        let log = fixture.data.join("watch.stderr");
        let read_log = || std::fs::read_to_string(&log).unwrap();
        // Held until kei exits, so only the stop can end the cycle.
        let gate = fixture.fake.media_gate.lock().unwrap();
        let mut child = fixture
            .command_for(&["sync"])
            .stdout(std::process::Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut wait_until = |what: &str, done: &dyn Fn(bool) -> bool| {
            loop {
                let exited = child.try_wait().unwrap().is_some();
                if done(exited) {
                    return;
                }
                if exited || std::time::Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("{what}:\n{}", read_log());
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        wait_until("no download started", &|_| {
            fixture.requests().contains_key("media")
        });
        // SAFETY: `kill` only sends a signal to the child this test spawned.
        let sent = unsafe { libc::kill(pid, libc::SIGTERM) };
        assert_eq!(sent, 0);
        wait_until("kei did not stop", &|exited| exited);
        drop(gate);

        let status = child.wait().unwrap();
        let log = read_log();
        assert_eq!(status.code(), Some(0), "{log}");
        assert!(log.contains("Library synced"), "{log}");
        assert!(!log.contains("Waiting before next cycle"), "{log}");
        let last = log.lines().last().unwrap_or_default();
        assert!(last.ends_with("kei stopped, as requested"), "{log}");
        assert!(fixture.rows().iter().any(|row| row.state == "pending"));
    })
    .await
    .unwrap();
}

/// The friendly display hides INFO lines, so a dry run, a sync and a repeat
/// each print their own result. kei uses it only in a terminal, which
/// `script` provides, and never in a container.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sync_in_a_terminal_says_what_it_did() {
    if std::path::Path::new("/.dockerenv").exists() {
        return;
    }
    let fixture = Fixture::new(
        vec![
            photo("a", "IMG_0001.JPG", "pattern.jpg"),
            photo("b", "IMG_0002.HEIC", "icloud-still.heic"),
        ],
        false,
    )
    .await;
    tokio::task::spawn_blocking(move || {
        let config = std::fs::read_to_string(&fixture.config).unwrap();
        let config = config.replace("= false", "= true");
        std::fs::write(&fixture.config, config).unwrap();
        let in_terminal = |args: &[&str]| {
            fixture.refresh_validation();
            let kei = fixture.command_for(args);
            let words: Vec<_> = std::iter::once(kei.get_program())
                .chain(kei.get_args())
                .map(|word| format!("'{}'", word.to_str().unwrap()))
                .collect();
            let output = std::process::Command::new("script")
                .args(["-qec", &words.join(" "), "/dev/null"])
                .env("TERM", "xterm")
                .env("KEI_DATA_DIR", &fixture.data)
                .env_remove("RUST_LOG")
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            let text = String::from_utf8(output.stdout).unwrap();
            assert!(output.status.success(), "{text}");
            text
        };
        let dry = in_terminal(&["sync", "--dry-run"]);
        assert!(
            dry.contains("Dry run: a sync would download 2 files, "),
            "{dry}"
        );
        let first = in_terminal(&["sync"]);
        assert!(first.contains("Saving 2 files"), "{first}");
        assert!(
            first.contains("✓ Sync complete: downloaded 2 files, 2 saved in total"),
            "{first}"
        );
        let repeat = in_terminal(&["sync"]);
        assert!(
            repeat.contains("✓ Sync complete: downloaded 0 files, 2 saved in total"),
            "{repeat}"
        );
        assert!(!repeat.contains("Saving"), "{repeat}");
    })
    .await
    .unwrap();
}
