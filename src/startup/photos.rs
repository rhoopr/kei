//! Photos service setup and library selection for an authenticated session.

use crate::auth;
use crate::icloud;
use crate::retry;

/// iCloud web-client build identifiers sent with every CloudKit API request.
/// Apple embeds these in the JS bundle served by `icloud.com`. To find updated
/// values: open `icloud.com/photos` in a browser, inspect any CloudKit XHR, and
/// read `clientBuildNumber` / `clientMasteringNumber` from the query string.
const ICLOUD_CLIENT_BUILD_NUMBER: &str = "2522Project44";
const ICLOUD_CLIENT_MASTERING_NUMBER: &str = "2522B2";

/// Initialize the photos service with one 421 recovery attempt.
///
/// On 421 Misdirected Request, resets the HTTP/2 connection pool and retries
/// once. A second 421 surfaces `ICloudError::MisdirectedRequest` to the
/// caller, which [`crate::icloud::photos::session::is_session_error`] treats
/// as a session error (stale routing state is then the likely cause).
///
/// `mode` controls friendly-mode recovery narration if the retry succeeds.
/// The first 421 is logged at WARN by the HTTP layer; this function adds a
/// WARN only when the retry also fails.
pub(crate) async fn init_photos_service(
    mut auth_result: auth::AuthResult,
    api_retry_config: retry::RetryConfig,
    mode: crate::personality::Mode,
) -> anyhow::Result<(auth::SharedSession, icloud::photos::PhotosService)> {
    auth_result
        .session
        .bind_principal(&auth_result.data, None)?;
    if auth_result.data.i_cdp_enabled {
        anyhow::bail!(
            "Advanced Data Protection (ADP) is enabled on this account.\n\n\
             kei cannot read your photos while ADP is on. {}",
            icloud::error::TURN_OFF_ADP
        );
    }

    let ckdatabasews_url = auth_result
        .data
        .webservices
        .as_ref()
        .and_then(|ws| ws.ckdatabasews.as_ref())
        .map(|ep| ep.url.clone())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "iCloud did not offer iCloud Photos for this Apple ID. Check that iCloud Photos is turned on for it, then run kei again."
            )
        })?;

    // Persist the active ckdatabasews URL so validate_session can detect
    // partition changes during watch-mode revalidation.
    auth_result
        .session
        .session_data
        .insert("ckdatabasews_url".to_owned(), ckdatabasews_url.clone());

    let client_id = auth_result
        .session
        .client_id()
        .unwrap_or_default()
        .to_owned();
    let dsid = auth_result
        .data
        .ds_info
        .as_ref()
        .and_then(|ds| ds.dsid.clone());
    let params = build_photos_params(&client_id, dsid.as_deref());

    let shared_session: auth::SharedSession =
        std::sync::Arc::new(tokio::sync::RwLock::new(auth_result.session));
    let session_box: Box<dyn icloud::photos::PhotosSession> = Box::new(shared_session.clone());

    tracing::debug!("Initializing photos service...");
    match icloud::photos::PhotosService::new(
        ckdatabasews_url.clone(),
        session_box,
        params.clone(),
        api_retry_config,
    )
    .await
    {
        Ok(service) => return Ok((shared_session, service)),
        Err(e) if !matches!(e, icloud::error::ICloudError::MisdirectedRequest) => {
            return Err(e.into());
        }
        Err(_) => {}
    }

    // 421 Misdirected Request: Apple's CDN routed our HTTP/2 connection to
    // the wrong CloudKit partition. Per RFC 9110, the correct response is a
    // fresh connection — not re-auth. Try that once; if the second attempt
    // also 421s, the caller treats `MisdirectedRequest` as a session error
    // and signs in again. The HTTP layer already logged this 421 at WARN
    // with its reason, so this line stays at DEBUG.
    tracing::debug!(
        endpoint = %crate::redact::endpoint(&ckdatabasews_url),
        "CloudKit init returned 421 Misdirected Request; resetting HTTP pool and retrying once"
    );
    {
        let mut session = shared_session.write().await;
        session.reset_http_clients()?;
    }

    let session_box: Box<dyn icloud::photos::PhotosSession> = Box::new(shared_session.clone());
    let service = match icloud::photos::PhotosService::new(
        ckdatabasews_url.clone(),
        session_box,
        params,
        api_retry_config,
    )
    .await
    {
        Ok(s) => {
            crate::personality::narration::back_on_track_to_stderr(mode);
            s
        }
        Err(e) => {
            // The pool-reset retry also failed. Surface it before bubbling
            // so watch-mode operators can correlate reauth cycles with
            // sustained CloudKit partition issues.
            tracing::warn!(
                endpoint = %crate::redact::endpoint(&ckdatabasews_url),
                attempt = 2,
                error = %e,
                "Reconnected after HTTP 421, but iCloud Photos still did not open"
            );
            return Err(e.into());
        }
    };
    Ok((shared_session, service))
}

