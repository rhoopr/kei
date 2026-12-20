//! Merged duplicates and burst frames that the Photos library view leaves out.

use super::*;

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
#[tracing_test::traced_test]
async fn merged_duplicates_and_unpicked_burst_frames_wait_while_the_library_view_is_unconfirmed() {
    // A short read: iCloud counts more photos than its index listed.
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    set_library_view(&h, &["A1", "A3"]);
    h.world.0.lock().unwrap().library_count = Some(5);
    let report = h.run().await;
    assert!(!report.complete(), "{report:?}");
    assert!(report.zones[0].indexing);
    assert_eq!(report.zones[0].plan.deferred, 2);
    assert_eq!(report.zones[0].plan.folded, 0);
    // The key frame of the burst is saved at once.
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/KEEP.JPG", "2023/PICK.JPG"]
    );
    assert!(logs_contain(
        "Merged duplicates and burst frames wait, and kei tries again within a day"
    ));
    assert_eq!(library_view_reads(&h), 1);

    // The view could be read now, but a read failed less than a day ago and
    // no more records wait: the view is not read again.
    h.world.0.lock().unwrap().library_count = None;
    let backing_off = h.run().await;
    assert_eq!(backing_off.zones[0].plan.deferred, 2);
    assert_eq!(library_view_reads(&h), 1);

    // A day later, a complete read decides, and nothing more is saved.
    let state = h.state().await;
    state
        .set_kv("library_view_failed:PrimarySync", "0:2")
        .await
        .unwrap();
    state.close().await.unwrap();
    let settled = h.run().await;
    assert!(settled.complete(), "{settled:?}");
    assert_eq!(settled.zones[0].plan.folded, 2);
    assert_eq!(settled.zones[0].plan.deferred, 0);
    assert_eq!(settled.zones[0].drain.downloaded, 0);
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(library_view_reads(&h), 2);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/KEEP.JPG", "2023/PICK.JPG"]
    );
    let state = h.state().await;
    assert_eq!(
        state
            .get_kv("library_view_failed:PrimarySync")
            .await
            .unwrap(),
        None
    );
    state.close().await.unwrap();

    // While iCloud is still indexing, the library view is not read at all.
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    set_library_view(&h, &["A1", "A3"]);
    *h.indexing.lock().unwrap() = StubIndexing::Running;
    let report = h.run().await;
    assert_eq!(report.zones[0].plan.deferred, 2);
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_eq!(library_view_reads(&h), 0);

    *h.indexing.lock().unwrap() = StubIndexing::Finished;
    let ready = h.run().await;
    assert!(ready.complete(), "{ready:?}");
    assert_eq!(ready.zones[0].plan.folded, 2);
    assert_eq!(ready.zones[0].drain.downloaded, 0);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/KEEP.JPG", "2023/PICK.JPG"]
    );
}

#[tokio::test]
async fn a_left_out_record_listed_again_while_icloud_indexes_is_not_saved() {
    // #1372: a frame left out on a ready cycle comes through the feed again
    // while iCloud reports it is indexing.
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    set_library_view(&h, &["A1", "A3"]);
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].plan.folded, 2);

    *h.indexing.lock().unwrap() = StubIndexing::Running;
    h.push(merged_into("A2", "M2", "A1"));
    h.push(burst_frame("A4", "M4", "B1", BURST_UNPICKED));
    let indexing = h.run().await;
    assert_eq!(indexing.zones[0].plan.deferred, 2);
    assert_eq!(indexing.zones[0].drain.downloaded, 0);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/KEEP.JPG", "2023/PICK.JPG"]
    );

    *h.indexing.lock().unwrap() = StubIndexing::Finished;
    let ready = h.run().await;
    assert!(ready.complete(), "{ready:?}");
    assert_eq!(ready.zones[0].plan.deferred, 0);
    assert_eq!(ready.zones[0].drain.downloaded, 0);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/KEEP.JPG", "2023/PICK.JPG"]
    );
}

