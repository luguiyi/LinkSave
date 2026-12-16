//! S3-compatible object storage adapter (`kind = "s3"`).
//!
//! The adapter maps the existing [`Storage`] trait onto the S3 REST API
//! (SigV4 signed `GET`/`PUT`/`DELETE`/`ListObjectsV2` requests) and reuses the
//! WebDAV transport for TCP/TLS, CA handling, timeouts, retries and response
//! body limits. It does not change the LinkSave protocol or the cloud layout:
//! keys are `<prefix>/<relative path>` and directories are represented by
//! trailing-slash zero-byte marker objects.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use roxmltree::Document;
use sha2::{Digest, Sha256};

use crate::config::{normalize_remote_root, split_remote_root, Config, StorageConfig, SyncConfig};
use crate::error::{ErrorKind, LinkError, Result};
use crate::hash;
use crate::output::Reporter;
use crate::storage::{Capabilities, MoveOutcome, Storage};
use crate::webdav::{
    encode_query_value, encode_segment, DavClient, DavEntry, DavTarget, Endpoint,
};

pub const ACCESS_KEY_ENV: &str = "LINKSAVE_S3_ACCESS_KEY";
pub const SECRET_KEY_ENV: &str = "LINKSAVE_S3_SECRET_KEY";
pub const SESSION_TOKEN_ENV: &str = "LINKSAVE_S3_SESSION_TOKEN";

const MAX_LIST_PAGES: usize = 100_000;
const MAX_LIST_XML: usize = 16 * 1024 * 1024;
const DEFAULT_GET_LIMIT: usize = 64 * 1024 * 1024;

/// How object URLs address the bucket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStyle {
    Auto,
    On,
    Off,
}

/// Parse `s3_path_style`: empty/`auto`, `on`, or `off`.
pub fn parse_path_style(raw: &str) -> Option<PathStyle> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => Some(PathStyle::Auto),
        "on" => Some(PathStyle::On),
        "off" => Some(PathStyle::Off),
        _ => None,
    }
}

/// Canonical value stored in the config after validation.
pub fn normalize_path_style(raw: &str) -> Result<&'static str> {
    match parse_path_style(raw) {
        Some(PathStyle::Auto) => Ok("auto"),
        Some(PathStyle::On) => Ok("on"),
        Some(PathStyle::Off) => Ok("off"),
        None => Err(LinkError::config(
            "s3_path_style 必须是 auto、on 或 off",
        )),
    }
}

pub fn validate_bucket(bucket: &str) -> Result<()> {
    let bucket = bucket.trim();
    if bucket.is_empty() {
        return Err(LinkError::config("配置错误：s3_bucket 不能为空"));
    }
    if bucket.contains('/') || bucket.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(LinkError::config(
            "配置错误：s3_bucket 不能包含斜杠、空白或控制字符",
        ));
    }
    Ok(())
}

pub fn validate_region(region: &str) -> Result<()> {
    let region = region.trim();
    if region.is_empty() {
        return Err(LinkError::config("配置错误：s3_region 不能为空"));
    }
    if region
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '/')
    {
        return Err(LinkError::config(
            "配置错误：s3_region 不能包含空白、斜杠或控制字符",
        ));
    }
    Ok(())
}

pub fn validate_access_key(access_key: &str) -> Result<()> {
    let access_key = access_key.trim();
    if access_key.is_empty() {
        return Err(LinkError::config(
            "配置错误：s3_access_key 不能为空（可用环境变量 LINKSAVE_S3_ACCESS_KEY）",
        ));
    }
    if access_key.chars().any(char::is_control) {
        return Err(LinkError::config(
            "配置错误：s3_access_key 不能包含控制字符",
        ));
    }
    Ok(())
}

pub fn validate_secret_key(secret_key: &str) -> Result<()> {
    if secret_key.is_empty() {
        return Err(LinkError::config(
            "配置错误：s3_secret_key 不能为空（可用环境变量 LINKSAVE_S3_SECRET_KEY）",
        ));
    }
    if secret_key.chars().any(char::is_control) {
        return Err(LinkError::config(
            "配置错误：s3_secret_key 不能包含控制字符",
        ));
    }
    Ok(())
}

pub fn validate_session_token(token: &str) -> Result<()> {
    if token.chars().any(char::is_control) {
        return Err(LinkError::config(
            "配置错误：s3_session_token 不能包含控制字符",
        ));
    }
    Ok(())
}

