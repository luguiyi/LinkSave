//! `remote batch`: the NDJSON cloud interface extensions use instead of their
//! own WebDAV client.
//!
//! Contract under test: one result line per request in the same order, a
//! per-operation error never aborts the batch, and paths can never escape
//! `remote_root`.

mod support;

use serde_json::{json, Value};
use support::*;

fn base64(bytes: &[u8]) -> String {
    linksave::webdav::base64_encode(bytes)
}

fn run_ops(harness: &Harness, ops: &[Value]) -> (i32, Vec<Value>, String) {
    let input: String = ops
        .iter()
        .map(|op| format!("{op}\n"))
        .collect::<Vec<_>>()
        .concat();
    let (code, stdout, stderr) = harness.cli_with_input(&["remote", "batch"], &input);
    let values = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<Value>(line)
                .unwrap_or_else(|err| panic!("stdout line is not JSON: {line:?} ({err})"))
        })
        .collect();
    (code, values, stderr)
}

fn run_raw(harness: &Harness, input: &str) -> (i32, Vec<Value>, String) {
    let (code, stdout, stderr) = harness.cli_with_input(&["remote", "batch"], input);
    let values = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<Value>(line)
                .unwrap_or_else(|err| panic!("stdout line is not JSON: {line:?} ({err})"))
        })
        .collect();
    (code, values, stderr)
}

#[test]
fn put_then_get_round_trips_through_the_batch() {
    let harness = Harness::new("batch-roundtrip");
    let payload = b"cloud payload";
    let (code, results, stderr) = run_ops(
        &harness,
        &[
            json!({"op":"mkdir","path":"GBA/abc"}),
            json!({"op":"put","path":"GBA/abc/achievements.json","body": base64(payload)}),
            json!({"op":"get","path":"GBA/abc/achievements.json"}),
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(results.len(), 3, "{results:?}");
    assert_eq!(results[0]["op"], "mkdir");
    assert_eq!(results[0]["ok"], true, "{results:?}");
    assert_eq!(results[1]["op"], "put");
    assert_eq!(results[1]["ok"], true, "{results:?}");
    assert_eq!(results[2]["op"], "get");
    assert_eq!(results[2]["ok"], true, "{results:?}");
    assert_eq!(results[2]["body"].as_str().unwrap(), base64(payload));
    assert_eq!(results[2]["bytes"], payload.len());
    // The file really landed under the configured remote root.
    assert!(harness.dav.has_file("/linkSlot/GBA/abc/achievements.json"));
}

#[test]
fn a_missing_file_is_not_an_error() {
    let harness = Harness::new("batch-missing");
    let (code, results, _) = run_ops(
        &harness,
        &[json!({"op":"get","path":"GBA/none/achievements.json"})],
    );
    assert_eq!(code, 0);
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[0]["status"], 404);
    assert_eq!(results[0]["missing"], true);
    assert!(results[0].get("body").is_none());
}

#[test]
fn mkdir_then_put_then_get() {
    let harness = Harness::new("batch-mkdir");
    let (code, results, stderr) = run_ops(
        &harness,
        &[
            json!({"op":"mkdir","path":"GBA/abcd"}),
            json!({"op":"put","path":"GBA/abcd/a.json","body": base64(b"x")}),
            json!({"op":"get","path":"GBA/abcd/a.json"}),
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(
        results.iter().all(|result| result["ok"] == true),
        "{results:?}"
    );
}

#[test]
fn paths_may_not_escape_the_remote_root() {
    let harness = Harness::new("batch-traversal");
    let (code, results, _) = run_ops(
        &harness,
        &[
            json!({"op":"get","path":"../secrets.json"}),
            json!({"op":"get","path":"/etc/passwd"}),
            json!({"op":"get","path":"a//b"}),
            json!({"op":"get","path":"a/./b"}),
        ],
    );
    assert_eq!(code, 0, "per-operation failures must not abort the batch");
    assert_eq!(results.len(), 4, "{results:?}");
    for result in &results {
        assert_eq!(result["ok"], false, "{result}");
        assert_eq!(result["error"], "config", "{result}");
    }
}

#[test]
fn one_failure_does_not_abort_the_rest() {
    let harness = Harness::new("batch-partial");
    let (code, results, _) = run_ops(
        &harness,
        &[
            json!({"op":"wat","path":"a"}),
            json!({"op":"get","path":"GBA/zzz/achievements.json"}),
        ],
    );
    assert_eq!(code, 0);
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0]["ok"], false);
    assert_eq!(results[0]["error"], "config");
    assert_eq!(results[1]["ok"], true);
    assert_eq!(results[1]["missing"], true);
}

#[test]
fn results_follow_request_order() {
    let harness = Harness::new("batch-order");
    let (code, results, _) = run_ops(
        &harness,
        &[
            json!({"op":"get","path":"GBA/one.json"}),
            json!({"op":"mkdir","path":"GBA/two"}),
            json!({"op":"get","path":"GBA/three.json"}),
        ],
    );
    assert_eq!(code, 0);
    let ops: Vec<&str> = results
        .iter()
        .map(|result| result["op"].as_str().unwrap())
        .collect();
    assert_eq!(ops, ["get", "mkdir", "get"]);
    assert_eq!(results[0]["status"], 404);
    assert_eq!(results[2]["status"], 404);
}

#[test]
fn malformed_input_stops_the_batch_with_exit_3() {
    let harness = Harness::new("batch-badjson");
    let (code, results, _) = run_raw(&harness, "{not json\n");
    assert_eq!(code, 3);
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["ok"], false);
    assert_eq!(results[0]["error"], "config");
}

