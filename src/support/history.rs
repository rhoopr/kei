//! Support evidence from recent runs, independent of logging filters and backup policy.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
    mpsc,
};

use fs4::fs_std::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::privacy;

pub(super) const MAX_CYCLES: usize = 16;
const QUEUE: usize = 256;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct History {
    pub schema_version: u32,
    pub cycles_evicted: u64,
    pub queue_dropped: u64,
    pub previous_history_unavailable: bool,
    pub cycles: Vec<Cycle>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Cycle {
    pub id: String,
    pub started_at: String,
    pub completed_at: Option<String>,
    pub outcome: String,
    pub build_version: String,
    #[serde(default)]
    pub build_revision: Option<String>,
    #[serde(default)]
    pub build_dirty: Option<bool>,
    pub configuration: Value,
    pub stats: Value,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Diagnostic {
    pub kind: String,
    pub fields: Map<String, Value>,
    pub observations: u64,
    pub first_at: String,
    pub last_at: String,
}

/// The history saved at `path`, and whether it could be read.
pub(super) fn read(path: &Path) -> (History, &'static str) {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (History::default(), "unavailable");
        }
        Err(_) => return (History::default(), "unreadable"),
    };
    let Some(mut history) = serde_json::from_slice::<History>(&bytes)
        .ok()
        .filter(|history| history.schema_version == 1)
    else {
        return (History::default(), "unreadable");
    };
    // An earlier release may have saved settings, counts and kinds of evidence
    // this one does not export. Keep only the fields this release writes.
    let settings = super::configuration::recorded();
    for cycle in &mut history.cycles {
        if let Some(saved) = cycle.configuration.as_object_mut() {
            saved.retain(|key, _| settings.contains_key(key));
        }
        cycle.stats = privacy::stats(&cycle.stats);
        cycle.diagnostics.retain_mut(|d| {
            let fields = privacy::diagnostic(&d.kind, &d.fields);
            let known = fields.is_some();
            d.fields = fields.unwrap_or_default();
            known
        });
    }
    (history, "available")
}

fn now() -> String {
    crate::dates::now().to_string()
}

