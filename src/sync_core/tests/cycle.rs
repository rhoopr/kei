//! Whole cycles: listing, resuming, indexing, retries, failures and backup status.

use super::*;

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

/// A disk that runs low during a sync, as when a large library does not fit,
/// stops the downloads. The copies left are not marked failed, so the first
/// cycle with space again saves them.
#[tokio::test]
async fn a_nearly_full_disk_stops_downloads_and_leaves_them_owed() {
    let h = Harness::new().await;
    for index in 1..=2 {
        let name = format!("IMG_{index}.JPG");
        let master = h.master(&format!("M{index}"), &name, &jpeg(&name)).await;
        h.push(master);
        h.push(asset(&format!("A{index}"), &format!("M{index}")));
    }
    *h.tweak.lock().unwrap() = Some(|config| config.min_free_bytes = u64::MAX);

    let report = h.run().await;
    let error = report.zones[0].error.as_deref().unwrap();
    assert!(error.starts_with("Not enough disk space: only "), "{error}");
    assert!(!report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.failed, 0, "{report:?}");
    assert_eq!(sorted_files(&h.photos()), Vec::<String>::new());
    let rows = row_states(&h, "IMG_");
    assert_eq!(rows.len(), 2);
    for (_, state, attempts) in rows {
        assert_eq!((state.as_str(), attempts), ("pending", 0));
    }

    *h.tweak.lock().unwrap() = None;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_eq!(sorted_files(&h.photos()).len(), 2);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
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

/// A saved copy that cannot be checked, here because a link took its
/// file's place, fails on its own. The other copies in its batch, and the
/// ones after it, still get their new versions and new photos, every cycle.
#[cfg(unix)]
#[tokio::test]
async fn contract_failed_copy_never_blocks_others_when_a_saved_copy_cannot_be_checked() {
    let h = Harness::new().await;
    for index in 1..=2 {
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
    assert_eq!(h.run().await.zones[0].drain.downloaded, 2);

    // A link takes the place of the first saved copy.
    let elsewhere = h.root.path().join("elsewhere.jpg");
    std::fs::write(&elsewhere, b"not kei's").unwrap();
    let linked = h.photos().join("2023/IMG_G1.JPG");
    std::fs::remove_file(&linked).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &linked).unwrap();

    for index in 1..=2 {
        let master = h
            .master(
                &format!("M0G{index}"),
                &format!("IMG_G{index}.JPG"),
                &jpeg(&format!("g{index} v2")),
            )
            .await;
        h.push(master);
    }
    let master = h.master("M1N1", "IMG_N1.JPG", &jpeg("n1")).await;
    h.push(master);
    h.push(asset("A1N1", "M1N1"));

    for _ in 0..2 {
        let report = h.run().await;
        assert!(report.zones[0].error.is_none(), "{report:?}");
        assert_eq!(h.file("2023/IMG_G2.JPG").unwrap(), jpeg("g2 v2"));
        assert_eq!(h.file("2023/IMG_N1.JPG").unwrap(), jpeg("n1"));
        assert!(std::fs::symlink_metadata(&linked).unwrap().is_symlink());
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"not kei's");
        assert_eq!(row_states(&h, "IMG_G1")[0].1, "failed");
    }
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
        .filter(|file| {
            let path = file["path"].as_str().unwrap();
            !path.starts_with("heif-rewrite/") && !path.starts_with("jpeg-rewrite/")
        })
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
    *h.indexing.lock().unwrap() = StubIndexing::Running;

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
    *h.indexing.lock().unwrap() = StubIndexing::Finished;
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
    *h.indexing.lock().unwrap() = StubIndexing::Unavailable;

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
    *h.indexing.lock().unwrap() = StubIndexing::Running;
    let first = h.run().await;
    assert!(first.zones[0].indexing);
    h.take_positions();

    *h.indexing.lock().unwrap() = StubIndexing::Unavailable;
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
async fn a_listing_read_while_the_indexing_check_fails_is_repeated_once() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    *h.indexing.lock().unwrap() = StubIndexing::CheckFails;
    let first = h.run().await;
    assert!(first.zones[0].indexing, "iCloud may have been indexing");
    assert!(!first.complete());
    assert_eq!(first.zones[0].drain.downloaded, 2);
    h.take_positions();

    *h.indexing.lock().unwrap() = StubIndexing::Finished;
    let relisted = h.run().await;
    assert!(relisted.complete(), "{relisted:?}");
    assert_eq!(h.take_positions()[0], None, "listed again from the start");
    assert_eq!(relisted.zones[0].drain.downloaded, 0);

    // A cycle that reads no changes while the check fails owes nothing.
    *h.indexing.lock().unwrap() = StubIndexing::CheckFails;
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert!(!quiet.zones[0].indexing);
    *h.indexing.lock().unwrap() = StubIndexing::Finished;
    h.take_positions();
    let after = h.run().await;
    assert!(after.complete(), "{after:?}");
    assert!(h.take_positions()[0].is_some(), "no relist");
}