#[test]
fn oversized_get_is_refused_without_killing_the_batch() {
    let harness = Harness::new("batch-too-large");
    harness
        .dav
        .insert_file("/linkSlot/GBA/big.bin", &[7_u8; 64]);
    let (code, results, _) = run_ops(
        &harness,
        &[
            json!({"op":"get","path":"GBA/big.bin","max_bytes":8}),
            json!({"op":"get","path":"GBA/missing.json"}),
        ],
    );
    assert_eq!(code, 0);
    assert_eq!(results[0]["ok"], false, "{results:?}");
    assert_eq!(results[1]["ok"], true, "{results:?}");
}

#[test]
fn unknown_storage_is_a_per_operation_error() {
    let harness = Harness::new("batch-storage");
    let (code, results, _) = run_ops(
        &harness,
        &[json!({"op":"get","path":"GBA/a.json","storage":"nope"})],
    );
    assert_eq!(code, 0);
    assert_eq!(results[0]["ok"], false);
    assert_eq!(results[0]["error"], "config");
}

#[test]
fn missing_body_or_path_is_a_per_operation_error() {
    let harness = Harness::new("batch-shape");
    let (code, results, _) = run_ops(
        &harness,
        &[json!({"op":"put","path":"GBA/a.json"}), json!({"op":"get"})],
    );
    assert_eq!(code, 0);
    assert_eq!(results.len(), 2);
    for result in &results {
        assert_eq!(result["ok"], false, "{result}");
        assert_eq!(result["error"], "config", "{result}");
    }
}

#[test]
fn list_and_stat_read_the_cloud_tree() {
    let harness = Harness::new("batch-list");
    let (code, results, stderr) = run_ops(
        &harness,
        &[
            json!({"op":"mkdir","path":"GBA/abc"}),
            json!({"op":"put","path":"GBA/abc/a.json","body": base64(b"hello")}),
            json!({"op":"list","path":"GBA/abc"}),
            json!({"op":"stat","path":"GBA/abc/a.json"}),
            json!({"op":"stat","path":"GBA/abc/missing.json"}),
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(results[0]["ok"], true, "{results:?}");
    assert_eq!(results[1]["ok"], true, "{results:?}");

    let entries = results[2]["entries"].as_array().expect("entries");
    let names: Vec<&str> = entries
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"a.json"), "{names:?}");
    let file = entries
        .iter()
        .find(|entry| entry["name"] == "a.json")
        .unwrap();
    assert_eq!(file["is_dir"], false);
    assert_eq!(file["size"], 5);

    assert_eq!(results[3]["entry"]["name"], "a.json", "{results:?}");
    assert_eq!(results[3]["entry"]["size"], 5);
    assert_eq!(results[4]["missing"], true, "{results:?}");
}

