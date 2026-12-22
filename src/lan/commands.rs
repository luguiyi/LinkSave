//! CLI orchestration for `linksave lan host|join|discover|devices|revoke|reset`.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::{self, Config, StorageConfig};
use crate::device::DeviceInfo;
use crate::error::{fs_error, ErrorKind, LinkError, Result};
use crate::lan::hub::Hub;
use crate::lan::identity::{self, HostIdentity};
use crate::lan::pairing::{self, GuestPairState, PairingWindow};
use crate::lan::registry::{self, Registry};
use crate::lan::server::{self, HostEvent, HostLog, ServerSetup, StopReason};
use crate::lan::storage::PairingTransport;
use crate::lan::{
    DEFAULT_MAX_BODY, DEFAULT_PAIR_WINDOW_SECS, DEFAULT_PORT, LAN_API, MAX_DEVICES, MAX_MAX_BODY,
    MIN_MAX_BODY,
};
use crate::output::{Outcome, Reporter};
use crate::paths;

#[derive(Clone, Debug)]
pub struct HostOptions {
    pub root: PathBuf,
    pub config_path: Option<PathBuf>,
    pub listen: Option<String>,
    pub port: Option<u16>,
    pub name: Option<String>,
    pub app: Option<String>,
    pub pair_window: u64,
    pub pair_once: bool,
    pub max_body: u64,
    pub timeout_secs: u64,
    pub no_mdns: bool,
    pub allow_public_source: bool,
    pub no_self_enroll: bool,
    pub idle_exit_secs: u64,
}

impl HostOptions {
    pub fn defaults(root: PathBuf, config_path: Option<PathBuf>) -> HostOptions {
        HostOptions {
            root,
            config_path,
            listen: None,
            port: None,
            name: None,
            app: None,
            pair_window: DEFAULT_PAIR_WINDOW_SECS,
            pair_once: false,
            max_body: DEFAULT_MAX_BODY,
            timeout_secs: 120,
            no_mdns: false,
            allow_public_source: false,
            no_self_enroll: false,
            idle_exit_secs: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct JoinOptions {
    pub root: PathBuf,
    pub config_path: Option<PathBuf>,
    pub uri: Option<String>,
    pub addr: Option<String>,
    pub code: Option<String>,
    pub storage_id: Option<String>,
    pub name: Option<String>,
    pub device_name: Option<String>,
    pub activate: bool,
    pub replace: bool,
}

// ---------------------------------------------------------------------------
// Signal plumbing for the long-running host command
// ---------------------------------------------------------------------------

struct SignalTarget {
    stop: Arc<AtomicBool>,
    reason: Arc<Mutex<StopReason>>,
}

fn signal_slot() -> &'static Mutex<Option<SignalTarget>> {
    static SLOT: OnceLock<Mutex<Option<SignalTarget>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn install_signal_handler() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    let _ = INSTALLED.get_or_init(|| {
        let _ = ctrlc::set_handler(|| {
            if let Ok(slot) = signal_slot().lock() {
                if let Some(target) = slot.as_ref() {
                    if let Ok(mut reason) = target.reason.lock() {
                        *reason = StopReason::Signal;
                    }
                    target.stop.store(true, Ordering::SeqCst);
                }
            }
        });
    });
}

struct SignalGuard;

impl Drop for SignalGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = signal_slot().lock() {
            *slot = None;
        }
    }
}

fn validate_app(app: &str) -> Result<String> {
    let app = app.trim();
    if app.is_empty() || app.chars().count() > 64 || app.chars().any(char::is_control) {
        return Err(LinkError::config("--app 必须是 1–64 个非控制字符"));
    }
    Ok(app.to_string())
}

fn validate_display_name(name: &str, flag: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 || trimmed.chars().any(char::is_control) {
        return Err(LinkError::config(format!(
            "{flag} 必须为 1–64 个非控制字符"
        )));
    }
    Ok(trimmed.to_string())
}

fn default_device_name() -> String {
    let model = DeviceInfo::current().model().trim().to_string();
    if model.is_empty() {
        "LinkSave 设备".to_string()
    } else {
        model.chars().take(64).collect()
    }
}

