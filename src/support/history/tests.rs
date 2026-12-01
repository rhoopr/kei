use super::{
    History, MAX_BYTES, MAX_CYCLES, MAX_GROUPS, Message, QUEUE, Recorder, add, apply, read, save,
};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc,
};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;

#[test]
fn history_roundtrip_groups_observations_and_bounds_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    let mut h = History {
        schema_version: 1,
        ..History::default()
    };
    for n in 0..(MAX_CYCLES + 4) {
        apply(
            &mut h,
            Message::Begin(json!({"threads": 2, "username": "private-username"})),
        );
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
    save(&path, &mut h).unwrap();
    let (reopened, status) = read(&path);
    assert_eq!(status, "available");
    assert_eq!(reopened.cycles.len(), MAX_CYCLES);
    assert_eq!(reopened.cycles_evicted, 4);
    assert_eq!(
        reopened.cycles.last().unwrap().diagnostics[0].observations,
        3
    );
    assert_eq!(reopened.cycles.last().unwrap().stats["downloaded"], 17);
    assert!(std::fs::metadata(&path).unwrap().len() <= MAX_BYTES);
    assert!(
        !serde_json::to_string(&reopened)
            .unwrap()
            .contains("private-username")
    );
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
    save(&path, &mut h).unwrap();
    std::fs::write(path.with_extension("support-tmp"), br#"{"half-written":1"#).unwrap();
    let (mut reopened, status) = read(&path);
    assert_eq!(status, "available");
    assert!(reopened.cycles[0].completed_at.is_none());
    apply(&mut reopened, Message::Begin(json!({"threads": 4})));
    save(&path, &mut reopened).unwrap();
    assert_eq!(read(&path).0.cycles.len(), 2);
    assert!(!path.with_extension("support-tmp").exists());
}

#[test]
fn groups_and_queue_have_explicit_omission_counts() {
    let mut h = History {
        schema_version: 1,
        ..History::default()
    };
    apply(&mut h, Message::Begin(json!({})));
    for n in 0..(MAX_GROUPS + 5) {
        add(
            &mut h,
            "support_task_error_v1",
            json!({"errno": n}).as_object().unwrap().clone(),
        );
    }
    assert_eq!(h.cycles[0].diagnostics.len(), MAX_GROUPS);
    assert_eq!(h.groups_omitted, 5);
    let (sender, _receiver) = mpsc::sync_channel(QUEUE);
    let recorder = Recorder {
        sender,
        generation: Arc::new(AtomicU64::new(0)),
        dropped: Arc::new(AtomicU64::new(0)),
    };
    for _ in 0..(QUEUE + 5) {
        recorder.send(Message::Observe("support_startup_v1", Default::default()));
    }
    assert_eq!(recorder.dropped.load(Ordering::Relaxed), 5);
}

#[test]
fn diagnostic_layer_runs_below_log_filter_and_ignores_private_fields() {
    let (sender, receiver) = mpsc::sync_channel(QUEUE);
    let recorder = Recorder {
        sender,
        generation: Arc::new(AtomicU64::new(0)),
        dropped: Arc::new(AtomicU64::new(0)),
    };
    let subscriber = tracing_subscriber::registry().with(recorder).with(
        tracing_subscriber::fmt::layer()
            .with_writer(std::io::sink)
            .with_filter(tracing_subscriber::filter::LevelFilter::ERROR),
    );
    tracing::subscriber::with_default(subscriber, || {
        tracing::debug!(
            diagnostic = "support_task_error_v1",
            operation = "download",
            stage = "private-stage",
            class = "io",
            errno = 28i64,
            http_status = 604u64,
            asset_id = "private-id",
            path = "/private/path",
            error = "private-password",
            token = "private-token",
            "private free text"
        );
        tracing::error!(
            diagnostic = "private-new-diagnostic",
            error = "private-body",
            "private message"
        );
    });
    let Message::Tagged(_, message) = receiver.try_recv().unwrap() else {
        panic!("expected attribution envelope")
    };
    let Message::Event(kind, fields) = *message else {
        panic!("expected diagnostic")
    };
    assert_eq!(kind, "support_task_error_v1");
    assert_eq!(fields["http_status"], 604);
    assert_eq!(fields.len(), 4);
    assert!(!serde_json::to_string(&fields).unwrap().contains("private"));
    assert!(receiver.try_recv().is_err());
}

#[test]
fn untrusted_saved_strings_and_unknown_schema_never_escape() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    let mut h = History {
        schema_version: 1,
        ..History::default()
    };
    apply(
        &mut h,
        Message::Begin(json!({"username": "private-id", "resolution": "https://private-url"})),
    );
    let cycle = h.cycles.last_mut().unwrap();
    cycle.build_version = "0.private-token".into();
    cycle.outcome = "private-error".into();
    cycle.stats = json!({"inventory_drop_library": "private-album", "bytes_downloaded": 1});
    add(&mut h, "support_task_error_v1", json!({"class": "private-error", "operation": "private-id", "errno": 4, "path": "/private/path"}).as_object().unwrap().clone());
    std::fs::write(&path, serde_json::to_vec(&h).unwrap()).unwrap();
    let (clean, status) = read(&path);
    assert_eq!(status, "available");
    assert!(!serde_json::to_string(&clean).unwrap().contains("private"));
    std::fs::write(&path, b"{\"schema_version\":999,\"cycles\":[],\"cycles_evicted\":0,\"queue_dropped\":0,\"groups_omitted\":0,\"previous_history_unavailable\":false}").unwrap();
    assert_eq!(read(&path).1, "unsupported_schema");
    std::fs::write(&path, b"{incomplete").unwrap();
    assert_eq!(read(&path).1, "invalid_or_interrupted");
    std::fs::write(&path, vec![b'x'; usize::try_from(MAX_BYTES + 1).unwrap()]).unwrap();
    assert_eq!(read(&path).1, "truncated_or_unreadable");
}

