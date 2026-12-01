//! Real offline command boundary: no auth, credential commands, state migration or media scans.
use super::support::{clean_cmd, sanitize_username};
use serde_json::Value;
use std::path::Path;

#[test]
fn docker_export_query_parses_only_arguments_without_collecting() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("private-config.toml");
    let output = root.path().join("bundle.json");
    let marker = root.path().join("credential-command-ran");
    std::fs::write(
        &config,
        format!(
            "[auth]\nusername = \"private-user@example.invalid\"\npassword_command = {}\n",
            crate::common::toml_string(&format!("touch {}", marker.display()))
        ),
    )
    .unwrap();
    let before = snapshot(root.path());
    for (arguments, expected) in [
        (
            vec![
                "--config",
                config.to_str().unwrap(),
                "support-export",
                "--output",
                output.to_str().unwrap(),
            ],
            0,
        ),
        (vec!["support-export"], 0),
        (
            vec![
                "doctor",
                "--live",
                "--json",
                "--missing-reference-inventory",
            ],
            0,
        ),
        (vec!["doctor", "--missing-reference-inventory"], 0),
        (vec!["doctor", "--help", "--missing-reference-inventory"], 0),
        (vec!["doctor", "--live", "--json"], 1),
        (vec!["--config", "doctor", "status"], 1),
        (vec!["support-export", "--output"], 0),
        (vec!["support-export", "--help"], 0),
        (vec!["help", "support-export"], 0),
        (vec!["--config", "support-export", "help", "status"], 1),
        (vec!["--config=support-export", "status"], 1),
        (vec!["--config", "support-export", "status"], 1),
        (vec!["sync", "--password-command", "support-export"], 1),
        (vec!["sync"], 1),
        (vec!["install", "--user"], 0),
        (vec!["uninstall", "--purge"], 0),
        (vec!["service", "status"], 0),
        (vec!["service", "run"], 1),
        (vec!["--version"], 1),
        (vec![], 1),
    ] {
        let result = clean_cmd()
            .env("KEI_DOCKER_ENTRYPOINT_QUERY", "1")
            .env("KEI_DATA_DIR", root.path().join("absent-data"))
            .env("ICLOUD_PASSWORD", "private-secret")
            .env("KEI_PASSWORD_FILE", "private-secret-file")
            .env("KEI_PASSWORD_COMMAND", "private-secret-command")
            .env("KEI_LOG_LEVEL", "private-invalid-level")
            .args(&arguments)
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(expected),
            "{arguments:?}: {result:?}"
        );
        assert!(
            result.stdout.is_empty() && result.stderr.is_empty(),
            "{arguments:?}: {result:?}"
        );
        assert_eq!(snapshot(root.path()), before);
        assert!(!marker.exists() && !output.exists());
        assert!(!root.path().join("absent-data").exists());
    }
}

fn snapshot(directory: &Path) -> Vec<(String, Vec<u8>)> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            entries.push((
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path()).unwrap(),
            ));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

#[test]
fn support_export_is_readonly_with_old_schema_and_malicious_inputs() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("private-data");
    std::fs::create_dir(&data).unwrap();
    let media = root.path().join("private-media");
    std::fs::create_dir(&media).unwrap();
    std::fs::write(media.join("private-id.jpg"), b"private-media-content").unwrap();
    let config = root.path().join("config.toml");
    let output = root.path().join("bundle.json");
    let marker = root.path().join("password-command-ran");
    std::fs::write(&config, format!("[auth]\nusername = \"private-user@example.invalid\"\npassword_command = {}\n[download]\ndirectory = {}\n[filters]\nalbums = [\"private-album\"]\n",
        crate::common::toml_string(&format!("touch {}", marker.display())), crate::common::toml_string(&media.display().to_string()))).unwrap();
    let db_path = data.join(format!(
        "{}.db",
        sanitize_username("private-user@example.invalid")
    ));
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    conn.execute_batch(
        "CREATE TABLE private_data(secret TEXT); INSERT INTO private_data VALUES('private-token');",
    )
    .unwrap();
    drop(conn);
    std::fs::write(data.join("health.json"), br#"{"last_error":"https://private-url password=private-secret","consecutive_failures":4,"last_sync_at":"2026-10-10T16:00:00Z"}"#).unwrap();
    let before = snapshot(&data);
    let media_before = snapshot(&media);
    clean_cmd()
        .env("KEI_DATA_DIR", &data)
        .env("RUST_LOG", "trace")
        .env("ICLOUD_PASSWORD", "private-password")
        .arg("--config")
        .arg(&config)
        .arg("support-export")
        .arg("--output")
        .arg(&output)
        .assert()
        .success();
    assert!(!marker.exists());
    assert_eq!(snapshot(&data), before);
    assert_eq!(snapshot(&media), media_before);
    let bytes = std::fs::read(&output).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains("private-"), "{text}");
    let bundle: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(bundle["schema_version"], 2);
    assert_eq!(bundle["privacy_contract"], "allowlist_v2");
    // A previous release's file waits for the next sync to upgrade it.
    assert_eq!(bundle["state"]["status"], "upgrade_pending");
    assert_eq!(bundle["state"]["migration_performed"], false);
    assert_eq!(bundle["health"]["counters"]["consecutive_failures"], 4);
    // Existing output is never replaced, including a state/media path.
    clean_cmd()
        .env("KEI_DATA_DIR", &data)
        .arg("--config")
        .arg(&config)
        .arg("support-export")
        .arg("--output")
        .arg(&db_path)
        .assert()
        .failure();
    assert_eq!(snapshot(&data), before);
}

