//! Account identity: exact configured account namespaces, with no alias,
//! case or punctuation inference, and [`AccountOwner`], the account a state
//! file must belong to.

pub(crate) mod error;

use sha2::{Digest, Sha256};

use error::StateError;

/// Stable privacy-preserving key for one configured login and provider realm.
#[must_use]
pub(crate) fn namespace(username: &str, realm: &str) -> String {
    format!(
        "account-v1-{}",
        fingerprint("configured-account-v1", &[realm, username])
    )
}

#[must_use]
pub(crate) fn provider_fingerprint(realm: &str, dsid: &str) -> String {
    fingerprint("authenticated-provider-v1", &[realm, dsid])
}

fn fingerprint(kind: &str, values: &[&str]) -> String {
    let mut hash = Sha256::new();
    hash.update(kind.as_bytes());
    for value in values {
        hash.update(value.len().to_string().as_bytes());
        hash.update(b":");
        hash.update(value.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

/// Configured scope plus an optional independently authenticated provider pin.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct AccountOwner {
    key: String,
    provider: Option<String>,
}

impl AccountOwner {
    #[must_use]
    pub(crate) fn configured(username: &str, realm: &str) -> Self {
        Self {
            key: crate::account::namespace(username, realm),
            provider: None,
        }
    }

    /// The configured account namespace.
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// The authenticated provider fingerprint, if this owner was authenticated.
    pub(crate) fn provider_key(&self) -> Option<&str> {
        self.provider.as_deref()
    }

    pub(crate) fn authenticated(
        username: &str,
        realm: &str,
        data: &crate::auth::AccountLoginResponse,
    ) -> Result<Self, StateError> {
        let dsid = data
            .ds_info
            .as_ref()
            .and_then(|info| info.dsid.as_deref())
            .filter(|value| !value.trim().is_empty())
            .ok_or(StateError::AccountIdentityUnavailable)?;
        Ok(Self {
            key: crate::account::namespace(username, realm),
            provider: Some(crate::account::provider_fingerprint(realm, dsid)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::namespace;

    #[test]
    fn exact_account_namespace_preserves_distinctions() {
        let key = namespace("first.last@example.invalid", "com");
        for (username, realm) in [
            ("firstlast@example.invalid", "com"),
            ("First.last@example.invalid", "com"),
            ("first.last@example.invalid", "cn"),
            ("é@example.invalid", "com"),
            ("é@example.invalid", "com"),
        ] {
            assert_ne!(key, namespace(username, realm));
        }
        assert_ne!(
            namespace("é@example.invalid", "com"),
            namespace("é@example.invalid", "com")
        );
        assert_eq!(key, namespace("first.last@example.invalid", "com"));
        let long_a = format!("{}first.last@example.invalid", "a".repeat(200));
        let long_b = format!("{}firstlast@example.invalid", "a".repeat(200));
        assert_eq!(
            crate::auth::session::sanitize_username(&long_a),
            crate::auth::session::sanitize_username(&long_b)
        );
        assert_ne!(namespace(&long_a, "com"), namespace(&long_b, "com"));
        assert_eq!(key.len(), 75);
        assert!(!key.contains("example"));
        assert_ne!(namespace("@.+-!", "com"), namespace("", "com"));
    }
}
