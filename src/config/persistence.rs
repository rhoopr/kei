//! Configuration serialization and first-run persistence.

use super::defaults::{
    DEFAULT_FOLDER_STRUCTURE, DEFAULT_FOLDER_STRUCTURE_ALBUMS,
    DEFAULT_FOLDER_STRUCTURE_SMART_FOLDERS, DEFAULT_HTTP_BIND, DEFAULT_HTTP_PORT,
    SERVICE_MODE_DEFAULT_WATCH_INTERVAL,
};
use super::input::{
    TomlAuth, TomlConfig, TomlDownload, TomlFilters, TomlMetadata, TomlNotifications, TomlPhotos,
    TomlReport, TomlServer, TomlUi, TomlWatch,
};
use super::runtime::Config;
use crate::types::{Domain, FileMatchPolicy, LivePhotoMovFilenamePolicy};
use std::path::Path;

/// The `config_version` every kei writer emits, and the only one kei reads.
pub(crate) const CONFIG_VERSION: u32 = 2;

/// `[metadata]` with both lists written out, empty when that output is off.
fn metadata_toml(metadata: super::MetadataConfig) -> TomlMetadata {
    TomlMetadata {
        embed: Some(metadata.embed.to_list()),
        sidecar: Some(metadata.sidecar.to_list()),
        ..TomlMetadata::default()
    }
}

impl Config {
    /// Convert the resolved config back to a [`TomlConfig`] for serialization.
    ///
    /// Only includes static fields suitable for persistence. Passwords are
    /// never included. Per-run flags (`dry_run`, CLI date bounds, etc.) are omitted.
    pub(crate) fn to_toml(&self) -> TomlConfig {
        TomlConfig {
            config_version: Some(CONFIG_VERSION),
            data_dir: None,  // Keep automatic discovery unless explicitly configured.
            log_level: None, // only written if user explicitly set it
            auth: Some(TomlAuth {
                username: if self.auth.username.is_empty() {
                    None
                } else {
                    Some(self.auth.username.clone())
                },
                password: None, // never persist
                password_file: self
                    .auth
                    .password_file
                    .as_ref()
                    .map(|p| p.display().to_string()),
                password_command: self.auth.password_command.clone(),
                domain: if self.auth.domain == Domain::Com {
                    None
                } else {
                    Some(self.auth.domain)
                },
            }),
            download: Some(TomlDownload {
                directory: if self.download.directory.as_os_str().is_empty() {
                    None
                } else {
                    Some(self.download.directory.display().to_string())
                },
                folder_structure: Some(self.download.folder_structure.clone()),
                folder_structure_albums: if self.download.folder_structure_albums
                    == DEFAULT_FOLDER_STRUCTURE_ALBUMS
                {
                    None
                } else {
                    Some(self.download.folder_structure_albums.clone())
                },
                folder_structure_smart_folders: if self.download.folder_structure_smart_folders
                    == DEFAULT_FOLDER_STRUCTURE_SMART_FOLDERS
                {
                    None
                } else {
                    Some(self.download.folder_structure_smart_folders.clone())
                },
                threads: Some(self.download.threads_num),
                bandwidth_limit: self.download.bandwidth_limit.map(|n| n.to_string()),
            }),
            filters: Some(TomlFilters {
                libraries: {
                    // Emit only when the user picked something other than
                    // the default (primary). Default `[primary]` round-trips
                    // implicitly so config dumps stay clean.
                    let raw = self.filters.selection.libraries.to_raw();
                    if raw == vec!["primary".to_string()] {
                        None
                    } else {
                        Some(raw)
                    }
                },
                albums: {
                    // Round-trip via the new selector so the same string
                    // rendering used by `--album` echoes back into TOML.
                    // Default `--album` is `all` in v0.13, so we omit the
                    // `["all"]` shape (load resolves to All when missing)
                    // and emit everything else (including the `["none"]`
                    // shape that round-trips to LibraryOnly).
                    let raw = self.filters.selection.albums.to_raw();
                    if raw == vec!["all".to_string()] {
                        None
                    } else {
                        Some(raw)
                    }
                },
                smart_folders: match &self.filters.selection.smart_folders {
                    crate::selection::SmartFolderSelector::None => None,
                    other => Some(other.to_raw()),
                },
                unfiled: if self.filters.selection.unfiled {
                    None
                } else {
                    Some(false)
                },
                exclude: Some(super::runtime::MediaExclusion::from_selection(
                    self.filters.media,
                    self.photos.live_photo_mode,
                )),
                skip_created_before: self.filters.persistent_skip_created_before.clone(),
                skip_created_after: self.filters.persistent_skip_created_after.clone(),
            }),
            photos: Some(TomlPhotos {
                live_photo_mov_filename_policy: if self.photos.live_photo_mov_filename_policy
                    == LivePhotoMovFilenamePolicy::Suffix
                {
                    None
                } else {
                    Some(self.photos.live_photo_mov_filename_policy)
                },
                edited_as_primary: if self.photos.edited_naming
                    == crate::types::EditedNaming::Primary
                {
                    Some(true)
                } else {
                    None
                },
                file_match_policy: if self.photos.file_match_policy
                    == FileMatchPolicy::NameSizeDedupWithSuffix
                {
                    None
                } else {
                    Some(self.photos.file_match_policy)
                },
                keep_unicode_in_filenames: if self.photos.keep_unicode_in_filenames {
                    Some(true)
                } else {
                    None
                },
            }),
            metadata: Some(metadata_toml(self.metadata)),
            watch: if self.watch.interval.is_some() || self.watch.notify_systemd {
                Some(TomlWatch {
                    interval: self.watch.interval,
                    notify_systemd: if self.watch.notify_systemd {
                        Some(true)
                    } else {
                        None
                    },
                })
            } else {
                None
            },
            notifications: self
                .notifications
                .script
                .as_ref()
                .map(|s| TomlNotifications {
                    script: Some(s.display().to_string()),
                }),
            server: Some(TomlServer {
                port: Some(self.server.port),
                // Only emit `bind` when it's been changed from the default.
                // Keeps `config show` output clean for the common case where
                // the user hasn't set an explicit bind.
                bind: {
                    let default = std::net::IpAddr::V4(std::net::Ipv4Addr::new(0, 0, 0, 0));
                    if self.server.bind == default {
                        None
                    } else {
                        Some(self.server.bind.to_string())
                    }
                },
            }),
            report: self.report.json.as_ref().map(|p| TomlReport {
                json: Some(p.display().to_string()),
            }),
            // Only emit `[ui]` when the user actually expressed a preference
            // or disabled the durable progress bar default.
            ui: if self.ui.friendly_request.is_some() || self.download.no_progress_bar {
                Some(TomlUi {
                    friendly: self.ui.friendly_request,
                    progress_bar: if self.download.no_progress_bar {
                        Some(false)
                    } else {
                        None
                    },
                })
            } else {
                None
            },
        }
    }
}

