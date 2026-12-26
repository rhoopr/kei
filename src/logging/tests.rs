#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use super::*;

use tracing_subscriber::EnvFilter;

/// What reached a sink, one entry for each write.
type Writes = Arc<std::sync::Mutex<Vec<String>>>;

struct WriteLog(Writes);

impl std::io::Write for WriteLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(String::from_utf8_lossy(buf).into_owned());
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn redacting_writer(password: Option<&str>) -> (RedactingWriter<WriteLog>, Writes) {
    let writes = Writes::default();
    let writer = RedactingWriter {
        inner: WriteLog(Arc::clone(&writes)),
        password: Arc::new(std::sync::Mutex::new(password.map(SecretString::from))),
        progress: Arc::default(),
    };
    (writer, writes)
}

#[test]
fn redacting_writer_replaces_password() {
    use std::io::Write;

    let (mut writer, writes) = redacting_writer(Some("s3cret"));
    writer
        .write_all(b"Login with s3cret ok, s3crets3cret\n")
        .unwrap();
    writer.write_all(b"long line without it\n").unwrap();
    assert_eq!(
        *writes.lock().unwrap(),
        [
            "Login with ******** ok, ****************\n",
            "long line without it\n"
        ]
    );
    // Progress counts the bytes that reach the sink, not the bytes logged.
    let queued = writer
        .progress
        .queued
        .load(std::sync::atomic::Ordering::Acquire);
    let written: usize = writes.lock().unwrap().iter().map(String::len).sum();
    assert_eq!(queued, written as u64);
}

/// The redaction looks at one write at a time, so it relies on the `fmt`
/// layer writing each event whole. If a new logging crate or format splits an
/// event over several writes, this test fails.
#[test]
fn every_event_is_one_write_in_the_plain_and_the_friendly_format() {
    use tracing_subscriber::layer::SubscriberExt;

    let log = || {
        let span = tracing::info_span!("sign_in", hint = "s3cret");
        let _entered = span.enter();
        tracing::info!(value = "s3cret", list = ?["s3cret", "b"], "line one\nwith s3cret");
        tracing::error!(error = "refused: s3cret", "failed");
    };
    let check = |writes: &Writes| {
        let writes = writes.lock().unwrap();
        assert_eq!(writes.len(), 2, "{writes:?}");
        for text in writes.iter() {
            assert!(!text.contains("s3cret"), "{text}");
            assert!(text.contains("********") && text.ends_with('\n'), "{text}");
        }
    };

    for ansi in [false, true] {
        let writes = Writes::default();
        let sink = Arc::clone(&writes);
        let make = move || {
            let (mut writer, _) = redacting_writer(Some("s3cret"));
            writer.inner = WriteLog(Arc::clone(&sink));
            writer
        };
        let plain = tracing_subscriber::fmt::layer()
            .with_ansi(ansi)
            .with_writer(make.clone());
        tracing::subscriber::with_default(tracing_subscriber::registry().with(plain), log);
        check(&writes);

        writes.lock().unwrap().clear();
        let friendly = tracing_subscriber::fmt::layer()
            .with_ansi(ansi)
            .with_writer(make)
            .event_format(personality::tracing::FriendlyFormat);
        tracing::subscriber::with_default(tracing_subscriber::registry().with(friendly), log);
        check(&writes);
    }
}

/// 200 events at 50 ms per write would synchronously block the
/// producer for ~10 s without the lossy non-blocking channel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writer_pipeline_does_not_back_pressure_producer() {
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    struct SlowSink {
        delay: Duration,
        bytes: Arc<AtomicUsize>,
    }
    impl Write for SlowSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            std::thread::sleep(self.delay);
            self.bytes.fetch_add(buf.len(), Ordering::Relaxed);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let bytes = Arc::new(AtomicUsize::new(0));
    let sink = SlowSink {
        delay: Duration::from_millis(50),
        bytes: Arc::clone(&bytes),
    };
    let (make_writer, _guard, _pw, _progress) = build_redacting_writer(sink);

    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new("info"))
        .with_writer(make_writer)
        .finish();
    let _g = tracing::subscriber::set_default(subscriber);

    let start = Instant::now();
    for i in 0..200 {
        tracing::info!(i, "back-pressure test event");
    }
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "producer blocked {elapsed:?} emitting 200 events through a 50ms-per-write sink; \
             expected the lossy non-blocking channel to absorb the saturation",
    );
}

