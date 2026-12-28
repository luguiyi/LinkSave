//! `push`, `pull`, `sync` and `status`: the version+hash arbitration and the
//! durable local replacement protocol described in project book v0.7 §3–§5.
//!
//! Push order: scan+hash -> GET meta -> detection matrix -> file-level plan
//! (`plan_upload`) -> PUT only the changed data files (tmp + MOVE when
//! supported) -> PUT `meta.json` last -> best-effort delete of cloud files that
//! are no longer in the new meta -> cache update. Every normal upload that
//! changes content first saves a verified history snapshot under
//! `<unit>/.linksave-history.<stamp>-<id>/`; a forced overwrite
//! (`push --force` / `sync --resolve upload`) backs the cloud copy up to
//! `<unit>/.conflict.<stamp>-<id>/`; `--full` re-sends every whitelist file even
//! when the detection matrix says "up to date" (repair path for a cloud copy
//! changed outside linkSlot).
//!
//! Pull order: GET meta -> file-level plan (`plan_download`) -> download only
//! the changed files to `.linksave-tmp-*` -> verify SHA-256 -> conflict copy
//! (when needed / always for a forced overwrite) -> move the whole local
//! whitelist into `.linksave-backup-*` -> journal the new names -> move verified
//! files into place -> move unchanged files straight back from the backup ->
//! merge back local-only new ring states (states unknown to the cloud meta and
//! the last sync cache) as the newest `RING_MAX` entries -> drop backup ->
//! cache update. Any failure before the final rename leaves the local
//! whitelist byte-identical. `--full` re-fetches every cloud file and also
//! skips the "already up to date" short-circuit.
//!
//! Sync combines both: one network round of meta GET, the v0.7 §5.1 decision,
//! an early `LINKSLOT_DIRECTION=upload|download` line, and then either the
//! upload or download phase above reusing the same client. A conflict without
//! `--resolve` changes nothing locally or remotely.
//!
//!
//! `<unit>` below the remote root is `<platform>/<rom sha256>/<kind>[/<core>]`
//! (v0.0.10 layout), i.e. [`UnitSpec::remote_segments`]. The remote root
//! carries a `layout.json` marker that every command validates before reading
//! unit data; the first upload creates it. Pre-v0.0.10 cloud directories
//! (`<platform>/<core>/<game>`) are never listed, read, moved or deleted, and
//! there is no automatic migration.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::cache::{self, Cache, RemoteRef};
use crate::config::{self, Config};
use crate::error::{fs_error, ErrorKind, LinkError, Result};
use crate::hash;
use crate::meta::{self, Meta};
use crate::output::{
    ConflictInfo, Direction, Outcome, Reporter, ResultKind, Stage, UnitOutcome, UnitSide,
};
use crate::storage::{MoveOutcome, Storage};
use crate::store::{self, TempDir, UnitLock};
use crate::unit::{self, Kind, Scan, Unit, UnitSpec};
use crate::util;

/// Shared per-run context: where the card is mounted.
#[derive(Clone, Debug)]
pub struct Ctx {
    pub root: PathBuf,
}

impl Ctx {
    pub fn new(root: impl Into<PathBuf>) -> Ctx {
        Ctx { root: root.into() }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PushOptions {
    pub force: bool,
    /// `--full`: send every whitelist file, even ones the cloud already has.
    /// The repair path for a cloud copy that was changed outside linkSlot.
    pub full: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PullOptions {
    pub force: bool,
    /// `--full`: fetch every cloud file, even ones the local side already has.
    pub full: bool,
}

/// Per-unit direction chosen with `--resolve`.
///
/// A bare `--resolve upload|download` fills both fields; `--resolve
/// state=upload,sav=download` fills one or both. A unit left as `None` keeps
/// its conflict instead of guessing a direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResolveSpec {
    pub state: Option<Direction>,
    pub sav: Option<Direction>,
    /// Bare `--resolve upload|download`: also applies to extra units.
    pub all: Option<Direction>,
}

impl ResolveSpec {
    /// Bare `--resolve upload|download`: every conflicting unit gets it.
    pub fn all(direction: Direction) -> ResolveSpec {
        ResolveSpec {
            state: Some(direction),
            sav: Some(direction),
            all: Some(direction),
        }
    }

    pub fn get(&self, kind: &Kind) -> Option<Direction> {
        match kind {
            Kind::State => self.state.or(self.all),
            Kind::Sav => self.sav.or(self.all),
            Kind::Other(_) => self.all,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.state.is_none() && self.sav.is_none() && self.all.is_none()
    }
}

/// Expected cloud versions (`--expect state=12,sav=7`).
///
/// Checked before anything is transferred: if the cloud moved on in the
/// meantime the whole call aborts with `changed-since` instead of committing a
/// decision made against stale information.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExpectedVersions {
    pub state: Option<u64>,
    pub sav: Option<u64>,
}

impl ExpectedVersions {
    pub fn get(&self, kind: &Kind) -> Option<u64> {
        match kind {
            Kind::State => self.state,
            Kind::Sav => self.sav,
            Kind::Other(_) => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.state.is_none() && self.sav.is_none()
    }
}

#[derive(Clone, Debug, Default)]
pub struct SyncOptions {
    /// `--only state|sav`: ignore the other unit completely (no meta read, no
    /// transfer, not counted as a conflict).
    pub only: Option<Kind>,
    pub resolve: ResolveSpec,
    pub expect: ExpectedVersions,
    /// `--full`: transfer the whole unit in whichever direction `sync` takes.
    pub full: bool,
}

fn remote_ref(config: &Config) -> RemoteRef {
    let kind = config.active_storage_kind();
    let target_id = if kind == "lan" {
        let webdav = config.webdav();
        format!(
            "lan:v1:{}:{}",
            webdav.lan_host_id.trim(),
            webdav.lan_hub_id.trim()
        )
    } else {
        String::new()
    };
    RemoteRef {
        url: config.webdav().url.clone(),
        remote_root: config.webdav().remote_root.clone(),
        kind: kind.to_string(),
        target_id,
    }
}

fn local_aggregate(hashed: &[(String, u64, String)]) -> String {
    hash::aggregate_hash(
        hashed
            .iter()
            .map(|(name, _, digest)| (name.as_str(), digest.as_str())),
    )
}

/// `GBA/<sha256>` + `<kind>[/<core>]` as owned strings.
fn unit_segments(spec: &UnitSpec, unit: &Unit) -> Result<Vec<String>> {
    spec.remote_segments(unit)
}

fn with_name<'a>(unit_refs: &[&'a str], name: &'a str) -> Vec<&'a str> {
    let mut path = unit_refs.to_vec();
    path.push(name);
    path
}

fn as_refs(segments: &[String]) -> Vec<&str> {
    segments.iter().map(String::as_str).collect()
}

/// Cloud segments of the battery unit (`<platform>/<sha>/sav`).
///
/// Needed for the first GET, before the cloud marker decides the data-file
/// name; the formula mirrors [`UnitSpec::remote_segments`].
fn sav_unit_path(unit: &Unit) -> Result<Vec<String>> {
    let digest = unit.require_rom_sha256()?;
    Ok(vec![
        crate::profile::cloud_platform(&unit.platform),
        digest.to_string(),
        Kind::Sav.dir_name().to_string(),
    ])
}

/// Decide the cloud battery data-file name for a push.
///
/// The **layout marker** decides, never the previous meta: a renamed game must
/// upload under its new name (the push then removes the old file). Layout 1
/// clouds keep `battery.sav` for compatibility; v2/fresh clouds use
/// `<game>.sav`.
fn resolve_sav_name(client: &dyn Storage, rep: &mut Reporter, unit: &Unit) -> Result<String> {
    let layout = load_layout(client, rep)?;
    Ok(match &layout {
        Some(layout) if !layout.sav_uses_game_name() => unit::BATTERY.to_string(),
        _ => unit::sav_file_name(unit),
    })
}

/// Per-unit paths shared by every phase of a command.
struct UnitEnv {
    spec: UnitSpec,
    unit_dir: PathBuf,
    parent: PathBuf,
    segments: Vec<String>,
    remote: RemoteRef,
}

impl UnitEnv {
    fn new(root: &Path, unit: &Unit, config: &Config) -> Result<UnitEnv> {
        Self::for_spec(UnitSpec::state(unit, root), unit, config)
    }

    fn for_spec(spec: UnitSpec, unit: &Unit, config: &Config) -> Result<UnitEnv> {
        let unit_dir = spec.local.path().to_path_buf();
        let parent = unit_dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| unit_dir.clone());
        Ok(UnitEnv {
            segments: unit_segments(&spec, unit)?,
            spec,
            unit_dir,
            parent,
            remote: remote_ref(config),
        })
    }

    fn unit_path(&self) -> Vec<&str> {
        self.segments.iter().map(String::as_str).collect()
    }
}

// ---------------------------------------------------------------------------
// Cloud layout marker
// ---------------------------------------------------------------------------

/// `layout.json` at the remote root. All storage paths are relative to the
/// configured remote root, so the marker is a single segment.
fn layout_segments() -> Vec<String> {
    vec![unit::LAYOUT_NAME.to_string()]
}

/// GET + parse + validate a layout marker at `segments`; `Ok(None)` when it
/// does not exist.
fn load_layout_at(
    client: &dyn Storage,
    rep: &mut Reporter,
    segments: &[String],
) -> Result<Option<unit::Layout>> {
    let rel = as_refs(segments);
    let Some(bytes) = client.get(rep, &rel)? else {
        return Ok(None);
    };
    let layout = unit::Layout::parse(&bytes)?;
    layout.validate()?;
    Ok(Some(layout))
}

/// GET + parse + validate `layout.json`; `Ok(None)` when it does not exist.
fn load_layout(client: &dyn Storage, rep: &mut Reporter) -> Result<Option<unit::Layout>> {
    load_layout_at(client, rep, &layout_segments())
}

/// A cloud that already holds unit data must carry a compatible marker. A
/// missing marker is an error, never an implicit migration: old
/// `<platform>/<core>/<game>` directories stay untouched.
fn require_layout(client: &dyn Storage, rep: &mut Reporter) -> Result<()> {
    if load_layout(client, rep)?.is_some() {
        return Ok(());
    }
    Err(LinkError::new(
        ErrorKind::Verify,
        format!(
            "云端缺少 {}，无法确认云端布局（v0.0.10 不自动迁移旧布局）",
            unit::LAYOUT_NAME
        ),
    ))
}

/// Write the layout marker before the first unit upload. Never rewrites an
/// existing marker (a mismatch is already an error in `load_layout`).
fn ensure_layout(client: &dyn Storage, rep: &mut Reporter) -> Result<()> {
    let segments = layout_segments();
    if load_layout_at(client, rep, &segments)?.is_some() {
        return Ok(());
    }
    // `ensure_dir(&[])` creates the configured remote root itself.
    client.ensure_dir(rep, &[])?;
    let rel = as_refs(&segments);
    let bytes = unit::Layout::current().to_bytes()?;
    put_atomic(client, rep, &rel, &bytes)?;
    rep.info("已在云端写入 layout.json（layout 1）");
    Ok(())
}

/// PUT a small committed file through a temporary name + MOVE so a crashed
/// upload cannot leave a half-written `layout.json` behind.
pub(crate) fn put_atomic(
    client: &dyn Storage,
    rep: &mut Reporter,
    rel: &[&str],
    bytes: &[u8],
) -> Result<()> {
    let name = rel.last().copied().unwrap_or("file");
    let tmp_name = format!("{name}.linksave-tmp.{}", util::unique_suffix());
    let mut tmp = rel[..rel.len().saturating_sub(1)].to_vec();
    tmp.push(tmp_name.as_str());
    client.put(rep, &tmp, bytes)?;
    match client.move_to(rep, &tmp, rel) {
        Ok(MoveOutcome::Moved) => Ok(()),
        Ok(MoveOutcome::Unsupported) => {
            rep.warn("WebDAV 不支持 MOVE，回退为直接 PUT（无原子覆盖）");
            let _ = client.delete(rep, &tmp);
            client.put(rep, rel, bytes)
        }
        Ok(MoveOutcome::Conflict) => {
            rep.warn("服务器拒绝 MOVE 覆盖（HTTP 409），回退为直接 PUT（无原子覆盖）");
            let _ = client.delete(rep, &tmp);
            client.put(rep, rel, bytes)
        }
        Err(err) => {
            let _ = client.delete(rep, &tmp);
            Err(err)
        }
    }
}

// ---------------------------------------------------------------------------
// Shared phases (one network round per command)
// ---------------------------------------------------------------------------

fn load_cache(
    root: &Path,
    spec: &UnitSpec,
    unit: &Unit,
    remote: &RemoteRef,
    rep: &mut Reporter,
) -> Result<Option<Cache>> {
    let cache_load = cache::load(root, spec, unit, remote)?;
    if let Some(note) = &cache_load.note {
        rep.warn(note);
    }
    Ok(cache_load.cache)
}

/// The cache is keyed by the hash-based unit identity, so two game-name
/// directories of the same ROM share one entry. When *this* local directory
/// does not exist yet (new card, or the ROM was renamed and the save directory
/// still has the old name), the inherited entry must not be read as "the local
/// side deleted all its files": drop it so `sync`/`pull` restore the cloud copy
/// into the new directory. Once the directory exists the shared cache is used
/// again.
fn cache_for_local_unit_dir(
    cache: Option<Cache>,
    unit_dir: &Path,
    rep: &mut Reporter,
) -> Option<Cache> {
    if cache.is_some() && !unit_dir.exists() {
        rep.info("本地单元目录不存在，忽略缓存按首次同步处理");
        return None;
    }
    cache
}

fn scan_local(env: &UnitEnv) -> Result<Scan> {
    // Only the state unit uses the directory whitelist; the battery unit is a
    // single file and gets its own scan when sav sync lands.
    let dir =
        env.spec.local.as_dir().ok_or_else(|| {
            LinkError::new(ErrorKind::Config, "该同步单元不是目录型，不能按目录扫描")
        })?;
    unit::scan_dir(dir)
}

/// GET `<unit>/meta.json`, parse it and validate that it describes `unit` as
/// the expected unit kind (a `sav` meta found where a `state` meta belongs is
/// rejected, and the other way round).
fn fetch_cloud_meta(
    client: &dyn Storage,
    rep: &mut Reporter,
    unit: &Unit,
    unit_path: &[&str],
    kind: &Kind,
    core: Option<&str>,
) -> Result<Option<Meta>> {
    let meta_path = with_name(unit_path, meta::META_NAME);
    match client.get(rep, &meta_path)? {
        Some(bytes) => {
            let parsed = Meta::parse(&bytes)?;
            parsed.validate_kind(unit, kind, core)?;
            Ok(Some(parsed))
        }
        None => Ok(None),
    }
}

/// Optional cloud/local details for the conflict keys of the stdout contract.
fn build_conflict_info(
    cloud: Option<&Meta>,
    cache: Option<&Cache>,
    scan: &Scan,
    device_id: &str,
) -> ConflictInfo {
    let local_updated = util::newest_mtime_iso(scan.files.iter().map(|file| file.path.as_path()));
    ConflictInfo {
        cloud_version: cloud.map(|meta| meta.version),
        cloud_device: cloud.map(|meta| meta.device_id.clone()),
        cloud_updated: cloud.map(|meta| meta.updated_at.clone()),
        local_version: cache.map(|cache| cache.version),
        local_device: Some(device_id.to_string()),
        local_updated,
    }
}

/// Recover an interrupted pull before touching the unit. Returns how many
/// leftover backup directories were restored.
fn recover_interrupted_pull(env: &UnitEnv, rep: &mut Reporter) -> Result<usize> {
    let recovered = store::recover_residual_backups(&env.unit_dir)?;
    if recovered > 0 {
        rep.warn(format!(
            "检测到 {recovered} 个上次拉取残留的备份目录，已恢复本地文件"
        ));
    }
    let cleaned = store::cleanup_residual_temps(&env.unit_dir)?;
    if cleaned > 0 {
        rep.info(format!("已清理 {cleaned} 个残留临时目录"));
    }
    Ok(recovered)
}

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum PushDecision {
    Upload,
    Noop { detail: String, update_cache: bool },
    Conflict { kind: ErrorKind, detail: String },
}

/// `push` detection matrix (project book v0.7 §5.1, second table). `force`
/// turns every abort into a forced upload.
fn decide_push(
    cloud: Option<&Meta>,
    cache: Option<&Cache>,
    aggregate_local: &str,
    force: bool,
) -> PushDecision {
    let Some(cloud) = cloud else {
        return PushDecision::Upload;
    };
    let Some(cache) = cache else {
        if !force {
            return PushDecision::Conflict {
                kind: ErrorKind::NoCache,
                detail: "本地缓存缺失，无法判断云端版本；请先拉取云端存档".to_string(),
            };
        }
        return PushDecision::Upload;
    };
    let cloud_unchanged = hash::digest_eq(cloud.aggregate(), &cache.aggregate_hash);
    let local_matches_cloud = hash::digest_eq(aggregate_local, cloud.aggregate());
    if cloud_unchanged {
        if local_matches_cloud {
            return PushDecision::Noop {
                detail: "内容一致，无需推送".to_string(),
                update_cache: true,
            };
        }
        return PushDecision::Upload;
    }
    if cloud.version > cache.version {
        if local_matches_cloud {
            return PushDecision::Noop {
                detail: "内容一致，无需推送".to_string(),
                update_cache: true,
            };
        }
        if !force {
            return PushDecision::Conflict {
                kind: ErrorKind::RemoteNewer,
                detail: format!(
                    "云端已被其它设备更新（云端 v{}，本地缓存 v{}）",
                    cloud.version, cache.version
                ),
            };
        }
    } else if cloud.version == cache.version {
        if !force {
            return PushDecision::Conflict {
                kind: ErrorKind::Forked,
                detail: format!(
                    "云端与本地均已修改（版本同为 v{}），无法自动合并",
                    cache.version
                ),
            };
        }
    } else if !force {
        return PushDecision::Conflict {
            kind: ErrorKind::RemoteRollback,
            detail: format!(
                "云端版本异常回退（云端 v{} < 本地缓存 v{}）",
                cloud.version, cache.version
            ),
        };
    }
    PushDecision::Upload
}

/// Per-unit decision of the v0.0.10 matrix (state and battery share it).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Decision {
    Push,
    Pull,
    Noop { detail: String, update_cache: bool },
    Conflict { kind: ErrorKind, detail: String },
}

