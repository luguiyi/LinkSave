//! Optional HTTP backend adapter (`kind = "http"`).
//!
//! The HTTP backend is a thin object API served by `linksave-server`; it does
//! not change the LinkSave CLI protocol or the V2 cloud layout. This module
//! maps the `Storage` trait onto the JSON/HTTP API v1 and reuses the WebDAV
//! transport for TLS, authentication, retries and timeouts.
//!
//! API base (`url`) examples:
//!
//! ```text
//! http://127.0.0.1:8788/v1
//! https://sync.example.com/v1
//! ```
//!
//! Paths are always relative to `remote_root`, exactly like the WebDAV adapter.

use serde_json::{json, Value};

use crate::config::Config;
use crate::error::{ErrorKind, LinkError, Result};
use crate::output::Reporter;
use crate::storage::{Capabilities, MoveOutcome};
use crate::webdav::{encode_query_value, DavClient, DavEntry, DavResponse, DavTarget};

/// HTTP backend object client scoped to one configured remote root.
pub struct HttpStorage {
    transport: DavClient,
    /// API base without a trailing slash, e.g. `http://host/v1`.
    base: String,
    remote_segments: Vec<String>,
}

impl HttpStorage {
    /// Build the active `kind="http"` backend.
    pub fn new(config: &Config, rep: &mut Reporter) -> Result<HttpStorage> {
        let target = DavTarget {
            endpoint: config.endpoint(),
            remote_root: &config.webdav().remote_root,
            username: &config.webdav().username,
            password: &config.webdav().password,
            ca_cert: &config.webdav().ca_cert,
            insecure: config.webdav().insecure,
            retries: config.sync_cfg().retries,
            timeout_secs: config.sync_cfg().timeout_secs,
            label: "http",
        };
        HttpStorage::from_target(&target, rep)
    }

    /// Build a target for `remote batch` by storage id.
    pub fn from_target(target: &DavTarget<'_>, rep: &mut Reporter) -> Result<HttpStorage> {
        let base = target.endpoint.base_url();
        let remote_segments: Vec<String> = crate::config::normalize_remote_root(target.remote_root)
            .unwrap_or_else(|_| target.remote_root.to_string())
            .trim_start_matches('/')
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::to_string)
            .collect();
        Ok(HttpStorage {
            transport: DavClient::from_target(target, rep)?,
            base,
            remote_segments,
        })
    }

    fn object_path(&self, rel: &[&str]) -> String {
        self.remote_segments
            .iter()
            .map(String::as_str)
            .chain(rel.iter().copied())
            .collect::<Vec<_>>()
            .join("/")
    }

    fn object_url(&self, rel: &[&str], extra: &str) -> String {
        format!(
            "{}/objects?path={}{}",
            self.base.trim_end_matches('/'),
            encode_query_value(&self.object_path(rel)),
            extra
        )
    }

    fn object_url_json(&self, rel: &[&str], extra: &str) -> String {
        self.object_url(rel, extra)
    }

    fn request(
        &self,
        rep: &mut Reporter,
        method: &str,
        url: &str,
        headers: &[(&str, String)],
        body: Option<&[u8]>,
        max_body: Option<usize>,
    ) -> Result<DavResponse> {
        self.transport
            .request(rep, method, url, headers, body, max_body)
    }

    fn ensure_success(&self, response: DavResponse) -> Result<DavResponse> {
        match response.status {
            200..=299 => Ok(response),
            status => Err(status_error(status, &response.body)),
        }
    }

    fn json_entry(body: &[u8]) -> Result<DavEntry> {
        let value: Value = serde_json::from_slice(body).map_err(|err| {
            LinkError::new(
                ErrorKind::Server,
                format!("HTTP backend 返回非法 JSON：{err}"),
            )
        })?;
        let name = value["name"]
            .as_str()
            .ok_or_else(|| LinkError::new(ErrorKind::Server, "HTTP backend 缺少 name"))?;
        let is_dir = value["is_dir"].as_bool().unwrap_or(false);
        let size = value["size"].as_u64().unwrap_or(0);
        let modified = value["modified"].as_str().map(str::to_string);
        Ok(DavEntry {
            name: name.to_string(),
            is_dir,
            size,
            modified,
        })
    }

    fn json_entries(body: &[u8]) -> Result<Vec<DavEntry>> {
        let value: Value = serde_json::from_slice(body).map_err(|err| {
            LinkError::new(
                ErrorKind::Server,
                format!("HTTP backend 返回非法 JSON：{err}"),
            )
        })?;
        let entries = value["entries"]
            .as_array()
            .ok_or_else(|| LinkError::new(ErrorKind::Server, "HTTP backend 缺少 entries"))?;
        entries
            .iter()
            .map(|entry| {
                let name = entry["name"].as_str().ok_or_else(|| {
                    LinkError::new(ErrorKind::Server, "HTTP backend entry 缺少 name")
                })?;
                Ok(DavEntry {
                    name: name.to_string(),
                    is_dir: entry["is_dir"].as_bool().unwrap_or(false),
                    size: entry["size"].as_u64().unwrap_or(0),
                    modified: entry["modified"].as_str().map(str::to_string),
                })
            })
            .collect()
    }
}

