//! Hand-written CLI parser and command dispatch.
//!
//! Argv is passed directly (never through a shell) so Chinese game names and
//! spaces are safe. Commands:
//!
//! ```text
//! linksave sync   --platform GBA --emulator mgba --game "合金弹头" [--rom ROM] [--resolve upload|download] [--full] [--net-up]
//! linksave push   --platform GBA --emulator mgba --game "合金弹头" [--rom ROM] [--force] [--full] [--net-up]
//! linksave pull   --platform GBA --emulator mgba --game "合金弹头" [--rom ROM] [--force] [--full] [--net-up]
//! linksave status --platform GBA --emulator mgba --game "合金弹头" [--rom ROM]
//! linksave resolve --platform GBA --emulator mgba --game "合金弹头" --rom ROM [--json]
//! linksave net status
//! linksave net up [--timeout 30]
//! ```
//!
//! The sync unit is identified by the full-file SHA-256 of the ROM. `--rom`
//! names it explicitly; when omitted the CLI looks for the unique ROM whose
//! stem matches `--game` under `<root>/Games/<platform>/` (recursively,
//! platform extension, case-insensitive) and reports a configuration error
//! when there is none or more than one.
//!
//! Common options: `--root DIR` (else `SLOT_ROOT`, else `/mnt/sdcard`),
//! `--config FILE`, `--verbose`.

use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use crate::config::{self, Config};
use crate::error::{ErrorKind, LinkError, Result};
use crate::hash;
use crate::net;
use crate::net::NetMode;
use crate::output::{Outcome, Reporter, Stage};
use crate::sync::{
    self, Ctx, ExpectedVersions, PullOptions, PushOptions, ResolveSpec, SyncOptions,
};
use crate::unit::{Kind, Unit};

pub const DEFAULT_ROOT: &str = crate::model::DEVICE_ROOT;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const USAGE: &str = "\
用法：
  linksave resolve --platform GBA --emulator mgba --game <游戏名> [--rom <ROM 路径>] [--json]
  linksave status  --platform GBA --emulator mgba --game <游戏名> [--rom <ROM 路径>] [--offline] [--json] [--verbose]
  linksave sync    --platform GBA --emulator mgba --game <游戏名> [--rom <ROM 路径>] [--only state|sav] [--resolve upload|download|state=upload,sav=download] [--expect state=12,sav=7] [--full] [--net-up] [--timeout 30] [--json] [--verbose]
  linksave push    --platform GBA --emulator mgba --game <游戏名> [--rom <ROM 路径>] [--force] [--full] [--net-up] [--timeout 30] [--json] [--verbose]
  linksave pull    --platform GBA --emulator mgba --game <游戏名> [--rom <ROM 路径>] [--force] [--full] [--net-up] [--timeout 30] [--json] [--verbose]
  linksave net status|test|up [--timeout 30] [--json] [--verbose]
  linksave config init [--force] [--json] [--verbose]
  linksave config show [--json]
  linksave cache query [--json]
  linksave migrate [--dry-run] [--json]
  linksave config set [--url U] [--user U] [--password-stdin] [--remote-root R]
                     [--active ID] [--timeout-secs N] [--retries N]
  linksave remote batch < ops.ndjson     （扩展用：NDJSON 批量远程读写）
  linksave version [--json]

通用参数：
  --root <目录>    存档根目录（缺省读 SLOT_ROOT，再缺省 /mnt/sdcard）
  --config <文件>  配置文件路径（缺省 <root>/linkSlot/Config/config.toml）
  --models-file <文件>  自定义机种/核心表（JSON），覆盖内置表；见 docs/PROTOCOL.md
  --layout <linkslot|文件>  本地布局根目录（States/Saves/Games）；JSON 文件可覆盖
  --rom <文件>     指定游戏 ROM 文件（按全文件 SHA-256 识别游戏）；省略时在 <root>/Games/<平台>/ 下自动查找与 --game 同名的唯一 ROM
  --json           stdout 输出 NDJSON（事件 + 一条 result），人类可读文本仍走 stderr
  --offline        仅 status：只读本地缓存，不联网
  --verbose        输出详细步骤到 stderr，并写入 <root>/Logs/linkSlot.log
  --resolve <方向>  sync 冲突时强制覆盖：upload=覆盖云端，download=覆盖本地；也可按单元指定 state=...,sav=...（覆盖前自动备份被覆盖方）
  --only <单元>     sync 只处理指定单元：state=即时存档，sav=电池存档
  --expect <版本>   sync 提交时校验云端版本：state=<n>,sav=<n>；云端已变化则中止（changed-since）
  --force          push/pull：强制覆盖（先备份被覆盖方）；config init：覆盖已有配置；sync 不支持
  --full           push/pull：忽略“已是最新”，整单元全量重传/重下（修复被外部改动的文件）；sync：需要传输时忽略差量
  --net-up         sync/push/pull：网络不可用时强制按需联网
  --timeout <秒>   net up / sync / push / pull 的联网等待时间上限

退出码：0 成功或无更新；1 网络/WebDAV；2 冲突（sync 未带 --resolve）；3 配置；4 本地文件或校验。
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Sync,
    Push,
    Pull,
    Status,
    Resolve,
    /// `remote batch`: NDJSON cloud I/O for extension binaries.
    RemoteBatch,
    NetStatus,
    NetTest,
    NetUp,
    ConfigInit,
    /// `config show`: read-only view of the configured storages.
    ConfigShow,
    /// `cache query`: read the local sync caches for a UI.
    CacheQuery,
    /// `config set`: comment-preserving edits of `config.toml`.
    ConfigSet,
    /// `migrate`: rename layout-1 battery files to layout 2.
    Migrate,
    Help,
    Version,
}

#[derive(Clone, Debug)]
struct ParsedArgs {
    command: Command,
    root: PathBuf,
    /// Kept for diagnostics/tests (distinguishes `--root` from the default).
    #[allow(dead_code)]
    explicit_root: bool,
    config: Option<PathBuf>,
    /// Explicit `--rom <path>`; `None` means "discover it under `<root>/Games`".
    rom: Option<PathBuf>,
    unit: Option<Unit>,

    /// `--json`: stdout is newline-delimited JSON (see `output`).
    /// `config set` patch (empty for other commands).
    config_patch: crate::config::ConfigPatch,
    /// `config set --password-stdin`.
    password_stdin: bool,
    /// `migrate --dry-run`.
    dry_run: bool,
    json: bool,
    /// `--offline`: `status` reads only the local cache, never the network.
    offline: bool,
    force: bool,
    full: bool,
    net_up: bool,
    verbose: bool,
    timeout: Option<u64>,
    resolve: Option<ResolveSpec>,
    only: Option<Kind>,
    expect: ExpectedVersions,
}

/// Entry point for `main`; returns the process exit code.
pub fn run() -> i32 {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    execute_os_with_input(&args, &mut input, &mut out, &mut err)
}

/// Testable entry point that takes already-parsed OS arguments.
pub fn execute_os(args: &[OsString], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    execute_os_with_input(args, &mut std::io::empty(), out, err)
}

/// Like [`execute_os`], with an explicit stdin (used by `remote batch`).
pub fn execute_os_with_input(
    args: &[OsString],
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut strings = Vec::with_capacity(args.len());
    for arg in args {
        match arg.clone().into_string() {
            Ok(value) => strings.push(value),
            Err(bad) => {
                let message = format!("参数不是有效 UTF-8：{:?}", bad);
                let mut rep = Reporter::new(std::path::Path::new(DEFAULT_ROOT), false, out, err);
                let outcome = Outcome::error("config", &LinkError::config(message), None, None);
                rep.finish(&outcome);
                return outcome.exit_code();
            }
        }
    }
    execute_with_input(&strings, input, out, err)
}