#[test]
fn list_missing_directory_is_not_an_error() {
    let harness = Harness::new("batch-list-missing");
    let (code, results, _) = run_ops(&harness, &[json!({"op":"list","path":"GBA/nope"})]);
    assert_eq!(code, 0);
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[0]["missing"], true);
}

#[test]
fn list_root_with_empty_path() {
    let harness = Harness::new("batch-list-root");
    let (code, results, stderr) = run_ops(
        &harness,
        &[
            json!({"op":"mkdir","path":"GBA/root-list"}),
            json!({"op":"list","path":""}),
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[1]["op"], "list");
    assert_eq!(results[1]["ok"], true, "{results:?}");
    let names: Vec<&str> = results[1]["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"GBA"), "{names:?}");
}

#[test]
fn move_and_delete_round_trip() {
    let harness = Harness::new("batch-move-delete");
    let (code, results, stderr) = run_ops(
        &harness,
        &[
            json!({"op":"mkdir","path":"GBA/mv"}),
            json!({"op":"put","path":"GBA/mv/a.json","body": base64(b"x")}),
            json!({"op":"move","from":"GBA/mv/a.json","to":"GBA/mv/b.json"}),
            json!({"op":"get","path":"GBA/mv/b.json"}),
            json!({"op":"delete","path":"GBA/mv/b.json"}),
            json!({"op":"delete","path":"GBA/mv/b.json"}),
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(results[2]["outcome"], "moved", "{results:?}");
    assert_eq!(results[3]["ok"], true, "{results:?}");
    assert_eq!(results[3]["body"].as_str().unwrap(), base64(b"x"));
    assert_eq!(results[4]["deleted"], true, "{results:?}");
    assert_eq!(results[5]["deleted"], false, "a second delete is a no-op");
}

#[test]
fn move_reports_a_server_that_refuses_overwrite() {
    let harness = Harness::new("batch-move-conflict");
    harness.dav.set_move_refuses_overwrite(true);
    let (code, results, _) = run_ops(
        &harness,
        &[
            json!({"op":"mkdir","path":"GBA/c"}),
            json!({"op":"put","path":"GBA/c/a.json","body": base64(b"1")}),
            json!({"op":"put","path":"GBA/c/b.json","body": base64(b"2")}),
            json!({"op":"move","from":"GBA/c/a.json","to":"GBA/c/b.json"}),
        ],
    );
    assert_eq!(code, 0);
    assert_eq!(results[3]["ok"], true, "{results:?}");
    assert_eq!(results[3]["outcome"], "conflict", "{results:?}");
}

#[test]
fn caps_reports_the_backend_operations() {
    let harness = Harness::new("batch-caps");
    let (code, results, stderr) = run_ops(&harness, &[json!({"op":"caps"})]);
    assert_eq!(code, 0, "{stderr}");
    let caps = &results[0]["caps"];
    for op in ["get", "put", "mkdir", "list", "stat", "delete", "rename"] {
        assert_eq!(caps[op], true, "caps.{op}: {caps:?}");
    }

    let (code, results, _) = run_ops(&harness, &[json!({"op":"caps","storage":"missing"})]);
    assert_eq!(code, 0);
    assert_eq!(results[0]["ok"], false, "{results:?}");
    assert_eq!(results[0]["error"], "config", "{results:?}");
}
