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
        "--app",
        "neutral",
        "--insecure",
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
    assert!(names.contains(&"app"), "{names:?}");
    assert!(names.contains(&"insecure"), "{names:?}");

    let after = config_text(&harness);
    assert!(
        after.contains("# marker-keep"),
        "comments must survive:\n{after}"
    );
    assert!(after.contains("url = \"http://127.0.0.1:9000/dav\""));
    assert!(after.contains("username = \"tester\""));
    assert!(after.contains("remote_root = \"/slot2\""));
    assert!(after.contains("app = \"neutral\""));
    assert!(after.contains("insecure = true"));
    assert!(after.contains("timeout_secs = 42"));
    assert!(after.contains("retries = 3"));

    // The change is visible through config show.
    let (code, stdout, _) = harness.cli(&["config", "show", "--json"]);
    assert_eq!(code, 0);
    let events = json_events(&stdout);
    let data = &last_result(&events)["data"];
    assert_eq!(data["webdav"]["url"], "http://127.0.0.1:9000/dav");
    assert_eq!(data["app"], "neutral");
    assert_eq!(data["webdav"]["insecure"], true);
    assert_eq!(data["sync"]["timeout_secs"], 42);
    assert_eq!(data["sync"]["retries"], 3);
}

#[test]
fn backend_kind_can_be_set_through_config_set() {
    let harness = Harness::new("config-set-kind");
    let (code, stdout, stderr) = harness.cli(&["config", "set", "--kind", "http", "--json"]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let (code, stdout, _) = harness.cli(&["config", "show", "--json"]);
    assert_eq!(code, 0, "{stdout}");
    let events = json_events(&stdout);
    assert_eq!(last_result(&events)["data"]["storages"][0]["kind"], "http");
}

#[test]
fn ca_cert_path_can_be_set_through_config_set() {
    let harness = Harness::new("config-set-ca");
    let pem = harness.root.join("private-ca.pem");
    std::fs::write(&pem, b"-----BEGIN CERTIFICATE-----\n").unwrap();
    let (code, stdout, stderr) = harness.cli(&[
        "config",
        "set",
        "--ca-cert",
        pem.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let text = config_text(&harness);
    assert!(text.contains("ca_cert = "), "{text}");
    assert!(text.contains("private-ca.pem"), "{text}");
    let (code, stdout, _) = harness.cli(&["config", "show", "--json"]);
    assert_eq!(code, 0);
    let events = json_events(&stdout);
    assert_eq!(
        last_result(&events)["data"]["webdav"]["ca_cert"],
        pem.to_string_lossy().to_string()
    );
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
    let (code, stdout, stderr) = harness.cli(&["config", "set", "--retries", "6", "--json"]);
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

#[test]
fn updates_frontend_sections_and_show_reports_them() {
    let harness = Harness::new("config-set-frontend");
    init(&harness);
    let (code, stdout, stderr) = harness.cli(&[
        "config",
        "set",
        "--default-profile",
        "generic",
        "--device-id",
        "dev-1",
        "--identity-user-agent",
        "App/2",
        "--config-log-file",
        "Logs/x.log",
        "--config-log-level",
        "debug",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let events = json_events(&stdout);
    let changed = last_result(&events)["data"]["changed"].as_array().unwrap();
    for name in [
        "profile.default",
        "device.id",
        "identity.user_agent",
        "log.file",
        "log.level",
    ] {
        assert!(
            changed.iter().any(|value| value == name),
            "missing {name}: {changed:?}"
        );
    }
    let text = config_text(&harness);
    assert!(text.contains("[profile]"), "{text}");
    assert!(text.contains("default = \"generic\""), "{text}");
    assert!(text.contains("user_agent = \"App/2\""), "{text}");
    assert!(text.contains("level = \"debug\""), "{text}");

    let (code, stdout, stderr) = harness.cli(&["config", "show", "--json"]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let data = last_result(&json_events(&stdout))["data"].clone();
    assert_eq!(data["profile"]["default"], "generic");
    assert_eq!(data["profile"]["effective"], "generic");
    assert_eq!(data["device_id"], "dev-1");
    assert_eq!(data["identity"]["user_agent"], "App/2");
    assert_eq!(data["log"]["file"], "Logs/x.log");
    assert_eq!(data["log"]["level"], "debug");
}

#[test]
fn rejects_an_invalid_config_log_level() {
    let harness = Harness::new("config-set-bad-level");
    init(&harness);
    let (code, stdout, _) = harness.cli(&["config", "set", "--config-log-level", "loud", "--json"]);
    assert_eq!(code, 3, "{stdout}");
    assert_eq!(last_result(&json_events(&stdout))["error"], "config");
}
