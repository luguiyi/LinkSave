//! `kind = "lan"` client adapter (`LanStorage`) and the LAN pairing transport.
//!
//! All traffic uses HTTPS with a custom rustls verifier that pins the host's
//! SPKI SHA-256 and still verifies the TLS handshake signature. Certificate
//! validity dates and SAN/hostname matching are intentionally ignored: the
//! trust anchor is the paired public key, which also keeps devices with a
//! wrong system clock working.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde_json::{json, Value};

use crate::config::{Config, StorageConfig, SyncConfig};
use crate::error::{ErrorKind, LinkError, Result};
use crate::lan::crypto;
use crate::output::Reporter;
use crate::storage::{Capabilities, DavEntry, MoveOutcome, Storage};
use crate::webdav::{encode_query_value, Endpoint};

const RETRY_BASE_MS: u64 = 250;
const RESPONSE_HEADER_LIMIT: usize = 64 * 1024;
const DEFAULT_GET_LIMIT: usize = 1024 * 1024 * 1024;

#[derive(Debug)]
struct PinnedVerifier {
    pin: [u8; 32],
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let spki = crypto::spki_der_from_cert(end_entity.as_ref()).map_err(|_| {
            rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding)
        })?;
        let hash = crypto::sha256(&spki);
        if !crypto::constant_time_eq(&hash, &self.pin) {
            return Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Pairing-only verifier: accepts any valid certificate chain leaf but still
/// verifies the handshake signature. Trust is established by SPAKE2 and the
/// SPKI hash is captured from this exact connection after pairing succeeds.
#[derive(Debug)]
struct PairingVerifier {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PairingVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[allow(deprecated)]
fn ring_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn pinned_client_config(pin: [u8; 32]) -> Result<Arc<rustls::ClientConfig>> {
    let provider = ring_provider();
    let verifier = Arc::new(PinnedVerifier {
        pin,
        provider: Arc::clone(&provider),
    });
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| LinkError::new(ErrorKind::Cert, format!("TLS 配置失败：{err}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn pairing_client_config() -> Result<Arc<rustls::ClientConfig>> {
    let provider = ring_provider();
    let verifier = Arc::new(PairingVerifier {
        provider: Arc::clone(&provider),
    });
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| LinkError::new(ErrorKind::Cert, format!("TLS 配置失败：{err}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

fn classify_client_error(err: std::io::Error) -> LinkError {
    if matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        return LinkError::new(ErrorKind::Timeout, "LAN 主机请求超时");
    }
    if let Some(tls) = err
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        return LinkError::new(ErrorKind::Cert, format!("LAN TLS 握手/证书校验失败：{tls}"))
            .without_hint();
    }
    if matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::NotConnected
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::NetworkUnreachable
            | std::io::ErrorKind::HostUnreachable
    ) {
        return LinkError::new(ErrorKind::Net, format!("LAN 主机连接失败：{err}"));
    }
    let text = err.to_string();
    let lower = text.to_ascii_lowercase();
    if lower.contains("certificate")
        || lower.contains("invalid peer")
        || lower.contains("alert")
        || lower.contains("handshake")
        || lower.contains("unknownissuer")
        || lower.contains("badencoding")
    {
        return LinkError::new(ErrorKind::Cert, format!("LAN TLS 握手失败：{text}")).without_hint();
    }
    if lower.contains("timed out") || lower.contains("timeout") {
        return LinkError::new(ErrorKind::Timeout, "LAN 主机请求超时");
    }
    LinkError::new(ErrorKind::Net, format!("LAN 主机连接失败：{text}"))
}

fn connect_tcp(host: &str, port: u16, timeout: Duration) -> Result<TcpStream> {
    let addrs: Vec<SocketAddr> = if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        (host, port)
            .to_socket_addrs()
            .map_err(|err| {
                LinkError::new(
                    ErrorKind::Net,
                    format!("无法解析 LAN 主机地址 {host}：{err}"),
                )
            })?
            .collect()
    };
    let mut last_error = None;
    let mut connected = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => {
                connected = Some(stream);
                break;
            }
            Err(err) => last_error = Some(err),
        }
    }
    let stream = connected.ok_or_else(|| {
        let detail = last_error
            .map(|err| err.to_string())
            .unwrap_or_else(|| "没有可用地址".to_string());
        LinkError::new(
            ErrorKind::Net,
            format!("无法连接 LAN 主机 {host}:{port}（{detail}）；请确认主机已启动、同一局域网且防火墙允许该端口"),
        )
    })?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(timeout)).ok();
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// Open one pinned TLS connection. When `capture_spki` is true, returns the
/// leaf certificate's SPKI DER after the handshake (pairing mode).
fn connect_tls(
    host: &str,
    port: u16,
    timeout: Duration,
    config: Arc<rustls::ClientConfig>,
    capture_spki: bool,
) -> Result<(Box<dyn ReadWrite>, Option<Vec<u8>>)> {
    let stream = connect_tcp(host, port, timeout)?;
    let server_name = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(host.to_string())
            .map_err(|_| LinkError::config(format!("LAN 主机名无效：{host}")))?,
    };
    let conn = rustls::ClientConnection::new(config, server_name).map_err(|err| {
        LinkError::new(ErrorKind::Cert, format!("TLS 初始化失败：{err}")).without_hint()
    })?;
    let mut tls = rustls::StreamOwned { conn, sock: stream };
    while tls.conn.is_handshaking() {
        if let Err(err) = tls.conn.complete_io(&mut tls.sock) {
            return Err(classify_client_error(err));
        }
    }
    let captured = if capture_spki {
        let certs = tls.conn.peer_certificates().ok_or_else(|| {
            LinkError::new(ErrorKind::Cert, "LAN 主机未提供 TLS 证书").without_hint()
        })?;
        let leaf = certs
            .first()
            .ok_or_else(|| LinkError::new(ErrorKind::Cert, "LAN 主机证书链为空").without_hint())?;
        Some(crypto::spki_der_from_cert(leaf.as_ref())?)
    } else {
        None
    };
    Ok((Box::new(tls), captured))
}

