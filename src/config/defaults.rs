//! The values kei uses when the config file leaves a setting out.
//!
//! Sync, import, `kei setup`, the annotated config file it writes and
//! `example.config.toml` all show these, so each one is written here once.
//! `example_config_matches_defaults` checks the example file against them.

use std::net::{IpAddr, Ipv4Addr};

/// `[download].folder_structure`: one folder per year, month and day.
pub(crate) const DEFAULT_FOLDER_STRUCTURE: &str = "%Y/%m/%d";

/// `[download].folder_structure_albums`: a flat per-album folder. Users opt
/// into a date hierarchy by setting
/// `[download].folder_structure_albums = "{album}/%Y..."`.
pub(crate) const DEFAULT_FOLDER_STRUCTURE_ALBUMS: &str = "{album}";

/// `[download].folder_structure_smart_folders`: a flat per-smart-folder folder.
pub(crate) const DEFAULT_FOLDER_STRUCTURE_SMART_FOLDERS: &str = "{smart-folder}";

/// `[server].port`. Docker's `-p 9090:9090` relies on it.
pub(crate) const DEFAULT_HTTP_PORT: u16 = 9090;

/// `[server].bind`. Every interface, so Docker's port mapping works out of
/// the box; desktop users can set 127.0.0.1 to keep `/healthz` and
/// `/metrics` on loopback.
pub(crate) const DEFAULT_HTTP_BIND: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);

/// `[watch].interval` under `kei service run` when nothing sets it: 24
/// hours, matching the Docker image's always-on service. `kei sync` without
/// an interval runs once.
pub(crate) const SERVICE_MODE_DEFAULT_WATCH_INTERVAL: u64 = 86_400;

/// `[download].threads`. With a bandwidth limit the default is 1: many
/// connections sharing a capped total just fragment downloads and add
/// connection overhead.
pub(crate) const fn default_threads(bandwidth_limited: bool) -> u16 {
    if bandwidth_limited { 1 } else { 10 }
}

/// `[filters].unfiled`: always `true`. The unfiled pass is independent of
/// `[filters].albums`: a named album selection runs the album passes *and*
/// the unfiled pass unless the config sets `unfiled = false`.
pub(crate) const fn unfiled_default() -> bool {
    true
}