fn parse_listen(opts: &HostOptions) -> Result<(Ipv4Addr, u16)> {
    if opts.listen.is_some() && opts.port.is_some() {
        return Err(LinkError::config("--listen 与 --port 互斥"));
    }
    let text = match (&opts.listen, opts.port) {
        (Some(listen), None) => listen.trim().to_string(),
        (None, Some(port)) => format!("0.0.0.0:{port}"),
        (None, None) => format!("0.0.0.0:{DEFAULT_PORT}"),
        (Some(_), Some(_)) => unreachable!("checked above"),
    };
    let addr: SocketAddr = text.parse().map_err(|_| {
        LinkError::config(format!(
            "--listen 必须是 IP:PORT 字面量（例如 0.0.0.0:47800 或 192.168.1.10:47800），收到 {text:?}"
        ))
    })?;
    match addr {
        SocketAddr::V4(v4) => Ok((*v4.ip(), v4.port())),
        SocketAddr::V6(_) => Err(LinkError::config(
            "当前版本只支持 IPv4 监听地址（IPv6 计划在后续版本支持）",
        )),
    }
}

fn unique_storage_name(file: &config::ConfigFile, preferred: &str, exclude_id: &str) -> String {
    let preferred: String = preferred.trim().chars().take(64).collect();
    let base = if preferred.is_empty() {
        "LAN".to_string()
    } else {
        preferred
    };
    if !file
        .storage
        .iter()
        .any(|entry| entry.id != exclude_id && entry.name == base)
    {
        return base;
    }
    for index in 2..1000 {
        let suffix = format!(" LAN {index}");
        let room = 64usize.saturating_sub(suffix.len());
        let prefix: String = base.chars().take(room).collect();
        let candidate = format!("{prefix}{suffix}");
        if !file
            .storage
            .iter()
            .any(|entry| entry.id != exclude_id && entry.name == candidate)
        {
            return candidate;
        }
    }
    "LAN".to_string()
}

fn storage_entry(
    id: &str,
    name: &str,
    url: &str,
    app: &str,
    host_id: &str,
    hub_id: &str,
    spki: &str,
    device_id: &str,
    token: &str,
) -> StorageConfig {
    StorageConfig {
        id: id.to_string(),
        name: name.to_string(),
        kind: "lan".to_string(),
        app: app.to_string(),
        url: url.to_string(),
        remote_root: String::new(),
        username: device_id.to_string(),
        password: token.to_string(),
        ca_cert: String::new(),
        insecure: false,
        s3_bucket: String::new(),
        s3_region: String::new(),
        s3_access_key: String::new(),
        s3_secret_key: String::new(),
        s3_session_token: String::new(),
        s3_path_style: String::new(),
        lan_host_id: host_id.to_string(),
        lan_hub_id: hub_id.to_string(),
        lan_spki_sha256: spki.to_string(),
    }
}

// ---------------------------------------------------------------------------
// lan host
// ---------------------------------------------------------------------------

pub fn run_host(opts: &HostOptions, rep: &mut Reporter) -> Outcome {
    match host_inner(opts, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("lan.host", &err, None, None),
    }
}