/// Testable entry point with UTF-8 string arguments.
pub fn execute(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    execute_with_input(args, &mut std::io::empty(), out, err)
}

/// Install (or clear) the per-run overrides from raw argv: `--models-file`
/// and `--layout`.
///
/// Runs before parsing because parsing validates the unit and computes paths.
fn install_overrides_from_args(args: &[String]) -> Result<()> {
    let mut models_path: Option<&str> = None;
    let mut layout_spec: Option<&str> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--models-file" => {
                models_path = Some(
                    iter.next()
                        .ok_or_else(|| LinkError::config("--models-file 需要一个值"))?,
                );
            }
            "--layout" => {
                layout_spec = Some(
                    iter.next()
                        .ok_or_else(|| LinkError::config("--layout 需要一个值"))?,
                );
            }
            _ => {}
        }
    }
    match models_path {
        Some(path) => {
            let models = crate::model::custom::CustomModels::load(std::path::Path::new(path))?;
            crate::model::custom::install(models);
        }
        None => crate::model::custom::clear(),
    }
    match layout_spec {
        Some(spec) => crate::layout::install(crate::layout::resolve(spec)?),
        None => crate::layout::reset(),
    }
    Ok(())
}

/// Like [`execute`], with an explicit stdin (used by `remote batch`).
pub fn execute_with_input(
    args: &[String],
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    // The models overlay must be installed before `parse` runs: parsing itself
    // validates `--platform`/`--emulator` through `Unit::new`.
    if let Err(error) = install_overrides_from_args(args) {
        let _ = writeln!(err, "{USAGE}");
        let mut rep = Reporter::new(std::path::Path::new(DEFAULT_ROOT), false, out, err);
        let outcome = Outcome::error("config", &error, None, None);
        rep.finish(&outcome);
        return outcome.exit_code();
    }
    let parsed = match parse(args) {
        Ok(parsed) => parsed,
        Err(parse_error) => {
            let _ = writeln!(err, "{USAGE}");
            let mut rep = Reporter::new(std::path::Path::new(DEFAULT_ROOT), false, out, err);
            let outcome = Outcome::error("config", &parse_error, None, None);
            rep.finish(&outcome);
            return outcome.exit_code();
        }
    };

    match parsed.command {
        Command::Help => {
            let _ = writeln!(out, "{USAGE}");
            let _ = out.flush();
            0
        }
        Command::Version => {
            if parsed.json {
                let value = serde_json::json!({
                    "schema": crate::output::SCHEMA,
                    "protocol": crate::output::PROTOCOL,
                    "event": "result",
                    "action": "version",
                    "ok": true,
                    "result": "ok",
                    "error": "none",
                    "version": VERSION,
                    "features": crate::output::FEATURES,
                });
                let _ = writeln!(out, "{value}");
            } else {
                let _ = writeln!(out, "linksave {VERSION}");
            }
            let _ = out.flush();
            0
        }
        _ => dispatch(&parsed, input, out, err),
    }
}

fn dispatch(
    parsed: &ParsedArgs,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    // `remote batch` owns stdout as NDJSON: it must not go through the
    // reporter's final `LINKSLOT_*` block.
    if parsed.command == Command::RemoteBatch {
        return run_remote_batch(parsed, input, out, err);
    }
    let mut rep = Reporter::new(&parsed.root, parsed.verbose, out, err).with_json(parsed.json);
    let action = action_for(parsed.command);
    let outcome = match parsed.command {
        Command::ConfigInit => run_config_init(parsed),
        Command::ConfigShow => run_config_show(parsed),
        Command::CacheQuery => run_cache_query(parsed),
        Command::ConfigSet => run_config_set(parsed, input),
        Command::Migrate => run_migrate(parsed, &mut rep),
        Command::NetStatus | Command::NetTest | Command::NetUp => {
            if parsed.command == Command::NetUp {
                rep.stage(Stage::Net);
            }
            run_net(parsed, &mut rep)
        }
        Command::Resolve => run_resolve(parsed, &mut rep),
        Command::RemoteBatch => unreachable!("handled before the reporter"),
        Command::Push | Command::Pull | Command::Status | Command::Sync => {
            run_unit(parsed, action, &mut rep)
        }
        Command::Help | Command::Version => unreachable!("handled before dispatch"),
    };
    let code = outcome.exit_code();
    rep.finish(&outcome);
    code
}

fn action_for(command: Command) -> &'static str {
    match command {
        Command::Sync => "sync",
        Command::Push => "push",
        Command::Pull => "pull",
        Command::Status => "status",
        Command::Resolve => "resolve",
        Command::RemoteBatch => "remote",
        Command::NetStatus | Command::NetTest | Command::NetUp => "net",
        Command::ConfigInit => "config",
        Command::ConfigShow => "config",
        Command::CacheQuery => "cache",
        Command::ConfigSet => "config",
        Command::Migrate => "migrate",
        Command::Help | Command::Version => "config",
    }
}

fn load_config(parsed: &ParsedArgs) -> Result<Config> {
    Config::load(&parsed.root, parsed.config.as_deref())
}

/// Build the fully identified unit, computing the ROM SHA-256 that names it in
/// the cloud. `--rom` wins; otherwise the ROM is auto-discovered from
/// `<root>/Games/<platform>/`.
fn require_unit(parsed: &ParsedArgs) -> Result<Unit> {
    let unit = parsed
        .unit
        .clone()
        .ok_or_else(|| LinkError::config("缺少 --platform/--emulator/--game 参数"))?;
    let digest = require_rom_digest(parsed, &unit.platform, &unit.game)?;
    unit.with_rom_sha256(&digest)
}

/// ROM SHA-256 for a game identity: `--rom` when given, otherwise the unique
/// auto-discovered ROM under `<root>/Games/<platform>/`.
fn require_rom_digest(parsed: &ParsedArgs, platform: &str, game: &str) -> Result<String> {
    let rom = match &parsed.rom {
        Some(path) => path.clone(),
        None => discover_rom(&parsed.root, platform, game)?,
    };
    // A read failure is a local file error (exit code 4), not a config error.
    hash::sha256_file(&rom)
}

/// ROM file extensions Slot accepts for a platform (compared case-insensitively
/// and mirroring `slot-store`'s cart scanner).
///
/// FC is `.nes` only: the frontend has no disk-swap keys for a `.fds`, so a
/// disk image on the card would sync as a game the shelf can never seat.
/// The catch-all arm that used to answer "gb/gbc" for anything unknown is gone
/// on purpose — a platform this table does not know now finds no ROM rather
/// than silently looking for the wrong extensions and reporting them back.
pub fn rom_extensions(platform: &str) -> &'static [&'static str] {
    // 精确匹配目录名（大小写敏感）：未知机种返回空，而不是猜一组扩展名。
    // 数据来自 `slot-model` 机种表，与前端扫描器同源。
    crate::model::MACHINES
        .iter()
        .find(|m| m.dir == platform)
        .map(|m| m.rom_ext)
        .unwrap_or(&[])
}

/// The ROM extensions in force: a `--models-file` platform overrides the
/// built-in table, otherwise the built-in list is used.
fn effective_rom_extensions(platform: &str) -> Vec<String> {
    if let Some(custom) =
        crate::model::custom::with(|models| models.and_then(|m| m.rom_ext(platform)))
    {
        return custom;
    }
    rom_extensions(platform)
        .iter()
        .map(|extension| extension.to_string())
        .collect()
}

