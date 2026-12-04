//! Bootstrap, data, credential, and download path resolution.

use super::input::TomlAuth;
use crate::types::Domain;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

fn kei_data_dir_with_home(home: &Path) -> PathBuf {
    home.join(".config").join("kei")
}

pub(crate) fn kei_data_dir() -> Result<PathBuf> {
    let legacy = dirs::home_dir().map(|home| kei_data_dir_with_home(&home));
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    discover_root(legacy, xdg.as_deref())
}

fn discover_root(legacy: Option<PathBuf>, xdg: Option<&Path>) -> Result<PathBuf> {
    let Some(xdg) = xdg.filter(|p| p.is_absolute()).map(|p| p.join("kei")) else {
        return legacy.context(
            "Could not find kei's config folder. Set HOME, or set XDG_CONFIG_HOME to an absolute path.",
        );
    };
    let Some(legacy) = legacy.filter(|p| *p != xdg) else {
        return Ok(xdg);
    };
    // A dangling link or inaccessible directory isn't evidence of a fresh install.
    let existing = |p: &Path| -> Result<bool> {
        match std::fs::symlink_metadata(p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Ok(entry) if entry.is_dir() || (entry.is_symlink() && p.is_dir()) => Ok(true),
            Ok(_) => bail!(
                "{} is not a folder, but kei expects its config folder there. Move or rename it, then run kei again.",
                p.display()
            ),
            Err(e) => Err(e).with_context(|| format!("Cannot inspect {}", p.display())),
        }
    };
    match (existing(&legacy)?, existing(&xdg)?) {
        (false, _) => Ok(xdg),
        (true, false) => Ok(legacy),
        (true, true) if legacy.canonicalize()? == xdg.canonicalize()? => Ok(xdg),
        (true, true) => bail!(
            "Found two kei folders: {} and {}, so kei does not know which to use. Check both before moving either. To use them as they are, pass --config (or KEI_CONFIG) and set data_dir (or KEI_DATA_DIR).",
            legacy.display(),
            xdg.display()
        ),
    }
}

pub(crate) fn bootstrap_config(explicit: Option<&str>) -> Result<(PathBuf, bool)> {
    if let Some(path) = explicit {
        return Ok((expand_tilde(path), false));
    }
    let root = kei_data_dir()?;
    let path = root.join("config.toml");
    let docker = Path::new("/config/config.toml");
    if !path.try_exists()? && docker.is_file() {
        return Ok((docker.to_owned(), true));
    }
    Ok((path, false))
}

fn expand_tilde_with_home(path: &str, home: &Path) -> PathBuf {
    if let Some(stripped) = path.strip_prefix("~/") {
        return home.join(stripped);
    }
    PathBuf::from(path)
}

pub(crate) fn expand_tilde(path: &str) -> PathBuf {
    if path.starts_with("~/")
        && let Some(home) = dirs::home_dir()
    {
        return expand_tilde_with_home(path, &home);
    }
    PathBuf::from(path)
}

/// Reject system directories that should never be used as a download
/// target. Shared by sync (`Config::build`) and import-existing
/// (`build_import_path_config`) so both refuse the same set with the
/// same error message.
pub(crate) fn validate_download_dir(path: &Path) -> anyhow::Result<()> {
    const DENIED: &[&str] = &[
        "/bin", "/sbin", "/usr", "/etc", "/dev", "/proc", "/sys", "/boot", "/lib", "/lib64",
        "/var", "/root",
    ];
    let s = path.to_string_lossy();
    let trimmed = s.trim_end_matches('/');
    // trimmed.is_empty() catches "/" (trimmed to "")
    if trimmed.is_empty() || DENIED.contains(&trimmed) {
        anyhow::bail!(
            "kei will not save photos into the system folder '{}'. Choose another download folder ([download].directory).",
            path.display()
        );
    }
    Ok(())
}

/// Bootstrap environment values needed by [`super::resolve::resolve_auth`] and `Config::build`.
///
/// These are the narrow env allow-list that remains after v0.20 moved durable
/// settings out of public global CLI flags.
#[derive(Debug, Clone)]
pub(crate) struct GlobalArgs {
    /// Captured with startup parsing, never regenerated from resolved settings.
    pub config_source: super::ConfigSource,
    pub username: Option<String>,
    pub domain: Option<Domain>,
    pub data_dir: Option<String>,
}

impl GlobalArgs {
    pub fn from_bootstrap_env() -> Self {
        Self {
            config_source: super::ConfigSource::Unavailable,
            username: std::env::var("ICLOUD_USERNAME").ok(),
            domain: None,
            data_dir: std::env::var("KEI_DATA_DIR").ok(),
        }
    }
}

