//! Metadata writes into PNG, JPEG and HEIC files whose EXIF little_exif rejects.

use super::*;

#[tokio::test]
async fn metadata_less_png_gets_embedded_metadata_and_sidecar_then_stays_quiet() {
    fn png_metadata(config: &mut CoreConfig) {
        let fields = MetadataFlags::CAPTURE_DATE | MetadataFlags::LOCATION | MetadataFlags::RATING;
        config.metadata = Some(Settings {
            embed: fields,
            sidecar: fields,
            repair: CaptureTimestampRepair::Preserve,
            temp_suffix: ".kei-part".into(),
        });
    }

    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(png_metadata);
    let original = std::fs::read("assets/logo3.png").unwrap();
    assert!(
        !original
            .windows(b"eXIf".len())
            .any(|value| value == b"eXIf"),
        "fixture must not have native EXIF"
    );
    let mut master = h.master("M1", "IMG_0001.PNG", &original).await;
    master["fields"]["itemType"] = json!({"value": "public.png"});
    master["fields"]["resOriginalFileType"] = json!({"value": "public.png"});
    h.push(master);
    h.push(located("A1", "M1"));

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].metadata.failed, 0, "{first:?}");
    assert_eq!(first.zones[0].metadata.written, 1, "{first:?}");
    let relative = "2023/IMG_0001.PNG";
    let rewritten = h.file(relative).unwrap();
    assert_ne!(rewritten, original);
    let probe = crate::download::metadata::probe_exif(&h.photos().join(relative)).unwrap();
    assert!(probe.datetime_original.is_some());
    assert!(probe.has_gps);
    let sidecar = String::from_utf8(h.file(&format!("{relative}.xmp")).unwrap()).unwrap();
    assert!(sidecar.contains("DateTimeOriginal"), "{sidecar}");
    assert!(sidecar.contains("GPSLatitude"), "{sidecar}");
    assert!(
        h.state()
            .await
            .metadata_work("PrimarySync", 0, 1)
            .await
            .unwrap()
            .is_empty(),
        "successful metadata must clear dirty state"
    );

    let before = snapshot(&h.photos());
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
    assert_eq!(snapshot(&h.photos()), before);

    h.push(favorite("A1", "M1", false));
    let cleared = h.run().await;
    assert!(cleared.complete(), "{cleared:?}");
    assert_eq!(cleared.zones[0].metadata.failed, 0, "{cleared:?}");
    assert_eq!(cleared.zones[0].metadata.written, 1, "{cleared:?}");
    let cleared_bytes = h.file(relative).unwrap();
    let mut embedded = xmp_toolkit::XmpFile::new().unwrap();
    embedded
        .open_file(
            h.photos().join(relative),
            xmp_toolkit::OpenFileOptions::default().for_read(),
        )
        .unwrap();
    assert!(
        embedded
            .xmp()
            .unwrap()
            .property(xmp_toolkit::xmp_ns::XMP, "Rating")
            .is_none()
    );
    let sidecar = std::fs::read_to_string(h.photos().join(format!("{relative}.xmp"))).unwrap();
    let sidecar = sidecar.parse::<xmp_toolkit::XmpMeta>().unwrap();
    assert!(
        sidecar
            .property(xmp_toolkit::xmp_ns::XMP, "Rating")
            .is_none(),
        "{sidecar}"
    );

    let cleared_files = snapshot(&h.photos());
    let quiet_after_clear = h.run().await;
    assert_eq!(
        quiet_after_clear.zones[0].metadata,
        Default::default(),
        "{quiet_after_clear:?}"
    );
    assert_eq!(snapshot(&h.photos()), cleared_files);
    assert_eq!(h.file(relative).unwrap(), cleared_bytes);
}

