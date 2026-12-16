//! `remote batch`: newline-delimited cloud I/O for extension binaries.
//!
//! A frontend's extension process (for example `linksave-ext`) must not
//! implement its own WebDAV client: TLS, retries, CA handling, percent
//! encoding and credential handling live here.  Instead it writes one JSON
//! request per line to stdin and reads one JSON result per line from stdout,
//! **in the same order**.
//!
//! Request lines:
//!
//! ```json
//! {"op":"get","path":"GBA/<sha>/achievements.json","storage":"default","max_bytes":4194304}
//! {"op":"put","path":"GBA/<sha>/achievements.json","body":"<base64>","storage":"default"}
//! {"op":"mkdir","path":"GBA"}
//! {"op":"list","path":"GBA"}
//! {"op":"list","path":""}
//! {"op":"stat","path":"GBA/<sha>/playtime.json"}
//! {"op":"move","from":"GBA/a.tmp","to":"GBA/a.json"}
//! {"op":"delete","path":"GBA/a.tmp"}
//! ```
//!
//! Result lines:
//!
//! ```json
//! {"op":"get","ok":true,"status":200,"bytes":1234,"body":"<base64>"}
//! {"op":"get","ok":true,"status":404,"missing":true}
//! {"op":"put","ok":true}
//! {"op":"mkdir","ok":true}
//! {"op":"list","ok":true,"entries":[{"name":"a.json","is_dir":false,"size":12}]}
//! {"op":"stat","ok":true,"entry":{"name":"a.json","is_dir":false,"size":12}}
//! {"op":"move","ok":true,"outcome":"moved"}
//! {"op":"delete","ok":true,"deleted":true}
//! {"op":"get","ok":false,"error":"net","detail":"TCP 连接失败"}
//! ```
//!
//! Exit codes: `0` when the batch was processed (individual operations may have
//! failed), `3` when the input itself is malformed or the configuration cannot
//! be loaded.  A malformed line stops the batch.
//!
//! Paths are always **relative to the configured `remote_root`**; absolute
//! paths, `..` segments, empty segments and control characters are refused so
//! an extension cannot escape its cloud directory.  `list` additionally accepts
//! `path: ""` to list `remote_root` itself; all other operations require a
//! non-empty path.

use std::collections::HashMap;
use std::io::BufRead;

use serde_json::{json, Value};

use crate::config::Config;
use crate::error::{ErrorKind, LinkError, Result};
use crate::output::Reporter;
use crate::storage::{DavEntry, MoveOutcome, Storage};
use crate::webdav::{base64_encode, DavTarget, Endpoint};

/// Default body limit for `get` / `put` when the request gives none.
pub const DEFAULT_MAX_BODY: usize = 4 * 1024 * 1024;
/// Hard ceiling: `max_bytes` cannot raise a request above this.
pub const HARD_MAX_BODY: usize = 16 * 1024 * 1024;
/// Longest single path segment accepted.
const MAX_SEGMENT_BYTES: usize = 200;