#[tokio::test]
async fn normal_worker_flushes_restart_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    let (recorder, guard) = super::start(path.clone(), json!({"threads": 2})).unwrap();
    recorder
        .sender
        .send(Message::Event(
            "support_startup_v1".into(),
            json!({"phase": "startup", "outcome": "starting"})
                .as_object()
                .unwrap()
                .clone(),
        ))
        .unwrap();
    guard.finish().await;
    let (recorder, guard) = super::start(path.clone(), json!({"threads": 4})).unwrap();
    recorder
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

#[test]
fn serialized_byte_limit_rotates_complete_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    let mut history = History {
        schema_version: 1,
        ..History::default()
    };
    for _ in 0..MAX_CYCLES {
        apply(&mut history, Message::Begin(json!({})));
        // Fill fixed fields with long encodings, not private text.
        for n in 0..MAX_GROUPS {
            let fields = json!({"operation":"metadata_capture","stage":"metadata_prepare","class":"permission_denied",
                "errno":n,"http_status":i64::MIN,"sqlite_code":i64::MIN,"publication_committed":null});
            add(
                &mut history,
                "support_task_error_v1",
                fields.as_object().unwrap().clone(),
            );
        }
    }
    assert!(serde_json::to_vec(&history).unwrap().len() as u64 > MAX_BYTES);
    save(&path, &mut history).unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() <= MAX_BYTES);
    assert!(history.cycles_evicted > 0);
    let (reopened, status) = read(&path);
    assert_eq!(status, "available");
    assert_eq!(reopened.cycles_evicted, history.cycles_evicted);
}

