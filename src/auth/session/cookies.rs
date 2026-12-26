//! Cookies and session headers saved after each response.

use anyhow::{Context, Result};
use reqwest::Response;
use reqwest::cookie::CookieStore;

use super::files::{atomic_write, read_present};
use super::{HEADER_DATA, Session};

/// Derive the broad cookie domain from a hostname.
///
/// Apple sets auth cookies with `Domain=.icloud.com` (or `.apple.com`),
/// making them available to all subdomains. `reqwest::Jar::cookies()` strips
/// the `Domain` attribute when serializing, so on reload we need to restore
/// it. Without this, cookies scoped to `setup.icloud.com` won't be sent to
/// `ckdatabasews.icloud.com`, causing 401 errors after container restarts.
pub(super) fn broad_cookie_domain(host: Option<&str>) -> Option<&str> {
    let host = host?;
    if host.ends_with(".icloud.com.cn") || host == "icloud.com.cn" {
        Some("icloud.com.cn")
    } else if host.ends_with(".apple.com.cn") || host == "apple.com.cn" {
        Some("apple.com.cn")
    } else if host.ends_with(".icloud.com") || host == "icloud.com" {
        Some("icloud.com")
    } else if host.ends_with(".apple.com") || host == "apple.com" {
        Some("apple.com")
    } else {
        None
    }
}

/// Check if a Set-Cookie header string represents an expired cookie.
/// Parses the `cookie` crate's `Cookie::parse()` to extract `Expires`.
pub(super) fn is_cookie_expired(cookie_str: &str, now: &crate::dates::Timestamp) -> bool {
    if let Ok(parsed) = cookie::Cookie::parse(cookie_str)
        && let Some(expires) = parsed.expires_datetime()
    {
        // An expiry past the years kei can represent has not happened yet.
        return crate::dates::from_system_time(std::time::SystemTime::from(expires))
            .is_some_and(|expires| expires < *now);
    }
    false
}

/// A single persisted cookie entry (URL + Set-Cookie header value).
#[derive(Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub(super) struct CookieEntry {
    pub(super) url: String,
    pub(super) cookie: String,
}

impl Session {
    /// Extract Apple session headers from every response and persist to disk.
    ///
    /// Only writes session/cookie files when values actually changed, avoiding
    /// redundant I/O during high-frequency API calls (album pagination, etc.).
    pub(super) async fn extract_and_save(&mut self, response: &Response) -> Result<()> {
        let headers = response.headers();
        let mut session_changed = false;
        for &(header_name, session_key) in HEADER_DATA {
            if let Some(val) = headers.get(header_name)
                && let Ok(val_str) = val.to_str()
            {
                let existing = self.session_data.get(session_key);
                if existing.map(std::string::String::as_str) != Some(val_str) {
                    self.session_data
                        .insert(session_key.to_string(), val_str.to_string());
                    session_changed = true;
                }
            }
        }

        if self.state_guard.is_none() {
            return Ok(());
        }
        if session_changed {
            let session_path = self.session_path();
            let json = serde_json::to_string_pretty(&self.session_data)?;
            atomic_write(&session_path, json.as_bytes())
                .await
                .with_context(|| {
                    format!("Could not write session data to {}", session_path.display())
                })?;
            tracing::debug!("Saved session data to file");
        }

        // Persist ALL cookies the jar would send to known Apple domains.
        //
        // `icloudpd` calls `cookies.save(ignore_discard=True)` after
        // every request, dumping the entire jar. reqwest's Jar doesn't support
        // iteration, but we can query it for specific URLs via `cookies()`.
        //
        // This is critical for session reuse across process restarts: if
        // `accountLogin` involves HTTP redirects, cookies set by intermediate
        // redirect responses live in the jar but don't appear in the final
        // response's Set-Cookie headers. Without this, those cookies are lost
        // on the next run, causing validate_token to fail.
        self.persist_jar_cookies().await?;

        Ok(())
    }

    /// Persist all cookies from the in-memory jar for known Apple domains.
    ///
    /// reqwest's `Jar` doesn't support iteration, but `cookies(&url)` returns
    /// the `Cookie` header value it would send to a given URL. We query each
    /// Apple domain, split the semicolon-separated pairs, and save them so
    /// they can be restored on the next run via `add_cookie_str`.
    pub(super) async fn persist_jar_cookies(&self) -> Result<()> {
        // Derive the relevant Apple domain URLs from the home endpoint.
        let is_cn = self.home_endpoint.contains(".cn");
        let domains: &[&str] = if is_cn {
            &[
                "https://setup.icloud.com.cn/",
                "https://www.icloud.com.cn/",
                "https://idmsa.apple.com.cn/",
            ]
        } else {
            &[
                "https://setup.icloud.com/",
                "https://www.icloud.com/",
                "https://idmsa.apple.com/",
            ]
        };

        let mut entries: Vec<CookieEntry> = Vec::new();
        for &domain_url in domains {
            let Ok(url) = domain_url.parse::<url::Url>() else {
                continue;
            };
            let Some(cookies) = self.cookie_jar.cookies(&url) else {
                continue;
            };
            let Ok(cookie_str) = cookies.to_str() else {
                continue;
            };
            for pair in cookie_str.split("; ") {
                if !pair.is_empty() {
                    entries.push(CookieEntry {
                        url: domain_url.to_string(),
                        cookie: pair.to_string(),
                    });
                }
            }
        }

        if entries.is_empty() {
            return Ok(());
        }

        let cookiejar_path = self.cookiejar_path();

        // Check if the cookie file already has the same content to avoid
        // redundant disk writes during high-frequency API calls.
        if let Some(Ok(contents)) = read_present(&cookiejar_path, |_| true).await
            && let Ok(existing) = serde_json::from_str::<Vec<CookieEntry>>(&contents)
            && existing == entries
        {
            return Ok(());
        }

        atomic_write(
            &cookiejar_path,
            serde_json::to_string_pretty(&entries)?.as_bytes(),
        )
        .await
        .with_context(|| format!("Could not write cookies to {}", cookiejar_path.display()))?;

        Ok(())
    }
}
