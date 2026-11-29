//! `kei service run` worker entry point.
//!
//! The thin wrapper a supervisor (systemd, launchd, Task Scheduler,
//! Docker) starts, or a user runs directly. Identical to `kei sync`
//! except:
//!
//! - `service_mode` is propagated to [`crate::sync_loop::run_sync`], so
//!   when no other source supplies a watch interval the daemon falls
//!   through to [`crate::sync_loop::SERVICE_MODE_DEFAULT_WATCH_INTERVAL`]
//!   instead of running once and exiting.
//! - The canonical executable path is logged on entry, so operators can
//!   confirm the binary their unit, plist or task starts is the one
//!   running.
//!
//! Every platform runs the same path. Shutdown comes from the signal
//! handling in [`crate::shutdown`] (Ctrl-C on Windows).

use anyhow::{Context, Result};

use crate::config;
use crate::sync_loop;

pub(crate) async fn run(globals: &config::GlobalArgs, args: sync_loop::SyncArgs) -> Result<()> {
    let raw = std::env::current_exe().context("Could not find the current executable path")?;
    let exe = raw
        .canonicalize()
        .with_context(|| format!("Could not resolve executable path {}", raw.display()))?;
    tracing::info!(
        executable = %exe.display(),
        "starting kei service worker",
    );

    Box::pin(sync_loop::run_sync(globals, args)).await
}