#[tokio::test]
async fn a_run_stopped_after_reading_changes_it_could_not_check_still_owes_a_listing() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    h.take_positions();

    // A run that read changes with the check failing was killed before it
    // could record the listing as owed: only the marker written before
    // the first page remains.
    let state = h.state().await;
    state
        .set_kv("indexing_relist:PrimarySync", "unchecked")
        .await
        .unwrap();
    state.close().await.unwrap();

    *h.indexing.lock().unwrap() = StubIndexing::CheckFails;
    let unchecked = h.run().await;
    assert!(unchecked.zones[0].indexing, "{unchecked:?}");
    h.take_positions();

    *h.indexing.lock().unwrap() = StubIndexing::Finished;
    let relisted = h.run().await;
    assert!(relisted.complete(), "{relisted:?}");
    assert_eq!(h.take_positions()[0], None, "listed again from the start");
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
    *h.indexing.lock().unwrap() = StubIndexing::Running;

    let waiting = h.run().await;
    assert!(waiting.zones[0].caught_up);
    assert_eq!(h.world.0.lock().unwrap().smart_queries, 0);
    assert!(
        sorted_files(&h.photos()).is_empty(),
        "a screenshot placed now would also be saved as unfiled"
    );

    *h.indexing.lock().unwrap() = StubIndexing::Finished;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/PLAIN.JPG", "Screenshots/SHOT.JPG"]
    );

    // Indexing again later: the stored members are kept and used.
    *h.indexing.lock().unwrap() = StubIndexing::Running;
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

/// A malformed record is skipped and the rest of the library syncs, but
/// the backup stays incomplete, in later cycles too, until iCloud sends
/// that record in a form kei can read.
#[tokio::test]
async fn a_malformed_record_does_not_hold_up_the_library_but_leaves_the_backup_incomplete() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.push(json!({"recordName": "BROKEN", "recordType": "CPLContainerRelation", "fields": {}}));
    h.push(json!({"recordName": "ODD", "recordType": "CPLAlbum", "deleted": "no"}));

    let report = h.run().await;
    assert_eq!(report.zones[0].skipped_records, 2);
    assert_eq!(
        report.backup().reasons,
        [BackupReason {
            reason: "skipped_records",
            count: 2
        }]
    );
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].skipped_records, 0);
    assert!(!quiet.complete(), "{quiet:?}");

    h.push(album("BROKEN", "Fixed"));
    h.push(album("ODD", "Also fixed"));
    let fixed = h.run().await;
    assert!(fixed.complete(), "{fixed:?}");
}

/// A photo whose master record iCloud has not sent waits, and the backup
/// is incomplete until it arrives and is saved.
#[tokio::test]
async fn a_photo_waiting_for_its_master_record_leaves_the_backup_incomplete() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.push(asset("A3", "M3"));

    let report = h.run().await;
    assert_eq!(
        report.backup().reasons,
        [BackupReason {
            reason: "waiting",
            count: 1
        }]
    );
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(h.file("2023/IMG_0003.JPG").unwrap(), jpeg("three"));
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

