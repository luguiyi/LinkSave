//! Paired-device registry (`devices.json`) and the single-host lock
//! (`host.lock`).

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::error::{fs_error, ErrorKind, LinkError, Result};
use crate::lan::crypto;
use crate::lan::{ApiError, MAX_DEVICES};
use crate::store;
use crate::util;

pub const DEVICES_VERSION: u32 = 1;
pub const LAST_SEEN_THROTTLE: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub device_id: String,
    pub name: String,
    pub token_sha256: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub revoked: bool,
    /// `true` only for the host's automatically enrolled loopback client.
    /// Self entries authenticate like devices but do not consume one of the
    /// 16 guest pairing slots.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_self: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DevicesFile {
    pub version: u32,
    pub devices: Vec<DeviceRecord>,
}

impl Default for DevicesFile {
    fn default() -> Self {
        DevicesFile {
            version: DEVICES_VERSION,
            devices: Vec::new(),
        }
    }
}

fn devices_path(lan_dir: &Path) -> PathBuf {
    lan_dir.join("devices.json")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

fn read_devices_file(path: &Path) -> Result<DevicesFile> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(DevicesFile::default()),
        Err(err) => return Err(fs_error(format!("无法读取 {}", path.display()), err)),
    };
    if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Ok(DevicesFile::default());
    }
    let file: DevicesFile = serde_json::from_slice(&bytes).map_err(|err| {
        LinkError::new(ErrorKind::Fs, format!("{} 解析失败：{err}", path.display()))
    })?;
    if file.version != DEVICES_VERSION {
        return Err(LinkError::new(
            ErrorKind::Fs,
            format!("devices.json 版本不支持：{}", file.version),
        ));
    }
    let mut ids = std::collections::HashSet::new();
    for device in &file.devices {
        if device.device_id.is_empty()
            || device.device_id.chars().any(char::is_control)
            || device.token_sha256.len() != 64
            || !device
                .token_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || !ids.insert(device.device_id.as_str())
        {
            return Err(LinkError::new(
                ErrorKind::Fs,
                "devices.json 包含无效或重复的设备记录",
            ));
        }
    }
    Ok(file)
}

fn write_devices_file(path: &Path, file: &DevicesFile) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| fs_error(format!("无法创建 {}", parent.display()), err))?;
    }
    let bytes = serde_json::to_vec_pretty(file)
        .map_err(|err| LinkError::new(ErrorKind::Fs, format!("devices.json 序列化失败：{err}")))?;
    store::atomic_write(path, &bytes)
}

struct RegistryInner {
    file: DevicesFile,
    stamp: Option<FileStamp>,
    last_seen_writes: HashMap<String, Instant>,
}

/// Thread-safe host view of `devices.json`.
pub struct Registry {
    path: PathBuf,
    inner: Mutex<RegistryInner>,
}

impl Registry {
    pub fn load(lan_dir: &Path) -> Result<Registry> {
        let path = devices_path(lan_dir);
        let file = read_devices_file(&path)?;
        let stamp = file_stamp(&path);
        Ok(Registry {
            path,
            inner: Mutex::new(RegistryInner {
                file,
                stamp,
                last_seen_writes: HashMap::new(),
            }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn reload_locked(inner: &mut RegistryInner, path: &Path) -> Result<()> {
        let stamp = file_stamp(path);
        if stamp != inner.stamp {
            inner.file = read_devices_file(path)?;
            inner.stamp = stamp;
        }
        Ok(())
    }

    fn reload(&self) -> Result<()> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| LinkError::new(ErrorKind::Fs, "设备注册表锁已损坏"))?;
        Self::reload_locked(&mut inner, &self.path)
    }

    /// Re-read the registry when the file mtime/length changed, so
    /// `linksave lan revoke` takes effect without restarting the host.
    pub fn refresh(&self) -> Result<()> {
        self.reload()
    }

    fn persist_locked(inner: &mut RegistryInner, path: &Path) -> Result<()> {
        write_devices_file(path, &inner.file)?;
        inner.stamp = file_stamp(path);
        Ok(())
    }

    pub fn active_count(&self) -> Result<usize> {
        self.reload()?;
        let inner = self
            .inner
            .lock()
            .map_err(|_| LinkError::new(ErrorKind::Fs, "设备注册表锁已损坏"))?;
        Ok(inner
            .file
            .devices
            .iter()
            .filter(|d| !d.revoked && !d.is_self)
            .count())
    }

    pub fn snapshot(&self) -> Result<Vec<DeviceRecord>> {
        self.reload()?;
        let inner = self
            .inner
            .lock()
            .map_err(|_| LinkError::new(ErrorKind::Fs, "设备注册表锁已损坏"))?;
        Ok(inner.file.devices.clone())
    }

    /// Constant-time token lookup. Updates `last_seen_at` at most once per
    /// device per 60 seconds.
    pub fn authenticate(&self, token: &str) -> Result<Option<DeviceRecord>> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| LinkError::new(ErrorKind::Fs, "设备注册表锁已损坏"))?;
        Self::reload_locked(&mut inner, &self.path)?;
        let candidate = crypto::sha256_hex(token.as_bytes());
        let candidate_bytes = candidate.as_bytes();
        let mut found: Option<usize> = None;
        // Always scan every record so timing does not reveal record order.
        for (index, device) in inner.file.devices.iter().enumerate() {
            let equal = crypto::constant_time_eq(candidate_bytes, device.token_sha256.as_bytes());
            if equal && !device.revoked && found.is_none() {
                found = Some(index);
            }
        }
        let Some(index) = found else {
            return Ok(None);
        };
        let device_id = inner.file.devices[index].device_id.clone();
        let now_mono = Instant::now();
        let should_update = inner
            .last_seen_writes
            .get(&device_id)
            .is_none_or(|last| now_mono.duration_since(*last) >= LAST_SEEN_THROTTLE);
        if should_update {
            inner.file.devices[index].last_seen_at = util::now_iso8601();
            inner.last_seen_writes.insert(device_id, now_mono);
            // Best-effort: an auth must not fail just because last_seen could
            // not be persisted on a temporary read-only filesystem.
            if file_stamp(&self.path) == inner.stamp {
                if let Err(err) = Self::persist_locked(&mut inner, &self.path) {
                    eprintln!("linksave: 无法更新设备最近使用时间：{}", err.message());
                }
            }
        }
        Ok(Some(inner.file.devices[index].clone()))
    }

