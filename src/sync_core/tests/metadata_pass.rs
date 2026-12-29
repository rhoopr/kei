use super::*;
use crate::download::metadata_pass::{CaptureTimestampRepair, MetadataFlags, Settings};
use crate::sync_core::state::FileState;

mod formats;
mod kept_copies;
mod moved_folder;
mod temp_files;

/// SOI + APP0 JFIF + EOI: a JPEG the XMP toolkit can write into.
fn small_jpeg() -> Vec<u8> {
    vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9,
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

/// #1192, #1232: a visit reads a copy whole once before the embedded
/// writer, for its hash; the writer's checks (one read for XMP, two for
/// HEIF) follow. Publication hashes only the old version, at the temporary
/// name after a swap or at the moved-aside name on a filesystem that cannot
/// swap two files, and never kei's own new file. Only the
/// writer then proves the copy still
/// holds those bytes: an edit after the hash leaves the copy as edited,
/// counted as changed locally with no temporary file, and the next cycle
/// leaves it alone.
#[tokio::test]
async fn an_embedded_write_reads_once_before_the_writer_which_catches_edits() {
    embedded_write_reads(Harness::new().await).await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn an_embedded_write_reads_as_little_where_files_cannot_be_swapped() {
    let h = Harness::new().await;
    let _refused = crate::download::file::refuse_swaps_for_tests(&h.photos());
    embedded_write_reads(h).await;
}

async fn embedded_write_reads(h: Harness) {
    *h.tweak.lock().unwrap() = Some(rating);
    let heic = include_bytes!("../../../tests/data/sample.heic").to_vec();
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
    let temp_reads = || {
        crate::download::file::full_reads::take_all(|path| {
            path.starts_with(h.photos())
                && path.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    crate::download::metadata::is_embed_temp_name(&name)
                        || name.starts_with(".kei-moved-aside-")
                })
        })
    };
    copies
        .iter()
        .for_each(|path| _ = crate::download::file::full_reads::take(path));
    temp_reads();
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
        assert_eq!(reads, 1 + if heif { 2 } else { 1 }, "{}", path.display());
    }
    // Each old version once, and the HEIC writer's hash of its output.
    assert_eq!(temp_reads(), 2 + 1);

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
    record["fields"]["importedByDisplayNameEnc"] = json!({"value": "WhatsApp", "type": "STRING"});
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

/// #1468: a JPEG whose damaged EXIF the toolkit cannot write into is left as
/// downloaded and counted as refused, so later syncs of it stay healthy.
#[tokio::test]
async fn a_photo_with_a_damaged_exif_offset_is_refused_once() {
    fn capture_date(config: &mut CoreConfig) {
        rating(config);
        config.metadata.as_mut().unwrap().embed = MetadataFlags::CAPTURE_DATE;
    }
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(capture_date);
    let original = crate::test_helpers::jpeg_with_bad_next_ifd_offset();
    let m1 = h.master("M1", "IMG_0001.JPG", &original).await;
    h.push(m1);
    h.push(favorite("A1", "M1", true));

    for cycle in 0..3 {
        let report = h.run().await;
        let m = report.zones[0].metadata;
        assert_eq!(
            (m.written, m.failed, m.refused),
            (0, 0, 1),
            "{cycle}: {report:?}"
        );
        assert_eq!(super::runner::cycle_status(&report, false), "success");
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), original);
    }
    assert_eq!(
        super::metadata::backlog(&h.state().await, vec!["PrimarySync".into()])
            .await
            .unwrap(),
        crate::sync_core::state::MetadataBacklog {
            owed: 0,
            refused: 1
        },
        "the write is not owed, so later syncs do not repeat it"
    );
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

