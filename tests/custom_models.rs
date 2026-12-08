//! `--models-file`: a frontend can bring its own platform/core table.

mod support;

use serde_json::{json, Value};
use support::*;

const MODELS: &str = r#"{
    "platforms": [
        {"dir": "XYZ", "rom_ext": ["xyz"], "cores": ["mycore"]}
    ],
    "cores": [
        {"id": "mycore", "machines": ["XYZ"]}
    ]
}"#;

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

/// Parse failures (wrong platform, bad models file) still use the legacy line
/// protocol because `--json` is only honoured after a successful parse.
fn assert_config_error(stdout: &str) {
    assert!(
        stdout.contains("LINKSLOT_ERROR=config"),
        "expected a config error, got: {stdout}"
    );
}

fn write_models(harness: &Harness) -> String {
    let path = harness.root.join("models.json");
    std::fs::write(&path, MODELS).unwrap();
    path.to_string_lossy().to_string()
}

#[test]
fn a_custom_platform_needs_the_models_file() {
    let harness = Harness::new("models-custom");
    let models = write_models(&harness);
    let rom = harness.write_rom("demo", b"custom rom");
    let base = [
        "resolve",
        "--platform",
        "XYZ",
        "--emulator",
        "mycore",
        "--game",
        "demo",
        "--rom",
        rom.to_str().unwrap(),
        "--json",
    ];

    let mut args = base.to_vec();
    args.extend(["--models-file", &models]);
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["data"]["models_source"], "custom");
    assert_eq!(result["data"]["unit"]["platform"], "XYZ");
    assert_eq!(result["data"]["unit"]["emulator"], "mycore");

    // Without the file the built-in table refuses the platform.
    let (code, stdout, _) = harness.cli(&base);
    assert_eq!(code, 3, "{stdout}");
    assert_config_error(&stdout);
}

#[test]
fn the_models_file_rejects_pairs_it_does_not_declare() {
    let harness = Harness::new("models-bad-pair");
    let models = write_models(&harness);
    let rom = harness.write_rom("demo", b"custom rom");
    let (code, stdout, _) = harness.cli(&[
        "resolve",
        "--platform",
        "XYZ",
        "--emulator",
        "mgba",
        "--game",
        "demo",
        "--rom",
        rom.to_str().unwrap(),
        "--models-file",
        &models,
        "--json",
    ]);
    assert_eq!(code, 3, "{stdout}");
    assert_config_error(&stdout);
    assert!(
        stdout.contains("XYZ") || stdout.contains("mycore"),
        "detail should name the pair: {stdout}"
    );
}

#[test]
fn custom_rom_extensions_drive_discovery() {
    let harness = Harness::new("models-rom-ext");
    let models = write_models(&harness);
    // The ROM lives under the custom platform directory; only the custom
    // extension list can find it.
    let dir = harness.root.join("Games").join("XYZ");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("demo.xyz"), b"custom rom").unwrap();

    let (code, stdout, stderr) = harness.cli(&[
        "resolve",
        "--platform",
        "XYZ",
        "--emulator",
        "mycore",
        "--game",
        "demo",
        "--models-file",
        &models,
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let events = json_events(&stdout);
    let result = last_result(&events);
    assert_eq!(result["data"]["unit"]["platform"], "XYZ");
    assert!(result["data"]["unit"]["rom_sha256"].as_str().unwrap().len() == 64);
}

#[test]
fn version_advertises_custom_models() {
    let harness = Harness::new("models-version");
    let (code, stdout, _) = harness.cli(&["version", "--json"]);
    assert_eq!(code, 0);
    let events = json_events(&stdout);
    let result = last_result(&events);
    let features = result["features"].as_array().unwrap();
    assert!(features.iter().any(|value| value == "custom-models"));
}

#[test]
fn an_invalid_models_file_is_a_config_error() {
    let harness = Harness::new("models-invalid");
    let path = harness.root.join("bad-models.json");
    std::fs::write(
        &path,
        json!({"platforms": [{"dir": "../escape"}]}).to_string(),
    )
    .unwrap();
    let rom = harness.write_rom("demo", b"rom");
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
        "--models-file",
        path.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 3, "{stdout}");
    assert_config_error(&stdout);
}
