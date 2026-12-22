//! Atomic save-unit upload transactions for the LAN host.
//!
//! Active save-unit directories (`<platform>/<sha>/sav` and
//! `<platform>/<sha>/state[/<scope>]`) are never modified in place by a staged
//! upload. Temporary PUTs live in `<Lan>/staging/tx-*`; payload MOVEs register
//! staged files; the `meta.json` MOVE validates the complete manifest and
//! publishes a freshly built unit directory via rename, with a journal so an
//! interrupted switch is recovered on the next host start.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::hash;
use crate::lan::paths::{self, join_segments, validate_segment, META_NAME, TEMP_MARKER};
use crate::lan::ApiError;
use crate::meta::{Meta, MetaFile};
use crate::store;
use crate::unit::Kind;
use crate::util;

pub type TxKey = (String, String);

pub struct UploadTx {
    pub unit_rel: String,
    pub token: String,
    pub base_meta_hash: String,
    pub dir: PathBuf,
    /// source temp basename -> staged temp file.
    pub temps: HashMap<String, PathBuf>,
    /// logical payload name -> staged payload file.
    pub files: HashMap<String, PathBuf>,
}

impl UploadTx {
    fn new(
        staging_dir: &Path,
        unit_rel: &str,
        token: &str,
        base_meta_hash: &str,
    ) -> std::io::Result<Self> {
        let dir = staging_dir.join(format!("tx-{}", util::unique_suffix()));
        std::fs::create_dir_all(&dir)?;
        Ok(UploadTx {
            unit_rel: unit_rel.to_string(),
            token: token.to_string(),
            base_meta_hash: base_meta_hash.to_string(),
            dir,
            temps: HashMap::new(),
            files: HashMap::new(),
        })
    }
}

pub fn tx_key(unit_dir: &[String], token: &str) -> TxKey {
    (join_segments(unit_dir), token.to_string())
}

fn io_err(context: impl Into<String>, err: std::io::Error) -> ApiError {
    ApiError::io(format!("{}：{err}", context.into()))
}

fn drop_tx(table: &mut HashMap<TxKey, UploadTx>, key: &TxKey) {
    if let Some(tx) = table.remove(key) {
        let _ = std::fs::remove_dir_all(&tx.dir);
    }
}

fn unit_path(hub_dir: &Path, unit_dir: &[String]) -> PathBuf {
    let mut path = hub_dir.to_path_buf();
    for segment in unit_dir {
        path.push(segment);
    }
    path
}

/// SHA-256 of the active `meta.json`, or empty when the unit has no committed
/// manifest yet.
pub fn active_meta_hash(unit_path: &Path) -> Result<String, ApiError> {
    let meta = unit_path.join(META_NAME);
    match std::fs::symlink_metadata(&meta) {
        Ok(info) if info.file_type().is_symlink() => {
            return Err(ApiError::io("活动单元 meta.json 是符号链接"));
        }
        Ok(info) if !info.is_file() => {
            return Err(ApiError::io("活动单元 meta.json 不是普通文件"));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(err) => return Err(io_err("无法读取活动单元 meta.json", err)),
    }
    let bytes = std::fs::read(&meta).map_err(|err| io_err("无法读取活动单元 meta.json", err))?;
    Ok(hash::sha256_hex(&bytes))
}

fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    match std::fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(first) => {
            // Windows rename-over-existing can fail; retry after removing the
            // staged destination (still inside the transaction directory).
            if destination.is_file() {
                std::fs::remove_file(destination)?;
                std::fs::rename(source, destination)
            } else {
                Err(first)
            }
        }
    }
}

