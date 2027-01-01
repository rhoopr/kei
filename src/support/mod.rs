//! Privacy-safe offline support export and evidence from normal operation.
mod collect;
mod configuration;
pub(crate) mod history;
mod privacy;

use crate::output::println;
pub(crate) use history::{begin, complete, observe};

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(crate) fn history_path(directory: &Path, username: &str, realm: &str) -> PathBuf {
    directory.join(format!(
        "{}.support.json",
        crate::account::namespace(username, realm)
    ))
}

pub(crate) fn initialize(
    globals: &crate::config::GlobalArgs,
    toml: Option<&crate::config::TomlConfig>,
    explicit: bool,
) -> anyhow::Result<Option<history::Guard>> {
    let (username, _, domain, directory) =
        crate::config::resolve_auth(globals, &crate::cli::PasswordArgs::default(), toml)?;
    if username.is_empty() {
        return Ok(None);
    }
    let configuration = configuration(toml, explicit);
    Ok(history::activate(
        history_path(&directory, &username, domain.as_str()),
        configuration,
    ))
}

/// How kei was installed, when its files show it.
pub(crate) fn install_method() -> Option<&'static str> {
    if Path::new("/.dockerenv").exists() {
        return Some("docker");
    }
    let executable = std::env::current_exe().unwrap_or_default();
    let name = executable.to_string_lossy();
    if name.contains("/Cellar/") || name.contains("/Homebrew/") {
        Some("homebrew")
    } else if name.contains("/.cargo/bin/") {
        Some("cargo")
    } else {
        None
    }
}

/// The settings a sync cycle runs with, for its support history record.
pub(crate) fn runtime_configuration(config: &crate::config::Config) -> Value {
    configuration::Shape::from_config(config).to_value()
}

/// The config file's settings, for the startup record and the export.
fn configuration(toml: Option<&crate::config::TomlConfig>, explicit: bool) -> Value {
    configuration::Shape::from_file(toml, explicit).to_value()
}

pub(crate) async fn export(
    args: crate::cli::SupportExportArgs,
    raw_config: Option<&str>,
) -> anyhow::Result<()> {
    let (config_path, _) = crate::config::bootstrap_config(raw_config)?;
    let explicit = raw_config.is_some();
    let output = args.output;
    let shown = output.display().to_string();
    let result =
        tokio::task::spawn_blocking(move || collect::export(&config_path, explicit, &output))
            .await?;
    let (cycles, partial) = result?;
    println!(
        "Saved the support file to {shown} with {cycles} records of recent kei runs{}.",
        if partial {
            "; some details were missing or cut short"
        } else {
            ""
        }
    );
    println!("Review the JSON file locally, then attach it if you choose. Nothing was uploaded.");
    Ok(())
}