#[cfg(unix)]
#[test]
fn staging_symlink_cannot_modify_another_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    let target = dir.path().join("media");
    std::fs::write(&target, b"private media").unwrap();
    std::os::unix::fs::symlink(&target, path.with_extension("support-tmp")).unwrap();
    let mut history = History {
        schema_version: 1,
        ..History::default()
    };
    apply(&mut history, Message::Begin(json!({})));
    assert!(save(&path, &mut history).is_err());
    assert_eq!(std::fs::read(target).unwrap(), b"private media");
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
    save(&path, &mut history).unwrap();
    let before = std::fs::read(&path).unwrap();
    let lock = super::private_options()
        .create(true)
        .truncate(false)
        .open(path.with_extension("support-lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();
    let (_, guard) = super::start(path.clone(), json!({"threads":42})).unwrap();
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

#[test]
fn dropped_cycle_handoff_cannot_overwrite_prior_completed_evidence() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let recorder = Recorder {
        sender,
        generation: Arc::new(AtomicU64::new(0)),
        dropped: Arc::new(AtomicU64::new(0)),
    };
    let mut history = History {
        schema_version: 1,
        ..History::default()
    };
    recorder.send(Message::Begin(json!({"threads":2})));
    apply(&mut history, receiver.recv().unwrap());
    recorder.send(Message::Complete(json!({"downloaded":17}), "success"));
    apply(&mut history, receiver.recv().unwrap());
    let prior = serde_json::to_value(&history.cycles[0]).unwrap();
    // A stalled writer has a full observation queue at the next cycle boundary.
    recorder.send(Message::Observe("support_startup_v1", Default::default()));
    recorder.send(Message::Begin(json!({"threads":4})));
    assert_eq!(recorder.dropped.load(Ordering::Relaxed), 1);
    apply(&mut history, receiver.recv().unwrap());
    recorder.send(Message::Complete(
        json!({"downloaded":604}),
        "partial_failure",
    ));
    apply(&mut history, receiver.recv().unwrap());
    assert_eq!(
        serde_json::to_value(&history.cycles[0]).unwrap()["stats"],
        prior["stats"]
    );
    assert_eq!(
        history.cycles[0].completed_at,
        prior["completed_at"].as_str().map(str::to_owned)
    );
    assert_eq!(history.cycles[0].outcome, "success");
    assert_eq!(history.cycles.len(), 1);
    assert_eq!(history.queue_dropped, 1);
    // A later accepted handoff resumes accurate collection with a separate record.
    recorder.send(Message::Begin(json!({"threads":8})));
    apply(&mut history, receiver.recv().unwrap());
    recorder.send(Message::Complete(json!({"downloaded":2}), "success"));
    apply(&mut history, receiver.recv().unwrap());
    assert_eq!(history.cycles.len(), 2);
    assert_eq!(history.cycles[1].stats["downloaded"], 2);
}

#[cfg(unix)]
#[test]
fn failed_history_rename_never_uses_an_unowned_copy_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("support.json");
    std::fs::create_dir(&path).unwrap();
    let media = dir.path().join("media.jpg");
    std::fs::write(&media, b"private media").unwrap();
    let sibling = path.with_extension(format!("json.kei-xdev-tmp-{}", std::process::id()));
    std::os::unix::fs::symlink(&media, &sibling).unwrap();
    let mut history = History {
        schema_version: 1,
        ..History::default()
    };
    apply(&mut history, Message::Start(json!({})));
    assert!(save(&path, &mut history).is_err());
    assert_eq!(std::fs::read(media).unwrap(), b"private media");
    assert!(
        std::fs::symlink_metadata(sibling)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(path.is_dir());
}

/// A distinct verified metadata observation for each `n` below 324: sampled detail.
fn metadata_detail(n: usize) -> serde_json::Map<String, serde_json::Value> {
    let tri = |digit: usize| match digit % 3 {
        0 => None,
        1 => Some(true),
        _ => Some(false),
    };
    let mut fields = serde_json::Map::new();
    fields.insert(
        "operation".into(),
        json!(["prepare", "probe", "sidecar"][n % 3]),
    );
    if let Some(backend) = [None, Some("native_exif"), Some("heif"), Some("xmp")][(n / 3) % 4] {
        fields.insert("backend".into(), json!(backend));
    }
    for (index, key) in [
        "source_fractional",
        "planned_fractional",
        "timestamp_planned",
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(value) = tri(n / (12 * 3usize.pow(u32::try_from(index).unwrap()))) {
            fields.insert(key.into(), json!(value));
        }
    }
    fields.insert("verified".into(), json!(true));
    fields
}

#[test]
fn late_failures_and_summary_survive_sampled_details_and_report_counts() {
    let mut h = History {
        schema_version: 1,
        ..History::default()
    };
    apply(&mut h, Message::Begin(json!({})));
    for n in 0..200 {
        for _ in 0..2 {
            add(&mut h, "support_metadata_v1", metadata_detail(n));
        }
    }
    add(
        &mut h,
        "support_task_error_v1",
        json!({"operation":"metadata_capture","stage":"sidecar_write","class":"io"})
            .as_object()
            .unwrap()
            .clone(),
    );
    add(
        &mut h,
        "support_startup_v1",
        json!({"phase":"shutdown","outcome":"partial_failure","class":"io"})
            .as_object()
            .unwrap()
            .clone(),
    );
    let c = &h.cycles[0];
    assert_eq!(c.diagnostics.len(), super::MAX_DETAIL_GROUPS + 2);
    assert_eq!(c.observations_total, Some(402));
    assert_eq!(c.observations_shown, Some(130));
    assert_eq!(c.observations_omitted, Some(272));
    assert!(
        c.diagnostics
            .iter()
            .any(|d| d.fields.get("stage") == Some(&json!("sidecar_write")))
    );
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("support.json");
    save(&path, &mut h).unwrap();
    let (clean, status) = read(&path);
    assert_eq!(status, "available");
    assert_eq!(
        clean.cycles[0].diagnostics.len(),
        super::MAX_DETAIL_GROUPS + 2
    );
    assert_eq!(clean.cycles[0].observations_omitted, Some(272));
    // Exhaust failure groups too: a late summary displaces an earlier failure.
    for n in 0..MAX_GROUPS {
        add(
            &mut h,
            "support_task_error_v1",
            json!({"errno":n}).as_object().unwrap().clone(),
        );
    }
    add(
        &mut h,
        "support_startup_v1",
        json!({"phase":"shutdown","outcome":"partial_failure","class":"state"})
            .as_object()
            .unwrap()
            .clone(),
    );
    let c = &h.cycles[0];
    assert_eq!(c.diagnostics.len(), MAX_GROUPS);
    assert_eq!(
        c.observations_total,
        c.observations_shown
            .zip(c.observations_omitted)
            .map(|(a, b)| a + b)
    );
    assert!(
        c.diagnostics
            .iter()
            .any(|d| d.fields.get("class") == Some(&json!("state")))
    );
}

#[test]
fn older_history_observation_accounting_is_explicitly_unavailable() {
    let mut h = History {
        schema_version: 1,
        ..History::default()
    };
    apply(&mut h, Message::Begin(json!({})));
    let mut saved = serde_json::to_value(&h).unwrap();
    let c = saved["cycles"][0].as_object_mut().unwrap();
    for field in [
        "observations_total",
        "observations_shown",
        "observations_omitted",
    ] {
        c.remove(field);
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("support.json");
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let (read, status) = read(&path);
    assert_eq!(status, "available");
    assert!(read.cycles[0].observations_total.is_none());
    assert!(read.cycles[0].observations_shown.is_none());
    assert!(read.cycles[0].observations_omitted.is_none());
}

/// A history file as an earlier release wrote it: one cycle holding every
/// retired diagnostic kind and section, beside a kind current producers write.
fn earlier_release_history() -> serde_json::Value {
    let diagnostic = |kind: &str, fields: serde_json::Value| {
        json!({"kind": kind, "fields": fields, "observations": 2,
            "first_at": "2026-10-11T00:00:00Z", "last_at": "2026-10-11T00:00:00Z"})
    };
    let mut diagnostics: Vec<_> = [
        "exact_lookup_rejection_v1",
        "support_missing_reference_v1",
        "legacy_inventory_failure_v2",
        "metadata_capture_ambiguity_counts_v1",
        "exact_refresh_outcomes_v1",
        "record_provider_error",
        "support_transfer_pass_v1",
        "support_publication_v1",
        "support_import_v1",
        "support_token_equivalence_v1",
        "support_token_evidence_v1",
        "support_delta_bridge_v1",
        "support_hydration_wait_v1",
        "support_pass_completion_v1",
        "support_checkpoint_v1",
        "recovery_decision_v1",
        "legacy_receipt_prerequisite_v1",
        "sparse_identity_state_failed",
    ]
    .into_iter()
    .map(|kind| diagnostic(kind, json!({"reason": "owner_unqualified", "pages": 461})))
    .collect();
    diagnostics.push(diagnostic(
        "support_startup_v1",
        json!({"phase": "startup", "outcome": "starting"}),
    ));
    json!({
        "schema_version": 1, "cycles_evicted": 0, "queue_dropped": 0, "groups_omitted": 0,
        "previous_history_unavailable": false,
        "cycles": [{
            "id": uuid::Uuid::new_v4().to_string(),
            "started_at": "2026-10-11T00:00:00Z", "completed_at": "2026-10-11T00:01:00Z",
            "outcome": "partial_failure", "build_version": "0.29.0",
            "configuration": {"threads": 2, "per_asset": 0, "strict": false, "raw_policy": "as-is"},
            "stats": {"downloaded": 17, "disk_bytes_written": 4, "sync_token_blocked": true,
                "sync_token_blocked_reason": "veto", "skipped": {"by_state": 3}},
            "diagnostics": diagnostics,
            "observations_total": 38, "observations_shown": 38, "observations_omitted": 0,
            "storage_reuse": {"inbox": {"new": 1}},
            "transport_compaction": {"committed": 1, "reason": "committed", "committed_reclaim": 60},
        }]
    })
}

#[test]
fn retired_history_kinds_are_dropped_at_load() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("support.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&earlier_release_history()).unwrap(),
    )
    .unwrap();
    let (history, status) = read(&path);
    assert_eq!(status, "available");
    let cycle = &history.cycles[0];
    let kinds: Vec<_> = cycle.diagnostics.iter().map(|d| d.kind.as_str()).collect();
    assert_eq!(kinds, ["support_startup_v1"]);
    // The dropped observations are counted against their record, not hidden,
    // and not against the whole history, so the omission rotates out with it.
    assert_eq!(history.groups_omitted, 0);
    assert_eq!(cycle.observations_shown, Some(2));
    assert_eq!(cycle.observations_omitted, Some(36));
    assert_eq!(cycle.observations_total, Some(38));
    assert_eq!(cycle.stats, json!({"downloaded": 17}));
    assert_eq!(cycle.configuration, json!({"threads": 2}));
    assert_eq!(cycle.outcome, "partial_failure");
    let saved = serde_json::to_value(&history).unwrap();
    for retired in ["storage_reuse", "transport_compaction"] {
        assert!(saved["cycles"][0].get(retired).is_none(), "{retired}");
    }
}

#[tokio::test]
async fn retired_history_rows_leave_the_file_at_the_next_save() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("support.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&earlier_release_history()).unwrap(),
    )
    .unwrap();
    // The next normal run loads the file through the same contract and saves it.
    let (_, guard) = super::start(path.clone(), json!({"threads": 4})).unwrap();
    guard.finish().await;
    let text = std::fs::read_to_string(&path).unwrap();
    for retired in [
        "exact_lookup_rejection_v1",
        "support_token_equivalence_v1",
        "transport_compaction",
        "storage_reuse",
        "disk_bytes_written",
        "per_asset",
    ] {
        assert!(!text.contains(retired), "{retired}");
    }
    let (history, status) = read(&path);
    assert_eq!(status, "available");
    assert_eq!(history.cycles.len(), 2);
    assert_eq!(history.groups_omitted, 0);
    assert_eq!(history.cycles[0].observations_omitted, Some(36));
    assert_eq!(history.cycles[0].diagnostics.len(), 1);
}

