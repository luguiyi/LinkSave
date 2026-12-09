//! Frontend profiles: `--profile`, `profile show|validate`, and the mapping
//! from a profile to platform/core validation + local paths.

mod support;

use std::path::{Path, PathBuf};

use serde_json::Value;
use support::Harness;

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "linksave-profile-it-{tag}-{}",
        linksave::util::unique_suffix()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn run(args: &[&str]) -> (i32, String, String) {
    let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let mut out: Vec<u8> = Vec::new();
    let mut err: Vec<u8> = Vec::new();
    let code = linksave::cli::execute(&owned, &mut out, &mut err);
    (
        code,
        String::from_utf8_lossy(&out).to_string(),
        String::from_utf8_lossy(&err).to_string(),
    )
}

fn last_json(stdout: &str) -> Value {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .last()
        .and_then(|line| serde_json::from_str(line).ok())
        .expect("one JSON result line")
}

fn write_profile(root: &Path, text: &str) -> PathBuf {
    let path = root.join("profile.json");
    std::fs::write(&path, text).unwrap();
    path
}

fn custom_profile() -> &'static str {
    r#"{
  "schema": "linksave/profile/1",
  "id": "demo",
  "platforms": [{"dir": "XYZ", "rom_ext": ["xyz"], "cores": ["mycore"]}],
  "roots": {"games": "roms", "states": "states", "saves": "saves"},
  "units": {
    "state": {
      "scope": "core",
      "local": "{states}/{platform}/{core}/{game}/",
      "cloud": "{platform}/{sha}/state/{scope}",
      "layout": "ring",
      "ring": {"max": 10}
    },
    "sav": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.srm",
      "cloud": "{platform}/{sha}/sav"
    }
  }
}"#
}

fn core_less_profile() -> &'static str {
    r#"{
  "schema": "linksave/profile/1",
  "id": "nocore",
  "platforms": [{"dir": "XYZ", "rom_ext": ["xyz"], "cores": []}],
  "roots": {"games": "roms", "states": "states", "saves": "saves"},
  "units": {
    "state": {
      "scope": "none",
      "local": "{states}/{platform}/{game}.state",
      "cloud": "{platform}/{sha}/state",
      "layout": "plain"
    },
    "sav": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.srm",
      "cloud": "{platform}/{sha}/sav"
    }
  }
}"#
}

fn patterned_ring_profile() -> &'static str {
    r#"{
  "schema": "linksave/profile/1",
  "id": "patterned",
  "platforms": [{"dir": "XYZ", "rom_ext": ["xyz"], "cores": ["mycore"]}],
  "roots": {"games": "roms", "states": "states", "saves": "saves"},
  "units": {
    "state": {
      "scope": "core",
      "local": "{states}/{platform}/{core}/{game}/",
      "cloud": "{platform}/{sha}/state/{scope}",
      "layout": "ring",
      "ring": {"max": 10},
      "files": {
        "match": ["resume.state", "*.state"],
        "primary": "resume.state",
        "thumbnail": ["*.png"]
      }
    },
    "sav": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.srm",
      "cloud": "{platform}/{sha}/sav"
    }
  }
}"#
}

fn label_profile() -> &'static str {
    r#"{
  "schema": "linksave/profile/1",
  "id": "labelled",
  "platforms": [{"dir": "XYZ", "rom_ext": ["xyz"], "cores": []}],
  "roots": {"games": "roms", "states": "states", "saves": "saves"},
  "units": {
    "state": {
      "scope": "label",
      "local": "{states}/{platform}/{label}/{game}/",
      "cloud": "{platform}/{sha}/state/{scope}",
      "layout": "ring",
      "ring": {"max": 10}
    },
    "sav": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.srm",
      "cloud": "{platform}/{sha}/sav"
    }
  }
}"#
}

fn cloud_mapped_profile() -> &'static str {
    r#"{
  "schema": "linksave/profile/1",
  "id": "cloudmap",
  "platforms": [{"dir": "xyz", "cloud": "XYZ", "rom_ext": ["xyz"], "cores": []}],
  "roots": {"games": "roms", "states": "states", "saves": "saves"},
  "units": {
    "state": {
      "scope": "none",
      "local": "{states}/{platform}/{game}.state",
      "cloud": "{platform}/{sha}/state",
      "layout": "plain"
    },
    "sav": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.srm",
      "cloud": "{platform}/{sha}/sav"
    }
  }
}"#
}

