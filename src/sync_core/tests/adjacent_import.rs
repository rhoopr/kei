//! Opt-in adjacent-day and same-folder candidate discovery and checksum-verified
//! adoption (`kei import-existing --match-adjacent-days`, #1502).

use super::*;

/// Push a dated master+asset whose capture instant is `2023-11-15T02:00:00Z`
/// with `offset` seconds (e.g. `-5 * 3600` -> 2023-11-14 in New York,
/// `+9 * 3600` -> 2023-11-15 in Tokyo). Returns the bytes and iCloud checksum.
async fn push_dated(
    h: &Harness,
    index: usize,
    offset: i32,
    filename: &str,
    label: &str,
) -> (Vec<u8>, String) {
    let bytes = jpeg(label);
    let record = h.master(&format!("M{index}"), filename, &bytes).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(with_fields(
        asset(&format!("A{index}"), &format!("M{index}")),
        json!({
            "assetDate": {"value": 1_700_013_600_000.0_f64},
            "timeZoneOffset": {"value": offset}
        }),
    ));
    (bytes, checksum)
}

async fn run_adjacent(
    h: &Harness,
    zones: &[&str],
    dry_run: bool,
    cancel: &CancellationToken,
) -> adjacent::AdjacentReport {
    let state = h.state().await;
    let config = h.config();
    let zones: Vec<String> = zones.iter().map(|z| (*z).to_owned()).collect();
    adjacent::match_adjacent_days(&state, &config, &zones, dry_run, cancel)
        .await
        .unwrap()
}