fn enroll_self(
    opts: &HostOptions,
    registry: &Registry,
    host_id: &str,
    hub_id: &str,
    spki_sha256: &str,
    app: &str,
    host_name: &str,
    device_name: &str,
    port: u16,
) -> Result<String> {
    let (path, mut file) = config::load_file_for_update(&opts.root, opts.config_path.as_deref())?;
    config::ensure_storage_list(&mut file);
    let suffix = &hub_id[hub_id.len().saturating_sub(8)..];
    let mut candidate = "lan-self".to_string();
    let taken_non_lan = |id: &str, file: &config::ConfigFile| {
        file.storage
            .iter()
            .any(|entry| entry.id == id && entry.kind.trim() != "lan")
    };
    if taken_non_lan(&candidate, &file) {
        candidate = format!("lan-self-{suffix}");
    }
    let mut bump = 2;
    while taken_non_lan(&candidate, &file) {
        candidate = format!("lan-self-{suffix}-{bump}");
        bump += 1;
    }
    let existing = file
        .storage
        .iter()
        .find(|entry| entry.id == candidate && entry.kind.trim() == "lan")
        .cloned();
    let token = existing
        .as_ref()
        .map(|entry| entry.password.clone())
        .filter(|token| !token.is_empty())
        .unwrap_or_else(|| {
            crate::lan::crypto::base64url_encode(
                &crate::lan::crypto::random_bytes(32).unwrap_or_default(),
            )
        });
    if token.is_empty() {
        return Err(LinkError::new(ErrorKind::Fs, "无法生成本机 LAN token"));
    }
    let preferred = existing
        .as_ref()
        .map(|entry| entry.username.as_str())
        .filter(|id| id.starts_with("dev_"));
    let device_id = registry.ensure_self_device(preferred, &token, device_name)?;
    let name = unique_storage_name(&file, &format!("{host_name}（本机）"), &candidate);
    let url = format!("https://127.0.0.1:{port}/v1");
    let entry = storage_entry(
        &candidate,
        &name,
        &url,
        app,
        host_id,
        hub_id,
        spki_sha256,
        &device_id,
        &token,
    );
    if existing.as_ref() == Some(&entry) {
        // Host restarts should not rewrite config.toml (and lose comments) when
        // the self entry is already up to date.
        return Ok(candidate);
    }
    config::upsert_lan_storage(&mut file, entry, false)?;
    config::validate_file_for_write(&path, &file)?;
    config::save_config_file(&path, &file)?;
    Ok(candidate)
}