/// The header of a config file kei writes on first run.
const FIRST_RUN_HEADER: &[&str] = &["Generated by kei on first run. Edit freely."];

/// How [`render_config`] lays out a config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigStyle {
    /// The settings that are set, as `kei config show` prints them.
    Plain,
    /// Every section and setting in a fixed order, with the default of each
    /// one that is not set as a comment, as `kei setup` writes them.
    Annotated,
}

/// Render a config file: each `header` line as a comment, then the settings.
///
/// Every config file kei writes or prints goes through here, so they share
/// one serializer and one escaping of values.
pub(crate) fn render_config(
    config: &TomlConfig,
    header: &[&str],
    style: ConfigStyle,
) -> anyhow::Result<String> {
    let body = match style {
        ConfigStyle::Plain => toml::to_string_pretty(config),
        ConfigStyle::Annotated => render_annotated(config),
    }
    .map_err(|e| anyhow::anyhow!("Could not serialize config: {e}"))?;
    let mut out = String::with_capacity(body.len() + 64);
    for line in header {
        out.push_str("# ");
        out.push_str(line);
        out.push('\n');
    }
    if !header.is_empty() {
        out.push('\n');
    }
    out.push_str(&body);
    Ok(out)
}

/// A setting in an annotated config file.
struct AnnotatedKey {
    name: &'static str,
    /// Written as a comment when the setting is not set.
    default: Option<toml::Value>,
    /// A comment line above the setting.
    note: Option<&'static str>,
}

/// A section of an annotated config file; `None` is the top level.
struct AnnotatedSection {
    name: Option<&'static str>,
    notes: &'static [&'static str],
    keys: Vec<AnnotatedKey>,
}

fn key(name: &'static str, default: Option<toml::Value>) -> AnnotatedKey {
    AnnotatedKey {
        name,
        default,
        note: None,
    }
}

fn string(value: &str) -> Option<toml::Value> {
    Some(toml::Value::String(value.to_owned()))
}

fn strings(values: &[&str]) -> Option<toml::Value> {
    Some(toml::Value::Array(
        values
            .iter()
            .map(|v| toml::Value::String((*v).to_owned()))
            .collect(),
    ))
}

/// The sections and settings of an annotated config file, in order, with the
/// defaults a sync uses when a setting is left out.
fn annotated_sections() -> Vec<AnnotatedSection> {
    let section = |name, keys| AnnotatedSection {
        name: Some(name),
        notes: &[],
        keys,
    };
    vec![
        AnnotatedSection {
            name: None,
            notes: &[],
            keys: vec![
                key("config_version", None),
                AnnotatedKey {
                    name: "data_dir",
                    default: None,
                    note: Some("data_dir defaults to a cookies folder in kei's own folder."),
                },
                key("log_level", string("info")),
            ],
        },
        section(
            "auth",
            vec![
                key("username", None),
                key("password_file", None),
                key("password_command", None),
                key("domain", string(Domain::Com.as_str())),
            ],
        ),
        section(
            "download",
            vec![
                key("directory", None),
                key("folder_structure", string(DEFAULT_FOLDER_STRUCTURE)),
                key(
                    "folder_structure_albums",
                    string(DEFAULT_FOLDER_STRUCTURE_ALBUMS),
                ),
                key(
                    "folder_structure_smart_folders",
                    string(DEFAULT_FOLDER_STRUCTURE_SMART_FOLDERS),
                ),
                AnnotatedKey {
                    name: "threads",
                    default: Some(toml::Value::Integer(
                        super::defaults::default_threads(false).into(),
                    )),
                    note: Some("threads defaults to 1 when bandwidth_limit is set."),
                },
                AnnotatedKey {
                    name: "bandwidth_limit",
                    default: string("10MB"),
                    note: Some("No bandwidth limit unless one is set."),
                },
            ],
        ),
        AnnotatedSection {
            name: Some("metadata"),
            notes: &[
                "A listed field authorizes updates to it in kei-managed files on later syncs.",
                "Removing a field stops new writes; values already written stay. Keywords and",
                "albums share one list, rewritten with whichever of the two is still listed.",
            ],
            keys: vec![key("embed", None), key("sidecar", None)],
        },
        section(
            "filters",
            vec![
                key("libraries", strings(&["primary"])),
                key("albums", strings(&["all"])),
                key("smart_folders", strings(&["none"])),
                key(
                    "unfiled",
                    Some(toml::Value::Boolean(super::defaults::unfiled_default())),
                ),
                key("exclude", strings(&[])),
                key("skip_created_before", string("")),
                key("skip_created_after", string("")),
            ],
        ),
        section(
            "photos",
            vec![
                key("live_photo_mov_filename_policy", string("suffix")),
                key("file_match_policy", string("name-size-dedup-with-suffix")),
                key(
                    "keep_unicode_in_filenames",
                    Some(toml::Value::Boolean(false)),
                ),
                key("edited_as_primary", Some(toml::Value::Boolean(false))),
            ],
        ),
        section(
            "watch",
            vec![
                AnnotatedKey {
                    name: "interval",
                    default: Some(toml::Value::Integer(
                        SERVICE_MODE_DEFAULT_WATCH_INTERVAL as i64,
                    )),
                    note: Some(
                        "Without an interval, kei sync runs once and kei service run syncs once a day.",
                    ),
                },
                key("notify_systemd", Some(toml::Value::Boolean(false))),
            ],
        ),
        section(
            "notifications",
            vec![key("script", string("/path/to/script.sh"))],
        ),
        section(
            "server",
            vec![
                key("port", Some(toml::Value::Integer(DEFAULT_HTTP_PORT.into()))),
                key("bind", string(&DEFAULT_HTTP_BIND.to_string())),
            ],
        ),
        section(
            "report",
            vec![key("json", string("/path/to/last-run.json"))],
        ),
        section(
            "ui",
            vec![
                key("friendly", Some(toml::Value::Boolean(true))),
                key("progress_bar", Some(toml::Value::Boolean(true))),
            ],
        ),
    ]
}

/// Every setting an annotated config file lays out, as `section.name`.
#[cfg(test)]
pub(super) fn annotated_keys() -> std::collections::BTreeSet<String> {
    annotated_sections()
        .into_iter()
        .flat_map(|section| {
            section.keys.into_iter().map(move |key| match section.name {
                Some(name) => format!("{name}.{}", key.name),
                None => key.name.to_owned(),
            })
        })
        .collect()
}

/// One `name = value` line.
fn setting_line(name: &str, value: toml::Value) -> Result<String, toml::ser::Error> {
    let mut table = toml::Table::new();
    table.insert(name.to_owned(), value);
    toml::to_string(&table)
}

fn render_annotated(config: &TomlConfig) -> Result<String, toml::ser::Error> {
    render_annotated_table(toml::Table::try_from(config)?)
}