/// Stage one `PUT <logical>.linksave-tmp.<token>` inside an active unit.
#[allow(clippy::too_many_arguments)]
pub fn put_temp(
    hub_dir: &Path,
    staging_dir: &Path,
    table: &mut HashMap<TxKey, UploadTx>,
    unit_dir: &[String],
    source_base: &str,
    logical: &str,
    token: &str,
    bytes: &[u8],
) -> Result<(), ApiError> {
    if let Err(reason) = validate_segment(logical) {
        return Err(ApiError::bad_request(format!(
            "临时对象目标名无效：{reason}"
        )));
    }
    if logical.contains(TEMP_MARKER) {
        return Err(ApiError::bad_request("临时对象目标名不能再包含临时标记"));
    }
    let unit_path = unit_path(hub_dir, unit_dir);
    let current_hash = active_meta_hash(&unit_path)?;
    let key = tx_key(unit_dir, token);
    if let Some(tx) = table.get(&key) {
        if tx.base_meta_hash != current_hash {
            drop_tx(table, &key);
            return Err(ApiError::conflict(
                "stale_base",
                "the target unit changed since this upload began",
            ));
        }
    } else {
        let tx = UploadTx::new(staging_dir, &join_segments(unit_dir), token, &current_hash)
            .map_err(|err| io_err("无法创建单元事务暂存目录", err))?;
        table.insert(key.clone(), tx);
    }
    let tx = table.get_mut(&key).expect("transaction inserted above");
    let temp_path = tx.dir.join(format!("temp-{}.bin", util::unique_suffix()));
    store::atomic_write(&temp_path, bytes)
        .map_err(|err| ApiError::io(format!("写入暂存对象失败：{}", err.message())))?;
    if let Some(old) = tx.temps.insert(source_base.to_string(), temp_path) {
        let _ = std::fs::remove_file(old);
    }
    Ok(())
}

/// Register a payload MOVE in its transaction without touching the active
/// unit directory.
pub fn move_temp_to_payload(
    hub_dir: &Path,
    table: &mut HashMap<TxKey, UploadTx>,
    unit_dir: &[String],
    source_base: &str,
    logical: &str,
    token: &str,
) -> Result<(), ApiError> {
    if let Err(reason) = validate_segment(logical) {
        return Err(ApiError::bad_request(format!("载荷文件名无效：{reason}")));
    }
    if logical == META_NAME || logical.contains(TEMP_MARKER) {
        return Err(ApiError::bad_request("无效的载荷目标名"));
    }
    let unit_path = unit_path(hub_dir, unit_dir);
    let current_hash = active_meta_hash(&unit_path)?;
    let key = tx_key(unit_dir, token);
    let Some(tx) = table.get_mut(&key) else {
        return Err(ApiError::not_found("pending upload transaction not found"));
    };
    if tx.base_meta_hash != current_hash {
        drop_tx(table, &key);
        return Err(ApiError::conflict(
            "stale_base",
            "the target unit changed since this upload began",
        ));
    }
    let Some(temp_path) = tx.temps.remove(source_base) else {
        return Err(ApiError::not_found("staged temporary object not found"));
    };
    let files_dir = tx.dir.join("files");
    std::fs::create_dir_all(&files_dir).map_err(|err| io_err("无法创建事务文件目录", err))?;
    let destination = files_dir.join(logical);
    replace_file(&temp_path, &destination).map_err(|err| io_err("无法登记暂存载荷", err))?;
    tx.files.insert(logical.to_string(), destination);
    Ok(())
}

/// Remove a staged temporary object (used by best-effort cleanup DELETE).
pub fn remove_temp(
    hub_dir: &Path,
    table: &mut HashMap<TxKey, UploadTx>,
    unit_dir: &[String],
    source_base: &str,
    token: &str,
) -> Result<bool, ApiError> {
    let unit_path = unit_path(hub_dir, unit_dir);
    let current_hash = active_meta_hash(&unit_path)?;
    let key = tx_key(unit_dir, token);
    let Some(tx) = table.get_mut(&key) else {
        return Ok(false);
    };
    if tx.base_meta_hash != current_hash {
        drop_tx(table, &key);
        return Err(ApiError::conflict(
            "stale_base",
            "the target unit changed since this upload began",
        ));
    }
    let Some(path) = tx.temps.remove(source_base) else {
        return Ok(false);
    };
    let _ = std::fs::remove_file(path);
    Ok(true)
}

fn validate_meta_hash(name: &str, digest: &str) -> Result<(), ApiError> {
    if hash::is_valid_digest(digest) && digest.bytes().all(|b| !b.is_ascii_uppercase()) {
        Ok(())
    } else {
        Err(ApiError::integrity(format!(
            "manifest file {name} has an invalid SHA-256"
        )))
    }
}

