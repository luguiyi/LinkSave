//! Cloud active-unit verification: clean units pass, corrupted bytes fail.

mod support;

use linksave::output::{Outcome, Reporter, ResultKind};
use linksave::sync::{verify, PushOptions};
use linksave::unit::Kind;
use support::*;

fn run_verify(harness: &Harness, only: Option<Kind>) -> (Outcome, String) {
    let unit = harness.unit();
    let mut stdout: Vec<u8> = Vec::new();
    let mut stderr: Vec<u8> = Vec::new();
    let outcome = {
        let mut reporter = Reporter::new(&harness.root, true, &mut stdout, &mut stderr);
        let outcome = verify(&harness.ctx, &harness.config, &unit, only, &mut reporter);
        reporter.finish(&outcome);
        outcome
    };
    (outcome, String::from_utf8_lossy(&stderr).to_string())
}

#[test]
fn verify_passes_for_clean_cloud_and_detects_same_length_corruption() {
    let harness = Harness::new("verify-sav");
    let unit = harness.unit();
    harness.write_local_sav(&unit, "sav", b"good");
    let pushed = harness.push_sav(PushOptions::default());
    assert_eq!(pushed.outcome.result(), ResultKind::Ok, "{}", pushed.stderr);

    let (outcome, stderr) = run_verify(&harness, Some(Kind::Sav));
    assert_eq!(outcome.result(), ResultKind::Ok, "{stderr}");
    let data = outcome.data().expect("verify data");
    assert_eq!(data["healthy"], true);
    assert_eq!(data["checked_units"], 1);
    assert_eq!(data["checked_files"], 1);
    assert_eq!(data["issue_count"], 0);

    let remote_sav = harness.remote_game_sav_path(&unit);
    harness.dav.insert_file(&remote_sav, b"evil");
    let (outcome, _) = run_verify(&harness, Some(Kind::Sav));
    assert_eq!(outcome.result(), ResultKind::Error);
    assert_eq!(outcome.error_kind(), linksave::ErrorKind::Verify);
    let data = outcome.data().expect("verify failure data");
    assert_eq!(data["healthy"], false);
    assert_eq!(data["issue_count"], 1);
    assert_eq!(data["issues"][0]["unit"], "sav");
    assert_eq!(data["issues"][0]["file"], format!("{GAME}.sav"));
    assert_eq!(data["issues"][0]["code"], "integrity_mismatch");
}
