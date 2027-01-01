//! Embedded metadata waits on copies kei may not rewrite.

use super::*;

async fn held(h: &Harness) -> state::HeldCopies {
    h.state().await.held_copies().await.unwrap()
}

/// A valid JPEG with the exact same byte length as [`small_jpeg`] but different
/// contents, so sync adopts it by name and size without proving it against
/// iCloud's checksum.
fn unproven_small_jpeg() -> Vec<u8> {
    let mut bytes = small_jpeg();
    bytes[15] = 0x47;
    bytes
}

/// #1048 / #1452: kei does not embed metadata into an unproven file sync found
/// in place; its sidecar is still written. After `kei import-existing` the next
/// sync embeds it.
#[tokio::test]
#[tracing_test::traced_test]
async fn contract_adopted_copy_replace_requires_explicit_import_embedded_metadata_waits_for_import_existing()
 {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(rating_and_sidecar);
    let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
    h.push(m1);
    h.push(favorite("A1", "M1", true));
    let found = unproven_small_jpeg();
    write_files(&h, &[("2023/IMG_0001.JPG", found.clone())]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.adopted, 1);
    assert_eq!(report.zones[0].metadata.held, 1, "{report:?}");
    assert_eq!(report.zones[0].metadata.failed, 0, "{report:?}");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), found);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0001.JPG.xmp"],
        "the sidecar is written and no prepared copy is left"
    );
    assert!(logs_contain("their sidecars were still written"));
    assert_eq!(
        recorded(&h, "2023/IMG_0001.JPG").await,
        (Some(sha256_hex(&found)), FileState::Done)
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
    assert_ne!(written, found);
    assert_eq!(
        recorded(&h, "2023/IMG_0001.JPG").await,
        (Some(sha256_hex(&written)), FileState::Done)
    );
    assert_eq!(held(&h).await, state::HeldCopies::default());
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
}

/// #1452 PR 3: a file sync finds in place whose bytes match iCloud's checksum
/// is proven to be iCloud's bytes, so opt-in metadata embedding runs directly
/// without holding the file as "not written by kei; needs you".
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_proven_found_file_embeds_immediately()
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
    assert_eq!(report.zones[0].metadata.held, 0, "{report:?}");
    assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
    assert_eq!(held(&h).await, state::HeldCopies::default());
    let written = h.file("2023/IMG_0001.JPG").unwrap();
    assert_ne!(written, small_jpeg());
    assert_eq!(
        recorded(&h, "2023/IMG_0001.JPG").await,
        (Some(sha256_hex(&written)), FileState::Done)
    );
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
}

/// #1048: kei does not embed metadata into a read-only copy, even one it
/// downloaded, until the copy is writable again.
#[tokio::test]
#[tracing_test::traced_test]
async fn contract_read_only_copy_is_never_replaced_embedded_metadata_waits_until_it_is_writable() {
    let h = Harness::new().await;
    let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
    h.push(m1);
    h.push(favorite("A1", "M1", true));
    h.run().await;
    let path = h.photos().join("2023/IMG_0001.JPG");
    set_read_only(&path, true);

    *h.tweak.lock().unwrap() = Some(rating);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].metadata.held, 1, "{report:?}");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
    assert_eq!(held(&h).await.read_only, 1);
    // No sidecar is set, so the warning does not mention one.
    assert!(logs_contain("did not get their embedded metadata"));
    assert!(!logs_contain("sidecars were still written"));
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());

    set_read_only(&path, false);
    let report = h.run().await;
    assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
    assert_ne!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
    assert_eq!(held(&h).await, state::HeldCopies::default());
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
}

/// The XMP Toolkit writes a new file; the updated copy keeps the
/// original's permissions.
#[cfg(unix)]
#[tokio::test]
async fn an_embedded_write_keeps_the_copy_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let h = Harness::new().await;
    let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
    h.push(m1);
    h.push(favorite("A1", "M1", true));
    h.run().await;
    let path = h.photos().join("2023/IMG_0001.JPG");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600,
        "the filesystem did not keep mode 600"
    );

    *h.tweak.lock().unwrap() = Some(rating);
    let report = h.run().await;
    assert_eq!(report.zones[0].metadata.written, 1, "{report:?}");
    assert_ne!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

/// #1048 / #1452: an unproven copy kept from an iCloud update leaves the backup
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
    let found = unproven_small_jpeg();
    write_files(&h, &[("2023/IMG_0001.JPG", found.clone())]);

    // Sync adopts the unproven file on its own and holds only its metadata rewrite.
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
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), found);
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
    assert_ne!(written, found);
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
