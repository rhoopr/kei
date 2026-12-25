use super::{History, MAX_CYCLES, Message, QUEUE, Recorder, add, apply, read, save};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc,
};

#[test]
fn history_roundtrip_groups_observations_and_bounds_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    let mut h = History {
        schema_version: 1,
        ..History::default()
    };
    for n in 0..(MAX_CYCLES + 4) {
        apply(&mut h, Message::Begin(json!({"threads": 2})));
        for _ in 0..3 {
            add(
                &mut h,
                "support_task_error_v1",
                json!({"errno": n, "operation": "download", "class": "io"})
                    .as_object()
                    .unwrap()
                    .clone(),
            );
        }
        apply(
            &mut h,
            Message::Complete(
                json!({"bytes_downloaded": 604, "downloaded": 17}),
                "partial_failure",
            ),
        );
    }
    save(&path, &h).unwrap();
    let (reopened, status) = read(&path);
    assert_eq!(status, "available");
    assert_eq!(reopened.cycles.len(), MAX_CYCLES);
    assert_eq!(reopened.cycles_evicted, 4);
    // Reading a history this release wrote changes nothing.
    assert_eq!(
        serde_json::to_value(&reopened).unwrap(),
        serde_json::to_value(&h).unwrap()
    );
    assert_eq!(
        reopened.cycles.last().unwrap().diagnostics[0].observations,
        3
    );
    assert_eq!(reopened.cycles.last().unwrap().stats["downloaded"], 17);
}

#[test]
fn interrupted_staging_keeps_previous_snapshot_and_is_bounded_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    let mut h = History {
        schema_version: 1,
        ..History::default()
    };
    apply(&mut h, Message::Begin(json!({"threads": 2})));
    save(&path, &h).unwrap();
    std::fs::write(path.with_extension("support-tmp"), br#"{"half-written":1"#).unwrap();
    let (mut reopened, status) = read(&path);
    assert_eq!(status, "available");
    assert!(reopened.cycles[0].completed_at.is_none());
    apply(&mut reopened, Message::Begin(json!({"threads": 4})));
    save(&path, &reopened).unwrap();
    assert_eq!(read(&path).0.cycles.len(), 2);
    assert!(!path.with_extension("support-tmp").exists());
}

/// A full queue never makes the sync wait: the event is dropped and counted.
#[test]
fn a_full_queue_drops_events_without_blocking() {
    let (sender, _receiver) = mpsc::sync_channel(QUEUE);
    let recorder = Recorder {
        sender,
        dropped: Arc::new(AtomicU64::new(0)),
    };
    for _ in 0..(QUEUE + 5) {
        recorder.send(Message::Event("support_startup_v1", Default::default()));
    }
    assert_eq!(recorder.dropped.load(Ordering::Relaxed), 5);
}

#[tokio::test]
async fn unreadable_history_is_replaced_by_the_next_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    assert_eq!(read(&path).1, "unavailable");
    for damaged in [
        &b"{incomplete"[..],
        b"{\"schema_version\":999,\"cycles\":[],\"cycles_evicted\":0,\"queue_dropped\":0,\"previous_history_unavailable\":false}",
    ] {
        std::fs::write(&path, damaged).unwrap();
        assert_eq!(read(&path).1, "unreadable");
        let guard = super::start(path.clone(), json!({"threads": 2})).unwrap();
        guard.finish().await;
        let (history, status) = read(&path);
        assert_eq!(status, "available");
        assert_eq!(history.cycles.len(), 1);
        assert!(history.previous_history_unavailable);
    }
}

#[tokio::test]
async fn normal_worker_flushes_restart_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    let guard = super::start(path.clone(), json!({"threads": 2})).unwrap();
    guard
        .recorder
        .sender
        .send(Message::Event(
            "support_startup_v1",
            json!({"phase": "startup", "outcome": "starting"})
                .as_object()
                .unwrap()
                .clone(),
        ))
        .unwrap();
    guard.finish().await;
    let guard = super::start(path.clone(), json!({"threads": 4})).unwrap();
    guard
        .recorder
        .sender
        .send(Message::Complete(json!({"failed": 1}), "partial_failure"))
        .unwrap();
    guard.finish().await;
    let (history, status) = read(&path);
    assert_eq!(status, "available");
    assert_eq!(history.cycles.len(), 2);
    assert_eq!(history.cycles[1].stats["failed"], 1);
    assert_eq!(history.cycles[0].diagnostics[0].kind, "support_startup_v1");
}

