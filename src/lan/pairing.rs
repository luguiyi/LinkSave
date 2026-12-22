//! Two-round SPAKE2 pairing protocol and pairing-window state.
//!
//! Round 1 (`hello` → `challenge`): the guest and host exchange SPAKE2 messages
//! authenticated by the one-time 8-character pairing code. The host returns a
//! key-confirmation MAC over a transcript that binds the host/hub ids, pairing
//! id, guest identity and both PAKE messages.
//!
//! Round 2 (`confirm` → `paired`): the guest proves it derived the same key
//! and sends its confirmation encrypted with an HKDF-derived AEAD key. The host
//! verifies the confirmation, registers the device, and returns the device id
//! and 256-bit token encrypted under the same key.
//!
//! Nothing secret is persisted: the pairing code and pending keys live only in
//! this in-memory state and are discarded on host exit or window close.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use spake2::{Ed25519Group, Identity, Password, Spake2};

use crate::error::{ErrorKind, LinkError, Result};
use crate::lan::crypto::{self, PairKeys};
use crate::lan::paths::validate_segment;
use crate::lan::registry::{validate_device_name, Registry};
use crate::lan::{ApiError, LAN_API, MAX_DEVICES, PAIR_MAX_FAILURES};
use crate::util;

pub const PAIR_CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
pub const PAIR_PENDING_TTL: Duration = Duration::from_secs(120);
const MAX_PENDING: usize = 64;
const MAX_HELLOS_PER_IP_WINDOW: u32 = 30;
const IP_RATE_WINDOW: Duration = Duration::from_secs(10);
const PAKE_IDENTITY_GUEST: &[u8] = b"linksave-lan/v1/guest";
const PAKE_IDENTITY_HOST: &[u8] = b"linksave-lan/v1/host";

/// Normalize a user-entered code: trim, drop `-`, uppercase, then check the
/// exact 8-character alphabet. Returns the 8-character canonical form.
pub fn normalize_pair_code(input: &str) -> Option<String> {
    let mut code = String::new();
    for ch in input.trim().chars() {
        if ch == '-' {
            continue;
        }
        code.push(ch.to_ascii_uppercase());
    }
    if code.len() != 8 || !code.bytes().all(|b| PAIR_CODE_ALPHABET.contains(&b)) {
        return None;
    }
    Some(code)
}

pub fn format_pair_code(code: &str) -> String {
    if code.len() == 8 {
        format!("{}-{}", &code[..4], &code[4..])
    } else {
        code.to_string()
    }
}

pub fn generate_pair_code() -> Result<String> {
    let bytes = crypto::random_bytes(8)?;
    let chars: Vec<char> = bytes
        .iter()
        .map(|byte| PAIR_CODE_ALPHABET[(*byte & 31) as usize] as char)
        .collect();
    Ok(chars.into_iter().collect())
}

pub fn pair_transcript(
    host_id: &str,
    hub_id: &str,
    pairing_id: &str,
    guest_pake_b64: &str,
    host_pake_b64: &str,
    guest_device_id: &str,
    guest_name: &str,
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"linksave-lan/v1\0");
    for part in [
        host_id,
        hub_id,
        pairing_id,
        guest_pake_b64,
        host_pake_b64,
        guest_device_id,
        guest_name,
    ] {
        out.extend_from_slice(part.as_bytes());
        out.push(0);
    }
    out
}

struct PendingPair {
    keys: PairKeys,
    transcript: Vec<u8>,
    guest_device_id: String,
    guest_name: String,
    expires_at: Instant,
}

struct PairState {
    open: bool,
    code: Option<String>,
    expires_at: Instant,
    expires_at_iso: String,
    pair_once: bool,
    failures: u32,
    pending: HashMap<String, PendingPair>,
    ip_attempts: HashMap<IpAddr, (Instant, u32)>,
}

/// In-memory pairing window and pending SPAKE2 handshakes.
pub struct PairingWindow {
    inner: Mutex<PairState>,
}

