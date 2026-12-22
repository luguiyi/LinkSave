//! Minimal blocking HTTPS/1.1 server for `linksave lan host`.
//!
//! Only the LAN object API subset, pairing and single-writer lease live here.
//! Each connection is one request (`Connection: close`), handled by a bounded
//! pool of four worker threads; TLS is provided by rustls with the host's
//! persistent key.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustls::StreamOwned;
use serde_json::{json, Value};

use crate::lan::hub::Hub;
use crate::lan::identity::is_private_source;
use crate::lan::pairing::PairingWindow;
use crate::lan::paths;
use crate::lan::registry::{DeviceRecord, Registry};
use crate::lan::{ApiError, LAN_API, LAN_SERVICE, LEASE_TTL_SECS};
use crate::output::LogLevel;
use crate::util;

const HEADER_LIMIT: usize = 16 * 1024;
const WORKERS: usize = 4;
const MAX_CONNECTIONS: usize = 16;

#[derive(Clone)]
pub struct HostLog {
    path: Option<PathBuf>,
    level: LogLevel,
}

impl HostLog {
    pub fn new(path: Option<PathBuf>, level: LogLevel) -> HostLog {
        HostLog { path, level }
    }

    fn rank(level: &str) -> u8 {
        match level {
            "error" => 1,
            "warn" => 2,
            "info" => 3,
            "debug" => 4,
            _ => 3,
        }
    }

    pub fn log(&self, level: &str, message: &str) {
        let configured = match self.level {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
        };
        if Self::rank(level) > Self::rank(configured) {
            return;
        }
        let Some(path) = &self.path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let clean = message.replace(['\r', '\n'], " ");
            let _ = writeln!(file, "{} [{level}] {clean}", util::now_iso8601());
        }
    }

    pub fn info(&self, message: &str) {
        self.log("info", message);
    }
    pub fn warn(&self, message: &str) {
        self.log("warn", message);
    }
    pub fn debug(&self, message: &str) {
        self.log("debug", message);
    }
}

pub struct ServerSetup {
    pub host_id: String,
    pub spki_sha256: String,
    pub hub_id: String,
    pub host_name: String,
    pub app: String,
    pub tls: Arc<rustls::ServerConfig>,
    pub hub: Arc<Hub>,
    pub registry: Arc<Registry>,
    pub pairing: Arc<PairingWindow>,
    pub max_body: usize,
    pub timeout: Duration,
    pub allow_public_source: bool,
    pub idle_exit_secs: u64,
    pub log: HostLog,
}

struct Lease {
    lease_id: String,
    device_id: String,
    expires_at: Instant,
    in_flight: usize,
}

struct LeaseState {
    inner: Mutex<Option<Lease>>,
    log: HostLog,
}

impl LeaseState {
    fn new(log: HostLog) -> LeaseState {
        LeaseState {
            inner: Mutex::new(None),
            log,
        }
    }

    fn acquire(&self, device_id: &str) -> Result<String, ApiError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| ApiError::new(500, "io", "租约状态锁已损坏"))?;
        let now = Instant::now();
        if let Some(lease) = inner.as_mut() {
            let active = lease.expires_at > now || lease.in_flight > 0;
            if active {
                if lease.device_id == device_id && lease.expires_at > now {
                    return Ok(lease.lease_id.clone());
                }
                return Err(ApiError::conflict(
                    "busy",
                    "host is busy with another sync device; retry later",
                ));
            }
        }
        let lease_id = crate::lan::crypto::hex_encode(
            &crate::lan::crypto::random_bytes(16)
                .map_err(|err| ApiError::new(500, "io", err.message()))?,
        );
        *inner = Some(Lease {
            lease_id: lease_id.clone(),
            device_id: device_id.to_string(),
            expires_at: now + Duration::from_secs(LEASE_TTL_SECS),
            in_flight: 0,
        });
        self.log
            .log("info", &format!("lease acquired device={device_id}"));
        Ok(lease_id)
    }

    fn release(&self, device_id: &str, lease_id: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            let release = inner.as_ref().is_some_and(|lease| {
                lease.lease_id == lease_id && lease.device_id == device_id && lease.in_flight == 0
            });
            if release {
                *inner = None;
                self.log
                    .log("info", &format!("lease released device={device_id}"));
            }
        }
    }

    fn begin_write(
        self: &Arc<Self>,
        device_id: &str,
        lease_header: Option<&str>,
    ) -> Result<LeaseUse, ApiError> {
        let Some(lease_id) = lease_header
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return Err(ApiError::conflict(
                "lease_required",
                "write requests require X-LinkSave-Lease",
            ));
        };
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| ApiError::new(500, "io", "租约状态锁已损坏"))?;
        let now = Instant::now();
        let Some(lease) = inner.as_mut() else {
            return Err(ApiError::conflict(
                "busy",
                "write lease is missing or expired",
            ));
        };
        if lease.lease_id != lease_id
            || lease.device_id != device_id
            || (lease.expires_at <= now && lease.in_flight == 0)
        {
            return Err(ApiError::conflict(
                "busy",
                "write lease is invalid or expired",
            ));
        }
        lease.in_flight = lease.in_flight.saturating_add(1);
        lease.expires_at = now + Duration::from_secs(LEASE_TTL_SECS);
        Ok(LeaseUse {
            state: Arc::clone(self),
            lease_id: lease_id.to_string(),
        })
    }
}

