//! Contract test for the optional HTTP backend adapter. It uses a tiny
//! in-process HTTP/1.1 mock so Cargo tests exercise the same wire shapes as
//! `server/api/openapi.yaml` without requiring the Go server or `go` at test
//! time.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use linksave::config::Config;
use linksave::http_backend::HttpStorage;
use linksave::output::Reporter;
use linksave::storage::{MoveOutcome, Storage};

#[derive(Default)]
struct MockState {
    files: HashMap<String, Vec<u8>>,
}

fn read_request(stream: &mut TcpStream) -> (String, String, Vec<u8>) {
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    reader.read_line(&mut request_line).unwrap();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).unwrap();
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    (method, target, body)
}

fn response(stream: &mut TcpStream, status: u16, body: &[u8], content_type: &str) {
    let reason = match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Error",
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(body);
}

fn json(stream: &mut TcpStream, status: u16, value: serde_json::Value) {
    response(
        stream,
        status,
        value.to_string().as_bytes(),
        "application/json",
    );
}

fn decode_query_path(target: &str) -> String {
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    for pair in query.split('&') {
        if let Some(value) = pair.strip_prefix("path=") {
            return percent_encoding::percent_decode_str(value)
                .decode_utf8_lossy()
                .to_string();
        }
    }
    String::new()
}

fn spawn_mock() -> (u16, Arc<Mutex<MockState>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(MockState::default()));
    let shared = Arc::clone(&state);
    thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(mut stream) = incoming else { continue };
            let (method, target, body) = read_request(&mut stream);
            let path = decode_query_path(&target);
            let mut state = shared.lock().unwrap();
            match (method.as_str(), target.split('?').next().unwrap_or("")) {
                ("GET", "/v1/health") => json(
                    &mut stream,
                    200,
                    serde_json::json!({"ok":true,"service":"linksave-server","api":1,"version":"0.3.10"}),
                ),
                ("GET", "/v1/objects") if target.contains("stat=1") => match state.files.get(&path)
                {
                    Some(bytes) => json(
                        &mut stream,
                        200,
                        serde_json::json!({"name":path.rsplit('/').next().unwrap_or(""),
                            "is_dir":false,"size":bytes.len(),"modified":"2026-12-09T00:00:00Z"}),
                    ),
                    None => json(
                        &mut stream,
                        404,
                        serde_json::json!({"ok":false,"error":"not_found"}),
                    ),
                },
                ("GET", "/v1/objects") if target.contains("list=1") => {
                    let prefix = format!("{path}/");
                    let names: Vec<String> = state
                        .files
                        .keys()
                        .filter_map(|key| key.strip_prefix(&prefix))
                        .filter(|rest| !rest.is_empty() && !rest.contains('/'))
                        .map(str::to_string)
                        .collect();
                    let mut entries: Vec<_> = names
                        .into_iter()
                        .map(|name| {
                            serde_json::json!({"name":name,"is_dir":false,
                                "size":state.files.get(&format!("{prefix}{name}")).map(Vec::len).unwrap_or(0)})
                        })
                        .collect();
                    entries
                        .sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
                    json(&mut stream, 200, serde_json::json!({"entries":entries}))
                }
                ("GET", "/v1/objects") => match state.files.get(&path) {
                    Some(bytes) => response(&mut stream, 200, bytes, "application/octet-stream"),
                    None => json(
                        &mut stream,
                        404,
                        serde_json::json!({"ok":false,"error":"not_found"}),
                    ),
                },
                ("PUT", "/v1/objects") => {
                    state.files.insert(path, body);
                    response(&mut stream, 201, &[], "application/octet-stream");
                }
                ("DELETE", "/v1/objects") => {
                    if state.files.remove(&path).is_some() {
                        response(&mut stream, 204, &[], "text/plain");
                    } else {
                        json(
                            &mut stream,
                            404,
                            serde_json::json!({"ok":false,"error":"not_found"}),
                        );
                    }
                }
                ("POST", "/v1/objects/mkdir") => response(&mut stream, 201, &[], "text/plain"),
                ("POST", "/v1/objects/move") => {
                    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    let from = value["from"].as_str().unwrap_or("");
                    let to = value["to"].as_str().unwrap_or("");
                    let overwrite = value["overwrite"].as_bool().unwrap_or(false);
                    if state.files.contains_key(to) && !overwrite {
                        json(
                            &mut stream,
                            409,
                            serde_json::json!({"ok":false,"error":"conflict"}),
                        );
                    } else if let Some(data) = state.files.remove(from) {
                        state.files.insert(to.to_string(), data);
                        response(&mut stream, 200, &[], "text/plain");
                    } else {
                        json(
                            &mut stream,
                            404,
                            serde_json::json!({"ok":false,"error":"not_found"}),
                        );
                    }
                }
                _ => json(
                    &mut stream,
                    400,
                    serde_json::json!({"ok":false,"error":"bad_request"}),
                ),
            }
        }
    });
    (port, state)
}

fn config_for(port: u16) -> (std::path::PathBuf, Config) {
    let root =
        std::env::temp_dir().join(format!("linksave-http-{}", linksave::util::unique_suffix()));
    std::fs::create_dir_all(root.join("linksave/Config")).unwrap();
    std::fs::write(
        root.join("linksave/Config/config.toml"),
        format!(
            "active = \"http\"\n\n[[storage]]\nid = \"http\"\nname = \"HTTP\"\nkind = \"http\"\napp = \"linksave\"\nurl = \"http://127.0.0.1:{port}/v1\"\nremote_root = \"/ns\"\n\n[profile]\ndefault = \"generic\"\n"
        ),
    )
    .unwrap();
    let config = Config::load(&root, None).unwrap();
    (root, config)
}

#[test]
fn http_storage_round_trip() {
    let (port, _state) = spawn_mock();
    let (root, config) = config_for(port);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut rep = Reporter::new(&root, false, &mut out, &mut err);
    let storage = HttpStorage::new(&config, &mut rep).unwrap();

    storage.mkcol(&mut rep, &["GBA", "abc"]).unwrap();
    storage
        .put(&mut rep, &["GBA", "abc", "state"], b"hello")
        .unwrap();
    assert_eq!(
        storage
            .get(&mut rep, &["GBA", "abc", "state"])
            .unwrap()
            .as_deref(),
        Some(&b"hello"[..])
    );
    let stat = storage
        .stat(&mut rep, &["GBA", "abc", "state"])
        .unwrap()
        .unwrap();
    assert_eq!(stat.size, 5);
    let list = storage.list(&mut rep, &["GBA", "abc"]).unwrap().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        storage
            .move_to(
                &mut rep,
                &["GBA", "abc", "state"],
                &["GBA", "abc", "state2"]
            )
            .unwrap(),
        MoveOutcome::Moved
    );
    assert!(storage.delete(&mut rep, &["GBA", "abc", "state2"]).unwrap());
    assert!(storage
        .get(&mut rep, &["GBA", "abc", "state2"])
        .unwrap()
        .is_none());
    assert_eq!(storage.probe(&mut rep).unwrap(), 200);
    assert_eq!(
        storage.capabilities(),
        linksave::storage::Capabilities::HTTP
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn http_storage_handles_missing_objects() {
    let (port, _state) = spawn_mock();
    let (root, config) = config_for(port);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut rep = Reporter::new(&root, false, &mut out, &mut err);
    let storage = HttpStorage::new(&config, &mut rep).unwrap();
    let missing = storage.get(&mut rep, &["nope"]).unwrap();
    assert!(missing.is_none());
    assert!(storage.stat(&mut rep, &["nope"]).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&root);
}