/// Projects typed causes to fixed diagnostic fields without exposing error text.
pub(crate) fn classify_support_error(operation: &'static str, error: &anyhow::Error) -> Value {
    let mut class = "other";
    let mut errno = None;
    let mut http_status = None;
    let mut sqlite_code = None;
    // A status from the download server, classed as the sync acts on it.
    let mut download_class = None;
    for cause in error.chain() {
        if let Some(rusqlite::Error::SqliteFailure(code, _)) =
            cause.downcast_ref::<rusqlite::Error>()
        {
            class = "state";
            sqlite_code = Some(code.extended_code);
        }
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            errno = io.raw_os_error();
            class = match io.kind() {
                std::io::ErrorKind::PermissionDenied => "permission_denied",
                std::io::ErrorKind::NotFound => "not_found",
                std::io::ErrorKind::AlreadyExists => "already_exists",
                std::io::ErrorKind::Unsupported => "unsupported",
                std::io::ErrorKind::OutOfMemory => "out_of_memory",
                _ => "io",
            };
        }
        if let Some(download) = cause.downcast_ref::<crate::download::error::DownloadError>() {
            match download {
                crate::download::error::DownloadError::HttpStatus { status, .. }
                | crate::download::error::DownloadError::Http { status, .. } => {
                    http_status = Some(*status);
                    download_class = Some(download_http_class(download));
                }
                crate::download::error::DownloadError::Disk(io) => {
                    errno = io.raw_os_error();
                    class = "io";
                }
                crate::download::error::DownloadError::Interrupted { .. } => {
                    class = "interrupted";
                }
                crate::download::error::DownloadError::ContentLengthMismatch { .. } => {
                    class = "size_mismatch";
                }
                crate::download::error::DownloadError::InvalidContent { .. }
                | crate::download::error::DownloadError::ChecksumMismatch { .. } => {
                    class = "invalid_content";
                }
                crate::download::error::DownloadError::Other(_) => {}
            }
        }
        if let Some(icloud) = cause.downcast_ref::<crate::icloud::error::ICloudError>() {
            match icloud {
                crate::icloud::error::ICloudError::ServiceNotActivated { .. } => {
                    class = "provider_not_ready"
                }
                crate::icloud::error::ICloudError::SessionExpired { status } => {
                    http_status = Some(*status)
                }
                crate::icloud::error::ICloudError::MisdirectedRequest => http_status = Some(421),
                _ => {}
            }
        }
        if let Some(request) = cause.downcast_ref::<reqwest::Error>() {
            http_status = request.status().map(|s| s.as_u16());
        }
    }
    if let Some(download) = download_class {
        class = download;
    } else if matches!(http_status, Some(401 | 403 | 421)) {
        class = "authentication";
    } else if matches!(http_status, Some(429 | 503)) {
        class = "rate_limited";
    } else if http_status == Some(410) {
        class = "expired_url";
    }
    json!({ "operation": operation, "class": class, "errno": errno, "http_status": http_status, "sqlite_code": sqlite_code })
}

#[cfg(test)]
mod tests;

/// The class of a download error that carries an HTTP status. A status
/// from the download server never means the iCloud session expired.
fn download_http_class(error: &crate::download::error::DownloadError) -> &'static str {
    if error.is_refused_url() {
        "expired_url"
    } else if error.is_rate_limited() {
        "rate_limited"
    } else {
        "request_failed"
    }
}

pub(crate) fn download_error_fields(
    operation: &'static str,
    error: &crate::download::error::DownloadError,
) -> Value {
    use crate::download::error::DownloadError;
    match error {
        DownloadError::HttpStatus { status, .. } | DownloadError::Http { status, .. } => json!({
            "operation": operation, "http_status": status,
            "class": download_http_class(error),
        }),
        DownloadError::Disk(io) => {
            json!({"operation": operation, "class": "io", "errno": io.raw_os_error()})
        }
        DownloadError::Interrupted { .. } => {
            json!({"operation": operation, "class": "interrupted"})
        }
        DownloadError::ContentLengthMismatch { .. } => {
            json!({"operation": operation, "class": "size_mismatch"})
        }
        DownloadError::InvalidContent { .. } | DownloadError::ChecksumMismatch { .. } => {
            json!({"operation": operation, "class": "invalid_content"})
        }
        DownloadError::Other(error) => classify_support_error(operation, error),
    }
}

/// Record a metadata-writing event. Paths stay out of support history.
pub(crate) fn observe_metadata(_path: &Path, kind: &'static str, fields: Value) {
    observe(kind, fields);
}

pub(crate) fn metadata_error(
    path: &Path,
    stage: &'static str,
    error: &anyhow::Error,
    committed: Option<bool>,
) {
    let mut fields = classify_support_error("metadata_capture", error);
    if let Some(map) = fields.as_object_mut() {
        map.insert("stage".into(), json!(stage));
        map.insert("publication_committed".into(), json!(committed));
    }
    observe_metadata(path, "support_task_error_v1", fields);
}