/// A prompt waits for the log lines logged before it to be written, so it
/// is not printed in the middle of them (#1262).
#[test]
fn log_progress_wait_returns_once_queued_lines_are_written() {
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    struct SlowSink {
        bytes: Arc<AtomicUsize>,
    }
    impl Write for SlowSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            std::thread::sleep(Duration::from_millis(20));
            self.bytes.fetch_add(buf.len(), Ordering::Release);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let bytes = Arc::new(AtomicUsize::new(0));
    let (make_writer, _guard, _pw, progress) = build_redacting_writer(SlowSink {
        bytes: Arc::clone(&bytes),
    });
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new("info"))
        .with_writer(make_writer)
        .with_ansi(false)
        .finish();
    let queued = tracing::subscriber::with_default(subscriber, || {
        for i in 0..3 {
            tracing::warn!(i, "logged before the prompt");
        }
        progress.queued.load(Ordering::Acquire)
    });
    assert!(queued > 0);

    let start = Instant::now();
    progress.wait(Duration::from_secs(5));
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "wait did not see the writes"
    );
    assert_eq!(bytes.load(Ordering::Acquire) as u64, queued);

    // A wait with nothing queued returns at once.
    let start = Instant::now();
    LogProgress::default().wait(Duration::from_secs(5));
    assert!(start.elapsed() < Duration::from_secs(1));

    // Bytes the lossy queue dropped hold up one wait, not every later one.
    let dropped = LogProgress::default();
    dropped.queued.store(100, Ordering::Release);
    dropped.wait(Duration::from_millis(20));
    let start = Instant::now();
    dropped.wait(Duration::from_secs(5));
    assert!(start.elapsed() < Duration::from_secs(1));
}

/// `WorkerGuard::drop` must flush every emitted event before
/// returning. Hoisting the guard into a `static` (whose destructor
/// never runs) silently re-introduces the race.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writer_pipeline_flushes_all_events_before_guard_drops() {
    use std::io::Write;

    struct CollectingSink {
        buf: Arc<std::sync::Mutex<Vec<u8>>>,
    }
    impl Write for CollectingSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.buf
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let buf = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = CollectingSink {
        buf: Arc::clone(&buf),
    };
    let (make_writer, guard, _pw, _progress) = build_redacting_writer(sink);

    // Disable ANSI so the assertion can match `seq=N` against a stable
    // byte boundary. Default `tracing_subscriber::fmt()` emits color
    // codes between fields, which would defeat a literal-substring
    // assertion.
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new("info"))
        .with_writer(make_writer)
        .with_ansi(false)
        .finish();
    {
        let _g = tracing::subscriber::set_default(subscriber);
        for i in 0..50 {
            tracing::info!(seq = i, "completeness test event");
        }
    }
    // Drop the guard explicitly (mirrors `run` returning) so the
    // background flush thread drains before we read the sink.
    drop(guard);

    let captured = buf
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(
        !captured.is_empty(),
        "guard drop completed but sink received no bytes; \
             the non-blocking worker did not flush before drop returned",
    );
    let captured_str = String::from_utf8_lossy(&captured);
    for i in 0..50 {
        // `seq=N\n` anchors at end-of-line so seq=5 doesn't match seq=50.
        assert!(
            captured_str.contains(&format!("seq={i}\n")),
            "event seq={i} missing from captured output after guard drop; \
                 captured was: {captured_str}",
        );
    }
}