struct RawResponse {
    status: u16,
    body: Vec<u8>,
}

fn read_response_head_line(reader: &mut dyn BufRead, budget: &mut usize) -> Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        if *budget == 0 {
            return Err(LinkError::new(ErrorKind::Server, "LAN 主机响应头超过上限"));
        }
        let buf = reader.fill_buf().map_err(classify_client_error)?;
        if buf.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            return Err(LinkError::new(ErrorKind::Server, "LAN 主机响应头不完整"));
        }
        let byte = buf[0];
        reader.consume(1);
        *budget -= 1;
        if byte == b'\n' {
            break;
        }
        line.push(byte);
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    String::from_utf8(line)
        .map(Some)
        .map_err(|_| LinkError::new(ErrorKind::Server, "LAN 主机响应头不是 UTF-8"))
}

fn read_raw_response(reader: &mut dyn BufRead, max_body: usize) -> Result<RawResponse> {
    let mut budget = RESPONSE_HEADER_LIMIT;
    let Some(status_line) = read_response_head_line(reader, &mut budget)? else {
        return Err(LinkError::new(ErrorKind::Server, "LAN 主机返回空响应"));
    };
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(LinkError::new(ErrorKind::Server, "LAN 主机响应状态行无效"));
    }
    let status: u16 = parts
        .next()
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| LinkError::new(ErrorKind::Server, "LAN 主机响应缺少状态码"))?;
    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        let Some(line) = read_response_head_line(reader, &mut budget)? else {
            return Err(LinkError::new(ErrorKind::Server, "LAN 主机响应头不完整"));
        };
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let header = |name: &str| -> Option<&str> {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    if matches!(status, 204 | 304) {
        return Ok(RawResponse {
            status,
            body: Vec::new(),
        });
    }
    if header("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        return Err(LinkError::new(
            ErrorKind::Server,
            "LAN 主机返回了不支持的 chunked 响应",
        ));
    }
    let mut body = if let Some(length_text) = header("content-length") {
        let length: usize = length_text
            .parse()
            .map_err(|_| LinkError::new(ErrorKind::Server, "LAN 响应 Content-Length 无效"))?;
        if length > max_body {
            return Err(LinkError::new(
                ErrorKind::Server,
                format!("LAN 响应体超过上限（{max_body} 字节）"),
            ));
        }
        let mut body = vec![0u8; length];
        if length > 0 {
            reader
                .read_exact(&mut body)
                .map_err(classify_client_error)?;
        }
        body
    } else {
        let mut body = Vec::new();
        reader
            .take((max_body as u64).saturating_add(1))
            .read_to_end(&mut body)
            .map_err(classify_client_error)?;
        if body.len() > max_body {
            return Err(LinkError::new(
                ErrorKind::Server,
                format!("LAN 响应体超过上限（{max_body} 字节）"),
            ));
        }
        body
    };
    if body.len() > max_body {
        body.truncate(max_body);
        return Err(LinkError::new(
            ErrorKind::Server,
            format!("LAN 响应体超过上限（{max_body} 字节）"),
        ));
    }
    Ok(RawResponse { status, body })
}

