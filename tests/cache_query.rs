//! `cache query`: the local sync caches a frontend renders.

mod support;

use serde_json::{json, Value};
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

#[test]
fn an_empty_cache_queries_cleanly() {
    let harness = Harness::new("cache-empty");
    let (code, stdout, stderr) = harness.cli(&["cache", "query", "--json"]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["action"], "cache");
    assert_eq!(result["data"]["units"].as_array().unwrap().len(), 0);
}

#[test]
fn a_pushed_unit_shows_up_in_the_cache() {
    let harness = Harness::new("cache-pushed");
    let unit = harness.unit();
    harness.seed_local(&unit, &[("resume.state", b"state".as_slice())]);
    let (code, stdout, stderr) = harness.cli(&[
        "push",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        GAME,
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");

    let (code, stdout, _) = harness.cli(&["cache", "query", "--json"]);
    assert_eq!(code, 0, "{stdout}");
    let events = json_events(&stdout);
    let units = last_result(&events)["data"]["units"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(units.len(), 1, "{units:?}");
    let unit = &units[0];
    assert_eq!(unit["platform"], "GBA");
    assert_eq!(unit["game"], GAME);
    assert_eq!(unit["kind"], "state");
    assert_eq!(unit["version"], 1);
    assert_eq!(unit["remote_match"], true);
    assert!(unit["synced_at"].as_str().unwrap().contains('T'));
}

#[test]
fn a_cache_for_another_remote_is_flagged() {
    let harness = Harness::new("cache-foreign");
    let dir = harness.root.join("linkSlot").join("Config").join("cache");
    std::fs::create_dir_all(&dir).unwrap();
    let entry = json!({
        "kind": "sav",
        "core": null,
        "unit": {"platform": "GBA", "rom_sha256": "ab", "game": "other"},
        "version": 7,
        "aggregate_hash": "hash",
        "files": {},
        "remote": {"url": "http://elsewhere.example/dav", "remote_root": "/other"},
        "synced_at": "2026-01-01T00:00:00Z"
    });
    std::fs::write(dir.join("foreign.json"), entry.to_string()).unwrap();

    let (code, stdout, _) = harness.cli(&["cache", "query", "--json"]);
    assert_eq!(code, 0, "{stdout}");
    let events = json_events(&stdout);
    let units = last_result(&events)["data"]["units"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(units.len(), 1, "{units:?}");
    assert_eq!(units[0]["remote_match"], false);
    assert_eq!(units[0]["kind"], "sav");
    assert_eq!(units[0]["version"], 7);
}

#[test]
fn corrupt_cache_files_are_skipped_not_fatal() {
    let harness = Harness::new("cache-corrupt");
    let dir = harness.root.join("linkSlot").join("Config").join("cache");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("broken.json"), "{not json").unwrap();
    let (code, stdout, _) = harness.cli(&["cache", "query", "--json"]);
    assert_eq!(code, 0, "{stdout}");
    let events = json_events(&stdout);
    assert_eq!(
        last_result(&events)["data"]["units"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}
