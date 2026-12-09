//! Save-state identity lanes: shared by `--core-build`, private by caller.
//!
//! Save states are only loadable by the core build that wrote them. Callers
//! that declare a build share a lane with that build; callers that do not get
//! a private lane (per profile, or an explicit `--caller`), so different
//! builds/frontends never overwrite each other. The battery save stays
//! core-free.

mod support;

use linksave::meta::Meta;
use linksave::unit::{self, Unit};
use serde_json::Value;
use support::*;

fn last_result(stdout: &str) -> Value {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["event"] == "result")
        .last()
        .expect("one result event")
}

fn state_args<'a>() -> Vec<&'a str> {
    vec!["--platform", "GBA", "--emulator", "mgba", "--game", GAME]
}

#[test]
fn state_sync_without_core_build_uses_a_private_default_lane() {
    let harness = Harness::new("state-format-private-default");
    let unit = harness.unit();
    harness.seed_local(&unit, &[("resume.state", b"local-state".as_slice())]);
    harness.write_local_sav(&unit, "sav", b"battery");
    let private = unit.clone().with_private_caller("linkslot").unwrap();

    let mut args = vec!["sync"];
    args.extend(state_args());
    let (code, stdout, stderr) = harness.cli_raw(&args);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    let contract = parse_contract(&stdout);
    assert_eq!(
        contract_value(&contract, "LINKSLOT_RESULT"),
        Some("ok"),
        "{stdout}"
    );
    let meta = Meta::parse(
        &harness
            .dav
            .file(&harness.remote_meta_path(&private))
            .expect("private lane meta"),
    )
    .unwrap();
    let format = meta.state_format.as_ref().expect("private identity");
    assert!(format.is_private());
    assert_eq!(format.caller(), Some("linkslot"));
    assert!(harness
        .dav
        .has_file(&harness.remote_path(&private, "resume.state")));
    assert!(harness.dav.has_file(&harness.remote_game_sav_path(&unit)));
    // The default lane is private: the shared build lane is untouched.
    assert!(!harness
        .dav
        .has_file(&harness.remote_path(&unit, "resume.state")));
}

#[test]
fn explicit_callers_get_private_lanes() {
    let harness = Harness::new("state-format-callers");
    let base = harness.unit();
    harness.seed_local(&base, &[("resume.state", b"caller-state".as_slice())]);
    let alice = base.clone().with_private_caller("alice").unwrap();
    let bob = base.clone().with_private_caller("bob").unwrap();

    let mut args = vec!["push", "--caller", "alice"];
    args.extend(state_args());
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(harness
        .dav
        .has_file(&harness.remote_path(&alice, "resume.state")));

    // Simulate another device/frontend with another caller id.
    std::fs::remove_dir_all(linksave::cache::cache_dir(&harness.root)).unwrap();
    let mut args = vec!["push", "--caller", "bob"];
    args.extend(state_args());
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(harness
        .dav
        .has_file(&harness.remote_path(&bob, "resume.state")));
    assert!(harness
        .dav
        .has_file(&harness.remote_path(&alice, "resume.state")));
    assert_ne!(
        harness.remote_unit_dir(&alice),
        harness.remote_unit_dir(&bob)
    );

    // The same caller id resolves to the same lane (sharing is opt-in).
    let alice_again = base.clone().with_private_caller("alice").unwrap();
    assert_eq!(
        harness.remote_unit_dir(&alice),
        harness.remote_unit_dir(&alice_again)
    );
}

#[test]
fn only_sav_does_not_need_a_core_build() {
    let harness = Harness::new("state-format-only-sav");
    let unit = harness.unit();
    harness.seed_local(&unit, &[("resume.state", b"local-state".as_slice())]);
    harness.write_local_sav(&unit, "sav", b"battery");

    let mut args = vec!["sync", "--only", "sav"];
    args.extend(state_args());
    let (code, stdout, stderr) = harness.cli_raw(&args);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(harness.dav.has_file(&harness.remote_game_sav_path(&unit)));
    assert!(!harness
        .dav
        .has_file(&harness.remote_path(&unit, "resume.state")));
}

