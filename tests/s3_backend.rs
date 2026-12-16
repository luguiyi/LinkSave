//! Tests for the S3-compatible object storage adapter (`kind = "s3"`).
//! Uses a small in-process S3 mock supporting SigV4 presence checks,
//! ListObjectsV2 (delimiter + pagination), CopyObject and directory markers.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use linksave::config::Config;
use linksave::output::Reporter;
use linksave::s3::S3Storage;
use linksave::storage::{MoveOutcome, Storage};

const BUCKET: &str = "test-bucket";
const LAST_MODIFIED: &str = "2026-01-02T03:04:05.000Z";

#[derive(Default)]
struct MockState {
    files: HashMap<String, Vec<u8>>,
    requests: Vec<(String, String)>,
}

struct ParsedRequest {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> ParsedRequest {
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    reader.read_line(&mut request_line).unwrap();
    let mut content_length = 0usize;
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).unwrap();
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_string();
            if name == "content-length" {
                content_length = value.parse().unwrap_or(0);
            }
            headers.insert(name, value);
        }
    }
    let mut body = vec![0; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).unwrap();
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let (raw_path, raw_query) = target.split_once('?').unwrap_or((&target, ""));
    let path = percent_encoding::percent_decode_str(raw_path)
        .decode_utf8_lossy()
        .to_string();
    let query = raw_query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (
                percent_encoding::percent_decode_str(name)
                    .decode_utf8_lossy()
                    .to_string(),
                percent_encoding::percent_decode_str(value)
                    .decode_utf8_lossy()
                    .to_string(),
            )
        })
        .collect();
    ParsedRequest {
        method,
        path,
        query,
        headers,
        body,
    }
}

fn send(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(body);
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn error_xml(code: &str) -> Vec<u8> {
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>{code}</Code><Message>mock {code}</Message></Error>").into_bytes()
}

fn query_value<'a>(query: &'a [(String, String)], name: &str) -> Option<&'a str> {
    query
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn list_response(state: &MockState, query: &[(String, String)]) -> Vec<u8> {
    let prefix = query_value(query, "prefix").unwrap_or("").to_string();
    let delimiter = query_value(query, "delimiter").map(str::to_string);
    let max_keys: usize = query_value(query, "max-keys")
        .and_then(|value| value.parse().ok())
        .unwrap_or(1000);
    let offset: usize = query_value(query, "continuation-token")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    #[derive(Clone)]
    enum Item {
        Object(String),
        Prefix(String),
    }
    impl Item {
        fn sort_key(&self) -> &str {
            match self {
                Item::Object(key) => key,
                Item::Prefix(prefix) => prefix,
            }
        }
    }
    let mut keys: Vec<&String> = state
        .files
        .keys()
        .filter(|key| key.starts_with(&prefix))
        .collect();
    keys.sort();
    let mut items: Vec<Item> = Vec::new();
    let mut seen_prefixes = std::collections::HashSet::new();
    for key in keys {
        let rest = &key[prefix.len()..];
        if let Some(delimiter) = delimiter.as_deref() {
            if rest.is_empty() {
                // Marker object equal to the requested prefix: real S3 lists
                // it under Contents; callers filter it out.
                items.push(Item::Object(key.clone()));
                continue;
            }
            if let Some(index) = rest.find(delimiter) {
                let common = format!("{prefix}{}", &rest[..index + delimiter.len()]);
                if seen_prefixes.insert(common.clone()) {
                    items.push(Item::Prefix(common));
                }
                continue;
            }
        }
        items.push(Item::Object(key.clone()));
    }
    items.sort_by(|a, b| a.sort_key().cmp(b.sort_key()));
    let total = items.len();
    let page: Vec<Item> = items.into_iter().skip(offset).take(max_keys).collect();
    let next = offset + page.len();
    let truncated = next < total;
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Name>{BUCKET}</Name><Prefix>{}</Prefix><KeyCount>{}</KeyCount><MaxKeys>{max_keys}</MaxKeys><IsTruncated>{truncated}</IsTruncated>",
        xml_escape(&prefix),
        page.len()
    );
    if truncated {
        xml.push_str(&format!(
            "<NextContinuationToken>{next}</NextContinuationToken>"
        ));
    }
    for item in &page {
        match item {
            Item::Object(key) => {
                let size = state.files.get(key).map(Vec::len).unwrap_or(0);
                xml.push_str(&format!(
                    "<Contents><Key>{}</Key><LastModified>{LAST_MODIFIED}</LastModified><Size>{size}</Size></Contents>",
                    xml_escape(key)
                ));
            }
            Item::Prefix(prefix) => {
                xml.push_str(&format!(
                    "<CommonPrefixes><Prefix>{}</Prefix></CommonPrefixes>",
                    xml_escape(prefix)
                ));
            }
        }
    }
    xml.push_str("</ListBucketResult>");
    xml.into_bytes()
}

