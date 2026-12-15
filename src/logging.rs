//! Log output: the redacting writer, the background log queue, and the
//! log filter and output mode chosen at startup.

use std::sync::Arc;

use crate::config::TomlConfig;
use crate::password::{ExposeSecret, SecretString};
use crate::{cli, personality, support, types};

/// A writer wrapper that redacts a password string from log output.
///
/// Wraps any `io::Write` implementor and replaces occurrences of the
/// configured password with `********`, including secrets split across
/// adjacent `write()` calls.
struct RedactingWriter<W: std::io::Write> {
    inner: W,
    password: Arc<std::sync::Mutex<Option<SecretString>>>,
    pending: Vec<u8>,
    progress: Arc<LogProgress>,
}

impl<W: std::io::Write> std::io::Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let password = self.current_password();

        // Fast path: short-circuit before allocating a `String`. Under
        // trace-level logging the redaction path runs on every event,
        // and `String::from_utf8_lossy` per event dominates the heap churn.
        let Some(pw) = password.as_deref() else {
            self.flush_pending_without_redaction()?;
            self.write_inner(buf)?;
            return Ok(buf.len());
        };
        let pw_bytes = pw.as_bytes();
        if pw_bytes.is_empty() || buf.len() < pw_bytes.len() {
            self.pending.extend_from_slice(buf);
            self.flush_redacted_pending(pw_bytes, false)?;
            return Ok(buf.len());
        }
        self.pending.extend_from_slice(buf);
        self.flush_redacted_pending(pw_bytes, false)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let password = self.current_password();
        if let Some(pw) = password.as_deref() {
            self.flush_redacted_pending(pw.as_bytes(), true)?;
        } else {
            self.flush_pending_without_redaction()?;
        }
        self.inner.flush()
    }
}

impl<W: std::io::Write> RedactingWriter<W> {
    fn write_inner(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.inner.write_all(bytes)?;
        self.progress
            .queued
            .fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::AcqRel);
        Ok(())
    }

    fn current_password(&self) -> Option<String> {
        self.password
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|pw| pw.expose_secret().to_string())
    }

    fn flush_pending_without_redaction(&mut self) -> std::io::Result<()> {
        if !self.pending.is_empty() {
            let pending = std::mem::take(&mut self.pending);
            self.write_inner(&pending)?;
        }
        Ok(())
    }

    fn flush_redacted_pending(&mut self, pw_bytes: &[u8], flush_all: bool) -> std::io::Result<()> {
        if pw_bytes.is_empty() {
            return self.flush_pending_without_redaction();
        }

        let hold_back = if flush_all {
            0
        } else {
            pw_bytes.len().saturating_sub(1)
        };
        let mut emit_cutoff = self.pending.len().saturating_sub(hold_back);
        if emit_cutoff == 0 {
            return Ok(());
        }

        let mut output = Vec::with_capacity(emit_cutoff);
        let mut consumed = 0usize;
        let mut search_from = 0usize;
        while let Some(search) = self.pending.get(search_from..) {
            let Some(pos) = search
                .windows(pw_bytes.len())
                .position(|candidate| candidate == pw_bytes)
            else {
                break;
            };
            let match_start = search_from + pos;
            let match_end = match_start + pw_bytes.len();
            if match_start >= emit_cutoff {
                break;
            }
            if match_end > emit_cutoff {
                emit_cutoff = match_start;
                break;
            }
            if let Some(prefix) = self.pending.get(consumed..match_start) {
                output.extend_from_slice(prefix);
            }
            output.extend_from_slice(b"********");
            consumed = match_end;
            search_from = match_end;
        }

        if let Some(rest) = self.pending.get(consumed..emit_cutoff) {
            output.extend_from_slice(rest);
        }
        if !output.is_empty() {
            self.write_inner(&output)?;
        }
        self.pending.drain(..emit_cutoff);
        Ok(())
    }
}

impl<W: std::io::Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        let _ = <Self as std::io::Write>::flush(self);
    }
}