fn host_inner(opts: &HostOptions, rep: &mut Reporter) -> Result<Outcome> {
    let config = Config::load(&opts.root, opts.config_path.as_deref())?;
    let (listen_ip, requested_port) = parse_listen(opts)?;
    if opts.max_body < MIN_MAX_BODY || opts.max_body > MAX_MAX_BODY {
        return Err(LinkError::config(format!(
            "--max-body 必须在 {MIN_MAX_BODY}..={MAX_MAX_BODY} 字节之间"
        )));
    }
    if opts.timeout_secs == 0 || opts.timeout_secs > 600 {
        return Err(LinkError::config("--timeout 必须在 1..=600 秒之间"));
    }
    let app = validate_app(&opts.app.clone().unwrap_or_else(|| config.app()))?;
    let host_name = validate_display_name(
        opts.name.as_deref().unwrap_or(&default_device_name()),
        "--name",
    )?;
    let lan_dir = paths::lan_dir(&opts.root);
    let _lock = registry::HostLock::acquire(&lan_dir)?;
    let identity = HostIdentity::load_or_create(&lan_dir)?;
    let hub_info = identity::load_or_create_hub(&lan_dir, &app)?;
    let registry = Arc::new(Registry::load(&lan_dir)?);
    let hub = Arc::new(Hub::open(&hub_info.hub_dir, &lan_dir.join("staging"))?);
    let listen_addr = SocketAddr::V4(SocketAddrV4::new(listen_ip, requested_port));
    let listener = server::bind_listener(listen_addr)
        .map_err(|err| LinkError::new(ErrorKind::Net, err.message))?;
    let actual_addr = listener
        .local_addr()
        .map_err(|err| LinkError::new(ErrorKind::Net, format!("无法读取实际监听端口：{err}")))?;
    let port = actual_addr.port();
    let advertised = identity::advertised_ipv4(listen_ip, port);
    let mut tls_ips = advertised.clone();
    if !tls_ips.contains(&Ipv4Addr::LOCALHOST) {
        tls_ips.push(Ipv4Addr::LOCALHOST);
    }
    if !tls_ips.contains(&listen_ip) && !listen_ip.is_unspecified() {
        tls_ips.push(listen_ip);
    }
    let tls = identity.tls_server_config(&tls_ips)?;
    let pairing = Arc::new(PairingWindow::new(opts.pair_window, opts.pair_once)?);

    let self_storage_id = if opts.no_self_enroll {
        None
    } else {
        Some(enroll_self(
            opts,
            &registry,
            &identity.host_id,
            &hub_info.hub_id,
            &identity.spki_sha256,
            &app,
            &host_name,
            &host_name,
            port,
        )?)
    };

    let addresses: Vec<Value> = advertised
        .iter()
        .map(|ip| {
            json!({
                "addr": ip.to_string(),
                "port": port,
                "url": format!("https://{ip}:{port}/v1"),
            })
        })
        .collect();
    let log = HostLog::new(rep.log_path().map(PathBuf::from), rep.level());
    log.info(&format!(
        "starting LAN host host_id={} hub_id={} listen={}",
        identity.host_id, hub_info.hub_id, actual_addr
    ));
    let setup = ServerSetup {
        host_id: identity.host_id.clone(),
        spki_sha256: identity.spki_sha256.clone(),
        hub_id: hub_info.hub_id.clone(),
        host_name: host_name.clone(),
        app: app.clone(),
        tls,
        hub,
        registry,
        pairing: Arc::clone(&pairing),
        max_body: opts.max_body as usize,
        timeout: Duration::from_secs(opts.timeout_secs),
        allow_public_source: opts.allow_public_source,
        idle_exit_secs: opts.idle_exit_secs,
        log: log.clone(),
    };
    install_signal_handler();
    let running = server::start_server(setup, listener)
        .map_err(|err| LinkError::new(ErrorKind::Net, err.message))?;
    {
        let mut slot = signal_slot()
            .lock()
            .map_err(|_| LinkError::new(ErrorKind::Fs, "信号状态锁损坏"))?;
        *slot = Some(SignalTarget {
            stop: Arc::clone(&running.stop_flag()),
            reason: Arc::clone(&running.reason_flag()),
        });
    }
    let _signal_guard = SignalGuard;

    let ready = json!({
        "host_id": identity.host_id,
        "hub_id": hub_info.hub_id,
        "hub_name": host_name,
        "app": app,
        "remote_root": "",
        "self_storage_id": self_storage_id,
        "listen": actual_addr.to_string(),
        "addresses": addresses,
        "spki_sha256": identity.spki_sha256,
        "lan_api": LAN_API,
    });
    rep.lan_event("ready", ready.clone());
    if !rep.is_json() {
        rep.stderr_only(format!("LinkSave 局域网分享已启动：{host_name}"));
        rep.stderr_only(format!("  监听：{actual_addr}"));
        for address in advertised.iter() {
            rep.stderr_only(format!("  地址：https://{address}:{port}/v1"));
        }
        if let Some(id) = &self_storage_id {
            rep.stderr_only(format!("  本机同步方式：{id}"));
        }
        if opts.idle_exit_secs > 0 {
            rep.stderr_only(format!(
                "  {} 秒内无连接/认证请求将自动退出",
                opts.idle_exit_secs
            ));
        }
    }
    if let Some(code) = pairing.display_code() {
        let uris: Vec<String> = advertised
            .iter()
            .map(|ip| format!("linksave-lan://v1/pair?addr={ip}&port={port}&code={code}"))
            .collect();
        let pairing_data = json!({
            "expires_at": pairing.expires_at_iso(),
            "max_devices": MAX_DEVICES,
            "code": code,
            "uris": uris,
        });
        rep.lan_event("pairing", pairing_data);
        if !rep.is_json() {
            rep.stderr_only(format!(
                "  配对码：{code}（仅本次 host 进程内存保存，不写日志）"
            ));
            for uri in &uris {
                rep.stderr_only(format!("  配对 URI：{uri}"));
            }
        }
    }

    loop {
        if let Some(HostEvent::Paired {
            device_id,
            name,
            paired_at,
        }) = running.recv_event_timeout(Duration::from_millis(100))
        {
            rep.lan_event(
                "paired",
                json!({"device_id": device_id, "name": name, "paired_at": paired_at}),
            );
            if !rep.is_json() {
                rep.stderr_only(format!("  已配对设备：{name}（{device_id}）"));
            }
        }
        if running.is_finished() {
            break;
        }
    }
    // Drain events that raced with the accept loop exiting.
    while let Ok(HostEvent::Paired {
        device_id,
        name,
        paired_at,
    }) = running.events.try_recv()
    {
        rep.lan_event(
            "paired",
            json!({"device_id": device_id, "name": name, "paired_at": paired_at}),
        );
    }
    let reason = running.finish();
    let reason_text = match reason {
        StopReason::Signal => "signal",
        StopReason::Idle => "idle",
    };
    log.info(&format!("LAN host stopped reason={reason_text}"));
    Ok(Outcome::ok("lan.host", None, "局域网分享已停止").with_data(json!({"reason": reason_text})))
}

