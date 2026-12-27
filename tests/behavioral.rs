//! Offline behavioral tests use the real binary, files, and seeded SQLite state.
//!
//! This remains one Cargo integration target: `cargo test --test behavioral`.
//! Test paths change from `<name>` to `<area>::<name>` for `configuration`,
//! `authentication`, `validation`, `output`, and `state`. Retained tests keep their
//! leaf names, assertions, and platform or feature attributes. Approved exact
//! duplicates were removed in #793. `common::` tests keep their paths. Leaf-name
//! filters for retained tests still work; exact filters need the area.
//!
//! Each area owns its assertions and local helpers. Areas do not import each
//! other. Only fixtures used across areas live in `support`; the facade retains
//! their private paths. The existing `common` module remains unchanged.

// Test fixtures and assertions use panics and controlled numeric conversions.
#![allow(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::print_stderr,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "test fixtures and shared helpers use panics, diagnostics, and controlled numeric conversions"
)]

mod common;
#[allow(
    clippy::indexing_slicing,
    reason = "the fake iCloud indexes JSON and bytes it built itself"
)]
#[path = "common/fake_icloud.rs"]
mod fake_icloud;

#[path = "behavioral/account_ownership.rs"]
mod account_ownership;
#[path = "behavioral/authentication.rs"]
mod authentication;
#[path = "behavioral/configuration.rs"]
mod configuration;
#[path = "behavioral/core_commands.rs"]
mod core_commands;
#[path = "behavioral/output.rs"]
mod output;
#[path = "behavioral/released_upgrade.rs"]
mod released_upgrade;
#[path = "behavioral/state.rs"]
mod state;
#[path = "behavioral/support.rs"]
mod support;
#[path = "behavioral/support_export.rs"]
mod support_export;
#[path = "behavioral/validation.rs"]
mod validation;

use support::{
    clean_cmd, create_state_db, download_config_args, insert_asset, sanitize_username,
    sync_cmd_for_config_body, write_fake_two_factor_config, write_sync_config,
};