impl std::fmt::Debug for PairingWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairingWindow([redacted])")
    }
}

impl PairingWindow {
    pub fn new(window_secs: u64, pair_once: bool) -> Result<PairingWindow> {
        let now = Instant::now();
        let (open, code) = if window_secs == 0 {
            (false, None)
        } else {
            (true, Some(generate_pair_code()?))
        };
        let expires_at_iso = util::iso8601(util::now_secs() + window_secs as i64);
        Ok(PairingWindow {
            inner: Mutex::new(PairState {
                open,
                code,
                expires_at: now + Duration::from_secs(window_secs),
                expires_at_iso,
                pair_once,
                failures: 0,
                pending: HashMap::new(),
                ip_attempts: HashMap::new(),
            }),
        })
    }

    pub fn is_open(&self) -> bool {
        let Ok(mut state) = self.inner.lock() else {
            return false;
        };
        Self::expire_if_needed(&mut state);
        state.open
    }

    pub fn expires_at_iso(&self) -> String {
        self.inner
            .lock()
            .map(|state| state.expires_at_iso.clone())
            .unwrap_or_default()
    }

    /// Display form (`ABCD-EFGH`) for the current window, or `None` once closed.
    pub fn display_code(&self) -> Option<String> {
        let mut state = self.inner.lock().ok()?;
        Self::expire_if_needed(&mut state);
        if !state.open {
            return None;
        }
        state.code.as_deref().map(format_pair_code)
    }

    pub fn close(&self) {
        if let Ok(mut state) = self.inner.lock() {
            state.open = false;
            state.code = None;
            state.pending.clear();
        }
    }

    fn expire_if_needed(state: &mut PairState) {
        let now = Instant::now();
        if state.open && now >= state.expires_at {
            state.open = false;
            state.code = None;
            state.pending.clear();
        }
        state.pending.retain(|_, pending| pending.expires_at > now);
    }

    fn record_failure(state: &mut PairState) {
        state.failures = state.failures.saturating_add(1);
        if state.failures >= PAIR_MAX_FAILURES {
            state.open = false;
            state.code = None;
            state.pending.clear();
        }
    }

    fn check_rate_limit(state: &mut PairState, peer: IpAddr) -> std::result::Result<(), ApiError> {
        let now = Instant::now();
        let entry = state.ip_attempts.entry(peer).or_insert((now, 0));
        if now.duration_since(entry.0) >= IP_RATE_WINDOW {
            *entry = (now, 0);
        }
        entry.1 = entry.1.saturating_add(1);
        if entry.1 > MAX_HELLOS_PER_IP_WINDOW {
            return Err(ApiError::new(
                429,
                "rate_limited",
                "配对请求过于频繁，请稍后重试",
            ));
        }
        Ok(())
    }