#[tokio::test]
async fn png_readback_mismatch_is_refused_once_for_unchanged_input() {
    fn png_rating(config: &mut CoreConfig) {
        config.metadata = Some(Settings {
            embed: MetadataFlags::RATING,
            sidecar: MetadataFlags::empty(),
            repair: CaptureTimestampRepair::Preserve,
            temp_suffix: ".kei-part".into(),
        });
    }
    fn mismatch() -> crate::download::metadata::ToolkitWriteHook {
        Box::new(|_destination, temp| {
            let mut file = xmp_toolkit::XmpFile::new().unwrap();
            file.open_file(
                temp,
                xmp_toolkit::OpenFileOptions::default()
                    .for_update()
                    .use_smart_handler(),
            )
            .unwrap();
            let mut meta = file.xmp().unwrap().clone();
            meta.set_property_i32(
                xmp_toolkit::xmp_ns::XMP,
                "Rating",
                &xmp_toolkit::XmpValue::new(4),
            )
            .unwrap();
            file.put_xmp(&meta).unwrap();
            file.try_close().unwrap();
        })
    }

    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(png_rating);
    let original = std::fs::read("assets/logo3.png").unwrap();
    let mut master = h.master("M1", "IMG_0001.PNG", &original).await;
    master["fields"]["itemType"] = json!({"value": "public.png"});
    master["fields"]["resOriginalFileType"] = json!({"value": "public.png"});
    h.push(master);
    h.push(favorite("A1", "M1", true));
    let relative = "2023/IMG_0001.PNG";
    let destination = h.photos().join(relative);
    crate::download::metadata::after_toolkit_write(&destination, mismatch());

    let refused = h.run().await;
    assert_eq!(refused.zones[0].metadata.refused, 1, "{refused:?}");
    assert_eq!(refused.zones[0].metadata.failed, 0, "{refused:?}");
    assert_eq!(refused.zones[0].metadata.written, 0, "{refused:?}");
    assert_eq!(h.file(relative).unwrap(), original);
    let backlog = |owed, refused| crate::sync_core::state::MetadataBacklog { owed, refused };
    assert_eq!(
        super::metadata::backlog(&h.state().await, vec!["PrimarySync".into()])
            .await
            .unwrap(),
        backlog(0, 1)
    );

    crate::download::metadata::after_toolkit_write(&destination, mismatch());
    let unchanged = h.run().await;
    assert_eq!(unchanged.zones[0].metadata.refused, 1, "{unchanged:?}");
    assert_eq!(unchanged.zones[0].metadata.failed, 0, "{unchanged:?}");
    assert_eq!(unchanged.zones[0].metadata.written, 0, "{unchanged:?}");
    assert!(
        crate::download::metadata::take_after_toolkit_write(&destination),
        "the lasting refusal must not run the toolkit again"
    );
    assert_eq!(h.file(relative).unwrap(), original);
    assert!(
        std::fs::read_dir(destination.parent().unwrap())
            .unwrap()
            .map(Result::unwrap)
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with("kei-metadata-")),
        "the refused rewrite must clean its temporary file"
    );
}

