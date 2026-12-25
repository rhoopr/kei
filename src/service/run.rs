//! `kei service run` worker entry point.
//!
//! The thin wrapper a supervisor (systemd, launchd, Task Scheduler,
//! Docker) starts, or a user runs directly. Identical to `kei sync`
//! except:
//!
//! - `service_mode` is propagated to [`crate::startup::run_sync`], so
//!   when no other source supplies a watch interval the daemon falls
//!   through to [`crate::startup::SERVICE_MODE_DEFAULT_WATCH_INTERVAL`]
//!   instead of running once and exiting.
//! - The executable path is logged on entry when it is known, so operators can
//!   confirm the binary their unit, plist or task starts is the one
//!   running.
//!
//! Every platform runs the same path. Shutdown comes from the signal
//! handling in [`crate::shutdown`] (Ctrl-C on Windows).

use anyhow::Result;

use crate::config;
use crate::startup;

pub(crate) async fn run(globals: &config::GlobalArgs, args: startup::SyncArgs) -> Result<()> {
    let exe = std::env::current_exe().map(|exe| exe.canonicalize().unwrap_or(exe));
    tracing::info!(
        executable = exe
            .ok()
            .map(|exe| tracing::field::display(exe.display().to_string())),
        "Starting the kei service",
    );

    Box::pin(startup::run_sync(globals, args)).await
}