/// Build the query parameters `HashMap` for the iCloud Photos `CloudKit` API.
pub(crate) fn build_photos_params(
    client_id: &str,
    dsid: Option<&str>,
) -> std::collections::HashMap<String, serde_json::Value> {
    let mut params: std::collections::HashMap<String, serde_json::Value> =
        std::collections::HashMap::with_capacity(4);
    params.insert(
        "clientBuildNumber".into(),
        ICLOUD_CLIENT_BUILD_NUMBER.into(),
    );
    params.insert(
        "clientMasteringNumber".into(),
        ICLOUD_CLIENT_MASTERING_NUMBER.into(),
    );
    params.insert("clientId".into(), client_id.into());
    if let Some(dsid) = dsid {
        params.insert("dsid".into(), dsid.into());
    }
    params
}

/// Open the libraries a [`crate::selection::LibrarySelector`] selects, from
/// every library the account has. `source` is where the selector's values came
/// from, so errors name `[filters].libraries` or `--library`.
pub(crate) async fn resolve_libraries(
    selector: &crate::selection::LibrarySelector,
    source: crate::selection::SelectorSource,
    photos_service: &icloud::photos::PhotosService,
) -> anyhow::Result<Vec<icloud::photos::PhotoLibrary>> {
    // The default selection needs no list of the other libraries.
    if selector == &crate::selection::LibrarySelector::default() {
        return Ok(vec![photos_service.primary_library()]);
    }

    let all = photos_service.list_libraries().await?;
    let mut libraries = Vec::new();
    for listed in select_libraries(selector, source, &all)? {
        libraries.push(photos_service.open_library(listed).await?);
    }
    Ok(libraries)
}