#[test]
fn same_core_build_shares_the_lane_and_another_build_gets_its_own() {
    let harness = Harness::new("state-format-lanes");
    let base = harness.unit();
    harness.seed_local(&base, &[("resume.state", b"lane-state".as_slice())]);
    let unit_a = base.clone().with_state_format("build-a").unwrap();
    let unit_b = base.clone().with_state_format("build-b").unwrap();

    let mut args = vec!["push", "--core-build", "build-a"];
    args.extend(state_args());
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(harness
        .dav
        .has_file(&harness.remote_path(&unit_a, "resume.state")));
    let meta_a = Meta::parse(
        &harness
            .dav
            .file(&harness.remote_meta_path(&unit_a))
            .expect("lane A meta"),
    )
    .unwrap();
    assert_eq!(
        meta_a.state_format.as_ref().unwrap().build(),
        Some("build-a")
    );
    assert_eq!(meta_a.core.as_deref(), unit::state_core(&unit_a).as_deref());

    // The same build is an ordinary no-op sync on the same lane.
    let mut args = vec!["sync", "--core-build", "build-a"];
    args.extend(state_args());
    let (code, stdout, _) = harness.cli(&args);
    assert_eq!(code, 0, "{stdout}");
    let contract = parse_contract(&stdout);
    assert_eq!(
        contract_value(&contract, "LINKSLOT_RESULT"),
        Some("noop"),
        "{stdout}"
    );

    // Another device with another build has no cache but the same local bytes;
    // it gets its own lane and leaves lane A untouched.
    std::fs::remove_dir_all(linksave::cache::cache_dir(&harness.root)).unwrap();
    let mut args = vec!["push", "--core-build", "build-b"];
    args.extend(state_args());
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(harness
        .dav
        .has_file(&harness.remote_path(&unit_b, "resume.state")));
    assert!(harness
        .dav
        .has_file(&harness.remote_path(&unit_a, "resume.state")));
    assert_ne!(
        harness.remote_unit_dir(&unit_a),
        harness.remote_unit_dir(&unit_b)
    );
    let meta_b = Meta::parse(
        &harness
            .dav
            .file(&harness.remote_meta_path(&unit_b))
            .expect("lane B meta"),
    )
    .unwrap();
    assert_eq!(
        meta_b.state_format.as_ref().unwrap().build(),
        Some("build-b")
    );
}

#[test]
fn a_build_switch_does_not_relabel_the_old_local_state() {
    let harness = Harness::new("state-format-switch");
    let base = harness.unit();
    harness.seed_local(&base, &[("resume.state", b"old-build-state".as_slice())]);
    let unit_a = base.clone().with_state_format("build-a").unwrap();
    let unit_b = base.clone().with_state_format("build-b").unwrap();

    let mut args = vec!["push", "--core-build", "build-a"];
    args.extend(state_args());
    let (code, _, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "{stderr}");

    // Same local bytes, new build: refuse to label them as build-b.
    let mut args = vec!["sync", "--core-build", "build-b"];
    args.extend(state_args());
    let (code, stdout, _) = harness.cli(&args);
    assert_eq!(code, 2, "{stdout}");
    let contract = parse_contract(&stdout);
    assert_eq!(
        contract_value(&contract, "LINKSLOT_ERROR"),
        Some("state-format"),
        "{stdout}"
    );
    assert!(!harness
        .dav
        .has_file(&harness.remote_path(&unit_b, "resume.state")));

    // An explicit migration is allowed.
    let mut args = vec!["sync", "--core-build", "build-b", "--resolve", "upload"];
    args.extend(state_args());
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(harness
        .dav
        .has_file(&harness.remote_path(&unit_b, "resume.state")));
    assert!(harness
        .dav
        .has_file(&harness.remote_path(&unit_a, "resume.state")));
}