#[test]
fn support_export_missing_invalid_state_and_config_still_produces_actionable_file() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("absent-data");
    let config = root.path().join("broken.toml");
    let output = root.path().join("bundle.json");
    std::fs::write(
        &config,
        "password = \"private-secret\"\nunknown_field = \"https://private-url\"\n",
    )
    .unwrap();
    clean_cmd()
        .env("KEI_DATA_DIR", &data)
        .arg("--config")
        .arg(&config)
        .arg("support-export")
        .arg("--output")
        .arg(&output)
        .assert()
        .success();
    assert!(!data.exists());
    let text = std::fs::read_to_string(output).unwrap();
    assert!(!text.contains("private-secret"));
    let bundle: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(bundle["configuration"]["status"], "invalid_or_unreadable");
    assert_eq!(bundle["summary"]["partial"], true);
    assert!(!bundle["next_actions"].as_array().unwrap().is_empty());
}

#[test]
fn support_export_never_opens_live_wal_or_creates_sqlite_companions() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let username = "private-user@example.invalid";
    let path = data.join(format!("{}.sync.db", sanitize_username(username)));
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.execute_batch(
        "CREATE TABLE private_data(secret TEXT); INSERT INTO private_data VALUES('private-secret')",
    )
    .unwrap();
    let config = root.path().join("config.toml");
    std::fs::write(
        &config,
        format!("[auth]\nusername={}", crate::common::toml_string(username)),
    )
    .unwrap();
    let before = snapshot(&data);
    let output = root.path().join("bundle.json");
    clean_cmd()
        .env("KEI_DATA_DIR", &data)
        .arg("--config")
        .arg(&config)
        .arg("support-export")
        .arg("--output")
        .arg(&output)
        .assert()
        .success();
    assert_eq!(snapshot(&data), before);
    let bundle: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(bundle["state"]["status"], "live_wal_snapshot_unavailable");
    assert_eq!(bundle["state"]["wal_present"], true);
}

