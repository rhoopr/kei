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

/// Line keys whose whole value [`Scrubber`] removes.
const SENSITIVE_LINE_KEYS: [&str; 12] = [
    "apple_id", "bearer", "cookie", "password", "private", "record", "session", "token", "trust",
    "url", "username", "webhook",
];

/// Inline `key=value` and `key:value` markers whose value [`Scrubber`]
/// removes. Each also matches longer keys that end in it, such as
/// `session_token=`.
const SENSITIVE_MARKERS: [&str; 5] = ["password", "session", "cookie", "bearer", "token"];

/// Removes secrets from text kei did not build itself, such as a config
/// parse error that quotes the user's config file. Text kei builds should
/// use the forms above instead, which never carry the secret in the first
/// place.
///
/// [`Scrubber::scrub`] removes the known values given to [`Scrubber::add`]
/// (the Apple ID, password and the like), the value after an inline
/// `password=` or `token:` style marker, the word after `Bearer`, and
/// anything that looks like an email address. [`Scrubber::scrub_config`]
/// also removes everything after the first `=` or `:` of a line that
/// mentions a sensitive key, for text quoting a config file.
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
        }
    }

    pub(crate) fn scrub(&self, input: &str) -> String {
        scrub_words(&scrub_after_markers(&self.scrub_known(input)))
    }

    /// [`Scrubber::scrub`] for text that may quote the config file, such as
    /// a parse error. Not for other messages: a line like `session check
    /// failed: HTTP 503` would lose its status.
    pub(crate) fn scrub_config(&self, input: &str) -> String {
        scrub_words(&scrub_after_markers(&scrub_sensitive_lines(
            &self.scrub_known(input),
        )))
    }

    /// Every match is found in `input` itself, so a value that overlaps
    /// another, or that also appears in `<redacted>`, is still removed whole.
    fn scrub_known(&self, input: &str) -> String {
        let mut hidden = vec![false; input.len()];
        for known in &self.known {
            for (at, _) in input.match_indices(known.as_str()) {
                hidden
                    .iter_mut()
                    .skip(at)
                    .take(known.len())
                    .for_each(|byte| *byte = true);
            }
        }
        let mut out = String::with_capacity(input.len());
        let mut in_run = false;
        for (at, c) in input.char_indices() {
            if hidden.get(at).copied().unwrap_or_default() {
                if !in_run {
                    out.push_str(REDACTED);
                }
                in_run = true;
            } else {
                out.push(c);
                in_run = false;
            }
        }
        out
    }
}