/// #1352: a JPEG whose EXIF stores `SceneType` as a SHORT, which
/// little_exif rejects. Pre-seeded state: none; the destination starts
/// empty. kei downloads it and writes its rating in the same run,
/// keeping the camera's capture date and adding no location or caption,
/// which it could never remove from that EXIF. The next run is quiet. A
/// later rating change is written; removing the caption in iCloud then
/// needs no write, and the photo still gets later changes.
#[tokio::test]
async fn exif_little_exif_rejects_gets_metadata_without_location_or_caption() {
    fn embed(config: &mut CoreConfig) {
        config.metadata = Some(Settings {
            embed: MetadataFlags::CAPTURE_DATE
                | MetadataFlags::LOCATION
                | MetadataFlags::RATING
                | MetadataFlags::DESCRIPTION,
            sidecar: MetadataFlags::empty(),
            repair: CaptureTimestampRepair::Preserve,
            temp_suffix: ".kei-part".into(),
        });
    }
    let captioned = |on: bool| {
        with_fields(
            located("A1", "M1"),
            json!({
                "isFavorite": {"value": i64::from(on)},
                "captionEnc": {"value": "Beach day", "type": "STRING"}
            }),
        )
    };
    let rating = |h: &Harness| {
        let mut embedded = xmp_toolkit::XmpFile::new().unwrap();
        embedded
            .open_file(
                h.photos().join("2023/IMG_0001.JPG"),
                xmp_toolkit::OpenFileOptions::default().for_read(),
            )
            .unwrap();
        let xmp = embedded.xmp().unwrap();
        assert!(
            xmp.property(xmp_toolkit::xmp_ns::EXIF, "GPSLatitude")
                .is_none(),
            "no location kei could not remove later"
        );
        assert!(
            xmp.localized_text(xmp_toolkit::xmp_ns::DC, "description", None, "x-default")
                .is_none(),
            "no caption kei could not remove later"
        );
        xmp.property(xmp_toolkit::xmp_ns::XMP, "Rating")
            .map(|value| value.value)
    };
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(embed);
    let original = crate::test_helpers::jpeg_with_short_scene_type();
    let m1 = h.master("M1", "IMG_0001.JPG", &original).await;
    h.push(m1);
    h.push(captioned(true));
    let relative = "2023/IMG_0001.JPG";

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 1);
    let m = first.zones[0].metadata;
    assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{first:?}");
    let written = h.file(relative).unwrap();
    assert_ne!(written, original);
    assert_eq!(
        recorded(&h, relative).await,
        (Some(sha256_hex(&written)), FileState::Done)
    );
    assert_eq!(rating(&h).as_deref(), Some("5"));
    let probe = crate::download::metadata::probe_exif(&h.photos().join(relative)).unwrap();
    assert_eq!(
        probe.datetime_original.as_deref(),
        Some("2019-05-04T03:02:01"),
        "the camera's capture date stays"
    );

    let before = snapshot(&h.photos());
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(snapshot(&h.photos()), before);

    h.push(captioned(false));
    let rerated = h.run().await;
    let m = rerated.zones[0].metadata;
    assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{rerated:?}");
    let rerated_bytes = h.file(relative).unwrap();
    assert_ne!(rerated_bytes, written);
    assert_eq!(rating(&h), None);
    assert_eq!(
        recorded(&h, relative).await,
        (Some(sha256_hex(&rerated_bytes)), FileState::Done)
    );

    // kei never added the caption, so removing it changes nothing.
    let uncaptioned = |on: bool| {
        with_fields(
            captioned(on),
            json!({"captionEnc": {"value": null}, "extendedDescEnc": {"value": null}}),
        )
    };
    h.push(uncaptioned(false));
    let removed = h.run().await;
    let m = removed.zones[0].metadata;
    assert_eq!(
        (m.written, m.unchanged, m.failed, m.refused),
        (0, 1, 0, 0),
        "{removed:?}"
    );
    assert_eq!(h.file(relative).unwrap(), rerated_bytes);

    // Later changes still reach the photo.
    h.push(uncaptioned(true));
    let favorited = h.run().await;
    let m = favorited.zones[0].metadata;
    assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{favorited:?}");
    assert_eq!(rating(&h).as_deref(), Some("5"));

    let before = snapshot(&h.photos());
    let settled = h.run().await;
    assert_eq!(settled.zones[0].metadata, Default::default(), "{settled:?}");
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1352: when the location is all kei would write into a photo whose
/// EXIF little_exif rejects, the photo is left exactly as downloaded,
/// not rewritten with nothing new, and the next run is quiet.
#[tokio::test]
async fn exif_little_exif_rejects_with_only_a_location_is_left_as_downloaded() {
    fn embed(config: &mut CoreConfig) {
        config.metadata = Some(Settings {
            embed: MetadataFlags::LOCATION,
            sidecar: MetadataFlags::empty(),
            repair: CaptureTimestampRepair::Preserve,
            temp_suffix: ".kei-part".into(),
        });
    }
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(embed);
    let original = crate::test_helpers::jpeg_with_short_scene_type();
    let m1 = h.master("M1", "IMG_0001.JPG", &original).await;
    h.push(m1);
    h.push(located("A1", "M1"));
    let relative = "2023/IMG_0001.JPG";

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 1);
    let m = first.zones[0].metadata;
    assert_eq!(
        (m.written, m.unchanged, m.failed, m.refused),
        (0, 1, 0, 0),
        "{first:?}"
    );
    assert_eq!(h.file(relative).unwrap(), original);
    assert_eq!(
        recorded(&h, relative).await,
        (Some(sha256_hex(&original)), FileState::Done)
    );

    let before = snapshot(&h.photos());
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1352: a HEIC whose EXIF stores `SceneType` as a SHORT, which
/// little_exif rejects, with `--repair-capture-timestamps` on. Pre-seeded
/// state: none; the destination starts empty. The camera's capture time is
/// replaced with iCloud's and the rating is written, in the same run as the
/// download. The next run is quiet, and a later rating change is written.
#[tokio::test]
async fn heic_exif_little_exif_rejects_gets_capture_repair_and_the_rest() {
    fn repair(config: &mut CoreConfig) {
        config.metadata = Some(Settings {
            embed: MetadataFlags::RATING | MetadataFlags::CAPTURE_DATE,
            sidecar: MetadataFlags::empty(),
            repair: CaptureTimestampRepair::ReplaceWithCaptureLocal,
            temp_suffix: ".kei-part".into(),
        });
    }
    let in_sydney = |on: bool| {
        with_fields(
            favorite("A1", "M1", on),
            json!({"timeZoneOffset": {"value": 39_600}}),
        )
    };
    let capture_time = |h: &Harness| {
        let mut file = std::fs::File::open(h.photos().join("2023/IMG_0001.HEIC")).unwrap();
        let len = file.metadata().unwrap().len();
        let time = crate::download::heif::FileLayout::read(&mut file, len)
            .unwrap()
            .capture_time(&mut file)
            .unwrap()
            .unwrap();
        (
            time.datetime_original.unwrap(),
            time.offset_time_original.unwrap(),
        )
    };
    let repaired = ("2023:11:15 09:13:20".to_owned(), "+11:00".to_owned());
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(repair);
    let original = push_short_scene_type_heic(&h, true).await;
    h.push(in_sydney(true));
    let relative = "2023/IMG_0001.HEIC";

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 1);
    let m = first.zones[0].metadata;
    assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{first:?}");
    let written = h.file(relative).unwrap();
    assert_ne!(written, original);
    assert_eq!(capture_time(&h), repaired);
    assert_eq!(
        recorded(&h, relative).await,
        (Some(sha256_hex(&written)), FileState::Done)
    );
    let meta = heic_xmp(&h);
    assert_eq!(
        meta.property(xmp_toolkit::xmp_ns::XMP, "Rating")
            .map(|value| value.value)
            .as_deref(),
        Some("5")
    );
    assert_eq!(
        meta.property(xmp_toolkit::xmp_ns::EXIF, "DateTimeOriginal")
            .map(|value| value.value)
            .as_deref(),
        Some("2023-11-15T09:13:20+11:00"),
        "the XMP and the EXIF agree"
    );

    let before = snapshot(&h.photos());
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(snapshot(&h.photos()), before);

    h.push(in_sydney(false));
    let rerated = h.run().await;
    let m = rerated.zones[0].metadata;
    assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{rerated:?}");
    let rerated_bytes = h.file(relative).unwrap();
    assert_ne!(rerated_bytes, written);
    assert_eq!(capture_time(&h), repaired);
    assert_eq!(
        recorded(&h, relative).await,
        (Some(sha256_hex(&rerated_bytes)), FileState::Done)
    );

    let before = snapshot(&h.photos());
    let settled = h.run().await;
    assert_eq!(settled.zones[0].metadata, Default::default(), "{settled:?}");
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1352: a HEIC whose EXIF little_exif rejects, with a location in
/// iCloud and `location` embedded. Pre-seeded state: none. kei cannot
/// tell whether the photo already has a location, so it adds none and
/// still writes the rating. The next run is quiet.
#[tokio::test]
async fn heic_exif_little_exif_rejects_adds_no_location_and_writes_the_rest() {
    fn embed(config: &mut CoreConfig) {
        config.metadata = Some(Settings {
            embed: MetadataFlags::RATING | MetadataFlags::LOCATION,
            sidecar: MetadataFlags::empty(),
            repair: CaptureTimestampRepair::Preserve,
            temp_suffix: ".kei-part".into(),
        });
    }
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(embed);
    let original = push_short_scene_type_heic(&h, true).await;
    h.push(located("A1", "M1"));
    let relative = "2023/IMG_0001.HEIC";

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    let m = first.zones[0].metadata;
    assert_eq!((m.written, m.failed, m.refused), (1, 0, 0), "{first:?}");
    let written = h.file(relative).unwrap();
    assert_ne!(written, original);
    let meta = heic_xmp(&h);
    assert_eq!(
        meta.property(xmp_toolkit::xmp_ns::XMP, "Rating")
            .map(|value| value.value)
            .as_deref(),
        Some("5")
    );
    assert!(
        meta.property(xmp_toolkit::xmp_ns::EXIF, "GPSLatitude")
            .is_none(),
        "no location beside one kei cannot read"
    );

    let before = snapshot(&h.photos());
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1352: when the capture time is all kei would write into a HEIC whose
/// EXIF little_exif rejects and has none to repair, the photo is left
/// exactly as downloaded, not rewritten with nothing new, and the next run
/// is quiet.
#[tokio::test]
async fn heic_exif_little_exif_rejects_with_no_capture_time_is_left_as_downloaded() {
    fn repair(config: &mut CoreConfig) {
        config.metadata = Some(Settings {
            embed: MetadataFlags::CAPTURE_DATE,
            sidecar: MetadataFlags::empty(),
            repair: CaptureTimestampRepair::ReplaceWithCaptureLocal,
            temp_suffix: ".kei-part".into(),
        });
    }
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(repair);
    let original = push_short_scene_type_heic(&h, false).await;
    h.push(with_fields(
        asset("A1", "M1"),
        json!({"timeZoneOffset": {"value": 39_600}}),
    ));
    let relative = "2023/IMG_0001.HEIC";

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 1);
    let m = first.zones[0].metadata;
    assert_eq!(
        (m.written, m.unchanged, m.failed, m.refused),
        (0, 1, 0, 0),
        "{first:?}"
    );
    assert_eq!(h.file(relative).unwrap(), original);
    assert_eq!(
        recorded(&h, relative).await,
        (Some(sha256_hex(&original)), FileState::Done)
    );

    let before = snapshot(&h.photos());
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].metadata, Default::default(), "{quiet:?}");
    assert_eq!(snapshot(&h.photos()), before);
}

/// The XMP packet in the saved `2023/IMG_0001.HEIC`, read with kei's
/// own HEIF reader.
fn heic_xmp(h: &Harness) -> xmp_toolkit::XmpMeta {
    let mut file = std::fs::File::open(h.photos().join("2023/IMG_0001.HEIC")).unwrap();
    let len = file.metadata().unwrap().len();
    let layout = crate::download::heif::FileLayout::read(&mut file, len).unwrap();
    String::from_utf8(layout.xmp(&mut file).unwrap().unwrap())
        .unwrap()
        .parse::<xmp_toolkit::XmpMeta>()
        .unwrap()
}

/// Serve a HEIC whose EXIF little_exif rejects, with a camera capture time
/// when `dated`, as master `M1`, `IMG_0001.HEIC`, and return its bytes.
async fn push_short_scene_type_heic(h: &Harness, dated: bool) -> Vec<u8> {
    let original = crate::download::heif::heic_with_short_scene_type_and(dated, None);
    let mut m1 = h.master("M1", "IMG_0001.HEIC", &original).await;
    m1["fields"]["itemType"] = json!({"value": "public.heic"});
    m1["fields"]["resOriginalFileType"] = json!({"value": "public.heic"});
    h.push(m1);
    original
}
