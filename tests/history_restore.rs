//! CLI-level history listing and restore-as-new-version for direct WebDAV.

mod support;

use linksave::meta::Meta;
use linksave::output::{Outcome, Reporter, ResultKind};
use linksave::sync::{
    export_local_conflicts, history, restore, restore_local, PullOptions, PushOptions,
};
use linksave::unit::Kind;
use support::*;

fn run_history(harness: &Harness) -> Outcome {
    let unit = harness.unit();
    let mut stdout: Vec<u8> = Vec::new();
    let mut stderr: Vec<u8> = Vec::new();
    let mut reporter = Reporter::new(&harness.root, true, &mut stdout, &mut stderr);
    let outcome = history(&harness.ctx, &harness.config, &unit, None, &mut reporter);
    reporter.finish(&outcome);
    outcome
}

fn run_restore(harness: &Harness, snapshot: &str) -> Outcome {
    let unit = harness.unit();
    let mut stdout: Vec<u8> = Vec::new();
    let mut stderr: Vec<u8> = Vec::new();
    let mut reporter = Reporter::new(&harness.root, true, &mut stdout, &mut stderr);
    let outcome = restore(
        &harness.ctx,
        &harness.config,
        &unit,
        Some(Kind::State),
        snapshot,
        &mut reporter,
    );
    reporter.finish(&outcome);
    outcome
}

fn run_restore_local(harness: &Harness, snapshot: &str, kind: Option<Kind>) -> Outcome {
    let unit = harness.unit();
    let mut stdout: Vec<u8> = Vec::new();
    let mut stderr: Vec<u8> = Vec::new();
    let mut reporter = Reporter::new(&harness.root, true, &mut stdout, &mut stderr);
    let outcome = restore_local(
        &harness.ctx,
        &harness.config,
        &unit,
        kind,
        snapshot,
        &mut reporter,
    );
    reporter.finish(&outcome);
    outcome
}