/// Validate the S3 fields shared by config loading, `config set` and the
/// adapter constructor. Returns the parsed endpoint and normalized prefix.
#[allow(clippy::too_many_arguments)]
pub fn validate_fields(
    url: &str,
    remote_root: &str,
    bucket: &str,
    region: &str,
    access_key: &str,
    secret_key: &str,
    session_token: &str,
    path_style: &str,
) -> Result<(Endpoint, String)> {
    let url = url.trim();
    if url.is_empty() {
        return Err(LinkError::config("配置错误：s3 的 url（endpoint）不能为空"));
    }
    let endpoint = Endpoint::parse(url)
        .map_err(|err| LinkError::config(format!("配置错误：s3 endpoint（url）{}", err.message())))?;
    if !endpoint.base_path.is_empty() {
        return Err(LinkError::config(
            "配置错误：s3 url 只能是 endpoint（scheme://host[:port]），不能包含路径",
        ));
    }
    validate_bucket(bucket)?;
    validate_region(region)?;
    validate_access_key(access_key)?;
    validate_secret_key(secret_key)?;
    validate_session_token(session_token)?;
    let _ = normalize_path_style(path_style)?;
    let remote_root = normalize_remote_root(remote_root)
        .map_err(|detail| LinkError::config(format!("remote_root 无效：{detail}")))?;
    Ok((endpoint, remote_root))
}

fn is_aws_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "amazonaws.com" || host.ends_with(".amazonaws.com")
}

fn is_ip_literal(host: &str) -> bool {
    host.contains(':') || host.parse::<std::net::Ipv4Addr>().is_ok()
}

fn validate_segment(segment: &str) -> Result<()> {
    if segment.is_empty() || segment == "." || segment == ".." {
        return Err(LinkError::config(format!(
            "S3 路径段无效：{segment:?}"
        )));
    }
    if segment.contains('/') || segment.contains('\\') || segment.chars().any(char::is_control) {
        return Err(LinkError::config(format!(
            "S3 路径段包含非法字符：{segment:?}"
        )));
    }
    Ok(())
}

/// One S3-compatible target scoped to a bucket and key prefix.
pub struct S3Storage {
    transport: DavClient,
    region: String,
    bucket: String,
    access_key: String,
    secret_key: String,
    session_token: String,
    /// Normalized key prefix segments (`remote_root` without slashes).
    prefix: Vec<String>,
    /// True: endpoint/bucket/key; false: bucket.endpoint/key.
    path_style: bool,
}

impl S3Storage {
    /// Build the active `kind = "s3"` backend from the loaded config.
    pub fn new(config: &Config, rep: &mut Reporter) -> Result<S3Storage> {
        let s = config.webdav();
        S3Storage::from_fields(
            &s.url,
            &s.remote_root,
            &s.s3_bucket,
            &s.s3_region,
            &s.s3_access_key,
            &s.s3_secret_key,
            &s.s3_session_token,
            &s.s3_path_style,
            &s.ca_cert,
            s.insecure,
            config.sync_cfg(),
            rep,
        )
    }

