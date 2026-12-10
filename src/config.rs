//! Runtime configuration facade. Preserves existing config paths and visibility.
//!
//! `input` owns TOML schema and loading, `runtime` owns resolved policy types,
//! and `resolve` assembles policy with the existing precedence rules. `paths`
//! owns bootstrap and credential paths, `templates` validates folder tokens,
//! and `persistence` writes the supported TOML projection.

mod bandwidth;
mod defaults;
mod input;
mod metadata;
mod paths;
mod persistence;
mod resolve;
mod runtime;
mod source;
mod templates;

pub(crate) use bandwidth::parse_bandwidth_limit;
pub(crate) use defaults::{DEFAULT_FOLDER_STRUCTURE, SERVICE_MODE_DEFAULT_WATCH_INTERVAL};
pub(crate) use input::load_toml_config_with_source;
pub(crate) use source::ConfigSource;

#[cfg(test)]
mod test_support;

pub(crate) use input::parse_config_text;
#[expect(
    unused_imports,
    reason = "preserve existing config facade paths and visibility"
)]
pub(crate) use input::{
    TomlAuth, TomlConfig, TomlDownload, TomlFilters, TomlMetadata, TomlNotifications, TomlPhotos,
    TomlReport, TomlServer, TomlUi, TomlWatch,
};
pub(crate) use metadata::MetadataSwitches;
pub use metadata::{MetadataField, MetadataFields};
#[cfg(test)]
pub(crate) use paths::kei_data_dir;
pub(crate) use paths::{
    GlobalArgs, PasswordSources, bootstrap_config, check_data_dir, expand_tilde, password_sources,
    resolve_data_dir, resolve_password_sources, validate_download_dir,
};
#[cfg(test)]
pub(crate) use persistence::annotated_keys;
pub(crate) use persistence::{CONFIG_VERSION, ConfigStyle, render_config, write_config_file};
#[expect(
    unused_imports,
    reason = "preserve existing config facade paths and visibility"
)]
pub(crate) use resolve::{
    MISSING_APPLE_ID, PathDerivationFields, THREADS_RANGE, WATCH_INTERVAL_RANGE, default_threads,
    require_apple_id, resolve_account, resolve_auth, resolve_library_selector,
    resolve_media_selection, resolve_metadata, resolve_notify_systemd,
    resolve_path_derivation_fields, resolve_selection, unfiled_default,
};
#[cfg(test)]
pub(crate) use runtime::ScopeReason;
#[expect(
    unused_imports,
    reason = "preserve existing config facade paths and visibility"
)]
pub use runtime::{
    AuthConfig, Config, CreatedDateFilter, DownloadSettings, FilterConfig, MetadataConfig,
    NotificationConfig, PhotoConfig, ReportConfig, RuntimeConfig, ServerConfig, UiConfig,
    WatchConfig,
};
pub(crate) use runtime::{
    MediaExclusion, MediaKind, MediaSelection, Scope, parse_created_date_filter,
};
pub(crate) use templates::check_unfiled_template;
