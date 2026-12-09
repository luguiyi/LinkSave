//! Decoupled runtime knobs: paths, logging and identity.
//!
//! The defaults still reproduce the linkSlot card layout and identity; these
//! tests pin the opt-in overrides that let any frontend inject its own values.

mod support;

use std::path::PathBuf;

use support::Harness;

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "linksave-decouple-{tag}-{}",
        linksave::util::unique_suffix()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// In-process CLI run, same entry point `main` uses.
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

#[test]
fn version_advertises_the_new_controls() {
    let (code, stdout, _) = run(&["version", "--json"]);
    assert_eq!(code, 0);
    let result: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    let features = result["features"].as_array().unwrap();
    for feature in ["data-dir", "log-control"] {
        assert!(
            features.iter().any(|value| value == feature),
            "missing feature {feature}: {features:?}"
        );
    }
}

#[test]
fn default_private_paths_stay_in_the_neutral_namespace() {
    let root = temp_root("default");
    let logged = root.join("linksave/Logs/linksave.log");
    let (code, stdout, stderr) = run(&["config", "init", "--root", root.to_str().unwrap()]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert!(root.join("linksave/Config/config.toml").exists());
    assert!(logged.exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_relative_data_dir_moves_config_cache_lock_and_logs() {
    let root = temp_root("data-dir");
    let (code, stdout, stderr) = run(&[
        "config",
        "init",
        "--root",
        root.to_str().unwrap(),
        "--data-dir",
        "myApp",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert!(root.join("myApp/Config/config.toml").exists());
    assert!(root.join("myApp/Logs/linksave.log").exists());
    assert!(!root.join("linksave/Config/config.toml").exists());
    assert!(!root.join("linksave/Logs").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_absolute_data_dir_is_used_verbatim() {
    let root = temp_root("abs-root");
    let elsewhere = temp_root("abs-data");
    let (code, stdout, stderr) = run(&[
        "config",
        "init",
        "--root",
        root.to_str().unwrap(),
        "--data-dir",
        elsewhere.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert!(elsewhere.join("Config/config.toml").exists());
    assert!(!root.join("linksave/Config/config.toml").exists());
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&elsewhere);
}

#[test]
fn commands_after_config_init_read_the_relocated_config() {
    let root = temp_root("data-dir-show");
    run(&[
        "config",
        "init",
        "--root",
        root.to_str().unwrap(),
        "--data-dir",
        "myApp",
    ]);
    // The generated template has no URL; write a loadable one into the moved path.
    std::fs::write(
        root.join("myApp/Config/config.toml"),
        "[webdav]\nurl = \"http://127.0.0.1:9/dav\"\nremote_root = \"/linkSlot\"\n\n\
         [sync]\ntimeout_secs = 5\nretries = 0\n",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&[
        "config",
        "show",
        "--root",
        root.to_str().unwrap(),
        "--data-dir",
        "myApp",
        "--json",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let result: serde_json::Value = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .last()
        .and_then(|line| serde_json::from_str(line).ok())
        .expect("one JSON result line");
    assert_eq!(result["action"], "config");
    assert_eq!(result["result"], "ok");
    assert_eq!(result["data"]["webdav"]["url"], "http://127.0.0.1:9/dav");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn log_file_flag_moves_the_log_and_leaves_the_legacy_one_alone() {
    let root = temp_root("log-file");
    let log = root.join("custom/session.log");
    let (code, stdout, stderr) = run(&[
        "config",
        "init",
        "--root",
        root.to_str().unwrap(),
        "--log-file",
        log.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("config result=ok"), "{text}");
    assert!(!root.join("linksave/Logs/linksave.log").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_relative_log_file_is_resolved_against_the_root() {
    let root = temp_root("log-relative");
    let (code, stdout, stderr) = run(&[
        "config",
        "init",
        "--root",
        root.to_str().unwrap(),
        "--log-file",
        "logs/run.log",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert!(root.join("logs/run.log").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn log_file_none_disables_the_file_sink() {
    let root = temp_root("log-none");
    let (code, stdout, stderr) = run(&[
        "config",
        "init",
        "--root",
        root.to_str().unwrap(),
        "--log-file",
        "none",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert!(root.join("linksave/Config/config.toml").exists());
    assert!(!root.join("linksave/Logs").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn log_level_error_suppresses_success_but_keeps_failures() {
    let root = temp_root("log-level");
    let success_log = root.join("success.log");
    let (code, stdout, stderr) = run(&[
        "config",
        "init",
        "--root",
        root.to_str().unwrap(),
        "--log-file",
        success_log.to_str().unwrap(),
        "--log-level",
        "error",
    ]);
    assert_eq!(code, 0, "{stdout} {stderr}");
    assert_eq!(
        std::fs::read_to_string(&success_log).unwrap(),
        "",
        "a successful result is logged at `ok`, below the `error` level"
    );
    let _ = std::fs::remove_dir_all(&root);

    // A root without a config makes `config show` fail, so the error summary
    // must survive the same level.
    let empty_root = temp_root("log-level-failure");
    let failure_log = empty_root.join("failure.log");
    let (code, stdout, stderr) = run(&[
        "config",
        "show",
        "--root",
        empty_root.to_str().unwrap(),
        "--log-file",
        failure_log.to_str().unwrap(),
        "--log-level",
        "error",
        "--json",
    ]);
    assert_eq!(code, 3, "{stdout} {stderr}");
    let text = std::fs::read_to_string(&failure_log).unwrap();
    assert!(text.contains("[error]"), "{text}");
    assert!(text.contains("config result=error"), "{text}");
    let _ = std::fs::remove_dir_all(&empty_root);
}

#[test]
fn an_invalid_log_level_is_a_configuration_error() {
    let root = temp_root("log-level-bad");
    let (code, _stdout, stderr) = run(&[
        "config",
        "init",
        "--root",
        root.to_str().unwrap(),
        "--log-level",
        "loud",
    ]);
    assert_eq!(code, 3);
    assert!(stderr.contains("--log-level"), "{stderr}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_user_agent_can_be_injected() {
    let harness = Harness::new("user-agent");
    let (code, stdout, stderr) = harness.cli_with_input(
        &["remote", "batch", "--user-agent", "MyApp/7.1"],
        "{\"op\":\"mkdir\",\"path\":\"ua\"}\n",
    );
    assert_eq!(code, 0, "{stdout} {stderr}");
    let requests = harness.dav.requests();
    assert!(
        !requests.is_empty(),
        "batch list should hit the mock server"
    );
    for request in requests {
        assert_eq!(
            request.user_agent.as_deref(),
            Some("MyApp/7.1"),
            "{request:?}"
        );
    }
}

#[test]
fn the_default_user_agent_is_neutral() {
    let harness = Harness::new("user-agent-default");
    let (code, stdout, stderr) =
        harness.cli_with_input(&["remote", "batch"], "{\"op\":\"mkdir\",\"path\":\"ua\"}\n");
    assert_eq!(code, 0, "{stdout} {stderr}");
    let requests = harness.dav.requests();
    assert!(!requests.is_empty());
    for request in requests {
        let user_agent = request.user_agent.as_deref().unwrap_or_default();
        assert!(
            user_agent.starts_with("linksave/"),
            "default UA changed: {user_agent:?}"
        );
    }
}

#[test]
fn the_config_identity_section_sets_the_user_agent() {
    let harness = Harness::new("user-agent-config");
    let path = harness.config.path.clone();
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("\n[identity]\nuser_agent = \"Cfg/9\"\n");
    std::fs::write(&path, text).unwrap();
    let (code, stdout, stderr) =
        harness.cli_with_input(&["remote", "batch"], "{\"op\":\"mkdir\",\"path\":\"ua\"}\n");
    assert_eq!(code, 0, "{stdout} {stderr}");
    let requests = harness.dav.requests();
    assert!(!requests.is_empty());
    for request in requests {
        assert_eq!(request.user_agent.as_deref(), Some("Cfg/9"), "{request:?}");
    }
}
