//! `config.toml` loading, validation, template generation and device identity.
//!
//! Location: `<root>/linksave/Config/config.toml` by default, or
//! `<data-dir>/Config/config.toml` after `--data-dir` (an explicit `--config`
//! still wins). The password is taken from `LINKSLOT_WEBDAV_PASSWORD` when the
//! variable is set (even to an empty string), which keeps secrets off the FAT
//! card when desired.
//!
//! A missing config is a configuration error (exit 3) that points at
//! `linksave config init`; the CLI never silently creates a config that could
//! look like it holds credentials.

use std::path::{Path, PathBuf};

use crate::device::DeviceInfo;
use serde::{Deserialize, Serialize};

use crate::error::{fs_error, LinkError, Result};
use crate::hash;
use crate::paths;
use crate::store;
use crate::webdav::Endpoint;

pub const STORAGES_FILE: &str = "storages.toml";
/// Password environment override, legacy linkSlot name.
pub const PASSWORD_ENV: &str = "LINKSLOT_WEBDAV_PASSWORD";
/// Password environment override, neutral name (wins over [`PASSWORD_ENV`]).
pub const PASSWORD_ENV_NEUTRAL: &str = "LINKSAVE_WEBDAV_PASSWORD";
/// Per-device token override for `kind = "lan"` entries.
pub const LAN_TOKEN_ENV: &str = "LINKSAVE_LAN_TOKEN";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WebDavConfig {
    pub url: String,
    /// Backend kind (`webdav`, `http`, `s3` or `lan`); empty means `webdav`.
    pub kind: String,
    /// Cloud `layout.json` app name; empty = build default.
    pub app: String,
    pub remote_root: String,
    pub username: String,
    pub password: String,
    pub ca_cert: String,
    pub insecure: bool,
    /// S3-compatible object storage settings (only used when `kind = "s3"`).
    pub s3_bucket: String,
    pub s3_region: String,
    pub s3_access_key: String,
    pub s3_secret_key: String,
    pub s3_session_token: String,
    pub s3_path_style: String,
    /// LAN logical target identity and TLS pin (only used when `kind = "lan"`).
    pub lan_host_id: String,
    pub lan_hub_id: String,
    pub lan_spki_sha256: String,
}

impl Default for WebDavConfig {
    fn default() -> Self {
        WebDavConfig {
            url: String::new(),
            kind: String::new(),
            app: String::new(),
            remote_root: "/linkSlot".to_string(),
            username: String::new(),
            password: String::new(),
            ca_cert: String::new(),
            insecure: false,
            s3_bucket: String::new(),
            s3_region: String::new(),
            s3_access_key: String::new(),
            s3_secret_key: String::new(),
            s3_session_token: String::new(),
            s3_path_style: String::new(),
            lan_host_id: String::new(),
            lan_hub_id: String::new(),
            lan_spki_sha256: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageFile {
    pub active: String,
    pub storage: Vec<StorageConfig>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    pub id: String,
    pub name: String,
    pub kind: String,
    /// Cloud `layout.json` app name; empty = build default.
    pub app: String,
    pub url: String,
    pub remote_root: String,
    pub username: String,
    pub password: String,
    pub ca_cert: String,
    pub insecure: bool,
    /// S3-compatible object storage settings (only used when `kind = "s3"`).
    pub s3_bucket: String,
    pub s3_region: String,
    pub s3_access_key: String,
    pub s3_secret_key: String,
    pub s3_session_token: String,
    pub s3_path_style: String,
    /// LAN logical target identity and TLS pin (only used when `kind = "lan"`).
    pub lan_host_id: String,
    pub lan_hub_id: String,
    pub lan_spki_sha256: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    pub id: String,
}

/// `[profile]`: which frontend profile the CLI should use by default.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileConfig {
    /// Built-in name (`linkslot`/`generic`) or a profile file path.
    pub default: String,
    /// Profile file path; wins over `default` when set.
    pub path: String,
}

/// `[identity]`: optional User-Agent override.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IdentityConfig {
    pub user_agent: String,
}

/// `[log]`: persistent log file/level (CLI flags and environment still win).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    /// Log file path; relative paths are resolved against `<data-dir>`.
    pub file: String,
    /// `error`/`warn`/`info`/`debug`; empty means "legacy default".
    pub level: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncConfig {
    pub timeout_secs: u64,
    pub retries: u32,
    pub keep_remote: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        SyncConfig {
            timeout_secs: 20,
            retries: 2,
            keep_remote: false,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfigFile {
    pub webdav: WebDavConfig,
    /// Explicit sync methods in the main config (`[[storage]]`).
    pub storage: Vec<StorageConfig>,
    /// Id of the entry in `storage` to use; empty when only `[webdav]` exists.
    pub active: String,
    pub device: DeviceConfig,
    pub sync: SyncConfig,
    pub profile: ProfileConfig,
    pub identity: IdentityConfig,
    pub log: LogConfig,
}

/// Partial view used before the full config is loaded (reporters, the
/// pre-parse profile lookup). Unknown keys are ignored and a broken file is
/// treated as empty; the command that actually needs the config reports it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ConfigSections {
    pub profile: ProfileConfig,
    pub identity: IdentityConfig,
    pub log: LogConfig,
}

impl ConfigSections {
    /// Effective profile spec: `[profile] path` (resolved against the config
    /// directory) wins over `[profile] default`.
    pub fn profile_spec(&self, config_dir: &Path) -> Option<String> {
        let path = self.profile.path.trim();
        if !path.is_empty() {
            let path = Path::new(path);
            let resolved = if path.is_absolute() {
                path.to_path_buf()
            } else {
                config_dir.join(path)
            };
            return Some(resolved.to_string_lossy().into_owned());
        }
        let default = self.profile.default.trim();
        (!default.is_empty()).then(|| default.to_string())
    }
}

/// Read only the optional frontend sections (`[profile]`, `[identity]`,
/// `[log]`) without validating the WebDAV part.
pub fn read_sections(root: &Path, explicit: Option<&Path>) -> ConfigSections {
    let path = match explicit {
        Some(path) => path.to_path_buf(),
        None => paths::config_file(root),
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return ConfigSections::default();
    };
    toml::from_str(&text).unwrap_or_default()
}

/// Loaded + validated configuration, remembering where it came from.
#[derive(Clone, Debug)]
pub struct Config {
    pub file: ConfigFile,
    pub path: PathBuf,
    endpoint: Endpoint,
}

impl Config {
    pub fn webdav(&self) -> &WebDavConfig {
        &self.file.webdav
    }

    /// Effective cloud `layout.json` app name (empty config = build default).
    pub fn app(&self) -> String {
        let app = self.file.webdav.app.trim();
        if app.is_empty() {
            crate::layout::DEFAULT_APP.to_string()
        } else {
            app.to_string()
        }
    }

    pub fn sync_cfg(&self) -> &SyncConfig {
        &self.file.sync
    }

    pub fn device(&self) -> &DeviceConfig {
        &self.file.device
    }

    pub fn profile_cfg(&self) -> &ProfileConfig {
        &self.file.profile
    }

    pub fn identity_cfg(&self) -> &IdentityConfig {
        &self.file.identity
    }

    pub fn log_cfg(&self) -> &LogConfig {
        &self.file.log
    }

    /// Configured User-Agent, if any (trimmed, empty = not set).
    pub fn config_user_agent(&self) -> Option<String> {
        let value = self.file.identity.user_agent.trim();
        (!value.is_empty()).then(|| value.to_string())
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn remote_root_segments(&self) -> Vec<String> {
        split_remote_root(&self.file.webdav.remote_root)
    }

    pub fn remote_ref(&self) -> (String, String) {
        (
            self.file.webdav.url.clone(),
            self.file.webdav.remote_root.clone(),
        )
    }

    /// Every configured sync method, not filtered or validated: callers decide
    /// which `kind`s they handle.
    ///
    /// The active entry always reflects `self.file.webdav` (which already
    /// includes the environment password override); the other entries keep
    /// their configured values. Without a storage list this is a single
    /// synthetic `default` entry built from the legacy `[webdav]` section.
    pub fn all_storages(&self) -> Vec<StorageConfig> {
        if self.file.storage.is_empty() {
            return vec![self.default_storage()];
        }
        let active = self.file.active.trim();
        self.file
            .storage
            .iter()
            .map(|entry| {
                let mut storage = entry.clone();
                if entry.id == active {
                    let webdav = &self.file.webdav;
                    storage.url = webdav.url.clone();
                    storage.kind = webdav.kind.clone();
                    storage.app = webdav.app.clone();
                    storage.remote_root = webdav.remote_root.clone();
                    storage.username = webdav.username.clone();
                    storage.password = webdav.password.clone();
                    storage.ca_cert = webdav.ca_cert.clone();
                    storage.insecure = webdav.insecure;
                    storage.s3_bucket = webdav.s3_bucket.clone();
                    storage.s3_region = webdav.s3_region.clone();
                    storage.s3_access_key = webdav.s3_access_key.clone();
                    storage.s3_secret_key = webdav.s3_secret_key.clone();
                    storage.s3_session_token = webdav.s3_session_token.clone();
                    storage.s3_path_style = webdav.s3_path_style.clone();
                    storage.lan_host_id = webdav.lan_host_id.clone();
                    storage.lan_hub_id = webdav.lan_hub_id.clone();
                    storage.lan_spki_sha256 = webdav.lan_spki_sha256.clone();
                }
                storage
            })
            .collect()
    }

    /// Id of the active sync method (`default` when no storage list is present).
    pub fn active_storage_id(&self) -> String {
        if self.file.storage.is_empty() {
            "default".to_string()
        } else {
            self.file.active.clone()
        }
    }

    /// Effective backend kind of the active storage (`webdav` when unset).
    pub fn active_storage_kind(&self) -> &str {
        if self.file.storage.is_empty() {
            let kind = self.file.webdav.kind.trim();
            return if kind.is_empty() { "webdav" } else { kind };
        }
        self.file
            .storage
            .iter()
            .find(|entry| entry.id == self.file.active)
            .map(|entry| {
                if entry.kind.trim().is_empty() {
                    "webdav"
                } else {
                    entry.kind.as_str()
                }
            })
            .unwrap_or("webdav")
    }

    /// Logical remote identity for target-scoped caches. Empty for cloud
    /// storage kinds; `lan:v1:<host_id>:<hub_id>` for LAN entries.
    pub fn target_id(&self) -> String {
        if self.active_storage_kind() == "lan" {
            format!(
                "lan:v1:{}:{}",
                self.file.webdav.lan_host_id.trim(),
                self.file.webdav.lan_hub_id.trim()
            )
        } else {
            String::new()
        }
    }

    /// Where the legacy named-profile sidecar lives (next to `config.toml`).
    pub fn storages_path(&self) -> PathBuf {
        self.path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(STORAGES_FILE)
    }

    fn default_storage(&self) -> StorageConfig {
        webdav_to_storage(&self.file.webdav, "default", "默认")
    }

    /// Return a copy selecting another configured storage id.
    pub fn with_active_storage(&self, id: &str) -> Result<Config> {
        let id = id.trim();
        if id.is_empty() {
            return Err(LinkError::config("--storage 不能为空"));
        }
        if self.file.storage.is_empty() {
            if id == "default" {
                return Ok(self.clone());
            }
            return Err(LinkError::config(format!("同步方式「{id}」不存在")));
        }
        let entry = self
            .file
            .storage
            .iter()
            .find(|entry| entry.id == id)
            .cloned()
            .ok_or_else(|| LinkError::config(format!("同步方式「{id}」不存在")))?;
        let kind = entry.kind.trim();
        if !kind.is_empty() && kind != "webdav" && kind != "http" && kind != "s3" && kind != "lan" {
            return Err(LinkError::config(format!(
                "同步方式「{}」的 kind=\"{}\" 暂不支持（支持 webdav/http/s3/lan）",
                entry.name, entry.kind
            )));
        }
        if kind == "lan" && !cfg!(feature = "lan-sync") {
            return Err(LinkError::config(
                "同步方式 kind=\"lan\" 需要启用 lan-sync 的发行构建（tls-rustls）",
            ));
        }
        let endpoint = Endpoint::parse(&entry.url)?;
        let mut file = self.file.clone();
        file.active = id.to_string();
        file.webdav = storage_to_webdav(&entry);
        let mut config = Config {
            file,
            path: self.path.clone(),
            endpoint,
        };
        config.validate()?;
        Ok(config)
    }

    /// Warnings to show once after loading (never include the password).
    pub fn warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.endpoint.tls && self.file.webdav.insecure {
            out.push("webdav.insecure=true，已禁用 TLS 证书校验，仅用于调试".to_string());
        }
        if !self.endpoint.tls {
            out.push("同步方式未使用 HTTPS，仅建议在可信局域网内调试".to_string());
        }
        if self.file.webdav.kind.trim() == "s3"
            && (!self.file.webdav.username.is_empty() || !self.file.webdav.password.is_empty())
        {
            out.push(
                "kind=s3 时 username/password 不参与鉴权，请改用 s3_access_key/s3_secret_key"
                    .to_string(),
            );
        }
        out
    }

    /// Load and validate `<data-dir>/Config/config.toml` (or `explicit`).
    pub fn load(root: &Path, explicit: Option<&Path>) -> Result<Config> {
        let path = match explicit {
            Some(path) => path.to_path_buf(),
            None => paths::config_file(root),
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(LinkError::config(format!(
                    "未找到配置文件 {}；可运行 `linksave config init --root {}` 生成模板后编辑",
                    path.display(),
                    root.display()
                )));
            }
            Err(err) => return Err(fs_error(format!("无法读取 {}", path.display()), err)),
        };
        let mut file: ConfigFile = toml::from_str(&text).map_err(|err| {
            LinkError::config(format!("配置文件 {} 解析失败：{err}", path.display()))
        })?;
        apply_storage_file(&mut file, &path)?;
        apply_env_overrides(&mut file, |name| std::env::var(name).ok());
        let mut config = Config {
            file,
            path,
            endpoint: Endpoint::parse("http://placeholder.invalid").expect("placeholder url"),
        };
        config.validate()?;
        crate::identity::install_config_user_agent(config.config_user_agent());
        Ok(config)
    }

    /// Load the configuration for a `mods run` manual job.
    ///
    /// Manual mods (for example a LAN peer such as GBAStation) do not need a
    /// configured WebDAV endpoint, so a missing file and an empty
    /// `webdav.url` are both allowed. Everything else (sync/wifi limits, CA
    /// path, storages sidecar) keeps the normal validation.
    pub fn load_for_mods(root: &Path, explicit: Option<&Path>) -> Result<Config> {
        let path = match explicit {
            Some(path) => path.to_path_buf(),
            None => paths::config_file(root),
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(fs_error(format!("无法读取 {}", path.display()), err)),
        };
        let mut file: ConfigFile = if text.trim().is_empty() {
            ConfigFile::default()
        } else {
            toml::from_str(&text).map_err(|err| {
                LinkError::config(format!("配置文件 {} 解析失败：{err}", path.display()))
            })?
        };
        apply_storage_file(&mut file, &path)?;
        apply_env_overrides(&mut file, |name| std::env::var(name).ok());
        let mut config = Config {
            file,
            path,
            endpoint: Endpoint::parse("http://placeholder.invalid").expect("placeholder url"),
        };
        config.validate_for_mods()?;
        crate::identity::install_config_user_agent(config.config_user_agent());
        Ok(config)
    }

    /// Build a `Config` from an already-parsed file (tests and callers that
    /// keep the TOML in memory). `path` is only used for messages/logs.
    pub fn from_file(file: ConfigFile, path: PathBuf) -> Result<Config> {
        let mut config = Config {
            file,
            path,
            endpoint: Endpoint::parse("http://placeholder.invalid").expect("placeholder url"),
        };
        config.validate()?;
        Ok(config)
    }

    /// Validate fields and build derived values (endpoint, normalized root).
    pub fn validate(&mut self) -> Result<()> {
        let kind = self.file.webdav.kind.trim();
        if !kind.is_empty() && kind != "webdav" && kind != "http" && kind != "s3" && kind != "lan" {
            return Err(LinkError::config(format!(
                "配置错误：同步方式 kind=\"{kind}\" 暂不支持（支持 webdav/http/s3/lan）"
            )));
        }
        let url = self.file.webdav.url.trim().to_string();
        if url.is_empty() {
            return Err(LinkError::config(if kind == "s3" {
                "配置错误：s3 的 url（endpoint）不能为空"
            } else if kind == "lan" {
                "配置错误：lan 的 url 不能为空"
            } else {
                "配置错误：webdav.url 不能为空"
            }));
        }
        if kind == "lan" {
            self.apply_lan_endpoint(&url)?;
        } else if kind == "s3" {
            self.apply_s3_endpoint(&url)?;
        } else {
            self.apply_webdav_endpoint(&url)?;
        }
        self.validate_preferences()?;
        self.validate_limits_and_ca()?;
        crate::layout::install_app(Some(self.app()));
        Ok(())
    }

    /// Validate `kind = "lan"`: mandatory HTTPS IPv4 `/v1` endpoint, empty
    /// `remote_root`, no insecure/CA overrides and a complete pinned identity.
    fn apply_lan_endpoint(&mut self, url: &str) -> Result<()> {
        if !cfg!(feature = "lan-sync") {
            return Err(LinkError::config(
                "配置错误：本构建不支持 LAN 同步（未启用 lan-sync feature）；请使用带 tls-rustls/lan-sync 的发行构建",
            ));
        }
        let endpoint = Endpoint::parse(url)
            .map_err(|err| LinkError::config(format!("配置错误：lan.url {}", err.message())))?;
        if !endpoint.tls {
            return Err(LinkError::config(
                "配置错误：lan.url 必须使用 https://（LAN 禁止明文 HTTP）",
            ));
        }
        if endpoint.host.parse::<std::net::Ipv4Addr>().is_err() {
            return Err(LinkError::config(
                "配置错误：lan.url 的主机必须是 IPv4 字面量（例如 https://192.168.1.23:47800/v1）",
            ));
        }
        if endpoint.base_path != "/v1" {
            return Err(LinkError::config(
                "配置错误：lan.url 路径必须是 /v1（例如 https://192.168.1.23:47800/v1）",
            ));
        }
        if !url_has_explicit_port(url) {
            return Err(LinkError::config(
                "配置错误：lan.url 必须显式包含端口（https://<ip>:<port>/v1）",
            ));
        }
        let webdav = &self.file.webdav;
        if !webdav.remote_root.trim().is_empty() {
            return Err(LinkError::config(
                "配置错误：kind=lan 的 remote_root 必须为空字符串",
            ));
        }
        if webdav.insecure {
            return Err(LinkError::config(
                "配置错误：kind=lan 禁止 insecure=true（必须固定主机 SPKI）",
            ));
        }
        if !webdav.ca_cert.trim().is_empty() {
            return Err(LinkError::config(
                "配置错误：kind=lan 的 ca_cert 必须为空（信任锚是 lan_spki_sha256）",
            ));
        }
        let host_id = webdav.lan_host_id.trim();
        if !host_id.starts_with("lh_") || host_id.len() < 4 || host_id.chars().any(char::is_control)
        {
            return Err(LinkError::config(
                "配置错误：kind=lan 需要有效的 lan_host_id（lh_...）",
            ));
        }
        let hub_id = webdav.lan_hub_id.trim();
        if !hub_id.starts_with("hub_") || hub_id.len() < 5 || hub_id.chars().any(char::is_control) {
            return Err(LinkError::config(
                "配置错误：kind=lan 需要有效的 lan_hub_id（hub_...）",
            ));
        }
        let pin = webdav.lan_spki_sha256.trim();
        if pin.len() != 64
            || pin.is_empty()
            || !pin
                .chars()
                .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase())
        {
            return Err(LinkError::config(
                "配置错误：kind=lan 需要 64 位小写 hex 的 lan_spki_sha256",
            ));
        }
        let username = webdav.username.trim();
        if !username.starts_with("dev_")
            || username.len() < 5
            || username.chars().any(char::is_control)
        {
            return Err(LinkError::config(
                "配置错误：kind=lan 需要 lan join 分配的 username（dev_...）",
            ));
        }
        if webdav.password.is_empty() || webdav.password.chars().any(char::is_control) {
            return Err(LinkError::config(
                "配置错误：kind=lan 缺少设备 token（password 或 LINKSAVE_LAN_TOKEN）",
            ));
        }
        if webdav.app.trim().is_empty() {
            return Err(LinkError::config(
                "配置错误：kind=lan 需要与 hub 一致的 app（由 lan join 写入）",
            ));
        }
        self.file.webdav.url = url.to_string();
        self.file.webdav.remote_root = String::new();
        self.endpoint = endpoint;
        Ok(())
    }