// ---------------------------------------------------------------------------
// lan join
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

/// Parse `linksave-lan://v1/pair?addr=<ipv4>&port=<port>&code=<code>`.
pub fn parse_pair_uri(uri: &str) -> Result<(String, u16, String)> {
    let uri = uri.trim();
    let rest = uri
        .strip_prefix("linksave-lan://")
        .ok_or_else(|| LinkError::config("配对 URI 必须以 linksave-lan:// 开头"))?;
    let (path, query) = rest
        .split_once('?')
        .ok_or_else(|| LinkError::config("配对 URI 缺少查询参数"))?;
    if path.trim_end_matches('/') != "v1/pair" {
        return Err(LinkError::config(
            "配对 URI 路径必须是 linksave-lan://v1/pair?...",
        ));
    }
    let mut addr = None;
    let mut port = None;
    let mut code = None;
    for pair in query.split('&') {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| LinkError::config("配对 URI 查询参数格式无效"))?;
        let key = percent_decode(key).ok_or_else(|| LinkError::config("配对 URI 编码无效"))?;
        let value = percent_decode(value).ok_or_else(|| LinkError::config("配对 URI 编码无效"))?;
        match key.as_str() {
            "addr" => addr = Some(value),
            "port" => port = Some(value),
            "code" => code = Some(value),
            _ => {}
        }
    }
    let addr = addr.ok_or_else(|| LinkError::config("配对 URI 缺少 addr"))?;
    if addr.parse::<Ipv4Addr>().is_err() {
        return Err(LinkError::config("配对 URI 的 addr 必须是 IPv4 字面量"));
    }
    let port_text = port.ok_or_else(|| LinkError::config("配对 URI 缺少 port"))?;
    let port: u16 = port_text
        .parse()
        .map_err(|_| LinkError::config("配对 URI 的 port 无效"))?;
    if port == 0 {
        return Err(LinkError::config("配对 URI 的 port 不能为 0"));
    }
    let raw_code = code.ok_or_else(|| LinkError::config("配对 URI 缺少 code"))?;
    let code = pairing::normalize_pair_code(&raw_code)
        .ok_or_else(|| LinkError::config("配对 URI 的 code 必须是 8 位配对码"))?;
    Ok((addr, port, code))
}

fn parse_addr_port(addr: &str) -> Result<(String, u16)> {
    let addr: SocketAddr = addr.trim().parse().map_err(|_| {
        LinkError::config("--addr 必须是 IPv4:PORT 字面量（例如 192.168.1.23:47800）")
    })?;
    match addr {
        SocketAddr::V4(v4) => {
            if v4.port() == 0 {
                return Err(LinkError::config("--addr 的端口不能为 0"));
            }
            Ok((v4.ip().to_string(), v4.port()))
        }
        SocketAddr::V6(_) => Err(LinkError::config(
            "当前版本只支持 IPv4 主机地址（IPv6 计划在后续版本支持）",
        )),
    }
}

fn check_storage_id(file: &config::ConfigFile, id: &str, replace: bool) -> Result<()> {
    if !pairing::validate_storage_id(id) {
        return Err(LinkError::config(format!(
            "storage id「{id}」无效（1–32 位小写字母/数字/连字符，且以字母数字开头）"
        )));
    }
    if let Some(existing) = file.storage.iter().find(|entry| entry.id == id) {
        if !replace {
            return Err(LinkError::config(format!(
                "同步方式 id「{id}」已存在；可换用 --storage-id 或加 --replace 覆盖旧的 LAN 条目"
            )));
        }
        if existing.kind.trim() != "lan" {
            return Err(LinkError::config(format!(
                "同步方式 id「{id}」不是 kind=lan，--replace 不会覆盖非 LAN 条目"
            )));
        }
    }
    Ok(())
}

pub fn run_join(opts: &JoinOptions, rep: &mut Reporter) -> Outcome {
    match join_inner(opts, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("lan.join", &err, None, None),
    }
}