/// The dual-unit decision matrix.
///
/// `local_present` says whether the unit has *any* local content (a save-state
/// ring file or a `.sav`/`.srm`); `local_aggregate` is its aggregate hash.
/// `cloud` is the validated cloud meta of the same unit kind, `cache` the last
/// synchronized state of that same unit. The two units never see each other's
/// meta or cache, so a state conflict can never be decided from a battery
/// version (or the other way round).
///
/// | local | cloud | cache | result |
/// |---|---|---|---|
/// | none | none | any | noop |
/// | present | none | any | push |
/// | none | present | none | pull |
/// | none | present | some | conflict(no-cache) — deleted locally, never silently restored |
/// | present | present | none | conflict(no-cache) |
/// | unchanged | unchanged | some | noop |
/// | changed | changed | some | conflict(forked / remote-newer / remote-rollback) |
/// | changed | unchanged | some | push |
/// | unchanged | changed | some | pull |
fn decide_unit(
    local_present: bool,
    local_aggregate: &str,
    cloud: Option<&Meta>,
    cache: Option<&Cache>,
) -> Decision {
    let Some(cloud) = cloud else {
        if !local_present {
            return Decision::Noop {
                detail: "云端无此游戏存档".to_string(),
                update_cache: false,
            };
        }
        return Decision::Push;
    };
    // Content already identical on both sides: nothing to decide.
    if hash::digest_eq(local_aggregate, cloud.aggregate()) {
        return Decision::Noop {
            detail: "已是最新".to_string(),
            update_cache: true,
        };
    }
    let Some(cache) = cache else {
        if !local_present {
            // First sync on this card: the cloud copy is the only copy.
            return Decision::Pull;
        }
        return Decision::Conflict {
            kind: ErrorKind::NoCache,
            detail: "本地有内容但没有同步缓存，无法判断谁更新；请选择覆盖方向".to_string(),
        };
    };
    if !local_present {
        // The unit used to be synced here but its local file is gone. Pulling
        // would silently resurrect a save the user may have deleted on
        // purpose, so this is a conflict.
        return Decision::Conflict {
            kind: ErrorKind::NoCache,
            detail: "本地存档已不存在，但云端仍有备份；请选择覆盖方向".to_string(),
        };
    }
    let cloud_unchanged = hash::digest_eq(cloud.aggregate(), &cache.aggregate_hash);
    let local_unchanged = hash::digest_eq(local_aggregate, &cache.aggregate_hash);
    match (local_unchanged, cloud_unchanged) {
        (true, true) => Decision::Noop {
            detail: "已是最新".to_string(),
            update_cache: false,
        },
        (false, true) => Decision::Push,
        (true, false) => Decision::Pull,
        (false, false) => {
            if cloud.version > cache.version {
                Decision::Conflict {
                    kind: ErrorKind::RemoteNewer,
                    detail: format!(
                        "云端与本地均已修改（云端 v{} > 本地缓存 v{}）",
                        cloud.version, cache.version
                    ),
                }
            } else if cloud.version == cache.version {
                Decision::Conflict {
                    kind: ErrorKind::Forked,
                    detail: format!(
                        "云端与本地版本同为 v{} 但内容不同，无法自动合并",
                        cache.version
                    ),
                }
            } else {
                Decision::Conflict {
                    kind: ErrorKind::RemoteRollback,
                    detail: format!(
                        "云端版本异常回退（云端 v{} < 本地缓存 v{}）",
                        cloud.version, cache.version
                    ),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Transfer plan (file-level diff)
// ---------------------------------------------------------------------------

/// One direction's file-level plan: only the files whose recorded SHA-256 (and
/// size) does not match the other side are transferred. The plan is built from
/// the local hashes the detection matrix already needs and the cloud
/// `meta.json` file table, so it costs no extra network round or local read.
#[derive(Debug, Default, PartialEq, Eq)]
struct TransferPlan {
    /// Files to PUT (upload) or GET (download), sorted by name.
    changed: Vec<String>,
    /// Cloud files absent locally: deleted after the new meta.json commits.
    /// Always empty for a download plan (local extras are dropped by the
    /// crash-safe replacement instead).
    remote_only: Vec<String>,
    /// Files that already match on both sides and are therefore skipped.
    skipped: usize,
}

impl TransferPlan {
    fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.remote_only.is_empty()
    }
}

/// Compare the local whitelist hashes with the cloud meta table. A missing
/// cloud meta means a first push: every local file is new.
fn plan_upload(hashed: &[(String, u64, String)], cloud: Option<&Meta>, full: bool) -> TransferPlan {
    let mut plan = TransferPlan::default();
    for (name, size, digest) in hashed {
        let same = cloud
            .and_then(|meta| meta.files.get(name))
            .is_some_and(|file| file.size == *size && hash::digest_eq(&file.sha256, digest));
        if full || !same {
            plan.changed.push(name.clone());
        } else {
            plan.skipped += 1;
        }
    }
    if let Some(cloud) = cloud {
        let local: HashSet<&str> = hashed.iter().map(|(name, _, _)| name.as_str()).collect();
        plan.remote_only = cloud
            .files
            .keys()
            .filter(|name| !local.contains(name.as_str()))
            .cloned()
            .collect();
    }
    plan
}

/// Compare the cloud meta table with the local whitelist hashes. A local file
/// that is missing or records another hash/size is fetched; the rest is left
/// untouched on the card.
fn plan_download(hashed: &[(String, u64, String)], cloud: &Meta, full: bool) -> TransferPlan {
    let local: std::collections::HashMap<&str, &(String, u64, String)> = hashed
        .iter()
        .map(|entry| (entry.0.as_str(), entry))
        .collect();
    let mut plan = TransferPlan::default();
    for (name, file) in &cloud.files {
        let same = local.get(name.as_str()).is_some_and(|(_, size, digest)| {
            *size == file.size && hash::digest_eq(digest, &file.sha256)
        });
        if full || !same {
            plan.changed.push(name.clone());
        } else {
            plan.skipped += 1;
        }
    }
    plan
}

// ---------------------------------------------------------------------------
// Transfer phases
// ---------------------------------------------------------------------------

/// Back up the cloud copy of a unit before an overwrite: MKCOL a uniquely named
/// `<unit>/.conflict.<stamp>-<id>/`, copy the old `meta.json`, fetch and verify
/// every listed payload file, and write the backup copy back with a read-back
/// verification. A manifest records whether the backup is complete; missing or
/// corrupt source files are reported as incomplete instead of being mistaken
/// for a recoverable snapshot. Returns the backup directory URL for
/// `LINKSLOT_CONFLICT`.
fn backup_cloud_unit(
    client: &dyn Storage,
    rep: &mut Reporter,
    unit_path: &[&str],
    old_meta: &Meta,
) -> Result<String> {
    backup_cloud_snapshot(
        client,
        rep,
        unit_path,
        old_meta,
        store::CONFLICT_MARKER,
        "linksave-conflict-backup",
        true,
    )
}

/// Save the current cloud version as an immutable history snapshot before a
/// normal upload replaces its files. This is independent of the conflict copy
/// used by forced overwrites and uses the same verified manifest format.
fn backup_cloud_history(
    client: &dyn Storage,
    rep: &mut Reporter,
    unit_path: &[&str],
    old_meta: &Meta,
) -> Result<String> {
    backup_cloud_snapshot(
        client,
        rep,
        unit_path,
        old_meta,
        ".linksave-history.",
        "linksave-history-snapshot",
        false,
    )
}

fn backup_cloud_snapshot(
    client: &dyn Storage,
    rep: &mut Reporter,
    unit_path: &[&str],
    old_meta: &Meta,
    marker: &str,
    manifest_kind: &str,
    conflict_report: bool,
) -> Result<String> {
    let dir_name = format!("{}{}-{}", marker, util::stamp_now(), util::unique_suffix());
    let dir_name = dir_name.as_str();
    let backup = with_name(unit_path, dir_name);
    client.mkcol(rep, &backup)?;

    let backup_meta = with_name(&backup, meta::META_NAME);
    client.put(rep, &backup_meta, &old_meta.to_bytes()?)?;
    rep.info(format!("已备份云端旧 meta.json（v{}）", old_meta.version));

    let mut file_records = serde_json::Map::new();
    let mut incomplete = Vec::new();
    for (name, expected) in &old_meta.files {
        let source = with_name(unit_path, name.as_str());
        let Some(bytes) = client.get(rep, &source)? else {
            rep.warn(format!("云端旧文件 {name} 已缺失，备份标记为不完整并跳过"));
            incomplete.push(format!("{name}（缺失）"));
            file_records.insert(
                name.clone(),
                serde_json::json!({
                    "sha256": expected.sha256,
                    "size": expected.size,
                    "status": "missing",
                }),
            );
            continue;
        };
        if let Err(err) = hash::verify_bytes(&bytes, expected.size, &expected.sha256) {
            rep.warn(format!(
                "云端旧文件 {name} 与旧清单不符，备份标记为不完整并跳过：{}",
                err.message()
            ));
            incomplete.push(format!("{name}（内容损坏）"));
            file_records.insert(
                name.clone(),
                serde_json::json!({
                    "sha256": expected.sha256,
                    "size": expected.size,
                    "actual_sha256": hash::sha256_hex(&bytes),
                    "status": "corrupt",
                }),
            );
            continue;
        }
        let target = with_name(&backup, name.as_str());
        client.put(rep, &target, &bytes)?;
        // A WebDAV/S3 adapter can acknowledge a PUT while storing different
        // bytes (or dropping the object). Read it back before claiming that the
        // backup is recoverable.
        let Some(read_back) = client.get(rep, &target)? else {
            return Err(LinkError::new(
                ErrorKind::Verify,
                format!("云端旧文件 {name} 备份后回读缺失，已中止覆盖"),
            ));
        };
        if let Err(err) = hash::verify_bytes(&read_back, expected.size, &expected.sha256) {
            return Err(LinkError::new(
                ErrorKind::Verify,
                format!(
                    "云端旧文件 {name} 备份回读校验失败，已中止覆盖：{}",
                    err.message()
                ),
            ));
        }
        file_records.insert(
            name.clone(),
            serde_json::json!({
                "sha256": expected.sha256,
                "size": expected.size,
                "status": "verified",
            }),
        );
    }
    let complete = incomplete.is_empty();
    let manifest = serde_json::json!({
        "schema": 1,
        "kind": manifest_kind,
        "unit_version": old_meta.version,
        "device_id": old_meta.device_id,
        "created_at": util::now_iso8601(),
        "complete": complete,
        "incomplete_files": incomplete,
        "files": file_records,
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|err| LinkError::new(ErrorKind::Fs, format!("生成备份清单失败：{err}")))?;
    let manifest_name = ".linksave-conflict.json";
    let manifest_path = with_name(&backup, manifest_name);
    client.put(rep, &manifest_path, &manifest_bytes)?;
    let read_back = client.get(rep, &manifest_path)?;
    if read_back.as_deref() != Some(manifest_bytes.as_slice()) {
        return Err(LinkError::new(
            ErrorKind::Verify,
            "冲突备份清单回读校验失败，已中止覆盖",
        ));
    }
    let url = client.location(&backup);
    if complete && conflict_report {
        rep.warn(format!("已备份并校验云端旧版本到 {url}"));
    } else if complete {
        rep.info(format!(
            "已保存可恢复历史快照（v{}）到 {url}",
            old_meta.version
        ));
    } else {
        rep.warn(format!(
            "已备份云端旧版本到 {url}，但备份不完整：{}",
            incomplete.join("、")
        ));
    }
    Ok(url)
}

/// Upload the local whitelist and commit the new meta last.
///
/// `backup_cloud` is set by `push --force` / `sync --resolve upload`: the old
/// cloud meta and every file it lists are copied into `.conflict.<stamp>/`
/// before the overwrite starts.
///
/// The upload is incremental: only files whose hash/size differs from the cloud
/// `meta.json` are PUT (all of them with `full`, the `--full` repair path). The
/// new meta still lists the whole local whitelist, so the cloud copy stays
/// complete and older clients can keep reading it.
#[allow(clippy::too_many_arguments)]
fn execute_upload(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    env: &UnitEnv,
    client: &dyn Storage,
    scan: &Scan,
    hashed: &[(String, u64, String)],
    device_id: &str,
    previous: Option<&Meta>,
    backup_cloud: bool,
    full: bool,
    action: &'static str,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let unit_path = env.unit_path();
    let plan = plan_upload(hashed, previous, full);
    if plan.is_empty() && !backup_cloud {
        // The detection matrix normally catches equal content first; if it did
        // not, only realign the cache instead of bumping a version for an empty
        // transfer. A forced overwrite (`backup_cloud`) still runs the normal
        // backup + meta commit path below.
        if let Some(meta) = previous {
            cache::save(
                &ctx.root,
                &env.spec,
                unit,
                &Cache::from_meta(meta, unit, env.remote.clone()),
            )?;
        }
        rep.info("内容一致，无需传输");
        return Ok(Outcome::noop(action, "内容一致，无需传输"));
    }
    let new_version = previous.map(|meta| meta.version + 1).unwrap_or(1);
    let new_meta = if env.spec.kind.is_state() {
        Meta::build(
            unit,
            new_version,
            device_id,
            hashed,
            scan.ring_count,
            previous,
        )
    } else {
        Meta::build_multi(
            env.spec.kind.clone(),
            unit,
            new_version,
            device_id,
            hashed,
            previous,
        )
    };

    rep.stage(Stage::Upload);
    if full {
        rep.info("全量模式（--full）：重传整个单元");
    }
    if plan.skipped > 0 {
        rep.info(format!("跳过 {} 个未变化文件", plan.skipped));
    }

    let mut conflict_path: Option<PathBuf> = None;
    if backup_cloud {
        if let Some(old_meta) = previous {
            let url = backup_cloud_unit(client, rep, &unit_path, old_meta)?;
            conflict_path = Some(PathBuf::from(url));
        }
    } else if let Some(old_meta) = previous {
        // Normal uploads also preserve the complete old version as a verified
        // immutable history snapshot before replacing its files. A `--full`
        // repair upload of identical content does not create a new history
        // version.
        let local_names: HashSet<&str> = hashed.iter().map(|(name, _, _)| name.as_str()).collect();
        let content_changed = hashed.iter().any(|(name, size, digest)| {
            old_meta
                .files
                .get(name)
                .is_none_or(|file| file.size != *size || !hash::digest_eq(&file.sha256, digest))
        }) || old_meta
            .files
            .keys()
            .any(|name| !local_names.contains(name.as_str()));
        if content_changed {
            backup_cloud_history(client, rep, &unit_path, old_meta)?;
        }
    }

    ensure_layout(client, rep)?;
    client.ensure_dir(rep, &unit_path)?;

    let token = util::unique_suffix();
    let mut move_supported = true;
    let changed: HashSet<&str> = plan.changed.iter().map(String::as_str).collect();
    for (name, _size, digest) in hashed {
        if !changed.contains(name.as_str()) {
            continue;
        }
        let path = env.unit_dir.join(name);
        let bytes = std::fs::read(&path)
            .map_err(|err| fs_error(format!("无法读取 {}", path.display()), err))?;
        let actual = hash::sha256_hex(&bytes);
        if !hash::digest_eq(&actual, digest) {
            return Err(LinkError::new(
                ErrorKind::Fs,
                format!("{name} 在扫描后发生了变化，请重试"),
            ));
        }
        if move_supported {
            let tmp = format!("{name}.linksave-tmp.{token}");
            let tmp_rel = with_name(&unit_path, tmp.as_str());
            let file_rel = with_name(&unit_path, name);
            client.put(rep, &tmp_rel, &bytes)?;
            match client.move_to(rep, &tmp_rel, &file_rel) {
                Ok(MoveOutcome::Moved) => rep.info(format!("已上传 {name}")),
                Ok(MoveOutcome::Unsupported) => {
                    move_supported = false;
                    rep.warn("WebDAV 不支持 MOVE，回退为直接 PUT（无原子覆盖）");
                    let _ = client.delete(rep, &tmp_rel);
                    client.put(rep, &file_rel, &bytes)?;
                    rep.info(format!("已上传 {name}（直接 PUT）"));
                }
                Ok(MoveOutcome::Conflict) => {
                    move_supported = false;
                    rep.warn("服务器拒绝 MOVE 覆盖（HTTP 409），回退为直接 PUT（无原子覆盖）");
                    let _ = client.delete(rep, &tmp_rel);
                    client.put(rep, &file_rel, &bytes)?;
                    rep.info(format!("已上传 {name}（直接 PUT）"));
                }
                Err(err) => {
                    let _ = client.delete(rep, &tmp_rel);
                    return Err(err);
                }
            }
        } else {
            client.put(rep, &with_name(&unit_path, name), &bytes)?;
            rep.info(format!("已上传 {name}（直接 PUT）"));
        }
    }

    // Commit point: meta.json goes last so a failure leaves the old meta
    // pointing at the old, still-present files.
    rep.stage(Stage::Commit);
    let meta_bytes = new_meta.to_bytes()?;
    let meta_path = with_name(&unit_path, meta::META_NAME);
    if move_supported {
        let tmp_meta = format!("meta.json.linksave-tmp.{token}");
        let tmp_rel = with_name(&unit_path, tmp_meta.as_str());
        client.put(rep, &tmp_rel, &meta_bytes)?;
        match client.move_to(rep, &tmp_rel, &meta_path) {
            Ok(MoveOutcome::Moved) => {}
            Ok(MoveOutcome::Unsupported) => {
                rep.warn("WebDAV 不支持 MOVE，回退为直接 PUT meta.json（接受风险）");
                let _ = client.delete(rep, &tmp_rel);
                client.put(rep, &meta_path, &meta_bytes)?;
            }
            Ok(MoveOutcome::Conflict) => {
                rep.warn("服务器拒绝 MOVE 覆盖（HTTP 409），回退为直接 PUT meta.json（接受风险）");
                let _ = client.delete(rep, &tmp_rel);
                client.put(rep, &meta_path, &meta_bytes)?;
            }
            Err(err) => {
                let _ = client.delete(rep, &tmp_rel);
                return Err(err);
            }
        }
    } else {
        client.put(rep, &meta_path, &meta_bytes)?;
    }

    // Deletion propagation: only after the new meta is committed.
    if let Some(old_meta) = previous {
        if config.sync_cfg().keep_remote {
            rep.info("sync.keep_remote=true，跳过云端旧文件清理");
        } else {
            let keep: HashSet<&str> = new_meta.files.keys().map(String::as_str).collect();
            for old_name in old_meta.files.keys() {
                if keep.contains(old_name.as_str()) {
                    continue;
                }
                let rel = with_name(&unit_path, old_name.as_str());
                match client.delete(rep, &rel) {
                    Ok(_) => rep.info(format!("已清理云端旧文件 {old_name}")),
                    Err(err) => rep.warn(format!(
                        "清理云端旧文件 {old_name} 失败（v1 不自动 GC，将残留）：{}",
                        err.message()
                    )),
                }
            }
        }
    }

    let new_cache = Cache::from_meta(&new_meta, unit, env.remote.clone());
    cache::save(&ctx.root, &env.spec, unit, &new_cache)?;
    Ok(Outcome::ok(action, Some(new_version), "推送成功").with_conflict(conflict_path))
}

/// 下载覆盖本地时，环形即时存档要额外保留的"本地独有新档"。
///
/// 旧行为把所有云端 `meta.files` 之外的本地文档都随备份丢掉（只剩冲突备份
/// 目录里的隐藏副本）。本地离线期间新存的即时档如果碰上「云端覆盖本地」的
/// 冲突选择，就会从相册里消失。现在这些新档并进环里保留下来，下次同步再推
/// 上云端；云端已淘汰/删除的旧档不在此列（照旧镜像云端）。
#[derive(Debug, Default, PartialEq, Eq)]
struct RingMerge {
    /// 从备份搬回本地目录的本地独有文件（`<stamp>.state` 及配对的 `.png`）。
    keep: HashSet<String>,
    /// 被更新的本地新档挤出环的云端条目：不落地、不从备份搬回，本地仍保持
    /// `RING_MAX` 条。云端那份不动，下次推送会把环同步成合并后的结果。
    drop: HashSet<String>,
}

/// 计算一次下载的环形合并方案；非默认多文件 `state` 单元返回空方案。
fn plan_ring_merge(
    spec: &UnitSpec,
    scan: &Scan,
    cloud_meta: &Meta,
    cache: Option<&Cache>,
) -> RingMerge {
    let mut merge = RingMerge::default();
    if spec.kind != Kind::State || spec.transfer != unit::Transfer::MultiFileJournal {
        return merge;
    }
    // Cloud ring states: (stamp, state file name).
    let cloud_states: Vec<(String, String)> = cloud_meta
        .files
        .keys()
        .filter_map(|name| unit::state_stamp(name).map(|stamp| (stamp.to_string(), name.clone())))
        .collect();
    // Local-only states: on the card, not in the cloud meta and never seen by
    // the last sync cache. A state the cache knows but the cloud dropped is a
    // mirrored deletion and stays dropped.
    let local_only: Vec<(String, String)> = scan
        .files
        .iter()
        .filter_map(|file| {
            let stamp = unit::state_stamp(&file.name)?;
            if cloud_meta.files.contains_key(&file.name)
                || cache.is_some_and(|cache| cache.files.contains_key(&file.name))
            {
                return None;
            }
            Some((stamp.to_string(), file.name.clone()))
        })
        .collect();
    if local_only.is_empty() {
        return merge;
    }

    // Cloud ring + local-only states, newest first (stamp order == time order),
    // capped at RING_MAX.
    let mut stamps: Vec<&str> = cloud_states
        .iter()
        .map(|(stamp, _)| stamp.as_str())
        .chain(local_only.iter().map(|(stamp, _)| stamp.as_str()))
        .collect();
    stamps.sort_unstable_by(|a, b| b.cmp(a));
    stamps.truncate(unit::RING_MAX);
    let kept: HashSet<&str> = stamps.into_iter().collect();

    for (stamp, name) in &cloud_states {
        if !kept.contains(stamp.as_str()) {
            merge.drop.insert(name.clone());
            merge.drop.insert(format!("{stamp}.png"));
        }
    }
    for (stamp, name) in &local_only {
        if !kept.contains(stamp.as_str()) {
            continue;
        }
        merge.keep.insert(name.clone());
        let thumb = format!("{stamp}.png");
        if !cloud_meta.files.contains_key(&thumb)
            && scan.files.iter().any(|file| file.name == thumb)
        {
            merge.keep.insert(thumb);
        }
    }
    merge
}

/// Download + verify the cloud unit, back up the local side when required,
/// then replace the local whitelist crash-safely.
///
/// The download is incremental: only files whose recorded hash/size differs
/// from the local whitelist are fetched (all of them with `full`, the `--full`
/// repair path). Unchanged local files are moved aside into the crash-safety
/// backup and straight back, so `store::restore_dir` can still recover from a
/// crash at any point of the commit.
///
/// `conflict_copy_always` is set by `pull --force` / `sync --resolve download`:
/// a local `<game>.conflict.<stamp>/` copy is made even when the local files
/// match the cache.
#[allow(clippy::too_many_arguments)]
fn execute_download(
    ctx: &Ctx,
    unit: &Unit,
    env: &UnitEnv,
    client: &dyn Storage,
    cloud_meta: &Meta,
    cloud_env: Option<&UnitEnv>,
    scan: &Scan,
    cache: Option<&Cache>,
    hashed: &[(String, u64, String)],
    local_dirty: bool,
    conflict_copy_always: bool,
    full: bool,
    action: &'static str,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let unit_path = cloud_env.unwrap_or(env).unit_path();
    let plan = plan_download(hashed, cloud_meta, full);
    let ring_merge = plan_ring_merge(&env.spec, scan, cloud_meta, cache);

    // Download to a same-volume temp directory first.
    std::fs::create_dir_all(&env.unit_dir)
        .map_err(|err| fs_error(format!("无法创建目录 {}", env.unit_dir.display()), err))?;
    store::probe_writable(&env.unit_dir)?;
    let temp = TempDir::create(&env.unit_dir, store::TMP_PREFIX)?;
    rep.stage(Stage::Download);
    if full {
        rep.info("全量模式（--full）：重新下载整个单元");
    }
    if plan.skipped > 0 {
        rep.info(format!("跳过 {} 个未变化文件", plan.skipped));
    }
    let mut downloaded: Vec<(String, Vec<u8>)> = Vec::with_capacity(plan.changed.len());
    for name in &plan.changed {
        let file = cloud_meta
            .files
            .get(name)
            .expect("download plan names come from the cloud meta");
        let rel = with_name(&unit_path, name.as_str());
        let bytes = client.get(rep, &rel)?.ok_or_else(|| {
            LinkError::new(
                ErrorKind::Server,
                format!(
                    "云端 meta.json 列出的文件 {name} 不存在（{} 字节）",
                    file.size
                ),
            )
        })?;
        downloaded.push((name.clone(), bytes));
    }

    rep.stage(Stage::Verify);
    for (name, bytes) in &downloaded {
        let file = cloud_meta
            .files
            .get(name)
            .expect("download list comes from meta");
        hash::verify_bytes(bytes, file.size, &file.sha256).map_err(|err| {
            LinkError::new(ErrorKind::Verify, format!("{name}: {}", err.message()))
        })?;
        temp.write(name, bytes)?;
    }
    rep.info(format!("已校验 {} 个文件", downloaded.len()));

    // Preserve the local side before replacing it: always for a forced
    // overwrite, and otherwise only when unsynced local changes would be lost.
    let mut conflict_path: Option<PathBuf> = None;
    if conflict_copy_always || (local_dirty && !scan.is_empty()) {
        let names: Vec<String> = scan.files.iter().map(|file| file.name.clone()).collect();
        let path = store::conflict_copy(&env.unit_dir, &env.parent, &unit.game, &names)?;
        rep.warn(format!("本地旧存档已备份到 {}", path.display()));
        conflict_path = Some(path);
    }

    // Crash-safe replacement: move the whole replaceable whitelist into the
    // backup, journal the names this pull may install, put the verified
    // downloads in place, then move the files the cloud did not change straight
    // back. Anything left in the backup (the replaced files, ring files the
    // cloud dropped, orphan thumbnails) is dropped on commit. A crash at any
    // point replays through `store::restore_dir`, which uses the journal to
    // tell half-installed new files from originals that never reached the
    // backup.
    rep.stage(Stage::Commit);
    let mut backup = store::BackupDir::create(&env.unit_dir)?;
    for (name, _path) in unit::local_replaceable_files_for(&env.unit_dir, &env.spec.kind)? {
        backup.move_in(&name)?;
    }
    // Every original is safe in the backup: record what this pull may install
    // before the first new file is moved in.
    backup.write_journal(&plan.changed)?;
    let changed: HashSet<&str> = plan.changed.iter().map(String::as_str).collect();
    for (name, _bytes) in &downloaded {
        store::move_file(&temp.path().join(name), &env.unit_dir.join(name))?;
    }
    for (name, _path) in unit::local_replaceable_files_for(backup.path(), &env.spec.kind)? {
        if ring_merge.drop.contains(&name) {
            continue;
        }
        if cloud_meta.files.contains_key(&name) && !changed.contains(name.as_str()) {
            store::move_file(&backup.path().join(&name), &env.unit_dir.join(name))?;
        }
    }
    // 本地独有、云端还不知道的新档：从备份搬回本地并入环（下一轮同步会推上去）。
    for name in &ring_merge.keep {
        let from = backup.path().join(name);
        if from.exists() {
            store::move_file(&from, &env.unit_dir.join(name))?;
        }
    }
    // 被更新的本地新档挤出环的云端条目：已经落地的删掉，保持本地环不超过 RING_MAX。
    for name in &ring_merge.drop {
        let path = env.unit_dir.join(name);
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|err| fs_error(format!("无法删除 {}", path.display()), err))?;
        }
    }
    backup.commit()?;

    let new_cache = Cache::from_meta_for(cloud_meta, unit, env.remote.clone(), &env.spec);
    cache::save(&ctx.root, &env.spec, unit, &new_cache)?;
    rep.info(format!("已更新缓存到 v{}", cloud_meta.version));
    Ok(Outcome::ok(action, Some(cloud_meta.version), "拉取成功").with_conflict(conflict_path))
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Push one unit to WebDAV. Never returns `Err`: failures become
/// `Outcome::error/conflict` so the CLI always prints the stdout contract.
pub fn push(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    options: PushOptions,
    rep: &mut Reporter,
) -> Outcome {
    match run_push(ctx, config, unit, options, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("push", &err, None, None),
    }
}

/// Pull one unit from WebDAV.
pub fn pull(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    options: PullOptions,
    rep: &mut Reporter,
) -> Outcome {
    match run_pull(ctx, config, unit, options, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("pull", &err, None, None),
    }
}

/// Push one named unit (`state`, `sav`, or a profile-declared extra unit).
pub fn push_kind(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    kind: Kind,
    options: PushOptions,
    rep: &mut Reporter,
) -> Outcome {
    match &kind {
        Kind::State => push(ctx, config, unit, options, rep),
        Kind::Sav => push_sav(ctx, config, unit, options, rep),
        Kind::Other(_) => {
            let spec = UnitSpec::for_kind(kind.clone(), unit, &ctx.root);
            if spec.transfer == unit::Transfer::MultiFileJournal {
                match run_push_multi(ctx, config, unit, kind, options, rep) {
                    Ok(outcome) => outcome,
                    Err(err) => Outcome::error("push", &err, None, None),
                }
            } else {
                match run_push_file(ctx, config, unit, kind, options, rep) {
                    Ok(outcome) => outcome,
                    Err(err) => Outcome::error("push", &err, None, None),
                }
            }
        }
    }
}

/// Pull one named unit (`state`, `sav`, or a profile-declared extra unit).
pub fn pull_kind(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    kind: Kind,
    options: PullOptions,
    rep: &mut Reporter,
) -> Outcome {
    match &kind {
        Kind::State => pull(ctx, config, unit, options, rep),
        Kind::Sav => pull_sav(ctx, config, unit, options, rep),
        Kind::Other(_) => {
            let spec = UnitSpec::for_kind(kind.clone(), unit, &ctx.root);
            if spec.transfer == unit::Transfer::MultiFileJournal {
                match run_pull_multi(ctx, config, unit, kind, options, rep) {
                    Ok(outcome) => outcome,
                    Err(err) => Outcome::error("pull", &err, None, None),
                }
            } else {
                match run_pull_file(ctx, config, unit, kind, options, rep) {
                    Ok(outcome) => outcome,
                    Err(err) => Outcome::error("pull", &err, None, None),
                }
            }
        }
    }
}

/// Smart bidirectional sync: decide once, then reuse the push or pull phase.
pub fn sync(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    options: SyncOptions,
    rep: &mut Reporter,
) -> Outcome {
    match run_sync_all(ctx, config, unit, options, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("sync", &err, None, None),
    }
}

/// Read-only status: local whitelist + cache + cloud meta (never writes).
///
/// With `offline` the network is never touched: the answer comes from the
/// local cache and the local files only, and the payload carries
/// `"offline": true` so a frontend can label it as "last known".
pub fn status(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    offline: bool,
    rep: &mut Reporter,
) -> Outcome {
    if offline {
        return match run_status_offline(ctx, config, unit, rep) {
            Ok(outcome) => outcome,
            Err(err) => Outcome::error("status", &err, None, None),
        };
    }
    match run_status(ctx, config, unit, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("status", &err, None, None),
    }
}

/// Read-only cloud verification: download every file listed by the active
/// state/battery meta and check its actual size and SHA-256. No local files,
/// caches, meta.json or cloud objects are modified.
pub fn verify(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    only: Option<Kind>,
    rep: &mut Reporter,
) -> Outcome {
    match run_verify(ctx, config, unit, only, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("verify", &err, None, None),
    }
}

fn run_verify(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    only: Option<Kind>,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let _lock = UnitLock::acquire(&ctx.root)?;
    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    let kinds = match only {
        Some(kind) => vec![kind],
        None => vec![Kind::State, Kind::Sav],
    };
    let mut checked_units = 0usize;
    let mut checked_files = 0usize;
    let mut issues: Vec<serde_json::Value> = Vec::new();
    for kind in kinds {
        if kind == Kind::State && unit.state_format.is_none() {
            issues.push(serde_json::json!({
                "unit": "state",
                "code": "core_required",
                "detail": "即时存档缺少共享核心构建或私有调用方标识，无法校验该 lane",
            }));
            continue;
        }
        let spec = UnitSpec::for_kind(kind.clone(), unit, &ctx.root);
        let segments = match &kind {
            Kind::Sav => sav_unit_path(unit)?,
            Kind::State | Kind::Other(_) => unit_segments(&spec, unit)?,
        };
        let unit_path = as_refs(&segments);
        let core = spec.scope.core();
        let Some(meta) = fetch_cloud_meta(client, rep, unit, &unit_path, &kind, core)? else {
            continue;
        };
        checked_units += 1;
        for (name, expected) in &meta.files {
            let rel = with_name(&unit_path, name.as_str());
            let Some(bytes) = client.get(rep, &rel)? else {
                issues.push(serde_json::json!({
                    "unit": kind.as_str(),
                    "file": name,
                    "code": "missing",
                    "detail": "meta.json 列出的文件在云端不存在",
                }));
                continue;
            };
            checked_files += 1;
            if let Err(err) = hash::verify_bytes(&bytes, expected.size, &expected.sha256) {
                issues.push(serde_json::json!({
                    "unit": kind.as_str(),
                    "file": name,
                    "code": "integrity_mismatch",
                    "detail": err.message(),
                }));
            }
        }
    }
    let healthy = issues.is_empty();
    let data = serde_json::json!({
        "healthy": healthy,
        "checked_units": checked_units,
        "checked_files": checked_files,
        "issue_count": issues.len(),
        "issues": issues,
    });
    if healthy {
        rep.info(format!(
            "云端活动存档校验通过（{} 个单元，{} 个文件）",
            checked_units, checked_files
        ));
        Ok(Outcome::ok("verify", None, "云端活动存档校验通过").with_data(data))
    } else {
        let err = LinkError::new(
            ErrorKind::Verify,
            format!("发现 {} 个云端存档完整性问题", issues.len()),
        );
        Ok(Outcome::error("verify", &err, None, None).with_data(data))
    }
}

const HISTORY_DIR_PREFIX: &str = ".linksave-history.";

fn verify_error(message: impl Into<String>) -> LinkError {
    LinkError::new(ErrorKind::Verify, message.into())
}

fn snapshot_kind_label(name: &str) -> &'static str {
    if name.starts_with(HISTORY_DIR_PREFIX) {
        "history"
    } else {
        "conflict"
    }
}

fn valid_snapshot_dir_name(name: &str) -> bool {
    (name.starts_with(HISTORY_DIR_PREFIX) || name.starts_with(store::CONFLICT_MARKER))
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

fn local_conflict_entries(
    root: &std::path::Path,
    config: &Config,
    unit: &Unit,
    kind: &Kind,
) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    let prefix = format!("{}{}", unit.game, store::CONFLICT_MARKER);
    let (parent, sav_file) = match kind {
        Kind::Sav => {
            let spec = UnitSpec::for_kind(kind.clone(), unit, root);
            let Some(target) = spec.local.as_file() else {
                return out;
            };
            let Some(parent) = target.parent().map(Path::to_path_buf) else {
                return out;
            };
            (parent, true)
        }
        Kind::State => {
            if crate::layout::is_single_state() {
                return out;
            }
            let Ok(env) = UnitEnv::new(root, unit, config) else {
                return out;
            };
            (env.parent, false)
        }
        Kind::Other(_) => return out,
    };
    let Ok(items) = std::fs::read_dir(&parent) else {
        return out;
    };
    for item in items.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        if !name.starts_with(&prefix) {
            continue;
        }
        let path = item.path();
        if sav_file {
            if !path.is_file() {
                continue;
            }
        } else if !path.is_dir() {
            continue;
        }
        let manifest_path = if sav_file {
            parent.join(format!(".linksave-conflict.{name}.json"))
        } else {
            path.join(store::LOCAL_CONFLICT_MANIFEST)
        };
        let manifest = std::fs::read(&manifest_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        let complete = manifest
            .as_ref()
            .and_then(|value| value["complete"].as_bool())
            .unwrap_or(false);
        out.push(serde_json::json!({
            "unit": kind.as_str(),
            "name": path.display().to_string(),
            "kind": "local_conflict",
            "source": "local",
            "created_at": manifest.as_ref().and_then(|value| value["created_at"].as_str()),
            "complete": complete,
            "recoverable": complete,
            "restore_supported": matches!(kind, Kind::Sav | Kind::State),
            "incomplete_files": manifest.as_ref().and_then(|value| value.get("incomplete_files").cloned()),
        }));
    }
    out
}

fn tar_octal(field: &mut [u8], value: u64) {
    let text = format!("{:0width$o}\0", value, width = field.len() - 1);
    field.copy_from_slice(text.as_bytes());
}

fn tar_append(out: &mut Vec<u8>, name: &str, data: &[u8]) -> Result<()> {
    if name.is_empty() || name.len() > 100 || !name.is_ascii() {
        return Err(LinkError::config(format!("恢复包内部路径不合法：{name}")));
    }
    let mut header = [0u8; 512];
    header[..name.len()].copy_from_slice(name.as_bytes());
    tar_octal(&mut header[100..108], 0o644);
    tar_octal(&mut header[108..116], 0);
    tar_octal(&mut header[116..124], 0);
    tar_octal(&mut header[124..136], data.len() as u64);
    tar_octal(&mut header[136..148], 0);
    header[148..156].fill(b' ');
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let checksum: u32 = header.iter().map(|byte| *byte as u32).sum();
    let checksum_text = format!("{:06o}\0 ", checksum);
    header[148..156].copy_from_slice(checksum_text.as_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(data);
    let padding = (512 - data.len() % 512) % 512;
    out.resize(out.len() + padding, 0);
    Ok(())
}

/// Export complete, verified local conflict copies for this game as a portable
/// TAR recovery pack. The pack can be uploaded to LinkSave Server's
/// `/v1/web/libraries/{id}/local-conflicts/inspect` or `/restore`.
pub fn export_local_conflicts(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    only: Option<Kind>,
    out_path: &Path,
    rep: &mut Reporter,
) -> Outcome {
    match run_export_local_conflicts(ctx, config, unit, only, out_path, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("conflicts", &err, None, None),
    }
}

fn run_export_local_conflicts(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    only: Option<Kind>,
    out_path: &Path,
    rep: &mut Reporter,
) -> Result<Outcome> {
    if out_path.as_os_str().is_empty() {
        return Err(LinkError::config(
            "conflicts export 需要 --out <恢复包.tar>",
        ));
    }
    let _lock = UnitLock::acquire(&ctx.root)?;
    let prefix = format!("{}{}", unit.game, store::CONFLICT_MARKER);
    let kinds = match only {
        Some(kind) => vec![kind],
        None => vec![Kind::State, Kind::Sav],
    };
    let mut tar: Vec<u8> = Vec::new();
    let mut entries: Vec<serde_json::Value> = Vec::new();
    for kind in kinds {
        let (parent, sav_file) = match kind {
            Kind::Sav => {
                let spec = UnitSpec::sav(unit, &ctx.root);
                let Some(target) = spec.local.as_file() else {
                    continue;
                };
                let Some(parent) = target.parent().map(Path::to_path_buf) else {
                    continue;
                };
                (parent, true)
            }
            Kind::State => {
                if crate::layout::is_single_state() {
                    continue;
                }
                let env = UnitEnv::new(&ctx.root, unit, config)?;
                (env.parent, false)
            }
            Kind::Other(_) => continue,
        };
        let Ok(items) = std::fs::read_dir(&parent) else {
            continue;
        };
        let mut names: Vec<String> = items
            .flatten()
            .map(|item| item.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(&prefix))
            .collect();
        names.sort();
        for name in names {
            let path = parent.join(&name);
            let manifest_path = if sav_file {
                if !path.is_file() {
                    continue;
                }
                parent.join(format!(".linksave-conflict.{name}.json"))
            } else {
                if !path.is_dir() {
                    continue;
                }
                path.join(store::LOCAL_CONFLICT_MANIFEST)
            };
            let Ok(manifest_raw) = std::fs::read(&manifest_path) else {
                rep.warn(format!("跳过缺少校验清单的本机冲突副本 {name}"));
                continue;
            };
            let Ok(manifest) = serde_json::from_slice::<serde_json::Value>(&manifest_raw) else {
                rep.warn(format!("跳过校验清单格式无效的本机冲突副本 {name}"));
                continue;
            };
            if manifest["complete"].as_bool() != Some(true) {
                rep.warn(format!("跳过标记为不完整的本机冲突副本 {name}"));
                continue;
            }
            let Some(files_map) = manifest["files"].as_object() else {
                continue;
            };
            let entry_index = entries.len();
            let mut file_records: Vec<serde_json::Value> = Vec::new();
            let mut payloads: Vec<(String, Vec<u8>)> = Vec::new();
            let mut intact = true;
            for (original_name, record) in files_map {
                if original_name.is_empty()
                    || original_name.contains('/')
                    || original_name.contains('\\')
                    || original_name.starts_with('.')
                {
                    intact = false;
                    break;
                }
                if record["status"].as_str() != Some("verified") {
                    intact = false;
                    break;
                }
                let (Some(sha), Some(size)) = (record["sha256"].as_str(), record["size"].as_u64())
                else {
                    intact = false;
                    break;
                };
                let source = if sav_file {
                    path.clone()
                } else {
                    path.join(original_name)
                };
                let Ok(bytes) = std::fs::read(&source) else {
                    intact = false;
                    break;
                };
                if hash::verify_bytes(&bytes, size, sha).is_err() {
                    intact = false;
                    break;
                }
                let archive_path = format!("files/e{entry_index}/f{}", payloads.len());
                file_records.push(serde_json::json!({
                    "name": original_name,
                    "sha256": sha,
                    "size": size,
                    "archive_path": archive_path,
                }));
                payloads.push((archive_path, bytes));
            }
            if !intact || file_records.is_empty() {
                rep.warn(format!("跳过校验失败的本机冲突副本 {name}"));
                continue;
            }
            let entry_id = format!("e{entry_index}");
            for (archive_path, bytes) in payloads {
                tar_append(&mut tar, &archive_path, &bytes)?;
            }
            entries.push(serde_json::json!({
                "id": entry_id,
                "unit": kind.as_str(),
                "name": name,
                "created_at": manifest["created_at"].clone(),
                "files": file_records,
            }));
        }
    }
    if entries.is_empty() {
        return Err(verify_error(
            "未找到完整且校验通过的本机冲突副本，无法导出恢复包",
        ));
    }
    let manifest = serde_json::json!({
        "schema": 1,
        "kind": "linksave-local-conflicts-pack",
        "created_at": util::now_iso8601(),
        "platform": unit.platform,
        "emulator": unit.emulator,
        "game": unit.game,
        "rom_sha256": unit.rom_sha256,
        "entries": entries,
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|err| LinkError::config(format!("恢复包清单生成失败：{err}")))?;
    let mut archive = Vec::new();
    tar_append(&mut archive, "manifest.json", &manifest_bytes)?;
    archive.extend_from_slice(&tar);
    archive.resize(archive.len() + 1024, 0);
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|err| fs_error(format!("无法创建输出目录 {}", parent.display()), err))?;
        }
    }
    store::atomic_write(out_path, &archive)?;
    let count = manifest["entries"].as_array().map(Vec::len).unwrap_or(0);
    rep.info(format!(
        "已导出 {count} 个本机冲突副本到 {}（{} 字节）",
        out_path.display(),
        archive.len()
    ));
    Ok(
        Outcome::ok("conflicts", None, "本机冲突恢复包导出成功").with_data(serde_json::json!({
            "output": out_path.display().to_string(),
            "entries": count,
            "bytes": archive.len(),
        })),
    )
}

/// List verified cloud history snapshots and conflict backups for a unit.
pub fn history(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    only: Option<Kind>,
    rep: &mut Reporter,
) -> Outcome {
    match run_history(ctx, config, unit, only, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("history", &err, None, None),
    }
}

fn run_history(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    only: Option<Kind>,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let _lock = UnitLock::acquire(&ctx.root)?;
    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    let kinds = match only {
        Some(kind) => vec![kind],
        None => vec![Kind::State, Kind::Sav],
    };
    let mut entries: Vec<serde_json::Value> = Vec::new();
    for kind in kinds {
        if kind == Kind::State && unit.state_format.is_none() {
            continue;
        }
        let spec = UnitSpec::for_kind(kind.clone(), unit, &ctx.root);
        let segments = match &kind {
            Kind::Sav => sav_unit_path(unit)?,
            Kind::State | Kind::Other(_) => unit_segments(&spec, unit)?,
        };
        let unit_path = as_refs(&segments);
        if let Some(listing) = client.list(rep, &unit_path)? {
            for entry in listing {
                if !valid_snapshot_dir_name(&entry.name) {
                    continue;
                }
                let backup = with_name(&unit_path, entry.name.as_str());
                let manifest_path = with_name(&backup, ".linksave-conflict.json");
                let manifest = client
                    .get(rep, &manifest_path)?
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
                let complete = manifest
                    .as_ref()
                    .and_then(|value| value["complete"].as_bool())
                    .unwrap_or(false);
                let version = manifest
                    .as_ref()
                    .and_then(|value| value["unit_version"].as_u64());
                entries.push(serde_json::json!({
                    "unit": kind.as_str(),
                    "name": entry.name,
                    "kind": snapshot_kind_label(&entry.name),
                    "source": "cloud",
                    "restore_supported": true,
                    "version": version,
                    "device_id": manifest.as_ref().and_then(|value| value["device_id"].as_str()),
                    "created_at": manifest.as_ref().and_then(|value| value["created_at"].as_str()),
                    "complete": complete,
                    "recoverable": complete,
                    "incomplete_files": manifest.as_ref().and_then(|value| value.get("incomplete_files").cloned()),
                }));
            }
        }
        entries.extend(local_conflict_entries(&ctx.root, config, unit, &kind));
    }
    rep.info(format!("找到 {} 个云端历史/冲突备份", entries.len()));
    Ok(Outcome::ok("history", None, "云端历史/冲突备份列表")
        .with_data(serde_json::json!({ "entries": entries })))
}

/// Restore a cloud history snapshot or conflict backup as a new current
/// version. The backup bytes are fully verified before any active file is
/// replaced, and the backup directory is left in place.
pub fn restore(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    only: Option<Kind>,
    snapshot_name: &str,
    rep: &mut Reporter,
) -> Outcome {
    match run_restore(ctx, config, unit, only, snapshot_name, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("restore", &err, None, None),
    }
}

fn run_restore(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    only: Option<Kind>,
    snapshot_name: &str,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let snapshot_name = snapshot_name.trim();
    if !valid_snapshot_dir_name(snapshot_name) {
        return Err(verify_error(
            "无效的 --snapshot 名称（需要 .linksave-history.* 或 .conflict.*）",
        ));
    }
    let _lock = UnitLock::acquire(&ctx.root)?;
    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    let _session = crate::storage::begin_write_session(client, rep)?;
    let candidates = match only {
        Some(kind) => vec![kind],
        None => vec![Kind::State, Kind::Sav],
    };
    let mut selected: Option<(Kind, UnitSpec, Vec<String>)> = None;
    for kind in candidates {
        if kind == Kind::State && unit.state_format.is_none() {
            continue;
        }
        let spec = UnitSpec::for_kind(kind.clone(), unit, &ctx.root);
        let segments = match &kind {
            Kind::Sav => sav_unit_path(unit)?,
            Kind::State | Kind::Other(_) => unit_segments(&spec, unit)?,
        };
        let refs = as_refs(&segments);
        let backup = with_name(&refs, snapshot_name);
        let meta_path = with_name(&backup, meta::META_NAME);
        if client.get(rep, &meta_path)?.is_some() {
            selected = Some((kind, spec, segments));
            break;
        }
    }
    let Some((kind, spec, segments)) = selected else {
        return Err(verify_error(format!(
            "云端没有找到备份目录 {snapshot_name}"
        )));
    };
    let unit_path = as_refs(&segments);
    let backup = with_name(&unit_path, snapshot_name);
    let manifest_path = with_name(&backup, ".linksave-conflict.json");
    let manifest_bytes = client
        .get(rep, &manifest_path)?
        .ok_or_else(|| verify_error("备份目录缺少 .linksave-conflict.json，无法确认完整性"))?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes)
        .map_err(|err| verify_error(format!("备份清单格式无效：{err}")))?;
    if manifest["complete"].as_bool() != Some(true) {
        return Err(verify_error(
            "备份清单标记为不完整，拒绝恢复；请查看 manifest 的 incomplete_files",
        ));
    }
    let backup_meta_path = with_name(&backup, meta::META_NAME);
    let backup_meta_bytes = client
        .get(rep, &backup_meta_path)?
        .ok_or_else(|| verify_error("备份目录缺少旧 meta.json"))?;
    let backup_meta = Meta::parse(&backup_meta_bytes)?;
    let core = spec.scope.core();
    backup_meta.validate_kind(unit, &kind, core)?;
    let mut backup_files: Vec<(String, Vec<u8>)> = Vec::new();
    for (name, expected) in &backup_meta.files {
        let rel = with_name(&backup, name.as_str());
        let bytes = client
            .get(rep, &rel)?
            .ok_or_else(|| verify_error(format!("备份缺少文件 {name}")))?;
        hash::verify_bytes(&bytes, expected.size, &expected.sha256).map_err(|err| {
            LinkError::new(
                ErrorKind::Verify,
                format!("备份文件 {name} 校验失败：{}", err.message()),
            )
        })?;
        backup_files.push((name.clone(), bytes));
    }
    let current = fetch_cloud_meta(client, rep, unit, &unit_path, &kind, core)?;
    require_layout(client, rep)?;
    let next_version = current.as_ref().map(|meta| meta.version + 1).unwrap_or(1);
    let mut restored_meta = backup_meta;
    restored_meta.version = next_version;
    restored_meta.previous_version = current.as_ref().map(|meta| meta.version);
    restored_meta.device_id = "cli-restore".to_string();
    restored_meta.updated_at = util::now_iso8601();

    // Preserve the pre-restore current version before publishing the selected
    // backup as the new current version.
    if let Some(current_meta) = &current {
        backup_cloud_history(client, rep, &unit_path, current_meta)?;
    }

    // Upload payload files first, then meta.json last through the normal
    // verified atomic helper (the HTTP backend stages the whole unit). All
    // files of one publish must share the same temporary-upload token so the
    // server can associate staged payloads with the final meta commit.
    let upload_token = util::unique_suffix();
    for (name, bytes) in &backup_files {
        put_verified_atomic(client, rep, &unit_path, &upload_token, name.as_str(), bytes)?;
    }
    put_verified_atomic(
        client,
        rep,
        &unit_path,
        &upload_token,
        meta::META_NAME,
        &restored_meta.to_bytes()?,
    )?;
    let remote = remote_ref(config);
    cache::save(
        &ctx.root,
        &spec,
        unit,
        &Cache::from_meta(&restored_meta, unit, remote),
    )?;
    rep.info(format!(
        "已将 {} 恢复为目标库新版本 v{}（保留旧版 v{}）",
        snapshot_name,
        next_version,
        restored_meta.previous_version.unwrap_or(0)
    ));
    Ok(
        Outcome::ok("restore", Some(next_version), "恢复成功").with_data(serde_json::json!({
            "unit": kind.as_str(),
            "snapshot": snapshot_name,
            "version": next_version,
            "previous_version": restored_meta.previous_version,
        })),
    )
}

/// Restore a verified local battery-save conflict copy back to the active local
/// save path. The current local save is backed up first. State-directory
/// conflict copies are intentionally not handled by this local path.
pub fn restore_local(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    only: Option<Kind>,
    snapshot_path: &str,
    rep: &mut Reporter,
) -> Outcome {
    match run_restore_local(ctx, config, unit, only, snapshot_path, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("restore", &err, None, None),
    }
}

fn run_restore_local(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    only: Option<Kind>,
    snapshot_path: &str,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let _lock = UnitLock::acquire(&ctx.root)?;
    let path = PathBuf::from(snapshot_path);
    if path.is_dir() {
        if only == Some(Kind::Sav) {
            return Err(verify_error(
                "--local --only sav 需要一个本机 .conflict.*.sav 文件",
            ));
        }
        return restore_local_state(ctx, config, unit, &path, rep);
    }
    if !path.is_file() {
        return Err(verify_error("本机冲突副本文件不存在"));
    }
    if only == Some(Kind::State) {
        return Err(verify_error(
            "--local --only state 需要一个本机 .conflict.* 即时存档目录",
        ));
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let prefix = format!("{}{}", unit.game, store::CONFLICT_MARKER);
    if !file_name.starts_with(&prefix) {
        return Err(verify_error("所选文件不是该游戏的本机电池存档冲突副本"));
    }
    let parent = path
        .parent()
        .ok_or_else(|| verify_error("冲突副本缺少父目录"))?;
    let manifest_path = parent.join(format!(".linksave-conflict.{file_name}.json"));
    let manifest_raw = std::fs::read(&manifest_path).map_err(|err| {
        verify_error(format!(
            "本机冲突副本缺少校验清单 {}：{err}",
            manifest_path.display()
        ))
    })?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_raw)
        .map_err(|err| verify_error(format!("本机冲突副本清单格式无效：{err}")))?;
    if manifest["complete"].as_bool() != Some(true) {
        return Err(verify_error("本机冲突副本清单标记为不完整，拒绝恢复"));
    }
    let record = &manifest["files"][&file_name];
    let expected_sha = record["sha256"]
        .as_str()
        .ok_or_else(|| verify_error("本机冲突副本清单缺少 SHA-256"))?;
    let expected_size = record["size"]
        .as_u64()
        .ok_or_else(|| verify_error("本机冲突副本清单缺少文件大小"))?;
    let bytes =
        std::fs::read(&path).map_err(|err| verify_error(format!("无法读取本机冲突副本：{err}")))?;
    hash::verify_bytes(&bytes, expected_size, expected_sha).map_err(|err| {
        LinkError::new(
            ErrorKind::Verify,
            format!("本机冲突副本校验失败：{}", err.message()),
        )
    })?;
    let spec = UnitSpec::sav(unit, &ctx.root);
    let target = spec
        .local
        .as_file()
        .ok_or_else(|| verify_error("无法确定电池存档目标路径"))?;
    if target.is_file() {
        store::backup_local_file(target, &unit.game, "sav")?;
    }
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|err| fs_error(format!("无法创建目录 {}", dir.display()), err))?;
    }
    store::atomic_write(target, &bytes)?;
    rep.info(format!(
        "已从本机冲突副本 {file_name} 恢复电池存档（当前本地档已另存冲突副本；下次同步会按本地修改处理）"
    ));
    Ok(
        Outcome::ok("restore", None, "已从本机冲突副本恢复电池存档").with_data(serde_json::json!({
            "unit": "sav",
            "source": "local_conflict",
            "snapshot": file_name,
            "target": target.display().to_string(),
        })),
    )
}