/// Parse and validate a staged unit manifest against its unit directory.
pub fn validate_meta_for_unit(bytes: &[u8], unit_dir: &[String]) -> Result<Meta, ApiError> {
    let meta = Meta::parse(bytes)
        .map_err(|err| ApiError::integrity(format!("meta.json 无效：{}", err.message())))?;
    if meta.schema != crate::meta::SCHEMA {
        return Err(ApiError::integrity(format!(
            "meta.json schema 不支持（{}）",
            meta.schema
        )));
    }
    if meta.version == 0 {
        return Err(ApiError::integrity("meta.json version 无效"));
    }
    // Identify the unit kind and ROM digest from the directory suffix.
    let mut unit_kind: Option<(Kind, String)> = None;
    for index in 0..unit_dir.len() {
        let part = &unit_dir[index];
        if part.len() == 64 && part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            if let Some(next) = unit_dir.get(index + 1) {
                let rest = unit_dir.len() - (index + 2);
                if next == "sav" && rest == 0 {
                    unit_kind = Some((Kind::Sav, part.clone()));
                    break;
                }
                if next == "state" && (rest == 0 || (rest == 1 && !unit_dir[index + 2].is_empty()))
                {
                    unit_kind = Some((Kind::State, part.clone()));
                    break;
                }
            }
        }
    }
    let Some((expected_kind, rom_sha)) = unit_kind else {
        return Err(ApiError::integrity("目标目录不是活动存档单元"));
    };
    if meta.kind != expected_kind {
        return Err(ApiError::integrity(format!(
            "meta.json 的 kind={} 与单元目录 {} 不一致",
            meta.kind, expected_kind
        )));
    }
    if !hash::digest_eq(&meta.unit.rom_sha256, &rom_sha) {
        return Err(ApiError::integrity(
            "meta.json 的 rom_sha256 与单元目录不一致",
        ));
    }
    if meta.unit.platform.trim().is_empty() {
        return Err(ApiError::integrity("meta.json 的 unit.platform 为空"));
    }
    if !hash::is_valid_digest(&meta.aggregate_hash) {
        return Err(ApiError::integrity("meta.json 的 aggregate_hash 无效"));
    }
    if meta.files.is_empty() {
        return Err(ApiError::integrity("meta.json 没有文件条目"));
    }
    for (name, file) in &meta.files {
        let clean = validate_segment(name).is_ok()
            && !name.contains('/')
            && !name.contains('\\')
            && !name.contains(TEMP_MARKER)
            && name != META_NAME
            && !name.starts_with('.');
        if !clean {
            return Err(ApiError::integrity(format!(
                "meta.json 包含非法文件名 {name:?}"
            )));
        }
        validate_meta_hash(name, &file.sha256)?;
    }
    match &meta.kind {
        Kind::State => {
            if meta.core.as_deref().is_none_or(str::is_empty) {
                return Err(ApiError::integrity("state meta.json 缺少 core"));
            }
            if meta.ring.is_none() {
                return Err(ApiError::integrity("state meta.json 缺少 ring"));
            }
            if !meta.files.contains_key(crate::unit::RESUME) {
                return Err(ApiError::integrity("state meta.json 缺少 resume.state"));
            }
        }
        Kind::Sav => {
            if meta.core.is_some() {
                return Err(ApiError::integrity("battery meta.json 不应包含 core"));
            }
            if meta.ring.is_some() {
                return Err(ApiError::integrity("battery meta.json 不应包含 ring"));
            }
            if meta.files.len() != 1 {
                return Err(ApiError::integrity(
                    "battery meta.json 只能列出一个数据文件",
                ));
            }
            let name = meta.files.keys().next().expect("non-empty checked");
            if !name.ends_with(".sav") {
                return Err(ApiError::integrity("battery meta.json 文件名不是 .sav"));
            }
        }
        Kind::Other(_) => {
            return Err(ApiError::integrity("活动单元不支持自定义 kind"));
        }
    }
    let expected = hash::aggregate_hash(
        meta.files
            .iter()
            .map(|(name, file)| (name.as_str(), file.sha256.as_str())),
    );
    if !hash::digest_eq(&expected, &meta.aggregate_hash) {
        return Err(ApiError::integrity(
            "meta.json 的 aggregate_hash 与文件表不一致",
        ));
    }
    Ok(meta)
}

