//! Every record and field kei reads from iCloud's change feed goes missing in
//! turn. The rest of the fake iCloud sends what kei expects, so it cannot
//! show a wrong assumption by itself (#1485, #1491). Whatever is missing, the
//! other photos are saved, and a photo that is not is reported. When only an
//! album is incomplete, its photos are saved in the date folders if those are
//! selected.
//!
//! A photo counts as saved with one copy. A version missing beside it, such
//! as a Live Photo's video, is not checked here.

use super::*;

/// What becomes of one field, or of a whole record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// iCloud leaves it out.
    Absent,
    /// iCloud sends it as null.
    Null,
    /// iCloud sends an empty text.
    Empty,
}

/// When iCloud sends the incomplete record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    /// In the first listing.
    First,
    /// As an update, after kei saved everything.
    Update,
}

/// A record and the photos that depend on it.
struct Part {
    record: Value,
    photos: &'static [&'static str],
    /// Whether to break it. The others are like one that is.
    broken: bool,
}

/// A plain photo in an album in a folder, a Live Photo and an edited photo in
/// another album, and a photo that shares nothing with them.
async fn library(h: &Harness) -> Vec<Part> {
    let part = |photos, record| Part {
        record,
        photos,
        broken: true,
    };
    let intact = |photos, record| Part {
        record,
        photos,
        broken: false,
    };
    let mut live = h.master("M2", "LIVE.JPG", &jpeg("still")).await;
    live["fields"]["resOriginalVidComplRes"] = served_resource(h, "M2-mov", &mov("motion")).await;
    live["fields"]["resOriginalVidComplFileType"] = json!({"value": "com.apple.quicktime-movie"});
    let plain = h.master("M1", "PLAIN.JPG", &jpeg("plain")).await;
    let original = h.master("M3", "EDITED.JPG", &jpeg("original")).await;
    let other = h.master("M4", "OTHER.JPG", &jpeg("other")).await;
    vec![
        part(&["A1"], plain),
        part(&["A1"], asset("A1", "M1")),
        part(&["A1"], member("A1", "AL")),
        part(&["A1"], inside(album("AL", "Trip"), "F")),
        part(&["A1"], album_folder("F", "Travel")),
        part(&["A2"], live),
        intact(&["A2"], asset("A2", "M2")),
        intact(&["A2"], member("A2", "AH")),
        intact(&["A3"], original),
        part(&["A3"], edited_asset(h, "A3", "M3", &jpeg("edit")).await),
        intact(&["A3"], member("A3", "AH")),
        part(&["A2", "A3"], album("AH", "Home")),
        intact(&["A4"], other),
        intact(&["A4"], asset("A4", "M4")),
        intact(&["A4"], member("A4", "AO")),
        intact(&["A4"], album("AO", "Other")),
    ]
}

/// The path of every value in a record's fields, outermost first.
fn fields_of(record: &Value) -> Vec<String> {
    fn walk(value: &Value, at: &str, out: &mut Vec<String>) {
        for (key, inner) in value.as_object().into_iter().flatten() {
            let path = format!("{at}/{key}");
            out.push(path.clone());
            walk(inner, &path, out);
        }
    }
    let mut out = Vec::new();
    walk(&record["fields"], "/fields", &mut out);
    out
}

/// `record` with `fault` at `path`, or `None` where it changes nothing.
fn broken(record: &Value, path: &str, fault: Fault) -> Option<Value> {
    let mut record = record.clone();
    match fault {
        Fault::Absent => {
            let (parent, key) = path.rsplit_once('/')?;
            record.pointer_mut(parent)?.as_object_mut()?.remove(key)?;
        }
        Fault::Null => {
            let value = record.pointer_mut(path)?;
            // Null for a whole object reads the same as leaving it out.
            if value.is_object() {
                return None;
            }
            *value = Value::Null;
        }
        Fault::Empty => {
            let value = record.pointer_mut(path)?;
            value.as_str()?;
            *value = json!("");
        }
    }
    Some(record)
}

