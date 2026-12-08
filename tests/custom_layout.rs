//! `--layout`: local layout roots for frontends with different directories.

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

fn write_layout(harness: &Harness) -> String {
    let path = harness.root.join("layout.json");
    std::fs::write(
        &path,
        r#"{"states_root":"MyStates","saves_root":"MySaves","games_root":"MyGames"}"#,
    )
    .unwrap();
    path.to_string_lossy().to_string()
}

#[test]
fn a_custom_layout_moves_the_local_roots() {
    let harness = Harness::new("layout-custom");
    let layout = write_layout(&harness);
    let unit = harness.unit();
    let rom = harness.write_rom(GAME, FIXTURE_ROM);

    // The state lives under the custom root, not under `States/`.
    let dir = harness.root.join("MyStates/GBA/mgba").join(GAME);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("resume.state"), b"custom-layout-state").unwrap();

    let (code, stdout, stderr) = harness.cli(&[
        "push",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        GAME,
        "--rom",
        rom.to_str().unwrap(),
        "--layout",
        &layout,
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let events = json_events(&stdout);
    assert_eq!(last_result(&events)["result"], "ok");

    let sha = unit.require_rom_sha256().unwrap();
    let dir_remote = format!("/linkSlot/GBA/{sha}/state/mgba");
    assert!(
        harness
            .dav
            .file_names_under(&dir_remote)
            .iter()
            .any(|path| path.ends_with("/resume.state")),
        "remote files: {:?}",
        harness.dav.file_names_under(&dir_remote)
    );
}

#[test]
fn rom_discovery_uses_the_custom_games_root() {
    let harness = Harness::new("layout-discovery");
    let layout = write_layout(&harness);
    let dir = harness.root.join("MyGames").join("GBA");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("demo.gba"), b"rom-in-my-games").unwrap();

    let (code, stdout, stderr) = harness.cli(&[
        "resolve",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        "demo",
        "--layout",
        &layout,
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let events = json_events(&stdout);
    assert_eq!(last_result(&events)["data"]["unit"]["game"], "demo");
}

#[test]
fn the_default_layout_still_works() {
    let harness = Harness::new("layout-default");
    let rom = harness.write_rom("demo", FIXTURE_ROM);
    let (code, stdout, _) = harness.cli(&[
        "resolve",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        "demo",
        "--rom",
        rom.to_str().unwrap(),
        "--layout",
        "linkslot",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout}");
}

#[test]
fn an_absolute_root_is_refused() {
    let harness = Harness::new("layout-bad");
    let path = harness.root.join("bad-layout.json");
    std::fs::write(&path, r#"{"states_root":"/absolute"}"#).unwrap();
    let rom = harness.write_rom("demo", FIXTURE_ROM);
    let (code, stdout, _) = harness.cli(&[
        "resolve",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        "demo",
        "--rom",
        rom.to_str().unwrap(),
        "--layout",
        path.to_str().unwrap(),
    ]);
    assert_eq!(code, 3, "{stdout}");
    assert!(stdout.contains("LINKSLOT_ERROR=config"), "{stdout}");
}
