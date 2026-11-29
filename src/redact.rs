//! Forms of iCloud URLs and identifiers that are safe to put in logs and
//! error messages.
//!
//! CloudKit and sign-in URLs carry the account's `dsid` and the client ID in
//! their query string, and download URLs carry per-file tokens in their path.
//! Photo record names identify photos in the user's library. None of them
//! belongs in a log line or an error a user may paste into a bug report.
//! Raw request and response bodies stay available only through
//! `KEI_REQUEST_DUMP_DIR` in debug builds.

use sha2::{Digest, Sha256};

/// Shown in place of a URL that does not parse.
const UNPARSABLE: &str = "<unparsable URL>";

/// An Apple API URL without its query string, fragment or user info:
/// `scheme://host[:port]/path`. Names the endpoint without the account ID.
pub(crate) fn endpoint(url: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(url) else {
        return UNPARSABLE.to_owned();
    };
    parsed.set_query(None);
    parsed.set_fragment(None);
    // Only fails for URLs that cannot carry user info, which have none.
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.to_string()
}

/// Only the scheme, host and port of `url`. For download URLs, whose path
/// is a token for one file.
pub(crate) fn host(url: &str) -> String {
    let Ok(parsed) = url::Url::parse(url) else {
        return UNPARSABLE.to_owned();
    };
    match parsed.host_str() {
        Some(host) => match parsed.port() {
            Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
            None => format!("{}://{host}", parsed.scheme()),
        },
        None => format!("{}:", parsed.scheme()),
    }
}

/// A short stable stand-in for an iCloud record name: the first 8 hex digits
/// of its SHA-256. Lines about the same photo can be matched across runs
/// without the name itself appearing.
pub(crate) fn alias(id: &str) -> String {
    let digest = Sha256::digest(id.as_bytes());
    data_encoding::HEXLOWER.encode(digest.get(..4).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANARY: &str = "CANARY-7f3a";

    #[test]
    fn endpoint_keeps_the_path_and_drops_query_fragment_and_user_info() {
        let url = format!(
            "https://user:{CANARY}@p42-ckdatabasews.icloud.com:443/database/1/com.apple.photos.cloud/production/private/changes/zone?clientId={CANARY}&dsid={CANARY}#{CANARY}"
        );
        let safe = endpoint(&url);
        assert_eq!(
            safe,
            "https://p42-ckdatabasews.icloud.com/database/1/com.apple.photos.cloud/production/private/changes/zone"
        );
        assert!(!safe.contains(CANARY));
    }

    #[test]
    fn host_drops_the_path() {
        let url =
            format!("https://cvws.icloud-content.com:8443/B/{CANARY}/IMG_0001.JPG?o={CANARY}");
        assert_eq!(host(&url), "https://cvws.icloud-content.com:8443");
        assert_eq!(
            host(&format!("https://cvws.icloud-content.com/B/{CANARY}")),
            "https://cvws.icloud-content.com"
        );
    }

    #[test]
    fn unparsable_urls_are_not_echoed() {
        for url in [format!("not a url {CANARY}"), format!("//{CANARY}/x")] {
            assert_eq!(endpoint(&url), UNPARSABLE);
            assert_eq!(host(&url), UNPARSABLE);
        }
    }

    #[test]
    fn alias_is_short_stable_and_hides_the_name() {
        let name = format!("AY{CANARY}x0");
        assert_eq!(alias(&name), alias(&name));
        assert_eq!(alias(&name).len(), 8);
        assert_ne!(alias(&name), alias("other"));
        assert!(!alias(&name).contains(CANARY));
    }
}