fn handle(mut stream: TcpStream, shared: &Arc<Mutex<MockState>>) {
    let request = read_request(&mut stream);
    let mut state = shared.lock().unwrap();
    state
        .requests
        .push((request.method.clone(), request.path.clone()));
    let auth = request
        .headers
        .get("authorization")
        .cloned()
        .unwrap_or_default();
    let signed_ok = auth.starts_with("AWS4-HMAC-SHA256 Credential=test-access-key/")
        && auth.contains("/us-east-1/s3/aws4_request")
        && request.headers.contains_key("x-amz-date")
        && request.headers.contains_key("x-amz-content-sha256")
        && request
            .headers
            .get("x-amz-content-sha256")
            .map(|value| value.len() == 64)
            .unwrap_or(false);
    if !signed_ok {
        send(
            &mut stream,
            403,
            "application/xml",
            &error_xml("AccessDenied"),
        );
        return;
    }

    let object_key = request
        .path
        .strip_prefix(&format!("/{BUCKET}"))
        .map(|rest| rest.strip_prefix('/').unwrap_or(rest))
        .unwrap_or("");
    let bucket_path = request.path == format!("/{BUCKET}") || request.path == format!("/{BUCKET}/");

    if request.method == "GET" && bucket_path {
        if query_value(&request.query, "list-type") == Some("2") {
            let body = list_response(&state, &request.query);
            send(&mut stream, 200, "application/xml", &body);
        } else {
            send(
                &mut stream,
                400,
                "application/xml",
                &error_xml("InvalidRequest"),
            );
        }
        return;
    }
    if request.method == "PUT" {
        if bucket_path {
            // Bucket creation is not needed by the adapter; treat as success.
            send(&mut stream, 200, "application/xml", b"");
            return;
        }
        if let Some(source) = request.headers.get("x-amz-copy-source") {
            let decoded = percent_encoding::percent_decode_str(source)
                .decode_utf8_lossy()
                .to_string();
            let source_key = decoded
                .strip_prefix(&format!("/{BUCKET}/"))
                .unwrap_or("")
                .to_string();
            match state.files.get(&source_key).cloned() {
                Some(bytes) => {
                    state.files.insert(object_key.to_string(), bytes);
                    send(
                        &mut stream,
                        200,
                        "application/xml",
                        b"<CopyObjectResult><ETag>\"mock\"</ETag></CopyObjectResult>",
                    );
                }
                None => send(&mut stream, 404, "application/xml", &error_xml("NoSuchKey")),
            }
            return;
        }
        state
            .files
            .insert(object_key.to_string(), request.body.clone());
        send(&mut stream, 200, "application/octet-stream", b"");
        return;
    }
    if request.method == "GET" {
        match state.files.get(object_key) {
            Some(bytes) => send(&mut stream, 200, "application/octet-stream", bytes),
            None => send(&mut stream, 404, "application/xml", &error_xml("NoSuchKey")),
        }
        return;
    }
    if request.method == "DELETE" {
        state.files.remove(object_key);
        send(&mut stream, 204, "application/xml", b"");
        return;
    }
    send(
        &mut stream,
        400,
        "application/xml",
        &error_xml("InvalidRequest"),
    );
}