struct LeaseUse {
    state: Arc<LeaseState>,
    lease_id: String,
}

impl Drop for LeaseUse {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.state.inner.lock() {
            if let Some(lease) = inner.as_mut() {
                if lease.lease_id == self.lease_id {
                    lease.in_flight = lease.in_flight.saturating_sub(1);
                    lease.expires_at = Instant::now() + Duration::from_secs(LEASE_TTL_SECS);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum HostEvent {
    Paired {
        device_id: String,
        name: String,
        paired_at: String,
    },
}

struct ServerState {
    setup: ServerSetup,
    lease: Arc<LeaseState>,
    events: Sender<HostEvent>,
    last_activity: Mutex<Instant>,
    stop: Arc<AtomicBool>,
    stop_reason: Arc<Mutex<StopReason>>,
}

impl ServerState {
    fn touch(&self) {
        if let Ok(mut last) = self.last_activity.lock() {
            *last = Instant::now();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    Signal,
    Idle,
}

#[derive(Debug)]
pub struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

impl HttpResponse {
    fn json(status: u16, value: Value) -> HttpResponse {
        HttpResponse {
            status,
            content_type: "application/json",
            body: serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec()),
        }
    }
    fn empty(status: u16) -> HttpResponse {
        HttpResponse {
            status,
            content_type: "application/json",
            body: Vec::new(),
        }
    }
    fn bytes(status: u16, body: Vec<u8>) -> HttpResponse {
        HttpResponse {
            status,
            content_type: "application/octet-stream",
            body,
        }
    }
    fn error(err: ApiError) -> HttpResponse {
        HttpResponse::json(
            err.status,
            json!({"ok": false, "error": err.code, "message": err.message}),
        )
    }
}

pub struct RunningHost {
    pub addr: SocketAddr,
    pub events: Receiver<HostEvent>,
    stop: Arc<AtomicBool>,
    reason: Arc<Mutex<StopReason>>,
    join: Option<JoinHandle<()>>,
    log: HostLog,
}

impl RunningHost {
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    pub fn reason_flag(&self) -> Arc<Mutex<StopReason>> {
        Arc::clone(&self.reason)
    }

    pub fn stop(&self, reason: StopReason) {
        if reason == StopReason::Idle {
            // Only overwrite Signal if the loop has not already recorded one.
            if let Ok(mut slot) = self.reason.lock() {
                if *slot != StopReason::Signal {
                    *slot = reason;
                }
            }
        } else if let Ok(mut slot) = self.reason.lock() {
            *slot = reason;
        }
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn is_finished(&self) -> bool {
        self.join.as_ref().is_none_or(|handle| handle.is_finished())
    }

    pub fn recv_event_timeout(&self, timeout: Duration) -> Option<HostEvent> {
        match self.events.recv_timeout(timeout) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => None,
        }
    }

    /// Wait for the accept loop to exit and return its recorded stop reason.
    pub fn finish(mut self) -> StopReason {
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
        let reason = self
            .reason
            .lock()
            .map(|slot| *slot)
            .unwrap_or(StopReason::Signal);
        self.log.info(&format!("host stopped reason={reason:?}"));
        reason
    }
}

impl Drop for RunningHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub fn bind_listener(addr: SocketAddr) -> Result<TcpListener, ApiError> {
    TcpListener::bind(addr).map_err(|err| {
        let hint = if err.kind() == std::io::ErrorKind::AddrInUse {
            "（端口已被占用，请换一个端口或停止占用该端口的程序）"
        } else if err.kind() == std::io::ErrorKind::PermissionDenied {
            "（没有监听该端口的权限；可尝试 1024 以上端口）"
        } else {
            ""
        };
        ApiError::new(503, "unavailable", format!("无法监听 {addr}：{err}{hint}"))
    })
}

/// Start the accept loop and worker pool. The listener should be freshly
/// bound; this function switches it to non-blocking polling.
pub fn start_server(setup: ServerSetup, listener: TcpListener) -> Result<RunningHost, ApiError> {
    let addr = listener
        .local_addr()
        .map_err(|err| ApiError::new(500, "io", format!("无法读取监听地址：{err}")))?;
    let _ = listener.set_nonblocking(true);
    let (event_tx, event_rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let reason = Arc::new(Mutex::new(StopReason::Signal));
    let lease = Arc::new(LeaseState::new(setup.log.clone()));
    let log = setup.log.clone();
    let state = Arc::new(ServerState {
        setup,
        lease,
        events: event_tx,
        last_activity: Mutex::new(Instant::now()),
        stop: Arc::clone(&stop),
        stop_reason: Arc::clone(&reason),
    });

    let (job_tx, job_rx) = mpsc::sync_channel::<(TcpStream, SocketAddr)>(MAX_CONNECTIONS);
    let job_rx = Arc::new(Mutex::new(job_rx));
    let active_connections = Arc::new(AtomicUsize::new(0));
    for index in 0..WORKERS {
        let rx = Arc::clone(&job_rx);
        let worker_state = Arc::clone(&state);
        let active = Arc::clone(&active_connections);
        thread::Builder::new()
            .name(format!("linksave-lan-worker-{index}"))
            .spawn(move || loop {
                let job = {
                    let Ok(rx) = rx.lock() else { break };
                    rx.recv()
                };
                let Ok((stream, peer)) = job else {
                    break;
                };
                handle_connection(&worker_state, stream, peer);
                active.fetch_sub(1, Ordering::SeqCst);
            })
            .map_err(|err| ApiError::new(500, "io", format!("无法启动 LAN worker：{err}")))?;
    }

    let state_for_loop = Arc::clone(&state);
    let join = thread::Builder::new()
        .name("linksave-lan-accept".to_string())
        .spawn(move || accept_loop(listener, state_for_loop, job_tx, active_connections))
        .map_err(|err| ApiError::new(500, "io", format!("无法启动 LAN host 循环：{err}")))?;

    Ok(RunningHost {
        addr,
        events: event_rx,
        stop,
        reason,
        join: Some(join),
        log,
    })
}

fn accept_loop(
    listener: TcpListener,
    state: Arc<ServerState>,
    job_tx: SyncSender<(TcpStream, SocketAddr)>,
    active_connections: Arc<AtomicUsize>,
) {
    let idle_secs = state.setup.idle_exit_secs;
    let allow_public = state.setup.allow_public_source;
    loop {
        if state.stop.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                state.touch();
                if !allow_public && !is_private_source(peer.ip()) {
                    state
                        .setup
                        .log
                        .warn(&format!("rejected non-private source {}", peer.ip()));
                    drop(stream);
                    continue;
                }
                let current = active_connections.fetch_add(1, Ordering::SeqCst);
                if current >= MAX_CONNECTIONS {
                    active_connections.fetch_sub(1, Ordering::SeqCst);
                    state
                        .setup
                        .log
                        .warn("connection limit reached; dropping new connection");
                    drop(stream);
                    continue;
                }
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(state.setup.timeout));
                let _ = stream.set_write_timeout(Some(state.setup.timeout));
                if job_tx.try_send((stream, peer)).is_err() {
                    active_connections.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                state.setup.log.warn(&format!("accept failed: {err}"));
                thread::sleep(Duration::from_millis(50));
            }
        }
        if idle_secs > 0 {
            let idle_for = state
                .last_activity
                .lock()
                .map(|last| last.elapsed())
                .unwrap_or_default();
            if idle_for.as_secs() >= idle_secs && active_connections.load(Ordering::SeqCst) == 0 {
                if let Ok(mut slot) = state.stop_reason.lock() {
                    *slot = StopReason::Idle;
                }
                state.stop.store(true, Ordering::SeqCst);
                state
                    .setup
                    .log
                    .info(&format!("idle-exit after {idle_secs}s without activity"));
                break;
            }
        }
    }
    // Dropping job_tx lets idle workers exit once they finish any request.
}

fn handle_connection(state: &Arc<ServerState>, stream: TcpStream, peer: SocketAddr) {
    let conn = match rustls::ServerConnection::new(Arc::clone(&state.setup.tls)) {
        Ok(conn) => conn,
        Err(err) => {
            state
                .setup
                .log
                .warn(&format!("TLS server init failed from {}: {err}", peer.ip()));
            return;
        }
    };
    let mut tls = StreamOwned { conn, sock: stream };
    // Drive the handshake explicitly so a failed TLS connection never reaches
    // HTTP parsing. classify errors in the log without secrets.
    while tls.conn.is_handshaking() {
        if let Err(err) = tls.conn.complete_io(&mut tls.sock) {
            state
                .setup
                .log
                .debug(&format!("TLS handshake failed from {}: {err}", peer.ip()));
            return;
        }
    }
    let (request_result, response, audit_device_id) = {
        let mut reader = BufReader::new(&mut tls);
        let parsed = parse_request(&mut reader, state.setup.max_body);
        match parsed {
            Ok(request) => {
                let (response, device_id) = route_request(state, &request, peer);
                (Ok(()), response, device_id)
            }
            Err(err) => (Err(()), HttpResponse::error(err), None),
        }
    };
    let _ = request_result;
    // Log method/path/status only (never query strings? path is safe; query is
    // not logged to avoid leaking object names if not needed).
    if let Ok(response) = write_response(&mut tls, &response) {
        let _ = response;
    }
    let _ = tls.conn.send_close_notify();
    let _ = tls.flush();
    let _ = audit_device_id;
}

fn route_request(
    state: &Arc<ServerState>,
    request: &Request,
    peer: SocketAddr,
) -> (HttpResponse, Option<String>) {
    let response = route_inner(state, request, peer);
    match &response {
        Ok((http, device)) => {
            let device_label = device.as_deref().unwrap_or("-");
            if device.is_some() {
                state.setup.log.debug(&format!(
                    "{} {} device={} status={}",
                    request.method, request.path, device_label, http.status
                ));
            }
            (clone_response(http), device.clone())
        }
        Err(err) => {
            state.setup.log.log(
                "warn",
                &format!(
                    "{} {} from {} failed: status={} code={}",
                    request.method,
                    request.path,
                    peer.ip(),
                    err.status,
                    err.code
                ),
            );
            (HttpResponse::error(err.clone()), None)
        }
    }
}

// Small copy helper for owned responses returned by route_inner.
fn clone_response(response: &HttpResponse) -> HttpResponse {
    HttpResponse {
        status: response.status,
        content_type: response.content_type,
        body: response.body.clone(),
    }
}

type RouteResult = Result<(HttpResponse, Option<String>), ApiError>;

fn route_inner(state: &Arc<ServerState>, request: &Request, peer: SocketAddr) -> RouteResult {
    match request.path.as_str() {
        "/v1/health" => {
            if request.method != "GET" {
                return Err(method_not_allowed("GET"));
            }
            let setup = &state.setup;
            return Ok((
                HttpResponse::json(
                    200,
                    json!({
                        "ok": true,
                        "service": LAN_SERVICE,
                        "api": 1,
                        "lan_api": LAN_API,
                        "hub_id": setup.hub_id,
                        "host_id": setup.host_id,
                        "spki_sha256": setup.spki_sha256,
                    }),
                ),
                None,
            ));
        }
        "/v1/lan/pair" => {
            if request.method != "POST" {
                return Err(method_not_allowed("POST"));
            }
            let body: Value = serde_json::from_slice(&request.body)
                .map_err(|_| ApiError::bad_request("pair 请求体不是合法 JSON"))?;
            let setup = &state.setup;
            match body.get("op").and_then(Value::as_str) {
                Some("hello") => {
                    let active = setup
                        .registry
                        .active_count()
                        .map_err(|err| ApiError::new(500, "io", err.message()))?;
                    let challenge = setup.pairing.handle_hello(
                        &body,
                        peer.ip(),
                        &setup.host_id,
                        &setup.hub_id,
                        &setup.host_name,
                        &setup.app,
                        active,
                    )?;
                    return Ok((HttpResponse::json(200, challenge), None));
                }
                Some("confirm") => {
                    let (paired, record) = setup.pairing.handle_confirm(
                        &body,
                        &setup.registry,
                        &setup.host_id,
                        &setup.hub_id,
                        &setup.host_name,
                        &setup.app,
                    )?;
                    setup.log.info(&format!(
                        "pairing succeeded device={} name={}",
                        record.device_id, record.name
                    ));
                    let _ = state.events.send(HostEvent::Paired {
                        device_id: record.device_id.clone(),
                        name: record.name.clone(),
                        paired_at: record.created_at.clone(),
                    });
                    return Ok((HttpResponse::json(200, paired), Some(record.device_id)));
                }
                _ => {
                    return Err(ApiError::bad_request("pair 需要 op=hello 或 op=confirm"));
                }
            }
        }
        _ => {}
    }

    // All other endpoints require bearer auth, then hub-id verification.
    let auth = request
        .headers
        .get("authorization")
        .ok_or_else(|| ApiError::unauthorized("missing bearer token"))?;
    let mut parts = auth.trim().splitn(2, ' ');
    let scheme = parts.next().unwrap_or("");
    let token = parts.next().unwrap_or("").trim();
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return Err(ApiError::unauthorized("missing bearer token"));
    }
    let device: DeviceRecord = state
        .setup
        .registry
        .authenticate(token)
        .map_err(|err| ApiError::new(500, "io", err.message()))?
        .ok_or_else(|| ApiError::unauthorized("invalid or revoked device token"))?;
    let hub_header = request.headers.get("x-linksave-hub-id").map(String::as_str);
    if hub_header != Some(state.setup.hub_id.as_str()) {
        return Err(ApiError::conflict(
            "hub_changed",
            "the host hub id does not match the configured hub",
        ));
    }
    state.touch();
    let device_id = device.device_id.clone();
    let setup = &state.setup;

    if request.path == "/v1/lan/lease" {
        if request.method != "POST" {
            return Err(method_not_allowed("POST"));
        }
        let lease = state.lease.acquire(&device_id).map_err(|err| {
            if err.code == "busy" {
                setup.log.info(&format!(
                    "lease busy device={device_id} current owner differs"
                ));
            }
            err
        })?;
        return Ok((
            HttpResponse::json(200, json!({"lease_id": lease, "ttl_secs": LEASE_TTL_SECS})),
            Some(device_id),
        ));
    }
    if let Some(lease_id) = request.path.strip_prefix("/v1/lan/lease/") {
        if request.method != "DELETE" {
            return Err(method_not_allowed("DELETE"));
        }
        if lease_id.is_empty()
            || lease_id.len() > 128
            || !lease_id.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(ApiError::not_found("lease not found"));
        }
        state.lease.release(&device_id, lease_id);
        return Ok((HttpResponse::empty(204), Some(device_id)));
    }

    if request.path == "/v1/objects" {
        match request.method.as_str() {
            "GET" => {
                let list = query_flag(request, "list");
                let stat = query_flag(request, "stat");
                if list && stat {
                    return Err(ApiError::bad_request("list 与 stat 不能同时使用"));
                }
                let raw_path = query_param(request, "path")?;
                let segments = paths::parse_object_path(&raw_path, list || stat)
                    .map_err(|reason| ApiError::bad_request(format!("path 无效：{reason}")))?;
                if list {
                    let entries = setup
                        .hub
                        .list(&segments)
                        .map_err(|err| ApiError::new(err.status, err.code, err.message))?;
                    return Ok((
                        HttpResponse::json(200, json!({"entries": entries})),
                        Some(device_id),
                    ));
                }
                if stat {
                    let entry = setup
                        .hub
                        .stat(&segments)
                        .map_err(|err| ApiError::new(err.status, err.code, err.message))?;
                    return Ok((HttpResponse::json(200, json!(entry)), Some(device_id)));
                }
                let bytes = setup
                    .hub
                    .get_raw(&segments)
                    .map_err(|err| ApiError::new(err.status, err.code, err.message))?;
                return Ok((HttpResponse::bytes(200, bytes), Some(device_id)));
            }
            "PUT" => {
                let lease_header = request.headers.get("x-linksave-lease").map(String::as_str);
                let _use = state.lease.begin_write(&device_id, lease_header)?;
                let raw_path = query_param(request, "path")?;
                let segments = paths::parse_object_path(&raw_path, false)
                    .map_err(|reason| ApiError::bad_request(format!("path 无效：{reason}")))?;
                let created = setup
                    .hub
                    .put(&segments, &request.body)
                    .map_err(|err| ApiError::new(err.status, err.code, err.message))?;
                return Ok((
                    HttpResponse::empty(if created { 201 } else { 204 }),
                    Some(device_id),
                ));
            }
            "DELETE" => {
                let lease_header = request.headers.get("x-linksave-lease").map(String::as_str);
                let _use = state.lease.begin_write(&device_id, lease_header)?;
                let raw_path = query_param(request, "path")?;
                let segments = paths::parse_object_path(&raw_path, false)
                    .map_err(|reason| ApiError::bad_request(format!("path 无效：{reason}")))?;
                let deleted = setup
                    .hub
                    .delete(&segments)
                    .map_err(|err| ApiError::new(err.status, err.code, err.message))?;
                if !deleted {
                    return Err(ApiError::not_found("object not found"));
                }
                return Ok((HttpResponse::empty(204), Some(device_id)));
            }
            _ => return Err(method_not_allowed("GET, PUT, DELETE")),
        }
    }
    if request.path == "/v1/objects/mkdir" {
        if request.method != "POST" {
            return Err(method_not_allowed("POST"));
        }
        let lease_header = request.headers.get("x-linksave-lease").map(String::as_str);
        let _use = state.lease.begin_write(&device_id, lease_header)?;
        let raw_path = query_param(request, "path")?;
        let segments = paths::parse_object_path(&raw_path, true)
            .map_err(|reason| ApiError::bad_request(format!("path 无效：{reason}")))?;
        let created = setup
            .hub
            .mkdir(&segments)
            .map_err(|err| ApiError::new(err.status, err.code, err.message))?;
        return Ok((
            HttpResponse::empty(if created { 201 } else { 204 }),
            Some(device_id),
        ));
    }
    if request.path == "/v1/objects/move" {
        if request.method != "POST" {
            return Err(method_not_allowed("POST"));
        }
        let lease_header = request.headers.get("x-linksave-lease").map(String::as_str);
        let _use = state.lease.begin_write(&device_id, lease_header)?;
        let body: Value = serde_json::from_slice(&request.body)
            .map_err(|_| ApiError::bad_request("move 请求体不是合法 JSON"))?;
        let from_raw = body
            .get("from")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::bad_request("move 缺少 from"))?;
        let to_raw = body
            .get("to")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::bad_request("move 缺少 to"))?;
        let from = paths::parse_object_path(from_raw, false)
            .map_err(|reason| ApiError::bad_request(format!("from 无效：{reason}")))?;
        let to = paths::parse_object_path(to_raw, false)
            .map_err(|reason| ApiError::bad_request(format!("to 无效：{reason}")))?;
        let overwrite = body
            .get("overwrite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        setup
            .hub
            .move_object(&from, &to, overwrite)
            .map_err(|err| ApiError::new(err.status, err.code, err.message))?;
        return Ok((HttpResponse::empty(200), Some(device_id)));
    }
    Err(ApiError::not_found("endpoint not found"))
}

fn method_not_allowed(allow: &'static str) -> ApiError {
    ApiError::new(
        405,
        "method_not_allowed",
        format!("method not allowed (allow: {allow})"),
    )
}

fn query_param(request: &Request, name: &str) -> Result<String, ApiError> {
    request
        .query
        .get(name)
        .cloned()
        .ok_or_else(|| ApiError::bad_request(format!("缺少查询参数 {name}")))
}

fn query_flag(request: &Request, name: &str) -> bool {
    request
        .query
        .get(name)
        .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

// ---------------------------------------------------------------------------
// HTTP/1.1 parsing and response writing
// ---------------------------------------------------------------------------

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                if index + 2 >= bytes.len() {
                    return None;
                }
                let hi = (bytes[index + 1] as char).to_digit(16)?;
                let lo = (bytes[index + 2] as char).to_digit(16)?;
                out.push(((hi << 4) | lo) as u8);
                index += 3;
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn parse_query(query: &str) -> Result<HashMap<String, String>, ApiError> {
    let mut out = HashMap::new();
    if query.is_empty() {
        return Ok(out);
    }
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (key, value),
            None => (pair, ""),
        };
        let key =
            percent_decode(key).ok_or_else(|| ApiError::bad_request("query 百分号编码无效"))?;
        let value =
            percent_decode(value).ok_or_else(|| ApiError::bad_request("query 百分号编码无效"))?;
        if key.is_empty() {
            return Err(ApiError::bad_request("query 参数名为空"));
        }
        if out.contains_key(&key) {
            return Err(ApiError::bad_request(format!("query 参数重复：{key}")));
        }
        out.insert(key, value);
    }
    Ok(out)
}