/// The photos with a copy that is saved and still counted in the backup.
fn saved(h: &Harness) -> HashSet<String> {
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    let mut stmt = db
        .prepare("SELECT asset, path FROM files WHERE wanted = 1 AND state = 'done'")
        .unwrap();
    stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })
    .unwrap()
    .map(Result::unwrap)
    .filter(|(_, path)| h.file(path).is_some())
    .map(|(asset, _)| asset)
    .collect()
}

fn no_change(_: &mut CoreConfig) {}

fn only_albums(config: &mut CoreConfig) {
    config.unfiled = false;
}

/// Break record `index` at `path`, or leave the whole record out, and sync
/// until nothing changes. Returns what went wrong.
async fn check(
    tweak: fn(&mut CoreConfig),
    when: When,
    index: usize,
    fault: Option<(&str, Fault)>,
) -> Option<String> {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(tweak);
    let parts = library(&h).await;
    let record = match fault {
        Some((path, fault)) => Some(broken(&parts[index].record, path, fault)?),
        None => None,
    };
    if when == When::Update {
        for part in &parts {
            h.push(part.record.clone());
        }
        assert!(h.run().await.complete());
        assert_eq!(saved(&h).len(), 4);
        h.push(record?);
    } else {
        for (at, part) in parts.iter().enumerate() {
            if at != index {
                h.push(part.record.clone());
            } else if let Some(record) = &record {
                h.push(record.clone());
            }
        }
    }
    let before = snapshot(&h.photos());
    h.run().await;
    let second = h.run().await;
    let files = snapshot(&h.photos());
    let last = h.run().await;

    let saved = saved(&h);
    let has_other_place = h.config().unfiled && albums(kind(&parts[index].record));
    let mut problems = Vec::new();
    for photo in ["A1", "A2", "A3", "A4"] {
        if saved.contains(photo) {
            continue;
        }
        if !parts[index].photos.contains(&photo) {
            problems.push(format!("{photo} is held up"));
        } else if has_other_place {
            problems.push(format!("{photo} waits for its album"));
        } else if last.complete() {
            problems.push(format!("{photo} is left out in silence"));
        }
    }
    if before.keys().any(|file| !files.contains_key(file)) {
        problems.push("a saved file is gone".to_owned());
    }
    if downloads(&last) > 0
        || snapshot(&h.photos()) != files
        || backup_reasons(&last) != backup_reasons(&second)
    {
        problems.push("the last sync was not quiet".to_owned());
    }
    (!problems.is_empty()).then(|| {
        format!(
            "{} {fault:?} {when:?}: {}",
            parts[index].record["recordName"],
            problems.join(", ")
        )
    })
}