    /// Build a non-active S3 target by storage id (`remote batch`).
    pub fn from_entry(
        entry: &StorageConfig,
        sync: &SyncConfig,
        rep: &mut Reporter,
    ) -> Result<S3Storage> {
        S3Storage::from_fields(
            &entry.url,
            &entry.remote_root,
            &entry.s3_bucket,
            &entry.s3_region,
            &entry.s3_access_key,
            &entry.s3_secret_key,
            &entry.s3_session_token,
            &entry.s3_path_style,
            &entry.ca_cert,
            entry.insecure,
            sync,
            rep,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_fields(
        url: &str,
        remote_root: &str,
        bucket: &str,
        region: &str,
        access_key: &str,
        secret_key: &str,
        session_token: &str,
        path_style: &str,
        ca_cert: &str,
        insecure: bool,
        sync: &SyncConfig,
        rep: &mut Reporter,
    ) -> Result<S3Storage> {
        let (endpoint, remote_root) = validate_fields(
            url,
            remote_root,
            bucket,
            region,
            access_key,
            secret_key,
            session_token,
            path_style,
        )?;
        let style = parse_path_style(path_style).unwrap_or(PathStyle::Auto);
        let use_path_style = match style {
            PathStyle::On => true,
            PathStyle::Off => false,
            PathStyle::Auto => !is_aws_host(&endpoint.host),
        };
        if !use_path_style && is_ip_literal(&endpoint.host) {
            return Err(LinkError::config(
                "配置错误：s3_path_style=off（virtual-hosted-style）需要域名 endpoint，不能使用 IP 地址",
            ));
        }
        let effective = if use_path_style {
            endpoint
        } else {
            let virtual_url = format!(
                "{}://{}.{}",
                endpoint.scheme(),
                bucket.trim(),
                endpoint.authority()
            );
            Endpoint::parse(&virtual_url)
                .map_err(|err| LinkError::config(format!("配置错误：S3 virtual-host 地址无效：{}", err.message())))?
        };
        let target = DavTarget {
            endpoint: &effective,
            remote_root: "",
            username: "",
            password: "",
            ca_cert,
            insecure,
            retries: sync.retries,
            timeout_secs: sync.timeout_secs,
            label: "s3",
        };
        let transport = DavClient::from_target(&target, rep)?;
        Ok(S3Storage {
            transport,
            region: region.trim().to_string(),
            bucket: bucket.trim().to_string(),
            access_key: access_key.trim().to_string(),
            secret_key: secret_key.to_string(),
            session_token: session_token.to_string(),
            prefix: split_remote_root(&remote_root),
            path_style: use_path_style,
        })
    }

    // -- key / path helpers -------------------------------------------------

    fn full_key_raw(&self, rel: &[&str]) -> Result<String> {
        let mut parts: Vec<&str> = self.prefix.iter().map(String::as_str).collect();
        for segment in rel {
            validate_segment(segment)?;
            parts.push(segment);
        }
        Ok(parts.join("/"))
    }

    /// Raw directory prefix (always either empty or ending with `/`).
    fn dir_prefix_raw(&self, rel: &[&str]) -> Result<String> {
        let key = self.full_key_raw(rel)?;
        if key.is_empty() {
            Ok(String::new())
        } else {
            Ok(format!("{key}/"))
        }
    }

    fn bucket_root_path(&self) -> String {
        if self.path_style {
            format!("/{}", encode_segment(&self.bucket))
        } else {
            "/".to_string()
        }
    }

    fn object_path(&self, raw_key: &str) -> String {
        if self.path_style {
            if raw_key.is_empty() {
                self.bucket_root_path()
            } else {
                format!(
                    "/{}/{}",
                    encode_segment(&self.bucket),
                    encode_raw_key(raw_key)
                )
            }
        } else if raw_key.is_empty() {
            "/".to_string()
        } else {
            format!("/{}", encode_raw_key(raw_key))
        }
    }

    fn location_of(&self, rel: &[&str]) -> String {
        match self.full_key_raw(rel) {
            Ok(key) if key.is_empty() => format!("s3://{}", self.bucket),
            Ok(key) => format!("s3://{}/{}", self.bucket, key),
            Err(_) => format!("s3://{}", self.bucket),
        }
    }

    // -- signed requests ----------------------------------------------------

    fn request_signed(
        &self,
        rep: &mut Reporter,
        method: &str,
        path: &str,
        query: &[(String, String)],
        body: Option<&[u8]>,
        extra_headers: &[(String, String)],
        max_body: Option<usize>,
    ) -> Result<crate::webdav::DavResponse> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.request_signed_at(
            rep,
            method,
            path,
            query,
            body,
            extra_headers,
            max_body,
            now,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn request_signed_at(
        &self,
        rep: &mut Reporter,
        method: &str,
        path: &str,
        query: &[(String, String)],
        body: Option<&[u8]>,
        extra_headers: &[(String, String)],
        max_body: Option<usize>,
        now_secs: u64,
    ) -> Result<crate::webdav::DavResponse> {
        let payload_hash = hash::sha256_hex(body.unwrap_or(&[]));
        let (amz_date, date_stamp) = utc_amz_date(now_secs);
        let endpoint = self.transport.endpoint();
        // Every `x-amz-*` header sent to S3 must be part of the signature.
        let mut signed_extras: Vec<(String, String)> = extra_headers
            .iter()
            .filter(|(name, _)| name.to_ascii_lowercase().starts_with("x-amz-"))
            .map(|(name, value)| (name.to_ascii_lowercase(), value.clone()))
            .collect();
        signed_extras.sort_by(|a, b| a.0.cmp(&b.0));
        let auth = sign_v4(&SignInput {
            method,
            canonical_uri: path,
            query,
            host: endpoint.authority(),
            payload_hash: &payload_hash,
            region: &self.region,
            access_key: &self.access_key,
            secret_key: &self.secret_key,
            session_token: &self.session_token,
            extra_headers: &signed_extras,
            amz_date: &amz_date,
            date_stamp: &date_stamp,
        });
        let mut headers: Vec<(&str, String)> = vec![
            ("Authorization", auth),
            ("x-amz-content-sha256", payload_hash),
            ("x-amz-date", amz_date),
        ];
        if !self.session_token.is_empty() {
            headers.push(("x-amz-security-token", self.session_token.clone()));
        }
        for (name, value) in extra_headers {
            headers.push((name.as_str(), value.clone()));
        }
        let query_string = canonical_query(query);
        let mut url = format!(
            "{}://{}{}",
            endpoint.scheme(),
            endpoint.authority(),
            path
        );
        if !query_string.is_empty() {
            url.push('?');
            url.push_str(&query_string);
        }
        self.transport
            .request(rep, method, &url, &headers, body, max_body)
    }

    fn list_page(
        &self,
        rep: &mut Reporter,
        prefix_raw: &str,
        delimiter: Option<&str>,
        max_keys: usize,
        continuation: Option<&str>,
    ) -> Result<ListPage> {
        let mut query: Vec<(String, String)> = vec![
            ("list-type".to_string(), "2".to_string()),
            ("prefix".to_string(), prefix_raw.to_string()),
            ("max-keys".to_string(), max_keys.to_string()),
        ];
        if let Some(delimiter) = delimiter {
            query.push(("delimiter".to_string(), delimiter.to_string()));
        }
        if let Some(token) = continuation {
            query.push(("continuation-token".to_string(), token.to_string()));
        }
        let response = self.request_signed(
            rep,
            "GET",
            &self.bucket_root_path(),
            &query,
            None,
            &[],
            Some(MAX_LIST_XML),
        )?;
        match response.status {
            200..=299 => parse_list_response(&response.body),
            404 => Err(LinkError::new(
                ErrorKind::Server,
                format!(
                    "S3 桶不存在或 endpoint 错误（HTTP 404，bucket={:?}，请检查 url 与 s3_bucket）",
                    self.bucket
                ),
            )),
            401 | 403 => Err(LinkError::new(
                ErrorKind::Auth,
                format!(
                    "S3 认证或权限失败（HTTP {}），请检查 s3_access_key/s3_secret_key 与桶权限",
                    response.status
                ),
            )),
            status => Err(s3_status_error(status, &response.body)),
        }
    }

    fn key_exists(&self, rep: &mut Reporter, prefix_raw: &str) -> Result<bool> {
        let page = self.list_page(rep, prefix_raw, None, 1, None)?;
        Ok(!page.objects.is_empty() || !page.common_prefixes.is_empty())
    }

    fn list_all_keys(&self, rep: &mut Reporter, prefix_raw: &str) -> Result<Vec<String>> {
        let mut keys = Vec::new();
        let mut continuation: Option<String> = None;
        for _ in 0..MAX_LIST_PAGES {
            let page = self.list_page(rep, prefix_raw, None, 1000, continuation.as_deref())?;
            keys.extend(page.objects.into_iter().map(|object| object.key));
            match page.next_token {
                Some(token) => continuation = Some(token),
                None => return Ok(keys),
            }
        }
        Err(LinkError::new(
            ErrorKind::Server,
            "S3 列举结果分页过多，已中止",
        ))
    }

    fn delete_object(&self, rep: &mut Reporter, raw_key: &str) -> Result<bool> {
        let path = self.object_path(raw_key);
        let response = self.request_signed(rep, "DELETE", &path, &[], None, &[], None)?;
        match response.status {
            200..=299 => Ok(true),
            404 | 410 => Ok(false),
            status => Err(s3_status_error(status, &response.body)),
        }
    }

    fn put_raw(
        &self,
        rep: &mut Reporter,
        raw_key: &str,
        bytes: &[u8],
        content_type: &str,
    ) -> Result<()> {
        let path = self.object_path(raw_key);
        let headers = vec![("Content-Type".to_string(), content_type.to_string())];
        let response = self.request_signed(rep, "PUT", &path, &[], Some(bytes), &headers, None)?;
        match response.status {
            200..=299 => Ok(()),
            status => Err(s3_status_error(status, &response.body)),
        }
    }
}

impl Storage for S3Storage {
    fn capabilities(&self) -> Capabilities {
        Capabilities::S3
    }

    fn get(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<Vec<u8>>> {
        self.get_limited(rep, rel, DEFAULT_GET_LIMIT)
    }

    fn get_limited(
        &self,
        rep: &mut Reporter,
        rel: &[&str],
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>> {
        let raw_key = self.full_key_raw(rel)?;
        if raw_key.is_empty() {
            return Err(LinkError::config("S3 GET 路径不能为空"));
        }
        let path = self.object_path(&raw_key);
        let response = self.request_signed(rep, "GET", &path, &[], None, &[], Some(max_bytes))?;
        match response.status {
            200..=299 => {
                if response.body.len() > max_bytes {
                    return Err(LinkError::new(
                        ErrorKind::Server,
                        format!("S3 响应体超过上限（{max_bytes} 字节）"),
                    ));
                }
                Ok(Some(response.body))
            }
            404 | 410 => Ok(None),
            status => Err(s3_status_error(status, &response.body)),
        }
    }

    fn list(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<Vec<DavEntry>>> {
        let dir_prefix = self.dir_prefix_raw(rel)?;
        let mut entries: BTreeMap<String, DavEntry> = BTreeMap::new();
        let mut continuation: Option<String> = None;
        for _ in 0..MAX_LIST_PAGES {
            let page = self.list_page(rep, &dir_prefix, Some("/"), 1000, continuation.as_deref())?;
            for common in page.common_prefixes {
                let Some(rest) = common.strip_prefix(&dir_prefix) else {
                    continue;
                };
                let name = rest.trim_end_matches('/');
                if name.is_empty() || name.contains('/') {
                    continue;
                }
                entries.entry(name.to_string()).or_insert_with(|| DavEntry {
                    name: name.to_string(),
                    is_dir: true,
                    size: 0,
                    modified: None,
                });
            }
            for object in page.objects {
                let Some(rest) = object.key.strip_prefix(&dir_prefix) else {
                    continue;
                };
                if rest.is_empty() {
                    // The directory marker itself is never listed as a file.
                    continue;
                }
                if rest.ends_with('/') {
                    let name = rest.trim_end_matches('/');
                    if !name.is_empty() && !name.contains('/') {
                        entries.entry(name.to_string()).or_insert_with(|| DavEntry {
                            name: name.to_string(),
                            is_dir: true,
                            size: 0,
                            modified: None,
                        });
                    }
                    continue;
                }
                if rest.contains('/') {
                    continue;
                }
                entries.insert(
                    rest.to_string(),
                    DavEntry {
                        name: rest.to_string(),
                        is_dir: false,
                        size: object.size,
                        modified: object.last_modified,
                    },
                );
            }
            match page.next_token {
                Some(token) => continuation = Some(token),
                None => {
                    continuation = None;
                    break;
                }
            }
        }
        if continuation.is_some() {
            return Err(LinkError::new(
                ErrorKind::Server,
                "S3 列举结果分页过多，已中止",
            ));
        }
        if rel.is_empty() && self.prefix.is_empty() {
            return Ok(Some(entries.into_values().collect()));
        }
        if entries.is_empty() {
            if self.key_exists(rep, &dir_prefix)? {
                return Ok(Some(Vec::new()));
            }
            return Ok(None);
        }
        Ok(Some(entries.into_values().collect()))
    }

    fn stat(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<DavEntry>> {
        let name = rel
            .last()
            .copied()
            .or_else(|| self.prefix.last().map(String::as_str))
            .unwrap_or(self.bucket.as_str())
            .to_string();
        if rel.is_empty() {
            if self.prefix.is_empty() {
                return Ok(Some(DavEntry {
                    name,
                    is_dir: true,
                    size: 0,
                    modified: None,
                }));
            }
            let dir_prefix = self.dir_prefix_raw(&[])?;
            let page = self.list_page(rep, &dir_prefix, None, 1, None)?;
            if !page.objects.is_empty() {
                return Ok(Some(DavEntry {
                    name,
                    is_dir: true,
                    size: 0,
                    modified: None,
                }));
            }
            return Ok(None);
        }
        let raw_key = self.full_key_raw(rel)?;
        let page = self.list_page(rep, &raw_key, None, 1, None)?;
        if let Some(object) = page.objects.iter().find(|object| object.key == raw_key) {
            return Ok(Some(DavEntry {
                name,
                is_dir: false,
                size: object.size,
                modified: object.last_modified.clone(),
            }));
        }
        let dir_prefix = format!("{raw_key}/");
        let page = self.list_page(rep, &dir_prefix, None, 1, None)?;
        if !page.objects.is_empty() || !page.common_prefixes.is_empty() {
            return Ok(Some(DavEntry {
                name,
                is_dir: true,
                size: 0,
                modified: None,
            }));
        }
        Ok(None)
    }

    fn put(&self, rep: &mut Reporter, rel: &[&str], bytes: &[u8]) -> Result<()> {
        let raw_key = self.full_key_raw(rel)?;
        if raw_key.is_empty() {
            return Err(LinkError::config("S3 PUT 路径不能为空"));
        }
        self.put_raw(rep, &raw_key, bytes, "application/octet-stream")
    }

    fn delete(&self, rep: &mut Reporter, rel: &[&str]) -> Result<bool> {
        let raw_key = self.full_key_raw(rel)?;
        if raw_key.is_empty() {
            let keys = self.list_all_keys(rep, "")?;
            if keys.is_empty() {
                return Ok(false);
            }
            let mut deleted_any = false;
            for key in keys {
                deleted_any |= self.delete_object(rep, &key)?;
            }
            return Ok(deleted_any);
        }
        // File first (exact key), then a directory tree under `<key>/`.
        let page = self.list_page(rep, &raw_key, None, 1, None)?;
        if page.objects.iter().any(|object| object.key == raw_key) {
            return self.delete_object(rep, &raw_key);
        }
        let prefix = format!("{raw_key}/");
        let keys = self.list_all_keys(rep, &prefix)?;
        if keys.is_empty() {
            return Ok(false);
        }
        for key in keys {
            // Treat an already-absent object during recursive cleanup as success.
            let _ = self.delete_object(rep, &key)?;
        }
        Ok(true)
    }

    fn mkcol(&self, rep: &mut Reporter, rel: &[&str]) -> Result<()> {
        let raw_key = self.dir_prefix_raw(rel)?;
        if raw_key.is_empty() {
            // Bucket root: nothing to mark.
            return Ok(());
        }
        self.put_raw(rep, &raw_key, &[], "application/octet-stream")
    }

    fn ensure_dir(&self, rep: &mut Reporter, rel: &[&str]) -> Result<()> {
        for depth in 0..=rel.len() {
            self.mkcol(rep, &rel[..depth])?;
        }
        Ok(())
    }

    fn move_to(&self, rep: &mut Reporter, from: &[&str], to: &[&str]) -> Result<MoveOutcome> {
        let from_key = self.full_key_raw(from)?;
        let to_key = self.full_key_raw(to)?;
        if from_key.is_empty() || to_key.is_empty() {
            return Err(LinkError::config("S3 MOVE 路径不能为空"));
        }
        if from_key == to_key {
            return Ok(MoveOutcome::Moved);
        }
        let to_path = self.object_path(&to_key);
        // `x-amz-copy-source` is path-style `/bucket/<encoded key>` even when
        // data requests use virtual-hosted-style.
        let copy_source = format!(
            "/{}/{}",
            encode_segment(&self.bucket),
            encode_raw_key(&from_key)
        );
        let headers = vec![("x-amz-copy-source".to_string(), copy_source)];
        let response = self.request_signed(rep, "PUT", &to_path, &[], None, &headers, None)?;
        match response.status {
            200..=299 => {
                // CopyObject can return HTTP 200 with an <Error> body.
                if let Some((code, message)) = parse_error_xml(&response.body) {
                    if matches!(code.as_str(), "NotImplemented" | "MethodNotAllowed") {
                        return Ok(MoveOutcome::Unsupported);
                    }
                    return Err(LinkError::new(
                        ErrorKind::Server,
                        format!("S3 CopyObject 失败：{code} {message}"),
                    ));
                }
            }
            405 | 501 => return Ok(MoveOutcome::Unsupported),
            409 | 412 => return Ok(MoveOutcome::Conflict),
            404 | 410 => {
                return Err(LinkError::new(
                    ErrorKind::Server,
                    "MOVE 失败：源文件不存在（S3 HTTP 404）",
                ));
            }
            status => {
                if let Some((code, _)) = parse_error_xml(&response.body) {
                    if matches!(code.as_str(), "NotImplemented" | "MethodNotAllowed") {
                        return Ok(MoveOutcome::Unsupported);
                    }
                }
                return Err(s3_status_error(status, &response.body));
            }
        }
        // The copy is already atomic at the destination; removing the source
        // afterwards keeps a retried move idempotent (a missing source after a
        // successful copy is success).
        self.delete_object(rep, &from_key)?;
        Ok(MoveOutcome::Moved)
    }

    fn location(&self, rel: &[&str]) -> String {
        self.location_of(rel)
    }

    fn probe(&self, rep: &mut Reporter) -> Result<u16> {
        let page = self.list_page(rep, "", None, 1, None)?;
        let _ = page;
        Ok(200)
    }
}

// ---------------------------------------------------------------------------
// SigV4
// ---------------------------------------------------------------------------

struct SignInput<'a> {
    method: &'a str,
    canonical_uri: &'a str,
    query: &'a [(String, String)],
    host: &'a str,
    payload_hash: &'a str,
    region: &'a str,
    access_key: &'a str,
    secret_key: &'a str,
    session_token: &'a str,
    extra_headers: &'a [(String, String)],
    amz_date: &'a str,
    date_stamp: &'a str,
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        block[..32].copy_from_slice(&digest);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36u8; 64];
    let mut outer_pad = [0x5cu8; 64];
    for index in 0..64 {
        inner_pad[index] ^= block[index];
        outer_pad[index] ^= block[index];
    }
    let inner = Sha256::new()
        .chain_update(inner_pad)
        .chain_update(data)
        .finalize();
    let outer = Sha256::new()
        .chain_update(outer_pad)
        .chain_update(inner)
        .finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer);
    out
}

fn canonical_query(query: &[(String, String)]) -> String {
    let mut pairs: Vec<(String, String)> = query
        .iter()
        .map(|(name, value)| (encode_query_value(name), encode_query_value(value)))
        .collect();
    pairs.sort();
    pairs
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("&")
}

fn normalize_header_value(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sign_v4(input: &SignInput<'_>) -> String {
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    headers.insert("host".to_string(), normalize_header_value(input.host));
    headers.insert(
        "x-amz-content-sha256".to_string(),
        input.payload_hash.to_string(),
    );
    headers.insert("x-amz-date".to_string(), input.amz_date.to_string());
    if !input.session_token.is_empty() {
        headers.insert(
            "x-amz-security-token".to_string(),
            normalize_header_value(input.session_token),
        );
    }
    for (name, value) in input.extra_headers {
        headers.insert(
            name.trim().to_ascii_lowercase(),
            normalize_header_value(value),
        );
    }
    let canonical_headers: String = headers
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect();
    let signed_headers = headers
        .keys()
        .cloned()
        .collect::<Vec<_>>()
        .join(";");
    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        input.method,
        input.canonical_uri,
        canonical_query(input.query),
        canonical_headers,
        signed_headers,
        input.payload_hash
    );
    let scope = format!(
        "{}/{}/s3/aws4_request",
        input.date_stamp, input.region
    );
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{}\n{}",
        input.amz_date,
        scope,
        hash::sha256_hex(canonical_request.as_bytes())
    );
    let initial = format!("AWS4{}", input.secret_key);
    let k_date = hmac_sha256(initial.as_bytes(), input.date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, input.region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex_bytes(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
        input.access_key, scope, signed_headers, signature
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn utc_amz_date(epoch_secs: u64) -> (String, String) {
    let days = (epoch_secs / 86_400) as i64;
    let secs = epoch_secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    let date_stamp = format!("{year:04}{month:02}{day:02}");
    let amz_date = format!(
        "{}T{:02}{:02}{:02}Z",
        date_stamp,
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    );
    (amz_date, date_stamp)
}

// ---------------------------------------------------------------------------
// XML response parsing
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ObjectInfo {
    key: String,
    size: u64,
    last_modified: Option<String>,
}

struct ListPage {
    objects: Vec<ObjectInfo>,
    common_prefixes: Vec<String>,
    next_token: Option<String>,
}

fn child_text(node: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    node.children()
        .find(|child| child.is_element() && child.tag_name().name() == name)
        .and_then(|child| child.text())
        .map(|text| text.trim().to_string())
}

fn parse_list_response(body: &[u8]) -> Result<ListPage> {
    let xml = std::str::from_utf8(body)
        .map_err(|_| LinkError::new(ErrorKind::Server, "S3 列举响应不是合法 UTF-8"))?;
    let document = Document::parse(xml)
        .map_err(|err| LinkError::new(ErrorKind::Server, format!("S3 列举响应 XML 无效：{err}")))?;
    let root = document.root_element();
    if root.tag_name().name() == "Error" {
        let (code, message) = parse_error_xml(body)
            .unwrap_or_else(|| ("Unknown".to_string(), String::new()));
        return Err(LinkError::new(
            ErrorKind::Server,
            format!("S3 列举失败：{code} {message}"),
        ));
    }
    let mut objects = Vec::new();
    let mut common_prefixes = Vec::new();
    let mut is_truncated = false;
    let mut next_token = None;
    for child in root.children().filter(|node| node.is_element()) {
        match child.tag_name().name() {
            "IsTruncated" => {
                is_truncated = child
                    .text()
                    .map(|text| text.trim().eq_ignore_ascii_case("true"))
                    .unwrap_or(false);
            }
            "NextContinuationToken" => {
                next_token = child.text().map(|text| text.trim().to_string());
            }
            "Contents" => {
                let Some(key) = child_text(child, "Key") else {
                    return Err(LinkError::new(
                        ErrorKind::Server,
                        "S3 列举响应缺少 Contents/Key",
                    ));
                };
                let size = child_text(child, "Size")
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0);
                let last_modified = child_text(child, "LastModified");
                objects.push(ObjectInfo {
                    key,
                    size,
                    last_modified,
                });
            }
            "CommonPrefixes" => {
                if let Some(prefix) = child_text(child, "Prefix") {
                    common_prefixes.push(prefix);
                }
            }
            _ => {}
        }
    }
    let next_token = if is_truncated {
        match next_token {
            Some(token) if !token.is_empty() => Some(token),
            _ => {
                return Err(LinkError::new(
                    ErrorKind::Server,
                    "S3 列举响应被截断但缺少 NextContinuationToken",
                ))
            }
        }
    } else {
        None
    };
    Ok(ListPage {
        objects,
        common_prefixes,
        next_token,
    })
}

/// Extract `<Code>`/`<Message>` from an S3 error document (only when the root
/// element is `<Error>`; success responses such as CopyObjectResult contain
/// neither field).
fn parse_error_xml(body: &[u8]) -> Option<(String, String)> {
    let xml = std::str::from_utf8(body).ok()?;
    let document = Document::parse(xml).ok()?;
    let root = document.root_element();
    if root.tag_name().name() != "Error" {
        return None;
    }
    let code = child_text(root, "Code").unwrap_or_else(|| "Unknown".to_string());
    let message = child_text(root, "Message").unwrap_or_default();
    Some((code, sanitize_error_text(&message)))
}

fn sanitize_error_text(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .filter(|ch| !ch.is_control())
        .take(240)
        .collect();
    cleaned
}

fn s3_status_error(status: u16, body: &[u8]) -> LinkError {
    let parsed = parse_error_xml(body);
    let code = parsed
        .as_ref()
        .map(|(code, _)| code.as_str())
        .unwrap_or("");
    let message = parsed
        .as_ref()
        .map(|(_, message)| message.as_str())
        .unwrap_or("");
    let suffix = if code.is_empty() && message.is_empty() {
        String::new()
    } else if message.is_empty() {
        format!("（{code}）")
    } else {
        format!("（{code}：{message}）")
    };
    match status {
        401 | 403 => LinkError::new(
            ErrorKind::Auth,
            format!(
                "S3 认证或权限失败（HTTP {status}）{suffix}，请检查 s3_access_key/s3_secret_key 与桶权限"
            ),
        ),
        301 => LinkError::new(
            ErrorKind::Server,
            format!("S3 endpoint 重定向（HTTP 301）{suffix}，请检查 s3_region 与 url"),
        ),
        400 if matches!(
            code,
            "AuthorizationHeaderMalformed" | "InvalidRequest" | "RequestTimeTooSkewed"
        ) =>
        {
            LinkError::new(
                ErrorKind::Server,
                format!("S3 请求被拒绝（HTTP 400）{suffix}，请检查 s3_region、endpoint 与设备时间"),
            )
        }
        404 if code == "NoSuchBucket" => LinkError::new(
            ErrorKind::Server,
            format!("S3 桶不存在（HTTP 404）{suffix}，请检查 s3_bucket 与 url"),
        ),
        404 => LinkError::new(ErrorKind::Server, format!("S3 对象不存在（HTTP 404）{suffix}")),
        408 => LinkError::new(ErrorKind::Timeout, "S3 请求超时（HTTP 408）"),
        429 => LinkError::new(ErrorKind::Server, format!("S3 请求过多（HTTP 429）{suffix}")),
        300..=399 => LinkError::new(
            ErrorKind::Server,
            format!("S3 未预期的重定向（HTTP {status}）{suffix}，请检查 s3_region 与 url"),
        ),
        500..=599 => LinkError::new(
            ErrorKind::Server,
            format!("S3 服务器错误（HTTP {status}）{suffix}"),
        ),
        _ => LinkError::new(
            ErrorKind::Server,
            format!("S3 请求失败（HTTP {status}）{suffix}"),
        ),
    }
}

/// Percent-encode each `/`-separated segment of a raw key once.
fn encode_raw_key(raw_key: &str) -> String {
    raw_key
        .split('/')
        .map(encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_sigv4_get_object_vector() {
        // AWS SigV4 S3 GET Object example (Range header).
        let input = SignInput {
            method: "GET",
            canonical_uri: "/test.txt",
            query: &[],
            host: "examplebucket.s3.amazonaws.com",
            payload_hash: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            region: "us-east-1",
            access_key: "AKIAIOSFODNN7EXAMPLE",
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            session_token: "",
            extra_headers: &[("range".to_string(), "bytes=0-9".to_string())],
            amz_date: "20130524T000000Z",
            date_stamp: "20130524",
        };
        let auth = sign_v4(&input);
        assert_eq!(
            auth,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    #[test]
    fn utc_date_format_and_leap_year() {
        assert_eq!(
            utc_amz_date(0),
            ("19700101T000000Z".to_string(), "19700101".to_string())
        );
        assert_eq!(
            utc_amz_date(951_782_400),
            ("20000229T000000Z".to_string(), "20000229".to_string())
        );
        let (date, _) = utc_amz_date(1_369_353_600);
        assert_eq!(date, "20130524T000000Z");
    }

    #[test]
    fn path_style_validation_and_encoding() {
        assert!(parse_path_style("").is_some());
        assert_eq!(parse_path_style("ON"), Some(PathStyle::On));
        assert!(parse_path_style("maybe").is_none());
        assert_eq!(encode_raw_key("a/b c/中文+%.sav"), "a/b%20c/%E4%B8%AD%E6%96%87%2B%25.sav");
        assert!(validate_bucket("bad/bucket").is_err());
        assert!(validate_region("us east 1").is_err());
        assert!(validate_fields(
            "http://127.0.0.1:9000/prefix",
            "",
            "bucket",
            "us-east-1",
            "ak",
            "sk",
            "",
            "auto"
        )
        .is_err());
        let (endpoint, prefix) = validate_fields(
            "http://127.0.0.1:9000",
            "/linksave/sub/",
            "bucket",
            "us-east-1",
            "ak",
            "sk",
            "",
            "auto",
        )
        .unwrap();
        assert_eq!(endpoint.port, 9000);
        assert_eq!(prefix, "/linksave/sub");
    }

    #[test]
    fn session_token_is_signed_and_sent() {
        let input = SignInput {
            method: "GET",
            canonical_uri: "/bucket/key",
            query: &[],
            host: "example.invalid",
            payload_hash: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            region: "us-east-1",
            access_key: "AKID",
            secret_key: "SECRET",
            session_token: "TOKEN",
            extra_headers: &[],
            amz_date: "20260102T030405Z",
            date_stamp: "20260102",
        };
        let auth = sign_v4(&input);
        assert!(auth.contains("SignedHeaders=host;x-amz-content-sha256;x-amz-date;x-amz-security-token"), "{auth}");
        // Changing only the token must change the signature.
        let without_token = SignInput { session_token: "", ..input };
        let other = sign_v4(&without_token);
        assert_ne!(auth, other);
    }
}