#[tokio::test]
async fn existing_writer_lock_preserves_prior_history() {
    use fs4::fs_std::FileExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    let mut history = History {
        schema_version: 1,
        ..History::default()
    };
    apply(&mut history, Message::Begin(json!({})));
    save(&path, &history).unwrap();
    let before = std::fs::read(&path).unwrap();
    let lock = super::private_options()
        .create(true)
        .truncate(false)
        .open(path.with_extension("support-lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();
    let guard = super::start(path.clone(), json!({"threads":42})).unwrap();
    guard.finish().await;
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
fn restarting_does_not_complete_an_interrupted_prior_startup() {
    let mut history = History {
        schema_version: 1,
        ..History::default()
    };
    apply(&mut history, Message::Start(json!({})));
    add(
        &mut history,
        "support_startup_v1",
        json!({"phase":"starting"}).as_object().unwrap().clone(),
    );
    apply(&mut history, Message::Start(json!({})));
    assert!(history.cycles[0].completed_at.is_none());
    assert_eq!(history.cycles[0].outcome, "running");
    add(
        &mut history,
        "support_startup_v1",
        json!({"phase":"starting"}).as_object().unwrap().clone(),
    );
    apply(&mut history, Message::Begin(json!({})));
    assert!(history.cycles[0].completed_at.is_none());
    assert_eq!(history.cycles[1].outcome, "success");
    assert!(history.cycles[1].completed_at.is_some());
}

/// Fields a release before v0.30 saved, and values no release wrote, never
/// reach an export, and leave the file at the next save.
#[tokio::test]
async fn saved_fields_this_release_does_not_write_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    let diagnostic = |kind: &str, fields: serde_json::Value| {
        json!({"kind": kind, "fields": fields, "observations": 2,
            "first_at": "2026-10-11T00:00:00Z", "last_at": "2026-10-11T00:00:00Z"})
    };
    let saved = json!({
        "schema_version": 1, "cycles_evicted": 0, "queue_dropped": 0, "groups_omitted": 7,
        "previous_history_unavailable": false,
        "cycles": [{
            "id": uuid::Uuid::new_v4().to_string(),
            "started_at": "2026-10-11T00:00:00Z", "completed_at": "2026-10-11T00:01:00Z",
            "outcome": "partial_failure", "build_version": "0.31.0-beta.1",
            "configuration": {"threads": 2, "album_mode": "named", "per_asset": 0, "raw_policy": "as-is",
                "download_dir": "/PRIVATE/path", "albums": ["PRIVATE_ALBUM"]},
            "stats": {"downloaded": 17, "disk_bytes_written": 4, "sync_token_blocked_reason": "PRIVATE",
                "skipped": {"by_state": 3}},
            "diagnostics": [
                diagnostic("exact_lookup_rejection_v1", json!({"reason": "PRIVATE", "pages": 461})),
                diagnostic("support_task_error_v1",
                    json!({"operation": "PRIVATE", "class": "io", "errno": 4, "path": "/PRIVATE/path"})),
            ],
            "observations_total": 4, "observations_shown": 4, "observations_omitted": 0,
            "storage_reuse": {"inbox": {"new": 1}},
        }]
    });
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();

    let (history, status) = read(&path);
    assert_eq!(status, "available");
    let cycle = &history.cycles[0];
    assert_eq!(cycle.build_version, "0.31.0-beta.1");
    assert_eq!(cycle.outcome, "partial_failure");
    assert_eq!(
        cycle.configuration,
        json!({"threads": 2, "album_mode": "named"})
    );
    assert_eq!(cycle.stats, json!({"downloaded": 17}));
    assert_eq!(cycle.diagnostics.len(), 1);
    assert_eq!(
        json!(cycle.diagnostics[0].fields),
        json!({"class": "io", "errno": 4})
    );
    let exported = serde_json::to_string(&history).unwrap();
    assert!(!exported.contains("PRIVATE"), "{exported}");

    let guard = super::start(path.clone(), json!({"threads": 4})).unwrap();
    guard.finish().await;
    let text = std::fs::read_to_string(&path).unwrap();
    for dropped in ["PRIVATE", "exact_lookup_rejection_v1", "storage_reuse"] {
        assert!(!text.contains(dropped), "{dropped}: {text}");
    }
    assert_eq!(read(&path).0.cycles.len(), 2);
}
