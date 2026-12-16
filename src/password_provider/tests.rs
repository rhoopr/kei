#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use std::sync::Arc;

use super::*;
use crate::password::ExposeSecret;

#[test]
fn make_password_provider_with_direct_source() {
    let source = password::PasswordSource::Direct(Arc::new(SecretString::from("mypass")));
    let provider = make_password_provider(source, InputMode::Interactive);
    let result = provider().unwrap();
    assert_eq!(result.expose_secret(), "mypass");
    // Can be called multiple times
    let result2 = provider().unwrap();
    assert_eq!(result2.expose_secret(), "mypass");
}

// `PasswordSource::Command::resolve()` shells out via `sh -c`, which
// is unix-only. Windows coverage lives in
// `password::tests::run_password_command_errors_on_non_unix`.
#[cfg(unix)]
#[test]
fn make_password_provider_with_command_source() {
    let source = password::PasswordSource::Command("echo cmd_test".to_string());
    let provider = make_password_provider(source, InputMode::Interactive);
    let result = provider().unwrap();
    assert_eq!(result.expose_secret(), "cmd_test");
}