/// Find the unique ROM for `game` below `<root>/Games/<platform>/`.
///
/// Subdirectories are searched recursively; hidden files/directories are
/// skipped and directory symlinks are not followed (same rules as the Slot
/// library scanner). Zero or several matches are configuration errors that
/// point at `--rom`.
pub fn discover_rom(root: &Path, platform: &str, game: &str) -> Result<PathBuf> {
    let dir = root.join(crate::layout::games_root()).join(platform);
    let mut candidates = Vec::new();
    collect_roms(&dir, platform, game, &mut candidates);
    candidates.sort();
    match candidates.len() {
        0 => {
            let extensions: Vec<String> = effective_rom_extensions(platform)
                .iter()
                .map(|ext| format!(".{ext}"))
                .collect();
            Err(LinkError::config(format!(
                "在 {} 下未找到游戏 {game:?} 的 ROM（支持扩展名 {}），请用 --rom 指定 ROM 路径",
                dir.display(),
                extensions.join("/")
            )))
        }
        1 => Ok(candidates.remove(0)),
        count => {
            let names: Vec<String> = candidates
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            Err(LinkError::config(format!(
                "在 {} 下找到 {count} 个名为 {game:?} 的 ROM，无法确定使用哪一个：{}；请用 --rom 指定 ROM 路径",
                dir.display(),
                names.join("；")
            )))
        }
    }
}

fn collect_roms(dir: &Path, platform: &str, game: &str, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        // A missing Games/<platform> simply means "no candidate"; unreadable
        // subdirectories are skipped like the Slot library scan does.
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_hidden(&path) {
            continue;
        }
        // Directory symlinks are not followed (avoids cycles / scanning
        // outside Games); file symlinks are accepted.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_roms(&path, platform, game, out);
            continue;
        }
        let is_file = file_type.is_file() || (file_type.is_symlink() && path.is_file());
        if !is_file {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if stem != game {
            continue;
        }
        let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
            continue;
        };
        if effective_rom_extensions(platform)
            .iter()
            .any(|ext| extension.eq_ignore_ascii_case(ext))
        {
            out.push(path);
        }
    }
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.'))
}

/// `config set`: comment-preserving edits, secrets only through stdin.
fn run_config_set(parsed: &ParsedArgs, input: &mut dyn BufRead) -> Outcome {
    let mut patch = parsed.config_patch.clone();
    if parsed.password_stdin {
        let mut secret = String::new();
        if let Err(error) = input.read_to_string(&mut secret) {
            return Outcome::error(
                "config",
                &LinkError::new(ErrorKind::Fs, format!("无法读取 stdin：{error}")),
                None,
                None,
            );
        }
        let secret = secret.trim_end_matches(['\r', '\n']).to_string();
        if secret.is_empty() {
            return Outcome::error(
                "config",
                &LinkError::config("--password-stdin 读到空密码"),
                None,
                None,
            );
        }
        patch.password = Some(secret);
    }
    if patch.is_empty() {
        return Outcome::error(
            "config",
            &LinkError::config(
                "config set 至少指定一项（--url/--user/--password-stdin/--remote-root/--active/--timeout-secs/--retries）",
            ),
            None,
            None,
        );
    }
    match patch.apply(&parsed.root, parsed.config.as_deref()) {
        Ok(report) => Outcome::ok(
            "config",
            None,
            format!("已更新 {}", report.config.display()),
        )
        .with_data(serde_json::json!({
            "changed": report.changed,
            "config": report.config.to_string_lossy(),
        })),
        Err(error) => Outcome::error("config", &error, None, None),
    }
}
/// `cache query`: the local sync caches, for a frontend's library view.
fn run_cache_query(parsed: &ParsedArgs) -> Outcome {
    let config = match load_config(parsed) {
        Ok(config) => config,
        Err(err) => return Outcome::error("cache", &err, None, None),
    };
    let remote = crate::cache::RemoteRef {
        url: config.webdav().url.trim().to_string(),
        remote_root: config.webdav().remote_root.trim().to_string(),
    };
    let dir = parsed.root.join(crate::cache::CACHE_DIR_REL);
    let mut units: Vec<serde_json::Value> = Vec::new();
    match std::fs::read_dir(&dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                let Ok(cached) = serde_json::from_slice::<crate::cache::Cache>(&bytes) else {
                    continue;
                };
                units.push(serde_json::json!({
                    "platform": cached.unit.platform,
                    "game": cached.unit.game,
                    "rom_sha256": cached.unit.rom_sha256,
                    "kind": cached.kind.as_str(),
                    "core": cached.core,
                    "version": cached.version,
                    "synced_at": cached.synced_at,
                    "remote_match": cached.remote == remote,
                }));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Outcome::error(
                "cache",
                &LinkError::new(
                    ErrorKind::Fs,
                    format!("无法读取 {}：{error}", dir.display()),
                ),
                None,
                None,
            )
        }
    }
    units.sort_by(|a, b| {
        b["synced_at"]
            .as_str()
            .unwrap_or("")
            .cmp(a["synced_at"].as_str().unwrap_or(""))
    });
    Outcome::ok("cache", None, format!("{} 条缓存", units.len()))
        .with_data(serde_json::json!({"units": units}))
}
/// `config show`: the configuration extensions need, without secrets.
///
/// Never includes the WebDAV password (only `password_set`), so it is safe to
/// print to stdout or hand to another process.
fn run_config_show(parsed: &ParsedArgs) -> Outcome {
    let config = match load_config(parsed) {
        Ok(config) => config,
        Err(err) => return Outcome::error("config", &err, None, None),
    };
    let webdav = config.webdav();
    let storages: Vec<serde_json::Value> = config
        .all_storages()
        .into_iter()
        .map(|storage| {
            serde_json::json!({
                "id": storage.id,
                "name": storage.name,
                "kind": storage.kind,
                "url": storage.url,
                "remote_root": storage.remote_root,
                "username": storage.username,
                "password_set": !storage.password.is_empty(),
                "active": storage.id == config.active_storage_id(),
            })
        })
        .collect();
    let sync = config.sync_cfg();
    let data = serde_json::json!({
        "device_id": crate::config::device_id_readonly(&parsed.root, Some(&config)),
        "webdav": {
            "url": webdav.url,
            "remote_root": webdav.remote_root,
            "username": webdav.username,
            "password_set": !webdav.password.is_empty(),
            "ca_cert": webdav.ca_cert,
            "insecure": webdav.insecure,
        },
        "storages": storages,
        "active": config.active_storage_id(),
        "sync": {
            "timeout_secs": sync.timeout_secs,
            "retries": sync.retries,
        },
    });
    Outcome::ok("config", None, "已读取配置").with_data(data)
}
fn run_config_init(parsed: &ParsedArgs) -> Outcome {
    match config::init(&parsed.root, parsed.force) {
        Ok(config::InitResult::Created(path)) => {
            Outcome::ok("config", None, format!("已生成配置模板 {}", path.display()))
        }
        Ok(config::InitResult::Existing(_path)) => Outcome::noop("config", "配置已存在"),
        Err(err) => Outcome::error("config", &err, None, None),
    }
}

fn run_net(parsed: &ParsedArgs, rep: &mut Reporter) -> Outcome {
    let config = match load_config(parsed) {
        Ok(config) => config,
        Err(err) => return Outcome::error("net", &err, None, None),
    };
    for warning in config.warnings() {
        rep.warn(warning);
    }
    match parsed.command {
        Command::NetStatus => match net::status(&parsed.root, &config) {
            Ok(status) => {
                if status.connected {
                    Outcome::ok("net", None, "网络已连接")
                } else {
                    Outcome::error(
                        "net",
                        &LinkError::new(ErrorKind::Net, status.detail),
                        None,
                        None,
                    )
                }
            }
            Err(err) => Outcome::error("net", &err, None, None),
        },
        Command::NetUp => match net::bring_up(&parsed.root, &config, parsed.timeout, rep) {
            Ok(status) => Outcome::ok("net", None, status.detail),
            Err(err) => Outcome::error("net", &err, None, None),
        },
        Command::NetTest => match crate::webdav::DavClient::new(&config, rep) {
            Ok(client) => match client.probe(rep) {
                Ok(status) => {
                    Outcome::ok("net", None, format!("同步服务器连接成功（HTTP {status}）"))
                }
                Err(err) => Outcome::error("net", &err, None, None),
            },
            Err(err) => Outcome::error("net", &err, None, None),
        },
        _ => unreachable!("run_net only handles net commands"),
    }
}

