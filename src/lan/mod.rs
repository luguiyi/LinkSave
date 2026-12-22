//! LinkSave LAN Sync (`lan-sync` feature).
//!
//! A single LinkSave CLI process can host a LAN-only, single-library HTTPS
//! object endpoint (`linksave lan host`) backed by `<data-dir>/Lan/hub/`, while
//! guests pair once (`linksave lan join`) and then use the ordinary sync engine
//! through a pinned-TLS `LanStorage` adapter.
//!
//! This module is compiled only with the optional `lan-sync` feature, which
//! also enables `tls-rustls`. The `linksave-server` Go code is deliberately not
//! involved and remains unchanged.

pub mod commands;
pub mod crypto;
pub mod discovery;
pub mod hub;
pub mod identity;
pub mod pairing;
pub mod paths;
pub mod registry;
pub mod server;
pub mod storage;
pub mod tx;

pub const LAN_API: u32 = 1;
pub const LAN_SERVICE: &str = "linksave-lan";
pub const DEFAULT_PORT: u16 = 47800;
pub const DEFAULT_PAIR_WINDOW_SECS: u64 = 300;
pub const DEFAULT_MAX_BODY: u64 = 64 * 1024 * 1024;
pub const MIN_MAX_BODY: u64 = 1024 * 1024;
pub const MAX_MAX_BODY: u64 = 1024 * 1024 * 1024;
pub const MAX_DEVICES: usize = 16;
pub const LEASE_TTL_SECS: u64 = 300;
pub const PAIR_MAX_FAILURES: u32 = 5;

/// Minimal API error returned by the LAN host handlers.
#[derive(Clone, Debug)]
pub struct ApiError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        ApiError {
            status,
            code,
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(400, "bad_request", message)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(401, "unauthorized", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, "not_found", message)
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(409, code, message)
    }

    pub fn too_large() -> Self {
        Self::new(
            413,
            "body_too_large",
            "request body exceeds the configured limit",
        )
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new(500, "io", message)
    }

    pub fn integrity(message: impl Into<String>) -> Self {
        Self::new(500, "integrity", message)
    }
}
