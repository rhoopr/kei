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

/// A description of an Apple sign-in response body that leaves the body out:
/// its size and any numeric Apple error codes it carries.
///
/// Sign-in responses can hold a `trustTokens` value, which lets a device skip
/// two-factor sign-in, as well as session tokens and account details, so the
/// text itself must never reach an error message or a log line (#1262).
pub(crate) fn response_body(body: &str) -> String {
    if body.trim().is_empty() {
        return "Apple's response was empty.".to_owned();
    }
    let len = body.len();
    let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
        return format!("Apple's response ({len} bytes, not JSON) is not shown.");
    };
    let codes = apple_error_codes(&json);
    if codes.is_empty() {
        return format!("Apple's response ({len} bytes) is not shown.");
    }
    let label = if codes.len() == 1 {
        "error code"
    } else {
        "error codes"
    };
    format!(
        "Apple's response ({len} bytes, {label} {}) is not shown.",
        codes.join(", ")
    )
}

/// Numeric error codes from an Apple sign-in response: each
/// `serviceErrors[].code` and a top-level `error`. Only values that are a
/// number, or a string of an optional minus sign and up to 8 digits, are
/// kept, so no free text is copied.
fn apple_error_codes(json: &serde_json::Value) -> Vec<String> {
    fn numeric(value: &serde_json::Value) -> Option<String> {
        match value {
            serde_json::Value::Number(n) => Some(n.to_string()),
            serde_json::Value::String(s) => {
                let digits = s.strip_prefix('-').unwrap_or(s);
                (!digits.is_empty()
                    && digits.len() <= 8
                    && digits.bytes().all(|b| b.is_ascii_digit()))
                .then(|| s.clone())
            }
            _ => None,
        }
    }
    let mut codes: Vec<String> = json
        .get("serviceErrors")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|err| err.get("code").and_then(numeric))
        .collect();
    if let Some(code) = json.get("error").and_then(numeric) {
        codes.push(code);
    }
    codes.dedup();
    codes
}

/// Shown in place of a value [`Scrubber`] removes.
const REDACTED: &str = "<redacted>";

/// Removes the Apple ID and password settings from the text `kei doctor`
/// prints, such as a data folder named after the Apple ID.
#[derive(Debug, Default)]
pub(crate) struct Scrubber {
    known: Vec<String>,
}

impl Scrubber {
    /// Remove `value` wherever it appears. Values shorter than 3 bytes are
    /// ignored: removing them would mangle ordinary words.
    pub(crate) fn add(&mut self, value: &str) {
        if value.len() >= 3 && !self.known.iter().any(|known| known == value) {
            self.known.push(value.to_owned());
            // A password file path can hold the Apple ID, so the longer
            // value goes first.
            self.known
                .sort_by_key(|known| std::cmp::Reverse(known.len()));
        }
    }

    /// `input` without the known values or anything like an email address,
    /// which covers an Apple ID in a config that did not load.
    pub(crate) fn scrub(&self, input: &str) -> String {
        let mut text = input.to_owned();
        for known in &self.known {
            text = text.replace(known.as_str(), REDACTED);
        }
        text.split_inclusive(char::is_whitespace)
            .map(|piece| {
                let word = piece.trim_end_matches(char::is_whitespace);
                let trimmed =
                    word.trim_matches(|c: char| c.is_ascii_punctuation() && c != '@' && c != '.');
                if trimmed.contains('@') && trimmed.contains('.') {
                    piece.replace(word, REDACTED)
                } else {
                    piece.to_owned()
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANARY: &str = "CANARY-7f3a";

    #[test]
    fn response_body_leaves_out_tokens_and_free_text() {
        let body = format!(
            r#"{{"success":false,"trustTokens":["{CANARY}"],"requestInfo":[{{"region":"{CANARY}"}}],"error":"Missing cookie {CANARY}","serviceErrors":[{{"code":"-20283","message":"{CANARY}"}},{{"code":"{CANARY}"}}]}}"#
        );
        let shown = response_body(&body);
        assert!(!shown.contains(CANARY), "{shown}");
        assert_eq!(
            shown,
            format!(
                "Apple's response ({} bytes, error code -20283) is not shown.",
                body.len()
            )
        );
    }

    #[test]
    fn response_body_names_numeric_codes_and_size_only() {
        let body = format!(r#"{{"success":false,"trustTokens":["{CANARY}"],"error":1}}"#);
        assert_eq!(
            response_body(&body),
            format!(
                "Apple's response ({} bytes, error code 1) is not shown.",
                body.len()
            )
        );
        let body = format!(r#"{{"dsInfo":{{"dsid":"{CANARY}"}}}}"#);
        assert_eq!(
            response_body(&body),
            format!("Apple's response ({} bytes) is not shown.", body.len())
        );
        let body = format!("<html>{CANARY}</html>");
        assert_eq!(
            response_body(&body),
            format!(
                "Apple's response ({} bytes, not JSON) is not shown.",
                body.len()
            )
        );
        assert_eq!(response_body("  "), "Apple's response was empty.");
        let body = r#"{"serviceErrors":[{"code":"-20101"},{"code":-20209}]}"#;
        assert!(response_body(body).contains("error codes -20101, -20209"));
    }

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

    #[test]
    fn scrubber_removes_known_values_and_email_addresses() {
        let mut scrubber = Scrubber::default();
        scrubber.add("someone");
        scrubber.add("/run/secrets/someone-password");
        assert_eq!(
            scrubber.scrub("read /run/secrets/someone-password for someone\nor <me@example.com>"),
            "read <redacted> for <redacted>\nor <redacted>"
        );
    }

    #[test]
    fn scrubber_keeps_ordinary_text() {
        for text in [
            "download folder is writable: /photos\nstate DB opened: 3 saved, 0 owed",
            "live iCloud session validation failed: iCloud is busy (HTTP 503)",
        ] {
            assert_eq!(Scrubber::default().scrub(text), text);
        }
    }
}
