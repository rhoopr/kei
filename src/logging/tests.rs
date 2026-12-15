#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use super::*;

use tracing_subscriber::EnvFilter;

#[test]
fn redacting_writer_replaces_password() {
    use std::io::Write;

    let password = Arc::new(std::sync::Mutex::new(Some(SecretString::from("s3cret"))));
    let mut buf = Vec::new();
    {
        let mut writer = RedactingWriter {
            inner: &mut buf,
            password: Arc::clone(&password),
            pending: Vec::new(),
            progress: Arc::default(),
        };
        writer.write_all(b"Login with s3cret ok").unwrap();
    }
    let output = String::from_utf8(buf).unwrap();
    assert!(!output.contains("s3cret"));
    assert!(output.contains("********"));
}

#[test]
fn redacting_writer_redacts_secret_split_across_writes() {
    use std::io::Write;

    let password = Arc::new(std::sync::Mutex::new(Some(SecretString::from("s3cret"))));
    let mut buf = Vec::new();
    {
        let mut writer = RedactingWriter {
            inner: &mut buf,
            password: Arc::clone(&password),
            pending: Vec::new(),
            progress: Arc::default(),
        };
        writer.write_all(b"Login with s3").unwrap();
        writer.write_all(b"cret ok").unwrap();
    }
    let output = String::from_utf8(buf).unwrap();
    assert!(
        !output.contains("s3cret"),
        "split writes must not leak the configured password: {output}"
    );
    assert!(output.contains("********"));
}

#[test]
fn redacting_writer_no_password_passthrough() {
    use std::io::Write;

    let password: Arc<std::sync::Mutex<Option<SecretString>>> =
        Arc::new(std::sync::Mutex::new(None));
    let mut buf = Vec::new();
    {
        let mut writer = RedactingWriter {
            inner: &mut buf,
            password: Arc::clone(&password),
            pending: Vec::new(),
            progress: Arc::default(),
        };
        writer.write_all(b"normal log line").unwrap();
    }
    let output = String::from_utf8(buf).unwrap();
    assert_eq!(output, "normal log line");
}

#[test]
fn redacting_writer_empty_password_passthrough() {
    use std::io::Write;

    let password = Arc::new(std::sync::Mutex::new(Some(SecretString::from(
        String::new(),
    ))));
    let mut buf = Vec::new();
    {
        let mut writer = RedactingWriter {
            inner: &mut buf,
            password: Arc::clone(&password),
            pending: Vec::new(),
            progress: Arc::default(),
        };
        writer.write_all(b"normal log line").unwrap();
    }
    let output = String::from_utf8(buf).unwrap();
    assert_eq!(output, "normal log line");
}

#[test]
fn redacting_writer_short_buffer_passthrough() {
    use std::io::Write;

    // Buffer shorter than the password can't contain it
    let password = Arc::new(std::sync::Mutex::new(Some(SecretString::from(
        "longpassword",
    ))));
    let mut buf = Vec::new();
    {
        let mut writer = RedactingWriter {
            inner: &mut buf,
            password: Arc::clone(&password),
            pending: Vec::new(),
            progress: Arc::default(),
        };
        writer.write_all(b"short").unwrap();
    }
    let output = String::from_utf8(buf).unwrap();
    assert_eq!(output, "short");
}

#[test]
fn redacting_writer_flush() {
    use std::io::Write;

    let password: Arc<std::sync::Mutex<Option<SecretString>>> =
        Arc::new(std::sync::Mutex::new(None));
    let mut buf = Vec::new();
    let mut writer = RedactingWriter {
        inner: &mut buf,
        password,
        pending: Vec::new(),
        progress: Arc::default(),
    };
    writer.flush().unwrap();
}

/// Password set but the buffer doesn't contain it. The pre-redaction
/// byte-level scan must short-circuit and pass the buffer through
/// unchanged, without allocating a `String` for UTF-8 lossy
/// conversion -- under heavy trace-level logging most events do NOT
/// contain the password, so the no-allocation path is the hot one.
#[test]
fn redacting_writer_password_absent_passthrough() {
    use std::io::Write;

    let password = Arc::new(std::sync::Mutex::new(Some(SecretString::from("s3cret"))));
    let mut buf = Vec::new();
    {
        let mut writer = RedactingWriter {
            inner: &mut buf,
            password: Arc::clone(&password),
            pending: Vec::new(),
            progress: Arc::default(),
        };
        writer
            .write_all(b"long line of trace output without any sensitive value")
            .unwrap();
    }
    let output = String::from_utf8(buf).unwrap();
    assert_eq!(
        output,
        "long line of trace output without any sensitive value"
    );
}

/// A buffer containing arbitrary non-UTF-8 bytes (e.g. binary protocol
/// trace output from `hyper`) and no password match must pass through
/// byte-for-byte. The original implementation forced `from_utf8_lossy`
/// on every event, which would have replaced invalid sequences with
/// U+FFFD even when no redaction was needed.
#[test]
fn redacting_writer_non_utf8_passthrough_preserves_bytes() {
    use std::io::Write;

    let password = Arc::new(std::sync::Mutex::new(Some(SecretString::from("s3cret"))));
    let bytes: Vec<u8> = vec![0xff, 0xfe, 0xfd, b'o', b'k', 0x00, 0x80];
    let mut buf = Vec::new();
    {
        let mut writer = RedactingWriter {
            inner: &mut buf,
            password: Arc::clone(&password),
            pending: Vec::new(),
            progress: Arc::default(),
        };
        writer.write_all(&bytes).unwrap();
    }
    assert_eq!(buf, bytes);
}

/// Password match in a non-UTF-8 buffer: the slow path is taken,
/// `from_utf8_lossy` runs, and the password substring is redacted.
/// Trailing invalid bytes get the U+FFFD replacement, but that is
/// the same behavior as the original implementation when redaction
/// fires.
#[test]
fn redacting_writer_non_utf8_with_password_redacts() {
    use std::io::Write;

    let password = Arc::new(std::sync::Mutex::new(Some(SecretString::from("s3cret"))));
    let mut bytes: Vec<u8> = b"prefix s3cret suffix ".to_vec();
    bytes.push(0xff);
    let mut buf = Vec::new();
    {
        let mut writer = RedactingWriter {
            inner: &mut buf,
            password: Arc::clone(&password),
            pending: Vec::new(),
            progress: Arc::default(),
        };
        writer.write_all(&bytes).unwrap();
    }
    let output = String::from_utf8_lossy(&buf).into_owned();
    assert!(!output.contains("s3cret"));
    assert!(output.contains("********"));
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