/// #1502: state-transition proof across an already-imported catalogue,
/// read-only dry-run and real adoption, and a quiet follow-up sync.
///
/// Covers +1 day, -1 day, Live Photo still + MOV, same-day different filename,
/// adjacent-day different filename, and disambiguating two same-size files
/// where only one matches iCloud's checksum.
#[tokio::test]
async fn contract_adjacent_day_adoption_requires_icloud_checksum_verifies_and_adopts_in_place() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m/%d".into());

    // 1. New York evening (-05:00 -> planned 2023/11/14), on disk at +1 day (2023/11/15).
    let (ny_bytes, _) = push_dated(&h, 1, -5 * 3600, "IMG_0001.JPG", "ny-evening").await;
    // 2. Tokyo morning (+09:00 -> planned 2023/11/15), on disk at -1 day (2023/11/14).
    let (tokyo_bytes, _) = push_dated(&h, 2, 9 * 3600, "IMG_0002.JPG", "tokyo-morning").await;
    // 3. Live Photo (still + MOV) at -05:00, both sitting at +1 day (2023/11/15).
    let live_still = jpeg("live-still");
    let live_mov = mov("live-motion");
    let mut live_master = h.master("M3", "IMG_0003.JPG", &live_still).await;
    live_master["fields"]["resOriginalVidComplRes"] =
        served_resource(&h, "M3-mov", &live_mov).await;
    live_master["fields"]["resOriginalVidComplFileType"] =
        json!({"value": "com.apple.quicktime-movie"});
    h.push(live_master);
    h.push(with_fields(
        asset("A3", "M3"),
        json!({
            "assetDate": {"value": 1_700_013_600_000.0_f64},
            "timeZoneOffset": {"value": -5 * 3600}
        }),
    ));
    // 4. Same-day different filename.
    let (same_day_bytes, _) = push_dated(&h, 4, -5 * 3600, "IMG_0004.JPG", "same-day").await;
    // 5. Adjacent-day different filename.
    let (adj_diff_bytes, _) = push_dated(&h, 5, -5 * 3600, "IMG_0005.JPG", "adj-diff").await;
    // 6. Two untracked files of the exact same byte size in +1 day: only one matches iCloud's checksum.
    let (disambig_bytes, _) = push_dated(&h, 6, -5 * 3600, "IMG_0006.JPG", "right-one!").await;
    let wrong_same_size = jpeg("wrong-one!");
    assert_eq!(wrong_same_size.len(), disambig_bytes.len());

    write_files(
        &h,
        &[
            ("2023/11/15/IMG_0001.JPG", ny_bytes.clone()),
            ("2023/11/14/IMG_0002.JPG", tokyo_bytes.clone()),
            ("2023/11/15/IMG_0003.JPG", live_still.clone()),
            ("2023/11/15/IMG_0003.MOV", live_mov.clone()),
            ("2023/11/14/ORIG_0004.JPG", same_day_bytes.clone()),
            ("2023/11/15/ORIG_0005.JPG", adj_diff_bytes.clone()),
            ("2023/11/15/IMG_0006_a.JPG", wrong_same_size.clone()),
            ("2023/11/15/IMG_0006_b.JPG", disambig_bytes.clone()),
        ],
    );
    let before_disk = snapshot(&h.photos());

    // Step 1: Normal import-existing adopts none of these (all stay pending).
    let (import_report, _) = import_existing(&h).await;
    assert_eq!(import_report.zones[0].drain.adopted, 0);
    assert_eq!(import_report.completeness.pending, 7);

    // Step 2: Dry run against the already-imported catalogue verifies all 7
    // without changing SQLite or files.
    let dry = run_adjacent(&h, &["PrimarySync"], true, &CancellationToken::new()).await;
    assert_eq!(dry.matched.len(), 7, "{dry:?}");
    assert!(dry.ambiguous.is_empty(), "{dry:?}");
    assert_eq!(dry.mismatched, 0);
    assert_eq!(dry.unverifiable, 0);
    assert_eq!(
        h.state().await.completeness().await.unwrap().pending,
        7,
        "dry run must not mutate state"
    );

    // Step 3: Make the archive read-only on Unix and run real adoption.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in sorted_files(&h.photos()) {
            std::fs::set_permissions(
                h.photos().join(file),
                std::fs::Permissions::from_mode(0o444),
            )
            .unwrap();
        }
        for dir in ["2023/11/14", "2023/11/15"] {
            std::fs::set_permissions(h.photos().join(dir), std::fs::Permissions::from_mode(0o555))
                .unwrap();
        }
    }

    let adopted = run_adjacent(&h, &["PrimarySync"], false, &CancellationToken::new()).await;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for dir in ["2023/11/14", "2023/11/15"] {
            std::fs::set_permissions(h.photos().join(dir), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        for file in sorted_files(&h.photos()) {
            std::fs::set_permissions(
                h.photos().join(file),
                std::fs::Permissions::from_mode(0o644),
            )
            .unwrap();
        }
    }

    assert_eq!(adopted.matched.len(), 7, "{adopted:?}");
    assert_eq!(adopted.matched, dry.matched, "dry run and apply must agree");
    assert_eq!(
        snapshot(&h.photos()),
        before_disk,
        "no file may be created, moved, renamed or changed on disk"
    );

    // Durable state checks: existing paths preserved, sha256 + source_sha recorded, may_replace = 1.
    for (path, expected_bytes) in [
        ("2023/11/15/IMG_0001.JPG", &ny_bytes),
        ("2023/11/14/IMG_0002.JPG", &tokyo_bytes),
        ("2023/11/15/IMG_0003.JPG", &live_still),
        ("2023/11/15/IMG_0003.MOV", &live_mov),
        ("2023/11/14/ORIG_0004.JPG", &same_day_bytes),
        ("2023/11/15/ORIG_0005.JPG", &adj_diff_bytes),
        ("2023/11/15/IMG_0006_b.JPG", &disambig_bytes),
    ] {
        let row = row_at(&h, path).await;
        assert_eq!(row.state, state::FileState::Done, "{path}");
        assert!(row.may_replace, "{path}");
        assert_eq!(
            row.sha256.as_deref(),
            Some(sha256_hex(expected_bytes).as_str()),
            "{path}"
        );
        // Verify source_sha was also recorded equal to sha256.
        let source_sha: Option<String> = rusqlite::Connection::open(h.state_path())
            .unwrap()
            .query_row(
                "SELECT source_sha FROM files WHERE path = ?1",
                [path],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            source_sha.as_deref(),
            Some(sha256_hex(expected_bytes).as_str()),
            "source_sha must match verified bytes for {path}"
        );
    }
    // The wrong same-size file was left untouched and untracked.
    assert!(
        h.state()
            .await
            .file_at("2023/11/15/IMG_0006_a.JPG")
            .await
            .unwrap()
            .is_none()
    );

    // Step 4: Steady-state sync downloads nothing and reports complete.
    assert_quiet(&h, 0).await;
}