fn render_annotated_table(mut table: toml::Table) -> Result<String, toml::ser::Error> {
    let mut out = String::new();
    for section in annotated_sections() {
        let mut values = match section.name {
            None => {
                // Every top-level value that is not a section, so none is
                // written after a section header, where it would belong to
                // that section.
                let names: Vec<String> = table
                    .iter()
                    .filter(|(_, value)| !value.is_table())
                    .map(|(name, _)| name.clone())
                    .collect();
                names
                    .into_iter()
                    .filter_map(|name| table.remove(&name).map(|value| (name, value)))
                    .collect()
            }
            Some(name) => {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&format!("[{name}]\n"));
                match table.remove(name) {
                    Some(toml::Value::Table(values)) => values,
                    _ => toml::Table::new(),
                }
            }
        };
        for note in section.notes {
            out.push_str(&format!("# {note}\n"));
        }
        for key in section.keys {
            if let Some(note) = key.note {
                out.push_str(&format!("# {note}\n"));
            }
            if let Some(value) = values.remove(key.name) {
                out.push_str(&setting_line(key.name, value)?);
            } else if let Some(default) = key.default {
                out.push_str("# ");
                out.push_str(&setting_line(key.name, default)?);
            }
        }
        // A setting missing from the list above is still written.
        for (name, value) in values {
            out.push_str(&setting_line(&name, value)?);
        }
    }
    if !table.is_empty() {
        out.push('\n');
        out.push_str(&toml::to_string(&table)?);
    }
    Ok(out)
}

/// Whether [`write_config_file`] may replace a file already at the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigWrite {
    /// Leave an existing file, or anything else at the path, as it is.
    CreateNew,
    /// Replace an existing file. A link is followed and its target replaced.
    Replace,
}

/// Write a config file readable only by its owner (on Unix).
///
/// The contents go to a temporary file beside `path`, which is synced and
/// then moved into place, and the folder is synced after the move. Two
/// cases write `path` directly instead, so a crash there can leave it partly
/// written: replacing a file that cannot be swapped, such as a single-file
/// bind mount, and creating one where hard links are unavailable.
///
/// Returns `false` when `mode` is [`ConfigWrite::CreateNew`] and something
/// is already at `path`; it is not changed. Blocking: call through the
/// blocking pool from async code.
pub(crate) fn write_config_file(
    path: &Path,
    contents: &str,
    mode: ConfigWrite,
) -> anyhow::Result<bool> {
    match mode {
        ConfigWrite::CreateNew => create_new(path, contents),
        ConfigWrite::Replace => {
            replace_with(path, contents, |from, to| std::fs::rename(from, to)).map(|()| true)
        }
    }
}

fn create_new(path: &Path, contents: &str) -> anyhow::Result<bool> {
    use anyhow::Context;
    let temp = write_temp_sibling(path, contents)
        .with_context(|| format!("Could not write config to {}", path.display()))?;
    let created = link_no_replace(&temp, path, contents);
    let _ = std::fs::remove_file(&temp);
    let created =
        created.with_context(|| format!("Could not write config to {}", path.display()))?;
    if created {
        sync_folder(path)?;
    }
    Ok(created)
}

/// Replace the file `path` names, moving the new file into place with
/// `rename`. The replacement keeps the old file's owner. When the move cannot
/// happen, an existing file is written in place, as kei did before.
fn replace_with<R>(path: &Path, contents: &str, rename: R) -> anyhow::Result<()>
where
    R: FnOnce(&Path, &Path) -> std::io::Result<()>,
{
    use anyhow::Context;
    let target = follow_link(path)?;
    let existing = std::fs::metadata(&target).ok().filter(|m| m.is_file());
    let swapped = write_temp_sibling(&target, contents).and_then(|temp| {
        let moved = match_owner(&temp, existing.as_ref()).and_then(|()| rename(&temp, &target));
        if moved.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        moved
    });
    match swapped {
        Ok(()) => sync_folder(&target),
        // A full disk would leave the old file truncated: keep it instead.
        Err(error)
            if existing.is_some()
                && !matches!(
                    error.kind(),
                    std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
                ) =>
        {
            tracing::debug!(
                target: "kei::config",
                path = %target.display(),
                %error,
                "Could not swap the config file; writing it in place"
            );
            write_in_place(&target, contents)
                .with_context(|| format!("Could not write config to {}", target.display()))
        }
        Err(error) => {
            Err(error).with_context(|| format!("Could not write config to {}", target.display()))
        }
    }
}

/// Sync the folder holding `path` after a new file was moved into it.
fn sync_folder(path: &Path) -> anyhow::Result<()> {
    use anyhow::Context;
    crate::fs_util::fsync_parent_dir(path).with_context(|| {
        format!(
            "Wrote {}, but could not flush its folder to disk, so the change may be lost if the computer loses power",
            path.display()
        )
    })
}

/// Give `temp` the owner and group of the file it replaces, so a config
/// written by another user, such as root in a container, stays readable by
/// its owner.
fn match_owner(temp: &Path, existing: Option<&std::fs::Metadata>) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(existing) = existing {
        use std::os::unix::fs::MetadataExt;
        let current = std::fs::metadata(temp)?;
        if (current.uid(), current.gid()) != (existing.uid(), existing.gid()) {
            std::os::unix::fs::chown(temp, Some(existing.uid()), Some(existing.gid()))?;
        }
    }
    #[cfg(not(unix))]
    let _ = (temp, existing);
    Ok(())
}

/// Overwrite an existing file and restrict it to its owner on Unix.
fn write_in_place(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// The file `path` names, following links one at a time so a link to a file
/// that does not exist yet names that file. Replacing it keeps a link a user
/// made, for example into a dotfiles folder.
fn follow_link(path: &Path) -> anyhow::Result<std::path::PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let destination = std::fs::read_link(&current)?;
                current = match current.parent() {
                    Some(parent) if destination.is_relative() => parent.join(destination),
                    _ => destination,
                };
            }
            _ => return Ok(current),
        }
    }
    anyhow::bail!(
        "{} is a symbolic link that loops or goes through too many other links. Point it straight at the config file, then try again.",
        path.display()
    )
}