#[tokio::test]
async fn contract_sync_never_deletes_copies_saved_before_the_library_view_check_stay() {
    // A catalog planned by a build that did not check the library view.
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    // Seeded with every record shown, as such a build saved them all.
    set_library_view(&h, &["A1", "A2", "A3", "A4"]);
    let seeded = h.run().await;
    assert_eq!(seeded.completeness.done, 4);
    let before = snapshot(&h.photos());
    let state = h.state().await;
    state.delete_kv(LIBRARY_VIEW_KEY).await.unwrap();
    state.close().await.unwrap();
    set_library_view(&h, &["A1", "A3"]);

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
    // Seeded with every record shown, as such a build saved them all.
    set_library_view(&h, &["A1", "A2", "A3", "A4"]);
    let seeded = h.run().await;
    assert_eq!(seeded.completeness.done, 4);
    set_library_view(&h, &["A1", "A3"]);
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
async fn without_the_library_view_only_records_that_may_be_left_out_wait() {
    // The same fields `FoldFacts` reads decide which records wait.
    let h = Harness::new().await;
    for (master, file) in [
        ("M1", "KEEP.JPG"),
        ("M2", "DUP.JPG"),
        ("M3", "NOFLAGS.JPG"),
        ("M4", "KEPT.JPG"),
        ("M5", "UNPICKED.JPG"),
    ] {
        let record = h.master(master, file, &jpeg(file)).await;
        h.push(record);
    }
    h.push(asset("A1", "M1"));
    h.push(merged_into("A2", "M2", "A1"));
    h.push(burst_frame("A3", "M3", "B1", 0));
    h.push(burst_frame("A4", "M4", "B1", BURST_KEPT));
    h.push(burst_frame("A5", "M5", "B1", BURST_UNPICKED));
    *h.indexing.lock().unwrap() = StubIndexing::Running;

    let report = h.run().await;
    assert_eq!(report.zones[0].plan.deferred, 2);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/KEEP.JPG", "2023/KEPT.JPG", "2023/NOFLAGS.JPG"]
    );
    assert_eq!(library_view_reads(&h), 0);
}

#[tokio::test]
#[tracing_test::traced_test]
async fn a_failed_library_view_is_read_again_once_more_records_wait() {
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    set_library_view(&h, &["A1", "A3"]);
    h.world.0.lock().unwrap().library_count = Some(5);
    let failed = h.run().await;
    assert_eq!(failed.zones[0].plan.deferred, 2);
    assert_eq!(library_view_reads(&h), 1);
    // iCloud finished indexing, yet the library counts as waiting on its
    // index; the warning says why.
    assert!(failed.zones[0].indexing, "{failed:?}");
    assert!(logs_contain(
        "Until then the library is reported as waiting on iCloud's index (indexing=true)"
    ));

    // Another unpicked frame arrives: the view is read again at once.
    let record = h.master("M5", "FRAME2.JPG", &jpeg("FRAME2.JPG")).await;
    h.push(record);
    h.push(burst_frame("A5", "M5", "B1", BURST_UNPICKED));
    h.world.0.lock().unwrap().library_count = None;
    let settled = h.run().await;
    assert!(settled.complete(), "{settled:?}");
    assert_eq!(library_view_reads(&h), 2);
    assert_eq!(settled.zones[0].plan.folded, 3);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/KEEP.JPG", "2023/PICK.JPG"]
    );
}

#[tokio::test]
#[tracing_test::traced_test]
async fn records_waiting_a_week_for_the_library_view_are_reported_once_a_day() {
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    set_library_view(&h, &["A1", "A3"]);
    *h.indexing.lock().unwrap() = StubIndexing::Running;
    h.run().await;
    let state = h.state().await;
    assert!(
        state
            .get_kv("fold_waiting_since:PrimarySync")
            .await
            .unwrap()
            .is_some()
    );
    // The records started waiting eight days ago.
    state
        .set_kv("fold_waiting_since:PrimarySync", "0")
        .await
        .unwrap();
    state.close().await.unwrap();

    h.run().await;
    h.run().await;
    logs_assert(|lines: &[&str]| {
        match lines
            .iter()
            .filter(|line| line.contains("have waited more than a week"))
            .count()
        {
            1 => Ok(()),
            count => Err(format!("reported {count} times")),
        }
    });

    // Once the view is read, nothing waits and the wait is forgotten.
    *h.indexing.lock().unwrap() = StubIndexing::Finished;
    let settled = h.run().await;
    assert!(settled.complete(), "{settled:?}");
    let state = h.state().await;
    for key in [
        "fold_waiting_since:PrimarySync",
        "fold_waiting_warned:PrimarySync",
    ] {
        assert_eq!(state.get_kv(key).await.unwrap(), None, "{key}");
    }
    state.close().await.unwrap();
}

#[tokio::test]
async fn records_saved_under_the_previous_rule_are_decided_again() {
    // #1372: a build with rule 2 saved every merged and burst record while
    // the library view could not be read.
    let h = Harness::new().await;
    merged_and_burst_library(&h).await;
    set_library_view(&h, &["A1", "A2", "A3", "A4"]);
    let seeded = h.run().await;
    assert_eq!(seeded.completeness.done, 4);
    let before = snapshot(&h.photos());
    let state = h.state().await;
    state
        .set_kv(LIBRARY_VIEW_KEY, "2:PrimarySync")
        .await
        .unwrap();
    state.close().await.unwrap();

    // The first cycle of this release decides them again against the view.
    set_library_view(&h, &["A1", "A3"]);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].plan.folded, 2);
    assert_eq!(report.zones[0].drain.downloaded, 0);
    // Their files stay; only their copies stop being wanted.
    assert_eq!(snapshot(&h.photos()), before);
    assert_eq!(report.completeness.done, 2);
}