/// Resolve the data directory (sessions, state DB, credentials, health).
///
/// Resolution order:
/// 1. Explicit `KEI_DATA_DIR` environment variable
/// 2. TOML top-level `data_dir`
/// 3. Default: cookies under the discovered application root
pub(crate) fn resolve_data_dir(
    data_dir_cli: Option<&str>,
    configured: Option<&str>,
) -> Result<PathBuf> {
    if let Some(d) = data_dir_cli.or(configured) {
        return Ok(expand_tilde(d));
    }
    Ok(kei_data_dir()?.join("cookies"))
}

/// Refuse a data folder whose nearest existing part is a file, so kei could
/// never create it.
pub(crate) fn check_data_dir(path: &Path) -> Result<()> {
    if let Some(existing) = path.ancestors().find(|a| a.exists()) {
        anyhow::ensure!(
            existing.is_dir(),
            "kei cannot create its data directory because {} is a file. Choose another folder for data_dir (or KEI_DATA_DIR), or move that file.",
            existing.display()
        );
    }
    Ok(())
}

/// The password file or command kei reads the iCloud password from. Both
/// are `None` when a password was given directly or neither is configured;
/// kei then uses that password, the credential store, or a prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PasswordSources {
    pub file: Option<PathBuf>,
    pub command: Option<String>,
}

/// Why kei refuses the password sources it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PasswordSourceProblem {
    /// The config file sets `[auth].password`.
    PasswordInConfig,
    /// The config file sets both `[auth].password_file` and
    /// `[auth].password_command`.
    FileAndCommandInConfig,
    /// The command line or environment sets both a password file and a
    /// password command.
    FileAndCommandInArgs,
    /// The chosen source is a password command, and this is Windows.
    CommandOnWindows,
}

impl PasswordSourceProblem {
    /// The refusal a command prints. `config_path` is the config file to name
    /// in the suggested command.
    pub(crate) fn message(self, config_path: Option<&Path>) -> String {
        match self {
            Self::PasswordInConfig => format!(
                "The config file sets `[auth].password`, which kei no longer accepts. \
                 Plaintext passwords in config files are a security risk. \
                 Use one of: `{}` (OS keyring or encrypted file), \
                 `[auth] password_file`, or `[auth] password_command` instead.",
                crate::cli::command_for_config("password set", config_path)
            ),
            Self::FileAndCommandInConfig => "The config file sets both `[auth].password_file` and `[auth].password_command`. Pick one password source.".to_string(),
            Self::FileAndCommandInArgs => "Both a password file (--password-file or KEI_PASSWORD_FILE) and a password command (--password-command or KEI_PASSWORD_COMMAND) are set. Pick one password source.".to_string(),
            Self::CommandOnWindows => "`--password-command` and `[auth].password_command` are not supported on Windows because kei runs commands through `sh -c`, which is not on the default Windows PATH. \
                 Use `--password-file` / `[auth] password_file`, or run kei under WSL.".to_string(),
        }
    }

    /// The short form `kei doctor` reports.
    pub(crate) const fn summary(self) -> &'static str {
        match self {
            Self::PasswordInConfig => "kei does not accept a plaintext password in the config",
            Self::FileAndCommandInConfig | Self::FileAndCommandInArgs => {
                "conflicting password file and command; select one source"
            }
            Self::CommandOnWindows => "password commands are not supported on Windows",
        }
    }
}

/// Choose the password file or command, or refuse the sources given.
///
/// A password, password file or password command from the command line or
/// environment replaces every source in the config file. Otherwise the config
/// file's `password_file` or `password_command` applies.
///
/// The config file is refused when it sets `[auth].password`, or both
/// `password_file` and `password_command`, even when the command line
/// replaces its sources, so every command reads a config file the same way.
/// A password command is refused on Windows only when it is the chosen source.
pub(crate) fn password_sources(
    pw: &crate::cli::PasswordArgs,
    toml_auth: Option<&TomlAuth>,
) -> std::result::Result<PasswordSources, PasswordSourceProblem> {
    if toml_auth.is_some_and(|a| a.password.is_some()) {
        return Err(PasswordSourceProblem::PasswordInConfig);
    }
    if toml_auth.is_some_and(|a| a.password_file.is_some() && a.password_command.is_some()) {
        return Err(PasswordSourceProblem::FileAndCommandInConfig);
    }
    if pw.password_file.is_some() && pw.password_command.is_some() {
        return Err(PasswordSourceProblem::FileAndCommandInArgs);
    }
    let (file, command) =
        if pw.password.is_some() || pw.password_file.is_some() || pw.password_command.is_some() {
            (pw.password_file.as_deref(), pw.password_command.as_deref())
        } else {
            (
                toml_auth.and_then(|a| a.password_file.as_deref()),
                toml_auth.and_then(|a| a.password_command.as_deref()),
            )
        };
    if cfg!(windows) && command.is_some() {
        return Err(PasswordSourceProblem::CommandOnWindows);
    }
    Ok(PasswordSources {
        file: file.map(expand_tilde),
        command: command.map(str::to_owned),
    })
}

