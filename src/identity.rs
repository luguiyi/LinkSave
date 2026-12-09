//! Caller-injected runtime identity: `User-Agent`, device model and the
//! `meta.json` build marker.
//!
//! LinkSave ships with a neutral default identity (`linksave/<version>`; the
//! historical `LINKSLOT_DEVICE_*` env names are still accepted). A different
//! frontend can inject its own identity instead:
//!
//! - `--user-agent <STRING>` / `LINKSAVE_USER_AGENT` for the WebDAV header;
//! - `LINKSAVE_DEVICE_TARGET` / `LINKSAVE_DEVICE_MODEL` for the device id
//!   prefix (the legacy `LINKSLOT_DEVICE_*` names still work);
//! - `LINKSAVE_META_BUILD` / `LINKSAVE_META_FORK` for the optional `slot`
//!   marker written into the cloud `meta.json` (legacy
//!   `LINKSLOT_SLOT_BUILD` / `LINKSLOT_SLOT_FORK` still work).
//!
//! Everything here is *optional*: with no override and no environment the
//! neutral default (`linksave/<version>`) is used.

use std::cell::RefCell;

/// Environment variable that overrides the WebDAV `User-Agent`.
pub const USER_AGENT_ENV: &str = "LINKSAVE_USER_AGENT";
/// New names for the device identity overrides.
pub const DEVICE_TARGET_ENV: &str = "LINKSAVE_DEVICE_TARGET";
pub const DEVICE_MODEL_ENV: &str = "LINKSAVE_DEVICE_MODEL";
/// New names for the optional cloud `meta.json` build marker.
pub const META_BUILD_ENV: &str = "LINKSAVE_META_BUILD";
pub const META_FORK_ENV: &str = "LINKSAVE_META_FORK";

/// Historical `User-Agent`; kept as the default so a server-side allowlist or
/// log parser written for linkSlot keeps working.
const DEFAULT_USER_AGENT: &str = concat!("linksave/", env!("CARGO_PKG_VERSION"));
const LEGACY_DEVICE_TARGET_ENV: &str = "LINKSLOT_DEVICE_TARGET";
const LEGACY_DEVICE_MODEL_ENV: &str = "LINKSLOT_DEVICE_MODEL";
const LEGACY_META_BUILD_ENV: &str = "LINKSLOT_SLOT_BUILD";
const LEGACY_META_FORK_ENV: &str = "LINKSLOT_SLOT_FORK";

thread_local! {
    /// `--user-agent` for the current invocation; `None` means "use env/config/default".
    static USER_AGENT: RefCell<Option<String>> = RefCell::new(None);
    /// `[identity] user_agent` from the loaded config; `None` means "not set".
    static CONFIG_USER_AGENT: RefCell<Option<String>> = RefCell::new(None);
}

/// Install (or clear) the `--user-agent` override for the current thread.
pub fn install(user_agent: Option<String>) {
    USER_AGENT.with(|cell| *cell.borrow_mut() = user_agent);
}

/// Install (or clear) the config-file User-Agent for the current thread.
///
/// `Config::load` calls this; it ranks below the CLI flag and environment but
/// above the historical default.
pub fn install_config_user_agent(user_agent: Option<String>) {
    CONFIG_USER_AGENT.with(|cell| *cell.borrow_mut() = user_agent);
}

/// Effective `User-Agent`: CLI > env > config > legacy default. Control
/// characters are stripped so a caller value can never inject HTTP headers.
pub fn user_agent() -> String {
    let value = USER_AGENT
        .with(|cell| cell.borrow().clone())
        .or_else(|| env_value(USER_AGENT_ENV))
        .or_else(|| CONFIG_USER_AGENT.with(|cell| cell.borrow().clone()))
        .unwrap_or_else(|| DEFAULT_USER_AGENT.to_string());
    let cleaned = sanitize(&value);
    if cleaned.is_empty() {
        DEFAULT_USER_AGENT.to_string()
    } else {
        cleaned
    }
}

/// Device identity overrides: `Some((target, model))` when the caller set at
/// least one of `LINKSAVE_DEVICE_TARGET` / `LINKSAVE_DEVICE_MODEL` (or the
/// legacy `LINKSLOT_DEVICE_*` names).
pub fn device_env() -> Option<(Option<String>, Option<String>)> {
    let target = env_value(DEVICE_TARGET_ENV).or_else(|| env_value(LEGACY_DEVICE_TARGET_ENV));
    let model = env_value(DEVICE_MODEL_ENV).or_else(|| env_value(LEGACY_DEVICE_MODEL_ENV));
    if target.is_none() && model.is_none() {
        None
    } else {
        Some((target, model))
    }
}

/// Optional build marker for the cloud `meta.json` `slot` field.
pub fn meta_build() -> Option<String> {
    env_value(META_BUILD_ENV).or_else(|| env_value(LEGACY_META_BUILD_ENV))
}

/// Optional fork/branch marker for the cloud `meta.json` `slot` field.
pub fn meta_fork() -> Option<String> {
    env_value(META_FORK_ENV).or_else(|| env_value(LEGACY_META_FORK_ENV))
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Drop control characters (CR/LF included) and surrounding whitespace.
fn sanitize(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_user_agent_is_the_historical_one() {
        install(None);
        assert!(user_agent().starts_with("linksave/"));
    }

    #[test]
    fn an_installed_user_agent_wins_and_resets() {
        install(Some("MyApp/7.1".to_string()));
        assert_eq!(user_agent(), "MyApp/7.1");
        install(None);
        assert!(user_agent().starts_with("linksave/"));
    }

    #[test]
    fn control_characters_never_reach_the_header() {
        install(Some("Bad\r\nInjected: 1".to_string()));
        let agent = user_agent();
        assert!(!agent.contains('\r'));
        assert!(!agent.contains('\n'));
        assert!(agent.starts_with("Bad"));
        install(None);
    }

    #[test]
    fn an_empty_user_agent_falls_back_to_the_default() {
        install(Some("   ".to_string()));
        assert!(user_agent().starts_with("linksave/"));
        install(None);
    }

    #[test]
    fn device_overrides_are_unset_without_environment() {
        // The test process does not set LINKSAVE_/LINKSLOT_DEVICE_* on CI.
        if std::env::var_os(DEVICE_TARGET_ENV).is_none()
            && std::env::var_os(DEVICE_MODEL_ENV).is_none()
            && std::env::var_os(LEGACY_DEVICE_TARGET_ENV).is_none()
            && std::env::var_os(LEGACY_DEVICE_MODEL_ENV).is_none()
        {
            assert!(device_env().is_none());
        }
    }
}
