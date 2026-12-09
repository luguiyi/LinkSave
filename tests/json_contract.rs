//! The `--json` machine contract.
//!
//! Everything a third-party frontend is allowed to rely on lives here:
//! newline-delimited JSON on stdout, exactly one `result` object, and the
//! documented fields. Human text stays on stderr.

mod support;

use support::*;

/// Parse stdout as NDJSON. A non-JSON line is a contract violation.
fn json_events(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .unwrap_or_else(|err| panic!("stdout line is not JSON: {line:?} ({err})"))
        })
        .collect()
}

/// The last line must be the single `result` object.
fn last_result(events: &[serde_json::Value]) -> &serde_json::Value {
    let last = events.last().expect("at least one JSON line");
    assert_eq!(
        last["event"], "result",
        "final line must be the result: {last}"
    );
    assert_eq!(last["schema"], "linksave/v1");
    assert_eq!(last["protocol"], 1);
    last
}

#[test]
fn version_json_reports_protocol_and_features() {
    let harness = Harness::new("json-version");
    let (code, stdout, _) = harness.cli(&["version", "--json"]);
    assert_eq!(code, 0);
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["action"], "version");
    assert_eq!(result["ok"], true);
    let features = result["features"].as_array().expect("features array");
    for feature in [
        "sync",
        "status",
        "resolve",
        "state",
        "sav",
        "remote-batch",
        "state-format",
    ] {
        assert!(
            features.iter().any(|value| value == feature),
            "missing feature {feature}: {features:?}"
        );
    }
    assert!(result["version"]
        .as_str()
        .unwrap()
        .starts_with(char::is_numeric));
}