/// [`password_sources`] for a command that reads the password, with the
/// refusal naming the config file this run loaded.
pub(crate) fn resolve_password_sources(
    globals: &GlobalArgs,
    pw: &crate::cli::PasswordArgs,
    toml: Option<&super::TomlConfig>,
) -> Result<PasswordSources> {
    password_sources(pw, toml.and_then(|t| t.auth.as_ref()))
        .map_err(|problem| anyhow::anyhow!(problem.message(globals.config_source.recovery_path())))
}

#[cfg(test)]
mod tests {
    use super::{
        expand_tilde, expand_tilde_with_home, kei_data_dir_with_home, resolve_data_dir,
        validate_download_dir,
    };
    use std::path::{Path, PathBuf};

    #[test]
    fn relative_or_empty_xdg_keeps_dotted_config_root() {
        let legacy = kei_data_dir_with_home(&std::env::temp_dir());
        for xdg in [None, Some(Path::new("")), Some(Path::new("relative"))] {
            assert_eq!(
                super::discover_root(Some(legacy.clone()), xdg).unwrap(),
                legacy
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn dangling_legacy_root_is_not_a_fresh_install() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("legacy");
        std::os::unix::fs::symlink(dir.path().join("offline"), &legacy).unwrap();
        let xdg = dir.path().join("new");
        let error = super::discover_root(Some(legacy.clone()), Some(&xdg)).unwrap_err();
        assert!(error.to_string().contains(legacy.to_str().unwrap()));
        assert!(!xdg.exists());
    }

    #[test]
    fn test_expand_tilde_with_home() {
        let result = expand_tilde("~/Documents");
        if let Some(home) = dirs::home_dir() {
            assert_eq!(result, home.join("Documents"));
        }
    }
    #[test]
    fn test_expand_tilde_with_injected_home_uses_path_join() {
        let home = Path::new("/home/ajlow");
        assert_eq!(
            expand_tilde_with_home("~/.config/kei/cookies", home),
            kei_data_dir_with_home(home).join("cookies")
        );
    }
    #[cfg(windows)]
    #[test]
    fn test_expand_tilde_windows_home_keeps_separator_before_dot_config() {
        let home = Path::new(r"C:\Users\ajlow");
        let result = expand_tilde_with_home("~/.config/kei/cookies", home);
        assert_eq!(result, PathBuf::from(r"C:\Users\ajlow\.config\kei\cookies"));
        assert_ne!(result, PathBuf::from(r"C:\Users\ajlow.config\kei\cookies"));
    }
    #[test]
    fn test_expand_tilde_no_prefix() {
        assert_eq!(
            expand_tilde("/absolute/path"),
            PathBuf::from("/absolute/path")
        );
        assert_eq!(
            expand_tilde("relative/path"),
            PathBuf::from("relative/path")
        );
    }
    #[test]
    fn test_resolve_data_dir_explicit_cli() {
        let result = resolve_data_dir(Some("/explicit"), None).unwrap();
        assert_eq!(result, PathBuf::from("/explicit"));
    }
    #[test]
    fn test_resolve_data_dir_toml_data_dir() {
        let result = resolve_data_dir(None, Some("/toml/data")).unwrap();
        assert_eq!(result, PathBuf::from("/toml/data"));
    }
    #[test]
    fn test_resolve_data_dir_defaults_to_cookie_directory() {
        let result = resolve_data_dir(None, None).unwrap();
        assert_eq!(result, super::kei_data_dir().unwrap().join("cookies"));
    }
    #[test]
    fn test_resolve_data_dir_cli_takes_precedence_over_toml() {
        let result = resolve_data_dir(Some("/cli/data"), Some("/toml/data")).unwrap();
        assert_eq!(result, PathBuf::from("/cli/data"));
    }
    #[test]
    fn test_validate_download_dir_rejects_root() {
        assert!(validate_download_dir(Path::new("/")).is_err());
    }
    #[test]
    fn test_validate_download_dir_rejects_system_paths() {
        for path in ["/usr", "/etc", "/boot", "/sys", "/proc", "/dev", "/var"] {
            assert!(
                validate_download_dir(Path::new(path)).is_err(),
                "should reject {path}"
            );
        }
    }
    #[test]
    fn test_validate_download_dir_rejects_trailing_slash() {
        assert!(validate_download_dir(Path::new("/etc/")).is_err());
    }
    #[test]
    fn test_validate_download_dir_accepts_normal_paths() {
        assert!(validate_download_dir(Path::new("/home/user/photos")).is_ok());
        assert!(validate_download_dir(Path::new("/mnt/photos")).is_ok());
        assert!(validate_download_dir(Path::new("/data/sync")).is_ok());
    }

    fn args(password: bool, file: Option<&str>, command: Option<&str>) -> crate::cli::PasswordArgs {
        crate::cli::PasswordArgs {
            password: password.then(|| "direct".to_owned()),
            password_file: file.map(str::to_owned),
            password_command: command.map(str::to_owned),
        }
    }

    fn auth(
        password: bool,
        file: Option<&str>,
        command: Option<&str>,
    ) -> crate::config::input::TomlAuth {
        crate::config::input::TomlAuth {
            username: None,
            password: password.then(|| "plaintext".to_owned()),
            password_file: file.map(str::to_owned),
            password_command: command.map(str::to_owned),
            domain: None,
        }
    }

    #[test]
    fn password_sources_refuse_the_config_whatever_the_command_line_gives() {
        use super::{PasswordSourceProblem as P, password_sources};
        for given in [
            args(false, None, None),
            args(true, None, None),
            args(false, Some("/cli/file"), None),
        ] {
            assert_eq!(
                password_sources(&given, Some(&auth(true, None, None))),
                Err(P::PasswordInConfig)
            );
            assert_eq!(
                password_sources(&given, Some(&auth(false, Some("/f"), Some("cmd")))),
                Err(P::FileAndCommandInConfig)
            );
        }
        assert_eq!(
            password_sources(&args(false, Some("/f"), Some("cmd")), None),
            Err(P::FileAndCommandInArgs)
        );
    }

    #[test]
    fn password_sources_from_the_command_line_replace_the_config_file() {
        use super::{PasswordSources, password_sources};
        let file = |path: &str| PasswordSources {
            file: Some(PathBuf::from(path)),
            command: None,
        };
        let toml_file = auth(false, Some("/toml/file"), None);
        assert_eq!(
            password_sources(&args(false, None, None), Some(&toml_file)),
            Ok(file("/toml/file"))
        );
        assert_eq!(
            password_sources(&args(true, None, None), Some(&toml_file)),
            Ok(PasswordSources::default())
        );
        // A file on the command line is used, not the config file's command.
        let toml_command = auth(false, None, Some("toml-cmd"));
        assert_eq!(
            password_sources(&args(false, Some("/cli/file"), None), Some(&toml_command)),
            Ok(file("/cli/file"))
        );
        assert_eq!(
            password_sources(&args(true, None, None), Some(&toml_command)),
            Ok(PasswordSources::default())
        );
        #[cfg(not(windows))]
        {
            assert_eq!(
                password_sources(&args(false, None, Some("cli-cmd")), Some(&toml_file)),
                Ok(PasswordSources {
                    file: None,
                    command: Some("cli-cmd".to_owned()),
                })
            );
            assert_eq!(
                password_sources(&args(false, None, None), Some(&toml_command)),
                Ok(PasswordSources {
                    file: None,
                    command: Some("toml-cmd".to_owned()),
                })
            );
        }
        assert_eq!(
            password_sources(&args(false, Some("~/pw"), None), None),
            Ok(PasswordSources {
                file: Some(expand_tilde("~/pw")),
                command: None,
            })
        );
    }

    #[cfg(windows)]
    #[test]
    fn password_sources_refuse_a_chosen_command_on_windows() {
        use super::{PasswordSourceProblem as P, password_sources};
        assert_eq!(
            password_sources(&args(false, None, Some("cmd")), None),
            Err(P::CommandOnWindows)
        );
        assert_eq!(
            password_sources(
                &args(false, None, None),
                Some(&auth(false, None, Some("cmd")))
            ),
            Err(P::CommandOnWindows)
        );
        // A file on the command line replaces the config file's command.
        assert!(
            password_sources(
                &args(false, Some("C:\\pw"), None),
                Some(&auth(false, None, Some("cmd")))
            )
            .is_ok()
        );
    }

    #[test]
    fn data_dir_through_a_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(super::check_data_dir(&dir.path().join("new/kei")).is_ok());
        assert!(super::check_data_dir(dir.path()).is_ok());
        let error = super::check_data_dir(&file.join("kei")).unwrap_err();
        assert!(error.to_string().contains("is a file"), "{error}");
    }
}