    /// Lenient variant used by `mods run`: an empty/missing `[webdav]` is fine
    /// because a manual mod may only talk to a LAN peer from its own config.
    pub fn validate_for_mods(&mut self) -> Result<()> {
        let url = self.file.webdav.url.trim().to_string();
        if !url.is_empty() {
            self.apply_webdav_endpoint(&url)?;
        }
        self.validate_preferences()?;
        self.validate_limits_and_ca()
    }

    /// Validate the optional frontend sections; they never affect sync safety.
    fn validate_preferences(&self) -> Result<()> {
        let level = self.file.log.level.trim();
        if !level.is_empty() && crate::output::LogLevel::parse(level).is_none() {
            return Err(LinkError::config(
                "配置错误：log.level 必须是 error/warn/info/debug",
            ));
        }
        let file = self.file.log.file.trim();
        if file.chars().any(char::is_control) {
            return Err(LinkError::config("配置错误：log.file 含控制字符"));
        }
        let user_agent = self.file.identity.user_agent.trim();
        if user_agent.chars().any(char::is_control) {
            return Err(LinkError::config(
                "配置错误：identity.user_agent 含控制字符",
            ));
        }
        if !valid_layout_app(self.file.webdav.app.trim()) {
            return Err(LinkError::config(
                "配置错误：webdav.app 必须是 1–64 个非控制字符",
            ));
        }
        for (label, value) in [
            ("profile.default", self.file.profile.default.trim()),
            ("profile.path", self.file.profile.path.trim()),
        ] {
            if value.chars().any(char::is_control) {
                return Err(LinkError::config(format!("配置错误：{label} 含控制字符")));
            }
        }
        Ok(())
    }

    fn apply_webdav_endpoint(&mut self, url: &str) -> Result<()> {
        let endpoint = Endpoint::parse(url)
            .map_err(|err| LinkError::config(format!("配置错误：webdav.url {}", err.message())))?;
        if endpoint.tls && !cfg!(feature = "tls-rustls") {
            return Err(LinkError::config(
                "配置错误：本构建不支持 HTTPS（未启用 tls-rustls feature）；请改用 http:// 或使用设备发行版",
            ));
        }
        let remote_root =
            normalize_remote_root(&self.file.webdav.remote_root).map_err(|message| {
                LinkError::config(format!("配置错误：webdav.remote_root {message}"))
            })?;
        if self.file.webdav.username.is_empty() && !self.file.webdav.password.is_empty() {
            return Err(LinkError::config(
                "配置错误：webdav.password 已设置但 webdav.username 为空",
            ));
        }
        self.file.webdav.url = url.to_string();
        self.file.webdav.remote_root = remote_root;
        self.endpoint = endpoint;
        Ok(())
    }

