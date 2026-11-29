//! `kei service run`, the long-running worker that a supervisor starts.
//!
//! kei does not install, start, stop or query services itself. systemd,
//! launchd, Task Scheduler, Docker and other supervisors own that; see
//! `docs/background-sync.md` for examples.

pub(crate) mod run;