/// `resolve`: turn `--platform/--emulator/--game` (plus optional `--rom`) into
/// the unit identity. Never touches the network or the cloud and never writes,
/// so a frontend can call it for every shelf entry. A present config is read
/// (read only) for its `[device] id`.
///
/// `remote batch`: NDJSON cloud I/O for extension binaries. stdout carries only
/// the per-operation result lines; human/log output stays on stderr.
fn run_remote_batch(
    parsed: &ParsedArgs,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let config = match load_config(parsed) {
        Ok(config) => config,
        Err(error) => {
            let value = serde_json::json!({
                "op": "",
                "ok": false,
                "error": error.kind().as_str(),
                "detail": error.detail(),
            });
            let _ = writeln!(out, "{value}");
            let _ = out.flush();
            let _ = writeln!(err, "linksave: {}", error.detail());
            return 3;
        }
    };
    let mut rep = Reporter::new(&parsed.root, parsed.verbose, out, err);
    crate::remote::run_batch(input, &config, &mut rep)
}

fn run_migrate(parsed: &ParsedArgs, rep: &mut Reporter) -> Outcome {
    let config = match load_config(parsed) {
        Ok(config) => config,
        Err(err) => return Outcome::error("migrate", &err, None, None),
    };
    for warning in config.warnings() {
        rep.warn(warning);
    }
    let ctx = Ctx::new(parsed.root.clone());
    crate::migrate::migrate(&ctx, &config, parsed.dry_run, rep)
}
fn run_resolve(parsed: &ParsedArgs, _rep: &mut Reporter) -> Outcome {
    let unit = match require_unit(parsed) {
        Ok(unit) => unit,
        Err(err) => return Outcome::error("resolve", &err, None, None),
    };
    let state = crate::unit::UnitSpec::state(&unit, &parsed.root);
    let sav = crate::unit::UnitSpec::sav(&unit, &parsed.root);
    // Best effort: `resolve` never requires a config, but when one is present
    // its `[device] id` must win (that is the id the next sync will use).
    let config = load_config(parsed).ok();
    let device_id = crate::config::device_id_readonly(&parsed.root, config.as_ref());
    let remote_join = |spec: &crate::unit::UnitSpec| {
        spec.remote_segments(&unit)
            .map(|segments| segments.join("/"))
            .unwrap_or_default()
    };
    let data = serde_json::json!({
        "unit": {
            "platform": unit.platform,
            "emulator": unit.emulator,
            "game": unit.game,
            "rom_sha256": unit.rom_sha256,
        },
        "models_source": if crate::model::custom::active() { "custom" } else { "builtin" },
        "device_id": device_id,
        "local": {
            "state_dir": state.local.path().to_string_lossy(),
            "sav_path": sav.local.path().to_string_lossy(),
        },
        "remote": {
            "game_dir": unit.remote_segments().join("/"),
            "state_dir": remote_join(&state),
            "sav_dir": remote_join(&sav),
        },
    });
    Outcome::ok("resolve", None, "已解析存档单元").with_data(data)
}

fn run_unit(parsed: &ParsedArgs, action: &'static str, rep: &mut Reporter) -> Outcome {
    let config = match load_config(parsed) {
        Ok(config) => config,
        Err(err) => return Outcome::error(action, &err, None, None),
    };
    for warning in config.warnings() {
        rep.warn(warning);
    }
    let unit = match require_unit(parsed) {
        Ok(unit) => unit,
        Err(err) => return Outcome::error(action, &err, None, None),
    };
    let ctx = if parsed.offline {
        Ctx::new(parsed.root.clone()).with_net_mode(NetMode::Skip)
    } else {
        Ctx::new(parsed.root.clone())
    };
    match parsed.command {
        Command::Push => sync::push(
            &ctx,
            &config,
            &unit,
            PushOptions {
                force: parsed.force,
                full: parsed.full,
                net_up: parsed.net_up,
                timeout: parsed.timeout,
            },
            rep,
        ),
        Command::Pull => sync::pull(
            &ctx,
            &config,
            &unit,
            PullOptions {
                force: parsed.force,
                full: parsed.full,
                net_up: parsed.net_up,
                timeout: parsed.timeout,
            },
            rep,
        ),
        Command::Status => sync::status(&ctx, &config, &unit, parsed.offline, rep),
        Command::Sync => sync::sync(
            &ctx,
            &config,
            &unit,
            SyncOptions {
                only: parsed.only,
                resolve: parsed.resolve.unwrap_or_default(),
                expect: parsed.expect,
                full: parsed.full,
                net_up: parsed.net_up,
                timeout: parsed.timeout,
            },
            rep,
        ),
        _ => unreachable!("run_unit only handles unit commands"),
    }
}

