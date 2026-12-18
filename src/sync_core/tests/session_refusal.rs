//! iCloud refuses the session on a feed page. The runner signs in again
//! and repeats the cycle from the saved positions.

use super::*;

/// State-transition proof. Initial state: an empty download folder, no
/// sync state, a saved session. Mutation: iCloud refuses the first
/// `changes/zone` request with HTTP 401. Production cycle: `runner::run`,
/// as `kei sync` enters it. Outcome: kei signs in again through the
/// saved session without a password, lists the library and saves every
/// photo in the same run. Steady state: a second run signs in nowhere,
/// reads the feed from the saved position and downloads nothing.
#[tokio::test]
async fn a_refused_feed_page_signs_in_again_and_repeats_the_cycle() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.world.0.lock().unwrap().refuse_feed = 1;
    std::fs::create_dir_all(h.photos()).unwrap();
    let sync = SyncRun::new(&h, "refused-feed@example.invalid", 401).await;
    let sign_ins = || async {
        sync.apple
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|request| request.url.path().to_owned())
            .collect::<Vec<_>>()
    };

    sync.run(&h).await.expect("the repeated cycle finishes");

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
    let state = State::open(&sync.location().await.current).await.unwrap();
    let position = state.position("PrimarySync").await.unwrap();
    assert!(position.is_some());
    state.close().await.unwrap();
    let media = media_requests(&h).await;
    h.take_lookups();

    sync.run(&h).await.expect("the unchanged run finishes");

    assert_eq!(sign_ins().await.len(), 2, "no new sign-in");
    assert_eq!(h.take_positions(), [position]);
    assert!(h.take_lookups().is_empty());
    assert_eq!(media_requests(&h).await, media);
    assert_eq!(sorted_files(&h.photos()), saved);
}
