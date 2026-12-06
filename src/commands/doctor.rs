#![allow(
    clippy::print_stdout,
    reason = "CLI diagnostics command whose primary purpose is to print a report to stdout"
)]

use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

use serde::Serialize;

use crate::auth;
use crate::cli;
use crate::config;
use crate::redact;
use crate::state;

/// Name of the check that reports the config file's parse error.
const CONFIG_PARSE: &str = "config_parse";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum CheckStatus {
    Ok,
    Warning,
    Error,
    Skipped,
}

#[derive(Debug, Clone, Serialize)]
struct DoctorCheck {
    name: &'static str,
    status: CheckStatus,
    message: String,
}

#[derive(Debug, Clone, Serialize)]
struct DoctorReport {
    version: &'static str,
    install_method: &'static str,
    config_path: String,
    data_dir: String,
    report_path: Option<String>,
    checks: Vec<DoctorCheck>,
}

/// The config's Apple ID and password settings, for [`redact_report`] to
/// remove wherever they appear.
fn scrubber_from_config(
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
) -> redact::Scrubber {
    let mut scrubber = redact::Scrubber::default();
    if let Some(username) = &globals.username {
        scrubber.add(username);
    }
    if let Some(auth) = toml.and_then(|t| t.auth.as_ref()) {
        for value in [
            &auth.username,
            &auth.password,
            &auth.password_file,
            &auth.password_command,
        ]
        .into_iter()
        .flatten()
        {
            scrubber.add(value);
        }
    }
    scrubber
}

/// Remove secrets from everything the report prints. Only the config check
/// quotes the config file, so only it loses whole lines that name a
/// sensitive key.
fn redact_report(scrubber: &redact::Scrubber, mut report: DoctorReport) -> DoctorReport {
    report.config_path = scrubber.scrub(&report.config_path);
    report.data_dir = scrubber.scrub(&report.data_dir);
    report.report_path = report.report_path.map(|p| scrubber.scrub(&p));
    for check in &mut report.checks {
        check.message = if check.name == CONFIG_PARSE {
            scrubber.scrub_config(&check.message)
        } else {
            scrubber.scrub(&check.message)
        };
    }
    report
}

pub(crate) async fn run_doctor(
    args: cli::DoctorArgs,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
    config_path: &Path,
    config_load_error: Option<String>,
) -> anyhow::Result<()> {
    let (username, _, domain, cookie_dir) =
        config::resolve_auth(globals, &cli::PasswordArgs::default(), toml)?;
    let report_path = toml
        .and_then(|t| t.report.as_ref())
        .and_then(|r| r.json.as_deref())
        .map(config::expand_tilde);
    let mut scrubber = scrubber_from_config(globals, toml);
    scrubber.add(&username);

    let mut checks = Vec::new();
    checks.push(check_config_parse(
        config_load_error.as_deref(),
        toml.is_some(),
    ));
    if config_load_error.is_none() {
        checks.push(check_password_source(args.has_env_password, toml).await);
    }
    checks.push(check_download_dir(toml));
    checks.push(
        check_state_db(
            &username,
            &cookie_dir,
            domain.as_str(),
            super::download_directory(toml).as_deref(),
        )
        .await,
    );
    checks.push(check_session_presence(
        &username,
        &cookie_dir,
        domain.as_str(),
    ));
    checks.push(check_health(&cookie_dir));
    checks.push(check_report(report_path.as_deref()));
    if args.live {
        checks.push(check_live_session(&username, domain.as_str(), &cookie_dir).await);
    }

    let report = DoctorReport {
        version: env!("CARGO_PKG_VERSION"),
        install_method: detect_install_method(),
        config_path: config_path.display().to_string(),
        data_dir: cookie_dir.display().to_string(),
        report_path: report_path.as_ref().map(|p| p.display().to_string()),
        checks,
    };
    let report = redact_report(&scrubber, report);
    let has_error = report
        .checks
        .iter()
        .any(|check| check.status == CheckStatus::Error);

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_human(&report);
    }

    if has_error {
        anyhow::bail!(
            "kei doctor found errors. Fix the checks marked error, then run `kei doctor` again."
        );
    }
    Ok(())
}

