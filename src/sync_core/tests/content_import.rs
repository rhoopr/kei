//! Opt-in full-folder content matching and checksum-verified adoption
//! (`kei import-existing --match-content`, #1452).

use super::*;
use crate::download::file::full_reads;

async fn push_photo(h: &Harness, index: usize, filename: &str, label: &str) -> (Vec<u8>, String) {
    let bytes = jpeg(label);
    let record = h.master(&format!("M{index}"), filename, &bytes).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(asset(&format!("A{index}"), &format!("M{index}")));
    (bytes, checksum)
}

async fn run_content(
    h: &Harness,
    zones: &[&str],
    dry_run: bool,
    cancel: &CancellationToken,
) -> content_match::MatchReport {
    let state = h.state().await;
    let config = h.config();
    let zones: Vec<String> = zones.iter().map(|z| (*z).to_owned()).collect();
    content_match::match_by_content(&state, &config, &zones, dry_run, cancel)
        .await
        .unwrap()
}

/// #1452 PR 2: state-transition proof across an already-imported catalogue,
/// read-only dry-run and real adoption, idempotency, and a follow-up sync.
///
/// Covers:
/// - deeply nested renamed folder (`archive/old-backup/renamed.jpg`)
/// - flat file at the root of `[download].directory` (`flat-photo.jpg`)
/// - Live Photo still + `.MOV` under arbitrary renamed paths
/// - same-size decoy + real match disambiguation
/// - one photo in two albums with a single file on disk inside Album B's
///   folder (adopts Album B's copy, leaves Album A's copy pending)
/// - unrelated non-matching sizes are never opened or read
#[tokio::test]
async fn contract_content_adoption_requires_icloud_checksum_verifies_and_adopts_in_place() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.folder_structure = "%Y/%m/%d".into();
        config.paths.folder_structure_albums = "Albums/{album}".into();
        config.albums = crate::selection::AlbumSelector::All {
            excluded: Default::default(),
        };
    });

    // 1. Renamed file in an arbitrary nested folder.
    let (nested_bytes, _) = push_photo(&h, 1, "IMG_0001.JPG", "nested-backup-photo").await;
    // 2. Flat file directly under `[download].directory`.
    let (flat_bytes, _) = push_photo(&h, 2, "IMG_0002.JPG", "flat-root-photo").await;
    // 3. Live Photo (still + MOV) moved into renamed folders.
    let live_still = jpeg("live-still-content");
    let live_mov = mov("live-motion-content");
    let mut live_master = h.master("M3", "IMG_0003.JPG", &live_still).await;
    live_master["fields"]["resOriginalVidComplRes"] =
        served_resource(&h, "M3-mov", &live_mov).await;
    live_master["fields"]["resOriginalVidComplFileType"] =
        json!({"value": "com.apple.quicktime-movie"});
    h.push(live_master);
    h.push(asset("A3", "M3"));
    // 4. Two untracked files of the exact same byte size in different folders;
    //    only one matches iCloud's checksum.
    let (disambig_bytes, _) = push_photo(&h, 4, "IMG_0004.JPG", "right-content!").await;
    let wrong_same_size = jpeg("wrong-content!");
    assert_eq!(wrong_same_size.len(), disambig_bytes.len());
    // 5. One photo in two albums (Family + Trip) with a single file on disk
    //    sitting inside `Albums/Trip/` under another filename.
    h.push(album("AL_FAM", "Family"));
    h.push(album("AL_TRIP", "Trip"));
    let (two_album_bytes, _) = push_photo(&h, 5, "IMG_0005.JPG", "shared-across-albums").await;
    h.push(member("A5", "AL_FAM"));
    h.push(member("A5", "AL_TRIP"));

    // Unrelated file whose size matches no pending copy (must never be read).
    let unrelated_bytes = jpeg("unrelated-extra-long-payload-no-pending-copy-has-this-size");

    write_files(
        &h,
        &[
            ("archive/old-backup/renamed.jpg", nested_bytes.clone()),
            ("flat-photo.jpg", flat_bytes.clone()),
            ("exported/live/still_copy.jpg", live_still.clone()),
            ("exported/videos/motion_copy.mov", live_mov.clone()),
            ("box-a/decoy.jpg", wrong_same_size.clone()),
            ("box-b/real.jpg", disambig_bytes.clone()),
            ("Albums/Trip/vacation_pic.jpg", two_album_bytes.clone()),
            ("misc/unrelated.jpg", unrelated_bytes),
        ],
    );
    let before_disk = snapshot(&h.photos());

    // Step 1: Normal import-existing adopts none of these (7 pending copies:
    // A1, A2, A3 still, A3 mov, A4, A5 Family, A5 Trip).
    let (import_report, _) = import_existing(&h).await;
    assert_eq!(import_report.zones[0].drain.adopted, 0);
    assert_eq!(import_report.completeness.pending, 7);

    // Clear read counters before dry-run.
    let _ = full_reads::take_all(|_| true);

    // Step 2: Dry-run verifies all 6 unique matches, counts 1 extra album copy,
    // never reads the unrelated file, and leaves SQLite untouched.
    let dry = run_content(&h, &["PrimarySync"], true, &CancellationToken::new()).await;
    assert_eq!(dry.matched.len(), 6, "{dry:?}");
    assert_eq!(dry.extra_copies, 1, "{dry:?}");
    assert!(dry.ambiguous.is_empty(), "{dry:?}");
    assert_eq!(dry.mismatched, 0, "{dry:?}");
    assert_eq!(dry.unverifiable, 0, "{dry:?}");
    assert_eq!(
        full_reads::take(&h.photos().join("misc/unrelated.jpg")),
        0,
        "non-size-matched files must never be opened or hashed"
    );
    // Each size-matched file is read at most once.
    assert_eq!(
        full_reads::take(&h.photos().join("box-b/real.jpg")),
        1,
        "size-matched candidate should be hashed in a single read"
    );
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
        for dir in [
            "archive/old-backup",
            "archive",
            "exported/live",
            "exported/videos",
            "exported",
            "box-a",
            "box-b",
            "Albums/Trip",
            "Albums",
            "misc",
        ] {
            std::fs::set_permissions(h.photos().join(dir), std::fs::Permissions::from_mode(0o555))
                .unwrap();
        }
    }

    let adopted = run_content(&h, &["PrimarySync"], false, &CancellationToken::new()).await;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for dir in [
            "archive",
            "archive/old-backup",
            "exported",
            "exported/live",
            "exported/videos",
            "box-a",
            "box-b",
            "Albums",
            "Albums/Trip",
            "misc",
        ] {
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

    assert_eq!(adopted.matched.len(), 6, "{adopted:?}");
    assert_eq!(adopted.extra_copies, 1, "{adopted:?}");
    assert_eq!(adopted.matched, dry.matched, "dry run and apply must agree");
    assert_eq!(
        snapshot(&h.photos()),
        before_disk,
        "no file may be created, moved, renamed or changed on disk"
    );

    // Durable state checks: existing paths preserved, sha256 == source_sha, may_replace = 1.
    for (path, expected_bytes) in [
        ("archive/old-backup/renamed.jpg", &nested_bytes),
        ("flat-photo.jpg", &flat_bytes),
        ("exported/live/still_copy.jpg", &live_still),
        ("exported/videos/motion_copy.mov", &live_mov),
        ("box-b/real.jpg", &disambig_bytes),
        ("Albums/Trip/vacation_pic.jpg", &two_album_bytes),
    ] {
        let row = row_at(&h, path).await;
        assert_eq!(row.state, state::FileState::Done, "{path}");
        assert!(row.may_replace, "{path}");
        assert_eq!(
            row.sha256.as_deref(),
            Some(sha256_hex(expected_bytes).as_str()),
            "{path}"
        );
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

    // Affinity check: Trip's album copy adopted `Albums/Trip/vacation_pic.jpg`,
    // while Family's album copy stayed pending at its planned path.
    let trip_row = row_at(&h, "Albums/Trip/vacation_pic.jpg").await;
    assert_eq!(trip_row.album, "AL_TRIP");
    let fam_row = row_at(&h, "Albums/Family/IMG_0005.JPG").await;
    assert_eq!(fam_row.album, "AL_FAM");
    assert_eq!(fam_row.state, state::FileState::Pending);

    // Wrong same-size decoy stayed untracked.
    assert!(
        h.state()
            .await
            .file_at("box-a/decoy.jpg")
            .await
            .unwrap()
            .is_none()
    );

    // Step 4: Idempotency: running content matching again finds 0 new matches.
    let second = run_content(&h, &["PrimarySync"], false, &CancellationToken::new()).await;
    assert!(second.matched.is_empty(), "{second:?}");
    assert_eq!(second.already_tracked, 1, "{second:?}");

    // Step 5: Real follow-up sync downloads ONLY the 1 remaining Family album
    // copy; none of the 6 adopted copies are downloaded.
    let sync_report = h.run().await;
    assert_eq!(sync_report.zones[0].drain.downloaded, 1, "{sync_report:?}");
    assert_eq!(sync_report.completeness.pending, 0);
    assert_eq!(sync_report.completeness.done, 7);
    assert_eq!(
        std::fs::read(h.photos().join("Albums/Family/IMG_0005.JPG")).unwrap(),
        two_album_bytes
    );

    // Steady-state cycle is completely quiet.
    assert_quiet(&h, 0).await;
}

/// #1452 PR 2: fail-closed contract checks for mismatches, unknown checksum
/// formats, duplicate identical files (1-to-2 and 2-to-2), symlinks, folded
/// `path_key` collisions, kei internal temp/staging files, `@eaDir`, and
/// already-tracked paths.
#[tokio::test]
async fn contract_content_adoption_requires_icloud_checksum_rejects_unproven_ambiguous_and_unsafe()
{
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.folder_structure = "%Y/%m/%d".into();
        config.paths.folder_structure_albums = "Albums/{album}".into();
        config.albums = crate::selection::AlbumSelector::All {
            excluded: Default::default(),
        };
    });

    // 1. 1-byte mismatch of the same size -> mismatched, left pending.
    let (mismatch_expected, _) = push_photo(&h, 1, "IMG_0001.JPG", "mismatch-a").await;
    let mismatch_actual = jpeg("mismatch-b");
    assert_eq!(mismatch_expected.len(), mismatch_actual.len());

    // 2. Unknown checksum format (0x02 prefix) -> unverifiable, fail closed.
    let unknown_bytes = jpeg("unknown-checksum-format");
    let mut unknown_master = h.master("M2", "IMG_0002.JPG", &unknown_bytes).await;
    let mut bogus = vec![0x02_u8; 21];
    bogus[1..].fill(0x55);
    unknown_master["fields"]["resOriginalRes"]["value"]["fileChecksum"] =
        json!(base64::engine::general_purpose::STANDARD.encode(bogus));
    h.push(unknown_master);
    h.push(asset("A2", "M2"));

    // 3. Two byte-identical untracked files for 1 wanted copy -> ambiguous.
    let (dup_single_bytes, _) = push_photo(&h, 3, "IMG_0003.JPG", "dup-single-photo").await;

    // 4. Two byte-identical untracked files for 2 wanted copies (two albums) ->
    //    both fail closed as ambiguous (strictly idempotent).
    h.push(album("AL_1", "One"));
    h.push(album("AL_2", "Two"));
    let (dup_multi_bytes, _) = push_photo(&h, 4, "IMG_0004.JPG", "dup-two-albums").await;
    h.push(member("A4", "AL_1"));
    h.push(member("A4", "AL_2"));

    // 5. File only present as kei internal temp/staging files and inside @eaDir ->
    //    never adopted.
    let (internal_bytes, _) = push_photo(&h, 5, "IMG_0005.JPG", "kei-internal-only").await;

    // 6. Already tracked photo (adopted at planned path by normal import) plus
    //    a second photo with the exact same bytes -> already tracked, not stolen.
    let (tracked_bytes, _) = push_photo(&h, 6, "IMG_0006.JPG", "already-tracked-photo").await;
    let dup_record = h.master("M7", "IMG_0007.JPG", &tracked_bytes).await;
    h.push(dup_record);
    h.push(asset("A7", "M7"));

    // 7. Photo whose only matching bytes sit behind a symlinked folder / file ->
    //    refused, never followed.
    let (linked_bytes, _) = push_photo(&h, 8, "IMG_0008.JPG", "symlinked-photo").await;

    write_files(
        &h,
        &[
            ("other/wrong.jpg", mismatch_actual),
            ("other/unknown.jpg", unknown_bytes),
            ("dup-a/copy1.jpg", dup_single_bytes.clone()),
            ("dup-b/copy2.jpg", dup_single_bytes),
            ("dup-multi-a/x.jpg", dup_multi_bytes.clone()),
            ("dup-multi-b/y.jpg", dup_multi_bytes),
            ("temp/IMG_0005.JPG.kei-part", internal_bytes.clone()),
            ("temp/IMG_0005.JPG.kei-tmp", internal_bytes.clone()),
            ("temp/.kei-moved-aside-1234", internal_bytes.clone()),
            ("temp/kei-metadata-1-2.kei-tmp", internal_bytes.clone()),
            ("@eaDir/IMG_0005.JPG", internal_bytes),
            // Place M6 at its exact planned path so normal import adopts it first.
            ("2023/11/14/IMG_0006.JPG", tracked_bytes),
        ],
    );

    #[cfg(unix)]
    let outside = {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("escaped.jpg"), &linked_bytes).unwrap();
        std::os::unix::fs::symlink(outside.path(), h.photos().join("linked-dir")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("escaped.jpg"),
            h.photos().join("linked-file.jpg"),
        )
        .unwrap();
        outside
    };
    #[cfg(not(unix))]
    let _ = linked_bytes;

    // Normal import adopts only M6 (at 2023/11/14/IMG_0006.JPG).
    let (import_report, _) = import_existing(&h).await;
    assert_eq!(import_report.zones[0].drain.adopted, 1);
    assert_eq!(import_report.completeness.pending, 8);

    // Content match must adopt NONE of the 8 pending copies.
    let report = run_content(&h, &["PrimarySync"], false, &CancellationToken::new()).await;
    assert!(report.matched.is_empty(), "{report:?}");
    assert_eq!(report.mismatched, 1, "{report:?}");
    assert_eq!(report.unverifiable, 1, "{report:?}");
    // 1 row for A3 + 2 album rows for A4 = 3 ambiguous entries.
    assert_eq!(report.ambiguous.len(), 3, "{report:?}");
    assert_eq!(report.already_tracked, 1, "{report:?}");
    #[cfg(unix)]
    {
        assert!(
            report.unreadable >= 2,
            "symlinked dir and file should be reported unreadable: {report:?}"
        );
        drop(outside);
    }

    // All 8 copies remain pending.
    assert_eq!(h.state().await.completeness().await.unwrap().pending, 8);
}

