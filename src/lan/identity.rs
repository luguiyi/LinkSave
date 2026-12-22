//! Persistent LAN host identity, hub metadata, layout bootstrap and local
//! network address discovery.

use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PublicKeyData};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};

use crate::error::{fs_error, ErrorKind, LinkError, Result};
use crate::lan::crypto;
use crate::store;
use crate::unit::{Kind, Layout};
use crate::util;

pub const IDENTITY_VERSION: u32 = 1;
pub const HUB_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IdentityFile {
    pub version: u32,
    pub host_id: String,
    pub public_key: String,
    pub spki_sha256: String,
    pub created_at: String,
}

#[derive(Clone)]
pub struct HostIdentity {
    pub key_pem: String,
    pub public_key_der: Vec<u8>,
    pub spki_sha256: String,
    pub host_id: String,
    pub created_at: String,
}

impl std::fmt::Debug for HostIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostIdentity")
            .field("host_id", &self.host_id)
            .field("spki_sha256", &self.spki_sha256)
            .field("created_at", &self.created_at)
            .finish_non_exhaustive()
    }
}

pub fn identity_key_path(lan_dir: &Path) -> PathBuf {
    lan_dir.join("identity.key")
}

pub fn identity_json_path(lan_dir: &Path) -> PathBuf {
    lan_dir.join("identity.json")
}

fn key_pair_from_pem(pem: &str) -> Result<KeyPair> {
    KeyPair::from_pem(pem)
        .map_err(|err| LinkError::new(ErrorKind::Fs, format!("主机私钥解析失败：{err}")))
}

fn derive_spki(key: &KeyPair) -> Vec<u8> {
    key.subject_public_key_info()
}

fn host_id_from_spki_hash(hash: &[u8; 32]) -> String {
    let hex = crypto::hex_encode(hash);
    format!("lh_{}", &hex[..16])
}

impl HostIdentity {
    /// Load the persistent identity, or generate it on the very first host
    /// start. A half-present identity (only key or only metadata) is reported
    /// as an error instead of silently replacing the key.
    pub fn load_or_create(lan_dir: &Path) -> Result<HostIdentity> {
        let key_path = identity_key_path(lan_dir);
        let json_path = identity_json_path(lan_dir);
        let key_exists = key_path.exists();
        let json_exists = json_path.exists();
        match (key_exists, json_exists) {
            (true, true) => {
                let key_pem = std::fs::read_to_string(&key_path)
                    .map_err(|err| fs_error(format!("无法读取 {}", key_path.display()), err))?;
                let meta_bytes = std::fs::read(&json_path)
                    .map_err(|err| fs_error(format!("无法读取 {}", json_path.display()), err))?;
                let meta: IdentityFile = serde_json::from_slice(&meta_bytes).map_err(|err| {
                    LinkError::new(
                        ErrorKind::Fs,
                        format!("{} 格式无效：{err}", json_path.display()),
                    )
                })?;
                if meta.version != IDENTITY_VERSION {
                    return Err(LinkError::new(
                        ErrorKind::Fs,
                        format!("主机身份版本不支持：{}", meta.version),
                    ));
                }
                let key = key_pair_from_pem(&key_pem)?;
                let public_key_der = derive_spki(&key);
                let hash = crypto::sha256(&public_key_der);
                let spki_sha256 = crypto::hex_encode(&hash);
                let host_id = host_id_from_spki_hash(&hash);
                if !crypto::constant_time_eq(spki_sha256.as_bytes(), meta.spki_sha256.as_bytes())
                    || host_id != meta.host_id
                {
                    return Err(LinkError::new(
                        ErrorKind::Fs,
                        "主机身份文件不一致（identity.key 与 identity.json 不匹配）",
                    ));
                }
                Ok(HostIdentity {
                    key_pem,
                    public_key_der,
                    spki_sha256,
                    host_id,
                    created_at: meta.created_at,
                })
            }
            (false, false) => {
                std::fs::create_dir_all(lan_dir)
                    .map_err(|err| fs_error(format!("无法创建 {}", lan_dir.display()), err))?;
                let key = KeyPair::generate().map_err(|err| {
                    LinkError::new(ErrorKind::Fs, format!("无法生成主机私钥：{err}"))
                })?;
                let key_pem = key.serialize_pem();
                let public_key_der = derive_spki(&key);
                let hash = crypto::sha256(&public_key_der);
                let spki_sha256 = crypto::hex_encode(&hash);
                let host_id = host_id_from_spki_hash(&hash);
                let created_at = util::now_iso8601();
                let meta = IdentityFile {
                    version: IDENTITY_VERSION,
                    host_id: host_id.clone(),
                    public_key: crypto::hex_encode(&public_key_der),
                    spki_sha256: spki_sha256.clone(),
                    created_at: created_at.clone(),
                };
                store::atomic_write(&key_path, key_pem.as_bytes())?;
                restrict_private(&key_path);
                let meta_bytes = serde_json::to_vec_pretty(&meta).map_err(|err| {
                    LinkError::new(ErrorKind::Fs, format!("身份序列化失败：{err}"))
                })?;
                store::atomic_write(&json_path, &meta_bytes)?;
                Ok(HostIdentity {
                    key_pem,
                    public_key_der,
                    spki_sha256,
                    host_id,
                    created_at,
                })
            }
            _ => Err(LinkError::new(
                ErrorKind::Fs,
                format!(
                    "主机身份文件不完整（{} 与 {} 必须同时存在）；可运行 lan reset 后重新配对",
                    key_path.display(),
                    json_path.display()
                ),
            )),
        }
    }