/// Process one NDJSON batch from `input`, writing one result line per request.
///
/// Returns the process exit code: `0` for a processed batch, `3` when the
/// input is unusable.
pub fn run_batch(input: &mut dyn BufRead, config: &Config, rep: &mut Reporter) -> i32 {
    let mut clients: HashMap<String, Box<dyn Storage>> = HashMap::new();
    for line in input.lines() {
        let line = match line {
            Ok(line) => line,
            Err(err) => {
                write_result(
                    rep,
                    json!({
                        "op": "",
                        "ok": false,
                        "error": ErrorKind::Fs.as_str(),
                        "detail": format!("读取 stdin 失败：{err}"),
                    }),
                );
                return 3;
            }
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(line) {
            Ok(request) => request,
            Err(err) => {
                write_result(
                    rep,
                    json!({
                        "op": "",
                        "ok": false,
                        "error": ErrorKind::Config.as_str(),
                        "detail": format!("输入行不是合法 JSON：{err}"),
                    }),
                );
                return 3;
            }
        };
        let op = request["op"].as_str().unwrap_or("").to_string();
        let result = match op.as_str() {
            "get" => op_get(&request, config, &mut clients, rep),
            "put" => op_put(&request, config, &mut clients, rep),
            "mkdir" => op_mkdir(&request, config, &mut clients, rep),
            "list" => op_list(&request, config, &mut clients, rep),
            "stat" => op_stat(&request, config, &mut clients, rep),
            "move" => op_move(&request, config, &mut clients, rep),
            "delete" => op_delete(&request, config, &mut clients, rep),
            "caps" => op_caps(&request, config, &mut clients, rep),
            other => Err(LinkError::config(format!(
                "未知操作 {other:?}（支持 get/put/mkdir/list/stat/move/delete/caps）"
            ))),
        };
        let value = match result {
            Ok(value) => value,
            Err(err) => json!({
                "op": op,
                "ok": false,
                "error": err.kind().as_str(),
                "detail": err.detail(),
            }),
        };
        write_result(rep, value);
    }
    0
}

fn write_result(rep: &mut Reporter, value: Value) {
    rep.raw_stdout(&value.to_string());
}

fn op_get(
    request: &Value,
    config: &Config,
    clients: &mut HashMap<String, Box<dyn Storage>>,
    rep: &mut Reporter,
) -> Result<Value> {
    let segments = request_path(request)?;
    let storage = request_storage(request);
    let max_bytes = request
        .get("max_bytes")
        .and_then(Value::as_u64)
        .map(|value| usize::try_from(value).unwrap_or(HARD_MAX_BODY))
        .unwrap_or(DEFAULT_MAX_BODY)
        .clamp(1, HARD_MAX_BODY);
    let client = client_for(config, storage.as_deref(), clients, rep)?;
    let bytes = client.get_limited(rep, &refs(&segments), max_bytes)?;
    Ok(match bytes {
        Some(bytes) => json!({
            "op": "get",
            "ok": true,
            "status": 200,
            "bytes": bytes.len(),
            "body": base64_encode(&bytes),
        }),
        None => json!({"op": "get", "ok": true, "status": 404, "missing": true}),
    })
}

fn op_put(
    request: &Value,
    config: &Config,
    clients: &mut HashMap<String, Box<dyn Storage>>,
    rep: &mut Reporter,
) -> Result<Value> {
    let segments = request_path(request)?;
    let storage = request_storage(request);
    let body = request
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| LinkError::config("put 缺少 body"))?;
    let bytes = decode_base64(body).ok_or_else(|| LinkError::config("body 不是合法的 base64"))?;
    if bytes.len() > HARD_MAX_BODY {
        return Err(LinkError::new(
            ErrorKind::Config,
            format!("body 超过上限（{} 字节）", HARD_MAX_BODY),
        ));
    }
    let client = client_for(config, storage.as_deref(), clients, rep)?;
    crate::sync::put_atomic(client, rep, &refs(&segments), &bytes)?;
    Ok(json!({"op": "put", "ok": true}))
}

fn op_mkdir(
    request: &Value,
    config: &Config,
    clients: &mut HashMap<String, Box<dyn Storage>>,
    rep: &mut Reporter,
) -> Result<Value> {
    let segments = request_path(request)?;
    let storage = request_storage(request);
    let client = client_for(config, storage.as_deref(), clients, rep)?;
    client.ensure_dir(rep, &refs(&segments))?;
    Ok(json!({"op": "mkdir", "ok": true}))
}

fn op_list(
    request: &Value,
    config: &Config,
    clients: &mut HashMap<String, Box<dyn Storage>>,
    rep: &mut Reporter,
) -> Result<Value> {
    let segments = request_list_path(request)?;
    let storage = request_storage(request);
    let client = client_for(config, storage.as_deref(), clients, rep)?;
    Ok(match client.list(rep, &refs(&segments))? {
        Some(entries) => json!({
            "op": "list",
            "ok": true,
            "entries": entries.iter().map(entry_json).collect::<Vec<_>>(),
        }),
        None => json!({"op": "list", "ok": true, "missing": true}),
    })
}

fn op_stat(
    request: &Value,
    config: &Config,
    clients: &mut HashMap<String, Box<dyn Storage>>,
    rep: &mut Reporter,
) -> Result<Value> {
    let segments = request_path(request)?;
    let storage = request_storage(request);
    let client = client_for(config, storage.as_deref(), clients, rep)?;
    Ok(match client.stat(rep, &refs(&segments))? {
        Some(entry) => json!({"op": "stat", "ok": true, "entry": entry_json(&entry)}),
        None => json!({"op": "stat", "ok": true, "missing": true}),
    })
}

