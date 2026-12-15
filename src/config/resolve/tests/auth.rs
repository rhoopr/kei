#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! The Apple ID, password sources and saved session settings.

use super::*;

#[test]
fn test_build_toml_auth_username() {
    let toml_str = r#"
        [auth]
        username = "toml@example.com"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let mut globals = default_globals();
    let pw = default_password();
    globals.username = None; // Simulate no CLI username
    let cfg = Config::build(&globals, &pw, default_sync(), Some(&toml)).unwrap();
    assert_eq!(cfg.auth.username, "toml@example.com");
}
#[test]
fn test_build_cli_auth_overrides_toml_username() {
    let toml_str = r#"
        [auth]
        username = "toml@example.com"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(cfg.auth.username, "u@example.com");
}

#[test]
fn test_build_empty_username_from_toml_rejected() {
    let toml_str = r#"
        [auth]
        username = ""
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let mut globals = default_globals();
    let pw = default_password();
    globals.username = None;
    let result = Config::build(&globals, &pw, default_sync(), Some(&toml));
    assert!(result.is_err());
    assert!(
        result.unwrap_err().to_string().contains("username"),
        "Error should mention username"
    );
}
#[test]
fn test_build_toml_password_rejected_nonempty() {
    let toml_str = r#"
        [auth]
        password = "secret"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let result = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    );
    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("`[auth].password`"),
        "Error should name the rejected field; got: {err}"
    );
    assert!(
        err.contains("kei password set"),
        "Error should point at the credential store; got: {err}"
    );
}
#[test]
fn test_build_toml_password_rejected_empty() {
    let toml_str = r#"
        [auth]
        password = ""
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let result = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    );
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("`[auth].password`"),
        "Error should name the rejected field even for empty values"
    );
}
#[test]
fn test_build_toml_password_rejected_even_with_cli_password() {
    // A CLI password does NOT rescue a TOML password; the TOML field is
    // rejected on its own.
    let toml_str = r#"
        [auth]
        password = "toml-pw"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let mut pw = default_password();
    pw.password = Some("cli-pw".to_string());
    let result = Config::build(&default_globals(), &pw, default_sync(), Some(&toml));
    assert!(result.is_err());
}
#[cfg(windows)]
#[test]
fn test_build_password_command_rejected_on_windows() {
    // `--password-command` requires `sh -c`, which isn't on a stock
    // Windows PATH. `Config::build` must reject at startup instead of
    // punting the failure to the first auth attempt.
    let mut pw = default_password();
    pw.password_command = Some("echo anything".to_string());
    let result = Config::build(&default_globals(), &pw, default_sync(), None);
    let err = result.unwrap_err().to_string();
    assert!(err.contains("not supported on Windows"), "{err}");
    assert!(err.contains("--password-file"), "{err}");
}
#[cfg(windows)]
#[test]
fn test_build_toml_password_command_rejected_on_windows() {
    let toml_str = r#"
        [auth]
        password_command = "echo anything"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let result = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    );
    let err = result.unwrap_err().to_string();
    assert!(err.contains("not supported on Windows"), "{err}");
}

#[test]
fn test_toml_auth_password_still_parses() {
    // The field stays on `TomlAuth` so `Config::build()` can detect and
    // reject it with a targeted migration message rather than a generic
    // "unknown field" error from serde's `deny_unknown_fields`.
    let toml_str = r#"
        [auth]
        password = "secret"
    "#;
    let config: TomlConfig = toml::from_str(toml_str).unwrap();
    assert_eq!(config.auth.unwrap().password.as_deref(), Some("secret"));
}

#[test]
fn test_resolve_auth_all_from_toml() {
    // `[auth].password` is rejected in `Config::build()`, so resolve_auth
    // itself never reads it from TOML. Username and domain still flow through.
    let toml_str = r#"
        [auth]
        username = "toml@example.com"
        domain = "cn"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let globals = GlobalArgs {
        config_source: Default::default(),
        username: None,
        domain: None,
        data_dir: None,
    };
    let pw = crate::cli::PasswordArgs::default();
    let (username, password, domain, cookie_dir) =
        resolve_auth(&globals, &pw, Some(&toml)).unwrap();
    assert_eq!(username, "toml@example.com");
    assert!(password.is_none());
    assert!(matches!(domain, Domain::Cn));
    assert!(cookie_dir.ends_with("kei/cookies"));
}
#[test]
fn test_resolve_auth_cli_overrides_all() {
    let toml_str = r#"
        [auth]
        username = "toml@example.com"
        domain = "cn"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let globals = GlobalArgs {
        config_source: Default::default(),
        username: Some("cli@example.com".to_string()),
        domain: Some(Domain::Com),
        data_dir: Some("/cli/data".to_string()),
    };
    let pw = crate::cli::PasswordArgs {
        password: Some("cli-pw".to_string()),
        ..crate::cli::PasswordArgs::default()
    };
    let (username, password, domain, cookie_dir) =
        resolve_auth(&globals, &pw, Some(&toml)).unwrap();
    assert_eq!(username, "cli@example.com");
    assert_eq!(password.as_deref(), Some("cli-pw"));
    assert!(matches!(domain, Domain::Com));
    assert_eq!(cookie_dir, PathBuf::from("/cli/data"));
}
#[test]
fn test_resolve_auth_ignores_toml_password_field() {
    // Belt-and-braces: even if a TOML config somehow reaches resolve_auth
    // without passing through Config::build (e.g. a future caller),
    // resolve_auth itself must not surface the plaintext password.
    let toml_str = r#"
        [auth]
        password = "toml-pw"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let globals = GlobalArgs {
        config_source: Default::default(),
        username: None,
        domain: None,
        data_dir: None,
    };
    let pw = crate::cli::PasswordArgs::default();
    let (_, password, _, _) = resolve_auth(&globals, &pw, Some(&toml)).unwrap();
    assert!(
        password.is_none(),
        "resolve_auth must not read plaintext password from TOML"
    );
}
#[test]
fn test_resolve_auth_defaults_when_both_absent() {
    let globals = GlobalArgs {
        config_source: Default::default(),
        username: None,
        domain: None,
        data_dir: None,
    };
    let pw = crate::cli::PasswordArgs::default();
    let (username, password, domain, cookie_dir) = resolve_auth(&globals, &pw, None).unwrap();
    assert!(username.is_empty());
    assert!(password.is_none());
    assert!(matches!(domain, Domain::Com));
    assert!(cookie_dir.ends_with("kei/cookies"));
}