    /// Validate `kind = "s3"`: endpoint, bucket/region/credentials and the
    /// shared key prefix (`remote_root`). WebDAV username/password are unused
    /// by S3 (and never sent as S3 credentials).
    fn apply_s3_endpoint(&mut self, url: &str) -> Result<()> {
        let webdav = &self.file.webdav;
        let (endpoint, remote_root) = crate::s3::validate_fields(
            url,
            &webdav.remote_root,
            &webdav.s3_bucket,
            &webdav.s3_region,
            &webdav.s3_access_key,
            &webdav.s3_secret_key,
            &webdav.s3_session_token,
            &webdav.s3_path_style,
        )?;
        if endpoint.tls && !cfg!(feature = "tls-rustls") {
            return Err(LinkError::config(
                "配置错误：本构建不支持 HTTPS（未启用 tls-rustls feature）；请改用 http:// 或使用设备发行版",
            ));
        }
        self.file.webdav.url = url.to_string();
        self.file.webdav.remote_root = remote_root;
        self.endpoint = endpoint;
        Ok(())
    }

    fn validate_limits_and_ca(&mut self) -> Result<()> {
        let timeout = self.file.sync.timeout_secs;
        if timeout == 0 || timeout > 600 {
            return Err(LinkError::config(
                "配置错误：sync.timeout_secs 必须在 1..=600 之间",
            ));
        }
        if self.file.sync.retries > 5 {
            return Err(LinkError::config(
                "配置错误：sync.retries 必须在 0..=5 之间",
            ));
        }
        let ca_cert = self.file.webdav.ca_cert.trim();
        if !ca_cert.is_empty() && !self.file.webdav.insecure {
            let path = Path::new(ca_cert);
            match std::fs::metadata(path) {
                Ok(meta) if meta.is_file() => {}
                Ok(_) => {
                    return Err(LinkError::config(format!(
                        "配置错误：webdav.ca_cert {} 不是文件",
                        path.display()
                    )));
                }
                Err(err) => {
                    return Err(LinkError::config(format!(
                        "配置错误：webdav.ca_cert {} 无法读取：{err}",
                        path.display()
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Resolve the named storage list.
///
/// `[[storage]]` in the main config wins over the legacy `storages.toml`
/// sidecar (which is merged into `file.storage` so `all_storages` has a single
/// source). An absent/empty list keeps the legacy `[webdav]` section.
fn apply_storage_file(file: &mut ConfigFile, config_path: &Path) -> Result<()> {
    let mut source = "config.toml 的 [[storage]]".to_string();
    if file.storage.is_empty() {
        let path = config_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(STORAGES_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) if !text.trim().is_empty() => {
                let storage: StorageFile = toml::from_str(&text).map_err(|err| {
                    LinkError::config(format!("同步方式配置 {} 解析失败：{err}", path.display()))
                })?;
                if !storage.storage.is_empty() {
                    file.storage = storage.storage;
                    file.active = storage.active;
                    source = path.display().to_string();
                }
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(LinkError::config(format!(
                    "无法读取同步方式配置 {}：{err}",
                    path.display()
                )));
            }
        }
    }
    if file.storage.is_empty() {
        return Ok(());
    }
    validate_storage_entries(&file.storage, &source)?;
    let active = file
        .storage
        .iter()
        .find(|entry| entry.id == file.active)
        .ok_or_else(|| {
            LinkError::config(format!("{source} 的 active=\"{}\" 不存在", file.active))
        })?;
    if active.kind.trim().is_empty() {
        // Legacy sidecars omit kind; that has always meant WebDAV.
    } else if active.kind != "webdav"
        && active.kind != "http"
        && active.kind != "s3"
        && active.kind != "lan"
    {
        return Err(LinkError::config(format!(
            "同步方式「{}」的 kind=\"{}\" 暂不支持（支持 webdav/http/s3/lan）",
            active.name, active.kind
        )));
    }
    let mut webdav = storage_to_webdav(active);
    if webdav.kind != "lan" && active.remote_root.trim().is_empty() {
        webdav.remote_root = "/linkSlot".to_string();
    }
    file.webdav = webdav;
    Ok(())
}

fn normalized_kind(kind: &str) -> String {
    let kind = kind.trim();
    if kind.is_empty() {
        "webdav".to_string()
    } else {
        kind.to_string()
    }
}

fn url_has_explicit_port(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if let Some(end) = authority.rfind(']') {
        return authority[end + 1..]
            .strip_prefix(':')
            .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    }
    authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

fn storage_to_webdav(entry: &StorageConfig) -> WebDavConfig {
    let kind = normalized_kind(&entry.kind);
    WebDavConfig {
        url: entry.url.clone(),
        kind,
        app: entry.app.clone(),
        remote_root: entry.remote_root.clone(),
        username: entry.username.clone(),
        password: entry.password.clone(),
        ca_cert: entry.ca_cert.clone(),
        insecure: entry.insecure,
        s3_bucket: entry.s3_bucket.clone(),
        s3_region: entry.s3_region.clone(),
        s3_access_key: entry.s3_access_key.clone(),
        s3_secret_key: entry.s3_secret_key.clone(),
        s3_session_token: entry.s3_session_token.clone(),
        s3_path_style: entry.s3_path_style.clone(),
        lan_host_id: entry.lan_host_id.clone(),
        lan_hub_id: entry.lan_hub_id.clone(),
        lan_spki_sha256: entry.lan_spki_sha256.clone(),
    }
}

fn webdav_to_storage(webdav: &WebDavConfig, id: &str, name: &str) -> StorageConfig {
    StorageConfig {
        id: id.to_string(),
        name: name.to_string(),
        kind: normalized_kind(&webdav.kind),
        app: webdav.app.clone(),
        url: webdav.url.clone(),
        remote_root: webdav.remote_root.clone(),
        username: webdav.username.clone(),
        password: webdav.password.clone(),
        ca_cert: webdav.ca_cert.clone(),
        insecure: webdav.insecure,
        s3_bucket: webdav.s3_bucket.clone(),
        s3_region: webdav.s3_region.clone(),
        s3_access_key: webdav.s3_access_key.clone(),
        s3_secret_key: webdav.s3_secret_key.clone(),
        s3_session_token: webdav.s3_session_token.clone(),
        s3_path_style: webdav.s3_path_style.clone(),
        lan_host_id: webdav.lan_host_id.clone(),
        lan_hub_id: webdav.lan_hub_id.clone(),
        lan_spki_sha256: webdav.lan_spki_sha256.clone(),
    }
}

fn sync_active_mirror(file: &mut ConfigFile) {
    let Some(active) = file
        .storage
        .iter()
        .find(|entry| entry.id == file.active)
        .cloned()
    else {
        return;
    };
    file.webdav = storage_to_webdav(&active);
}

fn validate_storage_entries(entries: &[StorageConfig], source: &str) -> Result<()> {
    let mut ids = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    for entry in entries {
        if !valid_storage_id(&entry.id) {
            return Err(LinkError::config(format!(
                "{source} 里的同步方式 id「{}」无效",
                entry.id
            )));
        }
        if !ids.insert(entry.id.as_str()) {
            return Err(LinkError::config(format!(
                "{source} 里的同步方式 id「{}」重复",
                entry.id
            )));
        }
        if entry.name.trim().is_empty() || entry.name.chars().count() > 64 {
            return Err(LinkError::config(format!(
                "{source} 里的同步方式「{}」名称必须为 1–64 个字符",
                entry.id
            )));
        }
        if !names.insert(entry.name.as_str()) {
            return Err(LinkError::config(format!(
                "{source} 里的同步方式名称「{}」重复",
                entry.name
            )));
        }
        if !valid_layout_app(entry.app.trim()) {
            return Err(LinkError::config(format!(
                "{source} 里的同步方式「{}」的 app 必须是 1–64 个非控制字符",
                entry.id
            )));
        }
        let kind = entry.kind.trim();
        if !kind.is_empty() && kind != "webdav" && kind != "http" && kind != "s3" && kind != "lan" {
            return Err(LinkError::config(format!(
                "{source} 里的同步方式「{}」的 kind=\"{kind}\" 暂不支持（支持 webdav/http/s3/lan）",
                entry.id
            )));
        }
        if kind == "lan" && !cfg!(feature = "lan-sync") {
            return Err(LinkError::config(format!(
                "{source} 里的同步方式「{}」使用 kind=\"lan\"，需要启用 lan-sync 的发行构建（tls-rustls）",
                entry.id
            )));
        }
    }
    Ok(())
}

/// Empty means "build default"; otherwise 1–64 printable characters.
fn valid_layout_app(app: &str) -> bool {
    app.is_empty() || (app.chars().count() <= 64 && !app.chars().any(char::is_control))
}

fn valid_storage_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        && id
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric())
}

/// Apply the password environment override. Exposed with an injected getter so
/// tests do not have to touch process-global environment variables.
///
/// `LINKSAVE_WEBDAV_PASSWORD` wins; `LINKSLOT_WEBDAV_PASSWORD` is kept for the
/// existing card shell scripts.
pub fn apply_env_overrides<F>(file: &mut ConfigFile, get_env: F)
where
    F: Fn(&str) -> Option<String>,
{
    let webdav_password = get_env(PASSWORD_ENV_NEUTRAL).or_else(|| get_env(PASSWORD_ENV));
    let lan_token = get_env(LAN_TOKEN_ENV);
    // LAN entries only take LINKSAVE_LAN_TOKEN. A WebDAV password from the
    // environment must never be sent to a LAN host, even for the active entry.
    if file.webdav.kind.trim() == "lan" {
        if let Some(token) = &lan_token {
            file.webdav.password = token.clone();
        }
    } else if let Some(password) = webdav_password {
        file.webdav.password = password;
    }
    if let Some(token) = &lan_token {
        for entry in &mut file.storage {
            if entry.kind.trim().eq_ignore_ascii_case("lan") {
                entry.password = token.clone();
            }
        }
    }
    // S3 credentials: environment variables win over every S3 storage entry
    // (including the active one mirrored into `[webdav]`). WebDAV variables are
    // deliberately never reused as S3 credentials.
    if let Some(value) = get_env(crate::s3::ACCESS_KEY_ENV) {
        file.webdav.s3_access_key = value.clone();
        for entry in &mut file.storage {
            if entry.kind.trim().eq_ignore_ascii_case("s3") {
                entry.s3_access_key = value.clone();
            }
        }
    }
    if let Some(value) = get_env(crate::s3::SECRET_KEY_ENV) {
        file.webdav.s3_secret_key = value.clone();
        for entry in &mut file.storage {
            if entry.kind.trim().eq_ignore_ascii_case("s3") {
                entry.s3_secret_key = value.clone();
            }
        }
    }
    if let Some(value) = get_env(crate::s3::SESSION_TOKEN_ENV) {
        file.webdav.s3_session_token = value.clone();
        for entry in &mut file.storage {
            if entry.kind.trim().eq_ignore_ascii_case("s3") {
                entry.s3_session_token = value.clone();
            }
        }
    }
}

/// Read `config.toml` for a local mutation (`lan join`, `lan host` self
/// enrollment). Missing files are a configuration error with the usual hint.
pub fn load_file_for_update(root: &Path, explicit: Option<&Path>) -> Result<(PathBuf, ConfigFile)> {
    let path = match explicit {
        Some(path) => path.to_path_buf(),
        None => paths::config_file(root),
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(LinkError::config(format!(
                "未找到配置文件 {}；可运行 `linksave config init --root {}` 生成模板后编辑",
                path.display(),
                root.display()
            )));
        }
        Err(err) => return Err(fs_error(format!("无法读取 {}", path.display()), err)),
    };
    let mut file: ConfigFile = toml::from_str(&text)
        .map_err(|err| LinkError::config(format!("配置文件 {} 解析失败：{err}", path.display())))?;
    apply_storage_file(&mut file, &path)?;
    Ok((path, file))
}

/// Make sure a config being updated by `lan join`/`lan host` has an explicit
/// `[[storage]]` list. A legacy config with only `[webdav]` gains a `default`
/// entry carrying those values, preserving its effective cloud target.
pub fn ensure_storage_list(file: &mut ConfigFile) {
    if !file.storage.is_empty() {
        return;
    }
    let entry = webdav_to_storage(&file.webdav, "default", "默认");
    file.storage.push(entry);
    file.active = "default".to_string();
}

/// Insert or replace a LAN entry. Replacing an existing non-LAN entry is
/// refused: `lan join --replace` only ever overwrites a previous `kind=lan`
/// entry. Returns whether the top-level `active` value changed.
pub fn upsert_lan_storage(
    file: &mut ConfigFile,
    entry: StorageConfig,
    activate: bool,
) -> Result<bool> {
    ensure_storage_list(file);
    let entry_id = entry.id.clone();
    if let Some(existing) = file.storage.iter_mut().find(|item| item.id == entry.id) {
        if existing.kind.trim() != "lan" {
            return Err(LinkError::config(format!(
                "同步方式 id「{}」已存在且不是 kind=lan，不能覆盖",
                entry.id
            )));
        }
        *existing = entry;
    } else {
        file.storage.push(entry);
    }
    let old_active = file.active.clone();
    if activate {
        file.active = entry_id;
    }
    if file.active.trim().is_empty() {
        file.active = file
            .storage
            .first()
            .map(|item| item.id.clone())
            .unwrap_or_else(|| "default".to_string());
    }
    Ok(file.active != old_active)
}

/// Validate a config about to be written using the same rules as `Config::load`.
pub fn validate_file_for_write(_path: &Path, file: &ConfigFile) -> Result<()> {
    let mut candidate = file.clone();
    if !candidate.storage.is_empty() {
        sync_active_mirror(&mut candidate);
    }
    apply_env_overrides(&mut candidate, |name| std::env::var(name).ok());
    let mut config = Config {
        file: candidate,
        path: _path.to_path_buf(),
        endpoint: Endpoint::parse("http://placeholder.invalid").expect("placeholder url"),
    };
    config.validate()
}

/// Serialize and atomically replace `config.toml` after a LAN mutation.
pub fn save_config_file(path: &Path, file: &ConfigFile) -> Result<()> {
    let mut out = file.clone();
    if !out.storage.is_empty() {
        sync_active_mirror(&mut out);
    }
    let text = toml::to_string_pretty(&out)
        .map_err(|err| LinkError::fs(format!("配置文件序列化失败：{err}")))?;
    store::atomic_write(path, text.as_bytes())
        .map_err(|err| LinkError::fs(format!("无法写入 {}：{}", path.display(), err.message())))
}

/// Normalize a configured remote root to `/a/b` form (empty means root).
/// Fields a frontend may change through `config set`.
#[derive(Clone, Debug, Default)]
pub struct ConfigPatch {
    pub url: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub remote_root: Option<String>,
    /// Backend kind (`webdav`/`http`/`s3`).
    pub kind: Option<String>,
    /// S3-compatible object storage settings.
    pub s3_bucket: Option<String>,
    pub s3_region: Option<String>,
    pub s3_access_key: Option<String>,
    pub s3_secret_key: Option<String>,
    pub s3_session_token: Option<String>,
    pub s3_path_style: Option<String>,
    /// Cloud `layout.json` app name.
    pub app: Option<String>,
    /// Private CA PEM path.
    pub ca_cert: Option<String>,
    /// Disable TLS certificate verification (debug only).
    pub insecure: Option<bool>,
    pub active: Option<String>,
    pub timeout_secs: Option<u64>,
    pub retries: Option<u32>,
    /// `[profile] default`.
    pub profile_default: Option<String>,
    /// `[profile] path`.
    pub profile_path: Option<String>,
    /// `[device] id`.
    pub device_id: Option<String>,
    /// `[identity] user_agent`.
    pub identity_user_agent: Option<String>,
    /// `[log] file`.
    pub log_file: Option<String>,
    /// `[log] level`.
    pub log_level: Option<String>,
}

pub struct PatchReport {
    pub config: PathBuf,
    pub changed: Vec<String>,
}

impl ConfigPatch {
    pub fn is_empty(&self) -> bool {
        self.url.is_none()
            && self.username.is_none()
            && self.password.is_none()
            && self.remote_root.is_none()
            && self.kind.is_none()
            && self.s3_bucket.is_none()
            && self.s3_region.is_none()
            && self.s3_access_key.is_none()
            && self.s3_secret_key.is_none()
            && self.s3_session_token.is_none()
            && self.s3_path_style.is_none()
            && self.app.is_none()
            && self.ca_cert.is_none()
            && self.insecure.is_none()
            && self.active.is_none()
            && self.timeout_secs.is_none()
            && self.retries.is_none()
            && self.profile_default.is_none()
            && self.profile_path.is_none()
            && self.device_id.is_none()
            && self.identity_user_agent.is_none()
            && self.log_file.is_none()
            && self.log_level.is_none()
    }

    /// Validate and apply the patch, leaving comments and unknown keys intact.
    pub fn apply(
        &self,
        root: &Path,
        explicit: Option<&Path>,
    ) -> std::result::Result<PatchReport, LinkError> {
        let config_path = match explicit {
            Some(path) => path.to_path_buf(),
            None => paths::config_file(root),
        };
        let text = std::fs::read_to_string(&config_path).map_err(|error| {
            LinkError::config(format!(
                "无法读取 {}：{error}（先运行 config init）",
                config_path.display()
            ))
        })?;

        let mut edited = text.clone();
        let mut changed = Vec::new();

        // `[[storage]]` in the main config owns the WebDAV fields; otherwise the
        // legacy `[webdav]` section does (and `--active` edits the sidecar).
        if let Some(active) = &self.active {
            if active.trim().is_empty() {
                return Err(LinkError::config("--active 不能为空"));
            }
        }
        let in_config_storage = has_storage_table(&text);
        let parsed: Option<ConfigFile> = if in_config_storage {
            Some(toml::from_str(&text).map_err(|error| {
                LinkError::config(format!(
                    "配置文件 {} 解析失败：{error}",
                    config_path.display()
                ))
            })?)
        } else {
            None
        };
        let storage_active = if let Some(parsed) = &parsed {
            let requested = self.active.as_deref().map(str::trim);
            let active = requested.unwrap_or(parsed.active.trim());
            if active.is_empty() || !parsed.storage.iter().any(|entry| entry.id == active) {
                return Err(LinkError::config(format!(
                    "{} 的 [[storage]] active=\"{}\" 无效，无法修改同步方式",
                    config_path.display(),
                    active
                )));
            }
            Some(active.to_string())
        } else {
            None
        };
        let active_storage = storage_active.as_deref();

        if let Some(url) = &self.url {
            let url = url.trim();
            if !url.is_empty() {
                crate::webdav::Endpoint::parse(url)?;
            }
            edited = set_webdav_value(&edited, active_storage, "url", &toml_string(url))?;
            changed.push("url".to_string());
        }
        if let Some(username) = &self.username {
            edited = set_webdav_value(
                &edited,
                active_storage,
                "username",
                &toml_string(username.trim()),
            )?;
            changed.push("username".to_string());
        }
        if let Some(password) = &self.password {
            edited = set_webdav_value(&edited, active_storage, "password", &toml_string(password))?;
            changed.push("password".to_string());
        }
        if let Some(remote_root) = &self.remote_root {
            let normalised = normalize_remote_root(remote_root)
                .map_err(|detail| LinkError::config(format!("remote_root 无效：{detail}")))?;
            edited = set_webdav_value(
                &edited,
                active_storage,
                "remote_root",
                &toml_string(&normalised),
            )?;
            changed.push("remote_root".to_string());
        }
        if let Some(kind) = &self.kind {
            let kind = kind.trim();
            if kind != "webdav" && kind != "http" && kind != "s3" {
                return Err(LinkError::config(
                    "kind 必须是 webdav、http 或 s3（LAN 条目由 lan join 维护）",
                ));
            }
            edited = set_webdav_value(&edited, active_storage, "kind", &toml_string(kind))?;
            changed.push("kind".to_string());
        }
        if let Some(bucket) = &self.s3_bucket {
            let bucket = bucket.trim();
            crate::s3::validate_bucket(bucket)?;
            edited = set_webdav_value(&edited, active_storage, "s3_bucket", &toml_string(bucket))?;
            changed.push("s3_bucket".to_string());
        }
        if let Some(region) = &self.s3_region {
            let region = region.trim();
            crate::s3::validate_region(region)?;
            edited = set_webdav_value(&edited, active_storage, "s3_region", &toml_string(region))?;
            changed.push("s3_region".to_string());
        }
        if let Some(access_key) = &self.s3_access_key {
            let access_key = access_key.trim();
            crate::s3::validate_access_key(access_key)?;
            edited = set_webdav_value(
                &edited,
                active_storage,
                "s3_access_key",
                &toml_string(access_key),
            )?;
            changed.push("s3_access_key".to_string());
        }
        if let Some(secret_key) = &self.s3_secret_key {
            crate::s3::validate_secret_key(secret_key)?;
            edited = set_webdav_value(
                &edited,
                active_storage,
                "s3_secret_key",
                &toml_string(secret_key),
            )?;
            changed.push("s3_secret_key".to_string());
        }
        if let Some(token) = &self.s3_session_token {
            crate::s3::validate_session_token(token)?;
            edited = set_webdav_value(
                &edited,
                active_storage,
                "s3_session_token",
                &toml_string(token),
            )?;
            changed.push("s3_session_token".to_string());
        }
        if let Some(path_style) = &self.s3_path_style {
            let path_style = crate::s3::normalize_path_style(path_style)?;
            edited = set_webdav_value(
                &edited,
                active_storage,
                "s3_path_style",
                &toml_string(path_style),
            )?;
            changed.push("s3_path_style".to_string());
        }
        if let Some(app) = &self.app {
            let app = app.trim();
            if !valid_layout_app(app) {
                return Err(LinkError::config("app 必须为空或 1–64 个非控制字符"));
            }
            edited = set_webdav_value(&edited, active_storage, "app", &toml_string(app))?;
            changed.push("app".to_string());
        }
        if let Some(ca_cert) = &self.ca_cert {
            let ca_cert = ca_cert.trim();
            ensure_no_control(ca_cert, "ca_cert")?;
            edited = set_webdav_value(&edited, active_storage, "ca_cert", &toml_string(ca_cert))?;
            changed.push("ca_cert".to_string());
        }
        if let Some(insecure) = self.insecure {
            edited = set_webdav_value(
                &edited,
                active_storage,
                "insecure",
                if insecure { "true" } else { "false" },
            )?;
            changed.push("insecure".to_string());
        }
        if let Some(timeout_secs) = self.timeout_secs {
            if !(1..=600).contains(&timeout_secs) {
                return Err(LinkError::config("timeout_secs 必须在 1..=600 之间"));
            }
            edited = set_toml_value(&edited, "sync", "timeout_secs", &timeout_secs.to_string());
            changed.push("timeout_secs".to_string());
        }
        if let Some(retries) = self.retries {
            if retries > 5 {
                return Err(LinkError::config("retries 必须在 0..=5 之间"));
            }
            edited = set_toml_value(&edited, "sync", "retries", &retries.to_string());
            changed.push("retries".to_string());
        }
        if let Some(value) = &self.profile_default {
            let value = value.trim();
            ensure_no_control(value, "profile.default")?;
            edited = set_toml_value(&edited, "profile", "default", &toml_string(value));
            changed.push("profile.default".to_string());
        }
        if let Some(value) = &self.profile_path {
            let value = value.trim();
            ensure_no_control(value, "profile.path")?;
            edited = set_toml_value(&edited, "profile", "path", &toml_string(value));
            changed.push("profile.path".to_string());
        }
        if let Some(value) = &self.device_id {
            let value = value.trim();
            ensure_no_control(value, "device.id")?;
            edited = set_toml_value(&edited, "device", "id", &toml_string(value));
            changed.push("device.id".to_string());
        }
        if let Some(value) = &self.identity_user_agent {
            let value = value.trim();
            ensure_no_control(value, "identity.user_agent")?;
            edited = set_toml_value(&edited, "identity", "user_agent", &toml_string(value));
            changed.push("identity.user_agent".to_string());
        }
        if let Some(value) = &self.log_file {
            let value = value.trim();
            ensure_no_control(value, "log.file")?;
            edited = set_toml_value(&edited, "log", "file", &toml_string(value));
            changed.push("log.file".to_string());
        }
        if let Some(value) = &self.log_level {
            let value = value.trim();
            if !value.is_empty() && crate::output::LogLevel::parse(value).is_none() {
                return Err(LinkError::config(
                    "log.level 必须是 error/warn/info/debug 或空串",
                ));
            }
            edited = set_toml_value(&edited, "log", "level", &toml_string(value));
            changed.push("log.level".to_string());
        }
        if let Some(active) = &self.active {
            let active = active.trim();
            if active.is_empty() {
                return Err(LinkError::config("--active 不能为空"));
            }
            if in_config_storage {
                let parsed: ConfigFile = toml::from_str(&edited)
                    .map_err(|error| LinkError::config(format!("配置文件解析失败：{error}")))?;
                if !parsed.storage.iter().any(|entry| entry.id == active) {
                    return Err(LinkError::config(format!(
                        "配置里没有 id=\"{active}\" 的 [[storage]] 条目"
                    )));
                }
                edited = set_top_level_value(&edited, "active", &toml_string(active));
                changed.push("active".to_string());
            } else {
                let storages_path = config_path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .join(STORAGES_FILE);
                let storages_text = std::fs::read_to_string(&storages_path).map_err(|error| {
                    LinkError::config(format!(
                        "没有 {}，无法切换同步方式（{error}）",
                        storages_path.display()
                    ))
                })?;
                let storages_edited =
                    set_top_level_value(&storages_text, "active", &toml_string(active));
                crate::store::atomic_write(&storages_path, storages_edited.as_bytes())?;
                changed.push("active".to_string());
            }
        }

        if !changed.is_empty() && edited != text {
            crate::store::atomic_write(&config_path, edited.as_bytes())?;
        }
        Ok(PatchReport {
            config: config_path,
            changed,
        })
    }
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// True when the config uses the new `[[storage]]` array-of-tables.
fn has_storage_table(text: &str) -> bool {
    text.lines().any(|line| line.trim() == "[[storage]]")
}

fn set_webdav_value(
    text: &str,
    active: Option<&str>,
    key: &str,
    rendered: &str,
) -> std::result::Result<String, LinkError> {
    match active {
        Some(id) => set_storage_value(text, id, key, rendered).map_err(LinkError::config),
        None => Ok(set_toml_value(text, "webdav", key, rendered)),
    }
}

/// Replace (or insert) `key` inside the `[[storage]]` block whose `id` matches.
fn set_storage_value(
    text: &str,
    id: &str,
    key: &str,
    rendered: &str,
) -> std::result::Result<String, String> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let mut blocks = Vec::new();
    let mut start = None;
    for (index, line) in lines.iter().enumerate() {
        if line.trim() == "[[storage]]" {
            if let Some(previous) = start.replace(index) {
                blocks.push((previous, index));
            }
        }
    }
    if let Some(previous) = start {
        blocks.push((previous, lines.len()));
    }
    for (start, end) in blocks {
        let id_index = (start + 1..end).find(|&index| {
            let trimmed = lines[index].trim_start();
            trimmed.split_once('=').is_some_and(|(name, value)| {
                name.trim() == "id" && value.trim().trim_matches('"') == id
            })
        });
        let Some(id_index) = id_index else {
            continue;
        };
        for index in start + 1..end {
            let trimmed = lines[index].trim_start();
            let Some((name, _)) = trimmed.split_once('=') else {
                continue;
            };
            if name.trim() != key {
                continue;
            }
            let indent = lines[index][..lines[index].len() - trimmed.len()].to_string();
            let ending = if lines[index].ends_with('\n') {
                "\n"
            } else {
                ""
            };
            lines[index] = format!("{indent}{key} = {rendered}{ending}");
            return Ok(lines.concat());
        }
        // Insert after the `id` line, keeping it on its own line.
        if !lines[id_index].ends_with('\n') {
            lines[id_index].push('\n');
        }
        lines.insert(id_index + 1, format!("{key} = {rendered}\n"));
        return Ok(lines.concat());
    }
    Err(format!("配置里没有 id=\"{id}\" 的 [[storage]] 条目"))
}

fn ensure_no_control(value: &str, label: &str) -> std::result::Result<(), LinkError> {
    if value.chars().any(char::is_control) {
        return Err(LinkError::config(format!("{label} 不能包含控制字符")));
    }
    Ok(())
}

/// Replace `key` inside `[section]`, or add it there, preserving every other line.
fn set_toml_value(text: &str, section: &str, key: &str, rendered: &str) -> String {
    let header = format!("[{section}]");
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let Some(start) = lines
        .iter()
        .position(|line| line.trim_end_matches(['\r', '\n']).trim() == header)
    else {
        let separator = if text.ends_with('\n') { "" } else { "\n" };
        return format!("{text}{separator}{header}\n{key} = {rendered}\n");
    };
    let mut end = lines.len();
    for (index, line) in lines.iter().enumerate().skip(start + 1) {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') && trimmed.trim_end_matches(['\r', '\n']).ends_with(']') {
            end = index;
            break;
        }
    }
    let mut replaced = false;
    for line in lines.iter_mut().take(end).skip(start + 1) {
        let trimmed = line.trim_start();
        let mut name = trimmed.split('=').next().unwrap_or("").trim();
        if !trimmed.contains('=') {
            name = "";
        }
        if name == key {
            let indent = &line[..line.len() - trimmed.len()];
            let ending = if line.ends_with('\n') { "\n" } else { "" };
            *line = format!("{indent}{key} = {rendered}{ending}");
            replaced = true;
            break;
        }
    }
    if !replaced {
        let insertion = format!("{key} = {rendered}\n");
        lines.insert(end, insertion);
    }
    lines.concat()
}

/// Replace a top-level key (before any section).
fn set_top_level_value(text: &str, key: &str, rendered: &str) -> String {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let mut end = lines.len();
    for (index, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with('[') {
            end = index;
            break;
        }
    }
    for line in lines.iter_mut().take(end) {
        let trimmed = line.trim_start();
        if trimmed
            .split('=')
            .next()
            .map(str::trim)
            .is_some_and(|name| name == key)
            && trimmed.contains('=')
        {
            let indent = &line[..line.len() - trimmed.len()];
            let ending = if line.ends_with('\n') { "\n" } else { "" };
            *line = format!("{indent}{key} = {rendered}{ending}");
            return lines.concat();
        }
    }
    lines.insert(0, format!("{key} = {rendered}\n"));
    lines.concat()
}
pub fn normalize_remote_root(raw: &str) -> std::result::Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.contains('\\') {
        return Err("不能包含反斜杠".to_string());
    }
    if trimmed.contains('?') || trimmed.contains('#') {
        return Err("不能包含 ? 或 #".to_string());
    }
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() {
            continue;
        }
        if segment == "." || segment == ".." {
            return Err("不能包含 . 或 .. 路径段".to_string());
        }
        if segment.chars().any(char::is_control) {
            return Err("不能包含控制字符".to_string());
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("/{}", segments.join("/")))
}

/// Split a normalized remote root into its segments.
pub fn split_remote_root(normalized: &str) -> Vec<String> {
    normalized
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect()
}

/// Result of `config init`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InitResult {
    Created(PathBuf),
    Existing(PathBuf),
}

pub fn config_path(root: &Path) -> PathBuf {
    paths::config_file(root)
}

/// Create the template config unless it already exists (unless `force`).
pub fn init(root: &Path, force: bool) -> Result<InitResult> {
    let root_meta = std::fs::metadata(root).map_err(|err| {
        LinkError::config(format!("配置错误：根目录 {} 不可用：{err}", root.display()))
    })?;
    if !root_meta.is_dir() {
        return Err(LinkError::config(format!(
            "配置错误：根目录 {} 不是目录",
            root.display()
        )));
    }
    let path = config_path(root);
    if path.exists() && !force {
        return Ok(InitResult::Existing(path));
    }
    let dir = paths::config_dir(root);
    std::fs::create_dir_all(&dir)
        .map_err(|err| fs_error(format!("无法创建目录 {}", dir.display()), err))?;
    store::atomic_write(&path, TEMPLATE.as_bytes())?;
    Ok(InitResult::Created(path))
}

/// Persistent device id: `<BASEOS_TARGET>-<8 hex>`.
///
/// Order: explicit `[device] id` override -> matching cached `device.txt` ->
/// `/etc/machine-id` -> a generated seed.  Old `rg34xx-*` auto ids are
/// deliberately not migrated in the test build.
pub fn device_id(root: &Path, config: &Config) -> String {
    device_id_with(root, config, &DeviceInfo::current())
}

/// Testable device-id implementation with an injected hardware identity.
pub fn device_id_with(root: &Path, config: &Config, device: &DeviceInfo) -> String {
    let prefix = device.slug();
    let configured = config.file.device.id.trim();
    // An explicit [device] id is a deliberate override (the test harness and
    // users with a pre-existing custom id rely on it).  Automatic ids below
    // always use the actual BaseOS model.
    if !configured.is_empty() {
        return configured.to_string();
    }
    let path = paths::device_file(root);
    if let Ok(text) = std::fs::read_to_string(&path) {
        let text = text.trim();
        if valid_id(text, &prefix) {
            return text.to_string();
        }
    }
    if let Some(machine_id) = read_machine_id() {
        let id = derive_device_id(&prefix, machine_id.trim().as_bytes());
        let _ = write_device_file(&path, &id);
        return id;
    }
    let seed = format!(
        "{}-{}-{}",
        std::process::id(),
        crate::util::now_secs(),
        crate::util::unique_suffix()
    );
    let id = derive_device_id(&prefix, seed.as_bytes());
    let _ = write_device_file(&path, &id);
    id
}

/// Device id for read-only callers (`resolve --json`): the same derivation as
/// [`device_id`], but **never writes** `device.txt`.
///
/// On a device that has `/etc/machine-id` this returns exactly the id the next
/// sync would persist, so extensions get a stable per-device key without a
/// side effect.
pub fn device_id_readonly(root: &Path, config: Option<&Config>) -> String {
    let device = DeviceInfo::current();
    let prefix = device.slug();
    if let Some(config) = config {
        let configured = config.file.device.id.trim();
        if !configured.is_empty() {
            return configured.to_string();
        }
    }
    let path = paths::device_file(root);
    if let Ok(text) = std::fs::read_to_string(&path) {
        let text = text.trim();
        if valid_id(text, &prefix) {
            return text.to_string();
        }
    }
    if let Some(machine_id) = read_machine_id() {
        return derive_device_id(&prefix, machine_id.trim().as_bytes());
    }
    derive_device_id(&prefix, root.to_string_lossy().as_bytes())
}

fn valid_id(id: &str, prefix: &str) -> bool {
    let Some(suffix) = id.strip_prefix(prefix).and_then(|s| s.strip_prefix('-')) else {
        return false;
    };
    suffix.len() == 8 && suffix.chars().all(|c| c.is_ascii_hexdigit())
}

fn derive_device_id(prefix: &str, seed: &[u8]) -> String {
    let digest = hash::sha256_hex(seed);
    format!("{prefix}-{}", &digest[..8])
}

fn write_device_file(path: &Path, id: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    store::atomic_write(path, format!("{id}\n").as_bytes())
        .map_err(|err| std::io::Error::other(err.to_string()))
}

fn read_machine_id() -> Option<String> {
    for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
        if let Ok(text) = std::fs::read_to_string(path) {
            if !text.trim().is_empty() {
                return Some(text);
            }
        }
    }
    None
}