fn join_inner(opts: &JoinOptions, rep: &mut Reporter) -> Result<Outcome> {
    let (host, port, code) = match (&opts.uri, &opts.addr, &opts.code) {
        (Some(uri), None, None) => parse_pair_uri(uri)?,
        (None, Some(addr), Some(code)) => {
            let (host, port) = parse_addr_port(addr)?;
            let code = pairing::normalize_pair_code(code)
                .ok_or_else(|| LinkError::config("--code 必须是 8 位配对码（忽略大小写与 -）"))?;
            (host, port, code)
        }
        (Some(_), _, _) => return Err(LinkError::config("--uri 不能与 --addr/--code 同时使用")),
        _ => {
            return Err(LinkError::config(
                "lan join 需要 --uri，或同时提供 --addr 与 --code",
            ))
        }
    };
    let (path, mut file) = config::load_file_for_update(&opts.root, opts.config_path.as_deref())?;
    let timeout_secs = if file.sync.timeout_secs == 0 || file.sync.timeout_secs > 600 {
        20
    } else {
        file.sync.timeout_secs
    };
    if let Some(id) = &opts.storage_id {
        check_storage_id(&file, id.trim(), opts.replace)?;
    }
    let device_name = validate_display_name(
        opts.device_name
            .as_deref()
            .unwrap_or(&default_device_name()),
        "--device-name",
    )?;
    let guest_device_id = {
        let configured = file.device.id.trim();
        if configured.is_empty() {
            config::device_id_readonly(&opts.root, None)
        } else {
            configured.to_string()
        }
    };
    let mut guest = GuestPairState::new(&guest_device_id, &device_name)?;
    let mut transport = PairingTransport::new(&host, port, timeout_secs)?;
    let hello = guest.hello(&code)?;
    let challenge = transport.post_json(&hello)?;
    if let Err(err) = guest.process_challenge(&challenge, &code, "", "") {
        if let Some(failure) = guest.failure_confirm() {
            let _ = transport.post_json(&failure);
        }
        return Err(err);
    }
    let field = |name: &str| -> Result<String> {
        challenge
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, format!("主机配对响应缺少 {name}")))
    };
    let host_id = field("host_id")?;
    let hub_id = field("hub_id")?;
    let host_name = field("host_name")?;
    let app = field("app")?;
    if app.trim().is_empty() {
        return Err(LinkError::new(ErrorKind::Auth, "主机配对响应中的 app 为空"));
    }
    let storage_id = opts
        .storage_id
        .as_deref()
        .map(str::trim)
        .map(str::to_string)
        .unwrap_or_else(|| {
            let suffix: String = hub_id
                .chars()
                .rev()
                .take(8)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            format!("lan-{suffix}")
        });
    check_storage_id(&file, &storage_id, opts.replace)?;
    let confirm = guest.confirm_request()?;
    let paired_json = transport.post_json(&confirm)?;
    let paired = guest.process_paired(&paired_json, &host_id, &hub_id, &app)?;
    let pin = transport.captured_pin_hex().ok_or_else(|| {
        LinkError::new(ErrorKind::Cert, "配对成功但未取得主机 TLS SPKI 指纹").without_hint()
    })?;
    if pin.len() != 64 {
        return Err(LinkError::new(ErrorKind::Cert, "主机 SPKI 指纹格式无效").without_hint());
    }
    let display_name = match opts.name.as_deref() {
        Some(name) => validate_display_name(name, "--name")?,
        None => validate_display_name(&host_name, "host_name")?,
    };
    let name = unique_storage_name(&file, &display_name, &storage_id);
    let url = format!("https://{host}:{port}/v1");
    let entry = storage_entry(
        &storage_id,
        &name,
        &url,
        &app,
        &host_id,
        &hub_id,
        &pin,
        &paired.device_id,
        &paired.token,
    );
    let active_changed = config::upsert_lan_storage(&mut file, entry, opts.activate)?;
    config::validate_file_for_write(&path, &file)?;
    config::save_config_file(&path, &file)?;
    rep.info(format!("已写入 LAN 同步方式 {storage_id}（{url}）"));
    Ok(Outcome::ok(
        "lan.join",
        None,
        format!("已配对并写入 LAN 同步方式 {storage_id}"),
    )
    .with_data(json!({
        "storage_id": storage_id,
        "name": name,
        "kind": "lan",
        "host_id": host_id,
        "hub_id": hub_id,
        "url": url,
        "app": app,
        "remote_root": "",
        "active_changed": active_changed,
    })))
}