#[test]
fn a_legacy_state_lane_is_imported_then_migrated() {
    let harness = Harness::new("state-format-legacy");
    let current = harness.unit().with_state_format("new-build").unwrap();
    let legacy = Unit::new("GBA", "mgba", GAME)
        .unwrap()
        .with_rom_sha256(current.rom_sha256.as_deref().unwrap())
        .unwrap();
    harness.seed_remote(
        &legacy,
        &[("resume.state", b"legacy-state".as_slice())],
        3,
        "old-dev",
    );

    let mut args = vec!["sync", "--core-build", "new-build"];
    args.extend(state_args());
    let (code, stdout, _) = harness.cli(&args);
    assert_eq!(code, 2, "{stdout}");
    assert_eq!(
        contract_value(&parse_contract(&stdout), "LINKSLOT_ERROR"),
        Some("state-format"),
        "{stdout}"
    );
    assert!(!harness
        .dav
        .has_file(&harness.remote_path(&current, "resume.state")));

    // Explicit import: only the local side is written.
    let mut args = vec!["sync", "--core-build", "new-build", "--resolve", "download"];
    args.extend(state_args());
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert_eq!(
        std::fs::read(harness.unit_dir(&current).join("resume.state")).unwrap(),
        b"legacy-state"
    );
    assert!(!harness
        .dav
        .has_file(&harness.remote_path(&current, "resume.state")));

    // The next sync finishes the migration by creating the versioned lane.
    let mut args = vec!["sync", "--core-build", "new-build"];
    args.extend(state_args());
    let (code, stdout, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "stdout: {stdout}\nstderr: {stderr}");
    assert!(harness
        .dav
        .has_file(&harness.remote_path(&current, "resume.state")));
    let meta = Meta::parse(
        &harness
            .dav
            .file(&harness.remote_meta_path(&current))
            .expect("versioned meta"),
    )
    .unwrap();
    assert_eq!(
        meta.state_format.as_ref().unwrap().build(),
        Some("new-build")
    );
    // The legacy lane is kept as an archive.
    assert!(harness
        .dav
        .has_file(&harness.remote_path(&legacy, "resume.state")));
}

#[test]
fn status_reports_the_state_mode_and_compatibility() {
    let harness = Harness::new("state-format-status");
    let unit = harness.unit().with_state_format("build-a").unwrap();
    harness.seed_local(&unit, &[("resume.state", b"status-state".as_slice())]);

    // No --core-build: a private default lane is still syncable.
    let mut args = vec!["status", "--json"];
    args.extend(state_args());
    let (code, stdout, _) = harness.cli_raw(&args);
    assert_eq!(code, 0, "{stdout}");
    let data = last_result(&stdout)["data"].clone();
    assert_eq!(data["state"]["syncable"], true, "{data}");
    assert_eq!(data["state"]["compatible"], false, "{data}");
    assert_eq!(data["state"]["state_format"]["mode"], "private", "{data}");
    assert_eq!(
        data["state"]["state_format"]["caller"], "linkslot",
        "{data}"
    );

    // --core-build selects the shared lane.
    let mut args = vec!["status", "--core-build", "build-a", "--json"];
    args.extend(state_args());
    let (code, stdout, _) = harness.cli(&args);
    assert_eq!(code, 0, "{stdout}");
    let data = last_result(&stdout)["data"].clone();
    assert_eq!(data["state"]["syncable"], true, "{data}");
    assert_eq!(data["state"]["compatible"], false, "{data}");
    assert_eq!(data["state"]["state_format"]["mode"], "shared", "{data}");
    assert_eq!(data["state"]["state_format"]["build"], "build-a", "{data}");

    let mut args = vec!["push", "--core-build", "build-a"];
    args.extend(state_args());
    let (code, _, stderr) = harness.cli(&args);
    assert_eq!(code, 0, "{stderr}");

    let mut args = vec!["status", "--core-build", "build-a", "--json"];
    args.extend(state_args());
    let (code, stdout, _) = harness.cli(&args);
    assert_eq!(code, 0, "{stdout}");
    let data = last_result(&stdout)["data"].clone();
    assert_eq!(data["state"]["compatible"], true, "{data}");
    assert_eq!(
        data["state"]["cloud_state_format"]["build"], "build-a",
        "{data}"
    );
}
