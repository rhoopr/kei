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
             kei cannot read your photos while ADP is on. Change both settings on your iPhone or iPad, then run kei again:\n  \
             1. Turn off ADP: Settings > [your name] > iCloud > Advanced Data Protection\n  \
             2. Allow web access: Settings > [your name] > iCloud > iCloud.com > Allow Data Access \
             (before iOS 26.4: Access iCloud Data on the Web)\n\
             For the steps on a Mac, see https://github.com/rhoopr/kei/blob/main/docs/sign-in.md#turn-off-adp-and-turn-on-web-access"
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

/// Resolve a [`crate::selection::LibrarySelector`] into the concrete set of
/// `PhotoLibrary` instances the sync loop iterates over. Walks every zone the
/// account exposes (primary + private + shared) and hands them to
/// [`select_libraries`]. `source` is where the selector's values came from,
/// so errors name `[filters].libraries` or `--library`.
pub(crate) async fn resolve_libraries(
    selector: &crate::selection::LibrarySelector,
    source: crate::selection::SelectorSource,
    photos_service: &mut icloud::photos::PhotosService,
) -> anyhow::Result<Vec<icloud::photos::PhotoLibrary>> {
    // Default selection qualifies primary ownership through cached private
    // discovery. It does not need the shared database listing.
    if selector == &crate::selection::LibrarySelector::default() {
        let lib = photos_service
            .get_library(crate::icloud::photos::PRIMARY_ZONE_NAME)
            .await?;
        return Ok(vec![lib.clone()]);
    }

    let all = photos_service.all_libraries().await?;
    select_libraries(selector, source, &all)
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
fn select_libraries(
    selector: &crate::selection::LibrarySelector,
    source: crate::selection::SelectorSource,
    all: &[icloud::photos::PhotoLibrary],
) -> anyhow::Result<Vec<icloud::photos::PhotoLibrary>> {
    use crate::download::paths::truncate_library_zone;
    use crate::selection::library_entry_matches_zone;

    // Track which selector entries actually matched so we can bail on a
    // positive miss (the spec's "Album 'Vacatiom' not found" rule, applied to
    // libraries). `named` only; `excluded` misses just warn.
    let mut named_hits: std::collections::HashSet<&str> =
        std::collections::HashSet::with_capacity(selector.named.len());
    let mut chosen: Vec<icloud::photos::PhotoLibrary> = Vec::new();

    for lib in all {
        let zone = lib.zone_name();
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
        if !selector.selects_zone(zone) {
            continue;
        }

        // `all_libraries()` returns disjoint sets (primary, private minus
        // PrimarySync, shared) so no cross-source dedup is needed here.
        chosen.push(lib.clone());
    }

    if let Some(missed) = selector
        .named
        .iter()
        .find(|n| !named_hits.contains(n.as_str()))
    {
        let known: Vec<&str> = all
            .iter()
            .map(icloud::photos::PhotoLibrary::zone_name)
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

    // Path collision guard. `truncate_library_zone` keeps the first 8 hex
    // chars of `SharedSync-<UUID>`; CloudKit UUIDs are not guaranteed
    // unique on that prefix, so two distinct shared zones can render to
    // the same `{library}` path segment. If both land in the chosen set,
    // multi-library sync silently overwrites one zone's bytes with the
    // other's (state DB stays per-zone distinct under the v8 PK so the
    // corruption is invisible). Bail with both full zone names and the
    // truncated form. A selector entry matches only a full zone name or the
    // truncated form, so the way out is the full zone name.
    let mut by_truncated: std::collections::HashMap<&str, Vec<&str>> =
        std::collections::HashMap::with_capacity(chosen.len());
    for lib in &chosen {
        let zone = lib.zone_name();
        by_truncated
            .entry(truncate_library_zone(zone))
            .or_default()
            .push(zone);
    }
    if let Some((truncated, zones)) = by_truncated.iter().find(|(_, zones)| zones.len() > 1) {
        let mut sorted = zones.clone();
        sorted.sort_unstable();
        anyhow::bail!(
            "The selected libraries {full} would share the folder name `{truncated}`. Select only one of them in {source}, by the full name `kei list libraries` shows.",
            full = sorted.join(", "),
        );
    }

    match chosen.as_slice() {
        [only] if only.zone_name() != crate::icloud::photos::PRIMARY_ZONE_NAME => {
            tracing::debug!(library = %only.zone_name(), "Using non-default library");
        }
        [_] => {} // primary-only logged in the fast path above
        many => tracing::debug!(count = many.len(), "Using multiple libraries"),
    }

    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use super::select_libraries;
    use crate::icloud::photos::PhotoLibrary;
    use crate::selection::{SelectorSource, parse_library_selector};
    use crate::test_helpers::MockPhotosSession;

    const SHARED_A: &str = "SharedSync-AAAA1111-0000-0000-0000-000000000001";
    const SHARED_B: &str = "SharedSync-AAAA1111-0000-0000-0000-000000000002";

    fn libraries(zones: &[&str]) -> Vec<PhotoLibrary> {
        zones
            .iter()
            .map(|zone| PhotoLibrary::new_stub_with_zone(Box::new(MockPhotosSession::new()), zone))
            .collect()
    }

    fn select(raw: &[&str], source: SelectorSource, zones: &[&str]) -> anyhow::Result<Vec<String>> {
        let raw: Vec<String> = raw.iter().map(|s| (*s).to_string()).collect();
        let selector = parse_library_selector(&raw, source)?;
        let chosen = select_libraries(&selector, source, &libraries(zones))?;
        Ok(chosen.iter().map(|l| l.zone_name().to_string()).collect())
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

    /// Two shared zones with the same 8-character prefix collide on the
    /// `{library}` folder. The error points at the full zone name, and the
    /// full zone name does select only that library.
    #[test]
    fn folder_name_collision_points_at_the_full_zone_name() {
        let zones = ["PrimarySync", SHARED_A, SHARED_B];
        let msg = select(&["shared"], SelectorSource::Libraries, &zones)
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("Select only one of them in [filters].libraries, by the full name"),
            "{msg}"
        );
        assert!(!msg.contains("prefix"), "{msg}");

        // The truncated form matches both zones, so it still collides.
        assert!(select(&["SharedSync-AAAA1111"], SelectorSource::Libraries, &zones).is_err());
        // A longer prefix is not a zone name, so it matches nothing.
        let msg = select(
            &["SharedSync-AAAA1111-0000"],
            SelectorSource::Libraries,
            &zones,
        )
        .unwrap_err()
        .to_string();
        assert!(
            msg.contains("did not match any iCloud Photos library"),
            "{msg}"
        );
        // The full zone name selects exactly one library.
        assert_eq!(
            select(&[SHARED_A], SelectorSource::Libraries, &zones).unwrap(),
            vec![SHARED_A.to_string()]
        );
    }
}
