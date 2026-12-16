#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use super::{
    resolve_auth, resolve_library_selector, resolve_notify_systemd, resolve_path_derivation_fields,
};
use crate::config::defaults::{
    DEFAULT_FOLDER_STRUCTURE_ALBUMS, DEFAULT_FOLDER_STRUCTURE_SMART_FOLDERS,
};
use crate::config::input::{TomlConfig, TomlFilters, TomlUi};
use crate::config::paths::GlobalArgs;
use crate::config::runtime::{Config, CreatedDateFilter, MediaKind};
use crate::config::test_support::{
    assert_album_raw, build_from_toml, default_globals, default_password, default_sync, strings,
};
use crate::types::{Domain, FileMatchPolicy, LivePhotoMode, LivePhotoMovFilenamePolicy};
use std::path::PathBuf;

mod albums;
mod auth;
mod build;
mod dates;
mod libraries;
mod media;
mod metadata;
mod services;