fn restore_local_state(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    path: &Path,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let env = UnitEnv::new(&ctx.root, unit, config)?;
    let dir_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let prefix = format!("{}{}", unit.game, store::CONFLICT_MARKER);
    if !dir_name.starts_with(&prefix) {
        return Err(verify_error("所选目录不是该游戏的即时存档冲突副本"));
    }
    let manifest_raw = std::fs::read(path.join(store::LOCAL_CONFLICT_MANIFEST))
        .map_err(|err| verify_error(format!("本机冲突副本缺少校验清单：{err}")))?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_raw)
        .map_err(|err| verify_error(format!("本机冲突副本清单格式无效：{err}")))?;
    if manifest["complete"].as_bool() != Some(true) {
        return Err(verify_error("本机冲突副本清单标记为不完整，拒绝恢复"));
    }
    let files = manifest["files"]
        .as_object()
        .ok_or_else(|| verify_error("本机冲突副本清单缺少文件表"))?;
    let mut restored: Vec<(String, Vec<u8>)> = Vec::new();
    for (name, record) in files {
        if name.is_empty() || name.contains('/') || name.contains('\\') || name.starts_with('.') {
            return Err(verify_error(format!(
                "冲突副本文件表包含非法文件名：{name}"
            )));
        }
        if record["status"].as_str() != Some("verified") {
            return Err(verify_error(format!(
                "冲突副本条目 {name} 未标记为 verified"
            )));
        }
        let expected_sha = record["sha256"]
            .as_str()
            .ok_or_else(|| verify_error(format!("冲突副本条目 {name} 缺少 SHA-256")))?;
        let expected_size = record["size"]
            .as_u64()
            .ok_or_else(|| verify_error(format!("冲突副本条目 {name} 缺少大小")))?;
        let bytes = std::fs::read(path.join(name))
            .map_err(|err| verify_error(format!("无法读取冲突副本文件 {name}：{err}")))?;
        hash::verify_bytes(&bytes, expected_size, expected_sha).map_err(|err| {
            LinkError::new(
                ErrorKind::Verify,
                format!("冲突副本文件 {name} 校验失败：{}", err.message()),
            )
        })?;
        restored.push((name.clone(), bytes));
    }
    if restored.is_empty() {
        return Err(verify_error("本机冲突副本清单没有任何已验证文件"));
    }
    // Preserve the current active local whitelist before replacing it.
    let mut current_names: Vec<String> = Vec::new();
    if let Ok(items) = std::fs::read_dir(&env.unit_dir) {
        for item in items.flatten() {
            let name = item.file_name().to_string_lossy().to_string();
            if !name.starts_with('.') && item.path().is_file() {
                current_names.push(name);
            }
        }
    }
    current_names.sort();
    if !current_names.is_empty() {
        store::conflict_copy(&env.unit_dir, &env.parent, &unit.game, &current_names)?;
    }
    // Stage verified bytes in a same-volume temporary directory first.
    let temp_dir = env
        .parent
        .join(format!(".linksave-restore-tmp-{}", util::unique_suffix()));
    std::fs::create_dir_all(&temp_dir)
        .map_err(|err| fs_error(format!("无法创建恢复暂存目录 {}", temp_dir.display()), err))?;
    let stage_result = (|| -> Result<()> {
        for (name, bytes) in &restored {
            let staged = temp_dir.join(name);
            std::fs::write(&staged, bytes)
                .map_err(|err| fs_error(format!("无法写入暂存文件 {}", staged.display()), err))?;
            let readback = std::fs::read(&staged)
                .map_err(|err| fs_error(format!("无法读取暂存文件 {}", staged.display()), err))?;
            if readback != *bytes {
                return Err(verify_error(format!("暂存文件 {name} 回读校验失败")));
            }
        }
        Ok(())
    })();
    if let Err(err) = stage_result {
        let _ = std::fs::remove_dir_all(&temp_dir);
        return Err(err);
    }
    std::fs::create_dir_all(&env.unit_dir)
        .map_err(|err| fs_error(format!("无法创建单元目录 {}", env.unit_dir.display()), err))?;
    let restored_names: HashSet<&str> = restored.iter().map(|(name, _)| name.as_str()).collect();
    for (name, _) in &restored {
        let destination = env.unit_dir.join(name);
        if destination.exists() {
            std::fs::remove_file(&destination)
                .map_err(|err| fs_error(format!("无法替换 {}", destination.display()), err))?;
        }
        std::fs::rename(temp_dir.join(name), &destination)
            .map_err(|err| fs_error(format!("无法落位 {}", destination.display()), err))?;
    }
    for name in &current_names {
        if !restored_names.contains(name.as_str()) {
            let _ = std::fs::remove_file(env.unit_dir.join(name));
        }
    }
    store::sync_dir(&env.unit_dir);
    let _ = std::fs::remove_dir_all(&temp_dir);
    rep.info(format!(
        "已从本机即时存档冲突副本 {dir_name} 恢复（当前本地单元已另存冲突副本；下次同步会按本地修改处理）"
    ));
    Ok(
        Outcome::ok("restore", None, "已从本机冲突副本恢复即时存档").with_data(serde_json::json!({
            "unit": "state",
            "source": "local_conflict",
            "snapshot": dir_name,
            "target": env.unit_dir.display().to_string(),
            "files": restored.len(),
        })),
    )
}