/// The template written by `linksave config init` (same shape as the project book
/// v0.5 §4.5). No password is ever pre-filled.
pub const TEMPLATE: &str = r#"# LinkSave 配置文件（FAT32 上无法设置 600 权限；密码建议用环境变量
# LINKSAVE_WEBDAV_PASSWORD 注入（旧名 LINKSLOT_WEBDAV_PASSWORD 也可），本文件留空即可）。
#
# 首次使用：编辑本文件后运行 `linksave push|pull --platform ... --game ...`。

# 当前同步方式（对应下面 [[storage]] 的 id）
active = "default"

[[storage]]
id = "default"
name = "默认"
kind = "webdav"
# 云端 layout.json 的 app；同一云端的所有前端必须写同一个值。
# linkSlot 部署请改成 "linkSlot"。
app = "linksave"
# WebDAV 端点：scheme + host + base path，不要包含 query/fragment。
url = "https://nas.example.com/dav"
# 云端根目录，拼在 url 之后；LinkSave 会逐段做百分号编码。
remote_root = "/linkSlot"
username = "rg34xx"
# 建议留空，使用环境变量 LINKSAVE_WEBDAV_PASSWORD。
password = ""
# 自签证书/私有 CA 的 PEM 文件路径（可选；留空表示使用内置根证书）。
ca_cert = ""
# 仅调试用：禁用证书校验。生产必须为 false。
insecure = false