/// An embedded write never goes through a linked folder inside the download
/// folder: the copy there keeps its bytes, no temporary file is created
/// beside it, and the write stays owed. Once a real folder takes the link's
/// place the next cycle writes it.
#[cfg(unix)]
#[tokio::test]
async fn contract_publish_stays_below_download_folder_embedded_metadata_skips_linked_folders() {
    let h = Harness::new().await;
    let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
    h.push(m1);
    h.push(favorite("A1", "M1", true));
    let saved = h.run().await;
    assert!(saved.complete(), "{saved:?}");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());

    // The year folder moves elsewhere and a link takes its place.
    let outside = tempfile::tempdir().unwrap();
    let moved = outside.path().join("2023");
    std::fs::rename(h.photos().join("2023"), &moved).unwrap();
    std::os::unix::fs::symlink(&moved, h.photos().join("2023")).unwrap();
    *h.tweak.lock().unwrap() = Some(rating);

    for cycle in ["first", "repeated"] {
        let report = h.run().await;
        let m = report.zones[0].metadata;
        assert_eq!((m.failed, m.written), (1, 0), "{cycle}: {report:?}");
        assert_eq!(report.zones[0].drain.downloaded, 0, "{cycle}: {report:?}");
        assert_eq!(
            std::fs::read(moved.join("IMG_0001.JPG")).unwrap(),
            small_jpeg(),
            "{cycle}: the copy behind the link keeps its bytes"
        );
        assert_eq!(
            sorted_files(outside.path()),
            ["2023/IMG_0001.JPG"],
            "{cycle}: nothing is created behind the link"
        );
    }

    std::fs::remove_file(h.photos().join("2023")).unwrap();
    std::fs::rename(&moved, h.photos().join("2023")).unwrap();
    let fixed = h.run().await;
    let m = fixed.zones[0].metadata;
    assert_eq!((m.failed, m.written), (0, 1), "{fixed:?}");
    let written = h.file("2023/IMG_0001.JPG").unwrap();
    assert_ne!(written, small_jpeg());
    assert_eq!(
        recorded(&h, "2023/IMG_0001.JPG").await,
        (Some(sha256_hex(&written)), FileState::Done)
    );

    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), written);
}

/// A folder that becomes a link after the rewrite was prepared, and before
/// it is published, is caught by the check just before publication: the
/// copy keeps its bytes, the prepared file is not removed through the
/// link, and once the folder is back the next cycle removes it and writes
/// the metadata.
#[cfg(unix)]
#[tokio::test]
async fn contract_publish_stays_below_download_folder_embedded_metadata_checks_again_before_publishing()
 {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(rating);
    let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
    h.push(m1);
    h.push(favorite("A1", "M1", true));
    let outside = tempfile::tempdir().unwrap();
    let moved = outside.path().join("2023");
    let year = h.photos().join("2023");
    let swap = {
        let (year, moved) = (year.clone(), moved.clone());
        move |_: &Path, _: &Path| {
            std::fs::rename(&year, &moved).unwrap();
            std::os::unix::fs::symlink(&moved, &year).unwrap();
        }
    };
    crate::download::metadata::after_toolkit_write(&year.join("IMG_0001.JPG"), Box::new(swap));

    let raced = h.run().await;
    let m = raced.zones[0].metadata;
    assert_eq!((m.failed, m.written), (1, 0), "{raced:?}");
    assert_eq!(
        std::fs::read(moved.join("IMG_0001.JPG")).unwrap(),
        small_jpeg(),
        "the copy behind the link keeps its bytes"
    );
    let left = entries(&moved);
    assert_eq!(left.len(), 2, "{left:?}");
    assert_eq!(left[0], "IMG_0001.JPG");
    assert!(
        left[1].starts_with("kei-metadata-") && left[1].ends_with(".kei-part"),
        "the prepared file is not removed through the link: {left:?}"
    );

    std::fs::remove_file(&year).unwrap();
    std::fs::rename(&moved, &year).unwrap();
    let fixed = h.run().await;
    let m = fixed.zones[0].metadata;
    assert_eq!((m.failed, m.written), (0, 1), "{fixed:?}");
    assert_ne!(h.file("2023/IMG_0001.JPG").unwrap(), small_jpeg());
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG"],
        "the prepared file was removed once the folder was real again"
    );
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

fn rating_and_sidecar(config: &mut CoreConfig) {
    config.metadata = Some(Settings {
        embed: MetadataFlags::RATING | MetadataFlags::CAPTURE_DATE,
        sidecar: MetadataFlags::LEGACY_SIDECAR,
        repair: CaptureTimestampRepair::Preserve,
        temp_suffix: ".kei-part".into(),
    });
}