enum Message {
    Start(Value),
    Begin(Value),
    Complete(Value, &'static str),
    Event(&'static str, Map<String, Value>),
    Stop,
}

#[derive(Clone)]
struct Recorder {
    sender: mpsc::SyncSender<Message>,
    dropped: Arc<AtomicU64>,
}

impl Recorder {
    fn send(&self, message: Message) {
        if self.sender.try_send(message).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

static ACTIVE: OnceLock<Recorder> = OnceLock::new();

pub(crate) fn begin(configuration: Value) {
    if let Some(recorder) = ACTIVE.get() {
        recorder.send(Message::Begin(configuration));
    }
}

pub(crate) fn complete(stats: &crate::download::SyncStats, outcome: &'static str) {
    if let Some(recorder) = ACTIVE.get()
        && let Ok(value) = serde_json::to_value(stats)
    {
        recorder.send(Message::Complete(privacy::stats(&value), outcome));
    }
}

/// Hand evidence to the history worker without waiting for it. Only the fields
/// the contract of `kind` names reach the worker and the debug log.
pub(crate) fn observe(kind: &'static str, fields: Value) {
    let Some(fields) = fields
        .as_object()
        .and_then(|v| privacy::diagnostic(kind, v))
    else {
        return;
    };
    tracing::debug!(diagnostic = kind, support_fields = %serde_json::Value::Object(fields.clone()));
    if let Some(recorder) = ACTIVE.get() {
        recorder.send(Message::Event(kind, fields));
    }
}

pub(crate) struct Guard {
    recorder: Recorder,
    worker: std::thread::JoinHandle<()>,
}

impl Guard {
    pub(crate) async fn finish(self) {
        // A blocking queue handoff joins the writer after every accepted event.
        // File work and joining never block Tokio's executor threads.
        let _ = tokio::task::spawn_blocking(move || {
            let _ = self.recorder.sender.send(Message::Stop);
            let _ = self.worker.join();
        })
        .await;
    }
}

/// Record this process's evidence in the history at `path`.
pub(super) fn activate(path: PathBuf, configuration: Value) -> Option<Guard> {
    let guard = start(path, configuration)?;
    let _ = ACTIVE.set(guard.recorder.clone());
    Some(guard)
}

fn start(path: PathBuf, configuration: Value) -> Option<Guard> {
    let (sender, receiver) = mpsc::sync_channel(QUEUE);
    let recorder = Recorder {
        sender,
        dropped: Arc::new(AtomicU64::new(0)),
    };
    let dropped = Arc::clone(&recorder.dropped);
    let worker = std::thread::Builder::new()
        .name("kei-support-history".into())
        .spawn(move || {
            let Some(parent) = path.parent() else {
                return;
            };
            if std::fs::create_dir_all(parent).is_err() {
                return;
            }
            let lock_path = path.with_extension("support-lock");
            let Ok(lock) = private_options()
                .create(true)
                .truncate(false)
                .open(&lock_path)
            else {
                return;
            };
            if !matches!(lock.try_lock_exclusive(), Ok(true)) {
                return;
            }
            let (mut history, status) = read(&path);
            history.schema_version = 1;
            history.previous_history_unavailable |= !matches!(status, "available" | "unavailable");
            let mut dirty = false;
            let mut last_save = std::time::Instant::now();
            let flush_interval = std::time::Duration::from_millis(500);
            loop {
                let mut stopping = false;
                match receiver.recv_timeout(flush_interval) {
                    Ok(first) => {
                        dirty = true;
                        stopping = apply(&mut history, first);
                        for _ in 1..QUEUE {
                            if stopping {
                                break;
                            }
                            match receiver.try_recv() {
                                Ok(message) => stopping = apply(&mut history, message),
                                Err(_) => break,
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => stopping = true,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if dirty && (stopping || last_save.elapsed() >= flush_interval) {
                    history.queue_dropped = history
                        .queue_dropped
                        .saturating_add(dropped.swap(0, Ordering::Relaxed));
                    // Coalesce optional file I/O, without backpressure on backup work.
                    let _ = save(&path, &history);
                    dirty = false;
                    last_save = std::time::Instant::now();
                }
                if stopping {
                    break;
                }
            }
        })
        .ok()?;
    recorder.send(Message::Start(configuration));
    Some(Guard { recorder, worker })
}

fn apply(history: &mut History, message: Message) -> bool {
    match message {
        Message::Start(configuration) => begin_record(history, configuration, false),
        Message::Begin(configuration) => begin_record(history, configuration, true),
        Message::Complete(stats, outcome) => {
            if let Some(cycle) = history.cycles.last_mut()
                && cycle.completed_at.is_none()
            {
                cycle.completed_at = Some(now());
                cycle.outcome = outcome.into();
                cycle.stats = stats;
            }
        }
        Message::Event(kind, fields) => add(history, kind, fields),
        Message::Stop => {
            if let Some(cycle) = history.cycles.last_mut()
                && cycle.completed_at.is_none()
                && let Some(outcome) = cycle
                    .diagnostics
                    .iter()
                    .rev()
                    .find(|d| {
                        d.kind == "support_startup_v1"
                            && d.fields.get("phase").and_then(Value::as_str) == Some("shutdown")
                    })
                    .and_then(|d| d.fields.get("outcome"))
                    .and_then(Value::as_str)
            {
                cycle.outcome = outcome.to_owned();
                cycle.completed_at = Some(now());
            }
            return true;
        }
    }
    false
}

fn begin_record(history: &mut History, configuration: Value, complete_startup: bool) {
    // Entering the next cycle proves startup reached normal operation.
    // A process that stops before this handoff retains an unfinished record.
    if complete_startup
        && let Some(previous) = history.cycles.last_mut()
        && previous.completed_at.is_none()
        && previous
            .diagnostics
            .iter()
            .any(|d| d.kind == "support_startup_v1")
    {
        previous.completed_at = Some(now());
        previous.outcome = "success".into();
    }
    history.cycles.push(Cycle {
        id: uuid::Uuid::new_v4().to_string(),
        started_at: now(),
        completed_at: None,
        outcome: "running".into(),
        build_version: env!("CARGO_PKG_VERSION").into(),
        build_revision: option_env!("KEI_BUILD_REVISION").map(str::to_owned),
        build_dirty: option_env!("KEI_BUILD_DIRTY").and_then(|v| v.parse().ok()),
        configuration,
        stats: Value::Object(Map::new()),
        diagnostics: Vec::new(),
    });
    while history.cycles.len() > MAX_CYCLES {
        history.cycles.remove(0);
        history.cycles_evicted = history.cycles_evicted.saturating_add(1);
    }
}

fn add(history: &mut History, kind: &str, fields: Map<String, Value>) {
    let Some(cycle) = history.cycles.last_mut() else {
        return;
    };
    let time = now();
    if let Some(existing) = cycle
        .diagnostics
        .iter_mut()
        .find(|d| d.kind == kind && d.fields == fields)
    {
        existing.observations = existing.observations.saturating_add(1);
        existing.last_at = time;
        return;
    }
    cycle.diagnostics.push(Diagnostic {
        kind: kind.into(),
        fields,
        observations: 1,
        first_at: time.clone(),
        last_at: time,
    });
}

fn private_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

fn save(path: &Path, history: &History) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(history)?;
    let temporary = path.with_extension("support-tmp");
    // A run that stopped while saving can leave its temporary file behind.
    if let Err(error) = std::fs::remove_file(&temporary)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(error);
    }
    let mut file = private_options().create_new(true).open(&temporary)?;
    let result = (|| {
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)?;
        crate::fs_util::fsync_parent_dir(path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests;