    pub fn find_active_device(&self, device_id: &str) -> Result<Option<DeviceRecord>> {
        self.reload()?;
        let inner = self
            .inner
            .lock()
            .map_err(|_| LinkError::new(ErrorKind::Fs, "设备注册表锁已损坏"))?;
        Ok(inner
            .file
            .devices
            .iter()
            .find(|device| device.device_id == device_id && !device.revoked)
            .cloned())
    }

    /// Generate a fresh 256-bit token and register its SHA-256.
    pub fn issue_device(
        &self,
        name: &str,
    ) -> std::result::Result<(DeviceRecord, String), ApiError> {
        let token = crypto::base64url_encode(&crypto::random_bytes(32).map_err(|err| {
            ApiError::new(500, "io", format!("无法生成设备 token：{}", err.message()))
        })?);
        let record = self
            .register_with_token(name, &token)
            .map_err(|err| match err.kind() {
                ErrorKind::Config => ApiError::conflict("busy", err.message()),
                _ => ApiError::new(500, "io", err.message()),
            })?;
        Ok((record, token))
    }

    pub fn register_with_token(&self, name: &str, token: &str) -> Result<DeviceRecord> {
        self.register_marked(name, token, false)
    }

    fn register_marked(&self, name: &str, token: &str, is_self: bool) -> Result<DeviceRecord> {
        let name = validate_device_name(name)?;
        let token_hash = crypto::sha256_hex(token.as_bytes());
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| LinkError::new(ErrorKind::Fs, "设备注册表锁已损坏"))?;
        Self::reload_locked(&mut inner, &self.path)?;
        if inner
            .file
            .devices
            .iter()
            .filter(|d| !d.revoked && !d.is_self)
            .count()
            >= MAX_DEVICES
        {
            return Err(LinkError::config(format!(
                "已配对设备达到上限（{MAX_DEVICES}）"
            )));
        }
        let mut device_id = String::new();
        for _ in 0..8 {
            let candidate = format!(
                "dev_{}",
                &crypto::hex_encode(&crypto::random_bytes(8)?)[..16]
            );
            if !inner.file.devices.iter().any(|d| d.device_id == candidate) {
                device_id = candidate;
                break;
            }
        }
        if device_id.is_empty() {
            return Err(LinkError::new(ErrorKind::Fs, "无法生成唯一设备 id"));
        }
        let now = util::now_iso8601();
        let record = DeviceRecord {
            device_id,
            name,
            token_sha256: token_hash,
            created_at: now.clone(),
            last_seen_at: now,
            revoked: false,
            is_self,
        };
        inner.file.devices.push(record.clone());
        if let Err(err) = Self::persist_locked(&mut inner, &self.path) {
            inner.file.devices.pop();
            return Err(err);
        }
        Ok(record)
    }

    /// Self-enrollment helper: make sure a local `dev_*` record exists for the
    /// token stored in the host's own `lan-self` config entry. Returns the
    /// device id (existing or newly generated).
    pub fn ensure_self_device(
        &self,
        preferred_device_id: Option<&str>,
        token: &str,
        name: &str,
    ) -> Result<String> {
        let token_hash = crypto::sha256_hex(token.as_bytes());
        {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| LinkError::new(ErrorKind::Fs, "设备注册表锁已损坏"))?;
            Self::reload_locked(&mut inner, &self.path)?;
            if let Some(device) = inner.file.devices.iter().find(|device| {
                !device.revoked
                    && crypto::constant_time_eq(
                        device.token_sha256.as_bytes(),
                        token_hash.as_bytes(),
                    )
            }) {
                let id = device.device_id.clone();
                // If the same token is already registered, reuse that active
                // record rather than creating a duplicate device entry.
                let _ = preferred_device_id;
                return Ok(id);
            }
        }
        let record = self.register_marked(name, token, true)?;
        Ok(record.device_id)
    }
}