fn spawn_mock() -> (u16, Arc<Mutex<MockState>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(MockState::default()));
    let shared = Arc::clone(&state);
    thread::spawn(move || {
        for incoming in listener.incoming() {
            let Ok(stream) = incoming else { continue };
            let shared = Arc::clone(&shared);
            thread::spawn(move || handle(stream, &shared));
        }
    });
    (port, state)
}

fn write_config(root: &std::path::Path, port: u16, extra: &str) -> std::path::PathBuf {
    let config_dir = root.join("linksave/Config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let path = config_dir.join("config.toml");
    let text = format!(
        r#"active = "s3"

[[storage]]
id = "s3"
name = "S3 测试"
kind = "s3"
app = "linksave"
url = "http://127.0.0.1:{port}"
remote_root = "/linksave"
s3_bucket = "{BUCKET}"
s3_region = "us-east-1"
s3_access_key = "test-access-key"
s3_secret_key = "test-secret-key"
s3_path_style = "on"
{extra}
[device]
id = "rg34xxsp-deadbeef"

[sync]
timeout_secs = 10
retries = 1

[profile]
default = "generic"
"#
    );
    std::fs::write(&path, text).unwrap();
    path
}

fn temp_root(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "linksave-s3-{tag}-{}",
        linksave::util::unique_suffix()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn with_reporter<T>(root: &std::path::Path, f: impl FnOnce(&mut Reporter<'_>) -> T) -> T {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut rep = Reporter::new(root, false, &mut out, &mut err);
    f(&mut rep)
}

#[test]
fn s3_storage_round_trip_and_directory_semantics() {
    let (port, state) = spawn_mock();
    let root = temp_root("roundtrip");
    write_config(&root, port, "");
    let config = Config::load(&root, None).unwrap();
    with_reporter(&root, |rep| {
        let storage = S3Storage::new(&config, rep).unwrap();
        assert_eq!(storage.capabilities(), linksave::storage::Capabilities::S3);
        assert_eq!(storage.probe(rep).unwrap(), 200);

        // Missing paths follow the trait contract.
        assert!(storage.get(rep, &["missing"]).unwrap().is_none());
        assert!(storage.stat(rep, &["missing"]).unwrap().is_none());
        assert!(storage.list(rep, &["missing"]).unwrap().is_none());
        assert!(!storage.delete(rep, &["missing"]).unwrap());

        // Empty directories are visible thanks to marker objects.
        storage.mkcol(rep, &["empty"]).unwrap();
        assert!(storage.stat(rep, &["empty"]).unwrap().unwrap().is_dir);
        assert_eq!(storage.list(rep, &["empty"]).unwrap().unwrap().len(), 0);
        assert_eq!(storage.list(rep, &[]).unwrap().unwrap()[0].name, "empty");
        assert!(storage
            .list(rep, &[])
            .unwrap()
            .unwrap()
            .iter()
            .all(|entry| entry.name != ""));

        // Special characters are encoded/decoded consistently.
        storage.ensure_dir(rep, &["GBA", "abc", "state"]).unwrap();
        let name = "状态 +100% (test).state";
        storage
            .put(rep, &["GBA", "abc", "state", name], b"hello s3")
            .unwrap();
        assert_eq!(
            storage
                .get(rep, &["GBA", "abc", "state", name])
                .unwrap()
                .as_deref(),
            Some(&b"hello s3"[..])
        );
        let stat = storage
            .stat(rep, &["GBA", "abc", "state", name])
            .unwrap()
            .unwrap();
        assert!(!stat.is_dir);
        assert_eq!(stat.size, 8);
        let listed = storage
            .list(rep, &["GBA", "abc", "state"])
            .unwrap()
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, name);
        // The marker objects never show up as files.
        assert!(listed.iter().all(|entry| !entry.is_dir));

        // Directory markers exist in the bucket under the configured prefix.
        {
            let state = state.lock().unwrap();
            assert!(state.files.contains_key("linksave/GBA/abc/state/"));
            assert!(state
                .files
                .contains_key("linksave/GBA/abc/state/状态 +100% (test).state"));
        }

        // Move is CopyObject + Delete.
        let target = "状态 +100% (test).state2";
        assert_eq!(
            storage
                .move_to(
                    rep,
                    &["GBA", "abc", "state", name],
                    &["GBA", "abc", "state", target]
                )
                .unwrap(),
            MoveOutcome::Moved
        );
        assert!(storage
            .get(rep, &["GBA", "abc", "state", name])
            .unwrap()
            .is_none());
        assert_eq!(
            storage
                .get(rep, &["GBA", "abc", "state", target])
                .unwrap()
                .as_deref(),
            Some(&b"hello s3"[..])
        );

        assert_eq!(
            storage.location(&["GBA", "abc", "state", target]),
            "s3://test-bucket/linksave/GBA/abc/state/状态 +100% (test).state2"
        );
        assert!(!storage
            .location(&["GBA", "abc", "state", target])
            .contains("test-secret-key"));

        // Recursive directory delete removes files and markers.
        assert!(storage.delete(rep, &["GBA"]).unwrap());
        assert!(storage.list(rep, &["GBA"]).unwrap().is_none());
        assert!(storage.delete(rep, &["GBA"]).unwrap() == false);

        // get_limited enforces its cap.
        storage.put(rep, &["big"], &[1u8; 64]).unwrap();
        assert!(storage.get_limited(rep, &["big"], 32).is_err());
        assert_eq!(
            storage
                .get_limited(rep, &["big"], 64)
                .unwrap()
                .unwrap()
                .len(),
            64
        );
    });
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn s3_list_paginates_more_than_one_thousand_objects() {
    let (port, state) = spawn_mock();
    {
        let mut state = state.lock().unwrap();
        for index in 0..1005 {
            state.files.insert(
                format!("linksave/bulk/file-{index:04}"),
                format!("{index}").into_bytes(),
            );
        }
    }
    let root = temp_root("paginate");
    write_config(&root, port, "");
    let config = Config::load(&root, None).unwrap();
    with_reporter(&root, |rep| {
        let storage = S3Storage::new(&config, rep).unwrap();
        let entries = storage.list(rep, &["bulk"]).unwrap().unwrap();
        assert_eq!(entries.len(), 1005);
        assert_eq!(entries.first().unwrap().name, "file-0000");
        assert_eq!(entries.last().unwrap().name, "file-1004");
    });
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn s3_config_show_never_leaks_secret_key() {
    let (port, _state) = spawn_mock();
    let root = temp_root("show");
    write_config(&root, port, "");
    let args: Vec<String> = vec![
        "config".into(),
        "show".into(),
        "--json".into(),
        "--root".into(),
        root.to_string_lossy().to_string(),
        "--data-dir".into(),
        "linksave".into(),
    ];
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut input = std::io::Cursor::new(Vec::new());
    let code = linksave::cli::execute_with_input(&args, &mut input, &mut out, &mut err);
    let stdout = String::from_utf8_lossy(&out);
    let stderr = String::from_utf8_lossy(&err);
    assert_eq!(code, 0, "stderr: {stderr}\nstdout: {stdout}");
    assert!(!stdout.contains("test-secret-key"));
    assert!(!stderr.contains("test-secret-key"));
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let result = lines
        .iter()
        .find(|value| value["event"] == "result")
        .or(lines.last())
        .expect("config result");
    assert_eq!(result["data"]["storages"][0]["kind"], "s3");
    assert_eq!(result["data"]["storages"][0]["s3_secret_key_set"], true);
    assert_eq!(result["data"]["storages"][0]["s3_bucket"], BUCKET);
    assert!(result["data"]["storages"][0].get("s3_secret_key").is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn s3_cli_sync_push_status_and_pull_roundtrip() {
    let (port, state) = spawn_mock();
    let root = temp_root("cli");
    write_config(&root, port, "");
    let rom = root.join("roms/GBA/Demo.gba");
    std::fs::create_dir_all(rom.parent().unwrap()).unwrap();
    std::fs::write(&rom, b"test rom bytes for s3").unwrap();
    let state_file = root.join("states/GBA/Demo.state");
    std::fs::create_dir_all(state_file.parent().unwrap()).unwrap();
    std::fs::write(&state_file, b"s3-state-v1").unwrap();
    let sav_file = root.join("saves/GBA/Demo.sav");
    std::fs::create_dir_all(sav_file.parent().unwrap()).unwrap();
    std::fs::write(&sav_file, b"s3-sav-v1").unwrap();

    let run = |args: &[&str]| -> (i32, String, String) {
        let mut full: Vec<String> = args.iter().map(|value| value.to_string()).collect();
        full.extend([
            "--root".to_string(),
            root.to_string_lossy().to_string(),
            "--data-dir".to_string(),
            "linksave".to_string(),
            "--profile".to_string(),
            "generic".to_string(),
            "--platform".to_string(),
            "GBA".to_string(),
            "--game".to_string(),
            "Demo".to_string(),
            "--rom".to_string(),
            rom.to_string_lossy().to_string(),
            "--json".to_string(),
        ]);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut input = std::io::Cursor::new(Vec::new());
        let code = linksave::cli::execute_with_input(&full, &mut input, &mut out, &mut err);
        (
            code,
            String::from_utf8_lossy(&out).to_string(),
            String::from_utf8_lossy(&err).to_string(),
        )
    };

    let (code, stdout, stderr) = run(&["sync"]);
    assert_eq!(code, 0, "sync failed: {stderr}\n{stdout}");
    assert!(stdout.contains("\"action\":\"sync\""), "{stdout}");
    assert!(!stdout.contains("test-secret-key"), "{stdout}");
    {
        let state = state.lock().unwrap();
        assert!(state
            .files
            .keys()
            .any(|key| key.starts_with("linksave/GBA/") && key.ends_with("/meta.json")));
        assert!(state.files.keys().any(|key| key.ends_with("/sav/Demo.sav")
            || key.ends_with("/sav.sav")
            || key.contains("/sav/")));
    }

    // No-op status after a successful push.
    let (code, stdout, stderr) = run(&["status"]);
    assert_eq!(code, 0, "status failed: {stderr}\n{stdout}");
    assert_eq!(state.lock().unwrap().files["linksave/GBA/"].len(), 0);

    // Remove the local state and force-pull it back from S3.
    std::fs::remove_file(&state_file).unwrap();
    let (code, stdout, stderr) = run(&["pull", "--force"]);
    assert_eq!(code, 0, "pull failed: {stderr}\n{stdout}");
    assert_eq!(std::fs::read(&state_file).unwrap(), b"s3-state-v1");
    assert_eq!(std::fs::read(&sav_file).unwrap(), b"s3-sav-v1");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn s3_invalid_config_and_unsupported_kind_messages() {
    let root = temp_root("badcfg");
    let config_dir = root.join("linksave/Config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let path = config_dir.join("config.toml");
    std::fs::write(
        &path,
        r#"active = "s3"
[[storage]]
id = "s3"
name = "S3"
kind = "s3"
url = "https://example.invalid"
remote_root = "/linksave"
s3_bucket = "b"
s3_region = "us-east-1"
s3_access_key = "k"
s3_secret_key = ""
"#,
    )
    .unwrap();
    let err = Config::load(&root, None).unwrap_err();
    assert!(err.message().contains("s3_secret_key"), "{}", err.message());

    // `config set` supports the S3 fields and keeps the secret out of argv.
    let args: Vec<String> = vec![
        "config".into(),
        "set".into(),
        "--bucket".into(),
        "my-bucket".into(),
        "--region".into(),
        "auto".into(),
        "--access-key".into(),
        "ak".into(),
        "--path-style".into(),
        "auto".into(),
        "--secret-key-stdin".into(),
        "--kind".into(),
        "s3".into(),
        "--root".into(),
        root.to_string_lossy().to_string(),
        "--data-dir".into(),
        "linksave".into(),
    ];
    let mut out = Vec::new();
    let mut errout = Vec::new();
    let mut input = std::io::Cursor::new(b"s3-secret-from-stdin\n".to_vec());
    let code = linksave::cli::execute_with_input(&args, &mut input, &mut out, &mut errout);
    // Missing active url fields are fine for `config set`; it only edits keys.
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&errout));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("s3_bucket = \"my-bucket\""), "{text}");
    assert!(text.contains("s3_region = \"auto\""), "{text}");
    assert!(
        text.contains("s3_secret_key = \"s3-secret-from-stdin\""),
        "{text}"
    );
    assert!(!String::from_utf8_lossy(&out).contains("s3-secret-from-stdin"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn s3_remote_batch_can_select_a_non_active_s3_storage() {
    let (port, state) = spawn_mock();
    let root = temp_root("batch");
    let config_dir = root.join("linksave/Config");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("config.toml"),
        format!(
            r#"active = "dav"

[[storage]]
id = "dav"
name = "WebDAV"
kind = "webdav"
app = "linksave"
url = "http://127.0.0.1:1/dav"
remote_root = "/linksave"
username = "u"
password = "p"

[[storage]]
id = "s3"
name = "S3"
kind = "s3"
app = "linksave"
url = "http://127.0.0.1:{port}"
remote_root = "/linksave"
s3_bucket = "{BUCKET}"
s3_region = "us-east-1"
s3_access_key = "test-access-key"
s3_secret_key = "test-secret-key"
s3_path_style = "on"
"#
        ),
    )
    .unwrap();
    let args: Vec<String> = vec![
        "remote".into(),
        "batch".into(),
        "--root".into(),
        root.to_string_lossy().to_string(),
        "--data-dir".into(),
        "linksave".into(),
    ];
    let ops = concat!(
        "{\"op\":\"mkdir\",\"storage\":\"s3\",\"path\":\"GBA/abc\"}\n",
        "{\"op\":\"put\",\"storage\":\"s3\",\"path\":\"GBA/abc/note.txt\",\"body\":\"aGVsbG8=\"}\n",
        "{\"op\":\"get\",\"storage\":\"s3\",\"path\":\"GBA/abc/note.txt\"}\n",
        "{\"op\":\"move\",\"storage\":\"s3\",\"from\":\"GBA/abc/note.txt\",\"to\":\"GBA/abc/note2.txt\"}\n",
        "{\"op\":\"stat\",\"storage\":\"s3\",\"path\":\"GBA/abc/note2.txt\"}\n",
        "{\"op\":\"list\",\"storage\":\"s3\",\"path\":\"GBA/abc\"}\n",
        "{\"op\":\"caps\",\"storage\":\"s3\"}\n",
        "{\"op\":\"delete\",\"storage\":\"s3\",\"path\":\"GBA/abc/note2.txt\"}\n",
    );
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut input = std::io::Cursor::new(ops.as_bytes().to_vec());
    let code = linksave::cli::execute_with_input(&args, &mut input, &mut out, &mut err);
    let stdout = String::from_utf8_lossy(&out);
    let stderr = String::from_utf8_lossy(&err);
    assert_eq!(code, 0, "stderr: {stderr}\nstdout: {stdout}");
    let results: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|_| panic!("bad line: {line}")))
        .collect();
    assert_eq!(results.len(), 8, "{stdout}");
    for result in &results {
        assert_eq!(result["ok"], true, "{result}");
    }
    assert_eq!(results[2]["body"], "aGVsbG8=");
    assert_eq!(results[3]["outcome"], "moved");
    assert_eq!(results[4]["entry"]["size"], 5);
    assert_eq!(results[5]["entries"][0]["name"], "note2.txt");
    assert_eq!(results[6]["caps"]["rename"], true);
    assert_eq!(results[7]["deleted"], true);
    assert!(!stdout.contains("test-secret-key"));
    assert!(state
        .lock()
        .unwrap()
        .files
        .contains_key("linksave/GBA/abc/"));
    let _ = std::fs::remove_dir_all(&root);
}