async fn check_password_source(direct: bool, toml: Option<&config::TomlConfig>) -> DoctorCheck {
    let password_file = std::env::var("KEI_PASSWORD_FILE").ok();
    let password_command = std::env::var("KEI_PASSWORD_COMMAND").ok();
    // Commands take ICLOUD_PASSWORD only when no password file or command is
    // set (`Command::inject_env_password`), so doctor does too.
    let direct = direct && password_file.is_none() && password_command.is_none();
    let env = cli::PasswordArgs {
        // Only whether a password was given matters here.
        password: direct.then(String::new),
        password_file,
        password_command,
    };
    let (status, message) = match config::password_sources(&env, toml.and_then(|t| t.auth.as_ref()))
    {
        Err(problem) => (CheckStatus::Error, problem.summary()),
        Ok(_) if direct => (
            CheckStatus::Skipped,
            "direct password supplied; authentication not tested",
        ),
        Ok(config::PasswordSources {
            command: Some(_), ..
        }) => (
            CheckStatus::Skipped,
            "password command configured; execution deferred",
        ),
        Ok(config::PasswordSources {
            file: Some(path), ..
        }) => {
            let mut options = tokio::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            options.custom_flags(libc::O_NONBLOCK);
            let metadata = async { options.open(path).await?.metadata().await }.await;
            if metadata.is_ok_and(|m| m.is_file()) {
                (
                    CheckStatus::Ok,
                    "password file accessible; contents not checked",
                )
            } else {
                (
                    CheckStatus::Error,
                    "password file missing, unreadable, or not a regular file",
                )
            }
        }
        Ok(_) => (
            CheckStatus::Skipped,
            "credential store and interactive input not checked",
        ),
    };
    DoctorCheck {
        name: "password_source",
        status,
        message: message.into(),
    }
}

fn check_config_parse(error: Option<&str>, loaded: bool) -> DoctorCheck {
    match error {
        Some(error) => DoctorCheck {
            name: CONFIG_PARSE,
            status: CheckStatus::Error,
            message: error.to_string(),
        },
        None if !loaded => DoctorCheck {
            name: CONFIG_PARSE,
            status: CheckStatus::Skipped,
            message: "config file absent; no file parsed".to_string(),
        },
        None => DoctorCheck {
            name: CONFIG_PARSE,
            status: CheckStatus::Ok,
            message: "config parsed".to_string(),
        },
    }
}

fn check_download_dir(toml: Option<&config::TomlConfig>) -> DoctorCheck {
    let Some(raw_dir) = toml
        .and_then(|t| t.download.as_ref())
        .and_then(|d| d.directory.as_deref())
    else {
        return DoctorCheck {
            name: "download_dir",
            status: CheckStatus::Skipped,
            message: "no [download].directory configured".to_string(),
        };
    };
    let dir = config::expand_tilde(raw_dir);
    let probe = dir.join(format!(".kei-doctor-{}.tmp", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            DoctorCheck {
                name: "download_dir",
                status: CheckStatus::Ok,
                message: format!("download directory is writable: {}", dir.display()),
            }
        }
        Err(e) => DoctorCheck {
            name: "download_dir",
            status: CheckStatus::Error,
            message: format!("download directory probe failed at {}: {e}", dir.display()),
        },
    }
}

async fn check_state_db(
    username: &str,
    cookie_dir: &Path,
    realm: &str,
    directory: Option<&Path>,
) -> DoctorCheck {
    if username.is_empty() {
        return DoctorCheck {
            name: "state_db",
            status: CheckStatus::Skipped,
            message: "no Apple ID set ([auth].username), so kei could not find the state database"
                .to_string(),
        };
    }
    let location =
        match crate::sync_core::access::Location::resolve(cookie_dir, username, realm).await {
            Ok(location) => location,
            Err(error) => {
                return DoctorCheck {
                    name: "state_db",
                    status: CheckStatus::Error,
                    message: error.to_string(),
                };
            }
        };
    if !location.exists() {
        return DoctorCheck {
            name: "state_db",
            status: CheckStatus::Warning,
            message: format!(
                "state DB does not exist yet: {}",
                location.current.display()
            ),
        };
    }
    let owner = state::db::account::AccountOwner::configured(username, realm);
    let lock = crate::sync_core::access::AccountLock {
        cookie_dir,
        username,
        realm,
    };
    let opened = crate::sync_core::access::open_unlocked(&location, &owner, directory, lock).await;
    let completeness = match opened {
        Ok(Some(state)) => state.completeness().await,
        Ok(None) => Err(anyhow::anyhow!("state DB disappeared")),
        Err(error) => Err(error),
    };
    match completeness {
        Ok(completeness) => DoctorCheck {
            name: "state_db",
            status: CheckStatus::Ok,
            message: format!(
                "state DB opened: {} saved, {} owed, {} failed",
                completeness.done, completeness.pending, completeness.failed
            ),
        },
        Err(e) => DoctorCheck {
            name: "state_db",
            status: CheckStatus::Error,
            message: format!(
                "state DB read failed at {}: {e:#}",
                location.current.display()
            ),
        },
    }
}