fn op_move(
    request: &Value,
    config: &Config,
    clients: &mut HashMap<String, Box<dyn Storage>>,
    rep: &mut Reporter,
) -> Result<Value> {
    let from = request_path_field(request, "from")?;
    let to = request_path_field(request, "to")?;
    let storage = request_storage(request);
    let client = client_for(config, storage.as_deref(), clients, rep)?;
    let outcome = match client.move_to(rep, &refs(&from), &refs(&to))? {
        MoveOutcome::Moved => "moved",
        MoveOutcome::Unsupported => "unsupported",
        MoveOutcome::Conflict => "conflict",
    };
    Ok(json!({"op": "move", "ok": true, "outcome": outcome}))
}

fn op_delete(
    request: &Value,
    config: &Config,
    clients: &mut HashMap<String, Box<dyn Storage>>,
    rep: &mut Reporter,
) -> Result<Value> {
    let segments = request_path(request)?;
    let storage = request_storage(request);
    let client = client_for(config, storage.as_deref(), clients, rep)?;
    let deleted = client.delete(rep, &refs(&segments))?;
    Ok(json!({"op": "delete", "ok": true, "deleted": deleted}))
}

/// Capability negotiation (additive `op`; v1 clients ignore unknown results).
fn op_caps(
    request: &Value,
    config: &Config,
    clients: &mut HashMap<String, Box<dyn Storage>>,
    rep: &mut Reporter,
) -> Result<Value> {
    let storage = request_storage(request);
    let client = client_for(config, storage.as_deref(), clients, rep)?;
    let caps = client.capabilities();
    Ok(json!({
        "op": "caps",
        "ok": true,
        "caps": {
            "get": caps.get,
            "put": caps.put,
            "mkdir": caps.mkdir,
            "list": caps.list,
            "stat": caps.stat,
            "delete": caps.delete,
            "rename": caps.rename,
        },
    }))
}

fn entry_json(entry: &DavEntry) -> Value {
    let mut object = serde_json::Map::new();
    object.insert("name".to_string(), json!(entry.name));
    object.insert("is_dir".to_string(), json!(entry.is_dir));
    object.insert("size".to_string(), json!(entry.size));
    if let Some(modified) = &entry.modified {
        object.insert("modified".to_string(), json!(modified));
    }
    Value::Object(object)
}

/// Parse a named path field (`move` uses `from` / `to`).
fn request_path_field(request: &Value, name: &str) -> Result<Vec<String>> {
    let raw = request
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| LinkError::config(format!("缺少 {name}")))?;
    parse_path(raw)
}
fn request_storage(request: &Value) -> Option<String> {
    request
        .get("storage")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn request_path(request: &Value) -> Result<Vec<String>> {
    let raw = request
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| LinkError::config("缺少 path"))?;
    parse_path(raw)
}

/// `list` is the one operation where an empty path names the remote root.
/// The storage layer receives an empty segment list, which both the WebDAV and
/// HTTP adapters interpret as `remote_root` itself. Absolute paths and `..`
/// remain prohibited.
fn request_list_path(request: &Value) -> Result<Vec<String>> {
    let raw = request
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| LinkError::config("缺少 path"))?;
    if raw.trim().is_empty() {
        Ok(Vec::new())
    } else {
        parse_path(raw)
    }
}

/// Validate a relative cloud path and split it into segments.
fn parse_path(raw: &str) -> Result<Vec<String>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(LinkError::config("path 不能为空"));
    }
    if raw.starts_with('/') {
        return Err(LinkError::config(
            "path 必须是相对 remote_root 的路径，不能以 / 开头",
        ));
    }
    if raw.contains('\\') {
        return Err(LinkError::config("path 不能包含反斜杠"));
    }
    let mut segments = Vec::new();
    for segment in raw.split('/') {
        if segment.is_empty() {
            return Err(LinkError::config("path 不能包含空路径段"));
        }
        if segment == "." || segment == ".." {
            return Err(LinkError::config("path 不能包含 . 或 .."));
        }
        if segment.chars().any(char::is_control) {
            return Err(LinkError::config("path 不能包含控制字符"));
        }
        if segment.len() > MAX_SEGMENT_BYTES {
            return Err(LinkError::config(format!(
                "path 路径段超过 {MAX_SEGMENT_BYTES} 字节"
            )));
        }
        segments.push(segment.to_string());
    }
    Ok(segments)
}

fn refs(segments: &[String]) -> Vec<&str> {
    segments.iter().map(String::as_str).collect()
}