// ---------------------------------------------------------------------------
// Local management commands
// ---------------------------------------------------------------------------

pub fn run_devices(root: &Path) -> Outcome {
    match registry::list_devices(&paths::lan_dir(root)) {
        Ok(devices) => {
            let list: Vec<Value> = devices
                .iter()
                .map(|device| {
                    json!({
                        "device_id": device.device_id,
                        "name": device.name,
                        "created_at": device.created_at,
                        "last_seen_at": device.last_seen_at,
                        "revoked": device.revoked,
                        "is_self": device.is_self,
                    })
                })
                .collect();
            let active = devices.iter().filter(|device| !device.revoked).count();
            Outcome::ok(
                "lan.devices",
                None,
                format!("{active} 台已配对设备（共 {} 条记录）", devices.len()),
            )
            .with_data(json!({"devices": list}))
        }
        Err(err) => Outcome::error("lan.devices", &err, None, None),
    }
}

pub fn run_revoke(root: &Path, device_id: &str) -> Outcome {
    let device_id = device_id.trim();
    if device_id.is_empty() || device_id.chars().any(char::is_control) {
        return Outcome::error(
            "lan.revoke",
            &LinkError::config("lan revoke 需要 DEVICE_ID"),
            None,
            None,
        );
    }
    match registry::revoke_device(&paths::lan_dir(root), device_id) {
        Ok(record) => Outcome::ok(
            "lan.revoke",
            None,
            format!("已撤销设备 {}（{}）", record.name, record.device_id),
        )
        .with_data(json!({
            "device_id": record.device_id,
            "name": record.name,
            "revoked": true,
        })),
        Err(err) => Outcome::error("lan.revoke", &err, None, None),
    }
}

pub fn run_reset(root: &Path, force: bool) -> Outcome {
    if !force {
        return Outcome::error(
            "lan.reset",
            &LinkError::config(
                "lan reset 需要显式 --force 确认（会清空 LAN 身份、hub 与设备记录）",
            ),
            None,
            None,
        );
    }
    let lan_dir = paths::lan_dir(root);
    if !lan_dir.exists() {
        return Outcome::ok("lan.reset", None, "没有需要清理的 LAN 数据")
            .with_data(json!({"removed": false, "lan_dir": lan_dir.to_string_lossy()}));
    }
    let lock = match registry::HostLock::acquire(&lan_dir) {
        Ok(lock) => lock,
        Err(err) => return Outcome::error("lan.reset", &err, None, None),
    };
    drop(lock);
    match std::fs::remove_dir_all(&lan_dir) {
        Ok(()) => Outcome::ok("lan.reset", None, "已清空 LAN 身份、hub 与设备记录")
            .with_data(json!({"removed": true, "lan_dir": lan_dir.to_string_lossy()})),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Outcome::ok("lan.reset", None, "没有需要清理的 LAN 数据")
                .with_data(json!({"removed": false, "lan_dir": lan_dir.to_string_lossy()}))
        }
        Err(err) => Outcome::error(
            "lan.reset",
            &fs_error(format!("无法清理 {}", lan_dir.display()), err),
            None,
            None,
        ),
    }
}

pub fn run_discover(timeout_secs: u64, rep: &mut Reporter) -> Outcome {
    match crate::lan::discovery::discover(timeout_secs) {
        Ok(hosts) => {
            rep.info(format!(
                "mDNS 发现返回 {} 个主机（发现结果仅作地址提示，不建立信任）",
                hosts.len()
            ));
            Outcome::ok(
                "lan.discover",
                None,
                format!("发现 {} 个局域网主机", hosts.len()),
            )
            .with_data(json!({"hosts": hosts}))
        }
        Err(err) => Outcome::error("lan.discover", &err, None, None),
    }
}