fn parse(args: &[String]) -> Result<ParsedArgs> {
    let mut iter = args.iter().peekable();
    let Some(first) = iter.next() else {
        return Err(LinkError::config("缺少命令，使用 --help 查看用法"));
    };
    let command = match first.as_str() {
        "sync" => Command::Sync,
        "push" => Command::Push,
        "pull" => Command::Pull,
        "status" => Command::Status,
        "resolve" => Command::Resolve,
        "remote" => {
            let Some(sub) = iter.next() else {
                return Err(LinkError::config("remote 需要子命令 batch"));
            };
            match sub.as_str() {
                "batch" => Command::RemoteBatch,
                other => {
                    return Err(LinkError::config(format!(
                        "未知的 remote 子命令 {other:?}（支持 batch）"
                    )));
                }
            }
        }
        "net" => {
            let Some(sub) = iter.next() else {
                return Err(LinkError::config("net 需要子命令 status 或 up"));
            };
            match sub.as_str() {
                "status" => Command::NetStatus,
                "test" => Command::NetTest,
                "up" => Command::NetUp,
                other => {
                    return Err(LinkError::config(format!(
                        "未知的 net 子命令 {other:?}（支持 status/test/up）"
                    )));
                }
            }
        }
        "config" => {
            let Some(sub) = iter.next() else {
                return Err(LinkError::config("config 需要子命令 init"));
            };
            match sub.as_str() {
                "init" => Command::ConfigInit,
                "show" => Command::ConfigShow,
                "set" => Command::ConfigSet,
                other => {
                    return Err(LinkError::config(format!(
                        "未知的 config 子命令 {other:?}（支持 init/show/set）"
                    )));
                }
            }
        }
        "cache" => {
            let Some(sub) = iter.next() else {
                return Err(LinkError::config("cache 需要子命令 query"));
            };
            match sub.as_str() {
                "query" => Command::CacheQuery,
                other => {
                    return Err(LinkError::config(format!(
                        "未知的 cache 子命令 {other:?}（支持 query）"
                    )));
                }
            }
        }
        "migrate" => Command::Migrate,
        "help" | "--help" | "-h" => Command::Help,
        "version" | "--version" | "-V" => Command::Version,
        other => {
            return Err(LinkError::config(format!(
                "未知命令 {other:?}（支持 sync/push/pull/status/net/config）"
            )));
        }
    };

    let mut root: Option<PathBuf> = None;
    let mut config: Option<PathBuf> = None;
    let mut rom: Option<PathBuf> = None;
    let mut platform: Option<String> = None;
    let mut emulator: Option<String> = None;
    let mut game: Option<String> = None;
    let mut config_patch = crate::config::ConfigPatch::default();
    let mut dry_run = false;
    let mut password_stdin = false;
    let mut json = false;
    let mut offline = false;
    let mut force = false;
    let mut full = false;
    let mut net_up = false;
    let mut verbose = false;
    let mut timeout: Option<u64> = None;
    let mut resolve: Option<ResolveSpec> = None;
    let mut only: Option<Kind> = None;
    let mut expect = ExpectedVersions::default();

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--root" => root = Some(PathBuf::from(take_value(&mut iter, "--root")?)),
            "--config" => config = Some(PathBuf::from(take_value(&mut iter, "--config")?)),
            "--rom" => rom = Some(PathBuf::from(take_value(&mut iter, "--rom")?)),
            "--platform" => platform = Some(take_value(&mut iter, "--platform")?),
            "--emulator" => emulator = Some(take_value(&mut iter, "--emulator")?),
            "--game" => game = Some(take_value(&mut iter, "--game")?),
            "--timeout" => {
                let value = take_value(&mut iter, "--timeout-secs")?;
                let secs = value.parse::<u64>().map_err(|_| {
                    LinkError::config(format!("--timeout 需要整数秒，收到 {value:?}"))
                })?;
                timeout = Some(secs);
            }
            "--resolve" => {
                let value = take_value(&mut iter, "--resolve")?;
                resolve = Some(parse_resolve_spec(&value)?);
            }
            "--only" => {
                let value = take_value(&mut iter, "--only")?;
                only = Some(Kind::parse(&value).ok_or_else(|| {
                    LinkError::config(format!("--only 只支持 state 或 sav，收到 {value:?}"))
                })?);
            }
            "--expect" => {
                let value = take_value(&mut iter, "--expect")?;
                expect = parse_expect_versions(&value)?;
            }
            // Read before parsing by `install_models_from_args`; consume the value here.
            "--models-file" => {
                let _ = take_value(&mut iter, "--models-file")?;
            }
            "--layout" => {
                let _ = take_value(&mut iter, "--layout")?;
            }
            "--url" => config_patch.url = Some(take_value(&mut iter, "--url")?),
            "--user" | "--username" => {
                config_patch.username = Some(take_value(&mut iter, "--user")?)
            }
            "--password-stdin" => password_stdin = true,
            "--dry-run" => dry_run = true,
            "--remote-root" => {
                config_patch.remote_root = Some(take_value(&mut iter, "--remote-root")?)
            }
            "--active" => config_patch.active = Some(take_value(&mut iter, "--active")?),
            "--timeout-secs" => {
                let raw = take_value(&mut iter, "--timeout-secs")?;
                let value: u64 = raw.parse().map_err(|_| {
                    LinkError::config(format!("--timeout-secs 需要秒数，收到 {raw:?}"))
                })?;
                config_patch.timeout_secs = Some(value);
            }
            "--retries" => {
                let raw = take_value(&mut iter, "--retries")?;
                let value: u32 = raw
                    .parse()
                    .map_err(|_| LinkError::config(format!("--retries 需要整数，收到 {raw:?}")))?;
                config_patch.retries = Some(value);
            }
            "--json" => json = true,
            "--offline" => offline = true,
            "--force" => force = true,
            "--full" => full = true,
            "--net-up" => net_up = true,
            "--verbose" | "-v" => verbose = true,
            "--help" | "-h" => {
                return Ok(ParsedArgs {
                    command: Command::Help,
                    root: PathBuf::from(DEFAULT_ROOT),
                    explicit_root: false,
                    config: None,
                    rom: None,
                    unit: None,

                    config_patch: crate::config::ConfigPatch::default(),
                    password_stdin: false,
                    dry_run: false,
                    json: false,
                    offline: false,
                    force: false,
                    full: false,
                    net_up: false,
                    verbose: false,
                    timeout: None,
                    resolve: None,
                    only: None,
                    expect: ExpectedVersions::default(),
                });
            }
            other => {
                return Err(LinkError::config(format!("未知参数 {other:?}")));
            }
        }
    }

    let explicit_root = root.is_some();
    let root = crate::model::resolve_root(root, std::env::var_os("SLOT_ROOT").map(PathBuf::from));

    if net_up && !matches!(command, Command::Sync | Command::Push | Command::Pull) {
        return Err(LinkError::config("--net-up 仅用于 sync/push/pull"));
    }
    if timeout.is_some()
        && !matches!(
            command,
            Command::NetUp | Command::Sync | Command::Push | Command::Pull
        )
    {
        return Err(LinkError::config(
            "--timeout 仅用于 net up / sync / push / pull",
        ));
    }
    if full && !matches!(command, Command::Sync | Command::Push | Command::Pull) {
        return Err(LinkError::config("--full 仅用于 sync/push/pull"));
    }
    if force && !matches!(command, Command::Push | Command::Pull | Command::ConfigInit) {
        return Err(LinkError::config(
            "--force 仅用于 push/pull/config init；sync 冲突请用 --resolve upload|download",
        ));
    }
    if offline && command != Command::Status {
        return Err(LinkError::config("--offline 仅用于 status"));
    }
    if resolve.is_some() && command != Command::Sync {
        return Err(LinkError::config("--resolve 仅用于 sync"));
    }
    if only.is_some() && command != Command::Sync {
        return Err(LinkError::config("--only 仅用于 sync"));
    }
    if !expect.is_empty() && command != Command::Sync {
        return Err(LinkError::config("--expect 仅用于 sync"));
    }
    if rom.is_some()
        && !matches!(
            command,
            Command::Sync | Command::Push | Command::Pull | Command::Status | Command::Resolve
        )
    {
        return Err(LinkError::config(
            "--rom 仅用于 sync/push/pull/status/resolve",
        ));
    }

    let unit = match command {
        Command::Sync | Command::Push | Command::Pull | Command::Status | Command::Resolve => {
            let platform = platform
                .as_deref()
                .ok_or_else(|| LinkError::config("缺少 --platform 参数"))?;
            let emulator = emulator
                .as_deref()
                .ok_or_else(|| LinkError::config("缺少 --emulator 参数"))?;
            let game = game
                .as_deref()
                .ok_or_else(|| LinkError::config("缺少 --game 参数"))?;
            Some(Unit::new(platform, emulator, game)?)
        }
        _ => {
            if platform.is_some() || emulator.is_some() || game.is_some() {
                return Err(LinkError::config(
                    "--platform/--emulator/--game 仅用于 sync/push/pull/status",
                ));
            }
            None
        }
    };

    if command != Command::ConfigSet && (!config_patch.is_empty() || password_stdin) {
        return Err(LinkError::config(
            "--url/--user/--password-stdin/--remote-root/--active/--timeout-secs/--retries 只能与 config set 一起使用",
        ));
    }

    Ok(ParsedArgs {
        command,
        root,
        explicit_root,
        config,
        rom,
        unit,
        config_patch,
        password_stdin,
        dry_run,
        json,
        offline,
        force,
        full,
        net_up,
        verbose,
        timeout,
        resolve,
        only,
        expect,
    })
}