fn extra_unit_profile() -> &'static str {
    r#"{
  "schema": "linksave/profile/1",
  "id": "extras",
  "platforms": [{"dir": "XYZ", "rom_ext": ["xyz"], "cores": []}],
  "roots": {"games": "roms", "states": "states", "saves": "saves"},
  "units": {
    "state": {
      "scope": "none",
      "local": "{states}/{platform}/{game}.state",
      "cloud": "{platform}/{sha}/state",
      "layout": "plain"
    },
    "sav": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.srm",
      "cloud": "{platform}/{sha}/sav"
    },
    "cheats": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.cht",
      "cloud": "{platform}/{sha}/cheats",
      "files": {"match": ["*.cht"]}
    }
  }
}"#
}

fn multi_file_profile() -> &'static str {
    r#"{
  "schema": "linksave/profile/1",
  "id": "multifile",
  "platforms": [{"dir": "XYZ", "rom_ext": ["xyz"], "cores": []}],
  "roots": {"games": "roms", "states": "states", "saves": "saves"},
  "units": {
    "state": {
      "scope": "none",
      "local": "{states}/{platform}/{game}.state",
      "cloud": "{platform}/{sha}/state",
      "layout": "plain"
    },
    "sav": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.srm",
      "cloud": "{platform}/{sha}/sav"
    },
    "notes": {
      "scope": "none",
      "local": "{states}/{platform}/{game}.notes/",
      "cloud": "{platform}/{sha}/notes",
      "layout": "ring",
      "files": {"match": ["*.txt"], "thumbnail": ["*.png"]}
    }
  }
}"#
}

fn write_rom(root: &Path, name: &str) -> PathBuf {
    let dir = root.join("roms");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, b"profile integration ROM").unwrap();
    path
}

