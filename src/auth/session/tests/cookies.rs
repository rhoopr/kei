#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Saving and loading the cookie jar.

use super::*;

#[tokio::test]
async fn test_expired_cookies_pruned_on_load() {
    let (_td, dir) = test_dir("cookie_prune");
    let username = "user@test.com";
    let cookie_path = auth::cookiejar_file_path(&dir, username, "com");

    // Write a cookie file with one expired and one valid cookie
    let entries = vec![
        CookieEntry {
            url: "https://example.com".to_string(),
            cookie: "expired_cookie=val; Expires=Thu, 01 Jan 2020 00:00:00 GMT".to_string(),
        },
        CookieEntry {
            url: "https://example.com".to_string(),
            cookie: "valid_cookie=val; Expires=Thu, 01 Jan 2099 00:00:00 GMT".to_string(),
        },
    ];
    std::fs::write(
        &cookie_path,
        serde_json::to_string_pretty(&entries).unwrap(),
    )
    .unwrap();

    let session = Session::new(&dir, username, "https://example.com", None)
        .await
        .unwrap();

    let url: url::Url = "https://example.com/".parse().unwrap();
    let cookies = session.cookie_jar.cookies(&url).unwrap();
    assert_eq!(cookies.to_str().unwrap(), "valid_cookie=val");
}