fn verify_file_bytes(name: &str, expected: &MetaFile, bytes: &[u8]) -> Result<(), ApiError> {
    hash::verify_bytes(bytes, expected.size, &expected.sha256)
        .map_err(|err| ApiError::integrity(format!("manifest file {name}: {}", err.message())))
}

fn read_regular_no_symlink(path: &Path, context: &str) -> Result<Vec<u8>, ApiError> {
    match std::fs::symlink_metadata(path) {
        Ok(info) if info.file_type().is_symlink() => {
            return Err(ApiError::integrity(format!("{context} 是符号链接")));
        }
        Ok(info) if !info.is_file() => {
            return Err(ApiError::integrity(format!("{context} 不是普通文件")));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(ApiError::integrity(format!("{context} 不存在")));
        }
        Err(err) => return Err(io_err(format!("无法读取 {context}"), err)),
    }
    std::fs::read(path).map_err(|err| io_err(format!("无法读取 {context}"), err))
}

fn copy_tree_no_symlink(source: &Path, destination: &Path) -> Result<(), ApiError> {
    let info = std::fs::symlink_metadata(source)
        .map_err(|err| io_err(format!("无法读取 {}", source.display()), err))?;
    if info.file_type().is_symlink() {
        return Err(ApiError::integrity("隐藏备份目录包含符号链接，拒绝发布"));
    }
    if info.is_dir() {
        std::fs::create_dir_all(destination)
            .map_err(|err| io_err(format!("无法创建 {}", destination.display()), err))?;
        for entry in std::fs::read_dir(source)
            .map_err(|err| io_err(format!("无法读取 {}", source.display()), err))?
        {
            let entry = entry.map_err(|err| io_err("读取隐藏备份目录失败", err))?;
            copy_tree_no_symlink(&entry.path(), &destination.join(entry.file_name()))?;
        }
    } else if info.is_file() {
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| io_err(format!("无法创建 {}", parent.display()), err))?;
        }
        std::fs::copy(source, destination)
            .map_err(|err| io_err(format!("复制隐藏备份 {} 失败", source.display()), err))?;
    } else {
        return Err(ApiError::integrity("隐藏备份目录包含不支持的文件类型"));
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct CommitJournal {
    version: u32,
    unit_dir: String,
    old_dir: Option<String>,
    new_dir: String,
}

fn write_journal(
    staging_dir: &Path,
    id: &str,
    journal: &CommitJournal,
) -> Result<PathBuf, ApiError> {
    let path = staging_dir.join(format!("journal-{id}.json"));
    let bytes = serde_json::to_vec_pretty(journal)
        .map_err(|err| ApiError::io(format!("写入提交日志失败：{err}")))?;
    store::atomic_write(&path, &bytes)
        .map_err(|err| ApiError::io(format!("写入提交日志失败：{}", err.message())))?;
    Ok(path)
}

/// Commit a staged `meta.json`: validate every referenced file, build a fresh
/// unit directory (preserving hidden backup directories), then switch with
/// directory renames and a recovery journal.
pub fn commit_meta(
    hub_dir: &Path,
    staging_dir: &Path,
    table: &mut HashMap<TxKey, UploadTx>,
    unit_dir: &[String],
    source_base: &str,
    token: &str,
) -> Result<(), ApiError> {
    let unit_path = unit_path(hub_dir, unit_dir);
    let current_hash = active_meta_hash(&unit_path)?;
    let key = tx_key(unit_dir, token);
    let fail_and_drop = |table: &mut HashMap<TxKey, UploadTx>, key: &TxKey, err: ApiError| {
        // Payload/meta staged data is discarded on failure; the active unit is
        // untouched.
        drop_tx(table, key);
        err
    };
    let Some(tx) = table.get(&key) else {
        return Err(ApiError::not_found("pending upload transaction not found"));
    };
    if tx.base_meta_hash != current_hash {
        return Err(fail_and_drop(
            table,
            &key,
            ApiError::conflict(
                "stale_base",
                "the target unit changed since this upload began; retry after refreshing",
            ),
        ));
    }
    let Some(temp_meta_path) = tx.temps.get(source_base).cloned() else {
        return Err(ApiError::not_found("staged meta.json not found"));
    };
    let meta_bytes = match std::fs::read(&temp_meta_path) {
        Ok(bytes) => bytes,
        Err(err) => {
            return Err(fail_and_drop(
                table,
                &key,
                io_err("无法读取暂存的 meta.json", err),
            ))
        }
    };
    let meta = match validate_meta_for_unit(&meta_bytes, unit_dir) {
        Ok(meta) => meta,
        Err(err) => return Err(fail_and_drop(table, &key, err)),
    };

    // Resolve every manifest file to verified bytes before building anything.
    let tx = table.get(&key).expect("transaction checked above");
    let mut final_files: Vec<(String, Vec<u8>)> = Vec::with_capacity(meta.files.len());
    for (name, expected) in &meta.files {
        let bytes = if let Some(staged) = tx.files.get(name) {
            match std::fs::read(staged) {
                Ok(bytes) => bytes,
                Err(err) => {
                    return Err(fail_and_drop(
                        table,
                        &key,
                        io_err(format!("无法读取暂存载荷 {name}"), err),
                    ))
                }
            }
        } else {
            let active = unit_path.join(name);
            match read_regular_no_symlink(&active, &format!("活动单元文件 {name}")) {
                Ok(bytes) => bytes,
                Err(err) => return Err(fail_and_drop(table, &key, err)),
            }
        };
        if let Err(err) = verify_file_bytes(name, expected, &bytes) {
            return Err(fail_and_drop(table, &key, err));
        }
        final_files.push((name.clone(), bytes));
    }

    if let Some(parent) = unit_path.parent() {
        if let Err(err) = std::fs::create_dir_all(parent) {
            return Err(fail_and_drop(
                table,
                &key,
                io_err("无法创建活动单元父目录", err),
            ));
        }
    }
    let id = util::unique_suffix();
    let new_dir_name = format!("commit-{id}");
    let commit_path = staging_dir.join(&new_dir_name);
    let old_dir_name = format!("old-{id}");
    let old_path = staging_dir.join(&old_dir_name);
    let build_result = (|| -> Result<(), ApiError> {
        std::fs::create_dir_all(&commit_path).map_err(|err| io_err("无法创建发布暂存目录", err))?;
        // Preserve hidden sibling backup directories from the old unit.
        if unit_path.is_dir() {
            for entry in
                std::fs::read_dir(&unit_path).map_err(|err| io_err("无法读取活动单元目录", err))?
            {
                let entry = entry.map_err(|err| io_err("读取活动单元目录失败", err))?;
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if !name_str.starts_with('.') {
                    continue;
                }
                let file_type = entry
                    .file_type()
                    .map_err(|err| io_err("读取活动单元条目类型失败", err))?;
                if file_type.is_symlink() {
                    return Err(ApiError::integrity("活动单元隐藏条目是符号链接"));
                }
                if file_type.is_dir() {
                    copy_tree_no_symlink(&entry.path(), &commit_path.join(&name))?;
                }
            }
        }
        // Write manifest payload files, then meta.json last inside the staged
        // directory (readers never see this directory until the switch).
        for (name, bytes) in &final_files {
            store::atomic_write(&commit_path.join(name), bytes).map_err(|err| {
                ApiError::io(format!("写入发布载荷 {name} 失败：{}", err.message()))
            })?;
        }
        store::atomic_write(&commit_path.join(META_NAME), &meta_bytes)
            .map_err(|err| ApiError::io(format!("写入发布 meta.json 失败：{}", err.message())))?;
        let _ = File::open(&commit_path).and_then(|file| file.sync_all());
        Ok(())
    })();
    if let Err(err) = build_result {
        let _ = std::fs::remove_dir_all(&commit_path);
        return Err(fail_and_drop(table, &key, err));
    }

    let had_old = unit_path.is_dir();
    let journal = CommitJournal {
        version: 1,
        unit_dir: join_segments(unit_dir),
        old_dir: had_old.then(|| old_dir_name.clone()),
        new_dir: new_dir_name.clone(),
    };
    let journal_path = match write_journal(staging_dir, &id, &journal) {
        Ok(path) => path,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&commit_path);
            return Err(fail_and_drop(table, &key, err));
        }
    };

    let mut moved_old = false;
    if had_old {
        if let Err(err) = std::fs::rename(&unit_path, &old_path) {
            let _ = std::fs::remove_file(&journal_path);
            let _ = std::fs::remove_dir_all(&commit_path);
            return Err(fail_and_drop(
                table,
                &key,
                io_err("无法移出旧活动单元", err),
            ));
        }
        moved_old = true;
    }
    if let Err(err) = std::fs::rename(&commit_path, &unit_path) {
        if moved_old {
            let _ = std::fs::rename(&old_path, &unit_path);
        }
        let _ = std::fs::remove_file(&journal_path);
        let _ = std::fs::remove_dir_all(&commit_path);
        return Err(fail_and_drop(
            table,
            &key,
            io_err("无法发布新活动单元", err),
        ));
    }
    // The new unit is live. Cleanup is best-effort; a crash before cleanup is
    // resolved by recovery on the next start.
    if moved_old {
        let _ = std::fs::remove_dir_all(&old_path);
    }
    let _ = std::fs::remove_file(&journal_path);
    drop_tx(table, &key);
    Ok(())
}