/// Log bytes handed to the background writer and bytes it has written, so a
/// prompt can wait for earlier log lines to reach the terminal first.
#[derive(Default)]
pub(crate) struct LogProgress {
    queued: std::sync::atomic::AtomicU64,
    written: std::sync::atomic::AtomicU64,
}

/// The progress of the process's log writer, set once by `run`.
pub(super) static LOG_PROGRESS: std::sync::OnceLock<Arc<LogProgress>> = std::sync::OnceLock::new();

/// Longest a prompt waits for queued log lines. Lines can be dropped when
/// the queue is full, so the counts may never meet.
const LOG_DRAIN_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// Wait, briefly, until the log lines already logged have been written, so a
/// prompt printed next does not land in the middle of them (#1262).
pub(crate) fn wait_for_log_output() {
    if let Some(progress) = LOG_PROGRESS.get() {
        progress.wait(LOG_DRAIN_WAIT);
    }
}

impl LogProgress {
    fn wait(&self, limit: std::time::Duration) {
        use std::sync::atomic::Ordering;
        let deadline = std::time::Instant::now() + limit;
        loop {
            let queued = self.queued.load(Ordering::Acquire);
            if self.written.load(Ordering::Acquire) >= queued {
                return;
            }
            if std::time::Instant::now() >= deadline {
                // The lossy queue dropped lines that will never be written.
                // Count them as written so later prompts do not wait for them.
                self.written.fetch_max(queued, Ordering::AcqRel);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

/// The sink the background log thread writes to, counting what it wrote.
struct CountingSink<W: std::io::Write> {
    inner: W,
    progress: Arc<LogProgress>,
}

impl<W: std::io::Write> std::io::Write for CountingSink<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.progress
            .written
            .fetch_add(written as u64, std::sync::atomic::Ordering::AcqRel);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// A `MakeWriter` implementation that produces `RedactingWriter` instances
/// fronting the non-blocking channel that wraps stderr.
struct RedactingMakeWriter {
    password: Arc<std::sync::Mutex<Option<SecretString>>>,
    inner: tracing_appender::non_blocking::NonBlocking,
    progress: Arc<LogProgress>,
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RedactingMakeWriter {
    type Writer = RedactingWriter<tracing_appender::non_blocking::NonBlocking>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            inner: self.inner.clone(),
            password: Arc::clone(&self.password),
            pending: Vec::new(),
            progress: Arc::clone(&self.progress),
        }
    }
}

/// Build the redacting log-writer pipeline `run` installs.
///
/// `lossy(true)` so producers never park on the background writer; the
/// returned `WorkerGuard` must outlive every `tracing::*` call so its
/// `Drop` can join the worker and drain the channel before teardown.
/// The password slot starts empty and is populated once the password
/// is known.
pub(crate) fn build_redacting_writer<W>(
    sink: W,
) -> (
    impl for<'a> tracing_subscriber::fmt::MakeWriter<'a> + 'static,
    tracing_appender::non_blocking::WorkerGuard,
    Arc<std::sync::Mutex<Option<SecretString>>>,
    Arc<LogProgress>,
)
where
    W: std::io::Write + Send + 'static,
{
    let password: Arc<std::sync::Mutex<Option<SecretString>>> =
        Arc::new(std::sync::Mutex::new(None));
    let progress = Arc::new(LogProgress::default());
    let sink = CountingSink {
        inner: sink,
        progress: Arc::clone(&progress),
    };
    let (non_blocking, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
        .lossy(true)
        .finish(sink);
    let make_writer = RedactingMakeWriter {
        password: Arc::clone(&password),
        inner: non_blocking,
        progress: Arc::clone(&progress),
    };
    (make_writer, guard, password, progress)
}

/// Output policy resolved before logging and command dispatch.
pub(super) struct StartupOutput {
    pub(super) personality_mode: personality::Mode,
    pub(super) friendly_request: Option<bool>,
    pub(super) default_filter: String,
}

#[must_use]
pub(super) fn resolve_log_filter(
    cli: &cli::Cli,
    toml_config: Option<&TomlConfig>,
) -> (&'static str, bool) {
    // Resolve log level: --log-level > --verbose > TOML > default (info).
    // `--verbose` is a friendlier alias for `--log-level info` and is
    // overridden if `--log-level` is also explicitly set.
    let cli_log_level = cli.log_level.or(if cli.verbose {
        Some(types::LogLevel::Info)
    } else {
        None
    });
    let log_level_explicit = cli_log_level.is_some();
    let effective_log_level = cli_log_level
        .or_else(|| toml_config.and_then(|t| t.log_level))
        .unwrap_or(types::LogLevel::Info);

    // Scope debug/info to the app crate so dependency crates stay quieter.
    // Users can override with RUST_LOG env var for full control.
    let off_filter = match effective_log_level {
        types::LogLevel::Debug => "kei=debug,info",
        types::LogLevel::Info => "kei=info",
        types::LogLevel::Warn => "warn",
        types::LogLevel::Error => "error",
    };

    (off_filter, log_level_explicit)
}

#[must_use]
pub(super) fn resolve_startup_output(
    cli: &cli::Cli,
    toml_config: Option<&TomlConfig>,
) -> StartupOutput {
    let (off_filter, log_level_explicit) = resolve_log_filter(cli, toml_config);
    // Resolve friendly mode. The gate has multiple short-circuits (service
    // context, non-TTY, RUST_LOG, machine-output mode, ...) so the user-stated
    // preference is a request, not a guarantee.
    //
    // Resolution chain: CLI > TOML > default-on-for-TTY. The gate then
    // clamps to Off in any environment that can't render or shouldn't
    // (non-TTY, journals, machine-output flags). Default-on means the
    // setup wizard's question and the TOML key are opt-out levers; first
    // contact with kei on a plain terminal already gets the friendly UX.
    //
    let toml_report_json = toml_config
        .and_then(|t| t.report.as_ref())
        .and_then(|r| r.json.as_ref())
        .is_some();
    let (cmd_no_progress_bar, cmd_only_print_filenames, cmd_report_json, cmd_service_run) =
        match &cli.command {
            cli::Command::Sync { sync, .. } => (
                sync.no_progress_bar,
                sync.only_print_filenames,
                toml_report_json,
                false,
            ),
            cli::Command::Service { .. } => (false, false, toml_report_json, true),
            _ => (false, false, false, false),
        };
    let personality_ctx = personality::Context::detect(
        cmd_no_progress_bar,
        cmd_only_print_filenames,
        cmd_report_json,
        log_level_explicit,
        cmd_service_run,
    );
    let toml_friendly = toml_config
        .and_then(|t| t.ui.as_ref())
        .and_then(|u| u.friendly);
    let cli_friendly = cli.friendly_request();
    let friendly_request = cli_friendly.or(toml_friendly);
    let personality_mode =
        personality::resolve_with_request(cli_friendly, toml_friendly, &personality_ctx);
    let default_filter = personality::tracing::default_filter_for(personality_mode, off_filter);

    StartupOutput {
        personality_mode,
        friendly_request,
        default_filter,
    }
}

pub(super) fn initialize_logging(
    output: &StartupOutput,
    make_writer: impl for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
    recorder: Option<support::history::Recorder>,
) {
    use tracing_subscriber::Layer;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    let env_filter = personality::tracing::env_filter(&output.default_filter);
    if output.personality_mode.is_friendly() {
        tracing_subscriber::registry()
            .with(recorder)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(make_writer)
                    .with_target(false)
                    .with_level(false)
                    .without_time()
                    .event_format(personality::tracing::FriendlyFormat)
                    .with_filter(env_filter),
            )
            .init();
    } else {
        tracing_subscriber::registry()
            .with(recorder)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(make_writer)
                    .with_filter(env_filter),
            )
            .init();
    }
}

#[cfg(test)]
mod tests;
