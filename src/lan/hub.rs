//! Filesystem-backed LAN hub object store.
//!
//! The hub directory is a standard LinkSave V2 cloud root (`layout.json`,
//! `meta.json`, unit payloads). All object paths are validated and walked
//! without following symlinks. Mutating operations take the exclusive hub
//! write lock; reads take the shared lock, so a reader never observes the
//! brief rename window during an atomic unit swap.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use serde::Serialize;

use crate::error::{fs_error, ErrorKind, LinkError, Result};
use crate::lan::paths::{self, split_temp_name, META_NAME};
use crate::lan::tx::{self, TxKey, UploadTx};
use crate::lan::ApiError;
use crate::store;
use crate::util;

#[derive(Clone, Debug, Serialize)]
pub struct ObjectEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
}

pub struct Hub {
    root: PathBuf,
    staging: PathBuf,
    tx: Mutex<HashMap<TxKey, UploadTx>>,
    rw: RwLock<()>,
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub")
            .field("root", &self.root)
            .field("staging", &self.staging)
            .finish_non_exhaustive()
    }
}

fn io_err(context: impl Into<String>, err: std::io::Error) -> ApiError {
    ApiError::io(format!("{}：{err}", context.into()))
}

fn is_internal_name(name: &str) -> bool {
    name == ".linksave-server" || name == ".linksave-lan"
}

fn modified_iso(metadata: &std::fs::Metadata) -> Option<String> {
    let modified = metadata.modified().ok()?;
    let duration = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(util::iso8601(duration.as_secs() as i64))
}

fn entry_from_path(name: String, path: &Path) -> std::io::Result<ObjectEntry> {
    let metadata = std::fs::symlink_metadata(path)?;
    let is_dir = metadata.is_dir();
    Ok(ObjectEntry {
        name,
        is_dir,
        size: if is_dir { 0 } else { metadata.len() },
        modified: modified_iso(&metadata),
    })
}

fn join_path(root: &Path, segments: &[String]) -> PathBuf {
    let mut path = root.to_path_buf();
    for segment in segments {
        path.push(segment);
    }
    path
}