/// Recover interrupted unit swaps and clear stale staging entries. Called once
/// at host startup before any worker accepts requests.
pub fn recover_staging(hub_dir: &Path, staging_dir: &Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(staging_dir)?;
    let mut cleaned = 0usize;
    let entries: Vec<_> = std::fs::read_dir(staging_dir)?.flatten().collect();
    // Process journals first.
    for entry in &entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.starts_with("journal-") && name.ends_with(".json")) {
            continue;
        }
        let path = entry.path();
        let Ok(bytes) = std::fs::read(&path) else {
            let _ = std::fs::remove_file(&path);
            continue;
        };
        let Ok(journal) = serde_json::from_slice::<CommitJournal>(&bytes) else {
            let _ = std::fs::remove_file(&path);
            continue;
        };
        let segments = match paths::parse_object_path(&journal.unit_dir, false) {
            Ok(segments) => segments,
            Err(_) => {
                let _ = std::fs::remove_file(&path);
                continue;
            }
        };
        let target = unit_path(hub_dir, &segments);
        let new_path = staging_dir.join(&journal.new_dir);
        let old_path = journal.old_dir.as_ref().map(|old| staging_dir.join(old));
        if target.exists() {
            // Active unit is present (either untouched old or fully switched
            // new). Keep it and remove leftovers.
            if let Some(old) = &old_path {
                let _ = std::fs::remove_dir_all(old);
            }
            let _ = std::fs::remove_dir_all(&new_path);
        } else if let Some(old) = &old_path {
            if old.exists() {
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::rename(old, &target);
            }
            let _ = std::fs::remove_dir_all(&new_path);
        } else {
            // First publish never reached the rename point: discard it.
            let _ = std::fs::remove_dir_all(&new_path);
        }
        let _ = std::fs::remove_file(&path);
        cleaned += 1;
    }
    // Then remove every leftover internal temp entry.
    if let Ok(entries) = std::fs::read_dir(staging_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let info = std::fs::symlink_metadata(&path);
            if info.as_ref().is_ok_and(|info| info.is_dir()) {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    Ok(cleaned)
}

/// Make sure a staging path is empty/ready; exposed for host startup logging.
pub fn reset_staging(hub_dir: &Path, staging_dir: &Path) -> std::io::Result<()> {
    let _ = recover_staging(hub_dir, staging_dir)?;
    std::fs::create_dir_all(staging_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::unique_suffix;

    fn temp_root(tag: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("linksave-lan-tx-{tag}-{}", unique_suffix()));
        let hub = base.join("hub");
        let staging = base.join("staging");
        std::fs::create_dir_all(&hub).unwrap();
        std::fs::create_dir_all(&staging).unwrap();
        (hub, staging)
    }

    fn unit_dir(sha: &str) -> Vec<String> {
        vec!["GBA".to_string(), sha.to_string(), "sav".to_string()]
    }

    fn sav_meta_bytes(sha: &str, game: &str, version: u64, bytes: &[u8]) -> Vec<u8> {
        let meta = Meta::build_sav(
            &crate::unit::Unit::new("GBA", "mgba", game)
                .unwrap()
                .with_rom_sha256(sha)
                .unwrap(),
            version,
            "dev_test",
            &(
                format!("{game}.sav"),
                bytes.len() as u64,
                hash::sha256_hex(bytes),
            ),
            None,
        );
        meta.to_bytes().unwrap()
    }

    #[test]
    fn staging_commit_publishes_and_discards_temporary_files() {
        let (hub, staging) = temp_root("commit");
        let sha = "a".repeat(64);
        let dir = unit_dir(&sha);
        let unit_path = unit_path(&hub, &dir);
        std::fs::create_dir_all(&unit_path).unwrap();
        let mut table = HashMap::new();
        let token = "tok1";
        let old_bytes = b"old";
        std::fs::write(unit_path.join("game.sav"), old_bytes).unwrap();
        std::fs::write(
            unit_path.join("meta.json"),
            sav_meta_bytes(&sha, "game", 1, old_bytes),
        )
        .unwrap();
        // Add a hidden backup directory that must survive publication.
        std::fs::create_dir_all(unit_path.join(".linksave-history.1")).unwrap();
        std::fs::write(unit_path.join(".linksave-history.1/meta.json"), b"hist").unwrap();

        let new_bytes = b"new contents";
        let payload_temp = "game.sav.linksave-tmp.tok1";
        put_temp(
            &hub,
            &staging,
            &mut table,
            &dir,
            payload_temp,
            "game.sav",
            token,
            new_bytes,
        )
        .unwrap();
        move_temp_to_payload(&hub, &mut table, &dir, payload_temp, "game.sav", token).unwrap();
        // Active unit is untouched before meta commit.
        assert_eq!(
            std::fs::read(unit_path.join("game.sav")).unwrap(),
            old_bytes
        );
        let meta_temp = "meta.json.linksave-tmp.tok1";
        let meta_bytes = sav_meta_bytes(&sha, "game", 2, new_bytes);
        put_temp(
            &hub,
            &staging,
            &mut table,
            &dir,
            meta_temp,
            "meta.json",
            token,
            &meta_bytes,
        )
        .unwrap();
        commit_meta(&hub, &staging, &mut table, &dir, meta_temp, token).unwrap();
        assert_eq!(
            std::fs::read(unit_path.join("game.sav")).unwrap(),
            new_bytes
        );
        assert_eq!(
            std::fs::read(unit_path.join("meta.json")).unwrap(),
            meta_bytes
        );
        assert!(unit_path.join(".linksave-history.1/meta.json").exists());
        let _ = std::fs::remove_dir_all(hub.parent().unwrap());
    }

    #[test]
    fn missing_or_mismatched_payload_aborts_without_changing_active_unit() {
        let (hub, staging) = temp_root("integrity");
        let sha = "b".repeat(64);
        let dir = unit_dir(&sha);
        let unit_path = unit_path(&hub, &dir);
        std::fs::create_dir_all(&unit_path).unwrap();
        let old = b"old";
        let old_meta = sav_meta_bytes(&sha, "game", 1, old);
        std::fs::write(unit_path.join("game.sav"), old).unwrap();
        std::fs::write(unit_path.join("meta.json"), &old_meta).unwrap();
        let mut table = HashMap::new();
        let token = "tok2";
        let temp = "meta.json.linksave-tmp.tok2";
        let meta_bytes = sav_meta_bytes(&sha, "game", 2, b"missing");
        put_temp(
            &hub,
            &staging,
            &mut table,
            &dir,
            temp,
            "meta.json",
            token,
            &meta_bytes,
        )
        .unwrap();
        let err = commit_meta(&hub, &staging, &mut table, &dir, temp, token).unwrap_err();
        assert_eq!(err.status, 500);
        assert_eq!(err.code, "integrity");
        assert_eq!(std::fs::read(unit_path.join("game.sav")).unwrap(), old);
        assert_eq!(
            std::fs::read(unit_path.join("meta.json")).unwrap(),
            old_meta
        );
        assert!(table.is_empty());
        let _ = std::fs::remove_dir_all(hub.parent().unwrap());
    }

    #[test]
    fn stale_base_is_detected_before_meta_commit() {
        let (hub, staging) = temp_root("stale");
        let sha = "c".repeat(64);
        let dir = unit_dir(&sha);
        let unit_path = unit_path(&hub, &dir);
        std::fs::create_dir_all(&unit_path).unwrap();
        let old = b"old";
        let old_meta = sav_meta_bytes(&sha, "game", 1, old);
        std::fs::write(unit_path.join("game.sav"), old).unwrap();
        std::fs::write(unit_path.join("meta.json"), &old_meta).unwrap();
        let mut table = HashMap::new();
        let token = "tok3";
        let payload = "game.sav.linksave-tmp.tok3";
        put_temp(
            &hub, &staging, &mut table, &dir, payload, "game.sav", token, b"new",
        )
        .unwrap();
        // Another writer commits a new meta behind this transaction's back.
        std::fs::write(
            unit_path.join("meta.json"),
            sav_meta_bytes(&sha, "game", 2, old),
        )
        .unwrap();
        let err =
            move_temp_to_payload(&hub, &mut table, &dir, payload, "game.sav", token).unwrap_err();
        assert_eq!(err.code, "stale_base");
        assert!(table.is_empty());
        let _ = std::fs::remove_dir_all(hub.parent().unwrap());
    }

    #[test]
    fn recovery_restores_old_unit_after_crash_between_renames() {
        let (hub, staging) = temp_root("recover");
        let sha = "d".repeat(64);
        let dir = unit_dir(&sha);
        let unit_path = unit_path(&hub, &dir);
        std::fs::create_dir_all(&unit_path).unwrap();
        std::fs::write(unit_path.join("game.sav"), b"old").unwrap();
        // Simulate a crash after moving the old unit into staging but before
        // moving the freshly built directory into place.
        let old_path = staging.join("old-crash");
        std::fs::rename(&unit_path, &old_path).unwrap();
        std::fs::create_dir_all(staging.join("commit-crash")).unwrap();
        std::fs::write(staging.join("commit-crash/meta.json"), b"new").unwrap();
        let journal = CommitJournal {
            version: 1,
            unit_dir: join_segments(&dir),
            old_dir: Some("old-crash".to_string()),
            new_dir: "commit-crash".to_string(),
        };
        write_journal(&staging, "crash", &journal).unwrap();
        recover_staging(&hub, &staging).unwrap();
        assert_eq!(std::fs::read(unit_path.join("game.sav")).unwrap(), b"old");
        assert!(!staging.join("commit-crash").exists());
        assert!(!staging.join("old-crash").exists());
        assert!(std::fs::read_dir(&staging).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(hub.parent().unwrap());
    }

    #[test]
    fn direct_put_protection_helpers_detect_unit_dirs() {
        let sha = "e".repeat(64);
        assert!(paths::looks_like_save_unit_dir(&unit_dir(&sha)));
        let clean = Meta::parse(&sav_meta_bytes(&sha, "game", 1, b"x")).unwrap();
        assert_eq!(clean.kind, Kind::Sav);
        let _ = validate_meta_for_unit(&sav_meta_bytes(&sha, "game", 1, b"x"), &unit_dir(&sha))
            .unwrap();
        let mut bad = serde_json::to_value(clean).unwrap();
        bad["version"] = serde_json::json!(0);
        let err = validate_meta_for_unit(&serde_json::to_vec(&bad).unwrap(), &unit_dir(&sha))
            .unwrap_err();
        assert_eq!(err.code, "integrity");
    }
}