#[test]
fn resolve_json_reports_the_unit_identity() {
    let harness = Harness::new("json-resolve");
    let unit = harness.unit();
    let rom = harness.rom_path(GAME);
    let (code, stdout, _) = harness.cli(&[
        "resolve",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        GAME,
        "--rom",
        rom.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["action"], "resolve");
    assert_eq!(result["ok"], true);
    let data = &result["data"];
    assert_eq!(
        data["unit"]["rom_sha256"].as_str().unwrap(),
        unit.rom_sha256.as_deref().unwrap()
    );
    assert_eq!(data["unit"]["platform"], "GBA");
    assert_eq!(data["unit"]["emulator"], "mgba");
    assert_eq!(data["unit"]["game"], GAME);
    let remote_state = data["remote"]["state_dir"].as_str().unwrap();
    assert!(remote_state.starts_with("GBA/"), "{remote_state}");
    assert!(
        remote_state.ends_with(&format!(
            "/state/{}",
            linksave::unit::state_core(&unit).unwrap()
        )),
        "{remote_state}"
    );
    assert_eq!(data["state_format"]["core"], "mgba");
    assert_eq!(data["state_format"]["build"], "test-build");
    assert_eq!(data["state_format"]["mode"], "shared");
    assert_eq!(data["state_mode"], "shared");
    assert!(data["local"]["state_dir"]
        .as_str()
        .unwrap()
        .contains("States"));
}

#[test]
fn resolve_json_reports_the_device_id() {
    let harness = Harness::new("json-resolve-device");
    let (code, stdout, _) = harness.cli(&[
        "resolve",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        GAME,
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    // The harness config sets `[device] id`, and that override must win.
    assert_eq!(result["data"]["device_id"], "rg34xxsp-deadbeef");
}

#[test]
fn json_mode_never_prints_the_line_protocol() {
    let harness = Harness::new("json-no-lines");
    let (code, stdout, _) = harness.cli(&[
        "status",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        GAME,
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}");
    assert!(!stdout.contains("LINKSLOT_"), "stdout: {stdout}");
    let events = json_events(&stdout);
    last_result(&events);
}

#[test]
fn status_offline_reads_only_the_cache() {
    let harness = Harness::new("json-offline");
    let unit = harness.unit();
    harness.seed_local(&unit, &[("resume.state", b"local".as_slice())]);
    let (code, stdout, _) = harness.cli(&[
        "status",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        GAME,
        "--offline",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["action"], "status");
    assert_eq!(result["data"]["offline"], true);
    assert_eq!(result["data"]["state"]["local_files"], 1);
    assert_eq!(result["data"]["state"]["dirty"], true);
    assert!(result["data"]["state"]["cached_version"].is_null());
    assert_eq!(
        harness.dav.request_methods().len(),
        0,
        "offline status must not touch the network"
    );
}

#[test]
fn sync_json_reports_both_units_and_one_result() {
    let harness = Harness::new("json-sync");
    let unit = harness.unit();
    harness.seed_local(&unit, &[("resume.state", b"local".as_slice())]);
    let (code, stdout, _) = harness.cli(&[
        "sync",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        GAME,
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}");
    let events = json_events(&stdout);
    assert!(
        events.iter().any(|event| event["event"] == "stage"),
        "a sync should announce its stages: {events:?}"
    );
    let result = last_result(&events);
    assert_eq!(result["action"], "sync");
    assert_eq!(result["result"], "ok");
    let units = result["units"].as_array().expect("units array");
    assert_eq!(units.len(), 2, "state + sav: {units:?}");
    assert!(units.iter().any(|unit| unit["unit"] == "state"));
    assert!(units.iter().any(|unit| unit["unit"] == "sav"));
}

#[test]
fn sync_json_conflict_exits_2_with_conflict_units() {
    let harness = Harness::new("json-conflict");
    let unit = harness.unit();
    harness.seed_local(&unit, &[("resume.state", b"local".as_slice())]);
    harness.seed_remote(
        &unit,
        &[("resume.state", b"remote".as_slice())],
        3,
        "rg34xx-other",
    );
    let (code, stdout, _) = harness.cli(&[
        "sync",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        GAME,
        "--json",
    ]);
    assert_eq!(code, 2, "{stdout}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["result"], "conflict");
    assert_eq!(result["ok"], false);
    assert!(
        !result["conflict_units"].as_array().unwrap().is_empty(),
        "a conflict must name its units: {result}"
    );
    // Nothing may have been written while a conflict is unresolved.
    assert!(harness.local_file(&unit, "resume.state").is_some());
}

#[test]
fn json_events_are_prefix_free_and_ordered() {
    let harness = Harness::new("json-ordered");
    let unit = harness.unit();
    harness.seed_local(&unit, &[("resume.state", b"local".as_slice())]);
    let (_, stdout, _) = harness.cli(&[
        "sync",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        GAME,
        "--json",
    ]);
    let events = json_events(&stdout);
    let result_count = events.iter().filter(|e| e["event"] == "result").count();
    assert_eq!(result_count, 1, "exactly one result line: {events:?}");
    assert_eq!(events.last().unwrap()["event"], "result");
    for event in &events {
        assert!(
            event["event"].is_string(),
            "every line carries an event name: {event}"
        );
    }
}

#[test]
fn config_show_reports_the_storages_without_the_password() {
    let harness = Harness::new("json-config-show");
    let (code, stdout, _) = harness.cli(&["config", "show", "--json"]);
    assert_eq!(code, 0, "{stdout}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["action"], "config");
    let data = &result["data"];
    assert_eq!(data["active"], "default");
    assert_eq!(data["webdav"]["password_set"], true);
    // The harness config has `password = "pass"`; it must never be printed.
    assert!(!stdout.contains("\"pass\""), "password leaked: {stdout}");
    let storages = data["storages"].as_array().expect("storages");
    assert_eq!(storages.len(), 1, "{storages:?}");
    assert_eq!(storages[0]["id"], "default");
    assert_eq!(storages[0]["active"], true);
    assert_eq!(storages[0]["kind"], "webdav");
    assert_eq!(storages[0]["password_set"], true);
    assert!(data["sync"]["timeout_secs"].as_u64().unwrap() >= 1);
}
