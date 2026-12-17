//! `kei reset state` while a watch-mode sync runs. The reset takes the
//! account lock, so it waits for the sync to let it go between cycles, and
//! the sync's next cycle records into the reset state.

use super::*;
use crate::auth;

/// State-transition proof. Initial state: an empty download folder, no
/// sync state, a saved session. Mutation: `kei reset state` runs while a
/// watch-mode sync is running. Production cycle: `runner::run`, as `kei
/// sync --watch-with-interval` enters it, and `upgrade::reset`, as `kei
/// reset state` enters it. Outcome: the reset refuses while a cycle holds
/// the account lock and succeeds while the sync waits between cycles; the
/// next cycle takes over the carried copies without downloading them and
/// records its position in the reset state. Steady state: the state file
/// in place holds every copy as saved and the position the last cycle
/// read to.
#[tokio::test]
async fn contract_restart_resumes_owed_work_reset_while_a_watch_waits_keeps_the_next_cycle() {
    use wiremock::matchers::method;

    let h = Harness::new().await;
    library_with_album(&h).await;
    std::fs::create_dir_all(h.photos()).unwrap();

    let apple = MockServer::start().await;
    let username = "reset-watch@example.invalid";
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
        .respond_with(ResponseTemplate::new(200).set_body_json(&account_data))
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
    let report_json = data.path().join("report.json");
    config.download.directory = h.photos();
    config.auth.cookie_directory = data.path().to_path_buf();
    config.runtime.dry_run = false;
    config.watch.interval = Some(2);
    config.report.json = Some(report_json.clone());
    let password: crate::password::PasswordProvider =
        Arc::new(|| panic!("the saved session is used; no password is read"));
    let notifier = crate::notifications::Notifier::new(None);
    let shutdown = CancellationToken::new();
    let location = access::Location::resolve(data.path(), username, "com")
        .await
        .unwrap();
    let configured = AccountOwner::configured(username, "com");
    let lock = access::AccountLock {
        cookie_dir: data.path(),
        username,
        realm: "com",
    };

    let apple_uri = apple.uri();
    let sync = crate::auth::endpoints::with_test_endpoint(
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
    );
    let reset_between_cycles = async {
        let cycle_reported = || async {
            for _ in 0..3000 {
                if report_json.exists() {
                    std::fs::remove_file(&report_json).unwrap();
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            panic!("the sync did not finish a cycle");
        };
        cycle_reported().await;
        // The cycle still holds the lock until it starts to wait, and the
        // reset refuses until then.
        let mut refused = 0;
        let report = loop {
            match upgrade::reset(&location, &configured, None, lock).await {
                Ok(report) => break report,
                Err(error) => {
                    assert!(
                        format!("{error:#}").contains("Another kei instance is running"),
                        "{error:#}"
                    );
                    refused += 1;
                    assert!(refused < 2000, "the sync never let the lock go");
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
            }
        };
        assert_eq!(report.carried, 2, "{report:?}");
        let media = media_requests(&h).await;
        h.take_positions();
        cycle_reported().await;
        shutdown.cancel();
        media
    };
    let (ran, media) = tokio::join!(Box::pin(sync), reset_between_cycles);
    ran.expect("the watch stops cleanly");

    assert_eq!(
        h.take_positions().first(),
        Some(&None),
        "the next cycle read the reset state, which forgot the saved position"
    );
    assert_eq!(
        media_requests(&h).await,
        media,
        "the carried copies were taken over, not downloaded again"
    );
    assert_eq!(sorted_files(&h.photos()).len(), 2);
    let state = State::open(&location.current).await.unwrap();
    assert!(
        state.position("PrimarySync").await.unwrap().is_some(),
        "the next cycle recorded its position in the state file in place"
    );
    let completeness = state.completeness().await.unwrap();
    assert_eq!(completeness.done, 2, "{completeness:?}");
    assert_eq!(completeness.pending, 0, "{completeness:?}");
    state.close().await.unwrap();
}
