//! `migrate`: layout-1 clouds (`battery.sav`) become layout 2 (`<game>.sav`).

mod support;

use serde_json::Value;
use support::*;

fn json_events(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect()
}

fn last_result(events: &[Value]) -> &Value {
    events
        .iter()
        .rev()
        .find(|event| event["event"] == "result")
        .expect("one result")
}

fn layout_version(harness: &Harness) -> u32 {
    let bytes = harness.dav.file(&harness.remote_layout_path()).unwrap();
    let layout: Value = serde_json::from_slice(&bytes).unwrap();
    layout["layout"].as_u64().unwrap() as u32
}

#[test]
fn migrate_renames_a_layout_one_cloud() {
    let harness = Harness::new("migrate-rename");
    let unit = harness.unit();
    harness.seed_local(&unit, &[("resume.state", b"state-local".as_slice())]);
    harness.write_local_sav(&unit, "sav", b"sav-local");
    harness.seed_remote_sav(&unit, b"cloud-sav", 2, "other-dev");
    harness.seed_remote(
        &unit,
        &[("resume.state", b"state-cloud".as_slice())],
        3,
        "other-dev",
    );
    assert_eq!(layout_version(&harness), 1);

    let (code, stdout, stderr) = harness.cli(&["migrate", "--json"]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["action"], "migrate");
    assert_eq!(result["data"]["renamed"].as_array().unwrap().len(), 1);
    assert_eq!(layout_version(&harness), 2);

    // The battery file was renamed and the meta follows it.
    assert!(harness.dav.has_file(&harness.remote_game_sav_path(&unit)));
    assert!(!harness.dav.has_file(&harness.remote_sav_path(&unit)));
    let meta = harness.remote_sav_meta(&unit).expect("meta present");
    assert_eq!(meta.files.len(), 1);
    assert!(meta
        .files
        .contains_key(&linksave::unit::sav_file_name(&unit)));
    assert_eq!(harness.remote_sav(&unit).unwrap(), b"cloud-sav");

    // The state unit is untouched.
    assert_eq!(
        harness
            .dav
            .file(&harness.remote_path(&unit, "resume.state"))
            .unwrap(),
        b"state-cloud"
    );
}

#[test]
fn migrate_dry_run_changes_nothing() {
    let harness = Harness::new("migrate-dry");
    let unit = harness.unit();
    harness.seed_remote_sav(&unit, b"cloud-sav", 2, "other-dev");

    let (code, stdout, stderr) = harness.cli(&["migrate", "--dry-run", "--json"]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["result"], "noop");
    assert_eq!(result["data"]["dry_run"], true);
    assert_eq!(result["data"]["renamed"].as_array().unwrap().len(), 1);

    assert_eq!(layout_version(&harness), 1);
    assert!(harness.dav.has_file(&harness.remote_sav_path(&unit)));
}

#[test]
fn a_second_migrate_is_a_noop() {
    let harness = Harness::new("migrate-twice");
    let unit = harness.unit();
    harness.seed_remote_sav(&unit, b"cloud-sav", 2, "other-dev");

    assert_eq!(harness.cli(&["migrate"]).0, 0);
    let (code, stdout, _) = harness.cli(&["migrate", "--json"]);
    assert_eq!(code, 0, "{stdout}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["result"], "noop");
    assert!(result["detail"].as_str().unwrap().contains("无需迁移"));
}

#[test]
fn migrate_skips_an_existing_target_and_keeps_layout_one() {
    let harness = Harness::new("migrate-conflict");
    let unit = harness.unit();
    harness.seed_remote_sav(&unit, b"cloud-sav", 2, "other-dev");
    // A stale layout-2 file already exists: never overwrite it.
    harness
        .dav
        .insert_file(&harness.remote_game_sav_path(&unit), b"other-sav");

    let (code, stdout, _) = harness.cli(&["migrate", "--json"]);
    assert_eq!(code, 4, "{stdout}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["error"], "verify");
    assert_eq!(result["data"]["skipped"].as_array().unwrap().len(), 1);
    assert_eq!(layout_version(&harness), 1);
}

#[test]
fn migrate_needs_a_layout_marker() {
    let harness = Harness::new("migrate-empty");
    let (code, stdout, _) = harness.cli(&["migrate", "--json"]);
    assert_eq!(code, 4, "{stdout}");
    let events = json_events(&stdout);
    assert_eq!(last_result(&events)["error"], "verify");
}
