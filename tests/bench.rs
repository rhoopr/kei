//! Offline benchmark: the real `kei sync` against a local fake iCloud.
//!
//! Measures kei's own cost, not Apple's: the fake answers at once, so real
//! syncs are slower and limited by iCloud. Run it with `just bench`, which
//! builds in release mode. It is `#[ignore]`d, so test runs skip it.
//!
//! `KEI_BENCH_PHOTOS` sets the number of photos (default 1000) and
//! `KEI_BENCH_SIZE` their size, such as `256K` or `2M` (default `256K`). The
//! fake holds every photo in memory.
//!
//! It times a first sync and a repeat sync with nothing changed, and records
//! for each the time to the last listing page, peak memory (Linux), and the
//! requests kei sent by endpoint. It prints a Markdown table and writes
//! `bench.json` in the target folder.

#![allow(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a benchmark harness panics on bad fixtures, reports with prints and converts counts to rates"
)]

mod common;
#[path = "common/fake_icloud.rs"]
mod fake_icloud;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::json;

use fake_icloud::{Fixture, Options, jpeg_of_size};

/// Photo versions per listing page: iCloud sends up to 200 records, a
/// master and an asset for each photo.
const PAGE_SIZE: usize = 100;
const THREADS: usize = 10;

struct Run {
    name: &'static str,
    wall: Duration,
    listing: Option<Duration>,
    peak_rss: Option<u64>,
    requests: BTreeMap<&'static str, usize>,
}

/// `256K`, `2M` or a number of bytes.
fn parse_size(text: &str) -> usize {
    let text = text.trim();
    let (digits, unit) = match text.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((at, _)) => text.split_at(at),
        None => (text, ""),
    };
    let base: usize = digits.parse().unwrap_or_else(|_| panic!("size {text:?}"));
    base * match unit.to_ascii_uppercase().as_str() {
        "" | "B" => 1,
        "K" | "KB" | "KIB" => 1024,
        "M" | "MB" | "MIB" => 1024 * 1024,
        _ => panic!("size {text:?}: use a number of bytes, or K or M"),
    }
}

fn setting(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default.to_owned())
}

/// Run `command` to the end and return its wall time and peak resident
/// memory in bytes.
///
/// Peak memory is the child's own high-water mark (`VmHWM`), sampled while
/// it runs, so only Linux reports it. `wait4`'s `ru_maxrss` would carry over
/// this test's memory, which holds every photo, across `exec`.
fn measure(mut command: Command, log: &std::path::Path) -> (Duration, Option<u64>) {
    let started = Instant::now();
    let mut child = command
        .stdout(std::fs::File::create(log.with_extension("stdout")).unwrap())
        .stderr(std::fs::File::create(log.with_extension("stderr")).unwrap())
        .spawn()
        .unwrap();
    let mut peak_rss = None;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if let Some(rss) = high_water_mark(child.id()) {
            peak_rss = Some(peak_rss.map_or(rss, |peak: u64| peak.max(rss)));
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let wall = started.elapsed();
    assert!(
        status.success(),
        "kei sync failed with {status}: {}",
        std::fs::read_to_string(log.with_extension("stderr")).unwrap_or_default()
    );
    (wall, peak_rss)
}

/// The process's peak resident memory so far, in bytes.
fn high_water_mark(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

async fn sync(fixture: &Fixture, name: &'static str) -> Run {
    fixture.refresh_validation();
    {
        let mut served = fixture.fake.served.lock().unwrap();
        served.requests.clear();
        served.last_page_at = None;
    }
    let mut command = fixture.command_for(&["sync"]);
    command.env("RUST_LOG", "warn");
    let log = fixture.marker.with_file_name(name);
    let started = Instant::now();
    let (wall, peak_rss) = tokio::task::spawn_blocking(move || measure(command, &log))
        .await
        .unwrap();
    let served = fixture.fake.served.lock().unwrap();
    Run {
        name,
        wall,
        listing: served.last_page_at.map(|at| at.duration_since(started)),
        peak_rss,
        requests: served.requests.clone(),
    }
}

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"),
        PathBuf::from,
    )
}