fn raw_exchange(
    stream: &mut dyn ReadWrite,
    host_header: &str,
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    max_body: usize,
) -> Result<RawResponse> {
    let user_agent = crate::identity::user_agent();
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: {user_agent}\r\nConnection: close\r\n"
    );
    for (name, value) in headers {
        if value.contains('\r') || value.contains('\n') {
            return Err(LinkError::config(format!("LAN 请求头 {name} 非法")));
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(bytes) = body {
        head.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
    } else if matches!(method, "POST" | "PUT") {
        head.push_str("Content-Length: 0\r\n");
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .and_then(|_| match body {
            Some(bytes) => stream.write_all(bytes),
            None => Ok(()),
        })
        .and_then(|_| stream.flush())
        .map_err(classify_client_error)?;
    let mut reader = BufReader::new(stream);
    read_raw_response(&mut reader, max_body)
}

fn response_json(body: &[u8]) -> Option<Value> {
    serde_json::from_slice(body).ok()
}

fn server_error_detail(body: &[u8]) -> (Option<String>, String) {
    if let Some(value) = response_json(body) {
        let code = value
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_string);
        let detail = value
            .get("message")
            .or_else(|| value.get("detail"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        (code, detail)
    } else {
        (None, String::from_utf8_lossy(body).trim().to_string())
    }
}

fn map_status_error(status: u16, body: &[u8]) -> LinkError {
    let (code, detail) = server_error_detail(body);
    let code_text = code.as_deref().unwrap_or("");
    let message = if detail.is_empty() {
        format!("LAN 主机请求失败（HTTP {status} {code_text}）")
    } else {
        format!("LAN 主机请求失败（HTTP {status} {code_text}）：{detail}")
    };
    match status {
        401 | 403 => LinkError::new(
            ErrorKind::Auth,
            "LAN 设备认证失败（设备已被撤销或 token 无效），请重新执行 lan join",
        )
        .without_hint(),
        404 | 410 => LinkError::new(ErrorKind::Server, message),
        408 => LinkError::new(ErrorKind::Timeout, message),
        400 => LinkError::new(ErrorKind::Config, message),
        409 => match code_text {
            "busy" | "lease_required" => LinkError::new(ErrorKind::RemoteBusy, message),
            "stale_base" => LinkError::new(ErrorKind::ChangedSince, message),
            "hub_changed" => LinkError::new(ErrorKind::HubChanged, message),
            _ => LinkError::new(ErrorKind::Server, message),
        },
        413 => LinkError::new(ErrorKind::Server, message),
        500..=599 => LinkError::new(ErrorKind::Server, message),
        _ => LinkError::new(ErrorKind::Server, message),
    }
}

fn parse_entry(value: &Value) -> Result<DavEntry> {
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| LinkError::new(ErrorKind::Server, "LAN 返回的对象条目缺少 name"))?;
    Ok(DavEntry {
        name: name.to_string(),
        is_dir: value
            .get("is_dir")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        size: value.get("size").and_then(Value::as_u64).unwrap_or(0),
        modified: value
            .get("modified")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn parse_entries(body: &[u8]) -> Result<Vec<DavEntry>> {
    let value = response_json(body)
        .ok_or_else(|| LinkError::new(ErrorKind::Server, "LAN 返回的目录列表不是合法 JSON"))?;
    let entries = value
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| LinkError::new(ErrorKind::Server, "LAN 目录列表缺少 entries"))?;
    entries.iter().map(parse_entry).collect()
}

struct ClientLease {
    lease_id: String,
}

/// Storage adapter for one paired LAN host.
pub struct LanStorage {
    host: String,
    port: u16,
    authority: String,
    base: String,
    tls: Arc<rustls::ClientConfig>,
    timeout: Duration,
    retries: u32,
    token: String,
    hub_id: String,
    host_id: String,
    lease: Mutex<Option<ClientLease>>,
}

impl std::fmt::Debug for LanStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LanStorage")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("hub_id", &self.hub_id)
            .field("host_id", &self.host_id)
            .finish_non_exhaustive()
    }
}

struct LanParams<'a> {
    url: &'a str,
    remote_root: &'a str,
    username: &'a str,
    password: &'a str,
    app: &'a str,
    insecure: bool,
    ca_cert: &'a str,
    host_id: &'a str,
    hub_id: &'a str,
    pin: &'a str,
    retries: u32,
    timeout_secs: u64,
}

impl LanStorage {
    pub fn new(config: &Config, rep: &mut Reporter) -> Result<LanStorage> {
        if config.active_storage_kind() != "lan" {
            return Err(LinkError::config("当前同步方式不是 kind=lan"));
        }
        let webdav = config.webdav();
        let params = LanParams {
            url: &webdav.url,
            remote_root: &webdav.remote_root,
            username: &webdav.username,
            password: &webdav.password,
            app: &webdav.app,
            insecure: webdav.insecure,
            ca_cert: &webdav.ca_cert,
            host_id: &webdav.lan_host_id,
            hub_id: &webdav.lan_hub_id,
            pin: &webdav.lan_spki_sha256,
            retries: config.sync_cfg().retries,
            timeout_secs: config.sync_cfg().timeout_secs,
        };
        let _ = rep;
        Self::from_params(&params)
    }

    pub fn from_entry(
        entry: &StorageConfig,
        sync: &SyncConfig,
        rep: &mut Reporter,
    ) -> Result<LanStorage> {
        let params = LanParams {
            url: &entry.url,
            remote_root: &entry.remote_root,
            username: &entry.username,
            password: &entry.password,
            app: &entry.app,
            insecure: entry.insecure,
            ca_cert: &entry.ca_cert,
            host_id: &entry.lan_host_id,
            hub_id: &entry.lan_hub_id,
            pin: &entry.lan_spki_sha256,
            retries: sync.retries,
            timeout_secs: sync.timeout_secs,
        };
        let _ = rep;
        Self::from_params(&params)
    }

    fn from_params(params: &LanParams<'_>) -> Result<LanStorage> {
        let endpoint = Endpoint::parse(params.url)
            .map_err(|err| LinkError::config(format!("lan.url 无效：{}", err.message())))?;
        if !endpoint.tls {
            return Err(LinkError::config("lan.url 必须使用 https://"));
        }
        if params.insecure {
            return Err(LinkError::config("kind=lan 禁止 insecure=true"));
        }
        if !params.ca_cert.trim().is_empty() {
            return Err(LinkError::config("kind=lan 的 ca_cert 必须为空"));
        }
        if !params.remote_root.trim().is_empty() {
            return Err(LinkError::config("kind=lan 的 remote_root 必须为空"));
        }
        if endpoint.base_path != "/v1" {
            return Err(LinkError::config("lan.url 路径必须是 /v1"));
        }
        if !endpoint.authority().contains(':') {
            return Err(LinkError::config(
                "lan.url 必须显式包含端口（https://<ip>:<port>/v1）",
            ));
        }
        if endpoint.host.parse::<std::net::Ipv4Addr>().is_err() {
            return Err(LinkError::config("lan.url 主机必须是 IPv4 字面量"));
        }
        if params.app.trim().is_empty() {
            return Err(LinkError::config("kind=lan 缺少 app"));
        }
        if !params.username.starts_with("dev_") {
            return Err(LinkError::config("kind=lan 的 username 必须是 dev_..."));
        }
        if params.password.is_empty() {
            return Err(LinkError::config(
                "kind=lan 缺少设备 token（password 或 LINKSAVE_LAN_TOKEN）",
            ));
        }
        if params.host_id.is_empty() || params.hub_id.is_empty() {
            return Err(LinkError::config("kind=lan 缺少 lan_host_id/lan_hub_id"));
        }
        let pin = crypto::parse_pin_hex(params.pin)?;
        let tls = pinned_client_config(pin)?;
        if params.timeout_secs == 0 || params.timeout_secs > 600 {
            return Err(LinkError::config("sync.timeout_secs 必须在 1..=600 之间"));
        }
        Ok(LanStorage {
            host: endpoint.host.clone(),
            port: endpoint.port,
            authority: endpoint.authority().to_string(),
            base: endpoint.base_url(),
            tls,
            timeout: Duration::from_secs(params.timeout_secs),
            retries: params.retries,
            token: params.password.to_string(),
            hub_id: params.hub_id.to_string(),
            host_id: params.host_id.to_string(),
            lease: Mutex::new(None),
        })
    }

    fn object_path(&self, rel: &[&str]) -> String {
        rel.join("/")
    }

    fn object_target(&self, rel: &[&str], extra: &str) -> String {
        format!(
            "/v1/objects?path={}{}",
            encode_query_value(&self.object_path(rel)),
            extra
        )
    }

    fn lease_header(&self) -> Option<String> {
        self.lease
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|lease| lease.lease_id.clone()))
    }

    #[allow(clippy::too_many_arguments)]
    fn request(
        &self,
        method: &str,
        target: &str,
        extra_headers: &[(String, String)],
        body: Option<&[u8]>,
        max_body: usize,
        with_auth: bool,
        with_lease: bool,
        retryable: bool,
    ) -> Result<RawResponse> {
        let mut headers = extra_headers.to_vec();
        if with_auth {
            headers.push((
                "Authorization".to_string(),
                format!("Bearer {}", self.token),
            ));
            headers.push(("X-LinkSave-Hub-Id".to_string(), self.hub_id.clone()));
        }
        if with_lease {
            if let Some(lease) = self.lease_header() {
                headers.push(("X-LinkSave-Lease".to_string(), lease));
            }
        }
        let attempts = if retryable { self.retries } else { 0 };
        let mut last_error: Option<LinkError> = None;
        for attempt in 0..=attempts {
            if attempt > 0 {
                let delay = RETRY_BASE_MS * (1u64 << (attempt - 1).min(4));
                std::thread::sleep(Duration::from_millis(delay));
            }
            let result = (|| -> Result<RawResponse> {
                let (mut stream, _) = connect_tls(
                    &self.host,
                    self.port,
                    self.timeout,
                    Arc::clone(&self.tls),
                    false,
                )?;
                raw_exchange(
                    stream.as_mut(),
                    &self.authority,
                    method,
                    target,
                    &headers,
                    body,
                    max_body,
                )
            })();
            match result {
                Ok(response) => {
                    if response.status >= 500 && attempt < attempts {
                        last_error = Some(map_status_error(response.status, &response.body));
                        continue;
                    }
                    return Ok(response);
                }
                Err(err) => {
                    if err.kind().is_retryable() && attempt < attempts {
                        last_error = Some(err);
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| LinkError::new(ErrorKind::Net, "LAN 请求失败")))
    }

    fn expect_success(response: RawResponse) -> Result<RawResponse> {
        if (200..300).contains(&response.status) {
            Ok(response)
        } else {
            Err(map_status_error(response.status, &response.body))
        }
    }

    fn acquire_lease(&self) -> Result<()> {
        let mut slot = self
            .lease
            .lock()
            .map_err(|_| LinkError::fs("LAN 租约状态锁已损坏"))?;
        if slot.is_some() {
            return Ok(());
        }
        let response = self.request(
            "POST",
            "/v1/lan/lease",
            &[("Content-Type".to_string(), "application/json".to_string())],
            Some(b"{}"),
            64 * 1024,
            true,
            false,
            true,
        )?;
        let response = Self::expect_success(response)?;
        let value = response_json(&response.body)
            .ok_or_else(|| LinkError::new(ErrorKind::Server, "LAN 租约响应不是合法 JSON"))?;
        let lease_id = value
            .get("lease_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| LinkError::new(ErrorKind::Server, "LAN 租约响应缺少 lease_id"))?;
        *slot = Some(ClientLease {
            lease_id: lease_id.to_string(),
        });
        Ok(())
    }

    /// Re-request the write lease after a `busy`/`lease_required` conflict.
    /// This recovers when the host restarted (its in-memory lease vanished)
    /// while keeping a genuinely busy host reported as `remote-busy`.
    fn renew_lease(&self) -> Result<()> {
        if let Ok(mut slot) = self.lease.lock() {
            *slot = None;
        }
        self.acquire_lease()
    }

    #[allow(clippy::too_many_arguments)]
    fn write_request(
        &self,
        method: &str,
        target: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        max_body: usize,
        retryable: bool,
    ) -> Result<RawResponse> {
        let response = self.request(
            method, target, headers, body, max_body, true, true, retryable,
        )?;
        if response.status == 409 {
            let (code, _) = server_error_detail(&response.body);
            let lease_lost = matches!(code.as_deref(), Some("busy") | Some("lease_required"));
            if lease_lost && self.lease_header().is_some() && self.renew_lease().is_ok() {
                return self.request(
                    method, target, headers, body, max_body, true, true, retryable,
                );
            }
        }
        Ok(response)
    }

    fn release_lease_best_effort(&self) {
        let lease = self.lease.lock().ok().and_then(|mut slot| slot.take());
        let Some(lease) = lease else {
            return;
        };
        let target = format!("/v1/lan/lease/{}", lease.lease_id);
        let _ = self.request("DELETE", &target, &[], None, 64 * 1024, true, false, false);
    }
}

impl Drop for LanStorage {
    fn drop(&mut self) {
        self.release_lease_best_effort();
    }
}

impl Storage for LanStorage {
    fn capabilities(&self) -> Capabilities {
        Capabilities::LAN
    }

    fn get(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<Vec<u8>>> {
        self.get_limited(rep, rel, DEFAULT_GET_LIMIT)
    }

    fn get_limited(
        &self,
        _rep: &mut Reporter,
        rel: &[&str],
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>> {
        let target = self.object_target(rel, "");
        let response = self.request("GET", &target, &[], None, max_bytes, true, false, true)?;
        match response.status {
            200..=299 => {
                if response.body.len() > max_bytes {
                    return Err(LinkError::new(
                        ErrorKind::Server,
                        format!("LAN 响应体超过上限（{max_bytes} 字节）"),
                    ));
                }
                Ok(Some(response.body))
            }
            404 | 410 => Ok(None),
            status => Err(map_status_error(status, &response.body)),
        }
    }

    fn list(&self, _rep: &mut Reporter, rel: &[&str]) -> Result<Option<Vec<DavEntry>>> {
        let target = self.object_target(rel, "&list=1");
        let response = self.request(
            "GET",
            &target,
            &[],
            None,
            8 * 1024 * 1024,
            true,
            false,
            true,
        )?;
        match response.status {
            200..=299 => Ok(Some(parse_entries(&response.body)?)),
            404 | 410 => Ok(None),
            status => Err(map_status_error(status, &response.body)),
        }
    }

    fn stat(&self, _rep: &mut Reporter, rel: &[&str]) -> Result<Option<DavEntry>> {
        let target = self.object_target(rel, "&stat=1");
        let response = self.request("GET", &target, &[], None, 1024 * 1024, true, false, true)?;
        match response.status {
            200..=299 => {
                let value = response_json(&response.body).ok_or_else(|| {
                    LinkError::new(ErrorKind::Server, "LAN stat 响应不是合法 JSON")
                })?;
                Ok(Some(parse_entry(&value)?))
            }
            404 | 410 => Ok(None),
            status => Err(map_status_error(status, &response.body)),
        }
    }

    fn put(&self, _rep: &mut Reporter, rel: &[&str], bytes: &[u8]) -> Result<()> {
        let target = self.object_target(rel, "");
        let headers = [(
            "Content-Type".to_string(),
            "application/octet-stream".to_string(),
        )];
        let response =
            self.write_request("PUT", &target, &headers, Some(bytes), 1024 * 1024, true)?;
        Self::expect_success(response).map(|_| ())
    }

    fn delete(&self, _rep: &mut Reporter, rel: &[&str]) -> Result<bool> {
        let target = self.object_target(rel, "");
        let response = self.write_request("DELETE", &target, &[], None, 1024 * 1024, false)?;
        match response.status {
            200..=299 => Ok(true),
            404 | 410 => Ok(false),
            status => Err(map_status_error(status, &response.body)),
        }
    }

    fn mkcol(&self, _rep: &mut Reporter, rel: &[&str]) -> Result<()> {
        let target = format!(
            "/v1/objects/mkdir?path={}",
            encode_query_value(&self.object_path(rel))
        );
        let response = self.write_request("POST", &target, &[], None, 1024 * 1024, true)?;
        Self::expect_success(response).map(|_| ())
    }

    fn ensure_dir(&self, rep: &mut Reporter, rel: &[&str]) -> Result<()> {
        // The LAN host's mkdir creates missing parents and treats the hub root
        // (empty path) as idempotent success.
        self.mkcol(rep, rel)
    }

    fn move_to(&self, _rep: &mut Reporter, from: &[&str], to: &[&str]) -> Result<MoveOutcome> {
        let body = json!({
            "from": self.object_path(from),
            "to": self.object_path(to),
            "overwrite": true,
        })
        .to_string();
        let headers = [("Content-Type".to_string(), "application/json".to_string())];
        let response = self.write_request(
            "POST",
            "/v1/objects/move",
            &headers,
            Some(body.as_bytes()),
            1024 * 1024,
            false,
        )?;
        match response.status {
            200..=299 => Ok(MoveOutcome::Moved),
            405 | 501 => Ok(MoveOutcome::Unsupported),
            409 => {
                let (code, detail) = server_error_detail(&response.body);
                match code.as_deref() {
                    Some("stale_base") => Err(LinkError::new(
                        ErrorKind::ChangedSince,
                        format!(
                            "LAN 单元已被其它设备更新，请重新读取状态后再试{}",
                            if detail.is_empty() {
                                String::new()
                            } else {
                                format!("：{detail}")
                            }
                        ),
                    )),
                    Some("busy") | Some("lease_required") => {
                        Err(LinkError::new(ErrorKind::RemoteBusy, detail))
                    }
                    Some("move_unsupported") => Ok(MoveOutcome::Unsupported),
                    _ => Err(map_status_error(response.status, &response.body)),
                }
            }
            404 | 410 => Err(LinkError::new(
                ErrorKind::Server,
                "LAN MOVE 源对象不存在（HTTP 404）",
            )),
            status => Err(map_status_error(status, &response.body)),
        }
    }

    fn location(&self, rel: &[&str]) -> String {
        format!(
            "{}{}",
            self.base,
            self.object_target(rel, "").trim_start_matches("/v1")
        )
    }

    fn probe(&self, _rep: &mut Reporter) -> Result<u16> {
        let response = self.request(
            "GET",
            "/v1/health",
            &[],
            None,
            64 * 1024,
            false,
            false,
            true,
        )?;
        if !(200..300).contains(&response.status) {
            return Err(map_status_error(response.status, &response.body));
        }
        let value = response_json(&response.body)
            .ok_or_else(|| LinkError::new(ErrorKind::Server, "LAN health 响应不是合法 JSON"))?;
        if value.get("service").and_then(Value::as_str) != Some(crate::lan::LAN_SERVICE) {
            return Err(LinkError::new(
                ErrorKind::Server,
                "目标不是 LinkSave LAN host",
            ));
        }
        let hub_id = value.get("hub_id").and_then(Value::as_str).unwrap_or("");
        if hub_id != self.hub_id {
            return Err(LinkError::new(
                ErrorKind::HubChanged,
                format!("LAN hub 已变化（期望 {}，实际 {hub_id}）", self.hub_id),
            ));
        }
        let host_id = value.get("host_id").and_then(Value::as_str).unwrap_or("");
        if host_id != self.host_id {
            return Err(LinkError::new(
                ErrorKind::Cert,
                format!(
                    "LAN 主机身份已变化（期望 {}，实际 {host_id}）",
                    self.host_id
                ),
            )
            .without_hint());
        }
        Ok(response.status)
    }

    fn begin_write_session(&self, _rep: &mut Reporter) -> Result<()> {
        self.acquire_lease()
    }

    fn end_write_session(&self) {
        self.release_lease_best_effort();
    }
}

/// Pairing transport: accepts any valid leaf certificate during pairing (SPKI
/// is captured only for pinning after PAKE success) and calls `/v1/lan/pair`.
pub struct PairingTransport {
    host: String,
    port: u16,
    authority: String,
    timeout: Duration,
    tls: Arc<rustls::ClientConfig>,
    captured_spki: Option<Vec<u8>>,
}

impl PairingTransport {
    pub fn new(host: &str, port: u16, timeout_secs: u64) -> Result<PairingTransport> {
        if host.parse::<std::net::Ipv4Addr>().is_err() {
            return Err(LinkError::config("LAN 主机地址必须是 IPv4 字面量"));
        }
        if port == 0 {
            return Err(LinkError::config("LAN 主机端口无效"));
        }
        if timeout_secs == 0 || timeout_secs > 600 {
            return Err(LinkError::config("LAN 配对超时必须在 1..=600 秒之间"));
        }
        Ok(PairingTransport {
            host: host.to_string(),
            port,
            authority: format!("{host}:{port}"),
            timeout: Duration::from_secs(timeout_secs),
            tls: pairing_client_config()?,
            captured_spki: None,
        })
    }

    pub fn post_json(&mut self, body: &Value) -> Result<Value> {
        let bytes = serde_json::to_vec(body)
            .map_err(|err| LinkError::config(format!("配对请求序列化失败：{err}")))?;
        let (mut stream, spki) = connect_tls(
            &self.host,
            self.port,
            self.timeout,
            Arc::clone(&self.tls),
            true,
        )?;
        let spki = spki.ok_or_else(|| {
            LinkError::new(ErrorKind::Cert, "配对连接没有取得主机 SPKI").without_hint()
        })?;
        if let Some(previous) = &self.captured_spki {
            if previous != &spki {
                return Err(LinkError::new(
                    ErrorKind::Cert,
                    "配对两轮连接的 TLS 公钥不一致，可能受到中间人攻击",
                )
                .without_hint());
            }
        } else {
            self.captured_spki = Some(spki);
        }
        let headers = [("Content-Type".to_string(), "application/json".to_string())];
        let response = raw_exchange(
            stream.as_mut(),
            &self.authority,
            "POST",
            "/v1/lan/pair",
            &headers,
            Some(&bytes),
            64 * 1024,
        )?;
        if !(200..300).contains(&response.status) {
            let err = map_status_error(response.status, &response.body);
            // Pairing failures are auth/config errors with a pairing-oriented
            // message; keep the category, improve the wording for 401.
            if err.kind() == ErrorKind::Auth {
                let (_, detail) = server_error_detail(&response.body);
                let message = if detail.is_empty() {
                    "配对失败：配对码错误、窗口已关闭或配对请求被拒绝".to_string()
                } else {
                    format!("配对失败：{detail}")
                };
                return Err(LinkError::new(ErrorKind::Auth, message).without_hint());
            }
            return Err(err);
        }
        serde_json::from_slice(&response.body).map_err(|err| {
            LinkError::new(
                ErrorKind::Server,
                format!("LAN 配对响应不是合法 JSON：{err}"),
            )
        })
    }

    /// SPKI pin computed from the actual TLS connections used for pairing.
    pub fn captured_pin_hex(&self) -> Option<String> {
        self.captured_spki
            .as_ref()
            .map(|spki| crypto::sha256_hex(spki))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_mapping_distinguishes_lan_errors() {
        assert_eq!(map_status_error(401, b"{}").kind(), ErrorKind::Auth);
        assert_eq!(
            map_status_error(409, br#"{"error":"busy"}"#).kind(),
            ErrorKind::RemoteBusy
        );
        assert_eq!(
            map_status_error(409, br#"{"error":"lease_required"}"#).kind(),
            ErrorKind::RemoteBusy
        );
        assert_eq!(
            map_status_error(409, br#"{"error":"hub_changed"}"#).kind(),
            ErrorKind::HubChanged
        );
        assert_eq!(
            map_status_error(409, br#"{"error":"stale_base"}"#).kind(),
            ErrorKind::ChangedSince
        );
        assert_eq!(
            map_status_error(409, br#"{"error":"use_atomic_move"}"#).kind(),
            ErrorKind::Server
        );
        assert_eq!(map_status_error(400, b"{}").kind(), ErrorKind::Config);
        assert_eq!(map_status_error(503, b"{}").kind(), ErrorKind::Server);
    }
}