impl crate::storage::Storage for HttpStorage {
    fn capabilities(&self) -> Capabilities {
        Capabilities::HTTP
    }

    fn get(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<Vec<u8>>> {
        self.get_limited(rep, rel, 64 * 1024 * 1024)
    }

    fn get_limited(
        &self,
        rep: &mut Reporter,
        rel: &[&str],
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>> {
        let url = self.object_url(rel, "");
        let response = self.request(rep, "GET", &url, &[], None, Some(max_bytes))?;
        match response.status {
            200..=299 => Ok(Some(response.body)),
            404 | 410 => Ok(None),
            status => Err(status_error(status, &response.body)),
        }
    }

    fn list(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<Vec<DavEntry>>> {
        let url = self.object_url_json(rel, "&list=1");
        let response = self.request(rep, "GET", &url, &[], None, Some(8 * 1024 * 1024))?;
        match response.status {
            200..=299 => Ok(Some(Self::json_entries(&response.body)?)),
            404 | 410 => Ok(None),
            status => Err(status_error(status, &response.body)),
        }
    }

    fn stat(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<DavEntry>> {
        let url = self.object_url_json(rel, "&stat=1");
        let response = self.request(rep, "GET", &url, &[], None, Some(1024 * 1024))?;
        match response.status {
            200..=299 => Ok(Some(Self::json_entry(&response.body)?)),
            404 | 410 => Ok(None),
            status => Err(status_error(status, &response.body)),
        }
    }

    fn put(&self, rep: &mut Reporter, rel: &[&str], bytes: &[u8]) -> Result<()> {
        let url = self.object_url(rel, "");
        let response = self.request(
            rep,
            "PUT",
            &url,
            &[("Content-Type", "application/octet-stream".to_string())],
            Some(bytes),
            Some(1024 * 1024),
        )?;
        self.ensure_success(response).map(|_| ())
    }

    fn delete(&self, rep: &mut Reporter, rel: &[&str]) -> Result<bool> {
        let url = self.object_url(rel, "");
        let response = self.request(rep, "DELETE", &url, &[], None, Some(1024 * 1024))?;
        match response.status {
            200..=299 => Ok(true),
            404 | 410 => Ok(false),
            status => Err(status_error(status, &response.body)),
        }
    }

    fn mkcol(&self, rep: &mut Reporter, rel: &[&str]) -> Result<()> {
        let url = format!(
            "{}/objects/mkdir?path={}",
            self.base.trim_end_matches('/'),
            encode_query_value(&self.object_path(rel))
        );
        let response = self.request(rep, "POST", &url, &[], None, Some(1024 * 1024))?;
        self.ensure_success(response).map(|_| ())
    }

    fn ensure_dir(&self, rep: &mut Reporter, rel: &[&str]) -> Result<()> {
        self.mkcol(rep, rel)
    }

    fn move_to(&self, rep: &mut Reporter, from: &[&str], to: &[&str]) -> Result<MoveOutcome> {
        let url = format!("{}/objects/move", self.base.trim_end_matches('/'));
        let body = json!({
            "from": self.object_path(from),
            "to": self.object_path(to),
            "overwrite": true,
        })
        .to_string();
        let response = self.request(
            rep,
            "POST",
            &url,
            &[("Content-Type", "application/json".to_string())],
            Some(body.as_bytes()),
            Some(1024 * 1024),
        )?;
        match response.status {
            200..=299 => Ok(MoveOutcome::Moved),
            405 | 501 => Ok(MoveOutcome::Unsupported),
            409 | 412 => Ok(MoveOutcome::Conflict),
            404 | 410 => Err(LinkError::new(
                ErrorKind::Server,
                "HTTP backend MOVE 源文件不存在（HTTP 404）",
            )),
            status => Err(status_error(status, &response.body)),
        }
    }

    fn location(&self, rel: &[&str]) -> String {
        self.object_url(rel, "")
    }

    fn probe(&self, rep: &mut Reporter) -> Result<u16> {
        let url = format!("{}/health", self.base.trim_end_matches('/'));
        let response = self.request(rep, "GET", &url, &[], None, Some(64 * 1024))?;
        self.ensure_success(response)
            .map(|response| response.status)
    }
}

fn status_error(status: u16, body: &[u8]) -> LinkError {
    let detail = String::from_utf8_lossy(body).trim().to_string();
    let message = if detail.is_empty() {
        format!("HTTP backend 请求失败（HTTP {status}）")
    } else {
        format!("HTTP backend 请求失败（HTTP {status}）：{detail}")
    };
    match status {
        401 | 403 => LinkError::new(ErrorKind::Auth, message),
        404 | 410 => LinkError::new(ErrorKind::Server, message),
        408 => LinkError::new(ErrorKind::Timeout, message),
        400 => LinkError::new(ErrorKind::Config, message),
        500..=599 => LinkError::new(ErrorKind::Server, message),
        _ => LinkError::new(ErrorKind::Server, message),
    }
}