/// Offline `status`: cache + local files, no network, no writes.
fn run_status_offline(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let remote = remote_ref(config);

    let state_spec = UnitSpec::state(unit, &ctx.root);
    let state_cache = load_cache(&ctx.root, &state_spec, unit, &remote, rep)?;
    let scan = unit::scan(&ctx.root, unit)?;
    let hashed = unit::hash_scan(&scan)?;
    let local_dirty = match &state_cache {
        Some(cache) => !hash::digest_eq(&local_aggregate(&hashed), &cache.aggregate_hash),
        None => !scan.is_empty(),
    };
    let state_version = state_cache.as_ref().map(|cache| cache.version);

    let sav_spec = UnitSpec::sav(unit, &ctx.root);
    let sav_cache = load_cache(&ctx.root, &sav_spec, unit, &remote, rep)?;
    let sav_present = unit::scan_sav(&ctx.root, unit)?.is_some();
    let sav_version = sav_cache.as_ref().map(|cache| cache.version);

    let state_format = unit.state_format.as_ref().map(|format| format.as_json());
    let cached_state_format = state_cache
        .as_ref()
        .and_then(|cache| cache.state_format.as_ref())
        .map(|format| format.as_json());

    let data = serde_json::json!({
        "offline": true,
        "state": {
            "cached_version": state_version,
            "synced_at": state_cache.as_ref().map(|cache| cache.synced_at.clone()),
            "local_files": scan.files.len(),
            "dirty": local_dirty,
            "syncable": unit.state_format.is_some(),
            "state_format": state_format,
            "cached_state_format": cached_state_format,
        },
        "sav": {
            "cached_version": sav_version,
            "synced_at": sav_cache.as_ref().map(|cache| cache.synced_at.clone()),
            "local_present": sav_present,
        },
    });

    let detail = match (state_version, sav_version) {
        (None, None) => "离线模式：还没有同步记录".to_string(),
        (Some(state), Some(sav)) => {
            format!("离线模式：上次同步 即时 v{state} / 电池 v{sav}")
        }
        (Some(state), None) => format!("离线模式：上次同步 即时 v{state}"),
        (None, Some(sav)) => format!("离线模式：上次同步 电池 v{sav}"),
    };

    let outcome = if state_version.is_some() || sav_version.is_some() {
        Outcome::ok("status", state_version, detail)
    } else {
        Outcome::noop("status", detail)
    };
    Ok(outcome.with_data(data))
}

fn run_push(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    options: PushOptions,
    rep: &mut Reporter,
) -> Result<Outcome> {
    // Under `--layout generic` the save state is a single file and shares the
    // battery-save transfer protocol.
    if crate::layout::is_single_state() {
        return run_push_file(ctx, config, unit, Kind::State, options, rep);
    }
    if unit.state_format.is_none() {
        return Err(LinkError::new(
            ErrorKind::CoreRequired,
            "推送即时存档需要核心构建或调用方标识：请传 --core-build（共享）或 --caller（私有）；只同步电池存档可用 --only sav",
        ));
    }
    let env = UnitEnv::new(&ctx.root, unit, config)?;
    let unit_path = env.unit_path();

    let _lock = UnitLock::acquire(&ctx.root)?;

    // A leftover backup directory means an interrupted pull: pushing the
    // half-replaced directory would upload inconsistent data.
    let recovered = store::recover_residual_backups(&env.unit_dir)?;
    if recovered > 0 {
        return Err(LinkError::new(
            ErrorKind::Fs,
            "检测到上次拉取残留的备份目录，已恢复本地文件；请重新拉取后再推送",
        ));
    }

    let scan = scan_local(&env)?;
    if !scan.has_resume {
        return Err(unit::missing_resume_error());
    }
    let hashed = unit::hash_scan(&scan)?;
    let aggregate_local = local_aggregate(&hashed);
    let device_id = config::device_id(&ctx.root, config);

    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    let _session = crate::storage::begin_write_session(client, rep)?;
    rep.stage(Stage::Connect);
    let core = unit::state_core(unit);
    let cloud_meta =
        fetch_cloud_meta(client, rep, unit, &unit_path, &Kind::State, core.as_deref())?;
    if cloud_meta.is_some() {
        require_layout(client, rep)?;
    }
    let cache = load_cache(&ctx.root, &env.spec, unit, &env.remote, rep)?;

    // Do not relabel a previous build's unchanged local state as this build's.
    if !options.force {
        let current_matches = cache
            .as_ref()
            .is_some_and(|cached| hash::digest_eq(&aggregate_local, &cached.aggregate_hash));
        if !current_matches {
            if let Some(old) =
                other_state_cache_match(&ctx.root, unit, &env.spec, &env.remote, &aggregate_local)?
            {
                let detail = provenance_detail(
                    &old,
                    unit.state_format.as_ref().expect("state format checked"),
                );
                let info =
                    build_conflict_info(cloud_meta.as_ref(), cache.as_ref(), &scan, &device_id);
                return Ok(
                    Outcome::conflict("push", ErrorKind::StateFormat, detail, None)
                        .with_conflict_info(info),
                );
            }
        }
    }

    let decision = decide_push(
        cloud_meta.as_ref(),
        cache.as_ref(),
        &aggregate_local,
        options.force,
    );
    if options.full && matches!(&decision, PushDecision::Noop { .. }) {
        // `--full` is the repair path: re-send the whole unit even though the
        // recorded content matches (e.g. a cloud data file was removed or
        // damaged behind meta.json's back). A concurrent `--force` still gets
        // its cloud backup before the overwrite.
        rep.info("全量模式（--full）：忽略“已是最新”，重传整个单元");
        let outcome = execute_upload(
            ctx,
            config,
            unit,
            &env,
            client,
            &scan,
            &hashed,
            &device_id,
            cloud_meta.as_ref(),
            options.force,
            true,
            "push",
            rep,
        )?;
        return Ok(outcome);
    }
    match decision {
        PushDecision::Noop {
            detail,
            update_cache,
        } => {
            if update_cache {
                if let Some(meta) = &cloud_meta {
                    let new_cache = Cache::from_meta(meta, unit, env.remote.clone());
                    cache::save(&ctx.root, &env.spec, unit, &new_cache)?;
                }
            }
            rep.info("内容一致，无需传输");
            Ok(Outcome::noop("push", detail))
        }
        PushDecision::Conflict { kind, detail } => {
            let info = build_conflict_info(cloud_meta.as_ref(), cache.as_ref(), &scan, &device_id);
            // Keep the actionable hint (`请先拉取` / `--force`) in the detail.
            let detail = LinkError::new(kind, detail).detail();
            Ok(Outcome::conflict("push", kind, detail, None).with_conflict_info(info))
        }
        PushDecision::Upload => {
            let outcome = execute_upload(
                ctx,
                config,
                unit,
                &env,
                client,
                &scan,
                &hashed,
                &device_id,
                cloud_meta.as_ref(),
                options.force,
                options.full,
                "push",
                rep,
            )?;
            Ok(outcome)
        }
    }
}