fn mib(bytes: f64) -> f64 {
    bytes / (1024.0 * 1024.0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "benchmark; run it with `just bench`"]
async fn bench_offline_sync() {
    let count: usize = setting("KEI_BENCH_PHOTOS", "1000").parse().unwrap();
    let size = parse_size(&setting("KEI_BENCH_SIZE", "256K"));
    let photos = (0..count)
        .map(|i| jpeg_of_size(&format!("photo-{i:07}"), &format!("IMG_{i:07}.JPG"), size))
        .collect::<Vec<_>>();
    let bytes: usize = photos.iter().map(|photo| photo.bytes.len()).sum();
    let fixture = Fixture::with(
        photos,
        Options {
            metadata: false,
            threads: THREADS,
            page_size: PAGE_SIZE,
        },
    )
    .await;

    let first = sync(&fixture, "first-sync").await;
    let rows = fixture.rows();
    assert_eq!(rows.len(), count, "every photo is saved");
    assert!(rows.iter().all(|row| row.state == "done"), "{rows:?}");
    let repeat = sync(&fixture, "repeat-sync").await;
    assert_eq!(
        repeat.requests.get("media"),
        None,
        "a repeat sync downloads nothing"
    );

    let mut table = String::from(
        "| Run | Wall (s) | Listing (s) | Photos/s | MiB/s | Peak memory (MiB) | Requests |\n\
         |---|---|---|---|---|---|---|\n",
    );
    let mut runs = Vec::new();
    for run in [&first, &repeat] {
        let secs = run.wall.as_secs_f64();
        let downloads = run.requests.get("media").copied().unwrap_or_default();
        let downloaded = if downloads == 0 { 0 } else { bytes };
        let requests = run
            .requests
            .iter()
            .map(|(endpoint, n)| format!("{endpoint} {n}"))
            .collect::<Vec<_>>()
            .join(", ");
        table.push_str(&format!(
            "| {} | {:.2} | {} | {:.0} | {:.1} | {} | {} |\n",
            run.name,
            secs,
            run.listing
                .map_or_else(|| "-".to_owned(), |d| format!("{:.2}", d.as_secs_f64())),
            downloads as f64 / secs,
            mib(downloaded as f64) / secs,
            run.peak_rss
                .map_or_else(|| "-".to_owned(), |b| format!("{:.0}", mib(b as f64))),
            requests,
        ));
        runs.push(json!({
            "name": run.name,
            "wall_secs": secs,
            "listing_secs": run.listing.map(|d| d.as_secs_f64()),
            "photos_per_sec": downloads as f64 / secs,
            "mib_per_sec": mib(downloaded as f64) / secs,
            "peak_rss_bytes": run.peak_rss,
            "requests": run.requests,
        }));
    }

    let report = json!({
        "kei_version": env!("CARGO_PKG_VERSION"),
        "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "cpus": std::thread::available_parallelism().map_or(0, std::num::NonZeroUsize::get),
        "photos": count,
        "photo_bytes": size,
        "threads": THREADS,
        "photos_per_page": PAGE_SIZE,
        "runs": runs,
    });
    let path = target_dir().join("bench.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    println!(
        "\n{count} photos of {size} bytes, {THREADS} threads, {} build, {} {} with {} CPUs\n\n{table}\nWrote {}",
        report["profile"].as_str().unwrap(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        report["cpus"],
        path.display()
    );
}

#[test]
fn sizes_take_k_and_m() {
    assert_eq!(parse_size("1500"), 1500);
    assert_eq!(parse_size("256K"), 256 * 1024);
    assert_eq!(parse_size("2m"), 2 * 1024 * 1024);
}