# S3 兼容对象存储示例（可选；把上面的 kind 改成 "s3" 并填写以下字段）：
# s3_bucket = "linksave-saves"
# s3_region = "auto"                 # R2 用 auto；AWS/B2 用实际区域；MinIO 通常 us-east-1
# s3_access_key = ""
# 建议留空，使用环境变量 LINKSAVE_S3_SECRET_KEY（也可用 LINKSAVE_S3_ACCESS_KEY /
# LINKSAVE_S3_SESSION_TOKEN）；密钥同样可以通过 `config set --secret-key-stdin` 写入。
# s3_secret_key = ""
# s3_session_token = ""
# s3_path_style = "auto"             # auto | on（path-style）| off（virtual-hosted-style）
# kind = "s3" 时 url 填 endpoint（scheme://host[:port]，不含路径），
# remote_root 作为桶内 key 前缀（例如 "/linksave" 或空串表示桶根）。

[device]
# 留空时自动使用 BaseOS 实际机型 + /etc/machine-id 派生；也可手工指定。
id = ""

[sync]
# 单次 HTTP 请求超时（秒）。
timeout_secs = 20
# 可重试错误（连接失败/超时/5xx）的重试次数。
retries = 2
# false：push 成功后 best-effort 清理云端已不在新 meta 中的旧数据文件。
keep_remote = false