/// Create a new file beside `path`, readable only by its owner on Unix,
/// holding `contents`, and sync it.
fn write_temp_sibling(path: &Path, contents: &str) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no file name")
    })?;
    for attempt in 0..100u32 {
        let temp = path.with_file_name(format!(
            ".{}.{}-{attempt}.kei-tmp",
            name.to_string_lossy(),
            std::process::id()
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&temp) {
            Ok(mut file) => {
                let written = file
                    .write_all(contents.as_bytes())
                    .and_then(|()| file.sync_all());
                if let Err(error) = written {
                    drop(file);
                    let _ = std::fs::remove_file(&temp);
                    return Err(error);
                }
                return Ok(temp);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no free temporary file name beside the config",
    ))
}

/// Give `temp`'s contents the name `path` unless something already has it.
/// A hard link does this in one step. On a filesystem without hard links,
/// such as FAT, the file is created in place instead, which still never
/// replaces one.
fn link_no_replace(temp: &Path, path: &Path, contents: &str) -> std::io::Result<bool> {
    match std::fs::hard_link(temp, path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(_) if std::fs::symlink_metadata(path).is_ok() => Ok(false),
        Err(_) => create_in_place(path, contents),
    }
}

fn create_in_place(path: &Path, contents: &str) -> std::io::Result<bool> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error),
    };
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    Ok(true)
}

/// Persist a minimal config file on first run.
///
/// Keeps the account, password file or command, download folder and metadata
/// choices from [`Config::to_toml()`], and `data_dir` when it was given.
/// Explicit false metadata choices remain false on subsequent runs. Passwords
/// are never included. No-ops if a config file already exists, the parent
/// directory doesn't exist, or `KEI_NO_AUTO_CONFIG=1` is set.
pub(crate) async fn persist_first_run_config(
    config_path: &Path,
    config: &Config,
    data_dir_cli: Option<&str>,
) -> anyhow::Result<()> {
    // Opt-out via env var
    if std::env::var("KEI_NO_AUTO_CONFIG").is_ok_and(|v| v == "1") {
        return Ok(());
    }
    let output = render_config(
        &first_run_config(config, data_dir_cli),
        FIRST_RUN_HEADER,
        ConfigStyle::Plain,
    )?;
    let config_path = config_path.to_owned();
    crate::fs_util::run_blocking(move || write_first_run_config(&config_path, &output)).await?
}

/// The settings a first-run config keeps.
fn first_run_config(config: &Config, data_dir_cli: Option<&str>) -> TomlConfig {
    let full = config.to_toml();
    TomlConfig {
        config_version: full.config_version,
        data_dir: data_dir_cli.map(String::from),
        auth: full.auth,
        download: full.download.map(|d| TomlDownload {
            directory: d.directory,
            ..TomlDownload::default()
        }),
        metadata: full.metadata,
        ..TomlConfig::default()
    }
}

