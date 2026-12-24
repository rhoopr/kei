//! Metadata rewrites interrupted by a crash, and the temporary files they leave.

use super::*;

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

/// #1403: Samba stores a file created under a dot name as hidden, the flag
/// stays when the file is renamed, and opening a hidden file to overwrite it
/// fails. On a Samba share this fails for a rewrite prepared under such a name.
#[tokio::test]
async fn a_photo_and_sidecar_kei_wrote_metadata_into_can_be_overwritten() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(super::rating_and_sidecar);
    downloaded_photo(&h).await;
    assert_ne!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
    let refused: Vec<_> = ["2023/IMG_0001.JPG", "2023/IMG_0001.JPG.xmp"]
        .into_iter()
        .filter_map(|name| {
            let error = std::fs::write(h.photos().join(name), b"edited").err()?;
            Some((name, error))
        })
        .collect();
    assert!(refused.is_empty(), "{refused:?}");
}

/// Where a run killed mid-rewrite of `2023/IMG_0001.JPG` left its
/// temporary file, relative to the download folder.
const KILLED_TEMP: &str = "2023/kei-metadata-999-0.kei-part";

/// One photo, downloaded with the harness's settings.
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
    record_receipt(h, &temp, bytes).await;
    temp
}

/// Record the receipt a run that prepared `bytes` in the file now at
/// `prepared` writes, as `set_pending_embed` writes it.
async fn record_receipt(h: &Harness, prepared: &Path, bytes: &[u8]) {
    let identity = crate::fs_util::file_identity(&std::fs::File::open(prepared).unwrap()).unwrap();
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
            ["2023/IMG_0001.JPG", "2023/kei-metadata-999-0.kei-part"]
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

/// What a run killed right after swapping an embedded rewrite in, on Linux
/// or macOS, left: the copy holds `published`, the bytes kei wrote, and the
/// temporary path holds the photo's previous bytes, which its row records.
async fn killed_after_swapping(h: &Harness, published: &[u8]) -> PathBuf {
    let copy = h.photos().join("2023/IMG_0001.JPG");
    let temp = h.photos().join(KILLED_TEMP);
    std::fs::rename(&copy, &temp).unwrap();
    std::fs::write(&copy, published).unwrap();
    record_receipt(h, &copy, published).await;
    temp
}

/// A run killed after swapping an embedded rewrite in, before removing the
/// photo's previous bytes from the temporary path, left a full-size copy
/// of the photo there. The copy holds the bytes kei wrote and the file
/// holds the bytes the row recorded before the rewrite, so the next sync
/// removes it instead of listing it as a file kei did not write.
#[tokio::test]
async fn contract_temp_file_delete_requires_durable_ownership_the_previous_version_a_swap_left_is_removed()
 {
    let h = Harness::new().await;
    downloaded_photo(&h).await;
    let temp = killed_after_swapping(&h, &prepared()).await;

    *h.tweak.lock().unwrap() = Some(rating);
    let report = h.run().await;
    assert!(!temp.exists(), "the previous version is removed");
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
    assert_written_then_quiet(&h, &report).await;
    assert_eq!(listed_temps(&h).await, [], "nothing to list");
}

/// The previous version a swap left stays when the copy no longer holds
/// the bytes kei wrote, since kei cannot tell the swap finished, and when
/// the file no longer holds the bytes the row recorded. A copy the user
/// edited keeps the edit and counts as locally modified.
#[tokio::test]
async fn contract_temp_file_delete_requires_durable_ownership_the_previous_version_stays_unless_the_swap_is_proven()
 {
    fn copy_edited(h: &Harness, _temp: &Path) {
        std::fs::write(h.photos().join("2023/IMG_0001.JPG"), b"edited by the user").unwrap();
    }
    fn previous_edited(_h: &Harness, temp: &Path) {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new().append(true).open(temp).unwrap();
        file.write_all(b" and edited").unwrap();
    }
    for (change, user_edited) in [
        (copy_edited as fn(&Harness, &Path), true),
        (previous_edited, false),
    ] {
        let h = Harness::new().await;
        downloaded_photo(&h).await;
        let temp = killed_after_swapping(&h, &prepared()).await;
        change(&h, &temp);
        let kept = std::fs::read(&temp).unwrap();

        *h.tweak.lock().unwrap() = Some(rating);
        h.run().await;
        assert_eq!(
            std::fs::read(&temp).unwrap(),
            kept,
            "the file is left alone"
        );
        let size = u64::try_from(kept.len()).unwrap();
        assert_eq!(listed_temps(&h).await, [(KILLED_TEMP.to_owned(), size)]);
        if user_edited {
            assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), b"edited by the user");
            let (_, state) = recorded(&h, "2023/IMG_0001.JPG").await;
            assert_eq!(state, FileState::Modified);
        }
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
async fn contract_temp_file_delete_requires_durable_ownership_a_file_kei_stopped_writing_is_kept() {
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
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn an_embedded_write_waits_while_an_unidentified_file_blocks_replacing_the_copy() {
    use sha2::Digest as _;
    let h = Harness::new().await;
    downloaded_photo(&h).await;
    let copy = h.photos().join("2023/IMG_0001.JPG");
    let name = copy.file_name().unwrap().as_encoded_bytes();
    let left = copy.with_file_name(format!(".kei-moved-aside-{:x}", sha2::Sha256::digest(name)));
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
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_sidecar_update_waits_while_an_unidentified_file_blocks_replacing_it() {
    use sha2::Digest as _;
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(sidecar);
    downloaded_photo(&h).await;
    let before = h.file("2023/IMG_0001.JPG.xmp").expect("sidecar written");
    let path = h.photos().join("2023/IMG_0001.JPG.xmp");
    let name = path.file_name().unwrap().as_encoded_bytes();
    let left = path.with_file_name(format!(".kei-moved-aside-{:x}", sha2::Sha256::digest(name)));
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