/// #1452 PR 2: folded `path_key` collisions (both against a tracked file and
/// between two untracked candidates on a case-sensitive filesystem) and
/// cancellation / changed-folder guards.
#[tokio::test]
async fn contract_content_adoption_requires_icloud_checksum_guards_folded_keys_and_cancel() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m/%d".into());

    let (photo_a, _) = push_photo(&h, 1, "IMG_0001.JPG", "folded-key-photo-a").await;
    let (photo_b, _) = push_photo(&h, 2, "IMG_0002.JPG", "folded-key-photo-bb").await;
    assert_ne!(photo_a.len(), photo_b.len());

    // On case-sensitive storage (Linux), put two distinct files that share one
    // folded `path_key`: `misc/Photo.JPG` and `misc/photo.jpg`.
    write_files(
        &h,
        &[
            ("misc/Photo.JPG", photo_a.clone()),
            ("misc/photo.jpg", photo_b.clone()),
        ],
    );

    // Normal import leaves both pending.
    let (import_report, _) = import_existing(&h).await;
    assert_eq!(import_report.completeness.pending, 2);
    let distinct_files = std::fs::read_dir(h.photos().join("misc")).unwrap().count();

    if distinct_files == 2 {
        // Dry-run and apply must adopt at most one and reject the folded-name clash.
        let dry = run_content(&h, &["PrimarySync"], true, &CancellationToken::new()).await;
        assert_eq!(dry.matched.len(), 1, "{dry:?}");
        assert_eq!(dry.already_tracked, 1, "{dry:?}");

        let applied = run_content(&h, &["PrimarySync"], false, &CancellationToken::new()).await;
        assert_eq!(applied.matched, dry.matched);
        assert_eq!(applied.already_tracked, 1, "{applied:?}");

        // Re-running must still refuse the second file because its folded key
        // is already held by the first adopted row in `files`.
        let rerun = run_content(&h, &["PrimarySync"], false, &CancellationToken::new()).await;
        assert!(rerun.matched.is_empty(), "{rerun:?}");
        assert_eq!(rerun.already_tracked, 1, "{rerun:?}");
    }

    // Cancellation before start stops cleanly with `interrupted = true`.
    let cancel = CancellationToken::new();
    cancel.cancel();
    let cancelled = run_content(&h, &["PrimarySync"], false, &cancel).await;
    assert!(cancelled.interrupted);
    assert!(cancelled.matched.is_empty());

    // Changed download folder refuses cleanly.
    let other_dir = tempfile::tempdir().unwrap();
    let state = h.state().await;
    let mut cfg = h.config();
    cfg.directory = other_dir.path().to_path_buf();
    let err = content_match::match_by_content(
        &state,
        &cfg,
        &["PrimarySync".to_owned()],
        true,
        &CancellationToken::new(),
    )
    .await
    .expect_err("changed download folder must refuse");
    assert!(
        format!("{err:#}").contains("[download].directory"),
        "{err:#}"
    );
}

