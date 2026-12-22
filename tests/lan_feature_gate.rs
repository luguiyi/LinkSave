//! LAN commands and the `lan-sync` feature must respect the build feature:
//! default HTTP-only builds reject LAN with a config error, LAN-enabled builds
//! advertise the feature and accept the commands.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

fn temp_root(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "linksave-lan-gate-{tag}-{}-{}",
        std::process::id(),
        linksave::util::unique_suffix()
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn run(root: &PathBuf, args: &[&str]) -> (i32, String, String) {
    let mut full: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    full.push("--root".to_string());
    full.push(root.to_string_lossy().to_string());
    let output = Command::new(env!("CARGO_BIN_EXE_linksave"))
        .args(&full)
        .output()
        .unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn result(stdout: &str) -> Value {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value["event"] == "result")
        .unwrap_or_else(|| panic!("no result in {stdout}"))
}

#[test]
fn lan_feature_is_reported_and_gated() {
    let root = temp_root("gate");
    let (code, out, err) = run(&root, &["config", "init", "--json"]);
    assert_eq!(code, 0, "{out} {err}");
    let (code, out, _) = run(&root, &["version", "--json"]);
    assert_eq!(code, 0);
    let version: Value = serde_json::from_str(out.trim()).unwrap();
    let features: Vec<&str> = version["features"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let (code, out, _) = run(&root, &["lan", "devices", "--json"]);
    if cfg!(feature = "lan-sync") {
        assert!(features.contains(&"lan-sync"));
        assert_eq!(code, 0, "{out}");
        assert_eq!(result(&out)["action"], "lan.devices");
        assert_eq!(result(&out)["data"]["devices"].as_array().unwrap().len(), 0);
    } else {
        assert!(!features.contains(&"lan-sync"));
        assert_eq!(code, 3, "HTTP-only build must reject LAN commands: {out}");
        assert_eq!(result(&out)["error"], "config");
        let (code, out, _) = run(&root, &["lan", "discover", "--json"]);
        assert_eq!(code, 3, "{out}");
        assert_eq!(result(&out)["error"], "config");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn lan_argument_validation_is_consistent_in_all_builds() {
    let root = temp_root("args");
    let cases: Vec<Vec<&str>> = vec![
        vec!["lan"],
        vec!["lan", "nope"],
        vec!["lan", "host", "--listen", "127.0.0.1:1", "--port", "2"],
        vec![
            "lan",
            "join",
            "--uri",
            "linksave-lan://v1/pair?addr=127.0.0.1&port=1&code=ABCD-EFGH",
            "--code",
            "ABCD-EFGH",
        ],
        vec!["lan", "discover", "--addr", "127.0.0.1:1"],
        vec!["lan", "devices", "--json", "--force"],
        vec!["lan", "revoke"],
        vec!["lan", "reset"],
        vec!["lan", "reset", "--force", "--name", "x"],
        vec!["lan", "host", "--max-body", "10"],
        vec!["lan", "host", "--uri", "linksave-lan://x"],
        vec!["lan", "join", "--addr", "127.0.0.1:1"],
        vec!["lan", "devices", "--app", "linksave"],
    ];
    for args in cases {
        let (code, out, _) = run(&root, &args);
        assert_eq!(code, 3, "{args:?} should be a config error: {out}");
        let is_config_error = out.contains("LINKSLOT_ERROR=config")
            || out
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .any(|value| value["event"] == "result" && value["error"] == "config");
        assert!(is_config_error, "{args:?}: {out}");
    }
    let _ = std::fs::remove_dir_all(&root);
}