/// #1502: fail-closed behavior for mismatches, unknown checksum formats,
/// byte-identical duplicates, files two days away, already-tracked files, and
/// two pending copies sharing one fileChecksum.
#[tokio::test]
async fn contract_adjacent_day_adoption_requires_icloud_checksum_rejects_unproven_and_ambiguous() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m/%d".into());

    // 1. Mismatch: same filename and exact byte size at +1 day, 1 differing byte.
    let (m1_bytes, _) = push_dated(&h, 1, -5 * 3600, "IMG_0001.JPG", "mismatch-1").await;
    let mut bad_bytes = m1_bytes.clone();
    *bad_bytes.last_mut().unwrap() ^= 1;

    // 2. Unknown checksum format (version 0x02 instead of 0x01): exact bytes on disk must NOT adopt.
    let m2_bytes = jpeg("unknown-v2-len14");
    let mut m2 = h.master("M2", "IMG_0002.JPG", &m2_bytes).await;
    let mut bad_ck = [0x42_u8; 21];
    bad_ck[0] = 0x02;
    m2["fields"]["resOriginalRes"]["value"]["fileChecksum"] =
        json!(base64::engine::general_purpose::STANDARD.encode(bad_ck));
    h.push(m2);
    h.push(with_fields(
        asset("A2", "M2"),
        json!({
            "assetDate": {"value": 1_700_013_600_000.0_f64},
            "timeZoneOffset": {"value": -5 * 3600}
        }),
    ));

    // 3. Ambiguous: two byte-identical untracked files on disk matching iCloud's checksum.
    let (dup_bytes, _) = push_dated(&h, 3, -5 * 3600, "IMG_0003.JPG", "dup-photo-3").await;

    // 4. Two days away: beyond any UTC offset, even with matching checksum.
    let (far_bytes, _) = push_dated(&h, 4, -5 * 3600, "IMG_0004.JPG", "far-photo-four").await;

    // 5. Already tracked by another saved copy (same bytes in 2023/11/15).
    let (tracked_bytes, tracked_ck) =
        push_dated(&h, 5, 9 * 3600, "IMG_0005.JPG", "tracked-copy-five").await;
    // Another pending photo with the same checksum whose +1 day is 2023/11/15.
    let mut m6 = h.master("M6", "IMG_0006.JPG", &tracked_bytes).await;
    m6["fields"]["resOriginalRes"]["value"]["fileChecksum"] = json!(tracked_ck);
    h.push(m6);
    h.push(with_fields(
        asset("A6", "M6"),
        json!({
            "assetDate": {"value": 1_700_013_600_000.0_f64},
            "timeZoneOffset": {"value": -5 * 3600}
        }),
    ));

    // 7 & 8. Two pending photos with the exact same checksum and only 1 matching file on disk:
    // the first adopts it; the second stays pending (no duplicate path ownership).
    let (shared_bytes, shared_ck) =
        push_dated(&h, 7, -5 * 3600, "IMG_0007.JPG", "twin-bytes-seven-8").await;
    let mut m8 = h.master("M8", "IMG_0008.JPG", &shared_bytes).await;
    m8["fields"]["resOriginalRes"]["value"]["fileChecksum"] = json!(shared_ck);
    h.push(m8);
    h.push(with_fields(
        asset("A8", "M8"),
        json!({
            "assetDate": {"value": 1_700_013_600_000.0_f64},
            "timeZoneOffset": {"value": -5 * 3600}
        }),
    ));

    write_files(
        &h,
        &[
            ("2023/11/15/IMG_0001.JPG", bad_bytes),
            ("2023/11/15/IMG_0002.JPG", m2_bytes),
            ("2023/11/14/IMG_0003_a.JPG", dup_bytes.clone()),
            ("2023/11/15/IMG_0003_b.JPG", dup_bytes),
            ("2023/11/16/IMG_0004.JPG", far_bytes),
            // Exact planned path for A5 (2023/11/15/IMG_0005.JPG), adopted by normal import.
            ("2023/11/15/IMG_0005.JPG", tracked_bytes),
            ("2023/11/15/IMG_0007.JPG", shared_bytes),
        ],
    );

    let (import_report, _) = import_existing(&h).await;
    assert_eq!(
        import_report.zones[0].drain.adopted, 1,
        "only A5 at exact path"
    );

    let report = run_adjacent(&h, &["PrimarySync"], false, &CancellationToken::new()).await;
    assert_eq!(
        report.matched.len(),
        1,
        "only A7 adopts the single twin file: {report:?}"
    );
    assert_eq!(report.matched[0].candidate, "2023/11/15/IMG_0007.JPG");
    assert_eq!(report.mismatched, 1, "A1 1-byte mismatch: {report:?}");
    assert_eq!(
        report.unverifiable, 1,
        "A2 0x02 checksum refused: {report:?}"
    );
    assert_eq!(
        report.ambiguous.len(),
        1,
        "A3 has 2 identical matches: {report:?}"
    );
    assert_eq!(
        report.ambiguous[0].candidates,
        vec![
            "2023/11/14/IMG_0003_a.JPG".to_owned(),
            "2023/11/15/IMG_0003_b.JPG".to_owned(),
        ]
    );
    assert!(
        report.already_tracked >= 2,
        "A6 saw A5's tracked file and A8 saw A7's claimed file: {report:?}"
    );

    // Every rejected copy stays pending at its original planned path.
    for path in [
        "2023/11/14/IMG_0001.JPG",
        "2023/11/14/IMG_0002.JPG",
        "2023/11/14/IMG_0003.JPG",
        "2023/11/14/IMG_0004.JPG",
        "2023/11/14/IMG_0006.JPG",
        "2023/11/14/IMG_0008.JPG",
    ] {
        assert_eq!(
            row_at(&h, path).await.state,
            state::FileState::Pending,
            "{path} must remain pending"
        );
    }
}