/// Build (and memoise) one client per requested storage id.
fn client_for<'a>(
    config: &Config,
    storage: Option<&str>,
    clients: &'a mut HashMap<String, Box<dyn Storage>>,
    rep: &mut Reporter,
) -> Result<&'a dyn Storage> {
    let key = storage.unwrap_or("").to_string();
    if !clients.contains_key(&key) {
        let client = build_client(config, storage, rep)?;
        clients.insert(key.clone(), client);
    }
    Ok(clients
        .get(&key)
        .expect("client was just inserted")
        .as_ref())
}

fn build_client(
    config: &Config,
    storage: Option<&str>,
    rep: &mut Reporter,
) -> Result<Box<dyn Storage>> {
    let Some(id) = storage.map(str::trim).filter(|id| !id.is_empty()) else {
        return crate::storage::open(config, rep);
    };
    if id == config.active_storage_id() {
        return crate::storage::open(config, rep);
    }
    let entry = config
        .all_storages()
        .into_iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| LinkError::config(format!("同步方式「{id}」不存在")))?;
    let kind = entry.kind.trim();
    if kind != "" && kind != "webdav" && kind != "http" && kind != "s3" {
        return Err(LinkError::config(format!(
            "同步方式「{}」的 kind=\"{}\" 暂不支持（支持 webdav/http/s3）",
            entry.name, entry.kind
        )));
    }
    if kind == "s3" {
        return Ok(Box::new(crate::s3::S3Storage::from_entry(
            &entry,
            config.sync_cfg(),
            rep,
        )?));
    }
    let endpoint = Endpoint::parse(&entry.url)?;
    let target = DavTarget {
        endpoint: &endpoint,
        remote_root: &entry.remote_root,
        username: &entry.username,
        password: &entry.password,
        ca_cert: &entry.ca_cert,
        insecure: entry.insecure,
        retries: config.sync_cfg().retries,
        timeout_secs: config.sync_cfg().timeout_secs,
        label: "remote",
    };
    if kind == "http" {
        crate::storage::open_http_target(&target, rep)
    } else {
        crate::storage::open_webdav_target(&target, rep)
    }
}

/// Standard-alphabet base64 with padding (the inverse of
/// [`crate::webdav::base64_encode`]).
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    const INVALID: u8 = 0xFF;
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut table = [INVALID; 256];
    for (index, byte) in alphabet.iter().enumerate() {
        table[*byte as usize] = index as u8;
    }
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let chunks: Vec<&[u8]> = bytes.chunks(4).collect();
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (chunk_index, chunk) in chunks.iter().enumerate() {
        let mut values = [0_u8; 4];
        let mut padding = 0;
        for (index, byte) in chunk.iter().enumerate() {
            if *byte == b'=' {
                if index < 2 {
                    return None;
                }
                padding += 1;
                values[index] = 0;
            } else {
                let value = table[*byte as usize];
                if value == INVALID {
                    return None;
                }
                values[index] = value;
            }
        }
        if padding > 2 || (padding > 0 && chunk_index + 1 != chunks.len()) {
            return None;
        }
        out.push((values[0] << 2) | (values[1] >> 4));
        if padding < 2 {
            out.push((values[1] << 4) | (values[2] >> 2));
        }
        if padding < 1 {
            out.push((values[2] << 6) | values[3]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_must_stay_relative_and_simple() {
        assert_eq!(parse_path("GBA/a/b").unwrap(), ["GBA", "a", "b"]);
        for bad in ["", "/abs", "a//b", "a/../b", "a/./b", "a\\b"] {
            assert!(parse_path(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn list_accepts_an_empty_path_for_the_remote_root() {
        assert!(request_list_path(&json!({"path": ""})).unwrap().is_empty());
        assert!(request_list_path(&json!({"path": "   "}))
            .unwrap()
            .is_empty());
        assert_eq!(
            request_list_path(&json!({"path": "GBA/a"})).unwrap(),
            vec!["GBA".to_string(), "a".to_string()]
        );
        for bad in [
            json!({}),
            json!({"path": "/"}),
            json!({"path": "/abs"}),
            json!({"path": "."}),
            json!({"path": ".."}),
            json!({"path": "a/../b"}),
        ] {
            assert!(request_list_path(&bad).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn base64_roundtrips() {
        for sample in [
            b"".as_slice(),
            b"a",
            b"ab",
            b"abc",
            b"abcd",
            b"\x00\xff\x80",
        ] {
            let encoded = base64_encode(sample);
            assert_eq!(decode_base64(&encoded).unwrap(), sample);
        }
        assert!(decode_base64("a").is_none());
        assert!(decode_base64("====").is_none());
        assert!(decode_base64("QQ==QQ==").is_none());
    }
}
