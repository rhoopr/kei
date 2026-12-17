//! `kei reset state` while a watch-mode sync runs. The reset takes the
//! account lock, so it waits for the sync to let it go between cycles, and
//! the sync's next cycle records into the reset state.

use super::*;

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
    let h = Harness::new().await;
    library_with_album(&h).await;
    std::fs::create_dir_all(h.photos()).unwrap();
    let mut sync = SyncRun::new(&h, "reset-watch@example.invalid", 200).await;
    let report_json = sync.data.path().join("report.json");
    sync.config.watch.interval = Some(1);
    sync.config.report.json = Some(report_json.clone());
    let sync = sync;
    let location = sync.location().await;
    let configured = AccountOwner::configured(sync.username, "com");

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
            match upgrade::reset(&location, &configured, None, sync.lock()).await {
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
        sync.shutdown.cancel();
        media
    };
    let (ran, media) = tokio::join!(sync.run(&h), reset_between_cycles);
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