/// #1502: respects library boundaries, album boundaries, symlink confinement,
/// and cancellation/resume.
#[tokio::test]
async fn contract_adjacent_day_adoption_requires_icloud_checksum_respects_boundaries_and_links() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.to_owned());
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.folder_structure = "{library}/%Y/%m/%d".into();
        config.paths.folder_structure_albums = "{library}/{album}/%Y/%m/%d".into();
    });

    // Primary unfiled photo (planned PrimarySync/2023/11/14/IMG_0001.JPG);
    // matching file sits in the Shared Library folder -> must NOT cross libraries.
    let (primary_bytes, _) = push_dated(&h, 1, -5 * 3600, "IMG_0001.JPG", "primary-only").await;

    // Shared Library unfiled photo -> planned SharedSync-ABCDEF12/2023/11/14/IMG_0002.JPG;
    // matching file sits in SharedSync-ABCDEF12/2023/11/15/IMG_0002.JPG -> MUST adopt.
    let shared_bytes = jpeg("shared-photo");
    let shared_master = h.master("MS1", "IMG_0002.JPG", &shared_bytes).await;
    h.push_to(SHARED, shared_master);
    h.push_to(
        SHARED,
        with_fields(
            asset("AS1", "MS1"),
            json!({
                "assetDate": {"value": 1_700_013_600_000.0_f64},
                "timeZoneOffset": {"value": -5 * 3600}
            }),
        ),
    );

    // Primary album photo in "Trip": matching file sits in PrimarySync/Trip/2023/11/15/ -> adopts.
    // Another album photo in "Other" only has a file in PrimarySync/2023/11/15/ (unfiled) -> NOT adopted.
    h.push(album("AL1", "Trip"));
    h.push(album("AL2", "Other"));
    let (trip_bytes, _) = push_dated(&h, 3, -5 * 3600, "IMG_0003.JPG", "trip-photo").await;
    h.push(member("A3", "AL1"));
    let (other_bytes, _) = push_dated(&h, 4, -5 * 3600, "IMG_0004.JPG", "other-photo").await;
    h.push(member("A4", "AL2"));

    write_files(
        &h,
        &[
            ("SharedSync-ABCDEF12/2023/11/15/IMG_0001.JPG", primary_bytes),
            ("SharedSync-ABCDEF12/2023/11/15/IMG_0002.JPG", shared_bytes),
            ("PrimarySync/Trip/2023/11/15/IMG_0003.JPG", trip_bytes),
            ("PrimarySync/2023/11/15/IMG_0004.JPG", other_bytes),
        ],
    );

    // Symlink confinement on Unix: neither a linked folder nor a linked file
    // may ever be adopted.
    #[cfg(unix)]
    let _outside = {
        let outside = tempfile::tempdir().unwrap();
        let (link_bytes, _) = push_dated(&h, 5, -5 * 3600, "IMG_0005.JPG", "symlink-leaf").await;
        let outside_file = outside.path().join("outside.jpg");
        std::fs::write(&outside_file, &link_bytes).unwrap();
        std::fs::create_dir_all(h.photos().join("PrimarySync/2023/11/15")).unwrap();
        std::os::unix::fs::symlink(
            &outside_file,
            h.photos().join("PrimarySync/2023/11/15/IMG_0005.JPG"),
        )
        .unwrap();

        // Symlinked adjacent-day folder for album "Linked".
        h.push(album("AL3", "Linked"));
        let (dir_link_bytes, _) = push_dated(&h, 6, -5 * 3600, "IMG_0006.JPG", "symlink-dir").await;
        h.push(member("A6", "AL3"));
        let outside_day = outside.path().join("day15");
        std::fs::create_dir_all(&outside_day).unwrap();
        std::fs::write(outside_day.join("IMG_0006.JPG"), &dir_link_bytes).unwrap();
        std::fs::create_dir_all(h.photos().join("PrimarySync/Linked/2023/11")).unwrap();
        std::os::unix::fs::symlink(
            &outside_day,
            h.photos().join("PrimarySync/Linked/2023/11/15"),
        )
        .unwrap();
        outside
    };

    import_existing(&h).await;

    // Pre-cancelled token stops immediately without adopting anything.
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let stopped = run_adjacent(&h, &["PrimarySync", SHARED], false, &cancelled).await;
    assert!(stopped.interrupted);
    assert!(stopped.matched.is_empty());

    // Real pass adopts only the Shared Library match and the Trip album match.
    let report = run_adjacent(
        &h,
        &["PrimarySync", SHARED],
        false,
        &CancellationToken::new(),
    )
    .await;
    let adopted_paths: Vec<&str> = report
        .matched
        .iter()
        .map(|item| item.candidate.as_str())
        .collect();
    assert_eq!(
        adopted_paths,
        vec![
            "PrimarySync/Trip/2023/11/15/IMG_0003.JPG",
            "SharedSync-ABCDEF12/2023/11/15/IMG_0002.JPG",
        ],
        "{report:?}"
    );
    assert_eq!(
        row_at(&h, "PrimarySync/2023/11/14/IMG_0001.JPG")
            .await
            .state,
        state::FileState::Pending,
        "must not adopt across libraries"
    );
    assert_eq!(
        row_at(&h, "PrimarySync/Other/2023/11/14/IMG_0004.JPG")
            .await
            .state,
        state::FileState::Pending,
        "must not adopt unfiled copy for an album placement"
    );
    #[cfg(unix)]
    {
        assert_eq!(
            row_at(&h, "PrimarySync/2023/11/14/IMG_0005.JPG")
                .await
                .state,
            state::FileState::Pending,
            "must not adopt through a symlinked file"
        );
        assert_eq!(
            row_at(&h, "PrimarySync/Linked/2023/11/14/IMG_0006.JPG")
                .await
                .state,
            state::FileState::Pending,
            "must not adopt through a symlinked folder"
        );
    }
}