fn check_session_presence(username: &str, cookie_dir: &Path, realm: &str) -> DoctorCheck {
    if username.is_empty() {
        return DoctorCheck {
            name: "session",
            status: CheckStatus::Skipped,
            message: "no Apple ID set ([auth].username), so kei could not find the saved session"
                .to_string(),
        };
    }
    let session_path = auth::session_file_path(cookie_dir, username, realm);
    let cookie_path = auth::cookiejar_file_path(cookie_dir, username, realm);
    let present = session_path.exists() || cookie_path.exists();
    DoctorCheck {
        name: "session",
        status: if present {
            CheckStatus::Ok
        } else {
            CheckStatus::Warning
        },
        message: if present {
            "local session or cookie jar is present".to_string()
        } else {
            "no local session or cookie jar found".to_string()
        },
    }
}

async fn check_live_session(username: &str, domain: &str, cookie_dir: &Path) -> DoctorCheck {
    if username.is_empty() {
        return DoctorCheck {
            name: "live_session",
            status: CheckStatus::Skipped,
            message: "no Apple ID set ([auth].username), so the saved session was not checked with iCloud".to_string(),
        };
    }

    let endpoints = match auth::endpoints::Endpoints::for_domain(domain) {
        Ok(endpoints) => endpoints,
        Err(e) => {
            return DoctorCheck {
                name: "live_session",
                status: CheckStatus::Error,
                message: format!("could not resolve iCloud auth endpoints: {e}"),
            };
        }
    };
    let mut session =
        match auth::session::Session::new(cookie_dir, username, endpoints.home, None).await {
            Ok(session) => session,
            Err(e) => {
                return DoctorCheck {
                    name: "live_session",
                    status: CheckStatus::Error,
                    message: format!("could not open local session for live validation: {e}"),
                };
            }
        };

    match auth::validate_session(&mut session, domain).await {
        Ok(true) => DoctorCheck {
            name: "live_session",
            status: CheckStatus::Ok,
            message: "saved iCloud session validated".to_string(),
        },
        Ok(false) => DoctorCheck {
            name: "live_session",
            status: CheckStatus::Warning,
            message: "saved iCloud session is not currently valid; sign in with the same config and data directory".to_string(),
        },
        Err(e) => DoctorCheck {
            name: "live_session",
            status: CheckStatus::Warning,
            message: format!("live iCloud session validation failed: {e:#}"),
        },
    }
}

fn check_health(cookie_dir: &Path) -> DoctorCheck {
    let path = cookie_dir.join("health.json");
    check_json_file("health", &path)
}

fn check_report(path: Option<&Path>) -> DoctorCheck {
    match path {
        Some(path) => check_json_file("report", path),
        None => DoctorCheck {
            name: "report",
            status: CheckStatus::Skipped,
            message: "no [report].json configured".to_string(),
        },
    }
}

fn check_json_file(name: &'static str, path: &Path) -> DoctorCheck {
    match std::fs::read_to_string(path) {
        Ok(contents) => match serde_json::from_str::<serde_json::Value>(&contents) {
            Ok(_) => DoctorCheck {
                name,
                status: CheckStatus::Ok,
                message: format!("valid JSON at {}", path.display()),
            },
            Err(e) => DoctorCheck {
                name,
                status: CheckStatus::Warning,
                message: format!("could not parse JSON at {}: {e}", path.display()),
            },
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => DoctorCheck {
            name,
            status: CheckStatus::Warning,
            message: format!("{name} file not found at {}", path.display()),
        },
        Err(e) => DoctorCheck {
            name,
            status: CheckStatus::Warning,
            message: format!("could not read {name} file at {}: {e}", path.display()),
        },
    }
}

#[cfg(test)]
fn state_db_path(username: &str, cookie_dir: &Path, realm: &str) -> Option<PathBuf> {
    let sanitized = crate::account::namespace(username, realm);
    (!username.is_empty()).then(|| cookie_dir.join(format!("{sanitized}.db")))
}

fn detect_install_method() -> &'static str {
    if Path::new("/.dockerenv").exists() || std::env::var_os("KEI_CONTAINER").is_some() {
        return "docker";
    }
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .unwrap_or_default();
    if exe.contains("/Cellar/") || exe.contains("/Homebrew/") {
        "homebrew"
    } else if exe.contains("/.cargo/bin/") {
        "cargo"
    } else {
        "unknown"
    }
}