#[test]
fn history_lists_snapshots_and_restore_publishes_new_version() {
    let harness = Harness::new("history-restore");
    let unit = harness.unit();
    harness.seed_local(&unit, &[("resume.state", b"v1".as_slice())]);
    let first = harness.push(PushOptions::default());
    assert_eq!(first.outcome.result(), ResultKind::Ok, "{}", first.stderr);
    harness.seed_local(&unit, &[("resume.state", b"v2".as_slice())]);
    let second = harness.push(PushOptions::default());
    assert_eq!(second.outcome.result(), ResultKind::Ok, "{}", second.stderr);
    assert_eq!(second.outcome.version(), Some(2));

    let listed = run_history(&harness);
    assert_eq!(listed.result(), ResultKind::Ok);
    let entries = listed.data().unwrap()["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "entries: {entries:?}");
    assert_eq!(entries[0]["kind"], "history");
    assert_eq!(entries[0]["version"], 1);
    assert_eq!(entries[0]["complete"], true);
    assert_eq!(entries[0]["recoverable"], true);
    let snapshot = entries[0]["name"].as_str().unwrap().to_string();

    let restored = run_restore(&harness, &snapshot);
    assert_eq!(
        restored.result(),
        ResultKind::Ok,
        "restore detail: {}",
        restored.detail()
    );
    assert_eq!(restored.version(), Some(3));
    let meta = Meta::parse(
        &harness
            .dav
            .file(&harness.remote_meta_path(&unit))
            .expect("remote meta"),
    )
    .unwrap();
    assert_eq!(meta.version, 3);
    assert_eq!(meta.previous_version, Some(2));
    assert_eq!(
        harness
            .dav
            .file(&harness.remote_path(&unit, "resume.state"))
            .unwrap(),
        b"v1"
    );
    // The pre-restore v2 was also saved as history before publishing v1.
    let after = run_history(&harness);
    let entries = after.data().unwrap()["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "entries after restore: {entries:?}");
    assert!(entries.iter().any(|entry| entry["version"] == 2));
    assert!(entries.iter().any(|entry| entry["version"] == 1));
    assert_eq!(harness.load_cache(&unit).cache.unwrap().version, 3);
}

#[test]
fn history_includes_verified_local_conflict_copy() {
    let harness = Harness::new("history-local-conflict");
    let unit = harness.unit();
    harness.write_local_sav(&unit, "sav", b"dirty-local");
    harness.seed_remote_sav(&unit, b"remote-sram", 2, "other-dev");
    let pulled = harness.pull_sav(PullOptions::default());
    assert_eq!(pulled.outcome.result(), ResultKind::Ok, "{}", pulled.stderr);

    let listed = run_history(&harness);
    assert_eq!(listed.result(), ResultKind::Ok);
    let entries = listed.data().unwrap()["entries"].as_array().unwrap();
    let local: Vec<&serde_json::Value> = entries
        .iter()
        .filter(|entry| entry["source"] == "local")
        .collect();
    assert_eq!(local.len(), 1, "entries: {entries:?}");
    assert_eq!(local[0]["unit"], "sav");
    assert_eq!(local[0]["kind"], "local_conflict");
    assert_eq!(local[0]["complete"], true);
    assert_eq!(local[0]["recoverable"], true);
    assert_eq!(local[0]["restore_supported"], true);

    let local_path = local[0]["name"].as_str().unwrap();
    let restored = run_restore_local(&harness, local_path, Some(Kind::Sav));
    assert_eq!(
        restored.result(),
        ResultKind::Ok,
        "restore detail: {}",
        restored.detail()
    );
    assert_eq!(harness.local_sav(&unit).unwrap(), b"dirty-local");
    // Restoring overwrote the pulled remote-sram local file, so it was kept as
    // another conflict copy; both local copies remain visible.
    let after = run_history(&harness);
    let entries = after.data().unwrap()["entries"].as_array().unwrap();
    let local_after = entries
        .iter()
        .filter(|entry| entry["source"] == "local")
        .count();
    assert_eq!(local_after, 2, "entries after local restore: {entries:?}");
}

#[test]
fn local_state_conflict_restore_replaces_active_and_preserves_current() {
    let harness = Harness::new("local-state-restore");
    let unit = harness.unit();
    let state_file = "2026-10-20_10-00-00.state";
    harness.seed_local(
        &unit,
        &[
            ("resume.state", b"old-resume".as_slice()),
            (state_file, b"old-ring".as_slice()),
        ],
    );
    let unit_dir = harness.unit_dir(&unit);
    let parent = unit_dir.parent().unwrap();
    let names = vec!["resume.state".to_string(), state_file.to_string()];
    let conflict = linksave::store::conflict_copy(&unit_dir, parent, GAME, &names).unwrap();
    // Simulate newer local activity: changed resume + an extra ring file.
    harness.seed_local(
        &unit,
        &[
            ("resume.state", b"new-resume".as_slice()),
            (state_file, b"new-ring".as_slice()),
            ("2026-10-21_11-00-00.state", b"extra-new".as_slice()),
        ],
    );
    let restored = run_restore_local(&harness, conflict.to_str().unwrap(), Some(Kind::State));
    assert_eq!(
        restored.result(),
        ResultKind::Ok,
        "restore detail: {}",
        restored.detail()
    );
    assert_eq!(
        harness.local_file(&unit, "resume.state").unwrap(),
        b"old-resume"
    );
    assert_eq!(harness.local_file(&unit, state_file).unwrap(), b"old-ring");
    assert!(
        harness
            .local_file(&unit, "2026-10-21_11-00-00.state")
            .is_none(),
        "newer extra ring file should not remain after exact snapshot restore"
    );
    // The pre-restore active unit was preserved as another local conflict dir.
    let listed = run_history(&harness);
    let entries = listed.data().unwrap()["entries"].as_array().unwrap();
    let locals: Vec<&serde_json::Value> = entries
        .iter()
        .filter(|entry| entry["source"] == "local" && entry["unit"] == "state")
        .collect();
    assert_eq!(locals.len(), 2, "entries after state restore: {entries:?}");
    assert_eq!(locals[0]["restore_supported"], true);
}

#[test]
fn conflicts_export_writes_verified_portable_tar_pack() {
    let harness = Harness::new("conflicts-export");
    let unit = harness.unit();
    let state_file = "2026-10-20_10-00-00.state";
    harness.seed_local(
        &unit,
        &[
            ("resume.state", b"export-resume".as_slice()),
            (state_file, b"export-ring".as_slice()),
        ],
    );
    let unit_dir = harness.unit_dir(&unit);
    let parent = unit_dir.parent().unwrap();
    let names = vec!["resume.state".to_string(), state_file.to_string()];
    let _ = linksave::store::conflict_copy(&unit_dir, parent, GAME, &names).unwrap();
    let out = harness.root.join("local-conflicts.tar");
    let mut stdout: Vec<u8> = Vec::new();
    let mut stderr: Vec<u8> = Vec::new();
    let mut reporter = Reporter::new(&harness.root, true, &mut stdout, &mut stderr);
    let outcome = export_local_conflicts(
        &harness.ctx,
        &harness.config,
        &unit,
        Some(Kind::State),
        &out,
        &mut reporter,
    );
    reporter.finish(&outcome);
    assert_eq!(
        outcome.result(),
        ResultKind::Ok,
        "detail: {}",
        outcome.detail()
    );
    assert_eq!(outcome.data().unwrap()["entries"], 1);
    let archive = std::fs::read(&out).unwrap();
    let name = String::from_utf8_lossy(&archive[..100])
        .trim_end_matches('\0')
        .trim()
        .to_string();
    assert_eq!(name, "manifest.json");
    let size_text = String::from_utf8_lossy(&archive[124..136]);
    let size =
        usize::from_str_radix(size_text.trim_matches(|c: char| c == '\0' || c == ' '), 8).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&archive[512..512 + size]).unwrap();
    assert_eq!(manifest["kind"], "linksave-local-conflicts-pack");
    assert_eq!(manifest["platform"], "GBA");
    assert_eq!(manifest["game"], GAME);
    assert_eq!(manifest["entries"][0]["unit"], "state");
    assert_eq!(manifest["entries"][0]["files"].as_array().unwrap().len(), 2);
    assert!(archive
        .windows(b"export-resume".len())
        .any(|w| w == b"export-resume"));
}