[profile]
# 留空 = 内置 linkslot（旧行为）；也可写 linkslot / generic / 一个 profile JSON 路径。
default = ""
# 指定默认 profile 文件时优先于 default。
path = ""

[identity]
# 留空 = linksave/<版本>；前端可写入自己的 User-Agent。
user_agent = ""

[log]
# 留空 = <data-dir>/Logs/linksave.log；相对路径按 <data-dir> 解析。
file = ""
# 留空 = 读 <data-dir>/Config/log_level.txt，再缺省 info。
level = ""
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use crate::util::unique_suffix;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("linkslot-cfg-{tag}-{}", unique_suffix()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_config(root: &Path, body: &str) -> PathBuf {
        let path = config_path(root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    const MINIMAL: &str = r#"
[webdav]
url = "http://127.0.0.1:8080/dav"
remote_root = "linkSlot/"
username = "u"
password = "p"
"#;

    const MAIN_STORAGES: &str = r#"
active = "work"

[[storage]]
id = "home"
name = "家里"
kind = "webdav"
url = "http://home/dav"
remote_root = "/home"
username = "u1"
password = "p1"

[[storage]]
id = "work"
name = "公司"
kind = "webdav"
url = "http://work/dav"
remote_root = "/work"
username = "u2"
password = "p2"
"#;

    #[test]
    fn loads_minimal_config_and_normalizes_root() {
        let root = temp_root("min");
        write_config(&root, MINIMAL);
        let cfg = Config::load(&root, None).unwrap();
        assert_eq!(cfg.file.webdav.remote_root, "/linkSlot");
        assert_eq!(cfg.remote_root_segments(), ["linkSlot"]);
        assert!(!cfg.endpoint().tls);
        assert_eq!(cfg.file.sync.timeout_secs, 20);
        assert_eq!(cfg.file.sync.retries, 2);
        assert!(cfg.file.sync.retries <= 5);
        // http is a debug-only warning; https+insecure is a real warning
        assert!(cfg.warnings().iter().any(|w| w.contains("HTTPS")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_config_is_config_error_with_hint() {
        let root = temp_root("missing");
        let err = Config::load(&root, None).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains("config init"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_for_mods_accepts_missing_config_and_empty_webdav() {
        let root = temp_root("mods-missing");
        let cfg = Config::load_for_mods(&root, None).unwrap();
        assert!(cfg.webdav().url.is_empty());
        assert_eq!(cfg.sync_cfg().timeout_secs, 20);
        assert!(cfg.file.sync.timeout_secs >= 1);
        let _ = std::fs::remove_dir_all(&root);

        let root = temp_root("mods-empty");
        write_config(&root, "[webdav]\nurl = \"\"\n");
        let cfg = Config::load_for_mods(&root, None).unwrap();
        assert!(cfg.webdav().url.is_empty());
        // The strict loader still needs a WebDAV URL.
        assert_eq!(
            Config::load(&root, None).unwrap_err().kind(),
            ErrorKind::Config
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_for_mods_still_rejects_bad_toml_and_limits() {
        let root = temp_root("mods-bad");
        write_config(&root, "[webdav\nurl =");
        assert_eq!(
            Config::load_for_mods(&root, None).unwrap_err().kind(),
            ErrorKind::Config
        );
        let _ = std::fs::remove_dir_all(&root);

        let root = temp_root("mods-limits");
        write_config(&root, "[webdav]\nurl = \"\"\n[sync]\ntimeout_secs = 0\n");
        assert_eq!(
            Config::load_for_mods(&root, None).unwrap_err().kind(),
            ErrorKind::Config
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_config_path_is_used() {
        let root = temp_root("explicit");
        let path = root.join("elsewhere.toml");
        std::fs::write(&path, MINIMAL).unwrap();
        let cfg = Config::load(&root, Some(&path)).unwrap();
        assert_eq!(cfg.path, path);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn layout_app_is_configurable_and_installed() {
        let root = temp_root("layout-app");
        write_config(
            &root,
            "[webdav]\nurl = \"http://127.0.0.1:8080/dav\"\napp = \"myApp\"\n",
        );
        let config = Config::load(&root, None).unwrap();
        assert_eq!(config.app(), "myApp");
        assert_eq!(crate::unit::Layout::current().app, "myApp");
        crate::layout::install_app(None);
        assert_eq!(
            crate::unit::Layout::current().app,
            crate::layout::DEFAULT_APP
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn named_storages_select_the_active_webdav() {
        let root = temp_root("storages");
        write_config(&root, MINIMAL);
        std::fs::write(
            paths::config_dir(&root).join(STORAGES_FILE),
            r#"active = "work"

[[storage]]
id = "home"
name = "家里"
kind = "webdav"
url = "http://home.example/dav"
remote_root = "/home"
username = "u1"
password = "p1"

[[storage]]
id = "work"
name = "公司"
kind = "webdav"
url = "http://work.example/dav"
remote_root = "/work"
username = "u2"
password = "p2"
"#,
        )
        .unwrap();
        let cfg = Config::load(&root, None).unwrap();
        assert_eq!(cfg.webdav().url, "http://work.example/dav");
        assert_eq!(cfg.webdav().username, "u2");
        assert_eq!(cfg.webdav().password, "p2");
        assert_eq!(cfg.remote_root_segments(), ["work"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn storage_array_in_the_main_config_wins_over_the_sidecar() {
        let root = temp_root("in-config-storages");
        write_config(&root, MAIN_STORAGES);
        // A sidecar must be ignored once the main config has [[storage]].
        std::fs::write(
            paths::config_dir(&root).join(STORAGES_FILE),
            r#"active = "home"

[[storage]]
id = "home"
name = "家里"
kind = "webdav"
url = "http://home/dav"
"#,
        )
        .unwrap();
        let cfg = Config::load(&root, None).unwrap();
        assert_eq!(cfg.active_storage_id(), "work");
        assert_eq!(cfg.webdav().url, "http://work/dav");
        assert_eq!(cfg.webdav().remote_root, "/work");
        let storages = cfg.all_storages();
        assert_eq!(storages.len(), 2);
        assert!(storages
            .iter()
            .any(|entry| entry.id == "work" && entry.url == "http://work/dav"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn patch_routes_webdav_fields_to_the_active_storage_entry() {
        let root = temp_root("patch-in-config-storages");
        write_config(&root, MAIN_STORAGES);
        let patch = ConfigPatch {
            url: Some("http://new/dav".to_string()),
            active: Some("work".to_string()),
            ..ConfigPatch::default()
        };
        let report = patch.apply(&root, None).unwrap();
        assert!(report.changed.iter().any(|name| name == "url"));
        assert!(report.changed.iter().any(|name| name == "active"));
        let text = std::fs::read_to_string(config_path(&root)).unwrap();
        assert!(!text.contains("[webdav]"), "{text}");
        assert!(text.contains("[[storage]]"), "{text}");
        let cfg = Config::load(&root, None).unwrap();
        assert_eq!(cfg.active_storage_id(), "work");
        assert_eq!(cfg.webdav().url, "http://new/dav");
        // The non-active entry was not touched.
        assert!(cfg
            .all_storages()
            .iter()
            .any(|entry| entry.id == "home" && entry.url == "http://home/dav"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn named_storages_accept_http_and_select_it_explicitly() {
        let root = temp_root("storages-http");
        write_config(&root, MINIMAL);
        let dir = paths::config_dir(&root);
        std::fs::write(
            dir.join(STORAGES_FILE),
            r#"active = "dav"

[[storage]]
id = "dav"
name = "WebDAV"
kind = "webdav"
url = "http://127.0.0.1:8080/dav"
remote_root = "/linkSlot"

[[storage]]
id = "http"
name = "HTTP"
kind = "http"
url = "http://127.0.0.1:8788/v1"
remote_root = "/linkSlot"
"#,
        )
        .unwrap();
        let config = Config::load(&root, None).unwrap();
        assert_eq!(config.active_storage_kind(), "webdav");
        let selected = config.with_active_storage("http").unwrap();
        assert_eq!(selected.active_storage_kind(), "http");
        assert_eq!(selected.active_storage_id(), "http");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn named_storages_reject_missing_active_and_unsupported_kind() {
        let root = temp_root("storages-bad");
        write_config(&root, MINIMAL);
        let dir = paths::config_dir(&root);
        std::fs::write(
            dir.join(STORAGES_FILE),
            r#"active = "missing"

[[storage]]
id = "home"
name = "家里"
kind = "webdav"
url = "http://home/dav"
"#,
        )
        .unwrap();
        let err = Config::load(&root, None).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains("active"));

        std::fs::write(
            dir.join(STORAGES_FILE),
            r#"active = "home"

[[storage]]
id = "home"
name = "家里"
kind = "ftp"
url = "http://home/dav"
"#,
        )
        .unwrap();
        let err = Config::load(&root, None).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains("暂不支持"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn named_storages_reject_duplicate_ids_and_names() {
        let root = temp_root("storages-dup");
        write_config(&root, MINIMAL);
        let dir = paths::config_dir(&root);
        std::fs::write(
            dir.join(STORAGES_FILE),
            r#"active = "a"

[[storage]]
id = "a"
name = "same"
kind = "webdav"
url = "http://a/dav"

[[storage]]
id = "a"
name = "same"
kind = "webdav"
url = "http://b/dav"
"#,
        )
        .unwrap();
        let err = Config::load(&root, None).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains("重复"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn password_env_override_applies() {
        let mut file = ConfigFile::default();
        apply_env_overrides(&mut file, |name| {
            (name == PASSWORD_ENV).then(|| "from-env".to_string())
        });
        assert_eq!(file.webdav.password, "from-env");

        // The neutral name wins over the legacy one when both are set.
        let mut file = ConfigFile::default();
        apply_env_overrides(&mut file, |name| match name {
            PASSWORD_ENV_NEUTRAL => Some("neutral".to_string()),
            PASSWORD_ENV => Some("legacy".to_string()),
            _ => None,
        });
        assert_eq!(file.webdav.password, "neutral");

        let mut file = ConfigFile::default();
        apply_env_overrides(&mut file, |_| None);
        assert_eq!(file.webdav.password, "");
    }

    #[test]
    fn optional_frontend_sections_are_loaded_and_validated() {
        let root = temp_root("sections");
        write_config(
            &root,
            &format!(
                "{MINIMAL}
[profile]
default = \"generic\"
[identity]
user_agent = \"App/1\"
[log]
file = \"logs/x.log\"
level = \"debug\"
"
            ),
        );
        let cfg = Config::load(&root, None).unwrap();
        assert_eq!(cfg.profile_cfg().default, "generic");
        assert_eq!(cfg.identity_cfg().user_agent, "App/1");
        assert_eq!(cfg.log_cfg().file, "logs/x.log");
        assert_eq!(cfg.log_cfg().level, "debug");
        assert_eq!(cfg.config_user_agent().as_deref(), Some("App/1"));

        let sections = read_sections(&root, None);
        assert_eq!(sections.profile_spec(&root), Some("generic".to_string()));

        write_config(&root, &format!("{MINIMAL}\n[log]\nlevel = \"loud\"\n"));
        let err = Config::load(&root, None).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains("log.level"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn profile_path_wins_over_the_default_name() {
        let sections: ConfigSections =
            toml::from_str("[profile]\ndefault = \"generic\"\npath = \"p.json\"\n").unwrap();
        let dir = Path::new("cfg");
        assert_eq!(
            sections.profile_spec(dir),
            Some(dir.join("p.json").to_string_lossy().into_owned())
        );
    }

    #[test]
    fn patch_updates_the_frontend_sections() {
        let root = temp_root("patch-frontend");
        write_config(&root, MINIMAL);
        let patch = ConfigPatch {
            profile_default: Some("generic".to_string()),
            profile_path: Some("p.json".to_string()),
            device_id: Some("dev-1".to_string()),
            identity_user_agent: Some("App/2".to_string()),
            log_file: Some("Logs/x.log".to_string()),
            log_level: Some("debug".to_string()),
            ..ConfigPatch::default()
        };
        let report = patch.apply(&root, None).unwrap();
        for expected in [
            "profile.default",
            "profile.path",
            "device.id",
            "identity.user_agent",
            "log.file",
            "log.level",
        ] {
            assert!(
                report.changed.iter().any(|name| name == expected),
                "{expected}"
            );
        }
        let cfg = Config::load(&root, None).unwrap();
        assert_eq!(cfg.profile_cfg().default, "generic");
        assert_eq!(cfg.device().id, "dev-1");
        assert_eq!(cfg.identity_cfg().user_agent, "App/2");
        assert_eq!(cfg.log_cfg().level, "debug");

        // A bad level is rejected before touching the file.
        let bad = ConfigPatch {
            log_level: Some("loud".to_string()),
            ..ConfigPatch::default()
        };
        assert!(bad.apply(&root, None).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_invalid_configs() {
        let root = temp_root("invalid");
        write_config(&root, "[webdav]\nurl = \"\"\n");
        assert_eq!(
            Config::load(&root, None).unwrap_err().kind(),
            ErrorKind::Config
        );

        write_config(&root, "[webdav]\nurl = \"ftp://x\"\n");
        assert_eq!(
            Config::load(&root, None).unwrap_err().kind(),
            ErrorKind::Config
        );

        write_config(
            &root,
            "[webdav]\nurl = \"https://x\"\n[webdav.remote_root]\n",
        );
        assert_eq!(
            Config::load(&root, None).unwrap_err().kind(),
            ErrorKind::Config
        );

        write_config(
            &root,
            "[webdav]\nurl = \"http://x\"\nremote_root = \"/a/../b\"\n",
        );
        assert_eq!(
            Config::load(&root, None).unwrap_err().kind(),
            ErrorKind::Config
        );

        write_config(&root, "[webdav]\nurl = \"http://x\"\npassword = \"p\"\n");
        assert_eq!(
            Config::load(&root, None).unwrap_err().kind(),
            ErrorKind::Config
        );

        write_config(
            &root,
            "[webdav]\nurl = \"http://x\"\n[sync]\ntimeout_secs = 0\n",
        );
        assert_eq!(
            Config::load(&root, None).unwrap_err().kind(),
            ErrorKind::Config
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn https_without_feature_is_rejected_when_tls_is_off() {
        if cfg!(feature = "tls-rustls") {
            return;
        }
        let root = temp_root("https");
        write_config(&root, "[webdav]\nurl = \"https://nas.example.com/dav\"\n");
        let err = Config::load(&root, None).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains("不支持 HTTPS") || err.message().contains("tls-rustls"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_creates_template_then_reports_existing() {
        let root = temp_root("init");
        let created = init(&root, false).unwrap();
        let InitResult::Created(path) = created else {
            panic!("expected Created");
        };
        assert!(path.exists());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[[storage]]"));
        assert!(text.contains("active = \"default\""));
        assert!(text.contains("remote_root"));
        // No pre-filled password.
        assert!(text.contains("password = \"\""));

        let again = init(&root, false).unwrap();
        assert_eq!(again, InitResult::Existing(path.clone()));

        let forced = init(&root, true).unwrap();
        assert_eq!(forced, InitResult::Created(path));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn init_missing_root_is_config_error() {
        let root = std::env::temp_dir().join(format!("linkslot-nope-{}", unique_suffix()));
        let err = init(&root, false).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config);
    }

    #[test]
    fn device_id_uses_the_actual_model_and_is_persisted() {
        let root = temp_root("device");
        write_config(&root, MINIMAL);
        let mut cfg = Config::load(&root, None).unwrap();
        let info = DeviceInfo::new("rg34xxsp", "Anbernic RG34XX SP");
        cfg.file.device.id = "rg34xxsp-deadbeef".to_string();
        assert_eq!(device_id_with(&root, &cfg, &info), "rg34xxsp-deadbeef");

        // Without an explicit override the generated id must carry the actual
        // model prefix; an old rg34xx file must not survive on another model.
        cfg.file.device.id.clear();
        let id = device_id_with(&root, &cfg, &info);
        assert!(id.starts_with("rg34xxsp-"), "unexpected id {id}");
        assert_eq!(id.len(), "rg34xxsp-".len() + 8);
        assert!(id["rg34xxsp-".len()..]
            .chars()
            .all(|c| c.is_ascii_hexdigit()));
        let again = device_id_with(&root, &cfg, &info);
        assert_eq!(id, again);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn old_rg34xx_device_file_is_replaced_for_another_model() {
        let root = temp_root("device-old");
        write_config(&root, MINIMAL);
        let mut cfg = Config::load(&root, None).unwrap();
        cfg.file.device.id.clear();
        let path = paths::device_file(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "rg34xx-deadbeef\n").unwrap();

        let info = DeviceInfo::new("rg34xxsp", "Anbernic RG34XX SP");
        let id = device_id_with(&root, &cfg, &info);
        assert!(
            id.starts_with("rg34xxsp-"),
            "old rg34xx id survived on RG34XXSP: {id}"
        );
        assert_eq!(std::fs::read_to_string(path).unwrap().trim(), id);
        let other = DeviceInfo::new("rg34xx", "Anbernic RG34XX");
        assert!(device_id_with(&root, &cfg, &other).starts_with("rg34xx-"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn normalizes_and_splits_remote_root() {
        assert_eq!(normalize_remote_root("").unwrap(), "");
        assert_eq!(normalize_remote_root("/").unwrap(), "");
        assert_eq!(normalize_remote_root("/linkSlot").unwrap(), "/linkSlot");
        assert_eq!(normalize_remote_root("linkSlot/").unwrap(), "/linkSlot");
        assert_eq!(normalize_remote_root(" /a/b//c/ ").unwrap(), "/a/b/c");
        assert!(normalize_remote_root("/a/../b").is_err());
        assert!(normalize_remote_root("a\\b").is_err());
        assert_eq!(
            split_remote_root("/a/b"),
            vec!["a".to_string(), "b".to_string()]
        );
        assert!(split_remote_root("").is_empty());
    }

    #[test]
    fn all_storages_without_sidecar_returns_the_legacy_default() {
        let root = temp_root("all-storages-default");
        write_config(&root, MINIMAL);
        let cfg = Config::load(&root, None).unwrap();
        let storages = cfg.all_storages();
        assert_eq!(storages.len(), 1);
        let storage = &storages[0];
        assert_eq!(storage.id, "default");
        assert_eq!(storage.kind, "webdav");
        assert_eq!(storage.url, cfg.webdav().url);
        assert_eq!(storage.remote_root, "/linkSlot");
        assert_eq!(storage.username, "u");
        assert_eq!(storage.password, "p");
        assert_eq!(cfg.active_storage_id(), "default");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn all_storages_override_the_active_entry_and_keep_the_others() {
        let root = temp_root("all-storages-active");
        write_config(&root, MINIMAL);
        std::fs::write(
            paths::config_dir(&root).join(STORAGES_FILE),
            r#"active = "work"

[[storage]]
id = "home"
name = "家里"
kind = "webdav"
url = "http://home.example/dav"
remote_root = "/home"
username = "u1"
password = "p1"
insecure = false

[[storage]]
id = "work"
name = "公司"
kind = "webdav"
url = "http://work.example/dav"
remote_root = "/work"
username = "u2"
password = "p2"
insecure = true
"#,
        )
        .unwrap();
        let mut cfg = Config::load(&root, None).unwrap();
        // The active entry is whatever `self.file.webdav` says after load and
        // the environment override (simulated here without touching env vars).
        cfg.file.webdav.url = "http://env.example/dav".to_string();
        cfg.file.webdav.remote_root = "/env".to_string();
        cfg.file.webdav.username = "env-user".to_string();
        cfg.file.webdav.password = "env-pass".to_string();

        let storages = cfg.all_storages();
        assert_eq!(storages.len(), 2);
        assert_eq!(storages[0].id, "home");
        assert_eq!(storages[0].name, "家里");
        assert_eq!(storages[0].url, "http://home.example/dav");
        assert_eq!(storages[0].remote_root, "/home");
        assert_eq!(storages[0].password, "p1");
        assert!(!storages[0].insecure);

        assert_eq!(storages[1].id, "work");
        assert_eq!(storages[1].name, "公司");
        assert_eq!(storages[1].url, "http://env.example/dav");
        assert_eq!(storages[1].remote_root, "/env");
        assert_eq!(storages[1].username, "env-user");
        assert_eq!(storages[1].password, "env-pass");
        assert!(storages[1].insecure);
        assert_eq!(cfg.active_storage_id(), "work");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn all_storages_fall_back_when_the_active_id_is_missing() {
        let root = temp_root("all-storages-ghost");
        write_config(&root, MINIMAL);
        let mut file = ConfigFile::default();
        file.webdav.url = "http://legacy.example/dav".to_string();
        file.webdav.remote_root = "/legacy".to_string();
        file.webdav.username = "legacy-user".to_string();
        let cfg = Config::from_file(file, paths::config_file(&root)).unwrap();
        std::fs::write(
            paths::config_dir(&root).join(STORAGES_FILE),
            r#"active = "ghost"

[[storage]]
id = "home"
name = "家里"
kind = "webdav"
url = "http://home.example/dav"
"#,
        )
        .unwrap();

        let storages = cfg.all_storages();
        assert_eq!(storages.len(), 1);
        assert_eq!(storages[0].id, "default");
        assert_eq!(storages[0].url, "http://legacy.example/dav");
        assert_eq!(storages[0].remote_root, "/legacy");
        assert_eq!(storages[0].username, "legacy-user");
        assert_eq!(cfg.active_storage_id(), "default");

        // A corrupt/empty sidecar also falls back instead of panicking.
        std::fs::write(paths::config_dir(&root).join(STORAGES_FILE), "not toml").unwrap();
        assert_eq!(cfg.all_storages().len(), 1);
        assert_eq!(cfg.active_storage_id(), "default");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn s3_env_vars_override_only_s3_entries() {
        let mut file: ConfigFile = toml::from_str(
            r#"active = "s3"
[[storage]]
id = "s3"
name = "S3"
kind = "s3"
url = "http://127.0.0.1:9000"
remote_root = "/linksave"
s3_bucket = "b"
s3_region = "us-east-1"
s3_access_key = "file-ak"
s3_secret_key = "file-sk"

[[storage]]
id = "dav"
name = "DAV"
kind = "webdav"
url = "http://127.0.0.1:8080/dav"
remote_root = "/linksave"
username = "u"
password = "file-password"
"#,
        )
        .unwrap();
        let env = |name: &str| match name {
            "LINKSAVE_S3_ACCESS_KEY" => Some("env-ak".to_string()),
            "LINKSAVE_S3_SECRET_KEY" => Some("env-sk".to_string()),
            "LINKSAVE_S3_SESSION_TOKEN" => Some("env-token".to_string()),
            "LINKSAVE_WEBDAV_PASSWORD" => Some("env-password".to_string()),
            _ => None,
        };
        apply_env_overrides(&mut file, env);
        assert_eq!(file.webdav.s3_access_key, "env-ak");
        assert_eq!(file.webdav.s3_secret_key, "env-sk");
        assert_eq!(file.webdav.s3_session_token, "env-token");
        let s3 = file.storage.iter().find(|entry| entry.id == "s3").unwrap();
        assert_eq!(s3.s3_access_key, "env-ak");
        assert_eq!(s3.s3_secret_key, "env-sk");
        assert_eq!(s3.s3_session_token, "env-token");
        let dav = file.storage.iter().find(|entry| entry.id == "dav").unwrap();
        assert!(dav.s3_access_key.is_empty());
        assert!(dav.s3_secret_key.is_empty());
        assert_eq!(dav.password, "file-password");
        assert_eq!(file.webdav.password, "env-password");

        // Switching storage carries the S3 fields into the active view.
        let root = temp_root("s3-switch");
        let config_path = write_config(&root, MINIMAL);
        std::fs::write(
            config_path,
            r#"active = "dav"

[[storage]]
id = "dav"
name = "DAV"
kind = "webdav"
url = "http://127.0.0.1:8080/dav"
app = "linksave"
remote_root = "/linksave"
username = "u"
password = "p"

[[storage]]
id = "s3"
name = "S3"
kind = "s3"
url = "http://127.0.0.1:9000"
app = "linksave"
remote_root = "/linksave"
s3_bucket = "bucket"
s3_region = "us-east-1"
s3_access_key = "ak"
s3_secret_key = "sk"
s3_path_style = "on"
"#,
        )
        .unwrap();
        let cfg = Config::load(&root, None).unwrap();
        assert_eq!(cfg.active_storage_kind(), "webdav");
        let switched = cfg.with_active_storage("s3").unwrap();
        assert_eq!(switched.active_storage_kind(), "s3");
        assert_eq!(switched.webdav().s3_bucket, "bucket");
        assert_eq!(switched.webdav().s3_secret_key, "sk");
        assert_eq!(switched.webdav().s3_path_style, "on");
        assert_eq!(switched.webdav().url, "http://127.0.0.1:9000");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn lan_storage_entry(id: &str, name: &str) -> StorageConfig {
        StorageConfig {
            id: id.to_string(),
            name: name.to_string(),
            kind: "lan".to_string(),
            app: "linksave".to_string(),
            url: "https://192.168.1.23:47800/v1".to_string(),
            remote_root: String::new(),
            username: "dev_9b2c8f10a1b2c3d4".to_string(),
            password: "lan-token-from-file".to_string(),
            ca_cert: String::new(),
            insecure: false,
            s3_bucket: String::new(),
            s3_region: String::new(),
            s3_access_key: String::new(),
            s3_secret_key: String::new(),
            s3_session_token: String::new(),
            s3_path_style: String::new(),
            lan_host_id: "lh_3f9a1c2d4e5f6071".to_string(),
            lan_hub_id: "hub_7c21a9b0c1d2e3f4a5b6c7d8e9f0a1b2".to_string(),
            lan_spki_sha256: "ab".repeat(32),
        }
    }

    fn webdav_storage_entry(id: &str, name: &str) -> StorageConfig {
        StorageConfig {
            id: id.to_string(),
            name: name.to_string(),
            kind: "webdav".to_string(),
            app: "linksave".to_string(),
            url: "http://127.0.0.1:8080/dav".to_string(),
            remote_root: "/linksave".to_string(),
            username: "u".to_string(),
            password: "webdav-file-password".to_string(),
            ..StorageConfig::default()
        }
    }

    #[test]
    fn lan_entries_mirror_fields_and_target_identity() {
        let mut file = ConfigFile {
            active: "lan-1".to_string(),
            storage: vec![
                webdav_storage_entry("dav", "DAV"),
                lan_storage_entry("lan-1", "A 的掌机"),
            ],
            ..ConfigFile::default()
        };
        sync_active_mirror(&mut file);
        let mut config = Config {
            file,
            path: PathBuf::from("config.toml"),
            endpoint: Endpoint::parse("http://placeholder.invalid").unwrap(),
        };
        if cfg!(feature = "lan-sync") {
            config.validate().unwrap();
            assert_eq!(config.active_storage_kind(), "lan");
            assert_eq!(config.webdav().lan_host_id, "lh_3f9a1c2d4e5f6071");
            assert_eq!(config.webdav().remote_root, "");
            assert_eq!(config.endpoint().port, 47800);
            assert!(config.endpoint().tls);
            assert_eq!(config.endpoint().base_path, "/v1");
            assert_eq!(
                config.target_id(),
                "lan:v1:lh_3f9a1c2d4e5f6071:hub_7c21a9b0c1d2e3f4a5b6c7d8e9f0a1b2"
            );
            let cloud = config.with_active_storage("dav").unwrap();
            assert_eq!(cloud.target_id(), "");
            assert_eq!(cloud.active_storage_kind(), "webdav");
            let lan = cloud.with_active_storage("lan-1").unwrap();
            assert_eq!(lan.active_storage_kind(), "lan");
            assert_eq!(lan.webdav().username, "dev_9b2c8f10a1b2c3d4");
        } else {
            assert_eq!(config.validate().unwrap_err().kind(), ErrorKind::Config);
        }
    }

    #[test]
    fn lan_field_validation_rejects_bad_configs() {
        let base = || ConfigFile {
            active: "lan-1".to_string(),
            storage: vec![lan_storage_entry("lan-1", "A")],
            ..ConfigFile::default()
        };
        let validate = |mut file: ConfigFile| -> Result<()> {
            apply_storage_file(&mut file, Path::new("config.toml"))?;
            let mut config = Config {
                file,
                path: PathBuf::from("config.toml"),
                endpoint: Endpoint::parse("http://placeholder.invalid").unwrap(),
            };
            config.validate()
        };
        if !cfg!(feature = "lan-sync") {
            assert_eq!(validate(base()).unwrap_err().kind(), ErrorKind::Config);
            return;
        }
        assert!(validate(base()).is_ok());

        let bad_cases: Vec<(&str, Box<dyn Fn(&mut StorageConfig)>)> = vec![
            (
                "http url",
                Box::new(|e| e.url = "http://192.168.1.23:47800/v1".into()),
            ),
            (
                "hostname url",
                Box::new(|e| e.url = "https://example.com:47800/v1".into()),
            ),
            (
                "missing port",
                Box::new(|e| e.url = "https://192.168.1.23/v1".into()),
            ),
            (
                "wrong path",
                Box::new(|e| e.url = "https://192.168.1.23:47800/dav".into()),
            ),
            ("remote_root", Box::new(|e| e.remote_root = "/x".into())),
            ("insecure", Box::new(|e| e.insecure = true)),
            ("ca_cert", Box::new(|e| e.ca_cert = "ca.pem".into())),
            ("missing host id", Box::new(|e| e.lan_host_id.clear())),
            ("missing hub id", Box::new(|e| e.lan_hub_id.clear())),
            (
                "bad spki",
                Box::new(|e| e.lan_spki_sha256 = "zz".repeat(32)),
            ),
            (
                "uppercase spki",
                Box::new(|e| e.lan_spki_sha256 = "AB".repeat(32)),
            ),
            ("bad username", Box::new(|e| e.username = "alice".into())),
            ("missing token", Box::new(|e| e.password.clear())),
            ("missing app", Box::new(|e| e.app.clear())),
        ];
        for (label, mutate) in bad_cases {
            let mut file = base();
            mutate(&mut file.storage[0]);
            let err = validate(file).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Config, "{label}: {}", err.message());
        }
    }

    #[test]
    fn lan_token_env_is_separated_from_webdav_password_env() {
        let make = |active: &str| ConfigFile {
            active: active.to_string(),
            storage: vec![
                webdav_storage_entry("dav", "DAV"),
                lan_storage_entry("lan-1", "LAN"),
            ],
            ..ConfigFile::default()
        };
        let mut file = make("lan-1");
        sync_active_mirror(&mut file);
        apply_env_overrides(&mut file, |name| match name {
            PASSWORD_ENV_NEUTRAL => Some("webdav-env-secret".to_string()),
            LAN_TOKEN_ENV => Some("lan-env-secret".to_string()),
            _ => None,
        });
        assert_eq!(file.webdav.password, "lan-env-secret");
        assert_eq!(
            file.storage
                .iter()
                .find(|e| e.id == "lan-1")
                .unwrap()
                .password,
            "lan-env-secret"
        );
        assert_eq!(
            file.storage
                .iter()
                .find(|e| e.id == "dav")
                .unwrap()
                .password,
            "webdav-file-password"
        );

        let mut file = make("lan-1");
        sync_active_mirror(&mut file);
        apply_env_overrides(&mut file, |name| match name {
            PASSWORD_ENV_NEUTRAL => Some("webdav-env-secret".to_string()),
            _ => None,
        });
        assert_eq!(file.webdav.password, "lan-token-from-file");
        assert_eq!(
            file.storage
                .iter()
                .find(|e| e.id == "lan-1")
                .unwrap()
                .password,
            "lan-token-from-file"
        );

        let mut file = make("dav");
        sync_active_mirror(&mut file);
        apply_env_overrides(&mut file, |name| match name {
            PASSWORD_ENV_NEUTRAL => Some("webdav-env-secret".to_string()),
            LAN_TOKEN_ENV => Some("lan-env-secret".to_string()),
            _ => None,
        });
        assert_eq!(file.webdav.password, "webdav-env-secret");
        assert_eq!(
            file.storage
                .iter()
                .find(|e| e.id == "lan-1")
                .unwrap()
                .password,
            "lan-env-secret"
        );
        assert_eq!(
            file.storage
                .iter()
                .find(|e| e.id == "dav")
                .unwrap()
                .password,
            "webdav-file-password"
        );
    }

    #[test]
    fn upsert_lan_storage_only_replaces_lan_entries() {
        let mut file = ConfigFile {
            active: "dav".to_string(),
            storage: vec![webdav_storage_entry("dav", "DAV")],
            ..ConfigFile::default()
        };
        let entry = lan_storage_entry("lan-1", "LAN");
        assert!(!upsert_lan_storage(&mut file, entry.clone(), false).unwrap());
        assert_eq!(file.active, "dav");
        assert_eq!(file.storage.len(), 2);
        assert!(upsert_lan_storage(&mut file, entry, true).unwrap());
        assert_eq!(file.active, "lan-1");
        let mut conflicting = lan_storage_entry("dav", "Replacement");
        conflicting.password = "new".into();
        let err = upsert_lan_storage(&mut file, conflicting, true).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config);
        assert_eq!(
            file.storage.iter().find(|e| e.id == "dav").unwrap().kind,
            "webdav"
        );
    }
}
