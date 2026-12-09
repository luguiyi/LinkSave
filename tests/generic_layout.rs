//! `--layout generic`: one `<game>.state` file per save state.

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

fn state_file(harness: &Harness) -> std::path::PathBuf {
    harness
        .root
        .join("States")
        .join("GBA")
        .join(format!("{GAME}.state"))
}

fn remote_state_dir(harness: &Harness) -> String {
    harness.remote_unit_dir(&harness.unit())
}

fn unit_args<'a>() -> [&'a str; 6] {
    ["--platform", "GBA", "--emulator", "mgba", "--game", GAME]
}

#[test]
fn a_single_file_state_pushes_and_pulls() {
    let harness = Harness::new("generic-push-pull");
    let dir = harness.root.join("States").join("GBA");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{GAME}.state")), b"single-state").unwrap();

    let mut args = vec!["push"];
    args.extend(unit_args());
    args.extend(["--layout", "generic", "--json"]);
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let events = json_events(&stdout);
    assert_eq!(last_result(&events)["result"], "ok");

    let remote = format!("{}/resume.state", remote_state_dir(&harness));
    assert!(harness.dav.has_file(&remote), "remote state missing");
    let meta_bytes = harness
        .dav
        .file(&format!("{}/meta.json", remote_state_dir(&harness)))
        .expect("state meta uploaded");
    let meta = linksave::meta::Meta::parse(&meta_bytes).unwrap();
    assert_eq!(meta.kind, linksave::unit::Kind::State);
    assert_eq!(
        meta.state_format
            .as_ref()
            .expect("state meta carries the writer token")
            .core,
        "mgba"
    );
    assert_eq!(
        meta.core.as_deref(),
        linksave::unit::state_core(&harness.unit()).as_deref()
    );
    assert_eq!(meta.files.len(), 1);
    assert!(meta.files.contains_key("resume.state"));

    // A pull restores the game-name file.
    std::fs::remove_file(state_file(&harness)).unwrap();
    let mut args = vec!["pull"];
    args.extend(unit_args());
    args.extend(["--layout", "generic", "--force", "--json"]);
    let (code, stdout, _) = harness.cli(&args);
    assert_eq!(code, 0, "{stdout}");
    assert_eq!(
        std::fs::read(state_file(&harness)).unwrap(),
        b"single-state"
    );
}

#[test]
fn sync_uses_the_single_file_path() {
    let harness = Harness::new("generic-sync");
    let dir = harness.root.join("States").join("GBA");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{GAME}.state")), b"sync-state").unwrap();
    let unit = harness.unit();
    harness.write_local_sav(&unit, "sav", b"sync-sav");

    let mut args = vec!["sync"];
    args.extend(unit_args());
    args.extend(["--layout", "generic", "--json"]);
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["result"], "ok", "{result}");
    assert!(harness
        .dav
        .has_file(&format!("{}/resume.state", remote_state_dir(&harness))));
    // The battery save keeps its own (file) path in the same run.
    assert!(harness.dav.has_file(&harness.remote_game_sav_path(&unit)));
}

#[test]
fn a_layout_file_can_request_single_file_states() {
    let harness = Harness::new("generic-json");
    let layout = harness.root.join("layout.json");
    std::fs::write(&layout, json!({"state_layout": "single"}).to_string()).unwrap();
    let dir = harness.root.join("States").join("GBA");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{GAME}.state")), b"json-state").unwrap();

    let mut args = vec!["push"];
    args.extend(unit_args());
    args.extend(["--layout", layout.to_str().unwrap(), "--json"]);
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert!(harness
        .dav
        .has_file(&format!("{}/resume.state", remote_state_dir(&harness))));
}

#[test]
fn the_default_layout_still_uses_the_state_ring() {
    let harness = Harness::new("generic-default");
    let unit = harness.unit();
    harness.seed_local(&unit, &[("resume.state", b"ring-state".as_slice())]);

    let mut args = vec!["push"];
    args.extend(unit_args());
    args.push("--json");
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "{stdout} {stderr}");
    // The ring layout keeps the directory form and never creates a flat file.
    assert!(!state_file(&harness).exists());
    assert!(harness
        .dav
        .has_file(&format!("{}/resume.state", remote_state_dir(&harness))));
}