    /// Build the rustls server config from the persistent key. A fresh
    /// self-signed certificate is generated at startup, but its public key —
    /// the SPKI pin guests trust — never changes.
    pub fn tls_server_config(&self, ips: &[Ipv4Addr]) -> Result<Arc<rustls::ServerConfig>> {
        let key = key_pair_from_pem(&self.key_pem)?;
        let mut names = vec!["127.0.0.1".to_string(), "localhost".to_string()];
        for ip in ips {
            let text = ip.to_string();
            if !names.contains(&text) {
                names.push(text);
            }
        }
        let mut params = CertificateParams::new(names)
            .map_err(|err| LinkError::new(ErrorKind::Fs, format!("生成主机证书参数失败：{err}")))?;
        let mut name = DistinguishedName::new();
        name.push(DnType::CommonName, format!("LinkSave LAN {}", self.host_id));
        params.distinguished_name = name;
        let cert = params
            .self_signed(&key)
            .map_err(|err| LinkError::new(ErrorKind::Fs, format!("签发主机证书失败：{err}")))?;
        let cert_der = CertificateDer::from(cert.der().to_vec());
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der], key_der)
            .map_err(|err| LinkError::new(ErrorKind::Fs, format!("TLS 服务端配置失败：{err}")))?;
        Ok(Arc::new(config))
    }
}

fn restrict_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HubFile {
    pub version: u32,
    pub hub_id: String,
    pub app: String,
    pub created_at: String,
}

#[derive(Clone, Debug)]
pub struct HubInfo {
    pub hub_id: String,
    pub app: String,
    pub created_at: String,
    pub hub_dir: PathBuf,
}

pub fn hub_dir(lan_dir: &Path) -> PathBuf {
    lan_dir.join("hub")
}

pub fn hub_json_path(lan_dir: &Path) -> PathBuf {
    lan_dir.join("hub.json")
}

fn write_hub_json(lan_dir: &Path, app: &str, created_at: &str) -> Result<HubInfo> {
    let hub_id = format!("hub_{}", crypto::hex_encode(&crypto::random_bytes(16)?));
    let file = HubFile {
        version: HUB_VERSION,
        hub_id: hub_id.clone(),
        app: app.to_string(),
        created_at: created_at.to_string(),
    };
    let bytes = serde_json::to_vec_pretty(&file)
        .map_err(|err| LinkError::new(ErrorKind::Fs, format!("hub.json 序列化失败：{err}")))?;
    store::atomic_write(&hub_json_path(lan_dir), &bytes)?;
    Ok(HubInfo {
        hub_id,
        app: app.to_string(),
        created_at: created_at.to_string(),
        hub_dir: hub_dir(lan_dir),
    })
}