/// Regression proof for changed download folder guard: adjacent-day matching
/// must refuse when `[download].directory` differs from the folder recorded in
/// the state database, rather than silently adopting files from another folder.
#[tokio::test]
async fn adjacent_refuses_changed_download_directory() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m/%d".into());

    let (bytes, _) = push_dated(&h, 1, -5 * 3600, "IMG_0001.JPG", "moved-dir-photo").await;
    std::fs::create_dir_all(h.photos()).unwrap();
    import_existing(&h).await;

    let other_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(other_dir.path().join("2023/11/15")).unwrap();
    std::fs::write(other_dir.path().join("2023/11/15/IMG_0001.JPG"), &bytes).unwrap();

    let state = h.state().await;
    let mut config = h.config();
    config.directory = other_dir.path().to_path_buf();
    let err = adjacent::match_adjacent_days(
        &state,
        &config,
        &["PrimarySync".to_owned()],
        false,
        &CancellationToken::new(),
    )
    .await
    .expect_err("changed download folder must be refused");
    let msg = format!("{err:#}");
    assert!(
        msg.contains(&h.photos().display().to_string())
            && msg.contains(&other_dir.path().display().to_string()),
        "error should name both folders: {msg}"
    );
    assert_eq!(
        row_at(&h, "2023/11/14/IMG_0001.JPG").await.state,
        state::FileState::Pending,
        "state must remain untouched"
    );
}