/// #1452 PR 2: unselected library pending rows are never hashed or adopted,
/// same-size copies whose only candidate was claimed by another photo count as
/// `already_tracked` (not `mismatched`), files placed at a pending row's own
/// planned path are adopted by that row, and carried-over `imported` paths are
/// never stolen.
#[tokio::test]
async fn contract_content_adoption_requires_icloud_checksum_isolates_libraries_imported_and_counts()
{
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m/%d".into());

    // 1. Two same-size PrimarySync copies: only photo 1's bytes exist on disk.
    //    Photo 1 adopts it; photo 2 must count as `already_tracked`, not `mismatched`.
    let (same_size_a, _) = push_photo(&h, 1, "IMG_0001.JPG", "same-size-aaa").await;
    let (same_size_b, _) = push_photo(&h, 2, "IMG_0002.JPG", "same-size-bbb").await;
    assert_eq!(same_size_a.len(), same_size_b.len());

    // 2. PrimarySync pending copy whose file is later placed directly at its
    //    own planned path (`PathKeyOwner::PendingRow`).
    let (own_planned_bytes, _) = push_photo(&h, 3, "IMG_0003.JPG", "own-planned-path").await;

    // 3. PrimarySync pending copy whose bytes sit at a path held by `imported`
    //    (carried over from an upgrade / reset state): must never be adopted.
    let (imported_bytes, imported_ck) =
        push_photo(&h, 4, "IMG_0004.JPG", "carried-over-copy").await;

    // 4. PrimarySync pending copy with the exact same byte length as a pending
    //    row in an UNSELECTED Shared Library (`SharedSync-OTHER`).
    let (shared_same_len_primary, _) =
        push_photo(&h, 5, "IMG_0005.JPG", "shared-len-primary-1").await;
    let shared_bytes = jpeg("shared-len-unselect2");
    assert_eq!(shared_same_len_primary.len(), shared_bytes.len());
    let shared_checksum = crate::download::file::icloud_checksum_for_tests(&shared_bytes);

    // Seed initial directory with only photo 1's relocated copy so normal
    // import leaves all 5 PrimarySync rows pending.
    write_files(&h, &[("relocated/photo1.jpg", same_size_a.clone())]);
    let (import_report, _) = import_existing(&h).await;
    assert_eq!(import_report.zones[0].drain.adopted, 0);
    assert_eq!(import_report.completeness.pending, 5);

    // Insert a pending row for an unselected Shared Library and a carried-over
    // `imported` row directly into state, then place their files plus photo 3's
    // file at its own planned path on disk.
    let shared_rel = "SharedSync-OTHER/2023/11/14/SHARED.JPG";
    let imported_rel = "legacy/carried.jpg";
    {
        let conn = rusqlite::Connection::open(h.state_path()).unwrap();
        conn.execute(
            "INSERT INTO files (zone, asset, rendition, album, slot, path, size, checksum, state, wanted, path_key)
             VALUES (?1, 'AS1', 'original', '', '', ?2, ?3, ?4, 'pending', 1, ?5)",
            rusqlite::params![
                "SharedSync-OTHER",
                shared_rel,
                shared_bytes.len() as i64,
                shared_checksum,
                crate::download::paths::path_key(shared_rel),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO imported (path, zone, master, rendition, size, sha256, checksum, path_key)
             VALUES (?1, 'PrimarySync', 'M4', 'original', ?2, ?3, ?4, ?5)",
            rusqlite::params![
                imported_rel,
                imported_bytes.len() as i64,
                sha256_hex(&imported_bytes),
                imported_ck,
                crate::download::paths::path_key(imported_rel),
            ],
        )
        .unwrap();
    }

    write_files(
        &h,
        &[
            ("2023/11/14/IMG_0003.JPG", own_planned_bytes.clone()),
            (imported_rel, imported_bytes),
            (shared_rel, shared_bytes),
        ],
    );

    let _ = full_reads::take_all(|_| true);

    // Run content matching for PrimarySync only.
    let report = run_content(&h, &["PrimarySync"], false, &CancellationToken::new()).await;

    // Photo 1 (relocated) and photo 3 (own planned path) adopted; nothing else.
    assert_eq!(report.matched.len(), 2, "{report:?}");
    let matched_paths: Vec<&str> = report
        .matched
        .iter()
        .map(|m| m.candidate.as_str())
        .collect();
    assert!(
        matched_paths.contains(&"relocated/photo1.jpg"),
        "{report:?}"
    );
    assert!(
        matched_paths.contains(&"2023/11/14/IMG_0003.JPG"),
        "{report:?}"
    );

    // Photo 2 (claimed by photo 1), photo 4 (held by `imported`), and photo 5
    // (same size as unselected Shared Library pending row) must all count as
    // `already_tracked` with zero false `mismatched` counts.
    assert_eq!(report.mismatched, 0, "{report:?}");
    assert_eq!(report.already_tracked, 3, "{report:?}");

    // The unselected Shared Library's file and the `imported` file were never
    // opened or hashed.
    assert_eq!(
        full_reads::take(&h.photos().join(shared_rel)),
        0,
        "unselected library pending row's file must not be hashed"
    );
    assert_eq!(
        full_reads::take(&h.photos().join(imported_rel)),
        0,
        "imported table path must not be hashed"
    );

    // Durable state confirms photo 3 adopted in place and unselected row untouched.
    let p3 = row_at(&h, "2023/11/14/IMG_0003.JPG").await;
    assert_eq!(p3.state, state::FileState::Done);
    assert_eq!(
        p3.sha256.as_deref(),
        Some(sha256_hex(&own_planned_bytes).as_str())
    );
    let shared_row = row_at(&h, shared_rel).await;
    assert_eq!(shared_row.state, state::FileState::Pending);
}