pub fn validate_device_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 {
        return Err(LinkError::config("设备名称必须为 1–64 个字符"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(LinkError::config("设备名称不能包含控制字符"));
    }
    Ok(trimmed.to_string())
}

/// Revoke a device in `devices.json` atomically.
pub fn revoke_device(lan_dir: &Path, device_id: &str) -> Result<DeviceRecord> {
    let path = devices_path(lan_dir);
    let mut file = read_devices_file(&path)?;
    let index = file
        .devices
        .iter()
        .position(|device| device.device_id == device_id)
        .ok_or_else(|| LinkError::config(format!("未找到已配对设备 {device_id}")))?;
    file.devices[index].revoked = true;
    write_devices_file(&path, &file)?;
    Ok(file.devices[index].clone())
}

pub fn list_devices(lan_dir: &Path) -> Result<Vec<DeviceRecord>> {
    Ok(read_devices_file(&devices_path(lan_dir))?.devices)
}

/// Exclusive single-host lock at `<Lan>/host.lock`.
pub struct HostLock {
    file: File,
}

impl HostLock {
    pub fn acquire(lan_dir: &Path) -> Result<HostLock> {
        std::fs::create_dir_all(lan_dir)
            .map_err(|err| fs_error(format!("无法创建 {}", lan_dir.display()), err))?;
        let path = lan_dir.join("host.lock");
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|err| fs_error(format!("无法打开 {}", path.display()), err))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(_) => {
                return Err(LinkError::new(
                    ErrorKind::Busy,
                    format!("已有 LAN host 正在运行（{} 被占用）", path.display()),
                ))
            }
        }
        let _ = file.set_len(0);
        let _ = writeln!(
            file,
            "pid={} started={}",
            std::process::id(),
            util::now_iso8601()
        );
        let _ = file.sync_all();
        Ok(HostLock { file })
    }
}

impl Drop for HostLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::unique_suffix;

    fn temp_lan(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("linksave-lan-reg-{tag}-{}", unique_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn registry_issues_hashed_tokens_and_reloads_revocations() {
        let dir = temp_lan("revoke");
        let registry = Registry::load(&dir).unwrap();
        let (record, token) = registry.issue_device("B 的掌机").unwrap();
        assert!(record.device_id.starts_with("dev_"));
        assert_eq!(record.token_sha256.len(), 64);
        let raw = std::fs::read_to_string(dir.join("devices.json")).unwrap();
        assert!(!raw.contains(&token));
        assert!(registry.authenticate(&token).unwrap().is_some());
        assert!(registry.authenticate("wrong-token").unwrap().is_none());

        // Another process-style registry writes the revocation; the running
        // registry sees it on the next authentication.
        revoke_device(&dir, &record.device_id).unwrap();
        assert!(registry.authenticate(&token).unwrap().is_none());
        assert!(list_devices(&dir).unwrap()[0].revoked);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn registry_enforces_device_limit() {
        let dir = temp_lan("limit");
        let registry = Registry::load(&dir).unwrap();
        for index in 0..MAX_DEVICES {
            registry
                .register_with_token(&format!("dev{index}"), &format!("token-{index}"))
                .unwrap();
        }
        assert_eq!(
            registry
                .register_with_token("overflow", "token-x")
                .unwrap_err()
                .kind(),
            ErrorKind::Config
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_lock_is_exclusive() {
        let dir = temp_lan("lock");
        let first = HostLock::acquire(&dir).unwrap();
        let err = HostLock::acquire(&dir)
            .err()
            .expect("second lock must fail");
        assert_eq!(err.kind(), ErrorKind::Busy);
        drop(first);
        let _second = HostLock::acquire(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