#[test]
fn support_export_retains_history_summary_when_sqlite_is_unavailable() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let username = "private-user@example.invalid";
    let config = root.path().join("config.toml");
    std::fs::write(
        &config,
        format!("[auth]\nusername={}", crate::common::toml_string(username)),
    )
    .unwrap();
    let path = data.join(format!("{}.sync.db", sanitize_username(username)));
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.execute_batch(
        "CREATE TABLE private_data(secret TEXT); INSERT INTO private_data VALUES('private-secret')",
    )
    .unwrap();
    let history = serde_json::json!({
        "schema_version": 1,
        "cycles_evicted": 0,
        "queue_dropped": 0,
        "groups_omitted": 0,
        "previous_history_unavailable": false,
        "cycles": [{
            "id": uuid::Uuid::new_v4().to_string(),
            "started_at": "2026-10-22T00:00:00Z",
            "completed_at": "2026-10-22T00:01:00Z",
            "outcome": "partial_failure",
            "build_version": "0.25.1",
            "configuration": {},
            "stats": {},
            "diagnostics": [],
            "storage_reuse": {
                "catalogue": {
                    "new":1,
                    "exact":1,
                    "equivalent":0,
                    "capacity_rejected":0,
                    "single_item_limit":1,
                    "last_reason":"single_item_limit",
                    "last_observed_used":null,
                    "last_observed_limit":null
                },
                "selection": {
                    "new":0,
                    "exact":0,
                    "equivalent":0,
                    "capacity_rejected":1,
                    "single_item_limit":0,
                    "last_reason":"capacity",
                    "last_observed_used":7,
                    "last_observed_limit":9
                }
            },
            "transport_compaction": {
                "committed":1,
                "failed":0,
                "reason":"committed",
                "examined_raw_pages":4,
                "invalid_canonical_or_member":2,
                "logical_charge_before":1000,
                "logical_charge_after":400,
                "committed_reclaim":600
            }
        }]
    });
    let history_path = data.join(format!("{}.support.json", sanitize_username(username)));
    std::fs::write(&history_path, serde_json::to_vec(&history).unwrap()).unwrap();
    let before = snapshot(&data);
    let output = root.path().join("bundle.json");
    clean_cmd()
        .env("KEI_DATA_DIR", &data)
        .arg("--config")
        .arg(&config)
        .arg("support-export")
        .arg("--output")
        .arg(&output)
        .assert()
        .success();
    assert_eq!(snapshot(&data), before);
    let text = std::fs::read_to_string(output).unwrap();
    assert!(!text.contains("private-"));
    let bundle: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(bundle["state"]["status"], "live_wal_snapshot_unavailable");
    assert_eq!(bundle["history"]["status"], "available");
    let cycle = &bundle["history"]["data"]["cycles"][0];
    // Retired storage and compaction sections from earlier releases are dropped on read.
    assert!(cycle.get("storage_reuse").is_none());
    assert!(cycle.get("transport_compaction").is_none());
    drop(conn);
}

#[test]
fn support_history_survives_a_real_process_restart_without_new_sync() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let media = root.path().join("media");
    std::fs::create_dir(&media).unwrap();
    let config = root.path().join("config.toml");
    let report = root.path().join("private-report.json");
    crate::common::write_versioned_config(&config, format!("[auth]\nusername=\"private-user@example.invalid\"\n[download]\ndirectory={}\n[report]\njson={}\n",crate::common::toml_string(&media.display().to_string()),crate::common::toml_string(&report.display().to_string()))).unwrap();
    clean_cmd()
        .env("KEI_DATA_DIR", &data)
        .env("KEI_UNSTABLE_FAKE_SYNC_REPORT_FOR_TESTS", "1")
        .env("RUST_LOG", "error")
        .arg("--config")
        .arg(&config)
        .arg("sync")
        .assert()
        .success();
    let before = snapshot(&data);
    let output = root.path().join("support.json");
    clean_cmd()
        .env("KEI_DATA_DIR", &data)
        .arg("--config")
        .arg(&config)
        .arg("support-export")
        .arg("--output")
        .arg(&output)
        .assert()
        .success();
    assert_eq!(snapshot(&data), before);
    let text = std::fs::read_to_string(output).unwrap();
    assert!(!text.contains("private-"));
    let bundle: Value = serde_json::from_str(&text).unwrap();
    let records = bundle["history"]["data"]["cycles"].as_array().unwrap();
    assert!(
        records
            .iter()
            .any(|c| c["stats"]["bytes_downloaded"] == 4096)
    );
    assert_eq!(bundle["history"]["status"], "available");
}