fn run_pull(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    options: PullOptions,
    rep: &mut Reporter,
) -> Result<Outcome> {
    if crate::layout::is_single_state() {
        return run_pull_file(ctx, config, unit, Kind::State, options, rep);
    }
    let env = UnitEnv::new(&ctx.root, unit, config)?;
    let unit_path = env.unit_path();
    if unit.state_format.is_none() {
        return Err(LinkError::new(
            ErrorKind::CoreRequired,
            "拉取即时存档需要核心构建或调用方标识：请传 --core-build（共享）或 --caller（私有）；只同步电池存档可用 --only sav",
        ));
    }

    let _lock = UnitLock::acquire(&ctx.root)?;

    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    let _session = crate::storage::begin_write_session(client, rep)?;
    rep.stage(Stage::Connect);
    let core = unit::state_core(unit);
    let mut cloud_meta =
        fetch_cloud_meta(client, rep, unit, &unit_path, &Kind::State, core.as_deref())?;
    let mut cloud_env: Option<UnitEnv> = None;
    if cloud_meta.is_none() {
        let legacy_spec = UnitSpec::state_legacy(unit, &ctx.root);
        let legacy_segments = unit_segments(&legacy_spec, unit)?;
        let legacy_path = as_refs(&legacy_segments);
        if let Some(meta) = fetch_cloud_meta(
            client,
            rep,
            unit,
            &legacy_path,
            &Kind::State,
            legacy_spec.scope.core(),
        )? {
            require_layout(client, rep)?;
            if !options.force {
                return Ok(Outcome::conflict(
                    "pull",
                    ErrorKind::StateFormat,
                    legacy_state_detail(),
                    None,
                ));
            }
            rep.warn("正在从旧版本路径导入即时存档（--force）");
            cloud_env = Some(UnitEnv::for_spec(legacy_spec, unit, config)?);
            cloud_meta = Some(meta);
        }
    }
    let Some(cloud_meta) = cloud_meta else {
        rep.info("云端没有该单元的 meta.json");
        return Ok(Outcome::noop("pull", "云端无此游戏存档"));
    };
    require_layout(client, rep)?;
    let cache = load_cache(&ctx.root, &env.spec, unit, &env.remote, rep)?;

    // Interrupted pull recovery must happen before we inspect local files.
    recover_interrupted_pull(&env, rep)?;
    let cache = cache_for_local_unit_dir(cache, &env.unit_dir, rep);
    let _device_id = config::device_id(&ctx.root, config);

    let scan = scan_local(&env)?;
    let hashed = unit::hash_scan(&scan)?;
    let aggregate_local = local_aggregate(&hashed);

    let cloud_updated = match &cache {
        Some(cache) => !hash::digest_eq(cloud_meta.aggregate(), &cache.aggregate_hash),
        None => true,
    };
    let local_dirty = match &cache {
        Some(cache) => !hash::digest_eq(&aggregate_local, &cache.aggregate_hash),
        None => !scan.is_empty(),
    };

    // `--full` is the repair path: skip the "already up to date" short-circuit
    // and fetch the whole cloud unit, so a locally damaged or missing file is
    // restored even when its recorded hash still matches the cache.
    if !options.force && !options.full {
        if let Some(_cache) = &cache {
            if !cloud_updated {
                if local_dirty {
                    rep.info("云端无更新，本地有未推送修改，不做覆盖");
                    return Ok(Outcome::noop("pull", "本地有未推送修改，请用 push 上传"));
                }
                rep.info("云端与本地一致");
                return Ok(Outcome::noop("pull", "已是最新"));
            }
        }
    }

    let outcome = execute_download(
        ctx,
        unit,
        &env,
        client,
        &cloud_meta,
        cloud_env.as_ref(),
        &scan,
        cache.as_ref(),
        &hashed,
        local_dirty,
        options.force,
        options.full,
        "pull",
        rep,
    )?;
    Ok(outcome)
}

/// Forced push for a multi-file profile unit (directory + `files.match`).
fn run_push_multi(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    kind: Kind,
    options: PushOptions,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let spec = UnitSpec::for_kind(kind.clone(), unit, &ctx.root);
    let env = UnitEnv::for_spec(spec.clone(), unit, config)?;
    let _lock = UnitLock::acquire(&ctx.root)?;
    let recovered = store::recover_residual_backups(&env.unit_dir)?;
    if recovered > 0 {
        return Err(LinkError::new(
            ErrorKind::Fs,
            "检测到上次拉取残留的备份目录，已恢复本地文件；请重新拉取后再推送",
        ));
    }
    let scan = unit::scan_dir_for_unit(&env.unit_dir, &kind)?;
    if scan.is_empty() {
        return Ok(Outcome::noop("push", "本地没有该单元文件"));
    }
    let hashed = unit::hash_scan(&scan)?;
    let aggregate_local = local_aggregate(&hashed);
    let device_id = config::device_id(&ctx.root, config);
    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    let _session = crate::storage::begin_write_session(client, rep)?;
    rep.stage(Stage::Connect);
    let unit_path = env.unit_path();
    let cloud_meta = fetch_cloud_meta(client, rep, unit, &unit_path, &kind, spec.scope.core())?;
    if cloud_meta.is_some() {
        require_layout(client, rep)?;
    }
    let cache = load_cache(&ctx.root, &env.spec, unit, &env.remote, rep)?;
    let decision = decide_push(
        cloud_meta.as_ref(),
        cache.as_ref(),
        &aggregate_local,
        options.force,
    );
    if options.full && matches!(&decision, PushDecision::Noop { .. }) {
        return execute_upload(
            ctx,
            config,
            unit,
            &env,
            client,
            &scan,
            &hashed,
            &device_id,
            cloud_meta.as_ref(),
            options.force,
            true,
            "push",
            rep,
        );
    }
    match decision {
        PushDecision::Noop {
            detail,
            update_cache,
        } => {
            if update_cache {
                if let Some(meta) = &cloud_meta {
                    cache::save(
                        &ctx.root,
                        &env.spec,
                        unit,
                        &Cache::from_meta(meta, unit, env.remote.clone()),
                    )?;
                }
            }
            Ok(Outcome::noop("push", detail))
        }
        PushDecision::Conflict { kind, detail } => {
            let info = build_conflict_info(cloud_meta.as_ref(), cache.as_ref(), &scan, &device_id);
            let detail = LinkError::new(kind, detail).detail();
            Ok(Outcome::conflict("push", kind, detail, None).with_conflict_info(info))
        }
        PushDecision::Upload => execute_upload(
            ctx,
            config,
            unit,
            &env,
            client,
            &scan,
            &hashed,
            &device_id,
            cloud_meta.as_ref(),
            options.force,
            options.full,
            "push",
            rep,
        ),
    }
}

/// Forced pull for a multi-file profile unit.
fn run_pull_multi(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    kind: Kind,
    options: PullOptions,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let spec = UnitSpec::for_kind(kind.clone(), unit, &ctx.root);
    let env = UnitEnv::for_spec(spec.clone(), unit, config)?;
    let _lock = UnitLock::acquire(&ctx.root)?;
    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    let _session = crate::storage::begin_write_session(client, rep)?;
    rep.stage(Stage::Connect);
    let unit_path = env.unit_path();
    let Some(cloud_meta) =
        fetch_cloud_meta(client, rep, unit, &unit_path, &kind, spec.scope.core())?
    else {
        rep.info("云端没有该单元的 meta.json");
        return Ok(Outcome::noop("pull", "云端无此游戏存档"));
    };
    require_layout(client, rep)?;
    let cache = load_cache(&ctx.root, &env.spec, unit, &env.remote, rep)?;
    recover_interrupted_pull(&env, rep)?;
    let scan = unit::scan_dir_for_unit(&env.unit_dir, &kind)?;
    let hashed = unit::hash_scan(&scan)?;
    let aggregate_local = local_aggregate(&hashed);
    let cloud_updated = match &cache {
        Some(cache) => !hash::digest_eq(cloud_meta.aggregate(), &cache.aggregate_hash),
        None => true,
    };
    let local_dirty = match &cache {
        Some(cache) => !hash::digest_eq(&aggregate_local, &cache.aggregate_hash),
        None => !scan.is_empty(),
    };
    if !options.force && !options.full {
        if let Some(cache) = &cache {
            if !cloud_updated {
                if local_dirty {
                    return Ok(Outcome::noop("pull", "本地有未推送修改，请用 push 上传"));
                }
                return Ok(Outcome::noop("pull", "已是最新"));
            }
            let _ = cache;
        }
    }
    execute_download(
        ctx,
        unit,
        &env,
        client,
        &cloud_meta,
        None,
        &scan,
        cache.as_ref(),
        &hashed,
        local_dirty,
        options.force,
        options.full,
        "pull",
        rep,
    )
}

// ---------------------------------------------------------------------------
// Dual-unit sync (v0.0.10)
// ---------------------------------------------------------------------------

/// Short label for the success banner (`已同步：即时 v13 / 电池 v9`).
fn kind_short(kind: &Kind) -> &str {
    match kind {
        Kind::State => "即时",
        Kind::Sav => "电池",
        Kind::Other(name) => name.as_str(),
    }
}

/// Full human label for detail lines.
fn kind_label(kind: &Kind) -> &str {
    match kind {
        Kind::State => "即时存档",
        Kind::Sav => "电池存档",
        Kind::Other(name) => name.as_str(),
    }
}

/// Aggregate over zero files — the "no local content" hash. A validated meta
/// always lists at least one file, so it can never equal a cloud aggregate.
fn empty_aggregate() -> String {
    hash::aggregate_hash(Vec::<(&str, &str)>::new())
}

/// Cloud/local version info of one unit for the `LINKSLOT_STATE_*`/`SAV_*`
/// block. After a successful transfer both sides equal the synced version.
fn unit_sides(
    snap: &UnitSnapshot,
    result: ResultKind,
    direction: Option<Direction>,
    version: Option<u64>,
    device_id: &str,
) -> (Option<UnitSide>, Option<UnitSide>) {
    // A unit with nothing anywhere has no side info worth reporting: just its
    // `*_RESULT=noop` line.
    if snap.cloud.is_none() && !snap.present {
        return (None, None);
    }
    let local_files = Some(snap.local_file_count());
    let local_updated = snap.local_mtime();
    let local_version = snap.cache.as_ref().map(|cache| cache.version);

    let cloud = snap.cloud.as_ref().map(|meta| UnitSide {
        version: Some(meta.version),
        device: Some(meta.device_id.clone()),
        updated: Some(meta.updated_at.clone()),
        files: Some(meta.files.len()),
    });
    let local = UnitSide {
        version: local_version,
        device: Some(device_id.to_string()),
        updated: local_updated,
        files: local_files,
    };

    match (result, direction) {
        (ResultKind::Ok, Some(Direction::Upload)) => {
            let side = UnitSide {
                version,
                device: Some(device_id.to_string()),
                updated: Some(util::now_iso8601()),
                files: local.files,
            };
            (Some(side.clone()), Some(side))
        }
        (ResultKind::Ok, Some(Direction::Download)) => {
            let side = cloud.unwrap_or_else(|| UnitSide {
                version,
                device: Some(device_id.to_string()),
                updated: Some(util::now_iso8601()),
                files: local.files,
            });
            (Some(side.clone()), Some(side))
        }
        _ => (cloud, Some(local)),
    }
}

/// Result of one unit inside a multi-unit sync (never `partial` itself; the
/// aggregate decides that).
#[derive(Clone, Debug)]
struct UnitResult {
    kind: Kind,
    result: ResultKind,
    direction: Option<Direction>,
    version: Option<u64>,
    error: ErrorKind,
    detail: String,
    conflict: Option<PathBuf>,
    info: Option<ConflictInfo>,
    cloud: Option<UnitSide>,
    local: Option<UnitSide>,
}

impl UnitResult {
    fn from_outcome(kind: Kind, direction: Direction, outcome: Outcome) -> UnitResult {
        UnitResult {
            kind,
            result: outcome.result(),
            direction: Some(direction),
            version: outcome.version(),
            error: outcome.error_kind(),
            detail: outcome.detail().to_string(),
            conflict: outcome.conflict_path().map(Path::to_path_buf),
            info: outcome.conflict_info().cloned(),
            cloud: None,
            local: None,
        }
    }

    fn noop(kind: Kind, detail: String) -> UnitResult {
        UnitResult {
            kind,
            result: ResultKind::Noop,
            direction: None,
            version: None,
            error: ErrorKind::None,
            detail,
            conflict: None,
            info: None,
            cloud: None,
            local: None,
        }
    }

    fn error(kind: Kind, err: &LinkError) -> UnitResult {
        UnitResult {
            kind,
            result: ResultKind::Error,
            direction: None,
            version: None,
            error: err.kind(),
            detail: err.detail(),
            conflict: None,
            info: None,
            cloud: None,
            local: None,
        }
    }

    fn conflict(
        kind: Kind,
        error: ErrorKind,
        detail: String,
        info: Option<ConflictInfo>,
    ) -> UnitResult {
        UnitResult {
            kind,
            result: ResultKind::Conflict,
            direction: None,
            version: None,
            error,
            detail,
            conflict: None,
            info,
            cloud: None,
            local: None,
        }
    }
}

/// Everything the orchestrator knows about one unit before executing.
struct UnitSnapshot {
    kind: Kind,
    state: Option<UnitEnv>,
    file: Option<FileEnv>,
    remote: RemoteRef,
    scan: Option<Scan>,
    hashed: Vec<(String, u64, String)>,
    local_file: Option<unit::FileScan>,
    sav_digest: Option<String>,
    present: bool,
    aggregate: String,
    cloud: Option<Meta>,
    /// Where the cloud meta came from when it is a legacy unversioned lane.
    cloud_env: Option<UnitEnv>,
    /// Cloud content is a pre-token state lane that must be imported/treated
    /// explicitly, not auto-pulled.
    legacy: bool,
    cache: Option<Cache>,
    decision: Decision,
}

impl UnitSnapshot {
    fn spec(&self) -> &UnitSpec {
        if let Some(file) = &self.file {
            return &file.spec;
        }
        &self
            .state
            .as_ref()
            .expect("a directory state snapshot carries its env")
            .spec
    }

    fn local_dirty(&self) -> bool {
        match &self.cache {
            Some(cache) => !hash::digest_eq(&self.aggregate, &cache.aggregate_hash),
            None => self.present,
        }
    }

    fn local_file_count(&self) -> usize {
        if self.file.is_some() {
            return usize::from(self.present);
        }
        self.scan.as_ref().map(|scan| scan.files.len()).unwrap_or(0)
    }

    fn local_mtime(&self) -> Option<String> {
        let paths: Vec<&Path> = if let Some(file) = &self.local_file {
            vec![file.path.as_path()]
        } else {
            self.scan
                .as_ref()
                .map(|scan| scan.files.iter().map(|file| file.path.as_path()).collect())
                .unwrap_or_default()
        };
        util::newest_mtime_iso(paths)
    }

    fn local_path(&self) -> Option<&Path> {
        if let Some(file) = &self.local_file {
            return Some(file.path.as_path());
        }
        self.scan
            .as_ref()
            .and_then(|scan| scan.files.first())
            .map(|file| file.path.as_path())
    }

    fn conflict_info(&self, device_id: &str) -> Option<ConflictInfo> {
        if self.file.is_some() {
            return Some(build_sav_conflict_info(
                self.cloud.as_ref(),
                self.cache.as_ref(),
                self.local_path(),
                device_id,
            ));
        }
        Some(build_conflict_info(
            self.cloud.as_ref(),
            self.cache.as_ref(),
            self.scan.as_ref().expect("state ring snapshot has a scan"),
            device_id,
        ))
    }
}

/// One cache entry of the same game/remote written under a different state
/// scope (an older core build). Used to stop a build switch from silently
/// relabelling the previous build's local state as the new build's.
fn other_state_cache_match(
    root: &Path,
    unit: &Unit,
    spec: &UnitSpec,
    remote: &RemoteRef,
    aggregate: &str,
) -> Result<Option<Cache>> {
    let dir = cache::cache_dir_for(root, remote);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(fs_error(format!("无法读取缓存目录 {}", dir.display()), err)),
    };
    let mut matches = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(cached) = serde_json::from_slice::<Cache>(&bytes) else {
            continue;
        };
        if cached.kind != Kind::State || cached.unit.game != unit.game {
            continue;
        }
        if cached.core.as_deref() == spec.scope.core() {
            continue;
        }
        if !cached.unit.matches(unit) || !cached.remote_matches(remote) {
            continue;
        }
        if !hash::digest_eq(&cached.aggregate_hash, aggregate) {
            continue;
        }
        matches.push(cached);
    }
    matches.sort_by(|left, right| right.synced_at.cmp(&left.synced_at));
    Ok(matches.into_iter().next())
}

fn provenance_detail(old: &Cache, current: &crate::state_format::StateFormat) -> String {
    let old_desc = match &old.state_format {
        Some(format) => format.describe(),
        None => match &old.core {
            Some(core) => format!("{core}（旧格式，无构建标识）"),
            None => "旧构建（无标识）".to_string(),
        },
    };
    format!(
        "本机即时存档上次由 {old_desc} 同步，当前是 {}；不会自动写入当前身份的云端 lane。请先在游戏内重新保存一次，或用 --resolve state=upload 迁移（会先备份）",
        current.describe()
    )
}

/// User-facing explanation for a legacy (pre core-build-token) state lane.
fn legacy_state_detail() -> String {
    "云端只有旧版本路径的即时存档（没有核心构建信息）；请选择方向：\
     --resolve state=download 导入旧存档（先备份），\
     --resolve state=upload 把本机存档写入当前构建的云端 lane，\
     或 --only sav 只同步电池存档"
        .to_string()
}