fn fresh_layout_bytes(app: &str) -> Result<Vec<u8>> {
    let layout = Layout {
        layout: 2,
        app: app.to_string(),
        units: Kind::all()
            .iter()
            .map(|kind| kind.as_str().to_string())
            .collect(),
    };
    layout.to_bytes()
}

/// Load or initialize `<Lan>/hub/` and `<Lan>/hub.json`.
///
/// - An existing hub keeps its `hub_id` while `hub/layout.json` and
///   `hub.json` agree with the requested app.
/// - A manually deleted hub directory is treated as a fresh hub: a new
///   `hub_id` is generated so guests receive `hub-changed` instead of mixing
///   baselines.
/// - A non-empty hub without `layout.json`, or an app mismatch, is a config
///   error (never silently adopted).
pub fn load_or_create_hub(lan_dir: &Path, requested_app: &str) -> Result<HubInfo> {
    let hub_dir = hub_dir(lan_dir);
    let layout_path = hub_dir.join("layout.json");
    let json_path = hub_json_path(lan_dir);

    let layout_bytes = match std::fs::read(&layout_path) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(fs_error(format!("无法读取 {}", layout_path.display()), err)),
    };
    let existing_json = match std::fs::read(&json_path) {
        Ok(bytes) => Some(serde_json::from_slice::<HubFile>(&bytes).map_err(|err| {
            LinkError::new(
                ErrorKind::Fs,
                format!("{} 格式无效：{err}", json_path.display()),
            )
        })?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(fs_error(format!("无法读取 {}", json_path.display()), err)),
    };

    if let Some(bytes) = layout_bytes {
        let layout = Layout::parse(&bytes).map_err(|err| {
            LinkError::config(format!("Lan/hub/layout.json 无效：{}", err.message()))
        })?;
        if layout.layout != 1 && layout.layout != 2 {
            return Err(LinkError::config(format!(
                "Lan/hub/layout.json 版本不支持：{}",
                layout.layout
            )));
        }
        if layout.app != requested_app {
            return Err(LinkError::config(format!(
                "hub 的 app=\"{}\" 与 --app/配置的 \"{requested_app}\" 不一致",
                layout.app
            )));
        }
        if let Some(meta) = existing_json {
            if meta.version != HUB_VERSION {
                return Err(LinkError::new(
                    ErrorKind::Fs,
                    format!("hub.json 版本不支持：{}", meta.version),
                ));
            }
            if meta.app != requested_app {
                return Err(LinkError::config(format!(
                    "hub.json 的 app=\"{}\" 与 --app/配置的 \"{requested_app}\" 不一致",
                    meta.app
                )));
            }
            if !meta.hub_id.starts_with("hub_") {
                return Err(LinkError::new(ErrorKind::Fs, "hub.json 的 hub_id 无效"));
            }
            std::fs::create_dir_all(&hub_dir)
                .map_err(|err| fs_error(format!("无法创建 {}", hub_dir.display()), err))?;
            return Ok(HubInfo {
                hub_id: meta.hub_id,
                app: meta.app,
                created_at: meta.created_at,
                hub_dir,
            });
        }
        // Hub layout exists but hub.json is missing: adopt the layout app and
        // generate a fresh hub identity (a new logical target).
        std::fs::create_dir_all(&hub_dir)
            .map_err(|err| fs_error(format!("无法创建 {}", hub_dir.display()), err))?;
        return write_hub_json(lan_dir, requested_app, &util::now_iso8601());
    }

    // No layout.json: only an absent/empty hub directory may be initialized.
    match std::fs::metadata(&hub_dir) {
        Ok(meta) if !meta.is_dir() => {
            return Err(LinkError::new(
                ErrorKind::Fs,
                format!("{} 不是目录", hub_dir.display()),
            ))
        }
        Ok(_) => {
            let non_empty = std::fs::read_dir(&hub_dir)
                .map_err(|err| fs_error(format!("无法读取 {}", hub_dir.display()), err))?
                .next()
                .is_some();
            if non_empty {
                return Err(LinkError::config(format!(
                    "{} 非空但缺少 layout.json，拒绝自动接管",
                    hub_dir.display()
                )));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(fs_error(format!("无法读取 {}", hub_dir.display()), err)),
    }
    std::fs::create_dir_all(&hub_dir)
        .map_err(|err| fs_error(format!("无法创建 {}", hub_dir.display()), err))?;
    let layout_bytes = fresh_layout_bytes(requested_app)?;
    store::atomic_write(&layout_path, &layout_bytes)?;
    write_hub_json(lan_dir, requested_app, &util::now_iso8601())
}

/// Return whether an IP may be accepted as a LAN source under the default
/// private-source policy.
pub fn is_private_source(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_source(IpAddr::V4(v4));
            }
            v6.is_loopback()
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || (v6.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

fn v4_is_private(v4: Ipv4Addr) -> bool {
    v4.is_private() || v4.is_link_local()
}

/// Non-loopback IPv4 addresses of this machine, private/link-local first.
pub fn local_ipv4_addresses() -> Vec<Ipv4Addr> {
    let mut private = Vec::new();
    let mut other = Vec::new();
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    for iface in interfaces {
        let IpAddr::V4(v4) = iface.ip() else {
            continue;
        };
        if v4.is_loopback() || v4.is_unspecified() {
            continue;
        }
        let bucket = if v4_is_private(v4) {
            &mut private
        } else {
            &mut other
        };
        if !bucket.contains(&v4) {
            bucket.push(v4);
        }
    }
    private.extend(other);
    private
}

/// Advertised addresses for a given listen IP and actual port. An explicit
/// loopback bind advertises loopback (used by local E2E tests and self sync);
/// `0.0.0.0` only advertises non-loopback interfaces.
pub fn advertised_ipv4(listen_ip: Ipv4Addr, _port: u16) -> Vec<Ipv4Addr> {
    if listen_ip.is_unspecified() {
        local_ipv4_addresses()
    } else {
        vec![listen_ip]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::unique_suffix;

    fn temp_lan(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("linksave-lan-{tag}-{}", unique_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn identity_is_stable_and_key_bound() {
        let dir = temp_lan("identity");
        let first = HostIdentity::load_or_create(&dir).unwrap();
        let second = HostIdentity::load_or_create(&dir).unwrap();
        assert_eq!(first.host_id, second.host_id);
        assert_eq!(first.spki_sha256, second.spki_sha256);
        assert_eq!(first.spki_sha256.len(), 64);
        assert_eq!(first.host_id, format!("lh_{}", &first.spki_sha256[..16]));
        assert_eq!(crypto::sha256_hex(&first.public_key_der), first.spki_sha256);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hub_is_persistent_and_recreated_after_manual_delete() {
        let dir = temp_lan("hub");
        let first = load_or_create_hub(&dir, "linksave").unwrap();
        let second = load_or_create_hub(&dir, "linksave").unwrap();
        assert_eq!(first.hub_id, second.hub_id);
        assert!(first.hub_id.starts_with("hub_"));
        assert!(hub_dir(&dir).join("layout.json").is_file());
        assert_eq!(
            load_or_create_hub(&dir, "other").unwrap_err().kind(),
            ErrorKind::Config
        );
        std::fs::remove_dir_all(hub_dir(&dir)).unwrap();
        let third = load_or_create_hub(&dir, "linksave").unwrap();
        assert_ne!(first.hub_id, third.hub_id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_source_filter_covers_rfc1918_link_local_and_loopback() {
        for good in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.43.10",
            "169.254.1.1",
        ] {
            assert!(is_private_source(good.parse().unwrap()), "{good}");
        }
        for bad in ["8.8.8.8", "172.32.0.1", "192.169.0.1"] {
            assert!(!is_private_source(bad.parse().unwrap()), "{bad}");
        }
    }
}