/// Break every field of the records whose type `covers` accepts.
async fn check_fields(tweak: fn(&mut CoreConfig), when: When, covers: fn(&str) -> bool) {
    let parts = library(&Harness::new().await).await;
    let mut problems = Vec::new();
    let mut cases = 0;
    for (index, part) in parts.iter().enumerate() {
        if !part.broken || !covers(kind(&part.record)) {
            continue;
        }
        for path in fields_of(&part.record) {
            for fault in [Fault::Absent, Fault::Null, Fault::Empty] {
                if broken(&part.record, &path, fault).is_some() {
                    cases += 1;
                    problems.extend(check(tweak, when, index, Some((&path, fault))).await);
                }
            }
        }
    }
    assert!(cases > 20, "only {cases} cases ran");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn kind(record: &Value) -> &str {
    record["recordType"].as_str().unwrap()
}

fn photos(kind: &str) -> bool {
    matches!(kind, "CPLMaster" | "CPLAsset")
}

fn albums(kind: &str) -> bool {
    !photos(kind)
}

/// With only albums selected a photo has no second place, so whatever goes
/// wrong with its album shows.
#[tokio::test]
async fn a_photo_field_missing_from_the_first_listing_hides_no_photo() {
    check_fields(only_albums, When::First, photos).await;
}

#[tokio::test]
async fn an_album_field_missing_from_the_first_listing_hides_no_photo() {
    check_fields(only_albums, When::First, albums).await;
    check_fields(no_change, When::First, albums).await;
}

#[tokio::test]
async fn a_photo_field_missing_from_an_update_hides_no_photo() {
    check_fields(only_albums, When::Update, photos).await;
}

#[tokio::test]
async fn an_album_field_missing_from_an_update_hides_no_photo() {
    check_fields(only_albums, When::Update, albums).await;
}

/// kei cannot know of a photo whose own record never came, or that a photo
/// is in an album when nothing says so.
#[tokio::test]
async fn a_record_missing_from_the_first_listing_hides_no_photo() {
    let mut problems = Vec::new();
    for (tweak, unfiled) in [
        (no_change as fn(&mut CoreConfig), true),
        (only_albums, false),
    ] {
        let parts = library(&Harness::new().await).await;
        for (index, part) in parts.iter().enumerate() {
            let kind = kind(&part.record);
            if !part.broken {
                continue;
            }
            if kind == "CPLAsset" || (kind == "CPLContainerRelation" && !unfiled) {
                continue;
            }
            problems.extend(check(tweak, When::First, index, None).await);
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The photo `A1`, with its master as iCloud should send it and without the
/// original.
async fn photo_without_original(h: &Harness) -> (Value, Value) {
    let whole = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let part = broken(&whole, "/fields/resOriginalRes", Fault::Absent).unwrap();
    (whole, part)
}

/// As when the original is still uploading from a phone.
#[tokio::test]
#[tracing_test::traced_test]
async fn a_photo_without_its_original_is_reported_and_saved_once_it_comes() {
    let h = Harness::new().await;
    let (whole, part) = photo_without_original(&h).await;
    h.push(part);
    h.push(asset("A1", "M1"));
    for _ in 0..2 {
        assert_eq!(backup_reasons(&h.run().await), [("waiting", 1)]);
    }
    assert!(sorted_files(&h.photos()).is_empty());
    assert!(logs_contain(
        "iCloud has not sent the details of their original file"
    ));

    h.push(whole);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
}

/// An earlier release planned such a photo without copies and forgot it. The
/// first sync after the update reports it, and later ones stay quiet.
#[tokio::test]
async fn a_photo_an_earlier_release_left_out_is_reported() {
    let h = Harness::new().await;
    let (_, part) = photo_without_original(&h).await;
    h.push(part);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    h.run().await;
    edit_state(&h, "UPDATE assets SET dirty = 0", []);
    assert!(h.run().await.complete());

    edit_state(&h, "DELETE FROM kv WHERE key = ?1", [NO_VERSION_KEY]);
    for _ in 0..2 {
        let report = h.run().await;
        assert_eq!(backup_reasons(&report), [("waiting", 1)]);
        assert_eq!(downloads(&report), 0);
    }
}

/// A photo no longer in the library, or that the settings leave out, is not
/// part of the backup, so nothing waits for its original.
#[tokio::test]
async fn a_photo_outside_the_backup_does_not_wait_for_its_original() {
    fn with_recently_deleted(config: &mut CoreConfig) {
        config.smart_folders = SmartFolderSelector::Named {
            included: ["Recently Deleted".to_owned()].into(),
            excluded: Default::default(),
        };
    }
    fn no_photos(config: &mut CoreConfig) {
        config.paths.media.photos = false;
    }
    let photo = asset("A1", "M1");
    for (tweak, photo) in [
        (
            with_recently_deleted as fn(&mut CoreConfig),
            deleted(photo.clone()),
        ),
        (no_photos, photo),
    ] {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(tweak);
        let (_, part) = photo_without_original(&h).await;
        h.push(part);
        h.push(photo);
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
    }
}
