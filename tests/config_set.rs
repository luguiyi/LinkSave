//! `config set`: comment-preserving edits, secrets only through stdin.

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

/// The harness pre-writes a config.toml pointing at its mock server, so there
/// is nothing to initialise; tests edit that file.
fn init(_harness: &Harness) {}

fn config_text(harness: &Harness) -> String {
    std::fs::read_to_string(harness.root.join("linkSlot/Config/config.toml")).unwrap()
}

#[test]
fn updates_values_and_keeps_comments() {
    let harness = Harness::new("config-set");
    init(&harness);
    let before = config_text(&harness);
    // Add our own marker comment; it must survive the edit.
    let marked = format!("{before}# marker-keep\n");
    std::fs::write(harness.root.join("linkSlot/Config/config.toml"), &marked).unwrap();

    let (code, stdout, stderr) = harness.cli(&[
        "config",
        "set",
        "--url",
        "http://127.0.0.1:9000/dav",
        "--user",
        "tester",
        "--remote-root",
        "/slot2/",
        "--timeout-secs",
        "42",
        "--retries",
        "3",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["action"], "config");
    let changed = result["data"]["changed"].as_array().unwrap();
    let names: Vec<&str> = changed
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    assert!(names.contains(&"url"), "{names:?}");
    assert!(names.contains(&"remote_root"), "{names:?}");

    let after = config_text(&harness);
    assert!(
        after.contains("# marker-keep"),
        "comments must survive:\n{after}"
    );
    assert!(after.contains("url = \"http://127.0.0.1:9000/dav\""));
    assert!(after.contains("username = \"tester\""));
    assert!(after.contains("remote_root = \"/slot2\""));
    assert!(after.contains("timeout_secs = 42"));
    assert!(after.contains("retries = 3"));

    // The change is visible through config show.
    let (code, stdout, _) = harness.cli(&["config", "show", "--json"]);
    assert_eq!(code, 0);
    let events = json_events(&stdout);
    let data = &last_result(&events)["data"];
    assert_eq!(data["webdav"]["url"], "http://127.0.0.1:9000/dav");
    assert_eq!(data["sync"]["timeout_secs"], 42);
    assert_eq!(data["sync"]["retries"], 3);
}

#[test]
fn password_only_comes_from_stdin() {
    let harness = Harness::new("config-set-password");
    init(&harness);
    let (code, stdout, _) =
        harness.cli_with_input(&["config", "set", "--password-stdin", "--json"], "s3cret\n");
    assert_eq!(code, 0, "{stdout}");
    let after = config_text(&harness);
    assert!(after.contains("password = \"s3cret\""), "{after}");
    let (code, stdout, _) = harness.cli(&["config", "show", "--json"]);
    assert_eq!(code, 0);
    let events = json_events(&stdout);
    assert_eq!(last_result(&events)["data"]["webdav"]["password_set"], true);
}

#[test]
fn empty_stdin_is_rejected() {
    let harness = Harness::new("config-set-empty-password");
    init(&harness);
    let (code, stdout, _) =
        harness.cli_with_input(&["config", "set", "--password-stdin", "--json"], "\n");
    assert_eq!(code, 3, "{stdout}");
    let events = json_events(&stdout);
    assert_eq!(last_result(&events)["error"], "config");
}

#[test]
fn rejects_retries_above_config_limit() {
    let harness = Harness::new("config-set-retries");
    init(&harness);
    let before = config_text(&harness);
    let (code, stdout, stderr) =
        harness.cli(&["config", "set", "--retries", "6", "--json"]);
    assert_eq!(code, 3, "{stdout} {stderr}");
    let events = json_events(&stdout);
    assert_eq!(last_result(&events)["error"], "config");
    assert_eq!(
        config_text(&harness),
        before,
        "invalid retries must not be written"
    );
}

#[test]
fn a_patch_needs_the_config_file() {
    let harness = Harness::new("config-set-missing");
    std::fs::remove_file(harness.root.join("linkSlot/Config/config.toml")).unwrap();
    let (code, stdout, _) = harness.cli(&["config", "set", "--url", "http://127.0.0.1:9/dav"]);
    assert_eq!(code, 3, "{stdout}");
}

#[test]
fn no_flags_is_an_error() {
    let harness = Harness::new("config-set-noop");
    init(&harness);
    let (code, stdout, _) = harness.cli(&["config", "set", "--json"]);
    assert_eq!(code, 3, "{stdout}");
    let events = json_events(&stdout);
    assert_eq!(last_result(&events)["error"], "config");
}

#[test]
fn patch_flags_are_rejected_elsewhere() {
    let harness = Harness::new("config-set-misplaced");
    let (code, stdout, _) = harness.cli(&["version", "--url", "http://127.0.0.1:9/dav"]);
    assert_eq!(code, 3, "{stdout}");
    assert!(stdout.contains("LINKSLOT_ERROR=config"), "{stdout}");
}

#[test]
fn active_switches_the_storage_sidecar() {
    let harness = Harness::new("config-set-active");
    init(&harness);
    let sidecar = json!({});
    drop(sidecar);
    let storages = r#"active = "default"

[[storage]]
id = "default"
name = "默认"
kind = "webdav"
url = "http://127.0.0.1:9/dav"
remote_root = "/linkSlot"
username = "u"

[[storage]]
id = "other"
name = "备用"
kind = "webdav"
url = "http://127.0.0.1:10/dav"
remote_root = "/linkSlot"
username = "u"
"#;
    std::fs::write(harness.root.join("linkSlot/Config/storages.toml"), storages).unwrap();
    let (code, stdout, stderr) = harness.cli(&["config", "set", "--active", "other", "--json"]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let text = std::fs::read_to_string(harness.root.join("linkSlot/Config/storages.toml")).unwrap();
    assert!(text.contains("active = \"other\""), "{text}");

    let (code, stdout, _) = harness.cli(&["config", "show", "--json"]);
    assert_eq!(code, 0);
    let events = json_events(&stdout);
    let data = &last_result(&events)["data"];
    assert_eq!(data["active"], "other");
    assert_eq!(data["storages"].as_array().unwrap().len(), 2);
}