/// A bad connection damages downloads without changing their size: one photo
/// once, another every time it is tried in the first cycle.
#[tokio::test]
async fn contract_download_checked_against_icloud_checksum_across_cycles() {
    let h = Harness::new().await;
    let damage = async |version: &str, bytes: Vec<u8>| {
        Mock::given(url_path(format!("/media/{version}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes))
            .up_to_n_times(1)
            .mount(&h.server)
            .await;
    };
    // Mounted before the photos, so these answer first.
    damage("M1-0", jpeg("onX")).await;
    damage("M2-1", jpeg("twX")).await;
    damage("M2-1", jpeg("twY")).await;
    for (master, name, file, tag) in [
        ("M1", "A1", "IMG_0001.JPG", "one"),
        ("M2", "A2", "IMG_0002.JPG", "two"),
        ("M3", "A3", "IMG_0003.JPG", "three"),
    ] {
        let record = h.master(master, file, &jpeg(tag)).await;
        h.push(record);
        h.push(asset(name, master));
    }

    let report = h.run().await;
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_eq!(report.zones[0].drain.failed, 1);
    assert!(!report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0003.JPG"],
        "neither a damaged photo nor a temporary file is left"
    );
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    let (failed_checksum, last_error): (String, String) = db
        .query_row(
            "SELECT checksum, last_error FROM files WHERE path = '2023/IMG_0002.JPG'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(
        last_error.contains("iCloud's checksum"),
        "expected checksum reason in last_error, got: {last_error}"
    );
    assert!(
        !last_error.contains(&failed_checksum),
        "iCloud's checksum must stay out of stored failure text: {last_error}"
    );
    drop(db);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0002.JPG").unwrap(), jpeg("two"));

    let settled = media_requests(&h).await;
    assert_eq!(settled, 6, "two for M1, three for M2, one for M3");
    let report = h.run().await;
    assert_eq!(report.zones[0].drain, drain::DrainStats::default());
    assert_eq!(media_requests(&h).await, settled);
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
    let tried: Vec<usize> = requests_under(&h, "/expired/")
        .await
        .into_values()
        .collect();
    assert_eq!(tried, [2], "the first URL and one refreshed URL");
    assert_eq!(report.completeness.failed, 1);
    assert_eq!(report.completeness.done, 1);
    h.world.0.lock().unwrap().expire_next_lookups.clear();
    let retried = h.run().await;
    assert!(retried.complete(), "{retried:?}");
}

/// A download iCloud refuses as busy fails that copy alone, is counted in
/// the cycle's report, and marks the cycle as failed only because iCloud was
/// busy, so a one-time sync exits 6. Another failure beside it does not.
#[tokio::test]
async fn a_download_refused_as_busy_is_counted_for_the_report() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    wiremock::Mock::given(wiremock::matchers::path_regex("^/media/M1-"))
        .respond_with(wiremock::ResponseTemplate::new(503))
        .with_priority(1)
        .mount(&h.server)
        .await;
    let report = h.run().await;
    assert_eq!(report.completeness.failed, 1, "{report:?}");
    assert_eq!(report.zones[0].drain.busy, 1, "{report:?}");
    assert!(report.rate_limited >= 1, "{report:?}");
    assert!(report.failed_only_because_icloud_was_busy(), "{report:?}");
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two"));

    let h = Harness::new().await;
    library_with_album(&h).await;
    wiremock::Mock::given(wiremock::matchers::path_regex("^/media/M1-"))
        .respond_with(wiremock::ResponseTemplate::new(503))
        .with_priority(1)
        .mount(&h.server)
        .await;
    wiremock::Mock::given(wiremock::matchers::path_regex("^/media/M2-"))
        .respond_with(wiremock::ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&h.server)
        .await;
    let report = h.run().await;
    assert_eq!(report.completeness.failed, 2, "{report:?}");
    assert_eq!(report.zones[0].drain.busy, 1, "{report:?}");
    assert!(!report.failed_only_because_icloud_was_busy(), "{report:?}");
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
    *h.indexing.lock().unwrap() = StubIndexing::Running;
    let indexing = h.run().await;
    assert_eq!(backup_reasons(&indexing), [("indexing", 1)]);
    assert_eq!(last_outcome(&h).await.as_deref(), Some("incomplete"));

    *h.indexing.lock().unwrap() = StubIndexing::Finished;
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
