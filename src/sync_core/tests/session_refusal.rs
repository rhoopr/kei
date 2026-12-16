//! iCloud refuses the session on a feed page. The runner signs in again
//! and repeats the cycle from the saved positions.

use super::*;
use crate::auth;

/// State-transition proof. Initial state: an empty download folder, no
/// sync state, a saved session. Mutation: iCloud refuses the first
/// `changes/zone` request with HTTP 401. Production cycle: `runner::run`,
/// as `kei sync` enters it. Outcome: kei signs in again through the
/// saved session without a password, lists the library and saves every
/// photo in the same run. Steady state: a second run signs in nowhere,
/// reads the feed from the saved position and downloads nothing.
#[tokio::test]
async fn a_refused_feed_page_signs_in_again_and_repeats_the_cycle() {
    use wiremock::matchers::method;

    let h = Harness::new().await;
    library_with_album(&h).await;
    h.world.0.lock().unwrap().refuse_feed = 1;
    std::fs::create_dir_all(h.photos()).unwrap();

    let apple = MockServer::start().await;
    let username = "refused-feed@example.invalid";
    let account_data: crate::auth::AccountLoginResponse = serde_json::from_value(json!({
        "dsInfo": {"dsid": "synthetic-principal"},
        "webservices": {"ckdatabasews": {"url": apple.uri()}},
        "hsaChallengeRequired": false,
        "hsaTrustedBrowser": true,
        "hasError": false,
        "serviceErrors": [],
        "iCDPEnabled": false,
    }))
    .unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(
        auth::session_file_path(data.path(), username, "com"),
        serde_json::to_vec(&json!({
            "session_token": "synthetic-session-token",
            "trust_token": "synthetic-trust-token",
            "client_id": "synthetic-client",
        }))
        .unwrap(),
    )
    .unwrap();
    Mock::given(method("POST"))
        .and(url_path("/setup/ws/1/validate"))
        .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
        .mount(&apple)
        .await;
    Mock::given(method("POST"))
        .and(url_path("/setup/ws/1/accountLogin"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&account_data))
        .mount(&apple)
        .await;

    let owner = AccountOwner::authenticated(username, "com", &account_data).unwrap();
    let mut session =
        auth::session::Session::new(data.path(), username, "https://www.icloud.com", None)
            .await
            .unwrap();
    session.bind_principal(&account_data, None).unwrap();
    let session: auth::SharedSession = Arc::new(tokio::sync::RwLock::new(session));

    let globals = crate::config::GlobalArgs {
        config_source: Default::default(),
        username: Some(username.to_owned()),
        domain: None,
        data_dir: Some(data.path().to_string_lossy().into_owned()),
    };
    let mut config = crate::config::Config::build(
        &globals,
        &crate::cli::PasswordArgs::default(),
        crate::cli::SyncArgs::default(),
        None,
    )
    .unwrap();
    config.download.directory = h.photos();
    config.auth.cookie_directory = data.path().to_path_buf();
    config.runtime.dry_run = false;
    let password: crate::password::PasswordProvider =
        Arc::new(|| panic!("signing in again through the saved session reads no password"));
    let notifier = crate::notifications::Notifier::new(None);
    let shutdown = CancellationToken::new();
    let apple_uri = apple.uri();
    let run = || {
        crate::auth::endpoints::with_test_endpoint(
            &apple_uri,
            runner::run(runner::Run {
                config: &config,
                libraries: h.libraries(),
                session: session.clone(),
                owner: &owner,
                retry: RetryConfig {
                    max_retries: 0,
                    base_delay_secs: 0,
                    max_delay_secs: 0,
                },
                shutdown: &shutdown,
                notifier: &notifier,
                metrics: None,
                password: &password,
                input_mode: crate::InputMode::NoInput,
                systemd: crate::systemd::SystemdNotifier::new(false),
                service_mode: false,
            }),
        )
    };
    let sign_ins = || async {
        apple
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|request| request.url.path().to_owned())
            .collect::<Vec<_>>()
    };

    Box::pin(run()).await.expect("the repeated cycle finishes");

    assert_eq!(h.world.0.lock().unwrap().refuse_feed, 0);
    assert_eq!(
        sign_ins().await,
        ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"],
        "kei signs in again through the saved session"
    );
    // The repeated cycle listed the library from the start: the refused
    // request saved no position.
    assert_eq!(h.take_positions()[0], None);
    let saved = sorted_files(&h.photos());
    assert_eq!(saved.len(), 2, "{saved:?}");
    let location = access::Location::resolve(data.path(), username, "com")
        .await
        .unwrap();
    let state = State::open(&location.current).await.unwrap();
    let position = state.position("PrimarySync").await.unwrap();
    assert!(position.is_some());
    state.close().await.unwrap();
    let media = media_requests(&h).await;
    h.take_lookups();

    Box::pin(run()).await.expect("the unchanged run finishes");

    assert_eq!(sign_ins().await.len(), 2, "no new sign-in");
    assert_eq!(h.take_positions(), [position]);
    assert!(h.take_lookups().is_empty());
    assert_eq!(media_requests(&h).await, media);
    assert_eq!(sorted_files(&h.photos()), saved);
}