#[test]
fn support_export_current_owned_state_reports_counts_and_wrong_owner_degrades() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let username = "private-user@example.invalid";
    let path = data.join(format!("{}.sync.db", sanitize_username(username)));
    let conn = rusqlite::Connection::open(&path).unwrap();
    // The columns the summary reads, as the sync core's state file has them.
    conn.execute_batch(
        "PRAGMA user_version = 1;
         CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE zones (zone TEXT PRIMARY KEY, position TEXT, listed INTEGER NOT NULL);
         CREATE TABLE files (path TEXT, state TEXT NOT NULL, wanted INTEGER NOT NULL);
         CREATE TABLE imported (path TEXT);
         INSERT INTO zones VALUES ('PRIVATE_ZONE', 'PRIVATE_POSITION', 1);
         WITH RECURSIVE n(value) AS (SELECT 1 UNION ALL SELECT value+1 FROM n WHERE value<10005)
         INSERT INTO files SELECT 'PRIVATE_FILE' || value, CASE WHEN value=1 THEN 'failed' ELSE 'pending' END, 1 FROM n;",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO kv VALUES ('account_key', ?1)",
        [sanitize_username(username)],
    )
    .unwrap();
    drop(conn);
    let config = root.path().join("config.toml");
    std::fs::write(
        &config,
        format!("[auth]\nusername={}", crate::common::toml_string(username)),
    )
    .unwrap();
    let before = snapshot(&data);
    let output = root.path().join("support.json");
    clean_cmd()
        .env("KEI_DATA_DIR", &data)
        .arg("--config")
        .arg(&config)
        .arg("support-export")
        .arg("--output")
        .arg(&output)
        .assert()
        .success();
    assert_eq!(snapshot(&data), before);
    let text = std::fs::read_to_string(output).unwrap();
    assert!(!text.contains("PRIVATE_"));
    let bundle: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(bundle["state"]["status"], "available");
    assert_eq!(bundle["state"]["copies_owed"], 10004);
    assert_eq!(bundle["state"]["copies_failed"], 1);
    assert_eq!(bundle["state"]["zones_listed"], 1);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE kv SET value='private-wrong-account' WHERE key='account_key'",
        [],
    )
    .unwrap();
    drop(conn);
    let output = root.path().join("wrong-owner.json");
    clean_cmd()
        .env("KEI_DATA_DIR", &data)
        .arg("--config")
        .arg(&config)
        .arg("support-export")
        .arg("--output")
        .arg(&output)
        .assert()
        .success();
    let bundle: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(
        bundle["state"]["status"],
        "account_owner_unavailable_or_mismatched"
    );
    assert!(bundle["state"].get("copies_owed").is_none());
}