/// Read one unit's local snapshot, cloud meta and cache, then decide.
///
/// Any error here (unreadable file, corrupt meta, wrong kind) aborts the whole
/// sync before a single byte is transferred (`core-required` is the one
/// per-unit error the orchestrator turns into a result instead).
#[allow(clippy::too_many_arguments)]
fn prepare_unit(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    kind: Kind,
    client: &dyn Storage,
    layout_done: &mut bool,
    recover: bool,
    enforce_identity: bool,
    rep: &mut Reporter,
) -> Result<UnitSnapshot> {
    let spec = UnitSpec::for_kind(kind.clone(), unit, &ctx.root);
    let segments = unit_segments(&spec, unit)?;
    let unit_path = as_refs(&segments);

    let (scan, local_file, sav_digest, present) = match kind {
        Kind::State => {
            if crate::layout::is_single_state() {
                match unit::scan_state_file(&ctx.root, unit)? {
                    Some(file) => {
                        let digest = hash::sha256_file(&file.path)?;
                        (None, Some(file), Some(digest), true)
                    }
                    None => (None, None, None, false),
                }
            } else {
                let env = UnitEnv::new(&ctx.root, unit, config)?;
                if recover {
                    recover_interrupted_pull(&env, rep)?;
                }
                let scan = scan_local(&env)?;
                let present = !scan.is_empty();
                (Some(scan), None, None, present)
            }
        }
        Kind::Sav => match unit::scan_sav(&ctx.root, unit)? {
            Some(scan) => {
                let digest = hash::sha256_file(&scan.path)?;
                (
                    None,
                    Some(unit::FileScan {
                        path: scan.path,
                        size: scan.size,
                    }),
                    Some(digest),
                    true,
                )
            }
            None => (None, None, None, false),
        },
        Kind::Other(_) => {
            if spec.transfer == unit::Transfer::MultiFileJournal {
                let env = UnitEnv::for_spec(spec.clone(), unit, config)?;
                if recover {
                    recover_interrupted_pull(&env, rep)?;
                }
                let scan = unit::scan_dir_for_unit(&env.unit_dir, &kind)?;
                let present = !scan.is_empty();
                (Some(scan), None, None, present)
            } else {
                let path = spec
                    .local
                    .as_file()
                    .ok_or_else(|| LinkError::config("附加单元必须是单文件单元"))?;
                match unit::scan_file_path(path)? {
                    Some(file) => {
                        let digest = hash::sha256_file(&file.path)?;
                        (None, Some(file), Some(digest), true)
                    }
                    None => (None, None, None, false),
                }
            }
        }
    };

    let mut cloud = fetch_cloud_meta(client, rep, unit, &unit_path, &kind, spec.scope.core())?;
    // Save states written before core build tokens lived at the unversioned
    // scope (`state/<core>/`). Never mix them into the versioned lane
    // silently: report them as a `state-format` conflict so the user can
    // import or adopt explicitly.
    let mut cloud_env: Option<UnitEnv> = None;
    let mut legacy = false;
    if kind == Kind::State
        && unit.state_format.is_some()
        && cloud.is_none()
        && !crate::layout::is_single_state()
    {
        let legacy_spec = UnitSpec::state_legacy(unit, &ctx.root);
        let legacy_segments = unit_segments(&legacy_spec, unit)?;
        let legacy_path = as_refs(&legacy_segments);
        if let Some(meta) = fetch_cloud_meta(
            client,
            rep,
            unit,
            &legacy_path,
            &kind,
            legacy_spec.scope.core(),
        )? {
            legacy = true;
            cloud_env = Some(UnitEnv::for_spec(legacy_spec, unit, config)?);
            cloud = Some(meta);
        }
    }
    if cloud.is_some() && !*layout_done {
        require_layout(client, rep)?;
        *layout_done = true;
    }

    // A state transfer without any caller identity is refused. The
    // battery save is independent and never reaches this check.
    if kind == Kind::State
        && enforce_identity
        && unit.state_format.is_none()
        && (present || cloud.is_some())
    {
        return Err(LinkError::new(
            ErrorKind::CoreRequired,
            "同步即时存档需要核心构建或调用方标识：请传 --core-build（共享）或 --caller（私有）；只同步电池存档可用 --only sav",
        ));
    }

    // A single-file unit's cloud name depends on the layout marker; the
    // battery name is resolved from it, a single-file state is always
    // `resume.state`.
    let cloud_name = match kind {
        Kind::Sav => Some(resolve_sav_name(client, rep, unit)?),
        Kind::State if crate::layout::is_single_state() => Some(unit::RESUME.to_string()),
        Kind::State => None,
        Kind::Other(_) if spec.transfer == unit::Transfer::MultiFileJournal => None,
        Kind::Other(_) => local_file
            .as_ref()
            .and_then(|file| file.path.file_name())
            .map(|name| name.to_string_lossy().to_string())
            .or_else(|| {
                cloud
                    .as_ref()
                    .and_then(|meta| meta.files.keys().next().cloned())
            }),
    };
    let (hashed, aggregate) = match (&cloud_name, &local_file, &sav_digest) {
        (Some(name), Some(local), Some(digest)) => {
            let hashed = vec![(name.clone(), local.size, digest.clone())];
            let aggregate = local_aggregate(&hashed);
            (hashed, aggregate)
        }
        (Some(_), None, _) => (Vec::new(), empty_aggregate()),
        _ => match scan.as_ref() {
            Some(scan) => {
                let hashed = unit::hash_scan(scan)?;
                let aggregate = local_aggregate(&hashed);
                (hashed, aggregate)
            }
            None => (Vec::new(), empty_aggregate()),
        },
    };
    let remote = remote_ref(config);
    let cache = load_cache(&ctx.root, &spec, unit, &remote, rep)?;
    // A cache recorded under another game name is a ROM rename: the new local
    // directory simply never had content, so it pulls instead of turning into a
    // "deleted local save" conflict. A same-name cache whose local file is gone
    // stays a conflict (matrix row 4: never silently restore a deletion).
    let cache = cache.filter(|cache| cache.unit.game == unit.game);

    // After a legacy import, the cache already describes the current lane and
    // matches the local files. Do not ask the same legacy question again: the
    // next sync creates the versioned lane with a normal push.
    if legacy && present {
        if let Some(cached) = &cache {
            let same_content = hash::digest_eq(&cached.aggregate_hash, &aggregate);
            let same_scope = cached.core.as_deref() == spec.scope.core();
            let same_format = match (cached.state_format.as_ref(), unit.state_format.as_ref()) {
                (Some(left), Some(right)) => left.compatible_with(right),
                (None, None) => true,
                _ => false,
            };
            if same_content && same_scope && same_format {
                legacy = false;
                cloud = None;
                cloud_env = None;
            }
        }
    }

    // A build switch on one card keeps the same local state directory. If the
    // local bytes still match a cache of another build, they are that build's
    // state: never relabel them as the current build automatically.
    let provenance = if kind == Kind::State && unit.state_format.is_some() && present && !legacy {
        let current_matches = cache
            .as_ref()
            .is_some_and(|cached| hash::digest_eq(&aggregate, &cached.aggregate_hash));
        if current_matches {
            None
        } else {
            other_state_cache_match(&ctx.root, unit, &spec, &remote, &aggregate)?
        }
    } else {
        None
    };

    let decision = if legacy {
        Decision::Conflict {
            kind: ErrorKind::StateFormat,
            detail: legacy_state_detail(),
        }
    } else if let Some(old) = &provenance {
        Decision::Conflict {
            kind: ErrorKind::StateFormat,
            detail: provenance_detail(
                old,
                unit.state_format.as_ref().expect("state format checked"),
            ),
        }
    } else {
        decide_unit(present, &aggregate, cloud.as_ref(), cache.as_ref())
    };

    let (state, file) = match (&cloud_name, spec.transfer) {
        (Some(name), _) => (
            None,
            Some(FileEnv::new(
                &ctx.root,
                unit,
                config,
                kind.clone(),
                name.clone(),
            )?),
        ),
        (None, unit::Transfer::MultiFileJournal) => {
            (Some(UnitEnv::for_spec(spec.clone(), unit, config)?), None)
        }
        (None, unit::Transfer::SingleFileRename) => (None, None),
    };
    Ok(UnitSnapshot {
        kind,
        state,
        file,
        remote,
        scan,
        hashed,
        local_file,
        sav_digest,
        present,
        aggregate,
        cloud,
        cloud_env,
        legacy,
        cache,
        decision,
    })
}

/// Execute one unit in the given direction. `forced` marks a conflict the user
/// resolved: a forced upload backs the cloud copy up first, a forced download
/// copies the local save aside first.
#[allow(clippy::too_many_arguments)]
fn execute_unit(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    snap: &UnitSnapshot,
    direction: Direction,
    forced: bool,
    full: bool,
    client: &dyn Storage,
    device_id: &str,
    rep: &mut Reporter,
) -> Result<Outcome> {
    // Single-file units (battery save, or a `--layout generic` state) share the
    // sav transfer protocol; only the cloud name and the conflict extension
    // differ.
    if let Some(env) = &snap.file {
        return match direction {
            Direction::Upload => {
                let local = snap
                    .local_file
                    .as_ref()
                    .map(|file| file.path.clone())
                    .ok_or_else(|| {
                        let detail = match &snap.kind {
                            Kind::Sav => unit::missing_sav_detail(),
                            Kind::State => "本地没有存档状态",
                            Kind::Other(_) => "本地没有该单元文件",
                        };
                        LinkError::new(ErrorKind::Fs, detail)
                    })?;
                execute_file_upload(
                    ctx,
                    unit,
                    env,
                    client,
                    &local,
                    &snap.hashed,
                    device_id,
                    snap.cloud.as_ref(),
                    forced,
                    full,
                    "sync",
                    rep,
                )
            }
            Direction::Download => {
                let cloud = snap.cloud.as_ref().ok_or_else(|| {
                    LinkError::new(
                        ErrorKind::Server,
                        "同步判定需要云端 meta.json，但云端不存在（内部错误）",
                    )
                })?;
                execute_file_download(
                    ctx,
                    unit,
                    env,
                    client,
                    cloud,
                    snap.local_file.as_ref(),
                    snap.sav_digest.as_deref(),
                    snap.local_dirty(),
                    forced,
                    full,
                    "sync",
                    rep,
                )
            }
        };
    }

    let env = snap.state.as_ref().expect("state env");
    match direction {
        Direction::Upload => {
            // A legacy cloud copy lives at a different scope; uploading the
            // local state creates the versioned lane, so the legacy meta must
            // not be used for planning or backup.
            let cloud = if snap.legacy {
                None
            } else {
                snap.cloud.as_ref()
            };
            execute_upload(
                ctx,
                config,
                unit,
                env,
                client,
                snap.scan.as_ref().expect("state scan"),
                &snap.hashed,
                device_id,
                cloud,
                forced,
                full,
                "sync",
                rep,
            )
        }
        Direction::Download => {
            let cloud = snap.cloud.as_ref().ok_or_else(|| {
                LinkError::new(
                    ErrorKind::Server,
                    "同步判定需要云端 meta.json，但云端不存在（内部错误）",
                )
            })?;
            execute_download(
                ctx,
                unit,
                env,
                client,
                cloud,
                snap.cloud_env.as_ref(),
                snap.scan.as_ref().expect("state scan"),
                snap.cache.as_ref(),
                &snap.hashed,
                snap.local_dirty(),
                forced,
                full,
                "sync",
                rep,
            )
        }
    }
}

/// Fold the per-unit results into one aggregate outcome.
fn aggregate_unit_results(units: Vec<UnitResult>) -> Outcome {
    // The backup / conflict-copy path of the single unit that made one, so
    // `LINKSLOT_CONFLICT` keeps pointing at it even after a resolved conflict.
    let unit_conflicts: Vec<PathBuf> = units
        .iter()
        .filter_map(|unit| unit.conflict.clone())
        .collect();
    let unit_outcomes: Vec<UnitOutcome> = units
        .iter()
        .map(|unit| UnitOutcome {
            kind: unit.kind.clone(),
            result: unit.result,
            direction: unit.direction,
            version: unit.version,
            error: unit.error,
            cloud: unit.cloud.clone(),
            local: unit.local.clone(),
        })
        .collect();

    let conflicts: Vec<&UnitResult> = units
        .iter()
        .filter(|unit| unit.result == ResultKind::Conflict)
        .collect();
    if !conflicts.is_empty() {
        let labels: Vec<&str> = conflicts
            .iter()
            .map(|unit| kind_label(&unit.kind))
            .collect();
        let detail = if labels.len() == 1 {
            format!("{}存在冲突，请选择覆盖方向", labels[0])
        } else {
            format!("{}均存在冲突，请选择覆盖方向", labels.join("与"))
        };
        let mut outcome = Outcome::conflict("sync", conflicts[0].error, detail, None);
        if conflicts.len() == 1 {
            if let Some(info) = &conflicts[0].info {
                outcome = outcome.with_conflict_info(info.clone());
            }
            if let Some(path) = &conflicts[0].conflict {
                outcome = outcome.with_conflict(Some(path.clone()));
            }
        }
        return outcome.with_units(unit_outcomes);
    }

    let errors: Vec<&UnitResult> = units
        .iter()
        .filter(|unit| unit.result == ResultKind::Error)
        .collect();
    if !errors.is_empty() {
        let has_success = units
            .iter()
            .any(|unit| matches!(unit.result, ResultKind::Ok | ResultKind::Noop));
        if has_success {
            let ok_labels: Vec<&str> = units
                .iter()
                .filter(|unit| matches!(unit.result, ResultKind::Ok | ResultKind::Noop))
                .map(|unit| kind_label(&unit.kind))
                .collect();
            let failed = errors[0];
            let mut partial = Outcome::partial(
                "sync",
                failed.error,
                format!(
                    "{}已同步，{}失败：{}",
                    ok_labels.join("与"),
                    kind_label(&failed.kind),
                    failed.detail
                ),
            );
            if unit_conflicts.len() == 1 {
                partial = partial.with_conflict(Some(unit_conflicts[0].clone()));
            }
            return partial.with_units(unit_outcomes);
        }
        let failed = errors[0];
        return Outcome::error(
            "sync",
            &LinkError::new(failed.error, failed.detail.clone()),
            None,
            None,
        )
        .with_units(unit_outcomes);
    }

    if units.iter().all(|unit| unit.result == ResultKind::Noop) {
        let detail = units[0].detail.clone();
        return Outcome::noop("sync", detail).with_units(unit_outcomes);
    }

    let versions: Vec<String> = units
        .iter()
        .filter_map(|unit| {
            unit.version
                .map(|version| format!("{} v{}", kind_short(&unit.kind), version))
        })
        .collect();
    let detail = if versions.is_empty() {
        "同步完成".to_string()
    } else {
        format!("已同步：{}", versions.join(" / "))
    };
    let mut outcome = Outcome::ok("sync", None, detail);
    if unit_conflicts.len() == 1 {
        outcome = outcome.with_conflict(Some(unit_conflicts[0].clone()));
    }
    let directions: Vec<Direction> = units
        .iter()
        .filter(|unit| unit.result == ResultKind::Ok)
        .filter_map(|unit| unit.direction)
        .collect();
    if let Some(first) = directions.first() {
        if directions.iter().all(|direction| direction == first) {
            outcome = outcome.with_direction(*first);
        }
    }
    let versions: Vec<u64> = units.iter().filter_map(|unit| unit.version).collect();
    if versions.len() == 1 {
        outcome = outcome.with_version(versions[0]);
    }
    outcome.with_units(unit_outcomes)
}

fn run_sync_all(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    options: SyncOptions,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let enabled: Vec<Kind> = match &options.only {
        Some(kind) => vec![kind.clone()],
        None => Kind::all().to_vec(),
    };

    let _lock = UnitLock::acquire(&ctx.root)?;

    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    let _session = crate::storage::begin_write_session(client, rep)?;
    rep.stage(Stage::Connect);

    let device_id = config::device_id(&ctx.root, config);
    let mut layout_done = false;
    let mut snapshots = Vec::new();
    let mut early: Vec<UnitResult> = Vec::new();
    for kind in &enabled {
        match prepare_unit(
            ctx,
            config,
            unit,
            kind.clone(),
            client,
            &mut layout_done,
            true,
            true,
            rep,
        ) {
            Ok(snapshot) => snapshots.push(snapshot),
            Err(err) if err.kind() == ErrorKind::CoreRequired => {
                rep.warn(err.detail());
                early.push(UnitResult::error(kind.clone(), &err));
            }
            Err(err) => return Err(err),
        }
    }

    for snapshot in &snapshots {
        if let Some(expected) = options.expect.get(&snapshot.kind) {
            let actual = snapshot.cloud.as_ref().map(|meta| meta.version);
            if actual != Some(expected) {
                let label = kind_label(&snapshot.kind);
                let detail = match actual {
                    Some(version) => {
                        format!("{label}云端版本已变化（期望 v{expected}，实际 v{version}）")
                    }
                    None => format!("{label}云端还没有存档（期望 v{expected}）"),
                };
                return Err(LinkError::new(ErrorKind::ChangedSince, detail));
            }
        }
    }

    let mut results: Vec<UnitResult> = early;
    for snapshot in &mut snapshots {
        let kind = snapshot.kind.clone();
        let decision = snapshot.decision.clone();
        match decision {
            Decision::Noop {
                detail,
                update_cache,
            } => {
                if update_cache {
                    if let Some(meta) = &snapshot.cloud {
                        cache::save(
                            &ctx.root,
                            snapshot.spec(),
                            unit,
                            &Cache::from_meta(meta, unit, snapshot.remote.clone()),
                        )?;
                    }
                }
                let (cloud, local) = unit_sides(snapshot, ResultKind::Noop, None, None, &device_id);
                let mut unit = UnitResult::noop(kind.clone(), detail.clone());
                unit.cloud = cloud;
                unit.local = local;
                results.push(unit);
            }
            Decision::Conflict {
                kind: error,
                detail,
            } => match options.resolve.get(&kind) {
                Some(direction) => {
                    rep.direction(direction);
                    match execute_unit(
                        ctx,
                        config,
                        unit,
                        snapshot,
                        direction,
                        true,
                        options.full,
                        client,
                        &device_id,
                        rep,
                    ) {
                        Ok(outcome) => {
                            let (cloud, local) = unit_sides(
                                snapshot,
                                outcome.result(),
                                Some(direction),
                                outcome.version(),
                                &device_id,
                            );
                            let mut unit =
                                UnitResult::from_outcome(kind.clone(), direction, outcome);
                            unit.cloud = cloud;
                            unit.local = local;
                            results.push(unit);
                        }
                        Err(err) => {
                            let (cloud, local) = unit_sides(
                                snapshot,
                                ResultKind::Error,
                                Some(direction),
                                None,
                                &device_id,
                            );
                            let mut unit = UnitResult::error(kind.clone(), &err);
                            unit.cloud = cloud;
                            unit.local = local;
                            results.push(unit);
                        }
                    }
                }
                None => {
                    let (cloud, local) =
                        unit_sides(snapshot, ResultKind::Conflict, None, None, &device_id);
                    let mut unit = UnitResult::conflict(
                        kind,
                        error,
                        LinkError::new(error, detail.clone()).detail(),
                        snapshot.conflict_info(&device_id),
                    );
                    unit.cloud = cloud;
                    unit.local = local;
                    results.push(unit);
                }
            },
            Decision::Push => {
                rep.direction(Direction::Upload);
                match execute_unit(
                    ctx,
                    config,
                    unit,
                    snapshot,
                    Direction::Upload,
                    false,
                    options.full,
                    client,
                    &device_id,
                    rep,
                ) {
                    Ok(outcome) => {
                        let (cloud, local) = unit_sides(
                            snapshot,
                            outcome.result(),
                            Some(Direction::Upload),
                            outcome.version(),
                            &device_id,
                        );
                        let mut unit =
                            UnitResult::from_outcome(kind.clone(), Direction::Upload, outcome);
                        unit.cloud = cloud;
                        unit.local = local;
                        results.push(unit);
                    }
                    Err(err) => {
                        let (cloud, local) = unit_sides(
                            snapshot,
                            ResultKind::Error,
                            Some(Direction::Upload),
                            None,
                            &device_id,
                        );
                        let mut unit = UnitResult::error(kind.clone(), &err);
                        unit.cloud = cloud;
                        unit.local = local;
                        results.push(unit);
                    }
                }
            }
            Decision::Pull => {
                rep.direction(Direction::Download);
                match execute_unit(
                    ctx,
                    config,
                    unit,
                    snapshot,
                    Direction::Download,
                    false,
                    options.full,
                    client,
                    &device_id,
                    rep,
                ) {
                    Ok(outcome) => {
                        let (cloud, local) = unit_sides(
                            snapshot,
                            outcome.result(),
                            Some(Direction::Download),
                            outcome.version(),
                            &device_id,
                        );
                        let mut unit =
                            UnitResult::from_outcome(kind.clone(), Direction::Download, outcome);
                        unit.cloud = cloud;
                        unit.local = local;
                        results.push(unit);
                    }
                    Err(err) => {
                        let (cloud, local) = unit_sides(
                            snapshot,
                            ResultKind::Error,
                            Some(Direction::Download),
                            None,
                            &device_id,
                        );
                        let mut unit = UnitResult::error(kind.clone(), &err);
                        unit.cloud = cloud;
                        unit.local = local;
                        results.push(unit);
                    }
                }
            }
        }
    }
    let aggregate = aggregate_unit_results(results);
    Ok(aggregate)
}

fn run_status(ctx: &Ctx, config: &Config, unit: &Unit, rep: &mut Reporter) -> Result<Outcome> {
    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    rep.stage(Stage::Connect);
    let device_id = config::device_id(&ctx.root, config);
    let mut layout_done = false;
    let mut units = Vec::new();
    let mut state_dirty = false;
    let mut state_legacy = false;
    let mut cloud_state_format = None;
    for kind in Kind::all() {
        let snap = prepare_unit(
            ctx,
            config,
            unit,
            kind.clone(),
            client,
            &mut layout_done,
            false,
            false,
            rep,
        )?;
        let (result, version) = if snap.cloud.is_none() && !snap.present {
            (ResultKind::Noop, None)
        } else {
            (ResultKind::Ok, snap.cloud.as_ref().map(|meta| meta.version))
        };
        if kind == Kind::State {
            state_dirty = snap.local_dirty();
            state_legacy = snap.legacy;
            cloud_state_format = snap
                .cloud
                .as_ref()
                .and_then(|meta| meta.state_format.clone());
        }
        let (cloud, local) = unit_sides(&snap, result, None, version, &device_id);
        units.push(UnitOutcome {
            kind: kind.clone(),
            result,
            direction: None,
            version,
            error: ErrorKind::None,
            cloud,
            local,
        });
    }

    // Keep the single-unit wording for the state side (backwards compatible).
    let state = &units[0];
    let detail = if state.result == ResultKind::Noop {
        "云端无此游戏存档".to_string()
    } else {
        let local = match &state.local {
            Some(side) if side.version.is_some() => format!("v{}", side.version.unwrap()),
            _ => "无缓存".to_string(),
        };
        let cloud = state
            .cloud
            .as_ref()
            .and_then(|side| side.version)
            .map(|version| format!("v{version}"))
            .unwrap_or_else(|| "无".to_string());
        let mut detail = format!("本地 {local} / 云端 {cloud}");
        if state_dirty {
            detail.push_str("（本地有未推送修改）");
        }
        detail
    };
    let outcome = if units.iter().any(|unit| unit.result == ResultKind::Ok) {
        Outcome::ok("status", state.version, detail)
    } else {
        Outcome::noop("status", detail)
    };
    let state_format = unit.state_format.as_ref().map(|format| format.as_json());
    let cloud_state_format_json = cloud_state_format.as_ref().map(|format| format.as_json());
    let compatible = match (&unit.state_format, &cloud_state_format) {
        (Some(local), Some(cloud)) => local.compatible_with(cloud),
        _ => false,
    };
    let data = serde_json::json!({
        "state": {
            "syncable": unit.state_format.is_some(),
            "legacy_cloud": state_legacy,
            "compatible": compatible,
            "state_format": state_format,
            "cloud_state_format": cloud_state_format_json,
        },
    });
    Ok(outcome.with_units(units).with_data(data))
}