#[test]
fn the_default_profile_is_neutral_generic() {
    let root = temp_root("default-generic");
    let rom = write_rom(&root, "demo.gba");
    let (code, stdout, stderr) = run(&[
        "resolve",
        "--root",
        root.to_str().unwrap(),
        "--platform",
        "GBA",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let data = last_json(&stdout)["data"].clone();
    assert_eq!(data["profile"], "generic");
    assert_eq!(data["unit"]["emulator"], "");
    assert_eq!(
        PathBuf::from(data["local"]["state_dir"].as_str().unwrap()),
        root.join("states").join("GBA").join("Demo.state")
    );
    let game_dir = data["remote"]["game_dir"].as_str().unwrap();
    let state_dir = data["remote"]["state_dir"].as_str().unwrap();
    assert!(
        state_dir.starts_with(&format!("{game_dir}/state/private-")),
        "{state_dir}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn profile_show_reports_the_effective_builtin() {
    let (code, stdout, stderr) = run(&["profile", "show", "--json"]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let result = last_json(&stdout);
    assert_eq!(result["action"], "profile");
    assert_eq!(result["result"], "ok");
    assert_eq!(result["data"]["id"], "generic");
    assert_eq!(result["data"]["source"], "builtin:generic");
    assert_eq!(result["data"]["state_layout"], "plain");
    assert!(result["data"]["platforms"]
        .as_array()
        .unwrap()
        .iter()
        .any(|platform| platform["dir"] == "GBA"));
    assert!(result["data"]["units"].get("state").is_some());
}

#[test]
fn profile_show_reports_a_custom_profile() {
    let root = temp_root("show");
    let path = write_profile(&root, custom_profile());
    let (code, stdout, stderr) = run(&[
        "profile",
        "show",
        "--profile",
        path.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let result = last_json(&stdout);
    assert_eq!(result["data"]["id"], "demo");
    assert_eq!(result["data"]["source"], path.to_str().unwrap().to_string());
    assert_eq!(result["data"]["platforms"][0]["dir"], "XYZ");
    assert_eq!(result["data"]["state_layout"], "ring");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn resolve_uses_the_profile_tables_and_local_paths() {
    let root = temp_root("resolve");
    let profile = write_profile(&root, custom_profile());
    let rom = write_rom(&root, "demo.xyz");
    let (code, stdout, stderr) = run(&[
        "resolve",
        "--root",
        root.to_str().unwrap(),
        "--platform",
        "XYZ",
        "--emulator",
        "mycore",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let result = last_json(&stdout);
    assert_eq!(result["data"]["profile"], "demo");
    assert_eq!(result["data"]["unit"]["platform"], "XYZ");
    assert_eq!(
        PathBuf::from(result["data"]["local"]["state_dir"].as_str().unwrap()),
        root.join("states").join("XYZ").join("mycore").join("Demo")
    );
    assert_eq!(
        PathBuf::from(result["data"]["local"]["sav_path"].as_str().unwrap()),
        root.join("saves").join("XYZ").join("Demo.srm")
    );
    assert!(result["data"]["remote"]["game_dir"]
        .as_str()
        .unwrap()
        .starts_with("XYZ/"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_builtin_generic_profile_switches_to_single_file_states() {
    let root = temp_root("generic");
    let rom = write_rom(&root, "demo.gba");
    let (code, stdout, stderr) = run(&[
        "resolve",
        "--root",
        root.to_str().unwrap(),
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        "generic",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let result = last_json(&stdout);
    assert_eq!(
        PathBuf::from(result["data"]["local"]["state_dir"].as_str().unwrap()),
        root.join("states").join("GBA").join("Demo.state")
    );
    assert_eq!(result["data"]["profile"], "generic");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_profile_rejects_platforms_and_cores_it_does_not_declare() {
    let root = temp_root("reject");
    let profile = write_profile(&root, custom_profile());
    let rom = write_rom(&root, "demo.gba");
    let (code, stdout, stderr) = run(&[
        "resolve",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 3, "{stdout} {stderr}");
    assert!(stderr.contains("XYZ"), "{stderr}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn profile_validate_reports_valid_and_invalid_files() {
    let root = temp_root("validate");
    let good = write_profile(&root, custom_profile());
    let (code, stdout, stderr) = run(&["profile", "validate", good.to_str().unwrap(), "--json"]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert_eq!(last_json(&stdout)["data"]["id"], "demo");

    let bad = root.join("bad.json");
    std::fs::write(&bad, custom_profile().replace("linksave/profile/1", "x/1")).unwrap();
    let (code, stdout, stderr) = run(&["profile", "validate", bad.to_str().unwrap(), "--json"]);
    assert_eq!(code, 3, "{stdout} {stderr}");
    let result = last_json(&stdout);
    assert_eq!(result["action"], "profile");
    assert_eq!(result["result"], "error");
    let _ = std::fs::remove_dir_all(&root);
}

fn write_config_with_profile(root: &Path, profile_default: &str) {
    let dir = root.join("linksave/Config");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        format!(
            "[webdav]\nurl = \"http://127.0.0.1:9/dav\"\nremote_root = \"/linkSlot\"\n\
             username = \"u\"\npassword = \"p\"\n\n[profile]\ndefault = \"{profile_default}\"\n"
        ),
    )
    .unwrap();
}

#[test]
fn config_init_template_uses_storage_array_and_patches_it() {
    let root = temp_root("template-storage");
    let (code, stdout, stderr) =
        run(&["config", "init", "--root", root.to_str().unwrap(), "--json"]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let text = std::fs::read_to_string(root.join("linksave/Config/config.toml")).unwrap();
    assert!(text.contains("[[storage]]"), "{text}");
    assert!(text.contains("active = \"default\""), "{text}");

    let (code, stdout, stderr) = run(&[
        "config",
        "set",
        "--url",
        "http://127.0.0.1:9/dav",
        "--root",
        root.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let text = std::fs::read_to_string(root.join("linksave/Config/config.toml")).unwrap();
    assert!(text.contains("url = \"http://127.0.0.1:9/dav\""), "{text}");
    assert!(!text.contains("[webdav]"), "{text}");

    let (code, stdout, stderr) =
        run(&["config", "show", "--root", root.to_str().unwrap(), "--json"]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let data = last_json(&stdout)["data"].clone();
    assert_eq!(data["webdav"]["url"], "http://127.0.0.1:9/dav");
    assert_eq!(data["active"], "default");
    assert_eq!(data["storages"][0]["id"], "default");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn config_default_selects_the_profile_without_a_flag() {
    let root = temp_root("config-default");
    write_config_with_profile(&root, "generic");
    let rom = write_rom(&root, "demo.gba");
    let (code, stdout, stderr) = run(&[
        "resolve",
        "--root",
        root.to_str().unwrap(),
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let result = last_json(&stdout);
    assert_eq!(result["data"]["profile"], "generic");
    assert_eq!(
        PathBuf::from(result["data"]["local"]["state_dir"].as_str().unwrap()),
        root.join("states").join("GBA").join("Demo.state")
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn config_log_section_moves_the_log_file() {
    let root = temp_root("config-log");
    let dir = root.join("linksave/Config");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        "[webdav]\nurl = \"http://127.0.0.1:9/dav\"\n\n[log]\nfile = \"Logs/session.log\"\nlevel = \"debug\"\n",
    )
    .unwrap();
    // The config already exists, so `config init` is a noop with a result the
    // reporter writes at `ok` level.
    let (code, stdout, stderr) = run(&["config", "init", "--root", root.to_str().unwrap()]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let log = root.join("linksave/Logs/session.log");
    assert!(log.exists(), "configured log file was not created");
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("config result=noop"), "{text}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_core_less_profile_resolves_without_an_emulator() {
    let root = temp_root("nocore-resolve");
    let profile = write_profile(&root, core_less_profile());
    let rom = write_rom(&root, "demo.xyz");
    let (code, stdout, stderr) = run(&[
        "resolve",
        "--root",
        root.to_str().unwrap(),
        "--platform",
        "XYZ",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let result = last_json(&stdout);
    let data = &result["data"];
    assert_eq!(data["profile"], "nocore");
    assert_eq!(data["unit"]["emulator"], "");
    assert_eq!(
        PathBuf::from(data["local"]["state_dir"].as_str().unwrap()),
        root.join("states").join("XYZ").join("Demo.state")
    );
    assert_eq!(
        PathBuf::from(data["local"]["sav_path"].as_str().unwrap()),
        root.join("saves").join("XYZ").join("Demo.srm")
    );
    let game_dir = data["remote"]["game_dir"].as_str().unwrap();
    let state_dir = data["remote"]["state_dir"].as_str().unwrap();
    assert!(
        state_dir.starts_with(&format!("{game_dir}/state/private-")),
        "{state_dir}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

fn versioned_state_scope(core: &str, label: Option<&str>) -> String {
    let format = linksave::state_format::StateFormat::new(core, "test-build").unwrap();
    format.cloud_scope(label.unwrap_or(""))
}

#[test]
fn a_core_less_state_pushes_without_a_core_segment() {
    let harness = Harness::new("profile-nocore-push");
    let profile = harness.root.join("nocore.json");
    std::fs::write(&profile, core_less_profile()).unwrap();
    let rom = harness.root.join("demo.xyz");
    std::fs::write(&rom, b"core-less profile ROM").unwrap();
    let state = harness.root.join("states/XYZ/Demo.state");
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, b"state payload").unwrap();
    let sav = harness.root.join("saves/XYZ/Demo.srm");
    std::fs::create_dir_all(sav.parent().unwrap()).unwrap();
    std::fs::write(&sav, b"sav payload").unwrap();

    let (code, stdout, stderr) = harness.cli(&[
        "push",
        "--platform",
        "XYZ",
        "--emulator",
        "mycore",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let digest = linksave::hash::sha256_file(&rom).unwrap();
    let scope = versioned_state_scope("mycore", None);
    assert!(!scope.contains('@'), "core-less scope: {scope}");
    assert!(!scope.contains("mycore"), "core-less scope: {scope}");
    let cloud = format!("/linkSlot/XYZ/{digest}/state/{scope}");
    assert!(
        harness.dav.has_file(&format!("{cloud}/resume.state")),
        "missing cloud state file"
    );
    let meta = harness.dav.file(&format!("{cloud}/meta.json")).unwrap();
    let meta: Value = serde_json::from_slice(&meta).unwrap();
    assert_eq!(meta["core"], scope);
    assert_eq!(meta["state_format"]["core"], "mycore");
    assert_eq!(meta["state_format"]["build"], "test-build");

    // Another device (no local state/cache) can restore the same core-less
    // unit from the cloud.
    std::fs::remove_file(&state).unwrap();
    let _ = std::fs::remove_dir_all(harness.root.join("linkSlot/Config/cache"));
    let (code, stdout, stderr) = harness.cli(&[
        "sync",
        "--only",
        "state",
        "--platform",
        "XYZ",
        "--emulator",
        "mycore",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert_eq!(std::fs::read(&state).unwrap(), b"state payload");
}

#[test]
fn profile_file_patterns_filter_the_local_ring() {
    let root = temp_root("profile-patterns");
    let profile_path = write_profile(&root, patterned_ring_profile());
    let loaded = linksave::profile::Profile::load(profile_path.to_str().unwrap()).unwrap();
    linksave::profile::install(loaded);

    let dir = root.join("states/XYZ/mycore/Demo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("resume.state"), b"primary").unwrap();
    std::fs::write(dir.join("2026-10-20_10-00-00.state"), b"ring").unwrap();
    std::fs::write(dir.join("2026-10-20_10-00-00.png"), b"thumb").unwrap();
    std::fs::write(dir.join("notes.txt"), b"ignored").unwrap();

    let unit = linksave::unit::Unit::new("XYZ", "mycore", "Demo").unwrap();
    let scan = linksave::unit::scan(&root, &unit).unwrap();
    let names: Vec<&str> = scan.files.iter().map(|file| file.name.as_str()).collect();
    assert_eq!(
        names,
        ["2026-10-20_10-00-00.state", "resume.state"],
        "the profile whitelist excludes png/unknown files"
    );
    assert!(scan.has_resume);
    assert_eq!(scan.ring_count, 1);

    let whitelist = linksave::unit::whitelist_for(&linksave::unit::Kind::State);
    assert!(whitelist.allows("resume.state"));
    assert!(!whitelist.allows("2026-10-20_10-00-00.png"));
    assert!(!whitelist.allows("notes.txt"));

    let replaceable = linksave::unit::local_replaceable_files(&dir).unwrap();
    assert_eq!(
        replaceable
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["2026-10-20_10-00-00.state", "resume.state"]
    );

    linksave::profile::clear();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_label_profile_resolves_and_requires_the_label() {
    let root = temp_root("label-resolve");
    let profile = write_profile(&root, label_profile());
    let rom = write_rom(&root, "demo.xyz");
    let (code, stdout, stderr) = run(&[
        "resolve",
        "--root",
        root.to_str().unwrap(),
        "--platform",
        "XYZ",
        "--scope",
        "slot1",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let data = last_json(&stdout)["data"].clone();
    assert_eq!(data["profile"], "labelled");
    assert_eq!(data["unit"]["scope"], "slot1");
    assert_eq!(data["unit"]["emulator"], "");
    assert_eq!(
        PathBuf::from(data["local"]["state_dir"].as_str().unwrap()),
        root.join("states").join("XYZ").join("slot1").join("Demo")
    );
    let game_dir = data["remote"]["game_dir"].as_str().unwrap();
    let state_dir = data["remote"]["state_dir"].as_str().unwrap();
    assert!(
        state_dir.starts_with(&format!("{game_dir}/state/slot1@private-")),
        "{state_dir}"
    );

    // The same profile without `--label` is a configuration error.
    let (code, stdout, stderr) = run(&[
        "resolve",
        "--root",
        root.to_str().unwrap(),
        "--platform",
        "XYZ",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 3, "{stdout} {stderr}");
    assert!(stderr.contains("--scope"), "{stdout} {stderr}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_label_state_pushes_under_the_label_segment() {
    let harness = Harness::new("profile-label-push");
    let profile = harness.root.join("label.json");
    std::fs::write(&profile, label_profile()).unwrap();
    let rom = harness.root.join("demo.xyz");
    std::fs::write(&rom, b"label profile ROM").unwrap();
    let dir = harness.root.join("states/XYZ/slot1/Demo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("resume.state"), b"state payload").unwrap();

    let (code, stdout, stderr) = harness.cli(&[
        "push",
        "--platform",
        "XYZ",
        "--emulator",
        "mycore",
        "--scope",
        "slot1",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let digest = linksave::hash::sha256_file(&rom).unwrap();
    let scope = versioned_state_scope("mycore", Some("slot1"));
    let cloud = format!("/linkSlot/XYZ/{digest}/state/{scope}");
    assert!(
        harness.dav.has_file(&format!("{cloud}/resume.state")),
        "missing labelled cloud state file"
    );
    let meta = harness.dav.file(&format!("{cloud}/meta.json")).unwrap();
    let meta: Value = serde_json::from_slice(&meta).unwrap();
    assert_eq!(
        meta["core"], scope,
        "versioned label scope is stored in meta.core"
    );
    assert_eq!(meta["state_format"]["core"], "mycore");
    assert_eq!(meta["state_format"]["build"], "test-build");
}

#[test]
fn an_extra_unit_syncs_to_its_own_cloud_directory() {
    let harness = Harness::new("profile-extra-unit");
    let profile = harness.root.join("extras.json");
    std::fs::write(&profile, extra_unit_profile()).unwrap();
    let rom = harness.root.join("demo.xyz");
    std::fs::write(&rom, b"extra unit ROM").unwrap();
    let cheats = harness.root.join("saves/XYZ/Demo.cht");
    std::fs::create_dir_all(cheats.parent().unwrap()).unwrap();
    std::fs::write(&cheats, b"cheat payload").unwrap();

    let (code, stdout, stderr) = harness.cli(&[
        "resolve",
        "--platform",
        "XYZ",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let resolve_data = last_json(&stdout)["data"].clone();
    let cheats_unit = resolve_data["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|unit| unit["kind"] == "cheats")
        .expect("resolve must list the extra unit");
    assert!(cheats_unit["local"].as_str().unwrap().ends_with("Demo.cht"));
    assert!(cheats_unit["remote"].as_str().unwrap().ends_with("/cheats"));

    let (code, stdout, stderr) = harness.cli(&[
        "sync",
        "--only",
        "cheats",
        "--platform",
        "XYZ",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let digest = linksave::hash::sha256_file(&rom).unwrap();
    let cloud = format!("/linkSlot/XYZ/{digest}/cheats");
    assert!(
        harness.dav.has_file(&format!("{cloud}/Demo.cht")),
        "missing extra unit file"
    );
    let meta = harness.dav.file(&format!("{cloud}/meta.json")).unwrap();
    let meta: Value = serde_json::from_slice(&meta).unwrap();
    assert_eq!(meta["kind"], "cheats");
    assert!(meta["files"].get("Demo.cht").is_some(), "{meta}");
    let layout = harness.dav.file("/linkSlot/layout.json").unwrap();
    let layout: Value = serde_json::from_slice(&layout).unwrap();
    assert!(layout["units"]
        .as_array()
        .unwrap()
        .iter()
        .any(|u| u == "cheats"));

    // A fresh local side (no cache, no file) pulls the extra unit back.
    std::fs::remove_file(&cheats).unwrap();
    let _ = std::fs::remove_dir_all(harness.root.join("linkSlot/Config/cache"));
    let (code, stdout, stderr) = harness.cli(&[
        "sync",
        "--only",
        "cheats",
        "--platform",
        "XYZ",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert_eq!(std::fs::read(&cheats).unwrap(), b"cheat payload");
}

#[test]
fn a_multi_file_extra_unit_syncs_its_whitelist() {
    let harness = Harness::new("profile-multi-file");
    let profile = harness.root.join("multifile.json");
    std::fs::write(&profile, multi_file_profile()).unwrap();
    let rom = harness.root.join("demo.xyz");
    std::fs::write(&rom, b"multi file ROM").unwrap();
    let notes = harness.root.join("states/XYZ/Demo.notes");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(notes.join("a.txt"), b"alpha").unwrap();
    std::fs::write(notes.join("b.txt"), b"beta").unwrap();
    std::fs::write(notes.join("junk.log"), b"ignored").unwrap();

    let (code, stdout, stderr) = harness.cli(&[
        "sync",
        "--only",
        "notes",
        "--platform",
        "XYZ",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let digest = linksave::hash::sha256_file(&rom).unwrap();
    let cloud = format!("/linkSlot/XYZ/{digest}/notes");
    assert!(harness.dav.has_file(&format!("{cloud}/a.txt")));
    assert!(harness.dav.has_file(&format!("{cloud}/b.txt")));
    assert!(!harness.dav.has_file(&format!("{cloud}/junk.log")));
    let meta = harness.dav.file(&format!("{cloud}/meta.json")).unwrap();
    let meta: Value = serde_json::from_slice(&meta).unwrap();
    assert_eq!(meta["kind"], "notes");
    assert_eq!(meta["files"].as_object().unwrap().len(), 2);

    std::fs::remove_dir_all(&notes).unwrap();
    let _ = std::fs::remove_dir_all(harness.root.join("linkSlot/Config/cache"));
    let (code, stdout, stderr) = harness.cli(&[
        "sync",
        "--only",
        "notes",
        "--platform",
        "XYZ",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert_eq!(std::fs::read(notes.join("a.txt")).unwrap(), b"alpha");
    assert_eq!(std::fs::read(notes.join("b.txt")).unwrap(), b"beta");
    assert!(!notes.join("junk.log").exists());
}

#[test]
fn a_multi_file_extra_unit_supports_push_and_pull() {
    let harness = Harness::new("profile-multi-push-pull");
    let profile = harness.root.join("multifile.json");
    std::fs::write(&profile, multi_file_profile()).unwrap();
    let rom = harness.root.join("demo.xyz");
    std::fs::write(&rom, b"multi push ROM").unwrap();
    let notes = harness.root.join("states/XYZ/Demo.notes");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(notes.join("a.txt"), b"alpha").unwrap();
    std::fs::write(notes.join("b.txt"), b"beta").unwrap();
    std::fs::write(notes.join("junk.log"), b"ignored").unwrap();

    let (code, stdout, stderr) = harness.cli(&[
        "push",
        "--only",
        "notes",
        "--platform",
        "XYZ",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let digest = linksave::hash::sha256_file(&rom).unwrap();
    let cloud = format!("/linkSlot/XYZ/{digest}/notes");
    assert!(harness.dav.has_file(&format!("{cloud}/a.txt")));
    assert!(harness.dav.has_file(&format!("{cloud}/b.txt")));
    assert!(!harness.dav.has_file(&format!("{cloud}/junk.log")));

    std::fs::remove_dir_all(&notes).unwrap();
    let _ = std::fs::remove_dir_all(harness.root.join("linkSlot/Config/cache"));
    let (code, stdout, stderr) = harness.cli(&[
        "pull",
        "--only",
        "notes",
        "--platform",
        "XYZ",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert_eq!(std::fs::read(notes.join("a.txt")).unwrap(), b"alpha");
    assert_eq!(std::fs::read(notes.join("b.txt")).unwrap(), b"beta");
    assert!(!notes.join("junk.log").exists());
}

#[test]
fn extra_units_are_reachable_through_push_and_pull() {
    let harness = Harness::new("profile-extra-push-pull");
    let profile = harness.root.join("extras.json");
    std::fs::write(&profile, extra_unit_profile()).unwrap();
    let rom = harness.root.join("demo.xyz");
    std::fs::write(&rom, b"extra unit push ROM").unwrap();
    let cheats = harness.root.join("saves/XYZ/Demo.cht");
    std::fs::create_dir_all(cheats.parent().unwrap()).unwrap();
    std::fs::write(&cheats, b"push/pull payload").unwrap();

    let (code, stdout, stderr) = harness.cli(&[
        "push",
        "--only",
        "cheats",
        "--platform",
        "XYZ",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let digest = linksave::hash::sha256_file(&rom).unwrap();
    let cloud = format!("/linkSlot/XYZ/{digest}/cheats");
    assert!(harness.dav.has_file(&format!("{cloud}/Demo.cht")));

    std::fs::remove_file(&cheats).unwrap();
    let _ = std::fs::remove_dir_all(harness.root.join("linkSlot/Config/cache"));
    let (code, stdout, stderr) = harness.cli(&[
        "pull",
        "--only",
        "cheats",
        "--platform",
        "XYZ",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert_eq!(std::fs::read(&cheats).unwrap(), b"push/pull payload");
}

#[test]
fn a_platform_cloud_mapping_separates_local_and_remote_paths() {
    let root = temp_root("cloud-map");
    let profile = write_profile(&root, cloud_mapped_profile());
    let rom = write_rom(&root, "demo.xyz");
    let (code, stdout, stderr) = run(&[
        "resolve",
        "--root",
        root.to_str().unwrap(),
        "--platform",
        "xyz",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let data = last_json(&stdout)["data"].clone();
    assert_eq!(data["unit"]["platform"], "xyz");
    assert_eq!(
        PathBuf::from(data["local"]["state_dir"].as_str().unwrap()),
        root.join("states").join("xyz").join("Demo.state")
    );
    let digest = linksave::hash::sha256_file(&rom).unwrap();
    assert_eq!(
        data["remote"]["game_dir"].as_str().unwrap(),
        format!("XYZ/{digest}")
    );
    let state_dir = data["remote"]["state_dir"].as_str().unwrap();
    assert!(
        state_dir.starts_with(&format!("XYZ/{digest}/state/private-")),
        "{state_dir}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_cloud_mapped_platform_pushes_under_the_cloud_segment() {
    let harness = Harness::new("cloud-map-push");
    let profile = harness.root.join("cloudmap.json");
    std::fs::write(&profile, cloud_mapped_profile()).unwrap();
    let rom = harness.root.join("demo.xyz");
    std::fs::write(&rom, b"cloud mapped ROM").unwrap();
    let state = harness.root.join("states/xyz/Demo.state");
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, b"state payload").unwrap();

    let (code, stdout, stderr) = harness.cli(&[
        "push",
        "--platform",
        "xyz",
        "--emulator",
        "mycore",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--profile",
        profile.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let digest = linksave::hash::sha256_file(&rom).unwrap();
    let scope = versioned_state_scope("mycore", None);
    let cloud = format!("/linkSlot/XYZ/{digest}/state/{scope}");
    assert!(
        harness.dav.has_file(&format!("{cloud}/resume.state")),
        "missing cloud state file"
    );
    let meta = harness.dav.file(&format!("{cloud}/meta.json")).unwrap();
    let meta: Value = serde_json::from_slice(&meta).unwrap();
    assert_eq!(meta["unit"]["platform"], "XYZ");
    assert_eq!(meta["state_format"]["core"], "mycore");
}

#[test]
fn resolve_accepts_a_supplied_rom_digest_without_the_file() {
    let root = temp_root("rom-digest");
    let digest = "a".repeat(64);
    let (code, stdout, stderr) = run(&[
        "resolve",
        "--root",
        root.to_str().unwrap(),
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        "Demo",
        "--rom-sha256",
        &digest,
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let data = last_json(&stdout)["data"].clone();
    assert_eq!(data["unit"]["rom_sha256"], digest);
    assert_eq!(
        data["remote"]["game_dir"].as_str().unwrap(),
        format!("GBA/{digest}")
    );

    let (code, stdout, stderr) = run(&[
        "resolve",
        "--root",
        root.to_str().unwrap(),
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        "Demo",
        "--rom-sha256",
        "not-a-digest",
        "--json",
    ]);
    assert_eq!(code, 3, "{stdout} {stderr}");
    assert!(stderr.contains("SHA-256"), "{stdout} {stderr}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rom_and_rom_digest_are_mutually_exclusive() {
    let root = temp_root("rom-digest-both");
    let rom = write_rom(&root, "demo.gba");
    let digest = "a".repeat(64);
    let (code, stdout, stderr) = run(&[
        "resolve",
        "--root",
        root.to_str().unwrap(),
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        "Demo",
        "--rom",
        rom.to_str().unwrap(),
        "--rom-sha256",
        &digest,
        "--json",
    ]);
    assert_eq!(code, 3, "{stdout} {stderr}");
    assert!(stderr.contains("二选一"), "{stdout} {stderr}");
    let _ = std::fs::remove_dir_all(&root);
}