#[test]
fn support_export_keeps_owner_categories_and_drops_retired_kinds() {
    use serde_json::json;
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let username = "private-user@example.invalid";
    let config = root.path().join("config.toml");
    std::fs::write(
        &config,
        format!("[auth]\nusername={}", crate::common::toml_string(username)),
    )
    .unwrap();
    let diagnostic = |kind: &str, fields: Value| {
        json!({
            "kind":kind,"fields":fields,"observations":1,
            "first_at":"2026-10-11T00:00:00Z","last_at":"2026-10-11T00:00:00Z",
        })
    };
    let cycle = |diagnostics: Vec<Value>| {
        json!({
            "id":uuid::Uuid::new_v4().to_string(),"started_at":"2026-10-11T00:00:00Z","completed_at":"2026-10-11T00:01:00Z",
            "outcome":"partial_failure","build_version":"0.25.1","configuration":{},"stats":{},"diagnostics":diagnostics,
        })
    };
    let counted = |mut cycle: Value, observations: u64| {
        cycle["observations_total"] = json!(observations);
        cycle["observations_shown"] = json!(observations);
        cycle["observations_omitted"] = json!(0);
        cycle
    };
    let new_inventory = |owner: &str, owner_type: &str| {
        diagnostic(
            "legacy_inventory_failure_v2",
            json!({
                "phase":"child_reference","reason":"invalid_inventory_evidence","subreason":"child_reference_scope_mismatch",
                "scope_mismatch_component":"owner","expected_owner":"absent","expected_owner_type":"absent",
                "supplied_owner":owner,"supplied_owner_type":owner_type,"eof_observed":true,"pages":461,
            }),
        )
    };
    let current = counted(
        cycle(vec![
            new_inventory("private_default", "string"),
            new_inventory("other_string", "string"),
            new_inventory("null", "null"),
            new_inventory("malformed", "number"),
            diagnostic(
                "support_discovery_v1",
                json!({"phase":"primary_discovery","database":"private","zone_class":"primary","listing_validated":true,
            "primary_eligibility":"eligible","owner":"private_default","owner_type":"string","qualification_published":false}),
            ),
            diagnostic(
                "support_discovery_v1",
                json!({"phase":"selected_qualified_indexing","database":"private","zone_class":"other",
            "owner":"private_default","owner_type":"string","selected_indexing":true,"qualification_published":true}),
            ),
            diagnostic(
                "support_discovery_v1",
                json!({"phase":"primary_publication","database":"private","zone_class":"primary",
            "owner":"private_default","owner_type":"string","selected_indexing":true,"qualification_published":true}),
            ),
            diagnostic(
                "support_missing_reference_v1",
                json!({
            "record_history":"replacement", "prior_reference":"present", "sparse_marker":"true",
            "linkage":"partial_fields", "lookup_outcome":"live_reference", "lookup_family":"candidate",
            "lookup_scope":"matched", "lookup_shape":"live_reference",
            "raw_reference":"PRIVATE_REFERENCE_CANARY"}),
            ),
        ]),
        8,
    );
    let old = cycle(vec![
        diagnostic(
            "legacy_inventory_failure_v2",
            json!({"phase":"child_reference","scope_mismatch_component":"owner","pages":461}),
        ),
        diagnostic(
            "support_discovery_v1",
            json!({"phase":"selected_qualified_indexing","database":"private","owner":"other","selected_indexing":true,"qualification_published":true}),
        ),
        diagnostic(
            "support_missing_reference_v1",
            json!({"record_history":"not_recorded", "lookup_outcome":"scope_unavailable", "lookup_family":"not_established"}),
        ),
    ]);
    let malicious = cycle(vec![
        diagnostic(
            "legacy_inventory_failure_v2",
            json!({"expected_owner":123456789,"expected_owner_type":true,"supplied_owner":"PRIVATE_OWNER_CANARY",
            "supplied_owner_type":"PRIVATE_TYPE_CANARY","raw_owner":"PRIVATE_RAW_CANARY","pages":17}),
        ),
        diagnostic(
            "support_discovery_v1",
            json!({"owner":123456789,"owner_type":"PRIVATE_TYPE_CANARY","zone_class":"PRIVATE_ZONE_CANARY",
            "primary_eligibility":"success","private_payload":"https://PRIVATE_PROVIDER_CANARY","listing_validated":true}),
        ),
        diagnostic(
            "support_missing_reference_v1",
            json!({"record_history":"first_seen", "lookup_scope":"PRIVATE_SCOPE_CANARY", "lookup_shape":123456789}),
        ),
    ]);
    let history = json!({"schema_version":1,"cycles_evicted":0,"queue_dropped":0,"groups_omitted":0,"previous_history_unavailable":false,"cycles":[current,old,malicious]});
    let path = data.join(format!("{}.support.json", sanitize_username(username)));
    std::fs::write(&path, serde_json::to_vec(&history).unwrap()).unwrap();
    let before = snapshot(&data);
    let output = root.path().join("support.json");
    clean_cmd()
        .env("KEI_DATA_DIR", &data)
        .arg("--config")
        .arg(&config)
        .arg("support-export")
        .arg("--output")
        .arg(&output)
        .assert()
        .success();
    assert_eq!(snapshot(&data), before);
    let bytes = std::fs::read(output).unwrap();
    assert!(bytes.len() <= 2 * 1024 * 1024);
    let text = std::str::from_utf8(&bytes).unwrap();
    for private in ["PRIVATE_", "123456789", username, path.to_str().unwrap()] {
        assert!(!text.contains(private), "{text}");
    }
    let bundle: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(bundle["history"]["status"], "available");
    let cycles = bundle["history"]["data"]["cycles"].as_array().unwrap();
    // Inventory and missing-reference records have no current producer. They
    // are dropped at load. These records predate observation accounting, so
    // their null totals already mark the export partial.
    for cycle in cycles {
        for event in cycle["diagnostics"].as_array().unwrap() {
            assert_eq!(event["kind"], "support_discovery_v1", "{event}");
        }
    }
    assert_eq!(bundle["history"]["data"]["groups_omitted"], 0);
    assert_eq!(bundle["summary"]["partial"], true);
    let events = cycles[0]["diagnostics"].as_array().unwrap();
    assert_eq!(events.len(), 3);
    // The five dropped observations count against their own record.
    assert_eq!(cycles[0]["observations_omitted"], 5);
    assert_eq!(cycles[0]["observations_total"], 8);
    assert_eq!(events[0]["fields"]["primary_eligibility"], "eligible");
    assert_eq!(events[1]["fields"]["zone_class"], "other");
    assert_eq!(events[2]["fields"]["phase"], "primary_publication");
    // Missing historical fields remain unavailable. They are never synthesized
    // into an observed absent owner or a false primary-publication decision.
    let old = &cycles[1]["diagnostics"][0]["fields"];
    for key in [
        "zone_class",
        "owner_type",
        "primary_eligibility",
        "listing_validated",
    ] {
        assert!(old.get(key).is_none());
    }
    // `other` is an owner category no current release writes.
    assert!(old.get("owner").is_none());
    assert_eq!(old["selected_indexing"], true);
    assert_eq!(cycles[1]["observations_total"], Value::Null);
    assert_eq!(
        cycles[2]["diagnostics"][0]["fields"],
        json!({"listing_validated":true})
    );
}