#[test]
fn unknown_fixed_enum_labels_do_not_escape_from_stored_history() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("support.json");
    let cycle = json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "started_at": "2026-10-22T00:00:00Z",
        "completed_at": null,
        "outcome": "running",
        "build_version": "0.25.1",
        "configuration": {},
        "stats": {},
        "diagnostics": []
    });
    let mut value = json!({
        "schema_version": 1,
        "cycles_evicted": 0,
        "queue_dropped": 0,
        "groups_omitted": 0,
        "previous_history_unavailable": false,
        "cycles": [cycle]
    });
    // Retired sections are dropped on read, so their labels cannot escape either.
    value["cycles"][0]["storage_reuse"] = json!({"inbox":{"last_reason":"PRIVATE_ENUM_CANARY"}});
    std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    let (clean, status) = read(&path);
    assert_eq!(status, "available");
    assert!(
        !serde_json::to_string(&clean)
            .unwrap()
            .contains("PRIVATE_ENUM_CANARY")
    );
    value["cycles"][0]["transport_compaction"] = json!({"reason":"PRIVATE_ENUM_CANARY"});
    std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    let (clean, status) = read(&path);
    assert_eq!(status, "available");
    assert!(
        !serde_json::to_string(&clean)
            .unwrap()
            .contains("PRIVATE_ENUM_CANARY")
    );
}