    /// Handle a Round-1 `hello` request and return the `challenge` JSON.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_hello(
        &self,
        body: &Value,
        peer: IpAddr,
        host_id: &str,
        hub_id: &str,
        host_name: &str,
        app: &str,
        active_devices: usize,
    ) -> std::result::Result<Value, ApiError> {
        // A short fixed delay limits online guessing without blocking a normal
        // pairing noticeably.
        std::thread::sleep(Duration::from_millis(50));
        let mut state = self
            .inner
            .lock()
            .map_err(|_| ApiError::new(500, "io", "配对状态锁已损坏"))?;
        Self::expire_if_needed(&mut state);
        if !state.open {
            return Err(ApiError::unauthorized("配对窗口已关闭或配对码已过期"));
        }
        Self::check_rate_limit(&mut state, peer)?;
        if active_devices >= MAX_DEVICES {
            return Err(ApiError::conflict("busy", "已配对设备达到上限"));
        }
        if body.get("v").and_then(Value::as_u64) != Some(1)
            || body.get("op").and_then(Value::as_str) != Some("hello")
        {
            Self::record_failure(&mut state);
            return Err(ApiError::bad_request("配对请求必须是 v=1、op=hello"));
        }
        let guest_pake_b64 = body
            .get("pake")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::bad_request("hello 缺少 pake"))?;
        let guest_pake = crypto::base64url_decode(guest_pake_b64)
            .filter(|bytes| bytes.len() == 33)
            .ok_or_else(|| ApiError::bad_request("hello 的 PAKE 消息无效"))?;
        let device = body
            .get("device")
            .and_then(Value::as_object)
            .ok_or_else(|| ApiError::bad_request("hello 缺少 device"))?;
        let guest_name = device
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let guest_name = match validate_device_name(guest_name) {
            Ok(name) => name,
            Err(_) => {
                Self::record_failure(&mut state);
                return Err(ApiError::bad_request(
                    "device.name 必须为 1–64 个非控制字符",
                ));
            }
        };
        let guest_device_id = device
            .get("device_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if guest_device_id.len() > 200 || guest_device_id.chars().any(char::is_control) {
            return Err(ApiError::bad_request("device.device_id 无效"));
        }
        let Some(code) = state.code.clone() else {
            return Err(ApiError::unauthorized("配对窗口已关闭"));
        };
        let password = Password::new(code.as_bytes());
        let guest_identity = Identity::new(PAKE_IDENTITY_GUEST);
        let host_identity = Identity::new(PAKE_IDENTITY_HOST);
        let (spake, host_message) =
            Spake2::<Ed25519Group>::start_b(&password, &guest_identity, &host_identity);
        let shared = match spake.finish(&guest_pake) {
            Ok(shared) => shared,
            Err(_) => {
                Self::record_failure(&mut state);
                return Err(ApiError::unauthorized("配对码错误或 PAKE 校验失败"));
            }
        };
        let pairing_id = crypto::hex_encode(
            &crypto::random_bytes(16).map_err(|err| ApiError::new(500, "io", err.message()))?,
        );
        let host_pake_b64 = crypto::base64url_encode(&host_message);
        let transcript = pair_transcript(
            host_id,
            hub_id,
            &pairing_id,
            guest_pake_b64,
            &host_pake_b64,
            guest_device_id,
            &guest_name,
        );
        let keys = crypto::derive_pair_keys(&shared, &transcript);
        let host_confirm =
            crypto::base64url_encode(&crypto::confirm_mac(&keys.confirm, "host", &transcript));
        state.pending.insert(
            pairing_id.clone(),
            PendingPair {
                keys,
                transcript,
                guest_device_id: guest_device_id.to_string(),
                guest_name: guest_name.clone(),
                expires_at: Instant::now() + PAIR_PENDING_TTL,
            },
        );
        // Bound pending state; abandon the oldest entries first.
        while state.pending.len() > MAX_PENDING {
            let Some(oldest) = state
                .pending
                .iter()
                .min_by_key(|(_, pending)| pending.expires_at)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            state.pending.remove(&oldest);
        }
        Ok(json!({
            "v": 1,
            "op": "challenge",
            "pairing_id": pairing_id,
            "pake": host_pake_b64,
            "confirm": host_confirm,
            "host_id": host_id,
            "hub_id": hub_id,
            "host_name": host_name,
            "app": app,
            "protocol": crate::output::PROTOCOL,
            "lan_api": LAN_API,
        }))
    }

    /// Handle Round-2 `confirm` and register the device. Returns the encrypted
    /// `paired` JSON plus the newly registered record for the host event.
    pub fn handle_confirm(
        &self,
        body: &Value,
        registry: &Registry,
        host_id: &str,
        hub_id: &str,
        host_name: &str,
        app: &str,
    ) -> std::result::Result<(Value, crate::lan::registry::DeviceRecord), ApiError> {
        let pairing_id = body
            .get("pairing_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let confirm = body
            .get("confirm")
            .and_then(Value::as_str)
            .and_then(crypto::base64url_decode);
        let nonce = body
            .get("nonce")
            .and_then(Value::as_str)
            .and_then(crypto::base64url_decode)
            .and_then(|bytes| <[u8; 12]>::try_from(bytes).ok());
        let ciphertext = body
            .get("ciphertext")
            .and_then(Value::as_str)
            .and_then(crypto::base64url_decode);
        let mut state = self
            .inner
            .lock()
            .map_err(|_| ApiError::new(500, "io", "配对状态锁已损坏"))?;
        Self::expire_if_needed(&mut state);
        if !state.open {
            return Err(ApiError::unauthorized("配对窗口已关闭或配对码已过期"));
        }
        if body.get("v").and_then(Value::as_u64) != Some(1)
            || body.get("op").and_then(Value::as_str) != Some("confirm")
        {
            Self::record_failure(&mut state);
            return Err(ApiError::bad_request("配对请求必须是 v=1、op=confirm"));
        }
        let Some(pending) = state.pending.remove(&pairing_id) else {
            return Err(ApiError::unauthorized("配对会话不存在或已过期"));
        };
        let (Some(confirm), Some(nonce), Some(ciphertext)) = (confirm, nonce, ciphertext) else {
            Self::record_failure(&mut state);
            return Err(ApiError::unauthorized("配对确认信息无效"));
        };
        let expected = crypto::confirm_mac(&pending.keys.confirm, "guest", &pending.transcript);
        if confirm.len() != expected.len() || !crypto::constant_time_eq(&confirm, &expected) {
            Self::record_failure(&mut state);
            return Err(ApiError::unauthorized(
                "配对确认失败（配对码错误、已过期或已被使用）",
            ));
        }
        let Some(plaintext) =
            crypto::aead_open(&pending.keys.aead, &nonce, &pending.transcript, &ciphertext)
        else {
            Self::record_failure(&mut state);
            return Err(ApiError::unauthorized("配对加密确认无法解密"));
        };
        let registration: Value = match serde_json::from_slice(&plaintext) {
            Ok(value) => value,
            Err(_) => {
                Self::record_failure(&mut state);
                return Err(ApiError::bad_request("配对加密确认格式无效"));
            }
        };
        let requested_name = registration
            .get("device_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&pending.guest_name);
        if requested_name != pending.guest_name {
            Self::record_failure(&mut state);
            return Err(ApiError::bad_request("配对确认中的设备名称与 hello 不一致"));
        }
        if let Some(client_nonce) = registration.get("client_nonce").and_then(Value::as_str) {
            if client_nonce.len() < 16
                || client_nonce.len() > 256
                || client_nonce.chars().any(char::is_control)
            {
                Self::record_failure(&mut state);
                return Err(ApiError::bad_request("配对 client_nonce 无效"));
            }
        }
        if let Some(id) = registration.get("guest_device_id").and_then(Value::as_str) {
            if id != pending.guest_device_id {
                Self::record_failure(&mut state);
                return Err(ApiError::bad_request("配对确认中的 guest_device_id 不一致"));
            }
        }
        // Registration can fail (device cap or disk error). Surface it without
        // claiming success.
        let (record, token) = registry.issue_device(&pending.guest_name)?;
        let response_plaintext = serde_json::to_vec(&json!({
            "device_id": record.device_id,
            "token": token,
            "host_id": host_id,
            "hub_id": hub_id,
            "host_name": host_name,
            "app": app,
            "protocol": crate::output::PROTOCOL,
            "lan_api": LAN_API,
        }))
        .map_err(|err| ApiError::new(500, "io", format!("配对响应序列化失败：{err}")))?;
        let host_nonce: [u8; 12] = crypto::random_bytes(12)
            .map_err(|err| ApiError::new(500, "io", err.message()))?
            .try_into()
            .map_err(|_| ApiError::new(500, "io", "随机数长度错误"))?;
        let sealed = crypto::aead_seal(
            &pending.keys.aead,
            &host_nonce,
            &pending.transcript,
            &response_plaintext,
        )
        .map_err(|err| ApiError::new(500, "io", err.message()))?;
        if state.pair_once {
            state.open = false;
            state.code = None;
            state.pending.clear();
        }
        let response = json!({
            "v": 1,
            "op": "paired",
            "nonce": crypto::base64url_encode(&host_nonce),
            "ciphertext": crypto::base64url_encode(&sealed),
        });
        Ok((response, record))
    }
}

/// Decrypted `paired` response from the guest's point of view.
#[derive(Debug, Clone)]
pub struct PairedResponse {
    pub device_id: String,
    pub token: String,
    pub host_id: String,
    pub hub_id: String,
    pub host_name: String,
    pub app: String,
}

/// Guest-side cryptographic half of Round 1/2 (the transport lives in
/// `lan::storage`; keeping this pure makes it unit-testable without sockets).
pub struct GuestPairState {
    spake: Option<Spake2<Ed25519Group>>,
    guest_pake_b64: String,
    guest_device_id: String,
    guest_name: String,
    pairing_id: Option<String>,
    host_pake_b64: Option<String>,
    keys: Option<PairKeys>,
    transcript: Option<Vec<u8>>,
}

impl GuestPairState {
    pub fn new(guest_device_id: &str, guest_name: &str) -> Result<GuestPairState> {
        let name = validate_device_name(guest_name)?;
        if guest_device_id.len() > 200 || guest_device_id.chars().any(char::is_control) {
            return Err(LinkError::config("guest device_id 无效"));
        }
        Ok(GuestPairState {
            spake: None,
            guest_pake_b64: String::new(),
            guest_device_id: guest_device_id.to_string(),
            guest_name: name,
            pairing_id: None,
            host_pake_b64: None,
            keys: None,
            transcript: None,
        })
    }

    /// Create the Round-1 `hello` JSON. `code` may be with or without `-`.
    pub fn hello(&mut self, code: &str) -> Result<Value> {
        let code = normalize_pair_code(code).ok_or_else(|| {
            LinkError::new(ErrorKind::Auth, "配对码格式无效（需要 8 位字母数字）")
        })?;
        let password = Password::new(code.as_bytes());
        let guest_identity = Identity::new(PAKE_IDENTITY_GUEST);
        let host_identity = Identity::new(PAKE_IDENTITY_HOST);
        let (spake, message) =
            Spake2::<Ed25519Group>::start_a(&password, &guest_identity, &host_identity);
        self.spake = Some(spake);
        self.guest_pake_b64 = crypto::base64url_encode(&message);
        Ok(json!({
            "v": 1,
            "op": "hello",
            "pake": self.guest_pake_b64,
            "device": {
                "name": self.guest_name,
                "device_id": self.guest_device_id,
            },
        }))
    }

    /// Process `challenge`: derive keys, check metadata, and verify the host
    /// confirmation. Returns an error on wrong code/host mismatch. When
    /// `Err(Auth)` is returned the caller may still send `failure_confirm` so
    /// the host's failure counter sees the bad attempt.
    pub fn process_challenge(
        &mut self,
        challenge: &Value,
        expected_code: &str,
        expected_host_id: &str,
        expected_hub_id: &str,
    ) -> Result<()> {
        let _ = expected_code; // keys were derived from self.hello's code
        if challenge.get("v").and_then(Value::as_u64) != Some(1)
            || challenge.get("op").and_then(Value::as_str) != Some("challenge")
        {
            return Err(LinkError::new(ErrorKind::Auth, "主机配对响应格式无效"));
        }
        let host_id = challenge
            .get("host_id")
            .and_then(Value::as_str)
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "主机配对响应缺少 host_id"))?;
        let hub_id = challenge
            .get("hub_id")
            .and_then(Value::as_str)
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "主机配对响应缺少 hub_id"))?;
        if (!expected_host_id.is_empty() && host_id != expected_host_id)
            || (!expected_hub_id.is_empty() && hub_id != expected_hub_id)
        {
            return Err(LinkError::new(
                ErrorKind::Auth,
                "主机响应中的 host_id/hub_id 与配对 URI 不一致",
            ));
        }
        if challenge.get("protocol").and_then(Value::as_u64) != Some(1)
            || challenge.get("lan_api").and_then(Value::as_u64) != Some(LAN_API as u64)
        {
            return Err(LinkError::config("主机配对协议版本不兼容"));
        }
        let pairing_id = challenge
            .get("pairing_id")
            .and_then(Value::as_str)
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "主机配对响应缺少 pairing_id"))?;
        let host_pake_b64 = challenge
            .get("pake")
            .and_then(Value::as_str)
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "主机配对响应缺少 pake"))?;
        let host_pake = crypto::base64url_decode(host_pake_b64)
            .filter(|bytes| bytes.len() == 33)
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "主机 PAKE 消息无效"))?;
        let spake = self
            .spake
            .take()
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "配对状态尚未初始化"))?;
        let shared = spake
            .finish(&host_pake)
            .map_err(|_| LinkError::new(ErrorKind::Auth, "配对码错误或 PAKE 校验失败"))?;
        let transcript = pair_transcript(
            host_id,
            hub_id,
            pairing_id,
            &self.guest_pake_b64,
            host_pake_b64,
            &self.guest_device_id,
            &self.guest_name,
        );
        let keys = crypto::derive_pair_keys(&shared, &transcript);
        let expected_confirm = crypto::confirm_mac(&keys.confirm, "host", &transcript);
        let supplied_confirm = challenge
            .get("confirm")
            .and_then(Value::as_str)
            .and_then(crypto::base64url_decode)
            .unwrap_or_default();
        self.pairing_id = Some(pairing_id.to_string());
        self.host_pake_b64 = Some(host_pake_b64.to_string());
        self.transcript = Some(transcript);
        if supplied_confirm.len() != expected_confirm.len()
            || !crypto::constant_time_eq(&supplied_confirm, &expected_confirm)
        {
            return Err(LinkError::new(
                ErrorKind::Auth,
                "配对码错误、配对窗口已关闭或主机身份校验失败",
            ));
        }
        self.keys = Some(keys);
        Ok(())
    }

    /// Build the Round-2 `confirm` request with the encrypted registration
    /// confirmation and a fresh client nonce.
    pub fn confirm_request(&self) -> Result<Value> {
        let keys = self
            .keys
            .as_ref()
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "配对确认状态缺失"))?;
        let pairing_id = self
            .pairing_id
            .as_deref()
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "配对会话缺失"))?;
        let transcript = self
            .transcript
            .as_deref()
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "配对摘要缺失"))?;
        let confirm =
            crypto::base64url_encode(&crypto::confirm_mac(&keys.confirm, "guest", transcript));
        let client_nonce = crypto::hex_encode(&crypto::random_bytes(16)?);
        let plaintext = serde_json::to_vec(&json!({
            "device_name": self.guest_name,
            "client_nonce": client_nonce,
            "guest_device_id": self.guest_device_id,
        }))
        .map_err(|err| LinkError::new(ErrorKind::Auth, format!("配对确认序列化失败：{err}")))?;
        let nonce: [u8; 12] = crypto::random_bytes(12)?
            .try_into()
            .map_err(|_| LinkError::new(ErrorKind::Fs, "随机数长度错误"))?;
        let sealed = crypto::aead_seal(&keys.aead, &nonce, transcript, &plaintext)?;
        Ok(json!({
            "v": 1,
            "op": "confirm",
            "pairing_id": pairing_id,
            "confirm": confirm,
            "nonce": crypto::base64url_encode(&nonce),
            "ciphertext": crypto::base64url_encode(&sealed),
        }))
    }

    /// Build a deliberately invalid confirmation after host-confirmation
    /// failed, so the host increments its failure counter. Contains no secrets.
    pub fn failure_confirm(&self) -> Option<Value> {
        let pairing_id = self.pairing_id.as_deref()?;
        Some(json!({
            "v": 1,
            "op": "confirm",
            "pairing_id": pairing_id,
            "confirm": crypto::base64url_encode(&[0u8; 32]),
            "nonce": crypto::base64url_encode(&[0u8; 12]),
            "ciphertext": crypto::base64url_encode(&[]),
        }))
    }

    /// Decrypt and validate the `paired` response. Host/hub ids must match the
    /// Round-1 challenge.
    pub fn process_paired(
        &self,
        response: &Value,
        expected_host_id: &str,
        expected_hub_id: &str,
        expected_app: &str,
    ) -> Result<PairedResponse> {
        let keys = self
            .keys
            .as_ref()
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "配对密钥缺失"))?;
        let transcript = self
            .transcript
            .as_deref()
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "配对摘要缺失"))?;
        if response.get("v").and_then(Value::as_u64) != Some(1)
            || response.get("op").and_then(Value::as_str) != Some("paired")
        {
            return Err(LinkError::new(ErrorKind::Auth, "主机配对成功响应格式无效"));
        }
        let nonce = response
            .get("nonce")
            .and_then(Value::as_str)
            .and_then(crypto::base64url_decode)
            .and_then(|bytes| <[u8; 12]>::try_from(bytes).ok())
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "主机配对响应 nonce 无效"))?;
        let ciphertext = response
            .get("ciphertext")
            .and_then(Value::as_str)
            .and_then(crypto::base64url_decode)
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "主机配对响应密文无效"))?;
        let plaintext = crypto::aead_open(&keys.aead, &nonce, transcript, &ciphertext)
            .ok_or_else(|| LinkError::new(ErrorKind::Auth, "主机配对响应无法解密"))?;
        let value: Value = serde_json::from_slice(&plaintext)
            .map_err(|_| LinkError::new(ErrorKind::Auth, "主机配对响应 JSON 无效"))?;
        let field = |name: &str| -> Result<String> {
            value
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| LinkError::new(ErrorKind::Auth, format!("主机配对响应缺少 {name}")))
        };
        let device_id = field("device_id")?;
        let token = field("token")?;
        let host_id = field("host_id")?;
        let hub_id = field("hub_id")?;
        let host_name = field("host_name")?;
        let app = field("app")?;
        if host_id != expected_host_id || hub_id != expected_hub_id {
            return Err(LinkError::new(
                ErrorKind::Auth,
                "主机配对响应中的 host_id/hub_id 与 Round 1 不一致",
            ));
        }
        if !expected_app.is_empty() && app != expected_app {
            return Err(LinkError::new(
                ErrorKind::Auth,
                "主机配对响应中的 app 不一致",
            ));
        }
        if !device_id.starts_with("dev_") || device_id.len() < 5 || token.is_empty() {
            return Err(LinkError::new(
                ErrorKind::Auth,
                "主机签发的设备凭据格式无效",
            ));
        }
        if value.get("protocol").and_then(Value::as_u64) != Some(1)
            || value.get("lan_api").and_then(Value::as_u64) != Some(LAN_API as u64)
        {
            return Err(LinkError::config("主机配对协议版本不兼容"));
        }
        Ok(PairedResponse {
            device_id,
            token,
            host_id,
            hub_id,
            host_name,
            app,
        })
    }
}