/// Parse `--resolve upload|download` or `--resolve state=upload,sav=download`.
///
/// A bare direction fills every unit; `kind=direction` pairs fill only the
/// units named. A unit left out keeps its conflict instead of guessing.
fn parse_resolve_spec(value: &str) -> Result<ResolveSpec> {
    let direction = |text: &str| -> Result<crate::output::Direction> {
        match text {
            "upload" => Ok(crate::output::Direction::Upload),
            "download" => Ok(crate::output::Direction::Download),
            other => Err(LinkError::config(format!(
                "--resolve 方向只支持 upload 或 download，收到 {other:?}"
            ))),
        }
    };
    if value == "upload" || value == "download" {
        return Ok(ResolveSpec::all(direction(value)?));
    }
    let mut spec = ResolveSpec::default();
    for pair in value.split(',') {
        let (kind, dir) = pair.split_once('=').ok_or_else(|| {
            LinkError::config(format!(
                "--resolve 需要 upload|download 或 state=...,sav=...，收到 {value:?}"
            ))
        })?;
        let direction = direction(dir)?;
        match kind {
            "state" => {
                if spec.state.is_some() {
                    return Err(LinkError::config("--resolve 重复指定 state"));
                }
                spec.state = Some(direction);
            }
            "sav" => {
                if spec.sav.is_some() {
                    return Err(LinkError::config("--resolve 重复指定 sav"));
                }
                spec.sav = Some(direction);
            }
            other => {
                return Err(LinkError::config(format!(
                    "--resolve 单元只支持 state 或 sav，收到 {other:?}"
                )));
            }
        }
    }
    if spec.is_empty() {
        return Err(LinkError::config("--resolve 没有指定任何单元"));
    }
    Ok(spec)
}

/// Parse `--expect state=12,sav=7` (one or both units).
fn parse_expect_versions(value: &str) -> Result<ExpectedVersions> {
    let mut expect = ExpectedVersions::default();
    for pair in value.split(',') {
        let (kind, version) = pair.split_once('=').ok_or_else(|| {
            LinkError::config(format!(
                "--expect 需要 state=<版本>,sav=<版本>，收到 {value:?}"
            ))
        })?;
        let version: u64 = version.parse().map_err(|_| {
            LinkError::config(format!("--expect 版本必须是正整数，收到 {version:?}"))
        })?;
        if version == 0 {
            return Err(LinkError::config("--expect 版本必须大于 0"));
        }
        match kind {
            "state" => {
                if expect.state.is_some() {
                    return Err(LinkError::config("--expect 重复指定 state"));
                }
                expect.state = Some(version);
            }
            "sav" => {
                if expect.sav.is_some() {
                    return Err(LinkError::config("--expect 重复指定 sav"));
                }
                expect.sav = Some(version);
            }
            other => {
                return Err(LinkError::config(format!(
                    "--expect 单元只支持 state 或 sav，收到 {other:?}"
                )));
            }
        }
    }
    if expect.is_empty() {
        return Err(LinkError::config("--expect 没有指定任何单元"));
    }
    Ok(expect)
}