#[tokio::test]
async fn corrupt_cookiejar_json_is_removed_on_load() {
    let (_td, dir) = test_dir("cookie_corrupt_json");
    let username = "user@test.com";
    let cookie_path = auth::cookiejar_file_path(&dir, username, "com");
    let cache_path = auth::validation_cache_file_path(&dir, username, "com");
    std::fs::write(&cookie_path, "not valid json {{{").unwrap();
    std::fs::write(&cache_path, r#"{"validated_at":1,"account_data":{}}"#).unwrap();

    let session = Session::new(&dir, username, "https://example.com", None)
        .await
        .unwrap();

    assert_eq!(session.cookiejar_path(), cookie_path);
    assert!(
        !session.cookiejar_path().exists(),
        "corrupt current-format cookie files should be removed so re-auth can rebuild them"
    );
    assert!(
        !cache_path.exists(),
        "corrupt cookie files should invalidate the validation cache"
    );
}

#[test]
fn test_is_cookie_expired_past() {
    let now = crate::dates::now();
    assert!(is_cookie_expired(
        "foo=bar; Expires=Thu, 01 Jan 2020 00:00:00 GMT",
        &now
    ));
}

#[test]
fn test_is_cookie_expired_future() {
    let now = crate::dates::now();
    assert!(!is_cookie_expired(
        "foo=bar; Expires=Thu, 01 Jan 2099 00:00:00 GMT",
        &now
    ));
}

#[tokio::test]
async fn test_persist_jar_cookies_saves_and_reloads() {
    let (_td, dir) = test_dir("persist_jar");
    let session = Session::new(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();

    // Simulate cookies being set in the jar (as reqwest would do from
    // Set-Cookie headers, including those from redirect responses).
    let setup_url: url::Url = "https://setup.icloud.com/".parse().unwrap();
    session
        .cookie_jar
        .add_cookie_str("X-APPLE-WEBAUTH-TOKEN=abc123", &setup_url);
    session
        .cookie_jar
        .add_cookie_str("X-APPLE-DS-WEB-SESSION-TOKEN=xyz", &setup_url);

    // Persist cookies from the jar
    session.persist_jar_cookies().await.unwrap();

    // Verify the cookie file was written
    let cookie_path = session.cookiejar_path();
    assert!(cookie_path.exists());
    let contents = std::fs::read_to_string(&cookie_path).unwrap();
    let entries: Vec<CookieEntry> = serde_json::from_str(&contents).unwrap();
    assert!(entries.len() >= 2);
    assert!(
        entries
            .iter()
            .any(|e| e.cookie.contains("X-APPLE-WEBAUTH-TOKEN"))
    );
    assert!(
        entries
            .iter()
            .any(|e| e.cookie.contains("X-APPLE-DS-WEB-SESSION-TOKEN"))
    );

    // Drop the session and create a new one — cookies should be loaded back
    drop(session);
    let session2 = Session::new(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();

    // The jar should now have the cookies we saved
    let cookies = session2.cookie_jar.cookies(&setup_url);
    assert!(cookies.is_some());
    let cookie_header = cookies.unwrap();
    let cookie_str = cookie_header.to_str().unwrap();
    assert!(
        cookie_str.contains("X-APPLE-WEBAUTH-TOKEN=abc123"),
        "Expected WEBAUTH cookie, got: {}",
        cookie_str
    );
    assert!(
        cookie_str.contains("X-APPLE-DS-WEB-SESSION-TOKEN=xyz"),
        "Expected DS-WEB cookie, got: {}",
        cookie_str
    );
}

#[tokio::test]
async fn test_persist_jar_cookies_no_redundant_writes() {
    let (_td, dir) = test_dir("persist_no_dup");
    let session = Session::new(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();

    let setup_url: url::Url = "https://setup.icloud.com/".parse().unwrap();
    session
        .cookie_jar
        .add_cookie_str("test_cookie=value1", &setup_url);

    // First persist
    session.persist_jar_cookies().await.unwrap();
    let mtime1 = std::fs::metadata(session.cookiejar_path())
        .unwrap()
        .modified()
        .unwrap();

    // Small delay to ensure filesystem mtime would change
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Second persist with same cookies — should skip the write
    session.persist_jar_cookies().await.unwrap();
    let mtime2 = std::fs::metadata(session.cookiejar_path())
        .unwrap()
        .modified()
        .unwrap();

    assert_eq!(mtime1, mtime2, "File should not have been rewritten");
}

#[tokio::test]
async fn present_cookiejar_counts_as_replayable_auth_for_preview() {
    let (_td, dir) = test_dir("present_cookiejar_preview");
    let files = persisted_auth_files(&dir, "user@test.com", "com");
    std::fs::write(
        &files[0],
        r#"[{"url":"https://setup.icloud.com/","cookie":"X-APPLE-WEBAUTH-TOKEN=abc"}]"#,
    )
    .unwrap();

    let preview = Session::new_read_only(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();
    assert!(preview.loaded_persisted_auth());
    let setup_url: url::Url = "https://setup.icloud.com/".parse().unwrap();
    let cookies = preview.cookie_jar.cookies(&setup_url).unwrap();
    assert!(
        cookies
            .to_str()
            .unwrap()
            .contains("X-APPLE-WEBAUTH-TOKEN=abc")
    );
}

#[tokio::test]
async fn persist_jar_cookies_replaces_malformed_cookiejar() {
    let (_td, dir) = test_dir("persist_malformed");
    let session = Session::new(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();
    std::fs::write(session.cookiejar_path(), "not valid json {{{").unwrap();

    let setup_url: url::Url = "https://setup.icloud.com/".parse().unwrap();
    session
        .cookie_jar
        .add_cookie_str("test_cookie=value1", &setup_url);
    session.persist_jar_cookies().await.unwrap();

    let contents = std::fs::read_to_string(session.cookiejar_path()).unwrap();
    let entries: Vec<CookieEntry> = serde_json::from_str(&contents).unwrap();
    assert!(entries.iter().any(|e| e.cookie == "test_cookie=value1"));
}

#[tokio::test]
async fn test_reset_http_clients_preserves_cookie_jar() {
    let server = crate::start_wiremock_or_skip!();
    let (_td, dir) = test_dir("reset_cookies");
    let mut session = Session::new(&dir, "user@test.com", &server.uri(), None)
        .await
        .unwrap();
    session
        .cookie_jar
        .add_cookie_str("signed_in=yes", &server.uri().parse().unwrap());

    session.reset_http_clients().unwrap();

    for client in [session.http_client(), session.download_client()] {
        client.get(server.uri()).send().await.unwrap();
    }
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert_eq!(request.headers["cookie"], "signed_in=yes");
    }
}

#[tokio::test]
async fn test_reset_http_clients_preserves_api_timeout() {
    let server = crate::start_wiremock_or_skip!();
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(200).set_delay(Duration::from_secs(4)))
        .mount(&server)
        .await;
    let (_td, dir) = test_dir("reset_timeout");
    let mut session = Session::new(&dir, "user@test.com", &server.uri(), Some(1))
        .await
        .unwrap();

    session.reset_http_clients().unwrap();

    let error = session
        .http_client()
        .get(server.uri())
        .send()
        .await
        .expect_err("the reset client must keep the 1 second timeout");
    assert!(error.is_timeout(), "{error:?}");
}

#[test]
fn broad_cookie_domain_icloud() {
    assert_eq!(
        broad_cookie_domain(Some("setup.icloud.com")),
        Some("icloud.com")
    );
    assert_eq!(
        broad_cookie_domain(Some("www.icloud.com")),
        Some("icloud.com")
    );
    assert_eq!(
        broad_cookie_domain(Some("p150-ckdatabasews.icloud.com")),
        Some("icloud.com")
    );
    assert_eq!(broad_cookie_domain(Some("icloud.com")), Some("icloud.com"));
}

#[test]
fn broad_cookie_domain_apple() {
    assert_eq!(
        broad_cookie_domain(Some("idmsa.apple.com")),
        Some("apple.com")
    );
    assert_eq!(broad_cookie_domain(Some("apple.com")), Some("apple.com"));
}

#[test]
fn broad_cookie_domain_cn() {
    assert_eq!(
        broad_cookie_domain(Some("setup.icloud.com.cn")),
        Some("icloud.com.cn")
    );
    assert_eq!(
        broad_cookie_domain(Some("idmsa.apple.com.cn")),
        Some("apple.com.cn")
    );
}

#[test]
fn broad_cookie_domain_unknown() {
    assert_eq!(broad_cookie_domain(Some("example.com")), None);
    assert_eq!(broad_cookie_domain(None), None);
}

#[tokio::test]
async fn cookies_reload_with_broad_domain_scope() {
    let (_td, dir) = test_dir("broad_domain");
    let session = Session::new(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();

    // Simulate cookies set by Apple's auth (scoped to setup.icloud.com)
    let setup_url: url::Url = "https://setup.icloud.com/".parse().unwrap();
    session.cookie_jar.add_cookie_str(
        "X-APPLE-WEBAUTH-TOKEN=test123; Domain=icloud.com",
        &setup_url,
    );

    // Persist and reload
    session.persist_jar_cookies().await.unwrap();
    drop(session);

    let session2 = Session::new(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();

    // After reload, cookies should be available for ckdatabasews.icloud.com too
    let ck_url: url::Url = "https://p150-ckdatabasews.icloud.com/".parse().unwrap();
    let cookies = session2.cookie_jar.cookies(&ck_url);
    assert!(
        cookies.is_some(),
        "Cookies should be available for ckdatabasews.icloud.com after reload"
    );
    let cookie_str = cookies.unwrap();
    assert!(
        cookie_str
            .to_str()
            .unwrap()
            .contains("X-APPLE-WEBAUTH-TOKEN=test123"),
        "Expected WEBAUTH cookie for ckdatabasews, got: {}",
        cookie_str.to_str().unwrap()
    );

    // Media comes from other domains, which never get the session.
    for media in [
        "https://cvws.icloud-content.com/",
        "https://cvws.apzones.com/",
    ] {
        assert_eq!(session2.cookie_jar.cookies(&media.parse().unwrap()), None);
    }
}