fn read_header_byte(reader: &mut dyn BufRead, budget: &mut usize) -> Result<Option<u8>, ApiError> {
    if *budget == 0 {
        return Err(ApiError::bad_request("request headers exceed limit"));
    }
    *budget -= 1;
    let buf = reader
        .fill_buf()
        .map_err(|err| ApiError::bad_request(format!("read request failed: {err}")))?;
    if buf.is_empty() {
        return Ok(None);
    }
    let byte = buf[0];
    reader.consume(1);
    Ok(Some(byte))
}

fn read_header_line(
    reader: &mut dyn BufRead,
    budget: &mut usize,
) -> Result<Option<String>, ApiError> {
    let mut line = Vec::new();
    loop {
        match read_header_byte(reader, budget)? {
            None => {
                if line.is_empty() {
                    return Ok(None);
                }
                return Err(ApiError::bad_request("unexpected EOF in request headers"));
            }
            Some(b'\n') => break,
            Some(byte) => {
                if byte == 0 {
                    return Err(ApiError::bad_request("NUL byte in request headers"));
                }
                line.push(byte);
            }
        }
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    String::from_utf8(line)
        .map(Some)
        .map_err(|_| ApiError::bad_request("request headers are not UTF-8"))
}

fn parse_request(reader: &mut dyn BufRead, max_body: usize) -> Result<Request, ApiError> {
    let mut budget = HEADER_LIMIT;
    let Some(request_line) = read_header_line(reader, &mut budget)? else {
        return Err(ApiError::bad_request("empty request"));
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let version = parts.next().unwrap_or("");
    if method.is_empty()
        || !method.bytes().all(|byte| byte.is_ascii_uppercase())
        || target.is_empty()
        || parts.next().is_some()
    {
        return Err(ApiError::bad_request("invalid request line"));
    }
    if !version.starts_with("HTTP/1.") {
        return Err(ApiError::bad_request("only HTTP/1.1 is supported"));
    }
    if !target.starts_with('/') || target.chars().any(char::is_control) {
        return Err(ApiError::bad_request("invalid request target"));
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_string(), parse_query(query)?),
        None => (target, HashMap::new()),
    };
    let mut headers: HashMap<String, String> = HashMap::new();
    loop {
        let Some(line) = read_header_line(reader, &mut budget)? else {
            return Err(ApiError::bad_request("unexpected EOF in request headers"));
        };
        if line.is_empty() {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            return Err(ApiError::bad_request(
                "obsolete folded headers are not supported",
            ));
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(ApiError::bad_request("malformed request header"));
        };
        let name = name.trim();
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(ApiError::bad_request("invalid header name"));
        }
        let name = name.to_ascii_lowercase();
        let value = value.trim().to_string();
        if value
            .chars()
            .any(|ch| ch == '\r' || ch == '\n' || ch == '\0')
        {
            return Err(ApiError::bad_request("invalid header value"));
        }
        if let Some(previous) = headers.get(&name) {
            if name == "content-length" && previous != &value {
                return Err(ApiError::bad_request("conflicting Content-Length headers"));
            }
            if name == "authorization" || name == "content-length" {
                return Err(ApiError::bad_request("duplicate request header"));
            }
        }
        headers.insert(name, value);
    }
    if headers.contains_key("transfer-encoding") {
        return Err(ApiError::bad_request(
            "chunked or transfer-encoded request bodies are not supported",
        ));
    }
    let content_length = match headers.get("content-length") {
        Some(value) => {
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(ApiError::bad_request("invalid Content-Length"));
            }
            value
                .parse::<usize>()
                .map_err(|_| ApiError::bad_request("invalid Content-Length"))?
        }
        None => {
            if method == "PUT" {
                return Err(ApiError::bad_request("PUT requires Content-Length"));
            }
            0
        }
    };
    if content_length > max_body {
        return Err(ApiError::too_large());
    }
    if request_path_limit(&path) {
        return Err(ApiError::bad_request("request path too long"));
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|_| ApiError::bad_request("unexpected EOF reading request body"))?;
    }
    Ok(Request {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn request_path_limit(path: &str) -> bool {
    path.len() > 2048
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

fn write_response<W: Write>(writer: &mut W, response: &HttpResponse) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nConnection: close\r\nContent-Length: {}\r\n",
        response.status,
        reason_phrase(response.status),
        response.body.len()
    );
    if response.status != 204 {
        head.push_str(&format!("Content-Type: {}\r\n", response.content_type));
    }
    head.push_str("\r\n");
    writer.write_all(head.as_bytes())?;
    if !response.body.is_empty() {
        writer.write_all(&response.body)?;
    }
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn parse(raw: &[u8], max_body: usize) -> Result<Request, ApiError> {
        let mut reader = Cursor::new(raw);
        parse_request(&mut reader, max_body)
    }

    #[test]
    fn parses_get_with_encoded_query() {
        let req = parse(
            b"GET /v1/objects?path=GBA%2F%E5%90%88%E9%87%91%2Fmeta.json&stat=1 HTTP/1.1\r\nHost: x\r\n\r\n",
            1024,
        )
        .unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/v1/objects");
        assert_eq!(req.query.get("path").unwrap(), "GBA/合金/meta.json");
        assert_eq!(req.query.get("stat").unwrap(), "1");
        assert!(req.body.is_empty());
    }

    #[test]
    fn rejects_chunked_oversized_and_bad_headers() {
        let chunked = parse(
            b"PUT /v1/objects?path=a HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
            1024,
        )
        .unwrap_err();
        assert_eq!(chunked.status, 400);
        let too_large = parse(
            b"PUT /v1/objects?path=a HTTP/1.1\r\nContent-Length: 2048\r\n\r\n",
            1024,
        )
        .unwrap_err();
        assert_eq!(too_large.status, 413);
        let missing_cl = parse(b"PUT /v1/objects?path=a HTTP/1.1\r\n\r\n", 1024).unwrap_err();
        assert_eq!(missing_cl.status, 400);
        let folded = parse(b"GET /v1/health HTTP/1.1\r\n X: y\r\n\r\n", 1024).unwrap_err();
        assert_eq!(folded.status, 400);
    }

    #[test]
    fn header_limit_is_enforced() {
        let mut raw = b"GET /v1/health HTTP/1.1\r\nX-Pad: ".to_vec();
        raw.extend(vec![b'a'; HEADER_LIMIT]);
        raw.extend_from_slice(b"\r\n\r\n");
        let err = parse(&raw, 1024).unwrap_err();
        assert_eq!(err.status, 400);
    }

    #[test]
    fn reads_declared_body() {
        let req = parse(
            b"POST /v1/lan/lease HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}",
            1024,
        )
        .unwrap();
        assert_eq!(req.body, b"{}");
    }
}
