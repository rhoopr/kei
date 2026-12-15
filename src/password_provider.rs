//! Password providers built from the configured password sources.

use std::path::Path;

use super::InputMode;
use crate::password::SecretString;
use crate::{config, credential, password};

/// Build a password provider closure from a [`password::PasswordSource`].
///
/// The source is evaluated lazily on each call — for `Command` and `File`
/// sources, this re-executes/re-reads each time, supporting password rotation
/// and keeping no password in memory between auth cycles.
///
/// The closure is wrapped in `Arc<dyn Fn + Send + Sync>` so the async auth
/// path can dispatch invocations through `spawn_blocking` (see
/// [`password::invoke_password_provider`]) instead of calling the
/// blocking `resolve()` directly on a tokio worker.
pub(super) fn make_password_provider(
    source: password::PasswordSource,
    input_mode: InputMode,
) -> password::PasswordProvider {
    std::sync::Arc::new(move || match source.resolve_in_mode(input_mode) {
        Ok(pw) => pw,
        Err(e) => {
            tracing::error!(error = %e, "Could not get the iCloud password");
            None
        }
    })
}

/// Build a password provider from a direct password and the sources chosen by
/// [`config::resolve_password_sources`].
///
/// Shared by `run_login`, `run_list`, `run_import_existing` and
/// `run_migrate_state`.
pub(super) fn make_provider_from_auth(
    password: Option<String>,
    sources: &config::PasswordSources,
    username: &str,
    cookie_directory: &Path,
    realm: &str,
    input_mode: InputMode,
) -> password::PasswordProvider {
    let source = password::build_password_source(
        password.map(SecretString::from).as_ref(),
        sources.command.as_deref(),
        sources.file.as_deref(),
        credential::CredentialStore::new(username, cookie_directory, realm),
    );
    make_password_provider(source, input_mode)
}

#[cfg(test)]
mod tests;