impl Hub {
    pub fn open(hub_dir: &Path, staging_dir: &Path) -> Result<Hub> {
        std::fs::create_dir_all(hub_dir)
            .map_err(|err| fs_error(format!("无法创建 {}", hub_dir.display()), err))?;
        std::fs::create_dir_all(staging_dir)
            .map_err(|err| fs_error(format!("无法创建 {}", staging_dir.display()), err))?;
        for dir in [hub_dir, staging_dir] {
            let meta = std::fs::symlink_metadata(dir)
                .map_err(|err| fs_error(format!("无法读取 {}", dir.display()), err))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(LinkError::new(
                    ErrorKind::Fs,
                    format!("{} 必须是非符号链接目录", dir.display()),
                ));
            }
        }
        tx::recover_staging(hub_dir, staging_dir)
            .map_err(|err| fs_error("清理 LAN staging 失败", err))?;
        Ok(Hub {
            root: hub_dir.to_path_buf(),
            staging: staging_dir.to_path_buf(),
            tx: Mutex::new(HashMap::new()),
            rw: RwLock::new(()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn read_lock(&self) -> Result<std::sync::RwLockReadGuard<'_, ()>> {
        self.rw
            .read()
            .map_err(|_| LinkError::new(ErrorKind::Fs, "hub 读锁已损坏"))
    }

    fn write_lock(&self) -> Result<std::sync::RwLockWriteGuard<'_, ()>> {
        self.rw
            .write()
            .map_err(|_| LinkError::new(ErrorKind::Fs, "hub 写锁已损坏"))
    }

    /// Resolve an existing path under the hub root, rejecting symlinks and
    /// implementation-internal names.
    fn resolve_existing(&self, segments: &[String]) -> std::result::Result<PathBuf, ApiError> {
        if segments.iter().any(|segment| is_internal_name(segment)) {
            return Err(ApiError::not_found("object not found"));
        }
        let mut path = self.root.clone();
        for (index, segment) in segments.iter().enumerate() {
            path.push(segment);
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(ApiError::not_found("object not found"));
                }
                Err(err) => return Err(io_err(format!("无法访问 {}", segment), err)),
            };
            if metadata.file_type().is_symlink() {
                return Err(ApiError::bad_request("路径包含符号链接"));
            }
            if index + 1 < segments.len() && !metadata.is_dir() {
                return Err(ApiError::conflict(
                    "conflict",
                    "path component is not a directory",
                ));
            }
        }
        Ok(path)
    }

    /// Resolve an existing parent directory for a write target.
    fn resolve_parent(&self, parent_segments: &[String]) -> std::result::Result<PathBuf, ApiError> {
        let parent = self.resolve_existing(parent_segments).map_err(|err| {
            if err.status == 404 {
                ApiError::conflict("conflict", "parent directory does not exist")
            } else {
                err
            }
        })?;
        let metadata =
            std::fs::symlink_metadata(&parent).map_err(|err| io_err("无法读取父目录", err))?;
        if !metadata.is_dir() {
            return Err(ApiError::conflict(
                "conflict",
                "parent path is not a directory",
            ));
        }
        Ok(parent)
    }

    /// Validate every existing component of a prospective unit-parent chain
    /// (rejecting symlinks/non-directories) while allowing missing trailing
    /// components that a first publish will create.
    fn check_parent_chain(&self, segments: &[String]) -> std::result::Result<(), ApiError> {
        let mut path = self.root.clone();
        for segment in segments {
            path.push(segment);
            match std::fs::symlink_metadata(&path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(ApiError::bad_request("路径包含符号链接"));
                    }
                    if !meta.is_dir() {
                        return Err(ApiError::conflict(
                            "conflict",
                            "path component is not a directory",
                        ));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
                Err(err) => return Err(io_err("无法检查目录路径", err)),
            }
        }
        Ok(())
    }

    fn exists_nofollow(path: &Path) -> std::result::Result<bool, ApiError> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                Err(ApiError::bad_request("目标路径是符号链接"))
            }
            Ok(_) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(io_err("无法检查目标路径", err)),
        }
    }

    fn active_unit_has_meta(
        &self,
        unit_segments: &[String],
    ) -> std::result::Result<bool, ApiError> {
        let unit_path = join_path(&self.root, unit_segments);
        Ok(!tx::active_meta_hash(&unit_path)?.is_empty())
    }

    fn is_direct_active_object(&self, segments: &[String]) -> std::result::Result<bool, ApiError> {
        if segments.len() < 2 {
            return Ok(false);
        }
        let parent = &segments[..segments.len() - 1];
        if !paths::looks_like_save_unit_dir(parent) {
            return Ok(false);
        }
        self.active_unit_has_meta(parent)
    }

    pub fn get_raw(&self, segments: &[String]) -> std::result::Result<Vec<u8>, ApiError> {
        let _guard = self
            .read_lock()
            .map_err(|err| ApiError::io(err.message()))?;
        let path = self.resolve_existing(segments)?;
        let meta = std::fs::symlink_metadata(&path).map_err(|err| io_err("无法读取对象", err))?;
        if meta.is_dir() {
            return Err(ApiError::conflict("conflict", "object is a directory"));
        }
        std::fs::read(&path).map_err(|err| io_err("无法读取对象内容", err))
    }

    pub fn stat(&self, segments: &[String]) -> std::result::Result<ObjectEntry, ApiError> {
        let _guard = self
            .read_lock()
            .map_err(|err| ApiError::io(err.message()))?;
        let path = self.resolve_existing(segments)?;
        let name = segments.last().cloned().unwrap_or_default();
        entry_from_path(name, &path).map_err(|err| io_err("无法读取对象属性", err))
    }

    pub fn list(&self, segments: &[String]) -> std::result::Result<Vec<ObjectEntry>, ApiError> {
        let _guard = self
            .read_lock()
            .map_err(|err| ApiError::io(err.message()))?;
        let path = self.resolve_existing(segments)?;
        let meta = std::fs::symlink_metadata(&path).map_err(|err| io_err("无法读取目录", err))?;
        if !meta.is_dir() {
            return Err(ApiError::conflict("conflict", "object is not a directory"));
        }
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&path).map_err(|err| io_err("无法列出目录", err))? {
            let entry = entry.map_err(|err| io_err("读取目录条目失败", err))?;
            let name = entry.file_name().to_string_lossy().to_string();
            if is_internal_name(&name) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            match entry_from_path(name, &entry.path()) {
                Ok(object) => entries.push(object),
                Err(_) => continue,
            }
        }
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(entries)
    }

    pub fn mkdir(&self, segments: &[String]) -> std::result::Result<bool, ApiError> {
        let _guard = self
            .write_lock()
            .map_err(|err| ApiError::io(err.message()))?;
        if segments.is_empty() {
            std::fs::create_dir_all(&self.root)
                .map_err(|err| io_err("无法创建 hub 根目录", err))?;
            return Ok(false);
        }
        if segments.iter().any(|segment| is_internal_name(segment)) {
            return Err(ApiError::bad_request("保留名称不能用作目录"));
        }
        let mut path = self.root.clone();
        let mut created = false;
        for segment in segments {
            path.push(segment);
            match std::fs::symlink_metadata(&path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(ApiError::bad_request("路径包含符号链接"));
                    }
                    if !meta.is_dir() {
                        return Err(ApiError::conflict(
                            "conflict",
                            "path component is not a directory",
                        ));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::create_dir(&path)
                        .map_err(|err| io_err(format!("无法创建目录 {segment}"), err))?;
                    created = true;
                }
                Err(err) => return Err(io_err("无法检查目录", err)),
            }
        }
        Ok(created)
    }

    /// PUT an object. Returns `true` when a new file was created.
    pub fn put(&self, segments: &[String], bytes: &[u8]) -> std::result::Result<bool, ApiError> {
        if segments.is_empty() {
            return Err(ApiError::bad_request("cannot write the storage root"));
        }
        let _guard = self
            .write_lock()
            .map_err(|err| ApiError::io(err.message()))?;
        let base = segments.last().expect("non-empty checked");
        let parent = &segments[..segments.len() - 1];
        if segments.iter().any(|segment| is_internal_name(segment)) {
            return Err(ApiError::bad_request("保留名称不能使用"));
        }
        // Active-unit temp uploads are staged in the transaction area.
        if paths::is_unit_temp_path(segments) {
            self.check_parent_chain(parent)?;
            let Some((logical, token)) = split_temp_name(base) else {
                return Err(ApiError::bad_request("临时对象名无效"));
            };
            let staging = self.staging.clone();
            let hub_dir = self.root.clone();
            let mut table = self
                .tx
                .lock()
                .map_err(|_| ApiError::new(500, "io", "事务表锁已损坏"))?;
            tx::put_temp(
                &hub_dir, &staging, &mut table, parent, base, &logical, &token, bytes,
            )?;
            return Ok(true);
        }
        // Direct overwrite of an active save unit is forbidden when its
        // committed meta exists; payloads must use temp + MOVE.
        if split_temp_name(base).is_none() && self.is_direct_active_object(segments)? {
            return Err(ApiError::conflict(
                "use_atomic_move",
                "direct writes to an active save unit are not allowed; upload a temporary file and MOVE it into place",
            ));
        }
        let parent_path = self.resolve_parent(parent)?;
        let target = parent_path.join(base);
        let existed = Self::exists_nofollow(&target)?;
        if existed {
            let meta =
                std::fs::symlink_metadata(&target).map_err(|err| io_err("无法读取目标", err))?;
            if meta.is_dir() {
                return Err(ApiError::conflict("conflict", "target is a directory"));
            }
        }
        // Stage on the same filesystem (under Lan/staging), fsync, then rename.
        let temp = self
            .staging
            .join(format!("put-{}.tmp", util::unique_suffix()));
        store::write_file_sync(&temp, bytes)
            .map_err(|err| ApiError::io(format!("写入暂存对象失败：{}", err.message())))?;
        let result = match std::fs::rename(&temp, &target) {
            Ok(()) => Ok(()),
            Err(first) => {
                // Windows may refuse rename-over-existing on some filesystems.
                if existed && target.is_file() {
                    std::fs::remove_file(&target)
                        .and_then(|_| std::fs::rename(&temp, &target))
                        .map_err(|_| first)
                } else {
                    Err(first)
                }
            }
        };
        if let Err(err) = result {
            let _ = std::fs::remove_file(&temp);
            return Err(io_err("原子写入对象失败", err));
        }
        store::sync_dir(&target);
        Ok(!existed)
    }

    pub fn delete(&self, segments: &[String]) -> std::result::Result<bool, ApiError> {
        if segments.is_empty() {
            return Err(ApiError::bad_request("cannot delete the storage root"));
        }
        let _guard = self
            .write_lock()
            .map_err(|err| ApiError::io(err.message()))?;
        let base = segments.last().expect("non-empty checked");
        let parent = &segments[..segments.len() - 1];
        if paths::is_unit_temp_path(segments) {
            self.check_parent_chain(parent)?;
            let Some((_logical, token)) = split_temp_name(base) else {
                return Err(ApiError::bad_request("临时对象名无效"));
            };
            let hub_dir = self.root.clone();
            let mut table = self
                .tx
                .lock()
                .map_err(|_| ApiError::new(500, "io", "事务表锁已损坏"))?;
            let removed = tx::remove_temp(&hub_dir, &mut table, parent, base, &token)?;
            if !removed {
                return Err(ApiError::not_found("object not found"));
            }
            return Ok(true);
        }
        let path = match self.resolve_existing(segments) {
            Ok(path) => path,
            Err(err) if err.status == 404 => return Ok(false),
            Err(err) => return Err(err),
        };
        let meta = std::fs::symlink_metadata(&path).map_err(|err| io_err("无法读取对象", err))?;
        if meta.is_dir() {
            let non_empty = std::fs::read_dir(&path)
                .map_err(|err| io_err("无法读取目录", err))?
                .next()
                .is_some();
            if non_empty {
                return Err(ApiError::conflict("conflict", "directory is not empty"));
            }
            std::fs::remove_dir(&path).map_err(|err| io_err("无法删除目录", err))?;
        } else {
            std::fs::remove_file(&path).map_err(|err| io_err("无法删除对象", err))?;
        }
        Ok(true)
    }

    pub fn move_object(
        &self,
        from: &[String],
        to: &[String],
        overwrite: bool,
    ) -> std::result::Result<(), ApiError> {
        if from.is_empty() || to.is_empty() {
            return Err(ApiError::bad_request("from/to 不能为空"));
        }
        let _guard = self
            .write_lock()
            .map_err(|err| ApiError::io(err.message()))?;
        let from_base = from.last().expect("non-empty checked");
        let to_base = to.last().expect("non-empty checked");
        let from_parent = &from[..from.len() - 1];
        let to_parent = &to[..to.len() - 1];
        if from
            .iter()
            .chain(to.iter())
            .any(|segment| is_internal_name(segment))
        {
            return Err(ApiError::bad_request("保留名称不能使用"));
        }

        // Temp move inside an active unit: transaction path.
        if paths::is_unit_temp_path(from) {
            self.check_parent_chain(from_parent)?;
            let Some((logical, token)) = split_temp_name(from_base) else {
                return Err(ApiError::bad_request("临时对象名无效"));
            };
            if from_parent != to_parent {
                return Err(ApiError::bad_request("临时文件只能移到同一单元目录"));
            }
            if to_base != &logical || !paths::looks_like_save_unit_dir(from_parent) {
                return Err(ApiError::bad_request("临时文件只能移动到对应的逻辑对象名"));
            }
            let hub_dir = self.root.clone();
            let staging = self.staging.clone();
            let mut table = self
                .tx
                .lock()
                .map_err(|_| ApiError::new(500, "io", "事务表锁已损坏"))?;
            if logical == META_NAME {
                return tx::commit_meta(
                    &hub_dir,
                    &staging,
                    &mut table,
                    from_parent,
                    from_base,
                    &token,
                );
            }
            return tx::move_temp_to_payload(
                &hub_dir,
                &mut table,
                from_parent,
                from_base,
                &logical,
                &token,
            );
        }

        // Ordinary MOVE. Never let it bypass active-unit protection or move a
        // whole save-unit directory.
        if paths::looks_like_save_unit_dir(from) || paths::looks_like_save_unit_dir(to) {
            return Err(ApiError::conflict(
                "use_atomic_move",
                "active save-unit directories cannot be moved directly",
            ));
        }
        for candidate in [from, to] {
            if paths::looks_like_save_unit_dir(&candidate[..candidate.len().saturating_sub(1)])
                && self.is_direct_active_object(candidate)?
            {
                return Err(ApiError::conflict(
                    "use_atomic_move",
                    "direct writes to an active save unit are not allowed",
                ));
            }
        }
        if from == to {
            self.resolve_existing(from)?;
            return Ok(());
        }
        let source = self.resolve_existing(from)?;
        let source_meta =
            std::fs::symlink_metadata(&source).map_err(|err| io_err("无法读取源对象", err))?;
        let dest_parent = self.resolve_parent(to_parent)?;
        let destination = dest_parent.join(to_base);
        let dest_exists = Self::exists_nofollow(&destination)?;
        if dest_exists {
            if !overwrite {
                return Err(ApiError::conflict("conflict", "destination already exists"));
            }
            let dest_meta = std::fs::symlink_metadata(&destination)
                .map_err(|err| io_err("无法读取目标对象", err))?;
            if dest_meta.is_dir() {
                return Err(ApiError::conflict("conflict", "target is a directory"));
            }
        }
        if source_meta.is_dir() {
            if dest_exists {
                return Err(ApiError::conflict("conflict", "target already exists"));
            }
            let source_norm = source.to_string_lossy().replace('\\', "/");
            let dest_norm = destination.to_string_lossy().replace('\\', "/");
            if dest_norm.starts_with(&format!("{source_norm}/")) {
                return Err(ApiError::bad_request("cannot move a directory into itself"));
            }
            std::fs::rename(&source, &destination).map_err(|err| io_err("移动目录失败", err))?;
            return Ok(());
        }
        let result = match std::fs::rename(&source, &destination) {
            Ok(()) => Ok(()),
            Err(first) => {
                if dest_exists && destination.is_file() {
                    std::fs::remove_file(&destination)
                        .and_then(|_| std::fs::rename(&source, &destination))
                        .map_err(|_| first)
                } else {
                    Err(first)
                }
            }
        };
        result.map_err(|err| io_err("移动对象失败", err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash;
    use crate::lan::paths::parse_object_path;
    use crate::meta::Meta;
    use crate::util::unique_suffix;

    fn hub(tag: &str) -> (Hub, PathBuf) {
        let base = std::env::temp_dir().join(format!("linksave-lan-hub-{tag}-{}", unique_suffix()));
        let hub_dir = base.join("hub");
        let staging = base.join("staging");
        (Hub::open(&hub_dir, &staging).unwrap(), base)
    }

    fn segs(raw: &str) -> Vec<String> {
        parse_object_path(raw, false).unwrap()
    }

    #[test]
    fn ordinary_objects_roundtrip_list_stat_and_delete() {
        let (hub, base) = hub("ordinary");
        assert!(hub.mkdir(&segs("GBA")).unwrap());
        assert!(!hub.mkdir(&segs("GBA")).unwrap());
        assert!(hub.put(&segs("GBA/hello.txt"), b"hello").unwrap());
        assert!(!hub.put(&segs("GBA/hello.txt"), b"hello2").unwrap());
        assert_eq!(hub.get_raw(&segs("GBA/hello.txt")).unwrap(), b"hello2");
        assert_eq!(hub.stat(&segs("GBA/hello.txt")).unwrap().size, 6);
        let list = hub.list(&segs("GBA")).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "hello.txt");
        assert!(hub.delete(&segs("GBA/hello.txt")).unwrap());
        assert!(!hub.delete(&segs("GBA/hello.txt")).unwrap());
        assert_eq!(hub.list(&segs("GBA")).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn symlinks_are_never_followed() {
        let (hub, base) = hub("symlink");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            std::fs::write(base.join("secret.txt"), b"top secret").unwrap();
            symlink(base.join("secret.txt"), hub.root().join("leak.txt")).unwrap();
            let err = hub.get_raw(&segs("leak.txt")).unwrap_err();
            assert_eq!(err.status, 400);
            assert!(hub.list(&[]).unwrap().is_empty());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::symlink_file;
            std::fs::write(base.join("secret.txt"), b"top secret").unwrap();
            if symlink_file(base.join("secret.txt"), hub.root().join("leak.txt")).is_ok() {
                let err = hub.get_raw(&segs("leak.txt")).unwrap_err();
                assert_eq!(err.status, 400);
                assert!(hub.list(&[]).unwrap().is_empty());
            }
        }
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn active_unit_requires_atomic_commit_and_direct_put_is_rejected() {
        let (hub, base) = hub("tx");
        let sha = "f".repeat(64);
        let unit = format!("GBA/{sha}/sav");
        hub.mkdir(&segs(&unit)).unwrap();
        let meta = Meta::build_sav(
            &crate::unit::Unit::new("GBA", "mgba", "game")
                .unwrap()
                .with_rom_sha256(&sha)
                .unwrap(),
            1,
            "dev",
            &("game.sav".to_string(), 3, hash::sha256_hex(b"old")),
            None,
        );
        hub.put(&segs(&format!("{unit}/game.sav")), b"old").unwrap();
        hub.put(
            &segs(&format!("{unit}/meta.json")),
            &meta.to_bytes().unwrap(),
        )
        .unwrap();
        let err = hub
            .put(&segs(&format!("{unit}/game.sav")), b"hack")
            .unwrap_err();
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "use_atomic_move");
        let err = hub
            .put(&segs(&format!("{unit}/meta.json")), b"{}")
            .unwrap_err();
        assert_eq!(err.code, "use_atomic_move");

        // Correct temp upload + move + meta commit.
        let token = "tx1";
        let new = b"new";
        hub.put(&segs(&format!("{unit}/game.sav.linksave-tmp.{token}")), new)
            .unwrap();
        hub.move_object(
            &segs(&format!("{unit}/game.sav.linksave-tmp.{token}")),
            &segs(&format!("{unit}/game.sav")),
            true,
        )
        .unwrap();
        let meta2 = Meta::build_sav(
            &crate::unit::Unit::new("GBA", "mgba", "game")
                .unwrap()
                .with_rom_sha256(&sha)
                .unwrap(),
            2,
            "dev",
            &("game.sav".to_string(), 3, hash::sha256_hex(new)),
            Some(&meta),
        );
        hub.put(
            &segs(&format!("{unit}/meta.json.linksave-tmp.{token}")),
            &meta2.to_bytes().unwrap(),
        )
        .unwrap();
        hub.move_object(
            &segs(&format!("{unit}/meta.json.linksave-tmp.{token}")),
            &segs(&format!("{unit}/meta.json")),
            true,
        )
        .unwrap();
        assert_eq!(
            hub.get_raw(&segs(&format!("{unit}/game.sav"))).unwrap(),
            new
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn path_traversal_and_reserved_names_are_rejected() {
        let (hub, base) = hub("paths");
        for bad in ["../x", "a/../b", "CON", "a: b"] {
            assert!(paths::parse_object_path(bad, false).is_err());
        }
        let _ = std::fs::remove_dir_all(base);
        let _ = hub;
    }
}