// ---------------------------------------------------------------------------
// Battery save (.sav) transfer
// ---------------------------------------------------------------------------
//
// The battery unit is a single file in the shared `Saves/<platform>/`
// directory, so it must never use the directory-replacement protocol above:
// no journal, no unit-directory backup, no whole-directory moves. Downloads go
// to a private `<data-dir>/Config/work/sav-<sha>/` file and are installed with
// one rename; the only other local write is an explicit conflict copy.

/// Paths of one battery unit.
/// A sync unit stored locally as exactly one file: the battery save, or a
/// single-file save state under `--layout generic`.
struct FileEnv {
    kind: Kind,
    spec: UnitSpec,
    /// Local file a pull may replace (`<game>.sav` / `<game>.state`).
    target: PathBuf,
    /// Cloud data-file name (`battery.sav`, `<game>.sav`, `resume.state`).
    cloud_name: String,
    segments: Vec<String>,
    remote: RemoteRef,
}

impl FileEnv {
    fn new(
        root: &Path,
        unit: &Unit,
        config: &Config,
        kind: Kind,
        cloud_name: String,
    ) -> Result<FileEnv> {
        let spec = UnitSpec::for_kind(kind.clone(), unit, root);
        let target = spec
            .local
            .as_file()
            .expect("a file unit always targets a file")
            .to_path_buf();
        Ok(FileEnv {
            kind,
            segments: unit_segments(&spec, unit)?,
            spec,
            target,
            cloud_name,
            remote: remote_ref(config),
        })
    }

    /// Conflict-copy extension of this unit kind.
    fn ext(&self) -> &str {
        match &self.kind {
            Kind::State => "state",
            Kind::Sav => "sav",
            Kind::Other(name) => name.as_str(),
        }
    }

    fn unit_path(&self) -> Vec<&str> {
        self.segments.iter().map(String::as_str).collect()
    }
}

/// Optional cloud/local details for the battery conflict keys.
fn build_sav_conflict_info(
    cloud: Option<&Meta>,
    cache: Option<&Cache>,
    local: Option<&Path>,
    device_id: &str,
) -> ConflictInfo {
    ConflictInfo {
        cloud_version: cloud.map(|meta| meta.version),
        cloud_device: cloud.map(|meta| meta.device_id.clone()),
        cloud_updated: cloud.map(|meta| meta.updated_at.clone()),
        local_version: cache.map(|cache| cache.version),
        local_device: Some(device_id.to_string()),
        local_updated: util::newest_mtime_iso(local),
    }
}

/// Upload the local battery save (`battery.sav` on the cloud).
///
/// Only the battery unit is touched: the save-state unit, its cache and its
/// cloud directory are left exactly as they are. A card without either
/// `.sav` or `.srm` is a `noop` ("本地没有电池存档"), never an empty upload.
pub fn push_sav(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    options: PushOptions,
    rep: &mut Reporter,
) -> Outcome {
    match run_push_file(ctx, config, unit, Kind::Sav, options, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("push", &err, None, None),
    }
}

fn run_push_file(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    kind: Kind,
    options: PushOptions,
    rep: &mut Reporter,
) -> Result<Outcome> {
    if kind == Kind::State && unit.state_format.is_none() {
        return Err(LinkError::new(
            ErrorKind::CoreRequired,
            "推送即时存档需要核心构建或调用方标识：请传 --core-build（共享）或 --caller（私有）；只同步电池存档可用 --only sav",
        ));
    }
    let _lock = UnitLock::acquire(&ctx.root)?;

    // Locate the single local file before any network round: no local file
    // means nothing to push.
    let spec = UnitSpec::for_kind(kind.clone(), unit, &ctx.root);
    let local = match &kind {
        Kind::Sav => unit::scan_sav(&ctx.root, unit)?.map(|scan| (scan.path, scan.size)),
        Kind::State => unit::scan_state_file(&ctx.root, unit)?.map(|scan| (scan.path, scan.size)),
        Kind::Other(_) => {
            let path = spec
                .local
                .as_file()
                .ok_or_else(|| LinkError::config("附加单元必须是单文件单元"))?;
            unit::scan_file_path(path)?.map(|scan| (scan.path, scan.size))
        }
    };
    let Some((local_path, local_size)) = local else {
        let detail = match &kind {
            Kind::Sav => unit::missing_sav_detail(),
            Kind::State => "本地没有存档状态",
            Kind::Other(_) => "本地没有该单元文件",
        };
        rep.info(match &kind {
            Kind::Sav => "本地没有 .sav/.srm，跳过电池存档推送",
            Kind::State => "本地没有 .state，跳过即时存档推送",
            Kind::Other(_) => "本地没有该单元文件，跳过推送",
        });
        return Ok(Outcome::noop("push", detail));
    };
    let digest = hash::sha256_file(&local_path)?;
    let device_id = config::device_id(&ctx.root, config);

    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    let _session = crate::storage::begin_write_session(client, rep)?;
    rep.stage(Stage::Connect);
    let segments = match &kind {
        Kind::Sav => sav_unit_path(unit)?,
        Kind::State | Kind::Other(_) => unit_segments(&spec, unit)?,
    };
    let unit_path = as_refs(&segments);
    let core = match &kind {
        Kind::State | Kind::Other(_) => spec.scope.core().map(str::to_string),
        Kind::Sav => None,
    };
    let cloud_meta = fetch_cloud_meta(client, rep, unit, &unit_path, &kind, core.as_deref())?;
    // The cloud marker decides the battery data-file name: layout 1 keeps
    // `battery.sav`, layout 2+ uses `<game>.sav`. A single-file state is
    // always `resume.state`; an extra unit keeps its local file name.
    let cloud_name = match &kind {
        Kind::Sav => resolve_sav_name(client, rep, unit)?,
        Kind::State => unit::RESUME.to_string(),
        Kind::Other(_) => local_path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .ok_or_else(|| LinkError::config("附加单元的文件名无效"))?,
    };
    let env = FileEnv::new(&ctx.root, unit, config, kind.clone(), cloud_name.clone())?;
    let hashed = vec![(cloud_name.clone(), local_size, digest.clone())];
    let aggregate_local = local_aggregate(&hashed);
    if cloud_meta.is_some() {
        require_layout(client, rep)?;
    }
    let cache = load_cache(&ctx.root, &env.spec, unit, &env.remote, rep)?;

    if kind == Kind::State && !options.force {
        let current_matches = cache
            .as_ref()
            .is_some_and(|cached| hash::digest_eq(&aggregate_local, &cached.aggregate_hash));
        if !current_matches {
            if let Some(old) =
                other_state_cache_match(&ctx.root, unit, &env.spec, &env.remote, &aggregate_local)?
            {
                let detail = provenance_detail(
                    &old,
                    unit.state_format.as_ref().expect("state format checked"),
                );
                let info = build_sav_conflict_info(
                    cloud_meta.as_ref(),
                    cache.as_ref(),
                    Some(&local_path),
                    &device_id,
                );
                return Ok(
                    Outcome::conflict("push", ErrorKind::StateFormat, detail, None)
                        .with_conflict_info(info),
                );
            }
        }
    }

    let decision = decide_push(
        cloud_meta.as_ref(),
        cache.as_ref(),
        &aggregate_local,
        options.force,
    );
    let conflict_info = |cloud: Option<&Meta>, cache: Option<&Cache>| {
        build_sav_conflict_info(cloud, cache, Some(&local_path), &device_id)
    };
    if options.full && matches!(&decision, PushDecision::Noop { .. }) {
        rep.info("全量模式（--full）：忽略“已是最新”，重传单文件单元");
        return execute_file_upload(
            ctx,
            unit,
            &env,
            client,
            &local_path,
            &hashed,
            &device_id,
            cloud_meta.as_ref(),
            options.force,
            true,
            "push",
            rep,
        );
    }
    match decision {
        PushDecision::Noop {
            detail,
            update_cache,
        } => {
            if update_cache {
                if let Some(meta) = &cloud_meta {
                    cache::save(
                        &ctx.root,
                        &env.spec,
                        unit,
                        &Cache::from_meta(meta, unit, env.remote.clone()),
                    )?;
                }
            }
            rep.info("内容一致，无需传输");
            Ok(Outcome::noop("push", detail))
        }
        PushDecision::Conflict { kind, detail } => {
            let info = conflict_info(cloud_meta.as_ref(), cache.as_ref());
            let detail = LinkError::new(kind, detail).detail();
            Ok(Outcome::conflict("push", kind, detail, None).with_conflict_info(info))
        }
        PushDecision::Upload => execute_file_upload(
            ctx,
            unit,
            &env,
            client,
            &local_path,
            &hashed,
            &device_id,
            cloud_meta.as_ref(),
            options.force,
            options.full,
            "push",
            rep,
        ),
    }
}

/// Cloud aggregate of a single battery file. The data-file name is part of the
/// aggregate, so a layout migration (`battery.sav` -> `<game>.sav`) is a real
/// cloud change that the normal matrix re-syncs once.
fn sav_aggregate(name: &str, digest: &str) -> String {
    hash::aggregate_hash([(name, digest)])
}

/// Download the cloud battery save and install it atomically.
///
/// Only the battery unit is touched: no state file, no state cache, no state
/// cloud directory. The download is verified before anything local changes,
/// the previous local save is copied to `<game>.conflict.<stamp>.sav` when it
/// holds unsynced changes (or on `--force`), and the install is one rename.
pub fn pull_sav(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    options: PullOptions,
    rep: &mut Reporter,
) -> Outcome {
    match run_pull_file(ctx, config, unit, Kind::Sav, options, rep) {
        Ok(outcome) => outcome,
        Err(err) => Outcome::error("pull", &err, None, None),
    }
}

fn run_pull_file(
    ctx: &Ctx,
    config: &Config,
    unit: &Unit,
    kind: Kind,
    options: PullOptions,
    rep: &mut Reporter,
) -> Result<Outcome> {
    if kind == Kind::State && unit.state_format.is_none() {
        return Err(LinkError::new(
            ErrorKind::CoreRequired,
            "拉取即时存档需要核心构建或调用方标识：请传 --core-build（共享）或 --caller（私有）；只同步电池存档可用 --only sav",
        ));
    }
    let _lock = UnitLock::acquire(&ctx.root)?;

    let storage = crate::storage::open(config, rep)?;
    let client = storage.as_ref();
    let _session = crate::storage::begin_write_session(client, rep)?;
    rep.stage(Stage::Connect);
    let spec = UnitSpec::for_kind(kind.clone(), unit, &ctx.root);
    let segments = match &kind {
        Kind::Sav => sav_unit_path(unit)?,
        Kind::State | Kind::Other(_) => unit_segments(&spec, unit)?,
    };
    let unit_path = as_refs(&segments);
    let core = match &kind {
        Kind::State | Kind::Other(_) => spec.scope.core().map(str::to_string),
        Kind::Sav => None,
    };
    let Some(cloud_meta) = fetch_cloud_meta(client, rep, unit, &unit_path, &kind, core.as_deref())?
    else {
        rep.info("云端没有该单元的 meta.json");
        return Ok(Outcome::noop("pull", "云端无此游戏存档"));
    };
    require_layout(client, rep)?;
    // The committed meta names the data file.
    let cloud_name = cloud_meta
        .files
        .keys()
        .next()
        .cloned()
        .expect("a validated single-file meta lists one file");
    let env = FileEnv::new(&ctx.root, unit, config, kind.clone(), cloud_name.clone())?;
    let cache = load_cache(&ctx.root, &env.spec, unit, &env.remote, rep)?;

    let local = match &kind {
        Kind::Sav => unit::scan_sav(&ctx.root, unit)?.map(|scan| unit::FileScan {
            path: scan.path,
            size: scan.size,
        }),
        Kind::State => unit::scan_state_file(&ctx.root, unit)?,
        Kind::Other(_) => {
            let path = env
                .spec
                .local
                .as_file()
                .ok_or_else(|| LinkError::config("附加单元必须是单文件单元"))?;
            unit::scan_file_path(path)?
        }
    };
    let local_digest = match &local {
        Some(file) => Some(hash::sha256_file(&file.path)?),
        None => None,
    };
    let cloud_updated = match &cache {
        Some(cache) => !hash::digest_eq(cloud_meta.aggregate(), &cache.aggregate_hash),
        None => true,
    };
    let local_dirty = match (&cache, &local_digest) {
        (Some(cache), Some(digest)) => {
            !hash::digest_eq(&sav_aggregate(&cloud_name, digest), &cache.aggregate_hash)
        }
        (Some(_), None) => true,
        (None, Some(_)) => true,
        (None, None) => false,
    };

    if !options.force && !options.full {
        if let Some(_cache) = &cache {
            if !cloud_updated {
                if local_dirty {
                    rep.info("云端无更新，本地有未推送修改，不做覆盖");
                    return Ok(Outcome::noop("pull", "本地有未推送修改，请用 push 上传"));
                }
                rep.info("云端与本地一致");
                return Ok(Outcome::noop("pull", "已是最新"));
            }
        }
    }

    execute_file_download(
        ctx,
        unit,
        &env,
        client,
        &cloud_meta,
        local.as_ref(),
        local_digest.as_deref(),
        local_dirty,
        options.force,
        options.full,
        "pull",
        rep,
    )
}

#[allow(clippy::too_many_arguments)]
fn execute_file_download(
    ctx: &Ctx,
    unit: &Unit,
    env: &FileEnv,
    client: &dyn Storage,
    cloud_meta: &Meta,
    local: Option<&unit::FileScan>,
    local_digest: Option<&str>,
    local_dirty: bool,
    conflict_copy_always: bool,
    full: bool,
    action: &'static str,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let unit_path = env.unit_path();
    let (cloud_name, file) = cloud_meta
        .files
        .iter()
        .next()
        .expect("a validated sav meta lists exactly one file");
    let up_to_date = match (local, local_digest) {
        (Some(scan), Some(digest)) => {
            scan.size == file.size && hash::digest_eq(digest, &file.sha256)
        }
        _ => false,
    };

    if up_to_date && !full && !conflict_copy_always {
        cache::save(
            &ctx.root,
            &env.spec,
            unit,
            &Cache::from_meta(cloud_meta, unit, env.remote.clone()),
        )?;
        rep.info(format!("已是最新（v{}）", cloud_meta.version));
        return Ok(Outcome::noop(action, "已是最新"));
    }

    // Fail before downloading: a read-only card or a full disk must not leave
    // a half-installed save behind.
    let parent = env
        .target
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| ctx.root.clone());
    store::probe_writable(&parent)?;

    let digest = unit.require_rom_sha256()?;
    let work = store::prepare_sav_work(&ctx.root, digest)?;

    rep.stage(Stage::Download);
    let rel = with_name(&unit_path, cloud_name);
    let bytes = client.get(rep, &rel)?.ok_or_else(|| {
        LinkError::new(
            ErrorKind::Server,
            format!(
                "云端 meta.json 列出的 {cloud_name} 不存在（{} 字节）",
                file.size
            ),
        )
    })?;

    rep.stage(Stage::Verify);
    hash::verify_bytes(&bytes, file.size, &file.sha256).map_err(|err| {
        LinkError::new(
            ErrorKind::Verify,
            format!("{cloud_name}: {}", err.message()),
        )
    })?;
    let incoming = work.join(store::SAV_INCOMING);
    store::write_file_sync(&incoming, &bytes)?;
    rep.info(format!("已校验电池存档（{} 字节）", bytes.len()));

    // Preserve the local side before replacing it: always for a forced
    // overwrite, and otherwise only when unsynced local changes would be lost.
    let mut conflict_path: Option<PathBuf> = None;
    if let Some(scan) = local {
        if conflict_copy_always || (local_dirty && !up_to_date) {
            let backup = if scan.path == env.target {
                store::backup_local_file(&env.target, &unit.game, env.ext())?
            } else {
                // A read-only fallback file (`.srm`): the backup is still the
                // conflict copy of the unit's target extension.
                let path = store::conflict_path(&env.target, &unit.game, env.ext());
                store::copy_file_sync(&scan.path, &path)?;
                path
            };
            rep.warn(format!("本地旧电池存档已备份到 {}", backup.display()));
            conflict_path = Some(backup);
        }
    }

    rep.stage(Stage::Commit);
    store::install_sav(&incoming, &env.target)?;
    rep.info("已落位电池存档");

    cache::save(
        &ctx.root,
        &env.spec,
        unit,
        &Cache::from_meta(cloud_meta, unit, env.remote.clone()),
    )?;
    Ok(Outcome::ok(action, Some(cloud_meta.version), "拉取成功").with_conflict(conflict_path))
}

/// PUT a committed cloud file through a temporary name + MOVE, cleaning the
/// temporary file up when the MOVE fails (a failed commit must not leave
/// `*.linksave-tmp.*` behind).
fn put_verified_atomic(
    client: &dyn Storage,
    rep: &mut Reporter,
    unit_path: &[&str],
    token: &str,
    name: &str,
    bytes: &[u8],
) -> Result<()> {
    let tmp_name = format!("{name}.linksave-tmp.{token}");
    let tmp_rel = with_name(unit_path, tmp_name.as_str());
    let file_rel = with_name(unit_path, name);
    client.put(rep, &tmp_rel, bytes)?;
    match client.move_to(rep, &tmp_rel, &file_rel) {
        Ok(MoveOutcome::Moved) => Ok(()),
        Ok(MoveOutcome::Unsupported) => {
            rep.warn("WebDAV 不支持 MOVE，回退为直接 PUT（无原子覆盖）");
            let _ = client.delete(rep, &tmp_rel);
            client.put(rep, &file_rel, bytes)
        }
        Ok(MoveOutcome::Conflict) => {
            rep.warn("服务器拒绝 MOVE 覆盖（HTTP 409），回退为直接 PUT（无原子覆盖）");
            let _ = client.delete(rep, &tmp_rel);
            client.put(rep, &file_rel, bytes)
        }
        Err(err) => {
            // Best-effort cleanup: the old data file is still in place.
            let _ = client.delete(rep, &tmp_rel);
            Err(err)
        }
    }
}

