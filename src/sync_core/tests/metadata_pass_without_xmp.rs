use super::*;
use crate::download::metadata_pass::{CaptureTimestampRepair, MetadataFlags, Settings};
use crate::sync_core::state::{FileState, MetadataBacklog};

/// #1352: a JPEG whose EXIF stores `SceneType` as a SHORT, which
/// little_exif rejects. Pre-seeded state: none; the destination starts
/// empty. Without XMP Toolkit kei cannot write into that EXIF, so it
/// downloads the photo, refuses the write once and leaves the file
/// exactly as downloaded. Later syncs count it as refused and do not
/// retry it; a change in iCloud tries once more, with the same result.
#[tokio::test]
async fn exif_little_exif_rejects_is_refused_once_and_left_as_downloaded() {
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
    let record = |on: bool| {
        with_fields(
            located("A1", "M1"),
            json!({
                "isFavorite": {"value": i64::from(on)},
                "extendedDescEnc": {"value": "Beach day", "type": "STRING"}
            }),
        )
    };
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(embed);
    let original = crate::test_helpers::jpeg_with_short_scene_type();
    let m1 = h.master("M1", "IMG_0001.JPG", &original).await;
    h.push(m1);
    h.push(record(true));
    let relative = "2023/IMG_0001.JPG";

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 1);
    let m = first.zones[0].metadata;
    assert_eq!((m.written, m.failed, m.refused), (0, 0, 1), "{first:?}");
    assert_eq!(h.file(relative).unwrap(), original);
    assert_eq!(
        recorded(&h, relative).await,
        (Some(sha256_hex(&original)), FileState::Done)
    );
    assert_eq!(
        backlog(&h).await,
        MetadataBacklog {
            owed: 0,
            refused: 1
        }
    );

    let before = snapshot(&h.photos());
    for _ in 0..2 {
        let again = h.run().await;
        let m = again.zones[0].metadata;
        assert_eq!((m.written, m.failed, m.refused), (0, 0, 1), "{again:?}");
        assert_eq!(snapshot(&h.photos()), before);
    }

    h.push(record(false));
    let changed = h.run().await;
    let m = changed.zones[0].metadata;
    assert_eq!((m.written, m.failed, m.refused), (0, 0, 1), "{changed:?}");
    assert_eq!(snapshot(&h.photos()), before);
    assert_eq!(
        backlog(&h).await,
        MetadataBacklog {
            owed: 0,
            refused: 1
        }
    );
}

async fn backlog(h: &Harness) -> MetadataBacklog {
    super::metadata::backlog(&h.state().await, vec!["PrimarySync".into()])
        .await
        .unwrap()
}