/// Write a rendered first-run config unless a config already exists or its
/// parent directory is missing. Blocking: call through the blocking pool.
fn write_first_run_config(config_path: &Path, output: &str) -> anyhow::Result<()> {
    // Only write if the config's parent directory already exists.
    // This prevents surprise writes during test runs or when the user
    // hasn't established a kei config directory yet. Users who run
    // `kei setup` or manually create the directory opt into auto-config.
    let parent_dir_exists = config_path
        .parent()
        .is_some_and(|p| p.exists() && p.is_dir());
    if !parent_dir_exists || std::fs::symlink_metadata(config_path).is_ok() {
        return Ok(());
    }
    if write_config_file(config_path, output, ConfigWrite::CreateNew)? {
        tracing::info!(
            target: "kei::config",
            path = %config_path.display(),
            "Saved configuration for future runs"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn metadata_lists_and_empty_outputs_survive_roundtrip() {
        for input in [
            "config_version = 2",
            "config_version = 2\n[metadata]\nembed = [\"capture-date\"]\nsidecar = []",
        ] {
            let parsed: super::TomlConfig = toml::from_str(input).unwrap();
            let resolved = super::Config::build(
                &default_globals(),
                &default_password(),
                default_sync(),
                Some(&parsed),
            )
            .unwrap();
            let emitted = resolved.to_toml();
            assert_eq!(emitted.config_version, Some(super::CONFIG_VERSION));
            let metadata = emitted.metadata.as_ref().unwrap();
            assert_eq!(metadata.embed, Some(resolved.metadata.embed.to_list()));
            assert_eq!(metadata.sidecar, Some(Vec::new()));
            assert!(!metadata.has_switches(), "{metadata:?}");
            let serialized = toml::to_string(&emitted).unwrap();
            let parsed = toml::from_str(&serialized).unwrap();
            let reopened = super::Config::build(
                &default_globals(),
                &default_password(),
                default_sync(),
                Some(&parsed),
            )
            .unwrap();
            assert_eq!(reopened.metadata, resolved.metadata);
        }
    }

    use super::persist_first_run_config;
    use crate::config::input::TomlConfig;
    use crate::config::runtime::Config;
    use crate::config::test_support::{
        build_from_toml, default_globals, default_password, default_sync,
    };
    use std::path::PathBuf;

    #[test]
    fn test_to_toml_omits_retry_and_temp_suffix_settings() {
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        let text = toml::to_string(&cfg.to_toml()).unwrap();
        for removed in ["per_asset", "per_transfer", "retry", "temp_suffix"] {
            assert!(!text.contains(removed), "{removed} in:\n{text}");
        }
        toml::from_str::<TomlConfig>(&text).unwrap();
    }
    #[test]
    fn test_to_toml_roundtrip_preserves_username() {
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        let toml = cfg.to_toml();
        assert_eq!(
            toml.auth.as_ref().unwrap().username.as_deref(),
            Some("u@example.com")
        );
    }
    #[test]
    fn test_to_toml_never_includes_password() {
        let globals = default_globals();
        let mut pw = default_password();
        pw.password = Some("secret123".to_string());
        let cfg = Config::build(&globals, &pw, default_sync(), None).unwrap();
        let toml = cfg.to_toml();
        assert!(toml.auth.as_ref().unwrap().password.is_none());
    }
    #[test]
    fn test_to_toml_omits_default_values() {
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        let toml = cfg.to_toml();
        // Default domain (com) should be omitted
        assert!(toml.auth.as_ref().unwrap().domain.is_none());
        assert_eq!(toml.config_version, Some(2));
    }
    //
    // The friendly toggle has three observable states from the TOML's
    // perspective: absent (None), `friendly = true`, `friendly = false`.
    // Together with the CLI tristate this is the contract `lib.rs` and
    // `kei config show` rely on, so each state gets its own assertion.

    #[test]
    fn test_to_toml_omits_ui_section_when_no_preference() {
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        let toml = cfg.to_toml();
        assert!(
            toml.ui.is_none(),
            "config show must not invent a [ui] section for users who never set one"
        );
    }
    #[test]
    fn test_to_toml_includes_non_default_values() {
        let mut globals = default_globals();
        let pw = default_password();
        globals.domain = Some(crate::types::Domain::Cn);
        let input: TomlConfig =
            toml::from_str("[photos]\nfile_match_policy = \"name-id7\"\n").unwrap();
        let cfg = Config::build(&globals, &pw, default_sync(), Some(&input)).unwrap();
        let toml = cfg.to_toml();
        assert_eq!(
            toml.auth.as_ref().unwrap().domain,
            Some(crate::types::Domain::Cn)
        );
        assert_eq!(
            toml.photos.as_ref().unwrap().file_match_policy,
            Some(crate::types::FileMatchPolicy::NameId7)
        );
    }
    #[test]
    fn edited_as_primary_roundtrips_through_config_export() {
        use crate::types::EditedNaming;

        let input: TomlConfig =
            toml::from_str("config_version = 2\n[photos]\nedited_as_primary = true").unwrap();
        let resolved = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&input),
        )
        .unwrap();
        assert_eq!(resolved.photos.edited_naming, EditedNaming::Primary);

        let emitted = resolved.to_toml();
        assert_eq!(
            emitted.photos.as_ref().unwrap().edited_as_primary,
            Some(true)
        );
        let serialized = toml::to_string(&emitted).unwrap();
        let reparsed: TomlConfig = toml::from_str(&serialized).unwrap();
        let reopened = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&reparsed),
        )
        .unwrap();
        assert_eq!(reopened.photos.edited_naming, EditedNaming::Primary);

        let default = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        let default_toml = default.to_toml();
        assert_eq!(
            default_toml.photos.as_ref().unwrap().edited_as_primary,
            None
        );
        assert!(
            !toml::to_string(&default_toml)
                .unwrap()
                .contains("edited_as_primary")
        );
    }

    #[test]
    fn test_to_toml_serializes_to_valid_toml() {
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        let toml_cfg = cfg.to_toml();
        let serialized = toml::to_string_pretty(&toml_cfg).unwrap();
        // Should be parseable back
        let _parsed: TomlConfig = toml::from_str(&serialized).unwrap();
    }
    #[test]
    fn test_to_toml_per_run_fields_omitted() {
        let mut sync = default_sync();
        sync.skip_created_before = Some("2025-01-01".to_string());
        sync.skip_created_after = Some("2025-12-31".to_string());
        let cfg = Config::build(&default_globals(), &default_password(), sync, None).unwrap();
        let toml = cfg.to_toml();
        let filters = toml.filters.as_ref().unwrap();
        assert!(filters.skip_created_before.is_none());
        assert!(filters.skip_created_after.is_none());
    }
    #[test]
    fn test_to_toml_persists_fixed_dates_from_toml() {
        let toml_str = r#"
            [filters]
            skip_created_before = "2024-01-01"
            skip_created_after = "2025-06-01T14:30:00"
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap();
        let serialized = cfg.to_toml();
        let filters = serialized.filters.as_ref().unwrap();
        assert_eq!(filters.skip_created_before.as_deref(), Some("2024-01-01"));
        assert_eq!(
            filters.skip_created_after.as_deref(),
            Some("2025-06-01T14:30:00")
        );
        let encoded = ::toml::to_string(&serialized).unwrap();
        let reopened: TomlConfig = ::toml::from_str(&encoded).unwrap();
        let reopened_filters = reopened.filters.as_ref().unwrap();
        assert_eq!(
            reopened_filters.skip_created_before,
            filters.skip_created_before
        );
        assert_eq!(
            reopened_filters.skip_created_after,
            filters.skip_created_after
        );
    }
    #[test]
    fn test_to_toml_roundtrip_media() {
        let toml_str = r#"
            [filters]
            exclude = ["videos"]
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap();
        let serialized = cfg.to_toml();
        let filters = serialized.filters.as_ref().unwrap();
        assert_eq!(
            filters.exclude.as_deref(),
            Some(&[crate::config::MediaExclusion::Videos][..])
        );
    }
    #[test]
    fn test_to_toml_keeps_inline_album_excludes_canonical() {
        let cfg = build_from_toml("[filters]\nalbums = [\"!Family\"]\n").unwrap();
        let toml = cfg.to_toml();
        let filters = toml.filters.as_ref().unwrap();
        assert_eq!(
            filters.albums.as_deref(),
            Some(&["all".to_string(), "!Family".to_string()][..])
        );

        let serialized = ::toml::to_string_pretty(&toml).unwrap();
        assert!(
            !serialized.contains("exclude_albums"),
            "config show must not re-emit removed exclude_albums:\n{serialized}"
        );
    }
    #[test]
    fn test_to_toml_omits_retired_filename_exclude() {
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        let toml = cfg.to_toml();
        let serialized = ::toml::to_string_pretty(&toml).unwrap();
        assert!(!serialized.contains("filename_exclude"));
        let _: TomlConfig = ::toml::from_str(&serialized).unwrap();
    }
    #[test]
    fn test_to_toml_roundtrip_component_exclusions() {
        use crate::config::MediaExclusion;
        let components = [
            MediaExclusion::Photos,
            MediaExclusion::Videos,
            MediaExclusion::LivePhotoStills,
            MediaExclusion::LivePhotoVideos,
        ];
        for mask in 0..16 {
            let exclusions: Vec<_> = components
                .iter()
                .enumerate()
                .filter_map(|(index, component)| (mask & (1 << index) != 0).then_some(*component))
                .collect();
            let mut input: TomlConfig =
                ::toml::from_str("config_version=2\n[filters]\nexclude=[]").unwrap();
            input.filters.as_mut().unwrap().exclude = Some(exclusions.clone());
            let result = Config::build(
                &default_globals(),
                &default_password(),
                default_sync(),
                Some(&input),
            );
            if mask == 15 {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("excludes every media type")
                );
                continue;
            }
            let config = result.unwrap();
            let serialized = ::toml::to_string_pretty(&config.to_toml()).unwrap();
            let parsed: TomlConfig = ::toml::from_str(&serialized).unwrap();
            assert_eq!(parsed.config_version, Some(2));
            assert_eq!(
                parsed.filters.as_ref().unwrap().exclude.as_ref(),
                Some(&exclusions)
            );
            let reopened = Config::build(
                &default_globals(),
                &default_password(),
                default_sync(),
                Some(&parsed),
            )
            .unwrap();
            assert_eq!(reopened.filters.media, config.filters.media);
            assert_eq!(
                reopened.photos.live_photo_mode,
                config.photos.live_photo_mode
            );
        }
    }
    #[test]
    fn test_to_toml_default_live_photo_mode_omitted() {
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        let toml = cfg.to_toml();
        assert_eq!(
            toml.filters.as_ref().unwrap().exclude.as_deref(),
            Some([].as_slice())
        );
    }
    #[test]
    fn test_to_toml_roundtrip_bandwidth_limit() {
        // The human-readable input is persisted as canonical bytes/sec.
        let cfg = build_from_toml("[download]\nbandwidth_limit = \"5M\"\n").unwrap();
        let serialized = cfg.to_toml();
        assert_eq!(
            serialized
                .download
                .as_ref()
                .unwrap()
                .bandwidth_limit
                .as_deref(),
            Some("5000000")
        );

        let reparsed = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&serialized),
        )
        .unwrap();
        assert_eq!(reparsed.download.bandwidth_limit, Some(5_000_000));
    }
    #[test]
    fn test_to_toml_bandwidth_limit_none_omitted() {
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        let toml = cfg.to_toml();
        assert!(toml.download.as_ref().unwrap().bandwidth_limit.is_none());
    }
    /// Create a unique temp dir for a persist test, returning
    /// (TempDir handle, config_path).
    fn persist_test_dir(_id: &str) -> (tempfile::TempDir, PathBuf) {
        let td = tempfile::tempdir().unwrap();
        let config_path = td.path().join("config.toml");
        (td, config_path)
    }
    /// Build a Config with the given inputs for persist tests.
    fn build_config_for_persist(
        username: &str,
        directory: Option<&str>,
        password: Option<&str>,
    ) -> Config {
        let mut globals = default_globals();
        let mut pw_args = default_password();
        globals.username = Some(username.to_string());
        if let Some(p) = password {
            pw_args.password = Some(p.to_string());
        }
        let input: Option<TomlConfig> =
            directory.map(|d| toml::from_str(&format!("[download]\ndirectory = '{d}'\n")).unwrap());
        Config::build(&globals, &pw_args, default_sync(), input.as_ref()).unwrap()
    }
    #[tokio::test]
    async fn test_persist_first_run_creates_config() {
        let (_td, config_path) = persist_test_dir("creates");
        let config = build_config_for_persist("test@example.com", Some("/photos"), None);

        persist_first_run_config(&config_path, &config, None)
            .await
            .unwrap();

        assert!(config_path.exists());
        let content = std::fs::read_to_string(&config_path).unwrap();
        assert!(content.contains("test@example.com"));
        assert!(content.contains("/photos"));
        assert!(content.contains("Generated by kei"));
        let parsed: TomlConfig = toml::from_str(&content).unwrap();
        assert_eq!(parsed.config_version, Some(2));
        let metadata = parsed.metadata.unwrap();
        assert_eq!(metadata.embed, Some(Vec::new()));
        assert_eq!(metadata.sidecar, Some(Vec::new()));
        assert!(!metadata.has_switches(), "{metadata:?}");
    }
    #[tokio::test]
    async fn first_run_config_writes_version_2_with_metadata_lists() {
        let (_td, path) = persist_test_dir("version_2");
        let mut config = build_config_for_persist("test@example.com", Some("/photos"), None);
        config.metadata.embed = crate::config::MetadataFields::RATING;
        persist_first_run_config(&path, &config, None)
            .await
            .unwrap();
        let parsed: TomlConfig = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed.config_version, Some(2));
        let reopened = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&parsed),
        )
        .unwrap();
        assert_eq!(reopened.metadata, config.metadata);
    }
    #[cfg(feature = "xmp")]
    #[tokio::test]
    async fn first_run_and_config_show_projection_preserve_independent_metadata_choices() {
        let (_td, path) = persist_test_dir("metadata_choices");
        let mut config = build_config_for_persist("test@example.com", Some("/photos"), None);
        config.metadata.embed |= crate::config::MetadataFields::TITLE
            | crate::config::MetadataFields::KEYWORDS
            | crate::config::MetadataFields::DESCRIPTION
            | crate::config::MetadataFields::PEOPLE;
        persist_first_run_config(&path, &config, None)
            .await
            .unwrap();
        for input in [
            std::fs::read_to_string(path).unwrap(),
            toml::to_string(&config.to_toml()).unwrap(),
        ] {
            let parsed = toml::from_str(&input).unwrap();
            let reopened = Config::build(
                &default_globals(),
                &default_password(),
                default_sync(),
                Some(&parsed),
            )
            .unwrap();
            assert!(reopened.metadata.switches().embed_xmp);
            assert!(reopened.metadata.switches().set_exif_description);
            assert!(reopened.metadata.switches().include_people);
            assert!(!reopened.metadata.switches().include_albums);
            assert!(!reopened.metadata.switches().set_exif_datetime);
        }
    }
    #[tokio::test]
    async fn test_persist_first_run_never_writes_password() {
        let (_td, config_path) = persist_test_dir("no_pw");
        let config = build_config_for_persist("test@example.com", None, Some("secret123"));

        persist_first_run_config(&config_path, &config, None)
            .await
            .unwrap();

        let content = std::fs::read_to_string(&config_path).unwrap();
        assert!(!content.contains("secret123"));
    }
    #[tokio::test]
    async fn test_persist_first_run_does_not_overwrite_existing() {
        let (_td, config_path) = persist_test_dir("no_overwrite");
        std::fs::write(&config_path, "# existing config\n").unwrap();

        let config = build_config_for_persist("new@example.com", None, None);
        persist_first_run_config(&config_path, &config, None)
            .await
            .unwrap();

        let content = std::fs::read_to_string(&config_path).unwrap();
        assert_eq!(content, "# existing config\n");
    }
    #[tokio::test]
    async fn test_persist_first_run_noop_without_parent_dir() {
        let td = tempfile::tempdir().unwrap();
        // Point config_path at a subdirectory that doesn't exist
        let config_path = td.path().join("nonexistent_sub").join("config.toml");

        let config = build_config_for_persist("test@example.com", None, None);
        persist_first_run_config(&config_path, &config, None)
            .await
            .unwrap();

        assert!(!config_path.exists());
    }
    #[tokio::test]
    async fn test_persist_first_run_with_data_dir() {
        let (_td, config_path) = persist_test_dir("data_dir");

        let mut globals = default_globals();
        let mut pw = default_password();
        pw.password_file = Some("/run/secrets/pw".to_string());
        globals.domain = Some(crate::types::Domain::Cn);
        let input: TomlConfig = toml::from_str("[download]\ndirectory = \"/photos\"\n").unwrap();
        let config = Config::build(&globals, &pw, default_sync(), Some(&input)).unwrap();

        persist_first_run_config(&config_path, &config, Some("/data"))
            .await
            .unwrap();

        let content = std::fs::read_to_string(&config_path).unwrap();
        let toml_content: &str = content
            .strip_prefix("# Generated by kei on first run. Edit freely.\n\n")
            .unwrap_or(&content);
        let parsed: TomlConfig = toml::from_str(toml_content).unwrap();
        assert_eq!(
            parsed.auth.as_ref().unwrap().username.as_deref(),
            Some("u@example.com")
        );
        assert_eq!(parsed.data_dir.as_deref(), Some("/data"));
        assert_eq!(
            parsed.download.as_ref().unwrap().directory.as_deref(),
            Some("/photos")
        );
        assert_eq!(
            parsed.auth.as_ref().unwrap().domain,
            Some(crate::types::Domain::Cn)
        );
        assert_eq!(
            parsed.auth.as_ref().unwrap().password_file.as_deref(),
            Some("/run/secrets/pw")
        );
    }
    #[test]
    fn test_folder_structure_per_category_round_trips_default() {
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        let toml = cfg.to_toml();
        // Default value is suppressed on round-trip so config dumps stay clean.
        assert!(
            toml.download
                .as_ref()
                .unwrap()
                .folder_structure_albums
                .is_none()
        );
        assert!(
            toml.download
                .as_ref()
                .unwrap()
                .folder_structure_smart_folders
                .is_none()
        );
    }
    #[test]
    fn test_folder_structure_per_category_round_trips_custom() {
        let cfg = build_from_toml(
            "[download]\nfolder_structure_albums = \"{album}/%Y\"\nfolder_structure_smart_folders = \"{smart-folder}/%Y\"\n",
        )
        .unwrap();
        let toml = cfg.to_toml();
        let dl = toml.download.unwrap();
        assert_eq!(dl.folder_structure_albums.as_deref(), Some("{album}/%Y"));
        assert_eq!(
            dl.folder_structure_smart_folders.as_deref(),
            Some("{smart-folder}/%Y")
        );
    }

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[cfg(unix)]
    fn mode(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn create_new_writes_once_and_never_replaces() {
        use super::{ConfigWrite, write_config_file};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert!(write_config_file(&path, "first = 1\n", ConfigWrite::CreateNew).unwrap());
        assert!(!write_config_file(&path, "second = 2\n", ConfigWrite::CreateNew).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first = 1\n");
        assert_eq!(names(dir.path()), ["config.toml"]);
        #[cfg(unix)]
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn replace_swaps_the_whole_file_and_restricts_it() {
        use super::{ConfigWrite, write_config_file};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "old = 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert!(write_config_file(&path, "new = 2\n", ConfigWrite::Replace).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new = 2\n");
        assert_eq!(names(dir.path()), ["config.toml"]);
        #[cfg(unix)]
        assert_eq!(mode(&path), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn replace_writes_through_a_link_and_keeps_it() {
        use super::{ConfigWrite, write_config_file};
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("dotfiles-config.toml");
        let link = dir.path().join("config.toml");
        std::fs::write(&target, "old = 1\n").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        write_config_file(&link, "new = 2\n", ConfigWrite::Replace).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new = 2\n");

        // A relative link to a file that does not exist yet creates that file.
        let dangling = dir.path().join("dangling.toml");
        std::os::unix::fs::symlink("not-yet.toml", &dangling).unwrap();
        write_config_file(&dangling, "x = 1\n", ConfigWrite::Replace).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("not-yet.toml")).unwrap(),
            "x = 1\n"
        );
        assert_eq!(
            names(dir.path()),
            [
                "config.toml",
                "dangling.toml",
                "dotfiles-config.toml",
                "not-yet.toml"
            ]
        );
    }

    #[test]
    fn replace_writes_in_place_when_the_file_cannot_be_swapped() {
        // A single-file bind mount refuses the rename with EBUSY.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "old = 1\n").unwrap();
        super::replace_with(&path, "new = 2\n", |_, _| {
            Err(std::io::Error::from(std::io::ErrorKind::ResourceBusy))
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new = 2\n");
        assert_eq!(names(dir.path()), ["config.toml"]);
        #[cfg(unix)]
        assert_eq!(mode(&path), 0o600);

        // A full disk leaves the old file as it was.
        let full = super::replace_with(&path, "newer = 3\n", |_, _| {
            Err(std::io::Error::from(std::io::ErrorKind::StorageFull))
        });
        assert!(full.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new = 2\n");
        assert_eq!(names(dir.path()), ["config.toml"]);

        // With no file to write in place, the error is reported.
        let absent = dir.path().join("absent.toml");
        assert!(
            super::replace_with(&absent, "x = 1\n", |_, _| {
                Err(std::io::Error::from(std::io::ErrorKind::ResourceBusy))
            })
            .is_err()
        );
        assert!(!absent.exists());
    }

    #[cfg(unix)]
    #[test]
    fn replace_keeps_the_owner_of_the_file_it_replaces() {
        use super::{ConfigWrite, write_config_file};
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "old = 1\n").unwrap();
        // Only root can give a file to another user.
        if std::fs::metadata(dir.path()).unwrap().uid() == 0 {
            std::os::unix::fs::chown(&path, Some(4321), Some(4321)).unwrap();
        }
        let before = std::fs::metadata(&path).unwrap();
        write_config_file(&path, "new = 2\n", ConfigWrite::Replace).unwrap();
        let after = std::fs::metadata(&path).unwrap();
        assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new = 2\n");
    }

    #[test]
    fn create_new_without_hard_links_still_never_replaces() {
        // A temporary file that cannot be linked stands in for a filesystem
        // without hard links.
        let dir = tempfile::tempdir().unwrap();
        let unlinkable = dir.path().join("absent-temp");
        let path = dir.path().join("config.toml");
        assert!(super::link_no_replace(&unlinkable, &path, "first = 1\n").unwrap());
        assert!(!super::link_no_replace(&unlinkable, &path, "second = 2\n").unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first = 1\n");
        #[cfg(unix)]
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn rendered_config_comments_the_header_and_round_trips() {
        let mut config =
            build_config_for_persist("test@example.com", Some("/photos"), None).to_toml();
        // Quotes, backslashes, a newline and non-ASCII text all survive.
        config.auth.as_mut().unwrap().username = Some("a\"b\\c@example.com".to_owned());
        config.download.as_mut().unwrap().directory =
            Some("/photos/\u{e9}t\u{e9}\nnext".to_owned());
        use super::ConfigStyle::{Annotated, Plain};
        let plain = super::render_config(&config, &[], Plain).unwrap();
        assert_eq!(plain, toml::to_string_pretty(&config).unwrap());
        let headed = super::render_config(&config, &["one", "two"], Plain).unwrap();
        assert!(headed.starts_with("# one\n# two\n\n"), "{headed}");
        let annotated = super::render_config(&config, &["one"], Annotated).unwrap();
        assert!(annotated.starts_with("# one\n\n"), "{annotated}");
        for text in [plain, headed, annotated] {
            let parsed: TomlConfig = toml::from_str(&text).unwrap();
            assert_eq!(settings(&parsed), settings(&config), "{text}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn first_run_leaves_a_link_at_the_config_path_alone() {
        let (td, config_path) = persist_test_dir("dangling_link");
        let target = td.path().join("absent.toml");
        std::os::unix::fs::symlink(&target, &config_path).unwrap();
        let config = build_config_for_persist("test@example.com", None, None);
        persist_first_run_config(&config_path, &config, None)
            .await
            .unwrap();
        assert!(!target.exists());
        assert!(
            std::fs::symlink_metadata(&config_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    /// The settings a config sets. A section header with nothing set under
    /// it, which an annotated file has, sets nothing.
    fn settings(config: &TomlConfig) -> toml::Table {
        let mut table = toml::Table::try_from(config).unwrap();
        table.retain(|_, value| !matches!(value, toml::Value::Table(t) if t.is_empty()));
        table
    }

    /// A config with every supported setting set. Listing every field, with
    /// no `..Default::default()`, makes a new setting fail to compile here
    /// until it is added.
    fn every_setting() -> TomlConfig {
        use crate::config::input::{
            TomlAuth, TomlDownload, TomlFilters, TomlMetadata, TomlNotifications, TomlPhotos,
            TomlReport, TomlServer, TomlUi, TomlWatch,
        };
        use crate::types::{Domain, FileMatchPolicy, LivePhotoMovFilenamePolicy};
        let text = |v: &str| Some(v.to_owned());
        TomlConfig {
            config_version: Some(2),
            data_dir: text("/data"),
            log_level: Some(crate::types::LogLevel::Debug),
            auth: Some(TomlAuth {
                username: text("u@example.com"),
                // Refused: never a supported setting.
                password: None,
                password_file: text("/run/secrets/pw"),
                password_command: text("op read pw"),
                domain: Some(Domain::Cn),
            }),
            download: Some(TomlDownload {
                directory: text("/photos"),
                folder_structure: text("%Y"),
                folder_structure_albums: text("{album}/%Y"),
                folder_structure_smart_folders: text("{smart-folder}/%Y"),
                threads: Some(4),
                bandwidth_limit: text("5MB"),
            }),
            filters: Some(TomlFilters {
                libraries: Some(vec!["all".to_owned()]),
                albums: Some(vec!["A".to_owned()]),
                smart_folders: Some(vec!["all".to_owned()]),
                unfiled: Some(false),
                exclude: Some(vec![super::super::runtime::MediaExclusion::Videos]),
                skip_created_before: text("2024-01-01"),
                skip_created_after: text("2025-01-01"),
            }),
            photos: Some(TomlPhotos {
                live_photo_mov_filename_policy: Some(LivePhotoMovFilenamePolicy::Original),
                edited_as_primary: Some(true),
                file_match_policy: Some(FileMatchPolicy::NameId7),
                keep_unicode_in_filenames: Some(true),
            }),
            metadata: Some(TomlMetadata {
                embed: Some(vec![crate::config::MetadataField::Rating]),
                sidecar: Some(Vec::new()),
                // The retired switches are only parsed, for their refusal.
                set_exif_datetime: None,
                set_exif_orientation: None,
                set_exif_rating: None,
                set_exif_gps: None,
                set_exif_description: None,
                #[cfg(feature = "xmp")]
                embed_xmp: None,
                #[cfg(feature = "xmp")]
                xmp_sidecar: None,
                #[cfg(feature = "xmp")]
                include_albums: None,
                #[cfg(feature = "xmp")]
                include_people: None,
            }),
            watch: Some(TomlWatch {
                interval: Some(600),
                notify_systemd: Some(true),
            }),
            notifications: Some(TomlNotifications {
                script: text("/notify.sh"),
            }),
            server: Some(TomlServer {
                port: Some(9100),
                bind: text("127.0.0.1"),
            }),
            report: Some(TomlReport {
                json: text("/report.json"),
            }),
            ui: Some(TomlUi {
                friendly: Some(false),
                progress_bar: Some(false),
            }),
        }
    }

    #[test]
    fn annotated_layout_lists_every_setting_in_order() {
        let config = every_setting();
        let table = toml::Table::try_from(&config).unwrap();
        let names: std::collections::BTreeSet<String> = table
            .iter()
            .flat_map(|(name, value)| match value {
                toml::Value::Table(section) => section
                    .keys()
                    .map(|key| format!("{name}.{key}"))
                    .collect::<Vec<_>>(),
                _ => vec![name.clone()],
            })
            .collect();
        assert_eq!(super::annotated_keys(), names);

        let text = super::render_config(&config, &[], super::ConfigStyle::Annotated).unwrap();
        let parsed: TomlConfig = toml::from_str(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        assert_eq!(settings(&parsed), settings(&config));
        // Every setting is set, so no default is left as a comment.
        assert!(
            !text
                .lines()
                .any(|l| l.starts_with("# ") && l.contains(" = ")),
            "{text}"
        );

        let empty =
            super::render_config(&TomlConfig::default(), &[], super::ConfigStyle::Annotated)
                .unwrap();
        assert!(empty.contains("# threads = 10\n"), "{empty}");
        assert!(empty.contains("[metadata]\n# A listed field"), "{empty}");
        assert!(toml::from_str::<TomlConfig>(&empty).is_ok(), "{empty}");
    }

    /// `example.config.toml` and the file `kei setup` writes show the same
    /// default for every setting that has a fixed one.
    #[test]
    fn example_config_matches_defaults() {
        let raw = include_str!("../../example.config.toml");
        let mut documented = std::collections::BTreeMap::new();
        let mut option = None;
        for line in raw.lines() {
            if let Some(name) = line.strip_prefix("# Option: ") {
                option = Some(name.trim().to_owned());
            } else if let Some(value) = line.strip_prefix("# Default value: ")
                && let Some(name) = option.take()
            {
                let value = value.split(';').next().unwrap_or_default().trim();
                documented.insert(name, value.to_owned());
            }
        }

        let mut compared = 0;
        for section in super::annotated_sections() {
            for key in section.keys {
                let name = match section.name {
                    Some(section) => format!("{section}.{}", key.name),
                    None => key.name.to_owned(),
                };
                let documented = documented
                    .get(&name)
                    .unwrap_or_else(|| panic!("example.config.toml does not document {name}"));
                // Settings with no fixed default: the annotated file shows
                // an example value for these instead.
                if documented.starts_with("unset") || documented.starts_with("auto") {
                    continue;
                }
                let Some(default) = key.default else {
                    continue;
                };
                let shown = match default {
                    toml::Value::String(s) => s,
                    other => other.to_string(),
                };
                assert_eq!(&shown, documented, "default for {name}");
                compared += 1;
            }
        }
        assert!(compared >= 15, "only {compared} defaults compared");
    }

    #[test]
    fn annotated_layout_keeps_unlisted_settings_where_they_belong() {
        let mut table = toml::Table::try_from(every_setting()).unwrap();
        table.insert("future_top".to_owned(), toml::Value::Integer(1));
        let ui = table.get_mut("ui").unwrap().as_table_mut().unwrap();
        ui.insert("future_ui".to_owned(), toml::Value::Boolean(true));
        let mut extra = toml::Table::new();
        extra.insert("key".to_owned(), toml::Value::Integer(2));
        table.insert("future_section".to_owned(), toml::Value::Table(extra));

        let text = super::render_annotated_table(table.clone()).unwrap();
        let parsed: toml::Table = toml::from_str(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        assert_eq!(parsed, table, "{text}");
    }
}