/// Pick the libraries `selector` names from every library the account has.
/// Keeps the ones the `primary` / `shared_all` flags or the `named` set
/// include, drops any that match `excluded`, and bails when a positive
/// `named` entry resolves to nothing.
///
/// `named` and `excluded` entries match a zone by exact zone name (case
/// insensitive) or by the truncated 8-char form
/// (`paths::truncate_library_zone`) so the on-disk `{library}` segment can
/// be copied straight back into the selector.
fn select_libraries<'a>(
    selector: &crate::selection::LibrarySelector,
    source: crate::selection::SelectorSource,
    all: &'a [icloud::photos::ListedLibrary],
) -> anyhow::Result<Vec<&'a icloud::photos::ListedLibrary>> {
    use crate::download::paths::truncate_library_zone;
    use crate::selection::library_entry_matches_zone;

    // Track which selector entries actually matched so we can bail on a
    // positive miss (the spec's "Album 'Vacatiom' not found" rule, applied to
    // libraries). `named` only; `excluded` misses just warn.
    let mut named_hits: std::collections::HashSet<&str> =
        std::collections::HashSet::with_capacity(selector.named.len());
    let mut chosen = Vec::new();

    for lib in all {
        let zone = lib.name();
        let truncated = truncate_library_zone(zone);
        let by_sentinel = (selector.primary && zone == crate::icloud::photos::PRIMARY_ZONE_NAME)
            || (selector.shared_all && crate::icloud::photos::is_shared_zone(zone));
        if !by_sentinel
            && let Some(entry) = selector
                .named
                .iter()
                .find(|entry| library_entry_matches_zone(entry, zone, truncated))
        {
            named_hits.insert(entry.as_str());
        }
        if selector.selects_zone(zone) {
            chosen.push(lib);
        }
    }

    if let Some(missed) = selector
        .named
        .iter()
        .find(|n| !named_hits.contains(n.as_str()))
    {
        let known: Vec<&str> = all
            .iter()
            .map(icloud::photos::ListedLibrary::name)
            .collect();
        anyhow::bail!(
            "`{missed}` in {source} did not match any iCloud Photos library. Available libraries: {}. Run `kei list libraries` to list them.",
            known.join(", ")
        );
    }

    if chosen.is_empty() {
        anyhow::bail!(
            "{source} did not select any libraries for this account. Choose `primary`, `shared`, or a library name from `kei list libraries`, and do not exclude every library."
        );
    }

    tracing::debug!(count = chosen.len(), "Selected libraries");
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use super::{resolve_libraries, select_libraries};
    use crate::icloud::photos::ListedLibrary;
    use crate::icloud::photos::tests::{Libraries, zone};
    use crate::selection::{LibrarySelector, SelectorSource, parse_library_selector};

    fn selector(raw: &[&str], source: SelectorSource) -> LibrarySelector {
        let raw: Vec<String> = raw.iter().map(|s| (*s).to_string()).collect();
        parse_library_selector(&raw, source).unwrap()
    }

    fn select(raw: &[&str], source: SelectorSource, zones: &[&str]) -> anyhow::Result<Vec<String>> {
        let all: Vec<_> = zones
            .iter()
            .map(|name| ListedLibrary::named(name))
            .collect();
        let chosen = select_libraries(&selector(raw, source), source, &all)?;
        Ok(chosen.iter().map(|l| l.name().to_string()).collect())
    }

    /// The names of the libraries `raw` opens, in order.
    async fn resolve(raw: &[&str], session: &Libraries) -> anyhow::Result<Vec<String>> {
        let source = SelectorSource::Libraries;
        let service = session.service().await?;
        let libraries = resolve_libraries(&selector(raw, source), source, &service).await?;
        Ok(libraries
            .iter()
            .map(|library| library.zone_name().to_owned())
            .collect())
    }

    #[tokio::test]
    async fn the_default_selection_lists_no_other_library() {
        let session = Libraries::default();
        assert_eq!(
            resolve(&["primary"], &session).await.unwrap(),
            ["PrimarySync"]
        );
        assert_eq!(session.requests.lock().unwrap().len(), 1);
    }

    /// Whether iCloud lists a library with an error or the library does not
    /// open, a sync that does not select it goes on. One that selects a
    /// library listed with an error leaves it to the cycle, which reads it
    /// and reports it; one that does not open stops startup.
    #[tokio::test]
    async fn a_broken_library_counts_only_when_it_is_selected() {
        let mut failed = zone("SharedSync-FAILED");
        failed["serverErrorCode"] = "THROTTLED".into();
        let listed_with_error = Libraries {
            private: vec![zone("PrimarySync"), zone("SharedSync-GOOD"), failed],
            unreadable: "SharedSync-FAILED",
            ..Libraries::default()
        };
        let mut does_not_open = listed_with_error.clone();
        does_not_open.private[2] = zone("SharedSync-FAILED");
        for session in [&listed_with_error, &does_not_open] {
            for raw in [&["SharedSync-GOOD"][..], &["shared", "!SharedSync-FAILED"]] {
                assert_eq!(resolve(raw, session).await.unwrap(), ["SharedSync-GOOD"]);
            }
        }
        assert_eq!(
            resolve(&["all"], &listed_with_error).await.unwrap(),
            ["PrimarySync", "SharedSync-GOOD", "SharedSync-FAILED"]
        );
        let error = resolve(&["all"], &does_not_open).await.unwrap_err();
        assert!(error.to_string().contains("SharedSync-FAILED"), "{error}");
    }

    #[test]
    fn unmatched_zone_names_its_source() {
        let zones = ["PrimarySync"];
        let msg = select(&["SharedSync-MISSING"], SelectorSource::Libraries, &zones)
            .unwrap_err()
            .to_string();
        assert!(
            msg.starts_with(
                "`SharedSync-MISSING` in [filters].libraries did not match any iCloud Photos library."
            ),
            "{msg}"
        );
        let msg = select(&["SharedSync-MISSING"], SelectorSource::LibraryFlag, &zones)
            .unwrap_err()
            .to_string();
        assert!(
            msg.starts_with("`SharedSync-MISSING` in --library did not match"),
            "{msg}"
        );
    }

    #[test]
    fn empty_selection_names_its_source() {
        // `shared` on an account with no shared library selects nothing.
        let msg = select(&["shared"], SelectorSource::Libraries, &["PrimarySync"])
            .unwrap_err()
            .to_string();
        assert!(
            msg.starts_with("[filters].libraries did not select any libraries"),
            "{msg}"
        );
        let msg = select(&["shared"], SelectorSource::LibraryFlag, &["PrimarySync"])
            .unwrap_err()
            .to_string();
        assert!(
            msg.starts_with("--library did not select any libraries"),
            "{msg}"
        );
    }
}