/// Regression proof for failed-row `matched_pending()` accounting, keyset
/// pagination over pending candidates, SQL state counts, and per-copy
/// `already_tracked` counting.
#[tokio::test]
async fn adjacent_tracks_failed_matches_paginates_and_counts_already_tracked_per_copy() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m/%d".into());

    // A1 (pending) and A2 (will be marked failed with sha256 = NULL): both have
    // verified adjacent-day files.
    let (pending_bytes, _) = push_dated(&h, 1, -5 * 3600, "IMG_0001.JPG", "pending-row-1").await;
    let (failed_bytes, _) = push_dated(&h, 2, -5 * 3600, "IMG_0002.JPG", "failed-row-two").await;

    // A3 and A4 are already tracked at their exact paths with the exact same byte
    // length as A5 (pending), so A5 sees TWO tracked same-size files in its
    // search folders -> `already_tracked` must count 1 unmatched copy, not 2 files.
    let (tracked_a, _) = push_dated(&h, 3, 9 * 3600, "IMG_0003.JPG", "same-len-a-12345").await;
    let (tracked_b, _) = push_dated(&h, 4, 9 * 3600, "IMG_0004.JPG", "same-len-b-12345").await;
    let (unmatched_bytes, _) =
        push_dated(&h, 5, -5 * 3600, "IMG_0005.JPG", "same-len-c-12345").await;
    assert_eq!(tracked_a.len(), unmatched_bytes.len());
    assert_eq!(tracked_b.len(), unmatched_bytes.len());

    write_files(
        &h,
        &[
            ("2023/11/15/IMG_0001.JPG", pending_bytes),
            ("2023/11/15/IMG_0002.JPG", failed_bytes),
            ("2023/11/15/IMG_0003.JPG", tracked_a),
            ("2023/11/15/IMG_0004.JPG", tracked_b),
        ],
    );
    import_existing(&h).await;

    // Mark A2 as failed (still unmaterialized: sha256 IS NULL).
    let a2_id = row_at(&h, "2023/11/14/IMG_0002.JPG").await.id;
    h.state()
        .await
        .mark_failed(a2_id, "HTTP 503")
        .await
        .unwrap();

    // Keyset pagination yields all 3 unmaterialized candidates across 1-row pages.
    let state = h.state().await;
    assert_eq!(
        state
            .pending_adoption_candidate_count(vec!["PrimarySync".to_owned()])
            .await
            .unwrap(),
        3
    );
    let mut after_id = 0_i64;
    let mut seen_ids = Vec::new();
    loop {
        let page = state
            .pending_adoption_candidates_page("PrimarySync", after_id, 1)
            .await
            .unwrap();
        if page.is_empty() {
            break;
        }
        assert_eq!(page.len(), 1);
        after_id = page[0].id;
        seen_ids.push(after_id);
    }
    assert_eq!(seen_ids.len(), 3);

    let summary = state
        .import_summary(
            Some(vec!["PrimarySync".to_owned()]),
            std::collections::HashSet::new(),
            20,
        )
        .await
        .unwrap();
    assert_eq!(summary.done, 2);
    assert_eq!(summary.unmatched, 2);

    // Dry run distinguishes pending vs failed matches and counts A5 once in already_tracked.
    let dry = run_adjacent(&h, &["PrimarySync"], true, &CancellationToken::new()).await;
    assert_eq!(dry.matched.len(), 2, "{dry:?}");
    assert_eq!(
        dry.matched_pending(),
        1,
        "only A1 was pending; A2 was failed: {dry:?}"
    );
    let dry_matched_paths = dry.matched.iter().map(|m| m.planned.clone()).collect();
    let dry_summary = state
        .import_summary(Some(vec!["PrimarySync".to_owned()]), dry_matched_paths, 20)
        .await
        .unwrap();
    assert_eq!(dry_summary.done, 2);
    assert_eq!(dry_summary.unmatched, 1);
    assert_eq!(dry_summary.libraries.len(), 1);
    assert_eq!(dry_summary.libraries[0].matched_extra, 2);
    assert_eq!(
        dry.already_tracked, 1,
        "A5 saw two tracked files but is one unmatched copy: {dry:?}"
    );

    // Real run adopts both A1 and failed A2.
    let applied = run_adjacent(&h, &["PrimarySync"], false, &CancellationToken::new()).await;
    assert_eq!(applied.matched.len(), 2);
    assert_eq!(applied.matched_pending(), 1);
    assert_eq!(
        row_at(&h, "2023/11/15/IMG_0001.JPG").await.state,
        state::FileState::Done
    );
    assert_eq!(
        row_at(&h, "2023/11/15/IMG_0002.JPG").await.state,
        state::FileState::Done
    );
}