fn print_human(report: &DoctorReport) {
    println!("kei doctor");
    println!("  version: {}", report.version);
    println!("  install method: {}", report.install_method);
    println!("  config path: {}", report.config_path);
    println!("  data dir: {}", report.data_dir);
    println!(
        "  report path: {}",
        report.report_path.as_deref().unwrap_or("<not configured>")
    );
    println!();
    println!("Checks:");
    for check in &report.checks {
        println!(
            "  {:<14} {:<7} {}",
            check.name,
            format!("{:?}", check.status).to_ascii_lowercase(),
            check.message
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_report_redaction_removes_secrets() {
        let mut scrubber = redact::Scrubber::default();
        scrubber.add("user@example.com");
        let report = DoctorReport {
            version: "test",
            install_method: "unknown",
            config_path: "/tmp/user@example.com/config.toml".to_string(),
            data_dir: "/tmp/user@example.com/data".to_string(),
            report_path: Some("/tmp/user@example.com/report.json".to_string()),
            checks: vec![
                DoctorCheck {
                    name: "session",
                    status: CheckStatus::Ok,
                    message: "session_token=abc123 for user@example.com".to_string(),
                },
                DoctorCheck {
                    name: CONFIG_PARSE,
                    status: CheckStatus::Error,
                    message: "TOML parse error\n5 | password = \"secret-value\"".to_string(),
                },
            ],
        };

        let report = redact_report(&scrubber, report);
        let json = serde_json::to_string(&report).expect("serialize report");

        assert!(!json.contains("user@example.com"));
        assert!(!json.contains("abc123"));
        assert!(!json.contains("secret-value"));
        assert!(json.contains("<redacted>"));
    }

    /// Before, every message lost the rest of a line that mentioned a
    /// session, so a busy Apple's HTTP status never reached the report.
    #[test]
    fn report_redaction_keeps_the_status_in_check_messages() {
        let message = "live iCloud session validation failed: iCloud is busy (HTTP 503)";
        let report = DoctorReport {
            version: "test",
            install_method: "unknown",
            config_path: "/home/me/Private/kei/config.toml".to_string(),
            data_dir: "/home/me/.config/kei".to_string(),
            report_path: None,
            checks: vec![DoctorCheck {
                name: "live_session",
                status: CheckStatus::Warning,
                message: message.to_string(),
            }],
        };

        let report = redact_report(&redact::Scrubber::default(), report);

        assert_eq!(report.checks[0].message, message);
        assert_eq!(report.config_path, "/home/me/Private/kei/config.toml");
    }

    #[tokio::test]
    async fn state_db_check_reads_real_local_db_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let username = "doctor@example.com";
        let path = state_db_path(username, dir.path(), "com").expect("state db path");
        crate::test_helpers::legacy_state_db(
            &path,
            &state::db::account::AccountOwner::authenticated(
                username,
                "com",
                &serde_json::from_value(serde_json::json!({"dsInfo":{"dsid":"synthetic-doctor"}}))
                    .unwrap(),
            )
            .unwrap(),
        );

        // A previous-engine file is upgraded on first use.
        let check = check_state_db(username, dir.path(), "com", Some(dir.path())).await;

        assert_eq!(check.name, "state_db");
        assert_eq!(check.status, CheckStatus::Ok, "{}", check.message);
        assert!(check.message.contains("0 saved"));
        assert!(path.with_extension("sync.db").exists());
    }

    /// A busy Apple is reported with its HTTP status, so users can search
    /// for it, and not as an expired session.
    #[tokio::test]
    async fn live_session_check_names_the_status_when_apple_is_busy() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};

        let server = crate::start_wiremock_or_skip!();
        Mock::given(method("POST"))
            .and(path("/setup/ws/1/validate"))
            .respond_with(ResponseTemplate::new(503).set_body_string("{}"))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().expect("temp dir");
        let username = "doctor-busy@example.com";
        tokio::fs::write(
            auth::session_file_path(dir.path(), username, "com"),
            r#"{"session_token":"saved-token"}"#,
        )
        .await
        .expect("session file");

        let check = auth::endpoints::with_test_endpoint(
            &server.uri(),
            check_live_session(username, "com", dir.path()),
        )
        .await;

        assert_eq!(check.status, CheckStatus::Warning, "{}", check.message);
        assert!(check.message.contains("busy"), "{}", check.message);
        assert!(check.message.contains("HTTP 503"), "{}", check.message);
    }

    #[tokio::test]
    async fn live_session_check_skips_without_username() {
        let dir = tempfile::tempdir().expect("temp dir");
        let check = check_live_session("", "com", dir.path()).await;

        assert_eq!(check.name, "live_session");
        assert_eq!(check.status, CheckStatus::Skipped);
        assert!(check.message.contains("no Apple ID set"));
    }
}