/// Keep only the key of a line whose key looks sensitive:
/// `password = "x"` becomes `password = <redacted>`.
fn scrub_sensitive_lines(input: &str) -> String {
    input
        .lines()
        .map(|line| {
            let lower = line.to_ascii_lowercase();
            if !SENSITIVE_LINE_KEYS.iter().any(|key| lower.contains(key)) {
                return line.to_owned();
            }
            match line
                .find('=')
                .or_else(|| line.find(':'))
                .and_then(|separator| line.get(..=separator))
            {
                Some(key) => format!("{key} {REDACTED}"),
                None => line.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Remove the value after every sensitive inline marker, up to whitespace,
/// a comma, a closing brace or a quote.
fn scrub_after_markers(input: &str) -> String {
    // ASCII lower-casing keeps every byte offset, so offsets found in
    // `lower` slice `input` on the same character boundaries.
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some((key_start, key_len)) = SENSITIVE_MARKERS
        .iter()
        .filter_map(|key| {
            let offset = lower.get(search..)?.find(key)?;
            Some((search + offset, key.len()))
        })
        .min()
    {
        search = key_start + key_len;
        let Some(value_start) = value_after_marker(lower.as_bytes(), key_start, key_len) else {
            continue;
        };
        let value_end = input
            .get(value_start..)
            .and_then(|rest| rest.find(|c: char| c.is_whitespace() || matches!(c, ',' | '}' | '"')))
            .map_or(input.len(), |offset| value_start + offset);
        if value_end > value_start {
            out.push_str(input.get(copied..value_start).unwrap_or_default());
            out.push_str(REDACTED);
            copied = value_end;
            search = value_end;
        }
    }
    out.push_str(input.get(copied..).unwrap_or_default());
    out
}

/// Where the value after a marker key starts, or `None` when the key is not
/// followed by `=` or `:`. A closing quote may sit before the separator and
/// an opening quote after it, as in JSON. Spaces after the separator are
/// skipped only when the key is part of a longer name or starts a line, as
/// in `X-Apple-Session-Token: abc`. After a key in a sentence, such as
/// `the saved session: expired`, they end the value, so the reason stays.
fn value_after_marker(lower: &[u8], key_start: usize, key_len: usize) -> Option<usize> {
    let mut at = key_start + key_len;
    if lower.get(at) == Some(&b'"') {
        at += 1;
    }
    if !matches!(lower.get(at), Some(b'=' | b':')) {
        return None;
    }
    at += 1;
    let joined = key_start
        .checked_sub(1)
        .and_then(|before| lower.get(before))
        .is_none_or(|&before| before == b'\n' || !before.is_ascii_whitespace());
    if joined {
        while lower.get(at) == Some(&b' ') {
            at += 1;
        }
    }
    if lower.get(at) == Some(&b'"') {
        at += 1;
    }
    Some(at)
}

/// Remove the word after `Bearer` and any word that looks like an email
/// address.
fn scrub_words(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut after_bearer = false;
    for piece in input.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end_matches(char::is_whitespace);
        let space = piece.get(word.len()..).unwrap_or_default();
        if !word.is_empty() {
            let trimmed =
                word.trim_matches(|c: char| c.is_ascii_punctuation() && c != '@' && c != '.');
            let email = trimmed.contains('@') && trimmed.contains('.');
            out.push_str(if after_bearer || email {
                REDACTED
            } else {
                word
            });
            after_bearer = !after_bearer && word.eq_ignore_ascii_case("bearer");
        }
        out.push_str(space);
    }
    out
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
    fn scrubber_removes_known_values_and_inline_tokens() {
        let mut scrubber = Scrubber::default();
        scrubber.add("user@example.com");
        scrubber.add("secret-password");
        let text = "user@example.com password=secret-password session_token=abc123 cookie:jar-value\nAuthorization: Bearer header-token";
        let scrubbed = scrubber.scrub(text);

        for secret in [
            "user@example.com",
            "secret-password",
            "abc123",
            "jar-value",
            "header-token",
        ] {
            assert!(!scrubbed.contains(secret), "{secret}: {scrubbed}");
        }
        assert!(scrubbed.contains('\n'));
    }

    #[test]
    fn scrubber_removes_config_snippet_values() {
        let text = "TOML parse error\n4 | username = \"user@example.com\"\n5 | password = \"secret\"\n6 | webhook_url = \"https://hooks.example/token\"";
        let scrubbed = Scrubber::default().scrub_config(text);

        assert!(!scrubbed.contains("user@example.com"));
        assert!(!scrubbed.contains("secret"));
        assert!(!scrubbed.contains("hooks.example"));
        assert_eq!(scrubbed.matches(REDACTED).count(), 3, "{scrubbed}");
    }

    /// Every marker is removed, not only the first of each kind.
    #[test]
    fn scrubber_removes_every_repeated_marker() {
        let text = format!("retry token={CANARY}-1 then token={CANARY}-2, password:{CANARY}-3");
        let scrubbed = Scrubber::default().scrub(&text);
        assert!(!scrubbed.contains(CANARY), "{scrubbed}");
        assert_eq!(
            scrubbed,
            "retry token=<redacted> then token=<redacted>, password:<redacted>"
        );
    }

    #[test]
    fn scrubber_keeps_ordinary_text() {
        let text = "download folder is writable: /photos\nstate DB opened: 3 saved, 0 owed";
        assert_eq!(Scrubber::default().scrub(text), text);
        assert_eq!(Scrubber::default().scrub_config(text), text);
    }

    /// Only config text loses the rest of a line that names a sensitive key.
    #[test]
    fn scrubber_keeps_status_codes_in_messages() {
        for text in [
            "iCloud no longer accepts the saved session: HTTP 401",
            "the saved session: expired",
        ] {
            assert_eq!(Scrubber::default().scrub(text), text);
        }
        let text = "live iCloud session validation failed: iCloud is busy (HTTP 503)";
        assert_eq!(Scrubber::default().scrub(text), text);
        assert_eq!(
            Scrubber::default().scrub_config(text),
            "live iCloud session validation failed: <redacted>"
        );
    }

    /// Header and JSON forms, with a space or quotes around the separator.
    #[test]
    fn scrubber_removes_header_and_json_values() {
        let text = format!(
            "X-Apple-Session-Token: {CANARY}-1 body {{\"password\":\"{CANARY}-2\", \"trust_token\": \"{CANARY}-3\"}}\npassword: {CANARY}-4"
        );
        let scrubbed = Scrubber::default().scrub(&text);
        assert!(!scrubbed.contains(CANARY), "{scrubbed}");
        assert_eq!(
            scrubbed,
            "X-Apple-Session-Token: <redacted> body {\"password\":\"<redacted>\", \"trust_token\": \"<redacted>\"}\npassword: <redacted>"
        );
    }

    /// A short known value that also appears in `<redacted>` does not break
    /// an earlier replacement.
    #[test]
    fn scrubber_matches_known_values_in_the_original_text() {
        let mut scrubber = Scrubber::default();
        scrubber.add("someone@example.com");
        scrubber.add("act");
        assert_eq!(
            scrubber.scrub("someone@example.com: exact"),
            "<redacted>: ex<redacted>"
        );
        let mut scrubber = Scrubber::default();
        scrubber.add("abcd");
        scrubber.add("cdef");
        assert_eq!(scrubber.scrub("xabcdefx"), "x<redacted>x");
    }

    #[test]
    fn scrubber_removes_a_known_value_inside_another_whole() {
        let mut scrubber = Scrubber::default();
        scrubber.add("abc");
        scrubber.add("xabcx");
        assert_eq!(scrubber.scrub("see xabcx"), "see <redacted>");
    }
}