fn take_value<'a, I>(iter: &mut I, flag: &str) -> Result<String>
where
    I: Iterator<Item = &'a String>,
{
    iter.next()
        .cloned()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| LinkError::config(format!("{flag} 需要一个值")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(args: &[&str]) -> ParsedArgs {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        parse(&args).unwrap()
    }

    fn parse_err(args: &[&str]) -> LinkError {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        parse(&args).unwrap_err()
    }

    #[test]
    fn parses_push_with_chinese_game() {
        let parsed = parse_ok(&[
            "push",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "合金弹头",
            "--root",
            "D:\\tmp\\sd",
            "--force",
            "--net-up",
            "--verbose",
        ]);
        assert_eq!(parsed.command, Command::Push);
        assert_eq!(parsed.unit.unwrap().game, "合金弹头");
        assert_eq!(parsed.root, PathBuf::from("D:\\tmp\\sd"));
        assert!(parsed.force);
        assert!(parsed.net_up);
        assert!(parsed.verbose);
    }

    #[test]
    fn parses_sync_with_resolve_and_net_options() {
        let parsed = parse_ok(&[
            "sync",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "合金弹头",
            "--resolve",
            "upload",
            "--net-up",
            "--timeout",
            "15",
        ]);
        assert_eq!(parsed.command, Command::Sync);
        assert_eq!(parsed.unit.unwrap().game, "合金弹头");
        assert_eq!(
            parsed.resolve,
            Some(ResolveSpec::all(crate::output::Direction::Upload))
        );
        assert!(parsed.net_up);
        assert!(!parsed.force);
        assert_eq!(parsed.timeout, Some(15));

        let parsed = parse_ok(&[
            "sync",
            "--platform",
            "GB",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--resolve",
            "download",
        ]);
        assert_eq!(
            parsed.resolve,
            Some(ResolveSpec::all(crate::output::Direction::Download))
        );

        let parsed = parse_ok(&[
            "sync",
            "--platform",
            "GB",
            "--emulator",
            "mgba",
            "--game",
            "g",
        ]);
        assert_eq!(parsed.resolve, None);
    }

    #[test]
    fn parses_full_flag_for_transfer_commands() {
        let parsed = parse_ok(&[
            "push",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--full",
        ]);
        assert!(parsed.full);
        let parsed = parse_ok(&[
            "sync",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--full",
        ]);
        assert!(parsed.full);
        let parsed = parse_ok(&[
            "pull",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
        ]);
        assert!(!parsed.full);
        // `--full` is a transfer option only.
        assert_eq!(
            parse_err(&[
                "status",
                "--platform",
                "GBA",
                "--emulator",
                "mgba",
                "--game",
                "g",
                "--full",
            ])
            .kind(),
            ErrorKind::Config
        );
        assert_eq!(
            parse_err(&["net", "status", "--full"]).kind(),
            ErrorKind::Config
        );
    }

    #[test]
    fn rejects_bad_sync_arguments() {
        // `--resolve` belongs to sync only.
        assert_eq!(
            parse_err(&[
                "push",
                "--platform",
                "GBA",
                "--emulator",
                "mgba",
                "--game",
                "g",
                "--resolve",
                "upload"
            ])
            .kind(),
            ErrorKind::Config
        );
        // Invalid / missing resolve value.
        assert_eq!(
            parse_err(&[
                "sync",
                "--platform",
                "GBA",
                "--emulator",
                "mgba",
                "--game",
                "g",
                "--resolve",
                "sideways"
            ])
            .kind(),
            ErrorKind::Config
        );
        assert_eq!(parse_err(&["sync", "--resolve"]).kind(), ErrorKind::Config);
        // `sync` does not accept `--force` (conflicts use `--resolve`).
        assert_eq!(
            parse_err(&[
                "sync",
                "--platform",
                "GBA",
                "--emulator",
                "mgba",
                "--game",
                "g",
                "--force"
            ])
            .kind(),
            ErrorKind::Config
        );
        // Unit arguments are required for sync too.
        assert_eq!(parse_err(&["sync", "--net-up"]).kind(), ErrorKind::Config);
    }

    #[test]
    fn parses_net_and_config_subcommands() {
        assert_eq!(parse_ok(&["net", "status"]).command, Command::NetStatus);
        assert_eq!(parse_ok(&["net", "test"]).command, Command::NetTest);
        assert_eq!(parse_ok(&["net", "up"]).command, Command::NetUp);
        assert_eq!(
            parse_ok(&["net", "up", "--timeout", "12"]).timeout,
            Some(12)
        );
        assert_eq!(parse_ok(&["config", "init"]).command, Command::ConfigInit);
        assert!(parse_ok(&["config", "init", "--force"]).force);
        assert_eq!(parse_ok(&["--help"]).command, Command::Help);
        assert_eq!(parse_ok(&["version"]).command, Command::Version);
    }

    #[test]
    fn root_defaults_to_slot_root_then_mnt_sdcard() {
        // Parsing reads the process environment; only assert the explicit and
        // fallback paths here (tests must not mutate global env).
        let parsed = parse_ok(&[
            "pull",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
        ]);
        if std::env::var_os("SLOT_ROOT").is_none() {
            assert_eq!(parsed.root, PathBuf::from(DEFAULT_ROOT));
        }
        assert!(!parsed.explicit_root);
        let parsed = parse_ok(&[
            "pull",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--root",
            "/x",
        ]);
        assert_eq!(parsed.root, PathBuf::from("/x"));
        assert!(parsed.explicit_root);
    }

    #[test]
    fn rejects_bad_arguments() {
        assert_eq!(
            parse_err(&["push", "--platform", "GBA"]).kind(),
            ErrorKind::Config
        );
        assert_eq!(parse_err(&["unknown"]).kind(), ErrorKind::Config);
        assert_eq!(parse_err(&["net"]).kind(), ErrorKind::Config);
        assert_eq!(parse_err(&["config"]).kind(), ErrorKind::Config);
        assert_eq!(
            parse_err(&[
                "push",
                "--platform",
                "GBA",
                "--emulator",
                "mgba",
                "--game",
                "g",
                "--timeout",
                "x"
            ])
            .kind(),
            ErrorKind::Config
        );
        assert_eq!(
            parse_err(&[
                "status",
                "--platform",
                "GBA",
                "--emulator",
                "mgba",
                "--game",
                "g",
                "--force"
            ])
            .kind(),
            ErrorKind::Config
        );
        assert_eq!(
            parse_err(&["net", "status", "--net-up"]).kind(),
            ErrorKind::Config
        );
        assert_eq!(parse_err(&["push", "--wat"]).kind(), ErrorKind::Config);
    }

    #[test]
    fn config_init_dispatch_reports_created_and_existing() {
        let root =
            std::env::temp_dir().join(format!("linkslot-cli-{}", crate::util::unique_suffix()));
        std::fs::create_dir_all(&root).unwrap();
        let args: Vec<OsString> = ["config", "init", "--root"]
            .iter()
            .map(OsString::from)
            .chain(std::iter::once(OsString::from(root.as_os_str())))
            .collect();
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        let code = execute_os(&args, &mut out, &mut err);
        assert_eq!(code, 0);
        let text = String::from_utf8(std::mem::take(&mut out)).unwrap();
        assert!(text.contains("LINKSLOT_ACTION=config"));
        assert!(text.contains("LINKSLOT_RESULT=ok"));
        assert!(text.contains("LINKSLOT_ERROR=none"));

        out.clear();
        let code = execute_os(&args, &mut out, &mut err);
        assert_eq!(code, 0);
        let text = String::from_utf8(std::mem::take(&mut out)).unwrap();
        assert!(text.contains("LINKSLOT_RESULT=noop"));
        assert!(text.contains("LINKSLOT_DETAIL=配置已存在"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn config_errors_exit_3_with_contract_block() {
        let root =
            std::env::temp_dir().join(format!("linkslot-cli-{}", crate::util::unique_suffix()));
        std::fs::create_dir_all(&root).unwrap();
        let args: Vec<String> = vec![
            "push".to_string(),
            "--platform".to_string(),
            "GBA".to_string(),
            "--emulator".to_string(),
            "mgba".to_string(),
            "--game".to_string(),
            "合金弹头".to_string(),
            "--root".to_string(),
            root.to_string_lossy().to_string(),
        ];
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        let code = execute(&args, &mut out, &mut err);
        assert_eq!(code, 3);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("LINKSLOT_ACTION=push"));
        assert!(text.contains("LINKSLOT_RESULT=error"));
        assert!(text.contains("LINKSLOT_ERROR=config"));
        assert!(text.contains("config init"));
        let _ = std::fs::remove_dir_all(&root);
    }

    // ---- v0.0.10 per-unit sync options -----------------------------------

    #[test]
    fn parses_only_state_and_sav() {
        let parsed = parse_ok(&[
            "sync",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--only",
            "state",
        ]);
        assert_eq!(parsed.only, Some(Kind::State));
        let parsed = parse_ok(&[
            "sync",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--only",
            "sav",
        ]);
        assert_eq!(parsed.only, Some(Kind::Sav));

        assert_eq!(
            parse_err(&["sync", "--platform", "GBA", "--only", "cheats"]).kind(),
            ErrorKind::Config
        );
        // `--only` is sync-only.
        assert_eq!(
            parse_err(&[
                "push",
                "--platform",
                "GBA",
                "--emulator",
                "mgba",
                "--game",
                "g",
                "--only",
                "state"
            ])
            .kind(),
            ErrorKind::Config
        );
    }

    #[test]
    fn parses_resolve_bare_and_per_unit() {
        let parsed = parse_ok(&[
            "sync",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--resolve",
            "upload",
        ]);
        assert_eq!(
            parsed.resolve,
            Some(ResolveSpec::all(crate::output::Direction::Upload))
        );

        let parsed = parse_ok(&[
            "sync",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--resolve",
            "state=upload,sav=download",
        ]);
        assert_eq!(
            parsed.resolve,
            Some(ResolveSpec {
                state: Some(crate::output::Direction::Upload),
                sav: Some(crate::output::Direction::Download),
            })
        );

        let parsed = parse_ok(&[
            "sync",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--resolve",
            "sav=download",
        ]);
        assert_eq!(
            parsed.resolve,
            Some(ResolveSpec {
                state: None,
                sav: Some(crate::output::Direction::Download),
            })
        );

        for bad in [
            "state=sideways",
            "cheats=upload",
            "state=upload,state=download",
            "state=upload,sav=upload,sav=download",
            "state",
        ] {
            assert_eq!(
                parse_resolve_spec(bad).unwrap_err().kind(),
                ErrorKind::Config,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn parses_expect_single_and_both() {
        let parsed = parse_ok(&[
            "sync",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--expect",
            "state=12",
        ]);
        assert_eq!(
            parsed.expect,
            ExpectedVersions {
                state: Some(12),
                sav: None,
            }
        );

        let parsed = parse_ok(&[
            "sync",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--expect",
            "state=12,sav=7",
        ]);
        assert_eq!(
            parsed.expect,
            ExpectedVersions {
                state: Some(12),
                sav: Some(7),
            }
        );

        for bad in ["12", "state=0", "state=x", "state=1,state=2", "cheats=1"] {
            assert_eq!(
                parse_expect_versions(bad).unwrap_err().kind(),
                ErrorKind::Config,
                "{bad:?}"
            );
        }
        // `--expect` is sync-only.
        assert_eq!(
            parse_err(&[
                "pull",
                "--platform",
                "GBA",
                "--emulator",
                "mgba",
                "--game",
                "g",
                "--expect",
                "state=1"
            ])
            .kind(),
            ErrorKind::Config
        );
    }

    #[test]
    fn bad_game_name_is_config_error() {
        let args = vec![
            "push".to_string(),
            "--platform".to_string(),
            "GBA".to_string(),
            "--emulator".to_string(),
            "mgba".to_string(),
            "--game".to_string(),
            "a/b".to_string(),
        ];
        let err = parse(&args).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config);
    }

    // --rom / ROM discovery -------------------------------------------------

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "linkslot-cli-{tag}-{}",
            crate::util::unique_suffix()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_rom(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn unit_args(root: &Path, game: &str, rom: Option<PathBuf>) -> ParsedArgs {
        ParsedArgs {
            command: Command::Push,
            root: root.to_path_buf(),
            explicit_root: true,
            config: None,
            rom,
            unit: Some(Unit::new("GBA", "mgba", game).unwrap()),
            json: false,
            config_patch: crate::config::ConfigPatch::default(),
            password_stdin: false,
            dry_run: false,
            offline: false,
            force: false,
            full: false,
            net_up: false,
            verbose: false,
            timeout: None,
            resolve: None,
            only: None,
            expect: ExpectedVersions::default(),
        }
    }

    #[test]
    fn parses_rom_only_for_unit_commands() {
        let parsed = parse_ok(&[
            "push",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "g",
            "--rom",
            "D:\\roms\\g.gba",
        ]);
        assert_eq!(parsed.rom, Some(PathBuf::from("D:\\roms\\g.gba")));
        assert_eq!(
            parse_ok(&[
                "status",
                "--platform",
                "GBA",
                "--emulator",
                "mgba",
                "--game",
                "g",
                "--rom",
                "/roms/g.gba",
            ])
            .rom,
            Some(PathBuf::from("/roms/g.gba"))
        );
        // `--rom` belongs to the unit commands only.
        for args in [
            vec!["net", "status", "--rom", "x.gba"],
            vec!["net", "up", "--rom", "x.gba"],
            vec!["config", "init", "--rom", "x.gba"],
        ] {
            assert_eq!(parse_err(&args).kind(), ErrorKind::Config, "{args:?}");
        }
        // Missing value is a config error too.
        assert_eq!(
            parse_err(&["push", "--platform", "GBA", "--rom"]).kind(),
            ErrorKind::Config
        );
        assert_eq!(parse_ok(&["--help"]).rom, None);
    }

    #[test]
    fn explicit_rom_hashes_the_given_file() {
        let dir = temp_root("rom-explicit");
        let root = dir.join("sd");
        let rom = write_rom(&dir, "elsewhere/custom.gba", b"explicit-rom-bytes");
        let parsed = unit_args(&root, "合金弹头", Some(rom.clone()));
        let unit = require_unit(&parsed).unwrap();
        let expected = hash::sha256_file(&rom).unwrap();
        assert_eq!(unit.rom_sha256.as_deref(), Some(expected.as_str()));
        // Local directory keeps the game name.
        assert_eq!(unit.local_dir(&root), root.join("States/GBA/mgba/合金弹头"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_discovers_the_unique_matching_rom() {
        let dir = temp_root("rom-auto");
        let root = dir.join("sd");
        let rom = write_rom(
            &root,
            "Games/GBA/sub folder/合金弹头.gba",
            b"auto-rom-bytes",
        );
        let parsed = unit_args(&root, "合金弹头", None);
        let unit = require_unit(&parsed).unwrap();
        assert_eq!(
            unit.rom_sha256.as_deref(),
            Some(hash::sha256_file(&rom).unwrap().as_str())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_rom_is_a_config_error_that_suggests_rom_flag() {
        let dir = temp_root("rom-missing");
        let root = dir.join("sd");
        std::fs::create_dir_all(root.join("Games/GBA")).unwrap();
        let err = require_unit(&unit_args(&root, "合金弹头", None)).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains("未找到"), "{}", err.message());
        assert!(err.message().contains("--rom"), "{}", err.message());
        // A ROM with the wrong extension is ignored as well.
        write_rom(&root, "Games/GBA/合金弹头.gb", b"wrong-ext");
        assert!(require_unit(&unit_args(&root, "合金弹头", None)).is_err());
        // Hidden directories are skipped like the Slot library scan.
        write_rom(&root, "Games/GBA/.trash/合金弹头.gba", b"hidden");
        assert!(require_unit(&unit_args(&root, "合金弹头", None)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_roms_are_a_config_error_listing_candidates() {
        let dir = temp_root("rom-duplicate");
        let root = dir.join("sd");
        write_rom(&root, "Games/GBA/main/合金弹头.gba", b"one");
        write_rom(&root, "Games/GBA/sub/合金弹头.gba", b"two");
        let err = require_unit(&unit_args(&root, "合金弹头", None)).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Config);
        assert!(err.message().contains("找到 2 个"), "{}", err.message());
        assert!(err.message().contains("main"), "{}", err.message());
        assert!(err.message().contains("sub"), "{}", err.message());
        assert!(err.message().contains("--rom"), "{}", err.message());
        // The same stem with both GB extensions is ambiguous for GB too.
        write_rom(&root, "Games/GB/Tetris.gb", b"gb");
        write_rom(&root, "Games/GB/Tetris.gbC", b"gbc");
        let err = discover_rom(&root, "GB", "Tetris").unwrap_err();
        assert!(err.message().contains("找到 2 个"), "{}", err.message());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovery_matches_platform_extensions_case_insensitively() {
        let dir = temp_root("rom-ext");
        let root = dir.join("sd");
        let gba = write_rom(&root, "Games/GBA/Game.GBA", b"gba");
        assert_eq!(discover_rom(&root, "GBA", "Game").unwrap(), gba);
        let gb = write_rom(&root, "Games/GB/Tetris.GB", b"gb");
        assert_eq!(discover_rom(&root, "GB", "Tetris").unwrap(), gb);
        let gbc = write_rom(&root, "Games/GBC/Colour.gbC", b"gbc");
        assert_eq!(discover_rom(&root, "GBC", "Colour").unwrap(), gbc);
        // GBA does not accept .gb, GB/GBC do not accept .gba.
        write_rom(&root, "Games/GBA/OnlyGb.gb", b"gb");
        assert!(discover_rom(&root, "GBA", "OnlyGb").is_err());
        write_rom(&root, "Games/GB/OnlyGba.gba", b"gba");
        assert!(discover_rom(&root, "GB", "OnlyGba").is_err());
        // Stem comparison is exact (case-sensitive).
        write_rom(&root, "Games/GBA/Case.gba", b"case");
        assert!(discover_rom(&root, "GBA", "case").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Famicom shelf is `.nes` and nothing else. Without this row a
    /// `--platform FC` sync would look for `.gb/.gbc` (the old catch-all), find
    /// nothing, and report extensions the machine does not even take.
    #[test]
    fn the_famicom_shelf_is_nintendo_entertainment_system_files() {
        let dir = temp_root("rom-ext-fc");
        let root = dir.join("sd");
        let nes = write_rom(&root, "Games/FC/Mario.NES", b"nes");
        assert_eq!(rom_extensions("FC"), ["nes"]);
        assert_eq!(discover_rom(&root, "FC", "Mario").unwrap(), nes);

        // A Game Boy cart in the Famicom folder is not an FC cart.
        write_rom(&root, "Games/FC/Tetris.gb", b"gb");
        assert!(discover_rom(&root, "FC", "Tetris").is_err());
        // And the Famicom's extension does not leak into the handhelds.
        write_rom(&root, "Games/GB/Mario.nes", b"nes");
        assert!(discover_rom(&root, "GB", "Mario").is_err());
        // A platform the table does not know finds nothing rather than
        // borrowing another machine's extensions.
        assert!(rom_extensions("NES").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Mega Drive shelf has all four MD spellings; without this row a
    /// `--platform MD` sync looks for no extension at all and reports a
    /// missing ROM even though the card has one.
    #[test]
    fn the_mega_drive_shelf_has_its_own_extensions() {
        let dir = temp_root("rom-ext-md");
        let root = dir.join("sd");
        let md = write_rom(&root, "Games/MD/Sonic.md", b"md");
        assert_eq!(rom_extensions("MD"), ["md", "gen", "smd", "bin"]);
        assert_eq!(discover_rom(&root, "MD", "Sonic").unwrap(), md);

        write_rom(&root, "Games/MD/Streets.bin", b"bin");
        assert_eq!(
            discover_rom(&root, "MD", "Streets").unwrap(),
            root.join("Games/MD/Streets.bin")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_rom_is_a_file_error_with_exit_code_4() {
        let dir = temp_root("rom-unreadable");
        let root = dir.join("sd");
        let missing = dir.join("nope.gba");
        let err = require_unit(&unit_args(&root, "合金弹头", Some(missing))).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Fs);
        assert_eq!(err.kind().exit_code(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