/// Upload `battery.sav` and commit `meta.json` last.
///
/// `backup_cloud` (`--force`) first copies the old cloud meta and its data file
/// into `<unit>/.conflict.<stamp>/`. A failure before the meta commit leaves the
/// old meta pointing at the old, still-present file.
#[allow(clippy::too_many_arguments)]
fn execute_file_upload(
    ctx: &Ctx,
    unit: &Unit,
    env: &FileEnv,
    client: &dyn Storage,
    local: &Path,
    hashed: &[(String, u64, String)],
    device_id: &str,
    previous: Option<&Meta>,
    backup_cloud: bool,
    full: bool,
    action: &'static str,
    rep: &mut Reporter,
) -> Result<Outcome> {
    let unit_path = env.unit_path();
    let (_, size, digest) = hashed
        .first()
        .expect("a single-file unit always has exactly one file");
    let cloud_name = env.cloud_name.clone();
    let unchanged = previous
        .and_then(|meta| meta.files.get(&cloud_name))
        .is_some_and(|file| file.size == *size && hash::digest_eq(&file.sha256, digest));
    if unchanged && !full && !backup_cloud {
        if let Some(meta) = previous {
            cache::save(
                &ctx.root,
                &env.spec,
                unit,
                &Cache::from_meta(meta, unit, env.remote.clone()),
            )?;
        }
        rep.info("内容一致，无需传输");
        return Ok(Outcome::noop(action, "内容一致，无需传输"));
    }

    let new_version = previous.map(|meta| meta.version + 1).unwrap_or(1);
    let battery = (cloud_name.clone(), *size, digest.clone());
    let new_meta = Meta::build_single(
        env.kind.clone(),
        unit,
        new_version,
        device_id,
        &battery,
        previous,
    );

    rep.stage(Stage::Upload);
    if full {
        rep.info("全量模式（--full）：重传电池存档");
    }

    let mut conflict_path: Option<PathBuf> = None;
    if backup_cloud {
        if let Some(old_meta) = previous {
            let url = backup_cloud_unit(client, rep, &unit_path, old_meta)?;
            conflict_path = Some(PathBuf::from(url));
        }
    } else if !unchanged {
        if let Some(old_meta) = previous {
            backup_cloud_history(client, rep, &unit_path, old_meta)?;
        }
    }

    ensure_layout(client, rep)?;
    client.ensure_dir(rep, &unit_path)?;

    // Read once more right before the upload: the file may have changed after
    // the scan (the size/hash in meta must describe the uploaded bytes).
    let bytes = std::fs::read(local)
        .map_err(|err| fs_error(format!("无法读取 {}", local.display()), err))?;
    hash::verify_bytes(&bytes, *size, digest).map_err(|err| {
        LinkError::new(
            ErrorKind::Fs,
            format!("{} 在扫描后发生了变化：{}", local.display(), err.message()),
        )
    })?;
    let upload_token = util::unique_suffix();
    put_verified_atomic(client, rep, &unit_path, &upload_token, &cloud_name, &bytes)?;
    rep.info(format!("已上传 {cloud_name}"));

    // Commit point: meta.json last, so a failure leaves the old meta pointing
    // at the old file.
    rep.stage(Stage::Commit);
    put_verified_atomic(
        client,
        rep,
        &unit_path,
        &upload_token,
        meta::META_NAME,
        &new_meta.to_bytes()?,
    )?;

    // A renamed data file (ROM rename or layout migration) is dead weight:
    // remove every other battery file now that the meta points at this one.
    // Best effort — a server without PROPFIND keeps the stale file and the
    // next push simply uploads again.
    if let Ok(Some(entries)) = client.list(rep, &unit_path) {
        for entry in entries {
            if entry.is_dir || entry.name == cloud_name || entry.name == meta::META_NAME {
                continue;
            }
            if entry.name.ends_with(".sav") {
                let _ = client.delete(rep, &with_name(&unit_path, &entry.name));
            }
        }
    }

    let new_cache = Cache::from_meta(&new_meta, unit, env.remote.clone());
    cache::save(&ctx.root, &env.spec, unit, &new_cache)?;
    Ok(Outcome::ok(action, Some(new_version), "推送成功").with_conflict(conflict_path))
}

/// Directories on the card that LinkSave maintains, exposed for diagnostics.
pub fn managed_dirs(root: &Path) -> Vec<PathBuf> {
    vec![crate::paths::config_dir(root)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RemoteRef;

    fn unit() -> Unit {
        Unit::new("GBA", "mgba", "合金弹头").unwrap()
    }

    fn virtual_remote() -> RemoteRef {
        RemoteRef {
            url: "http://127.0.0.1:9/dav".to_string(),
            remote_root: "/linkSlot".to_string(),
            kind: "webdav".to_string(),
            target_id: String::new(),
        }
    }

    fn digest(content: &[u8]) -> String {
        hash::sha256_hex(content)
    }

    fn aggregate(content: &[u8]) -> String {
        hash::aggregate_hash([("resume.state", digest(content).as_str())])
    }

    fn meta(version: u64, content: &[u8]) -> Meta {
        let hashed = vec![(
            "resume.state".to_string(),
            content.len() as u64,
            digest(content),
        )];
        Meta::build(&unit(), version, "other-dev", &hashed, 0, None)
    }

    fn cache(meta: &Meta) -> Cache {
        Cache::from_meta(meta, &unit(), virtual_remote())
    }

    /// Local `(name, size, sha256)` triples in scan order (name bytes).
    fn hashed_files(files: &[(&str, &[u8])]) -> Vec<(String, u64, String)> {
        let mut hashed: Vec<(String, u64, String)> = files
            .iter()
            .map(|(name, bytes)| ((*name).to_string(), bytes.len() as u64, digest(bytes)))
            .collect();
        hashed.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        hashed
    }

    fn meta_files(files: &[(&str, &[u8])]) -> Meta {
        let hashed = hashed_files(files);
        let ring = files
            .iter()
            .filter(|(name, _)| unit::state_stamp(name).is_some())
            .count();
        Meta::build(&unit(), 1, "dev", &hashed, ring, None)
    }

    #[test]
    fn upload_plan_skips_unchanged_files() {
        let cloud = meta_files(&[
            ("resume.state", b"cloud-resume"),
            ("2026-10-20_10-00-00.state", b"state"),
            ("2026-10-20_10-00-00.png", b"png"),
        ]);
        let local = hashed_files(&[
            ("resume.state", b"local-resume"),
            ("2026-10-20_10-00-00.state", b"state"),
            ("2026-10-20_10-00-00.png", b"png"),
        ]);
        let plan = plan_upload(&local, Some(&cloud), false);
        assert_eq!(plan.changed, ["resume.state"]);
        assert!(plan.remote_only.is_empty());
        assert_eq!(plan.skipped, 2);
        assert!(!plan.is_empty());
    }

    #[test]
    fn upload_plan_lists_remote_only_files_for_deletion() {
        let cloud = meta_files(&[
            ("resume.state", b"r"),
            ("2026-10-20_10-00-00.state", b"s"),
            ("2026-10-20_10-00-00.png", b"p"),
        ]);
        let local = hashed_files(&[("resume.state", b"r")]);
        let plan = plan_upload(&local, Some(&cloud), false);
        assert!(plan.changed.is_empty());
        assert_eq!(
            plan.remote_only,
            ["2026-10-20_10-00-00.png", "2026-10-20_10-00-00.state"]
        );
        assert_eq!(plan.skipped, 1);
    }

    #[test]
    fn upload_plan_full_sends_every_file() {
        let cloud = meta_files(&[("resume.state", b"r")]);
        let local = hashed_files(&[("resume.state", b"r"), ("2026-10-20_10-00-00.state", b"s")]);
        let plan = plan_upload(&local, Some(&cloud), true);
        assert_eq!(plan.changed, ["2026-10-20_10-00-00.state", "resume.state"]);
        assert_eq!(plan.skipped, 0);
    }

    #[test]
    fn upload_plan_first_push_sends_everything() {
        let local = hashed_files(&[("resume.state", b"r"), ("2026-10-20_10-00-00.state", b"s")]);
        let plan = plan_upload(&local, None, false);
        assert_eq!(plan.changed, ["2026-10-20_10-00-00.state", "resume.state"]);
        assert!(plan.remote_only.is_empty());
        assert_eq!(plan.skipped, 0);
    }

    #[test]
    fn download_plan_only_fetches_changed_files() {
        let cloud = meta_files(&[
            ("resume.state", b"cloud-resume"),
            ("2026-10-20_10-00-00.state", b"state"),
            ("2026-10-20_10-00-00.png", b"png"),
        ]);
        let local = hashed_files(&[
            ("resume.state", b"local-resume"),
            ("2026-10-20_10-00-00.state", b"state"),
        ]);
        let plan = plan_download(&local, &cloud, false);
        assert_eq!(plan.changed, ["2026-10-20_10-00-00.png", "resume.state"]);
        assert_eq!(plan.skipped, 1);
    }

    #[test]
    fn download_plan_full_fetches_every_file() {
        let cloud = meta_files(&[("resume.state", b"r"), ("2026-10-20_10-00-00.state", b"s")]);
        let local = hashed_files(&[("resume.state", b"r")]);
        let plan = plan_download(&local, &cloud, true);
        assert_eq!(plan.changed, ["2026-10-20_10-00-00.state", "resume.state"]);
        assert_eq!(plan.skipped, 0);
    }

    #[test]
    fn download_plan_empty_when_local_already_matches() {
        let cloud = meta_files(&[("resume.state", b"same")]);
        let local = hashed_files(&[("resume.state", b"same")]);
        let plan = plan_download(&local, &cloud, false);
        assert!(plan.changed.is_empty());
        assert_eq!(plan.skipped, 1);
    }

    #[test]
    fn plan_compares_size_as_well_as_digest() {
        let cloud = meta_files(&[("resume.state", b"same")]);
        // Same digest, different size: an inconsistent/partial meta must not
        // make the file look synchronized.
        let local = vec![("resume.state".to_string(), 99u64, digest(b"same"))];
        let upload = plan_upload(&local, Some(&cloud), false);
        assert_eq!(upload.changed, ["resume.state"]);
        assert_eq!(upload.skipped, 0);
        let download = plan_download(&local, &cloud, false);
        assert_eq!(download.changed, ["resume.state"]);
        assert_eq!(download.skipped, 0);
    }

    #[test]
    fn aggregate_prefers_local_hashes() {
        let hashed = vec![
            ("b.state".to_string(), 1, hash::sha256_hex(b"b")),
            ("a.state".to_string(), 1, hash::sha256_hex(b"a")),
        ];
        let aggregate = local_aggregate(&hashed);
        assert!(aggregate.starts_with("sha256:"));
        let digest_a = hash::sha256_hex(b"a");
        let digest_b = hash::sha256_hex(b"b");
        assert!(hash::digest_eq(
            &aggregate,
            &hash::aggregate_hash([
                ("a.state", digest_a.as_str()),
                ("b.state", digest_b.as_str())
            ])
        ));
    }

    #[test]
    fn path_building_helpers() {
        let root = Path::new("/mnt/sdcard");
        // A hashless unit is local-only: no cloud segments at all.
        let plain = Unit::new("GBA", "mgba", "合金弹头").unwrap();
        assert!(UnitSpec::state(&plain, root)
            .remote_segments(&plain)
            .is_err());

        // Hash units put the ROM SHA-256 at the game level; the game name only
        // stays in the local directory.
        let hash = "a".repeat(64);
        let hashed = plain.clone().with_rom_sha256(&hash).unwrap();
        let state = UnitSpec::state(&hashed, root);
        let segments = unit_segments(&state, &hashed).unwrap();
        assert_eq!(segments, ["GBA", hash.as_str(), "state", "mgba"]);
        let refs = as_refs(&segments);
        assert_eq!(
            with_name(&refs, "meta.json"),
            ["GBA", hash.as_str(), "state", "mgba", "meta.json"]
        );
        assert_eq!(
            hashed.local_dir(root),
            PathBuf::from("/mnt/sdcard/States/GBA/mgba/合金弹头")
        );
        // The cloud path never carries the game name.
        let remote = segments.join("/");
        assert!(!remote.contains("合金弹头"));
        assert_eq!(hashed.id().unwrap(), format!("GBA/mgba/{hash}"));

        // The battery unit has no core segment.
        let sav = UnitSpec::sav(&hashed, root);
        let segments = unit_segments(&sav, &hashed).unwrap();
        assert_eq!(segments, ["GBA", hash.as_str(), "sav"]);
        let refs = as_refs(&segments);
        assert_eq!(
            with_name(&refs, "battery.sav"),
            ["GBA", hash.as_str(), "sav", "battery.sav"]
        );
        // Game-level (playtime) path stays `<platform>/<sha>`.
        assert_eq!(hashed.remote_segments(), ["GBA", hash.as_str()]);
    }

    #[test]
    fn managed_dirs_are_under_config() {
        let dirs = managed_dirs(Path::new("/mnt/sdcard"));
        assert_eq!(dirs.len(), 1);
        assert!(dirs[0].ends_with("linksave/Config"));
    }

    #[test]
    fn push_matrix_matches_project_book() {
        // No cloud meta -> always upload.
        assert!(matches!(
            decide_push(None, None, &aggregate(b"local"), false),
            PushDecision::Upload
        ));

        let cloud = meta(2, b"cloud");
        // Cloud exists, no cache -> conflict unless forced.
        assert!(matches!(
            decide_push(Some(&cloud), None, &aggregate(b"local"), false),
            PushDecision::Conflict {
                kind: ErrorKind::NoCache,
                ..
            }
        ));
        assert!(matches!(
            decide_push(Some(&cloud), None, &aggregate(b"local"), true),
            PushDecision::Upload
        ));

        // Cloud unchanged: identical content noop, local change uploads.
        let cached = cache(&cloud);
        assert!(matches!(
            decide_push(Some(&cloud), Some(&cached), cloud.aggregate(), false),
            PushDecision::Noop {
                update_cache: true,
                ..
            }
        ));
        assert!(matches!(
            decide_push(Some(&cloud), Some(&cached), &aggregate(b"local"), false),
            PushDecision::Upload
        ));

        // Cloud newer: content identical noop, local changes conflict.
        let newer = meta(3, b"cloud-newer");
        assert!(matches!(
            decide_push(Some(&newer), Some(&cached), newer.aggregate(), false),
            PushDecision::Noop {
                update_cache: true,
                ..
            }
        ));
        assert!(matches!(
            decide_push(Some(&newer), Some(&cached), &aggregate(b"local"), false),
            PushDecision::Conflict {
                kind: ErrorKind::RemoteNewer,
                ..
            }
        ));
        assert!(matches!(
            decide_push(Some(&newer), Some(&cached), &aggregate(b"local"), true),
            PushDecision::Upload
        ));

        // Forked (same version, different content) and rollback.
        let forked = meta(2, b"forked");
        assert!(matches!(
            decide_push(Some(&forked), Some(&cached), &aggregate(b"local"), false),
            PushDecision::Conflict {
                kind: ErrorKind::Forked,
                ..
            }
        ));
        let older = meta(1, b"older");
        assert!(matches!(
            decide_push(Some(&older), Some(&cached), &aggregate(b"local"), false),
            PushDecision::Conflict {
                kind: ErrorKind::RemoteRollback,
                ..
            }
        ));
        assert!(matches!(
            decide_push(Some(&older), Some(&cached), &aggregate(b"local"), true),
            PushDecision::Upload
        ));
    }

    // ---- v0.0.10 dual-unit decision matrix ------------------------------

    fn matrix_unit() -> Unit {
        unit().with_rom_sha256(&"a".repeat(64)).unwrap()
    }

    fn cloud_for(kind: &Kind, version: u64, content: &[u8]) -> Meta {
        match kind {
            Kind::State => {
                let hashed = vec![(
                    "resume.state".to_string(),
                    content.len() as u64,
                    digest(content),
                )];
                Meta::build(&matrix_unit(), version, "other-dev", &hashed, 0, None)
            }
            Kind::Sav => {
                let battery = (
                    "battery.sav".to_string(),
                    content.len() as u64,
                    digest(content),
                );
                Meta::build_sav(&matrix_unit(), version, "other-dev", &battery, None)
            }
            Kind::Other(_) => unreachable!("matrix tests only cover state/sav"),
        }
    }

    fn cache_for(meta: &Meta) -> Cache {
        Cache::from_meta(meta, &matrix_unit(), virtual_remote())
    }

    fn aggregate_for(kind: &Kind, content: &[u8]) -> String {
        let name = match kind {
            Kind::State => "resume.state",
            Kind::Sav => "battery.sav",
            Kind::Other(_) => unreachable!("matrix tests only cover state/sav"),
        };
        hash::aggregate_hash([(name, digest(content).as_str())])
    }

    /// Row 1: nothing anywhere is a noop, with or without a cache.
    #[test]
    fn matrix_no_local_no_cloud_is_noop() {
        for kind in Kind::all() {
            let empty = aggregate_for(&kind, b"");
            assert_eq!(
                decide_unit(false, &empty, None, None),
                Decision::Noop {
                    detail: "云端无此游戏存档".to_string(),
                    update_cache: false,
                },
                "{kind}"
            );
            let stale = cache_for(&cloud_for(&kind, 3, b"stale"));
            assert!(matches!(
                decide_unit(false, &empty, None, Some(&stale)),
                Decision::Noop { .. }
            ));
        }
    }

    /// Row 2: local content and no cloud copy is a first push.
    #[test]
    fn matrix_local_without_cloud_is_push() {
        for kind in Kind::all() {
            let local = aggregate_for(&kind, b"local");
            assert_eq!(
                decide_unit(true, &local, None, None),
                Decision::Push,
                "{kind}"
            );
        }
    }

    /// Row 3: cloud copy, no local content, no cache -> pull (new device).
    #[test]
    fn matrix_cloud_without_local_or_cache_is_pull() {
        for kind in Kind::all() {
            let cloud = cloud_for(&kind, 2, b"cloud");
            let empty = aggregate_for(&kind, b"");
            assert_eq!(
                decide_unit(false, &empty, Some(&cloud), None),
                Decision::Pull,
                "{kind}"
            );
        }
    }

    /// Row 4: cloud copy, no local file, but a cache exists -> conflict. A
    /// deleted local save must never be restored silently.
    #[test]
    fn matrix_cloud_with_cache_but_no_local_is_conflict() {
        for kind in Kind::all() {
            let cloud = cloud_for(&kind, 2, b"cloud");
            let cached = cache_for(&cloud);
            let empty = aggregate_for(&kind, b"");
            assert!(
                matches!(
                    decide_unit(false, &empty, Some(&cloud), Some(&cached)),
                    Decision::Conflict {
                        kind: ErrorKind::NoCache,
                        ..
                    }
                ),
                "{kind}"
            );
        }
    }

    /// Row 5: both sides have content but no cache -> conflict, no guess.
    #[test]
    fn matrix_both_sides_without_cache_is_conflict() {
        for kind in Kind::all() {
            let cloud = cloud_for(&kind, 2, b"cloud");
            let local = aggregate_for(&kind, b"local");
            assert!(
                matches!(
                    decide_unit(true, &local, Some(&cloud), None),
                    Decision::Conflict {
                        kind: ErrorKind::NoCache,
                        ..
                    }
                ),
                "{kind}"
            );
        }
    }

    /// Row 6: content equal to the cloud (and therefore to the cache).
    #[test]
    fn matrix_identical_content_is_noop() {
        for kind in Kind::all() {
            let cloud = cloud_for(&kind, 2, b"same");
            let cached = cache_for(&cloud);
            let local = aggregate_for(&kind, b"same");
            assert_eq!(
                decide_unit(true, &local, Some(&cloud), Some(&cached)),
                Decision::Noop {
                    detail: "已是最新".to_string(),
                    update_cache: true,
                },
                "{kind}"
            );
        }
    }

    /// Row 7: both sides changed since the cache -> conflict, classified by
    /// the version relation.
    #[test]
    fn matrix_both_changed_is_conflict() {
        for kind in Kind::all() {
            let cached_meta = cloud_for(&kind, 2, b"cached");
            let cached = cache_for(&cached_meta);
            let local = aggregate_for(&kind, b"local-new");

            let forked = cloud_for(&kind, 2, b"cloud-new");
            assert!(
                matches!(
                    decide_unit(true, &local, Some(&forked), Some(&cached)),
                    Decision::Conflict {
                        kind: ErrorKind::Forked,
                        ..
                    }
                ),
                "{kind}: same version must be forked"
            );

            let newer = cloud_for(&kind, 3, b"cloud-new");
            assert!(
                matches!(
                    decide_unit(true, &local, Some(&newer), Some(&cached)),
                    Decision::Conflict {
                        kind: ErrorKind::RemoteNewer,
                        ..
                    }
                ),
                "{kind}: a higher cloud version must be remote-newer"
            );

            let older = cloud_for(&kind, 1, b"cloud-new");
            assert!(
                matches!(
                    decide_unit(true, &local, Some(&older), Some(&cached)),
                    Decision::Conflict {
                        kind: ErrorKind::RemoteRollback,
                        ..
                    }
                ),
                "{kind}: a lower cloud version must be remote-rollback"
            );
        }
    }

    /// Row 8: only the local side changed -> push.
    #[test]
    fn matrix_local_changed_cloud_unchanged_is_push() {
        for kind in Kind::all() {
            let cloud = cloud_for(&kind, 2, b"cloud");
            let cached = cache_for(&cloud);
            let local = aggregate_for(&kind, b"local-new");
            assert_eq!(
                decide_unit(true, &local, Some(&cloud), Some(&cached)),
                Decision::Push,
                "{kind}"
            );
        }
    }

    /// Row 9: only the cloud side changed -> pull.
    #[test]
    fn matrix_local_unchanged_cloud_changed_is_pull() {
        for kind in Kind::all() {
            let cached_meta = cloud_for(&kind, 1, b"cached");
            let cached = cache_for(&cached_meta);
            let cloud = cloud_for(&kind, 2, b"cloud-new");
            let local = aggregate_for(&kind, b"cached");
            assert_eq!(
                decide_unit(true, &local, Some(&cloud), Some(&cached)),
                Decision::Pull,
                "{kind}"
            );
        }
    }

    /// The two units never share an aggregate: a battery meta can never look
    /// like the state's content, so one unit's version can never decide the
    /// other's direction.
    #[test]
    fn state_and_battery_aggregates_are_independent() {
        let state = cloud_for(&Kind::State, 5, b"same-bytes");
        let sav = cloud_for(&Kind::Sav, 9, b"same-bytes");
        assert_ne!(state.aggregate(), sav.aggregate());
        assert_ne!(state.kind, sav.kind);
        let state_cache = cache_for(&state);
        let sav_cache = cache_for(&sav);
        assert_eq!(state_cache.kind, Kind::State);
        assert_eq!(sav_cache.kind, Kind::Sav);
        // A state decision must not become a noop just because the battery
        // happens to be in sync.
        assert!(!matches!(
            decide_unit(
                true,
                &aggregate_for(&Kind::State, b"state-local"),
                Some(&state),
                Some(&state_cache)
            ),
            Decision::Noop { .. }
        ));
    }
}