/// Validate an optional `--storage-id` value against the same id grammar used
/// by config entries.
pub fn validate_storage_id(id: &str) -> bool {
    let ok = !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        && id
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric());
    ok && validate_segment(id).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::identity::HostIdentity;
    use crate::util::unique_suffix;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("linksave-lan-pair-{tag}-{}", unique_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn codes_normalize_and_format() {
        for input in [
            "ABCD-EFGH",
            "abcd efgh".replace(' ', "").as_str(),
            "Abcd-Efgh",
        ] {
            assert_eq!(normalize_pair_code(input).as_deref(), Some("ABCDEFGH"));
        }
        assert_eq!(format_pair_code("ABCDEFGH"), "ABCD-EFGH");
        assert!(normalize_pair_code("ABCD-EFG").is_none());
        assert!(normalize_pair_code("ABCD-EFGI").is_none());
        assert!(normalize_pair_code("ABCD-EFG0").is_none());
    }

    #[test]
    fn pairing_roundtrip_registers_device_and_binds_ids() {
        let dir = temp_dir("roundtrip");
        let info = HostIdentity::load_or_create(&dir).unwrap();
        let registry = Registry::load(&dir).unwrap();
        let window = PairingWindow::new(300, false).unwrap();
        let code = window.display_code().unwrap();
        let peer: IpAddr = "127.0.0.1".parse().unwrap();
        let host_id = info.host_id.clone();
        let hub_id = "hub_0123456789abcdef0123456789abcdef";
        let mut guest = GuestPairState::new("guest-device", "B 的掌机").unwrap();
        let hello = guest.hello(&code).unwrap();
        let challenge = window
            .handle_hello(&hello, peer, &host_id, hub_id, "A 的掌机", "linksave", 0)
            .unwrap();
        guest
            .process_challenge(&challenge, &code, &host_id, hub_id)
            .unwrap();
        let confirm = guest.confirm_request().unwrap();
        let (paired_json, record) = window
            .handle_confirm(
                &confirm,
                &registry,
                &host_id,
                hub_id,
                "A 的掌机",
                "linksave",
            )
            .unwrap();
        let paired = guest
            .process_paired(&paired_json, &host_id, hub_id, "linksave")
            .unwrap();
        assert_eq!(record.device_id, paired.device_id);
        assert!(registry.authenticate(&paired.token).unwrap().is_some());
        // The pairing id is single-use.
        assert!(window
            .handle_confirm(
                &confirm,
                &registry,
                &host_id,
                hub_id,
                "A 的掌机",
                "linksave"
            )
            .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_code_never_registers_and_five_failures_close_window() {
        let dir = temp_dir("wrong");
        let info = HostIdentity::load_or_create(&dir).unwrap();
        let registry = Registry::load(&dir).unwrap();
        let window = PairingWindow::new(300, false).unwrap();
        let code = window.display_code().unwrap();
        let wrong = "ABCD-EFGH"; // canonical only if by chance equal; generate a different one below
        let wrong = if normalize_pair_code(wrong) == normalize_pair_code(&code) {
            "WXYZ-2345"
        } else {
            wrong
        };
        let peer: IpAddr = "127.0.0.1".parse().unwrap();
        for _ in 0..4 {
            let mut guest = GuestPairState::new("guest", "B").unwrap();
            let hello = guest.hello(&wrong).unwrap();
            let challenge = window
                .handle_hello(&hello, peer, &info.host_id, "hub_test", "A", "linksave", 0)
                .unwrap();
            let err = guest
                .process_challenge(&challenge, wrong, &info.host_id, "hub_test")
                .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Auth);
            let failure = guest.failure_confirm().unwrap();
            assert!(window
                .handle_confirm(
                    &failure,
                    &registry,
                    &info.host_id,
                    "hub_test",
                    "A",
                    "linksave"
                )
                .is_err());
        }
        assert!(window.is_open());
        let mut guest = GuestPairState::new("guest", "B").unwrap();
        let hello = guest.hello(&wrong).unwrap();
        let challenge = window
            .handle_hello(&hello, peer, &info.host_id, "hub_test", "A", "linksave", 0)
            .unwrap();
        assert!(guest
            .process_challenge(&challenge, wrong, &info.host_id, "hub_test")
            .is_err());
        let failure = guest.failure_confirm().unwrap();
        let _ = window.handle_confirm(
            &failure,
            &registry,
            &info.host_id,
            "hub_test",
            "A",
            "linksave",
        );
        assert!(!window.is_open());
        assert!(registry.snapshot().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
