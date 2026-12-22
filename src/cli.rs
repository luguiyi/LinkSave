//! Hand-written CLI parser and command dispatch.
//!
//! Argv is passed directly (never through a shell) so Chinese game names and
//! spaces are safe. Commands:
//!
//! ```text
//! linksave sync   --platform GBA --emulator mgba --game "合金弹头" [--rom ROM] [--resolve upload|download] [--full]
//! linksave push   --platform GBA --emulator mgba --game "合金弹头" [--rom ROM] [--force] [--full]
//! linksave pull   --platform GBA --emulator mgba --game "合金弹头" [--rom ROM] [--force] [--full]
//! linksave status --platform GBA --emulator mgba --game "合金弹头" [--rom ROM]
//! linksave verify --platform GBA --emulator mgba --game "合金弹头" [--rom ROM] [--only state|sav] [--json]
//! linksave history --platform GBA --emulator mgba --game "合金弹头" [--rom ROM] [--only state|sav] [--json]
//! linksave restore --platform GBA --emulator mgba --game "合金弹头" --snapshot <目录名> [--only state|sav] [--json]
//! linksave conflicts export --platform GBA --emulator mgba --game "合金弹头" --out <恢复包.tar> [--only state|sav] [--json]
//! linksave resolve --platform GBA --emulator mgba --game "合金弹头" --rom ROM [--json]
//! ```
//!
//! The sync unit is identified by the full-file SHA-256 of the ROM. `--rom`
//! names it explicitly; when omitted the CLI looks for the unique ROM whose
//! stem matches `--game` under `<root>/<games-root>/<platform>/` (recursively,
//! platform extension, case-insensitive) and reports a configuration error
//! when there is none or more than one.
//!
//! Common options: `--root DIR` (else `LINKSAVE_ROOT`, else `SLOT_ROOT`, else
//! `/mnt/sdcard`), `--config FILE`, `--data-dir DIR`, `--log-file FILE`,
//! `--log-level LEVEL`, `--user-agent STRING`, `--verbose`.

use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use crate::config::{self, Config};
use crate::error::{ErrorKind, LinkError, Result};
use crate::output::{LogSettings, Outcome, Reporter};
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
linksave verify  --platform GBA --emulator mgba --game <游戏名> [--rom <ROM 路径>] [--only <unit>] [--json] [--verbose]
linksave history --platform GBA --emulator mgba --game <游戏名> [--rom <ROM 路径>] [--only <unit>] [--json] [--verbose]
linksave restore --platform GBA --emulator mgba --game <游戏名> --snapshot <云端历史/冲突备份目录名> [--only <unit>] [--json] [--verbose]
linksave restore ... --local   从本机冲突副本恢复：.conflict.*.sav 电池档或 .conflict.* 即时存档目录
linksave conflicts export --platform GBA --emulator mgba --game <游戏名> --out <恢复包.tar> [--only <unit>] [--json] [--verbose]
  linksave sync    --platform GBA --emulator mgba --game <游戏名> [--rom <ROM 路径>] [--only <unit>] [--resolve upload|download|state=upload,sav=download] [--expect state=12,sav=7] [--full] [--json] [--verbose]
  linksave push    --platform GBA --emulator mgba --game <游戏名> [--rom <ROM 路径>] [--only <unit>] [--force] [--full] [--json] [--verbose]
  linksave pull    --platform GBA --emulator mgba --game <游戏名> [--rom <ROM 路径>] [--only <unit>] [--force] [--full] [--json] [--verbose]
  linksave config init [--force] [--json] [--verbose]
  linksave config show [--json]
  linksave cache query [--json]
  linksave migrate [--dry-run] [--json]
  linksave config set [--url U] [--user U] [--password-stdin] [--remote-root R]
                     [--kind webdav|http|s3] [--app A] [--ca-cert F] [--insecure]
                     [--bucket B] [--region R] [--access-key K]
                     [--secret-key-stdin] [--session-token-stdin]
                     [--path-style auto|on|off]
                     [--active ID] [--timeout-secs N] [--retries N]
                     [--default-profile P] [--profile-path F] [--device-id ID]
                     [--identity-user-agent UA] [--config-log-file F] [--config-log-level L]
  linksave profile show [--json]
  linksave profile validate [文件] [--json]
  linksave remote batch < ops.ndjson     （扩展用：NDJSON 批量远程读写）
  linksave lan host [--listen IP:PORT | --port PORT] [--name NAME] [--app APP]
                    [--pair-window SECS] [--pair-once] [--max-body BYTES]
                    [--timeout SECS] [--no-mdns] [--allow-public-source]
                    [--no-self-enroll] [--idle-exit SECS] [--json]
  linksave lan join (--uri linksave-lan://... | --addr IP:PORT --code CODE)
                    [--storage-id ID] [--name NAME] [--device-name NAME]
                    [--activate] [--replace] [--json]
  linksave lan discover [--timeout SECS] [--json]
  linksave lan devices [--json]
  linksave lan revoke <DEVICE_ID> [--json]
  linksave lan reset --force [--json]
  linksave version [--json]

通用参数：
  --root <目录>    存档根目录（缺省读 LINKSAVE_ROOT，再读 SLOT_ROOT，再缺省 /mnt/sdcard）
  --config <文件>  配置文件路径（缺省 <data-dir>/Config/config.toml）
  --storage <id>   使用配置中的指定同步方式 id；缺省用 active（默认 webdav）
  --profile <名|文件> 前端 profile（generic|linkslot|JSON 文件）；缺省 generic；
                    也可用环境变量 LINKSAVE_PROFILE；见 docs/PROTOCOL.md
  --emulator <核心>  后端核心 id；state scope=core（默认）时必填；scope=none/label
                    可省略（私有模式允许没有 core；共享模式仍需要）
  --core-build <标识>  核心构建/版本兼容标识（如 linkSlot 的 commit+patch 构建戳）；
                    传了它 = 共享模式：同标识的调用方共用一条云端即时存档 lane
  --caller <标识>      调用方标识，用于私有模式；不传 --core-build 时默认
                    <profile>：同一前端的多台设备共用一条私有 lane
  --scope <槽位>     state 槽位名；profile 的 units.state.scope=label 时必填
  --data-dir <目录> 私有数据目录（配置/缓存/锁/工作区/设备号/日志）；
                    缺省 <root>/linksave；相对路径按 <root> 解析
  --log-file <文件> 诊断日志文件；缺省 <data-dir>/Logs/linksave.log；
                    相对路径按 <root> 解析；none/off/- 关闭文件日志
  --log-level <级别> error|warn|info|debug；缺省读 <data-dir>/Config/log_level.txt
  --user-agent <串> WebDAV 请求的 User-Agent；缺省 linksave/<版本>；也可用 LINKSAVE_USER_AGENT
  --models-file <文件>  自定义机种/核心表（JSON），覆盖内置表；见 docs/PROTOCOL.md
                    （与 --profile 同时出现时忽略；profile 优先）
                    也可用环境变量 LINKSAVE_MODELS_FILE
  --layout <linkslot|generic|文件>  本地布局根目录（legacy；默认 profile 为 generic）；JSON 文件可覆盖
                    也可用环境变量 LINKSAVE_LAYOUT
  --rom <文件>     指定游戏 ROM 文件（按全文件 SHA-256 识别游戏）；省略时在 <root>/<games-root>/<平台>/ 下自动查找与 --game 同名的唯一 ROM
  --rom-sha256 <HEX>  直接给出 ROM 的 SHA-256（前端已有 identity 时跳过全文哈希）；与 --rom 互斥
  --json           stdout 输出 NDJSON（事件 + 一条 result），人类可读文本仍走 stderr
--offline        仅 status：只读本地缓存，不联网
--snapshot <名称> restore：要恢复的云端 .linksave-history.* 或 .conflict.* 备份目录名
--local          restore：恢复本机 .conflict.*.sav 或 .conflict.* 即时存档冲突副本（均先校验清单/字节）
--out <文件>     conflicts export：输出本机冲突恢复包 .tar（供 Web“历史与恢复”上传查看/恢复为云端新版本）
  --verbose        输出详细步骤到 stderr，并写入日志文件（默认 <data-dir>/Logs/linksave.log）
  --resolve <方向>  sync 冲突时强制覆盖：upload=覆盖云端，download=覆盖本地；也可按单元指定 state=...,sav=...（覆盖前自动备份被覆盖方；bare 方向也作用于附加 unit）
  --only <单元>     sync/push/pull 只处理指定单元：state/sav 或 profile 声明的附加 unit
  --expect <版本>   sync 提交时校验云端版本：state=<n>,sav=<n>；云端已变化则中止（changed-since）
  --force          push/pull：强制覆盖（先备份被覆盖方）；config init：覆盖已有配置；sync 不支持
  --full           push/pull：忽略“已是最新”，整单元全量重传/重下（修复被外部改动的文件）；sync：需要传输时忽略差量

退出码：0 成功或无更新；1 网络/WebDAV；2 冲突（sync 未带 --resolve）；3 配置；4 本地文件或校验。
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Sync,
    Push,
    Pull,
    Status,
    /// `verify`: re-download and hash every file in the cloud active units.
    Verify,
    /// `history`: list verified cloud history/conflict backups for a unit.
    History,
    /// `restore`: publish a verified cloud backup directory as a new version.
    Restore,
    /// `conflicts export`: package complete local `.conflict.*` copies as a TAR.
    ConflictsExport,
    Resolve,
    /// `remote batch`: NDJSON cloud I/O for extension binaries.
    RemoteBatch,
    ConfigInit,
    /// `config show`: read-only view of the configured storages.
    ConfigShow,
    /// `cache query`: read the local sync caches for a UI.
    CacheQuery,
    /// `config set`: comment-preserving edits of `config.toml`.
    ConfigSet,
    /// `migrate`: rename layout-1 battery files to layout 2.
    Migrate,
    /// `profile show`: print the effective frontend profile.
    ProfileShow,
    /// `profile validate`: parse and validate a profile file.
    ProfileValidate,
    LanHost,
    LanJoin,
    LanDiscover,
    LanDevices,
    LanRevoke,
    LanReset,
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
    /// `--storage <id>`: use one configured sync method instead of `active`.
    storage: Option<String>,
    /// `--profile <name|file>` (also `LINKSAVE_PROFILE`).
    profile: Option<String>,
    /// Positional file for `profile validate <file>`.
    profile_file: Option<PathBuf>,
    /// `--data-dir`: relocate the private namespace (config/cache/lock/work/logs).
    data_dir: Option<PathBuf>,
    /// `--log-file`: explicit log path; `none`/`off`/`-` disables the file sink.
    log_file: Option<String>,
    /// `--log-level`: explicit level; falls back to env and the legacy level file.
    log_level: Option<crate::output::LogLevel>,
    /// `--user-agent`: WebDAV User-Agent; falls back to `LINKSAVE_USER_AGENT`.
    user_agent: Option<String>,
    /// Explicit `--rom <path>`; `None` means "discover it under `<root>/Games`".
    rom: Option<PathBuf>,
    /// `--rom-sha256 <hex>`: trusted identity supplied by the frontend.
    rom_sha256: Option<String>,
    /// `--caller <id>`: private save-state lane identity.
    caller: Option<String>,
    /// `--snapshot <name>`: cloud history/conflict backup directory for restore.
    snapshot: Option<String>,
    /// `--local`: restore a local battery-save `.conflict.*.sav` copy.
    restore_local: bool,
    /// `--out <file>`: output archive for `conflicts export`.
    out: Option<PathBuf>,
    unit: Option<Unit>,

    /// `--json`: stdout is newline-delimited JSON (see `output`).
    /// `config set` patch (empty for other commands).
    config_patch: crate::config::ConfigPatch,
    /// `config set --password-stdin`.
    password_stdin: bool,
    /// `config set --secret-key-stdin`.
    secret_key_stdin: bool,
    /// `config set --session-token-stdin`.
    session_token_stdin: bool,
    /// `migrate --dry-run`.
    dry_run: bool,
    /// `lan` subcommand options (parsed for every build; feature-gated at dispatch).
    lan: LanArgs,
    json: bool,
    /// `--offline`: `status` reads only the local cache, never the network.
    offline: bool,
    force: bool,
    full: bool,
    verbose: bool,
    resolve: Option<ResolveSpec>,
    only: Option<Kind>,
    expect: ExpectedVersions,
}

#[derive(Clone, Debug, Default)]
struct LanArgs {
    listen: Option<String>,
    port: Option<u16>,
    name: Option<String>,
    app: Option<String>,
    pair_window: Option<u64>,
    pair_once: bool,
    max_body: Option<u64>,
    timeout: Option<u64>,
    no_mdns: bool,
    allow_public_source: bool,
    no_self_enroll: bool,
    idle_exit: Option<u64>,
    uri: Option<String>,
    addr: Option<String>,
    code: Option<String>,
    storage_id: Option<String>,
    device_name: Option<String>,
    activate: bool,
    replace: bool,
    device_id: Option<String>,
}

impl LanArgs {
    fn touched(&self) -> bool {
        self.listen.is_some()
            || self.port.is_some()
            || self.name.is_some()
            || self.app.is_some()
            || self.pair_window.is_some()
            || self.pair_once
            || self.max_body.is_some()
            || self.timeout.is_some()
            || self.no_mdns
            || self.allow_public_source
            || self.no_self_enroll
            || self.idle_exit.is_some()
            || self.uri.is_some()
            || self.addr.is_some()
            || self.code.is_some()
            || self.storage_id.is_some()
            || self.device_name.is_some()
            || self.activate
            || self.replace
            || self.device_id.is_some()
    }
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

/// Install (or clear) the per-run overrides from raw argv: `--profile`,
/// `--models-file` and `--layout`.
///
/// Runs before parsing because parsing validates the unit and computes paths.
/// `LINKSAVE_PROFILE` / `LINKSAVE_MODELS_FILE` / `LINKSAVE_LAYOUT` are the
/// environment fallbacks so a wrapper script can configure the card layout
/// without rewriting every argv.
///
/// A profile replaces the legacy model/layout overrides: when one is active
/// (flag or environment), `--models-file`/`--layout` are ignored. Plain
/// `profile validate` is special-cased so it can report a bad profile itself
/// instead of failing during the pre-parse install.
fn install_overrides_from_args(args: &[String]) -> Result<()> {
    crate::profile::clear();
    let validating = args.first().map(String::as_str) == Some("profile")
        && args.get(1).map(String::as_str) == Some("validate");
    if validating {
        return Ok(());
    }

    let mut profile_spec: Option<String> = None;
    let mut models_path: Option<String> = None;
    let mut layout_spec: Option<String> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--profile" => {
                profile_spec = Some(
                    iter.next()
                        .ok_or_else(|| LinkError::config("--profile 需要一个值"))?
                        .clone(),
                );
            }
            "--models-file" => {
                models_path = Some(
                    iter.next()
                        .ok_or_else(|| LinkError::config("--models-file 需要一个值"))?
                        .clone(),
                );
            }
            "--layout" => {
                layout_spec = Some(
                    iter.next()
                        .ok_or_else(|| LinkError::config("--layout 需要一个值"))?
                        .clone(),
                );
            }
            _ => {}
        }
    }
    let explicit_profile = profile_spec.or_else(|| std::env::var("LINKSAVE_PROFILE").ok());
    if let Some(spec) = explicit_profile {
        // The profile also installs the local roots/state layout.
        crate::profile::install(crate::profile::Profile::load(&spec)?);
        crate::model::custom::clear();
        return Ok(());
    }

    let models_path = models_path.or_else(|| std::env::var("LINKSAVE_MODELS_FILE").ok());
    let layout_spec = layout_spec.or_else(|| std::env::var("LINKSAVE_LAYOUT").ok());
    if models_path.is_none() && layout_spec.is_none() {
        if let Some(spec) = config_profile_spec(args) {
            crate::profile::install(crate::profile::Profile::load(&spec)?);
            crate::model::custom::clear();
            return Ok(());
        }
        // Neutral default: a plain single-file frontend. A linkSlot card must
        // pass `--profile linkslot` (or set `[profile] default`/data-dir).
        crate::profile::install(crate::profile::LoadedProfile {
            profile: crate::profile::builtin("generic").expect("generic is a builtin profile"),
            source: "builtin:generic".to_string(),
        });
        return Ok(());
    }
    // Transitional aliases (`--models-file`/`--layout`) keep the legacy table
    // behavior and take precedence over a config default profile.
    match models_path {
        Some(path) => {
            let models = crate::model::custom::CustomModels::load(std::path::Path::new(&path))?;
            crate::model::custom::install(models);
        }
        None => crate::model::custom::clear(),
    }
    match layout_spec {
        Some(spec) => crate::layout::install(crate::layout::resolve(&spec)?),
        None => crate::layout::reset(),
    }
    Ok(())
}

/// First value of `flag` in the raw argv (the parser will validate it later).
fn raw_arg_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter.next().map(String::as_str);
        }
    }
    None
}

/// Config path implied by raw argv/environment, before the full parse.
fn raw_config_path(args: &[String]) -> PathBuf {
    if let Some(path) = raw_arg_value(args, "--config") {
        return PathBuf::from(path);
    }
    let root = raw_arg_value(args, "--root")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LINKSAVE_ROOT").map(PathBuf::from))
        .or_else(|| std::env::var_os("SLOT_ROOT").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_ROOT));
    let data_dir = raw_arg_value(args, "--data-dir").map_or_else(
        || root.join(crate::paths::DEFAULT_DATA_DIR),
        |value| {
            let path = PathBuf::from(value);
            if path.is_absolute() {
                path
            } else {
                root.join(path)
            }
        },
    );
    data_dir.join("Config/config.toml")
}

/// `[profile] default`/`path` from the config file, for the pre-parse install.
fn config_profile_spec(args: &[String]) -> Option<String> {
    let config_path = raw_config_path(args);
    let sections = crate::config::read_sections(Path::new(DEFAULT_ROOT), Some(&config_path));
    let config_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
    sections.profile_spec(config_dir)
}

/// Same lookup for a parsed invocation (`profile validate` needs it).
fn parsed_config_profile_spec(parsed: &ParsedArgs) -> Option<String> {
    let config_path = parsed
        .config
        .clone()
        .unwrap_or_else(|| crate::paths::config_file(&parsed.root));
    let sections = crate::config::read_sections(&parsed.root, Some(&config_path));
    let config_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
    sections.profile_spec(config_dir)
}

/// Like [`execute`], with an explicit stdin (used by `remote batch`).
pub fn execute_with_input(
    args: &[String],
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    // Per-invocation state starts from the defaults: `--data-dir`,
    // `--user-agent`, `--models-file` and `--layout` never leak from a previous
    // call on the same thread.
    crate::paths::install(None);
    crate::identity::install(None);
    crate::identity::install_config_user_agent(None);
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
    // Everything after this point (config, cache, lock, work, device id, logs,
    // identity) resolves through the injection points, so install before
    // dispatch.
    crate::paths::install(parsed.data_dir.clone());
    crate::identity::install(parsed.user_agent.clone());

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
                    "features": crate::output::features(),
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
    // Log file/level: CLI flag > environment > `[log]` config > legacy
    // defaults. Resolved before the reporter so even a bad `LINKSAVE_LOG_LEVEL`
    // is reported normally.
    let log_sections = crate::config::read_sections(&parsed.root, parsed.config.as_deref());
    let log = match LogSettings::resolve(
        &parsed.root,
        &log_sections,
        parsed.log_file.as_deref(),
        parsed.log_level,
    ) {
        Ok(log) => log,
        Err(error) => {
            let mut rep =
                Reporter::new(&parsed.root, parsed.verbose, out, err).with_json(parsed.json);
            let outcome = Outcome::error(action_for(parsed.command), &error, None, None);
            rep.finish(&outcome);
            return outcome.exit_code();
        }
    };
    // `remote batch` owns stdout as NDJSON: it must not go through the
    // reporter's final `LINKSLOT_*` block.
    if parsed.command == Command::RemoteBatch {
        return run_remote_batch(parsed, input, out, err, log);
    }
    let mut rep = Reporter::new_with_log(log, parsed.verbose, out, err).with_json(parsed.json);
    let action = action_for(parsed.command);
    let outcome = match parsed.command {
        Command::ConfigInit => run_config_init(parsed),
        Command::ConfigShow => run_config_show(parsed),
        Command::CacheQuery => run_cache_query(parsed),
        Command::ConfigSet => run_config_set(parsed, input),
        Command::Migrate => run_migrate(parsed, &mut rep),
        Command::ProfileShow | Command::ProfileValidate => run_profile(parsed),
        Command::Resolve => run_resolve(parsed, &mut rep),
        Command::LanHost
        | Command::LanJoin
        | Command::LanDiscover
        | Command::LanDevices
        | Command::LanRevoke
        | Command::LanReset => run_lan(parsed, action, &mut rep),
        Command::RemoteBatch => unreachable!("handled before the reporter"),
        Command::Push
        | Command::Pull
        | Command::Status
        | Command::Sync
        | Command::Verify
        | Command::History
        | Command::Restore
        | Command::ConflictsExport => run_unit(parsed, action, &mut rep),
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
        Command::Verify => "verify",
        Command::History => "history",
        Command::Restore => "restore",
        Command::ConflictsExport => "conflicts",
        Command::Resolve => "resolve",
        Command::RemoteBatch => "remote",
        Command::ConfigInit => "config",
        Command::ConfigShow => "config",
        Command::CacheQuery => "cache",
        Command::ConfigSet => "config",
        Command::Migrate => "migrate",
        Command::ProfileShow | Command::ProfileValidate => "profile",
        Command::LanHost => "lan.host",
        Command::LanJoin => "lan.join",
        Command::LanDiscover => "lan.discover",
        Command::LanDevices => "lan.devices",
        Command::LanRevoke => "lan.revoke",
        Command::LanReset => "lan.reset",
        Command::Help | Command::Version => "config",
    }
}

fn load_config(parsed: &ParsedArgs) -> Result<Config> {
    let config = Config::load(&parsed.root, parsed.config.as_deref())?;
    match parsed.storage.as_deref() {
        Some(id) => config.with_active_storage(id),
        None => Ok(config),
    }
}

/// Build the fully identified unit, computing the ROM SHA-256 that names it in
/// the cloud. `--rom` wins; otherwise the ROM is auto-discovered from
/// `<root>/Games/<platform>/`.
fn require_unit(parsed: &ParsedArgs) -> Result<Unit> {
    let unit = parsed
        .unit
        .clone()
        .ok_or_else(|| LinkError::config("缺少 --platform/--emulator/--game 参数"))?;
    let digest = match &parsed.rom_sha256 {
        Some(digest) => {
            if parsed.rom.is_some() {
                return Err(LinkError::config(
                    "--rom 与 --rom-sha256 只能二选一（身份来源必须唯一）",
                ));
            }
            digest.clone()
        }
        None => require_rom_digest(parsed, &unit.platform, &unit.game)?,
    };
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
    crate::hashcache::rom_digest(&parsed.root, &rom)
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
    if let Some(extensions) = crate::profile::rom_extensions(platform) {
        return extensions;
    }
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
    let stdin_secrets = [
        parsed.password_stdin,
        parsed.secret_key_stdin,
        parsed.session_token_stdin,
    ]
    .into_iter()
    .filter(|flag| *flag)
    .count();
    if stdin_secrets > 1 {
        return Outcome::error(
            "config",
            &LinkError::config(
                "--password-stdin、--secret-key-stdin、--session-token-stdin 一次只能使用一个",
            ),
            None,
            None,
        );
    }
    if stdin_secrets == 1 {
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
            let flag = if parsed.password_stdin {
                "--password-stdin"
            } else if parsed.secret_key_stdin {
                "--secret-key-stdin"
            } else {
                "--session-token-stdin"
            };
            return Outcome::error(
                "config",
                &LinkError::config(format!("{flag} 读到空内容")),
                None,
                None,
            );
        }
        if parsed.password_stdin {
            patch.password = Some(secret);
        } else if parsed.secret_key_stdin {
            patch.s3_secret_key = Some(secret);
        } else {
            patch.s3_session_token = Some(secret);
        }
    }
    if patch.is_empty() {
        return Outcome::error(
            "config",
            &LinkError::config(
                "config set 至少指定一项（--url/--user/--password-stdin/--remote-root/--kind/--bucket/--region/--access-key/--secret-key-stdin/--session-token-stdin/--path-style/--app/--ca-cert/--insecure/--active/--timeout-secs/--retries/--default-profile/--profile-path/--device-id/--identity-user-agent/--config-log-file/--config-log-level）",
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
        kind: config.active_storage_kind().to_string(),
        target_id: config.target_id(),
    };
    let dir = crate::cache::cache_dir_for(&parsed.root, &remote);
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
                let core = cached
                    .state_format
                    .as_ref()
                    .map(|format| format.core.clone())
                    .filter(|core| !core.is_empty())
                    .or_else(|| {
                        if cached.state_format.is_none() {
                            cached.core.clone()
                        } else {
                            None
                        }
                    });
                let core_build = cached
                    .state_format
                    .as_ref()
                    .and_then(|format| format.build().map(str::to_string));
                let caller = cached
                    .state_format
                    .as_ref()
                    .and_then(|format| format.caller().map(str::to_string));
                let state_mode = cached.state_format.as_ref().map(|format| {
                    if format.is_private() {
                        "private"
                    } else {
                        "shared"
                    }
                });
                let state_format = cached.state_format.as_ref().map(|format| format.as_json());
                units.push(serde_json::json!({
                    "platform": cached.unit.platform,
                    "game": cached.unit.game,
                    "rom_sha256": cached.unit.rom_sha256,
                    "kind": cached.kind.as_str(),
                    "core": core,
                    "core_build": core_build,
                    "caller": caller,
                    "state_mode": state_mode,
                    "scope": cached.core,
                    "state_format": state_format,
                    "version": cached.version,
                    "synced_at": cached.synced_at,
                    "remote_match": cached.remote_matches(&remote),
                    "target_id": cached.remote.target_id,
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
                "app": storage.app,
                "url": storage.url,
                "remote_root": storage.remote_root,
                "username": storage.username,
                "password_set": !storage.password.is_empty(),
                "s3_bucket": storage.s3_bucket,
                "s3_region": storage.s3_region,
                "s3_access_key": storage.s3_access_key,
                "s3_secret_key_set": !storage.s3_secret_key.is_empty(),
                "s3_session_token_set": !storage.s3_session_token.is_empty(),
                "s3_path_style": storage.s3_path_style,
                "lan_host_id": storage.lan_host_id,
                "lan_hub_id": storage.lan_hub_id,
                "lan_spki_sha256": storage.lan_spki_sha256,
                "active": storage.id == config.active_storage_id(),
            })
        })
        .collect();
    let sync = config.sync_cfg();
    let data = serde_json::json!({
        "device_id": crate::config::device_id_readonly(&parsed.root, Some(&config)),
        "app": config.app(),
        "webdav": {
            "url": webdav.url,
            "remote_root": webdav.remote_root,
            "username": webdav.username,
            "password_set": !webdav.password.is_empty(),
            "ca_cert": webdav.ca_cert,
            "insecure": webdav.insecure,
            "kind": webdav.kind,
            "s3_bucket": webdav.s3_bucket,
            "s3_region": webdav.s3_region,
            "s3_access_key": webdav.s3_access_key,
            "s3_secret_key_set": !webdav.s3_secret_key.is_empty(),
            "s3_session_token_set": !webdav.s3_session_token.is_empty(),
            "s3_path_style": webdav.s3_path_style,
            "lan_host_id": webdav.lan_host_id,
            "lan_hub_id": webdav.lan_hub_id,
            "lan_spki_sha256": webdav.lan_spki_sha256,
        },
        "storages": storages,
        "active": config.active_storage_id(),
        "profile": {
            "default": config.profile_cfg().default,
            "path": config.profile_cfg().path,
            "effective": crate::profile::current().map(|loaded| loaded.profile.id),
        },
        "identity": {
            "user_agent": config.identity_cfg().user_agent,
            "user_agent_effective": crate::identity::user_agent(),
        },
        "log": {
            "file": config.log_cfg().file,
            "level": config.log_cfg().level,
        },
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
    log: LogSettings,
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
    let mut rep = Reporter::new_with_log(log, parsed.verbose, out, err);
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

/// `profile show|validate`: expose the frontend profile.
///
/// `show` reports what the current invocation would use (a built-in `linkslot`
/// when no `--profile`/`LINKSAVE_PROFILE` is set). `validate` parses a given
/// profile (positional file, `--profile`, environment, or the default) without
/// installing it, so a bad profile is reported as a normal result instead of a
/// pre-parse usage error.
fn run_profile(parsed: &ParsedArgs) -> Outcome {
    match parsed.command {
        Command::ProfileShow => {
            let loaded = crate::profile::current().or_else(|| {
                crate::profile::builtin("linkslot").map(|profile| crate::profile::LoadedProfile {
                    profile,
                    source: "builtin:linkslot".to_string(),
                })
            });
            let Some(loaded) = loaded else {
                return Outcome::error(
                    "profile",
                    &LinkError::config("没有可用的 profile"),
                    None,
                    None,
                );
            };
            Outcome::ok(
                "profile",
                None,
                format!("当前 profile：{}", loaded.profile.id),
            )
            .with_data(profile_data(&loaded.profile, &loaded.source))
        }
        Command::ProfileValidate => {
            let spec = parsed
                .profile_file
                .as_ref()
                .map(|path| path.display().to_string())
                .or_else(|| parsed.profile.clone())
                .or_else(|| std::env::var("LINKSAVE_PROFILE").ok())
                .or_else(|| parsed_config_profile_spec(parsed))
                .unwrap_or_else(|| "generic".to_string());
            match crate::profile::Profile::load(&spec) {
                Ok(loaded) => Outcome::ok(
                    "profile",
                    None,
                    format!("profile {} 有效", loaded.profile.id),
                )
                .with_data(profile_data(&loaded.profile, &loaded.source)),
                Err(error) => Outcome::error("profile", &error, None, None),
            }
        }
        _ => unreachable!("run_profile only handles profile commands"),
    }
}

fn profile_data(profile: &crate::profile::Profile, source: &str) -> serde_json::Value {
    let mut value = serde_json::to_value(profile).unwrap_or_else(|_| serde_json::json!({}));
    if let serde_json::Value::Object(map) = &mut value {
        map.insert("source".to_string(), serde_json::json!(source));
        let state_layout = match crate::profile::layout_for(profile).state_layout {
            crate::layout::StateLayout::Ring => "ring",
            crate::layout::StateLayout::Single => "plain",
        };
        map.insert("state_layout".to_string(), serde_json::json!(state_layout));
    }
    value
}

fn run_resolve(parsed: &ParsedArgs, _rep: &mut Reporter) -> Outcome {
    let mut unit = match require_unit(parsed) {
        Ok(unit) => unit,
        Err(err) => return Outcome::error("resolve", &err, None, None),
    };
    // Best effort: `resolve` never requires a config, but when one is present
    // its `[device] id` must win (that is the id the next sync will use).
    let config = load_config(parsed).ok();
    if let Err(err) = attach_state_access(&mut unit, parsed) {
        return Outcome::error("resolve", &err, None, None);
    }
    let state = crate::unit::UnitSpec::state(&unit, &parsed.root);
    let state_legacy = crate::unit::UnitSpec::state_legacy(&unit, &parsed.root);
    let sav = crate::unit::UnitSpec::sav(&unit, &parsed.root);
    let device_id = crate::config::device_id_readonly(&parsed.root, config.as_ref());
    let remote_join = |spec: &crate::unit::UnitSpec| {
        spec.remote_segments(&unit)
            .map(|segments| segments.join("/"))
            .unwrap_or_default()
    };
    let all_units: Vec<serde_json::Value> = crate::unit::Kind::all()
        .into_iter()
        .map(|kind| {
            let spec = crate::unit::UnitSpec::for_kind(kind.clone(), &unit, &parsed.root);
            serde_json::json!({
                "kind": kind.as_str(),
                "local": spec.local.path().to_string_lossy(),
                "remote": remote_join(&spec),
                "cloud_scope": spec.scope.core(),
            })
        })
        .collect();
    let state_format = unit.state_format.as_ref().map(|format| format.as_json());
    let state_mode = unit.state_format.as_ref().map(|format| {
        if format.is_private() {
            "private"
        } else {
            "shared"
        }
    });
    let data = serde_json::json!({
        "unit": {
            "platform": unit.platform,
            "emulator": unit.emulator,
            "scope": unit.label,
            "game": unit.game,
            "rom_sha256": unit.rom_sha256,
            "core_build": unit.state_format.as_ref().and_then(|format| format.build()),
            "caller": unit.state_format.as_ref().and_then(|format| format.caller()),
        },
        "state_format": state_format,
        "state_mode": state_mode,
        "models_source": if crate::model::custom::active() { "custom" } else { "builtin" },
        "profile": crate::profile::current().map(|loaded| loaded.profile.id),
        "device_id": device_id,
        "local": {
            "state_dir": state.local.path().to_string_lossy(),
            "sav_path": sav.local.path().to_string_lossy(),
        },
        "remote": {
            "game_dir": unit.remote_segments().join("/"),
            "state_dir": remote_join(&state),
            "state_legacy_dir": remote_join(&state_legacy),
            "state_scope": state.scope.core(),
            "sav_dir": remote_join(&sav),
        },
        "units": all_units,
    });
    Outcome::ok("resolve", None, "已解析存档单元").with_data(data)
}

/// Private-mode caller id: explicit `--caller`, then the environment, then the
/// active frontend profile. The profile is the caller's own namespace, so all
/// devices of one frontend share its private lane by default; pass `--caller`
/// for a finer (e.g. per-device) split.
fn default_caller() -> String {
    crate::profile::current()
        .map(|loaded| loaded.profile.id)
        .unwrap_or_else(|| "generic".to_string())
}

fn caller_from_env() -> Option<String> {
    ["LINKSAVE_CALLER", "LINKSLOT_CALLER"]
        .into_iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Give a state unit its save-state identity when the caller did not.
///
/// `--core-build` (shared mode) already set it during parsing. Otherwise this
/// attaches a private caller lane, so a frontend that only knows `--emulator`
/// can still sync its own states instead of failing. `--only sav` never needs
/// a state identity.
fn attach_state_access(unit: &mut Unit, parsed: &ParsedArgs) -> Result<()> {
    if unit.state_format.is_some() || parsed.only == Some(Kind::Sav) {
        return Ok(());
    }
    let caller = parsed
        .caller
        .clone()
        .or_else(caller_from_env)
        .unwrap_or_else(default_caller);
    unit.state_format = Some(crate::state_format::StateFormat::private(
        &unit.emulator,
        &caller,
    )?);
    Ok(())
}

fn run_unit(parsed: &ParsedArgs, action: &'static str, rep: &mut Reporter) -> Outcome {
    let config = match load_config(parsed) {
        Ok(config) => config,
        Err(err) => return Outcome::error(action, &err, None, None),
    };
    for warning in config.warnings() {
        rep.warn(warning);
    }
    let mut unit = match require_unit(parsed) {
        Ok(unit) => unit,
        Err(err) => return Outcome::error(action, &err, None, None),
    };
    if let Err(err) = attach_state_access(&mut unit, parsed) {
        return Outcome::error(action, &err, None, None);
    }
    let ctx = Ctx::new(parsed.root.clone());
    match parsed.command {
        Command::Push => sync::push_kind(
            &ctx,
            &config,
            &unit,
            parsed.only.clone().unwrap_or(Kind::State),
            PushOptions {
                force: parsed.force,
                full: parsed.full,
            },
            rep,
        ),
        Command::Pull => sync::pull_kind(
            &ctx,
            &config,
            &unit,
            parsed.only.clone().unwrap_or(Kind::State),
            PullOptions {
                force: parsed.force,
                full: parsed.full,
            },
            rep,
        ),
        Command::Status => sync::status(&ctx, &config, &unit, parsed.offline, rep),
        Command::Verify => sync::verify(&ctx, &config, &unit, parsed.only.clone(), rep),
        Command::History => sync::history(&ctx, &config, &unit, parsed.only.clone(), rep),
        Command::Restore if parsed.restore_local => sync::restore_local(
            &ctx,
            &config,
            &unit,
            parsed.only.clone(),
            parsed.snapshot.as_deref().unwrap_or(""),
            rep,
        ),
        Command::Restore => sync::restore(
            &ctx,
            &config,
            &unit,
            parsed.only.clone(),
            parsed.snapshot.as_deref().unwrap_or(""),
            rep,
        ),
        Command::ConflictsExport => sync::export_local_conflicts(
            &ctx,
            &config,
            &unit,
            parsed.only.clone(),
            parsed
                .out
                .as_deref()
                .unwrap_or_else(|| std::path::Path::new("")),
            rep,
        ),
        Command::Sync => sync::sync(
            &ctx,
            &config,
            &unit,
            SyncOptions {
                only: parsed.only.clone(),
                resolve: parsed.resolve.unwrap_or_default(),
                expect: parsed.expect,
                full: parsed.full,
            },
            rep,
        ),
        _ => unreachable!("run_unit only handles unit commands"),
    }
}

#[cfg(feature = "lan-sync")]
fn run_lan(parsed: &ParsedArgs, _action: &'static str, rep: &mut Reporter) -> Outcome {
    use crate::lan::commands;
    match parsed.command {
        Command::LanHost => {
            let mut opts =
                commands::HostOptions::defaults(parsed.root.clone(), parsed.config.clone());
            opts.listen = parsed.lan.listen.clone();
            opts.port = parsed.lan.port;
            opts.name = parsed.lan.name.clone();
            opts.app = parsed.lan.app.clone();
            if let Some(window) = parsed.lan.pair_window {
                opts.pair_window = window;
            }
            opts.pair_once = parsed.lan.pair_once;
            if let Some(max_body) = parsed.lan.max_body {
                opts.max_body = max_body;
            }
            if let Some(timeout) = parsed.lan.timeout {
                opts.timeout_secs = timeout;
            }
            opts.no_mdns = parsed.lan.no_mdns;
            opts.allow_public_source = parsed.lan.allow_public_source;
            opts.no_self_enroll = parsed.lan.no_self_enroll;
            if let Some(idle) = parsed.lan.idle_exit {
                opts.idle_exit_secs = idle;
            }
            commands::run_host(&opts, rep)
        }
        Command::LanJoin => {
            let opts = commands::JoinOptions {
                root: parsed.root.clone(),
                config_path: parsed.config.clone(),
                uri: parsed.lan.uri.clone(),
                addr: parsed.lan.addr.clone(),
                code: parsed.lan.code.clone(),
                storage_id: parsed.lan.storage_id.clone(),
                name: parsed.lan.name.clone(),
                device_name: parsed.lan.device_name.clone(),
                activate: parsed.lan.activate,
                replace: parsed.lan.replace,
            };
            commands::run_join(&opts, rep)
        }
        Command::LanDiscover => commands::run_discover(parsed.lan.timeout.unwrap_or(2), rep),
        Command::LanDevices => commands::run_devices(&parsed.root),
        Command::LanRevoke => {
            commands::run_revoke(&parsed.root, parsed.lan.device_id.as_deref().unwrap_or(""))
        }
        Command::LanReset => commands::run_reset(&parsed.root, parsed.force),
        _ => unreachable!("run_lan only handles LAN commands"),
    }
}

#[cfg(not(feature = "lan-sync"))]
fn run_lan(parsed: &ParsedArgs, action: &'static str, _rep: &mut Reporter) -> Outcome {
    let _ = parsed.lan.touched();
    Outcome::error(
        action,
        &LinkError::config(
            "本构建不支持 LAN 同步（未启用 lan-sync feature）；请使用带 tls-rustls/lan-sync 的发行构建",
        ),
        None,
        None,
    )
}

fn validate_lan_args(command: Command, lan: &LanArgs, _force: bool) -> Result<()> {
    let is_lan = matches!(
        command,
        Command::LanHost
            | Command::LanJoin
            | Command::LanDiscover
            | Command::LanDevices
            | Command::LanRevoke
            | Command::LanReset
    );
    if !is_lan {
        if lan.touched() {
            return Err(LinkError::config("LAN 参数只能与 lan 子命令一起使用"));
        }
        return Ok(());
    }
    let host_only = lan.listen.is_some()
        || lan.port.is_some()
        || lan.app.is_some()
        || lan.pair_window.is_some()
        || lan.pair_once
        || lan.max_body.is_some()
        || lan.no_mdns
        || lan.allow_public_source
        || lan.no_self_enroll
        || lan.idle_exit.is_some();
    let join_only = lan.uri.is_some()
        || lan.addr.is_some()
        || lan.code.is_some()
        || lan.storage_id.is_some()
        || lan.device_name.is_some()
        || lan.activate
        || lan.replace;
    match command {
        Command::LanHost => {
            if join_only || lan.device_id.is_some() {
                return Err(LinkError::config(
                    "lan host 只接受 host 专用参数，不能使用 join/revoke 参数",
                ));
            }
            if lan.listen.is_some() && lan.port.is_some() {
                return Err(LinkError::config("--listen 与 --port 互斥"));
            }
            if let Some(window) = lan.pair_window {
                if window > 7 * 24 * 3600 {
                    return Err(LinkError::config("--pair-window 过大（最多 7 天）"));
                }
            }
            if let Some(max_body) = lan.max_body {
                if !(1024 * 1024..=1024 * 1024 * 1024).contains(&max_body) {
                    return Err(LinkError::config("--max-body 必须在 1 MiB..=1 GiB 之间"));
                }
            }
            if let Some(timeout) = lan.timeout {
                if timeout == 0 || timeout > 600 {
                    return Err(LinkError::config("--timeout 必须在 1..=600 秒之间"));
                }
            }
        }
        Command::LanJoin => {
            if host_only || lan.timeout.is_some() || lan.device_id.is_some() {
                return Err(LinkError::config(
                    "lan join 只接受 join 专用参数，不能使用 host/discover/revoke 参数",
                ));
            }
            if lan.uri.is_some() && (lan.addr.is_some() || lan.code.is_some()) {
                return Err(LinkError::config("--uri 与 --addr/--code 互斥"));
            }
            if lan.uri.is_none() && (lan.addr.is_none() || lan.code.is_none()) {
                return Err(LinkError::config(
                    "lan join 需要 --uri，或同时提供 --addr 与 --code",
                ));
            }
            if let Some(name) = &lan.name {
                if name.trim().is_empty()
                    || name.chars().count() > 64
                    || name.chars().any(char::is_control)
                {
                    return Err(LinkError::config("--name 必须为 1–64 个非控制字符"));
                }
            }
        }
        Command::LanDiscover => {
            if host_only || join_only || lan.name.is_some() || lan.device_id.is_some() {
                return Err(LinkError::config("lan discover 只接受 --timeout 与 --json"));
            }
            if let Some(timeout) = lan.timeout {
                if timeout == 0 || timeout > 60 {
                    return Err(LinkError::config(
                        "lan discover 的 --timeout 必须在 1..=60 秒之间",
                    ));
                }
            }
        }
        Command::LanDevices => {
            if lan.touched() {
                return Err(LinkError::config("lan devices 不接受额外参数"));
            }
        }
        Command::LanRevoke => {
            if host_only || join_only || lan.name.is_some() || lan.timeout.is_some() {
                return Err(LinkError::config("lan revoke 只接受 DEVICE_ID 与 --json"));
            }
            if lan
                .device_id
                .as_deref()
                .map(|id| id.trim().is_empty())
                .unwrap_or(true)
            {
                return Err(LinkError::config("lan revoke 需要 DEVICE_ID"));
            }
        }
        Command::LanReset => {
            if host_only
                || join_only
                || lan.name.is_some()
                || lan.timeout.is_some()
                || lan.device_id.is_some()
            {
                return Err(LinkError::config("lan reset 只接受 --force 与 --json"));
            }
        }
        _ => {}
    }
    Ok(())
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
        "verify" => Command::Verify,
        "history" => Command::History,
        "restore" => Command::Restore,
        "conflicts" => {
            let Some(sub) = iter.next() else {
                return Err(LinkError::config("conflicts 需要子命令 export"));
            };
            match sub.as_str() {
                "export" => Command::ConflictsExport,
                other => {
                    return Err(LinkError::config(format!(
                        "未知的 conflicts 子命令 {other:?}（支持 export）"
                    )));
                }
            }
        }
        "resolve" => Command::Resolve,
        "lan" => {
            let Some(sub) = iter.next() else {
                return Err(LinkError::config(
                    "lan 需要子命令 host/join/discover/devices/revoke/reset",
                ));
            };
            match sub.as_str() {
                "host" => Command::LanHost,
                "join" => Command::LanJoin,
                "discover" => Command::LanDiscover,
                "devices" => Command::LanDevices,
                "revoke" => Command::LanRevoke,
                "reset" => Command::LanReset,
                other => {
                    return Err(LinkError::config(format!(
                        "未知的 lan 子命令 {other:?}（支持 host/join/discover/devices/revoke/reset）"
                    )));
                }
            }
        }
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
        "profile" => {
            let Some(sub) = iter.next() else {
                return Err(LinkError::config("profile 需要子命令 show 或 validate"));
            };
            match sub.as_str() {
                "show" => Command::ProfileShow,
                "validate" => Command::ProfileValidate,
                other => {
                    return Err(LinkError::config(format!(
                        "未知的 profile 子命令 {other:?}（支持 show/validate）"
                    )));
                }
            }
        }
        "help" | "--help" | "-h" => Command::Help,
        "version" | "--version" | "-V" => Command::Version,
        other => {
            return Err(LinkError::config(format!(
                "未知命令 {other:?}（支持 sync/push/pull/status/verify/resolve/config/profile）"
            )));
        }
    };

    let mut root: Option<PathBuf> = None;
    let mut config: Option<PathBuf> = None;
    let mut storage: Option<String> = None;
    let mut profile: Option<String> = None;
    let mut profile_file: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut log_file: Option<String> = None;
    let mut log_level: Option<crate::output::LogLevel> = None;
    let mut user_agent: Option<String> = None;
    let mut rom: Option<PathBuf> = None;
    let mut rom_sha256: Option<String> = None;
    let mut caller: Option<String> = None;
    let mut snapshot: Option<String> = None;
    let mut restore_local = false;
    let mut out: Option<PathBuf> = None;
    let mut label: Option<String> = None;
    let mut platform: Option<String> = None;
    let mut emulator: Option<String> = None;
    let mut core_build: Option<String> = None;
    let mut game: Option<String> = None;
    let mut config_patch = crate::config::ConfigPatch::default();
    let mut lan = LanArgs::default();
    let mut dry_run = false;
    let mut password_stdin = false;
    let mut secret_key_stdin = false;
    let mut session_token_stdin = false;
    let mut json = false;
    let mut offline = false;
    let mut force = false;
    let mut full = false;
    let mut verbose = false;
    let mut resolve: Option<ResolveSpec> = None;
    let mut only: Option<Kind> = None;
    let mut expect = ExpectedVersions::default();

    while let Some(arg) = iter.next() {
        if !arg.starts_with('-') {
            if command == Command::ProfileValidate && profile_file.is_none() {
                profile_file = Some(PathBuf::from(arg));
                continue;
            }
            if command == Command::LanRevoke && lan.device_id.is_none() {
                lan.device_id = Some(arg.clone());
                continue;
            }
            return Err(LinkError::config(format!("未知参数 {arg:?}")));
        }
        match arg.as_str() {
            "--root" => root = Some(PathBuf::from(take_value(&mut iter, "--root")?)),
            "--config" => config = Some(PathBuf::from(take_value(&mut iter, "--config")?)),
            "--storage" => storage = Some(take_value(&mut iter, "--storage")?),
            "--profile" => profile = Some(take_value(&mut iter, "--profile")?),
            "--data-dir" => {
                let value = take_value(&mut iter, "--data-dir")?;
                if value.trim().is_empty() {
                    return Err(LinkError::config("--data-dir 不能为空"));
                }
                data_dir = Some(PathBuf::from(value));
            }
            "--log-file" => log_file = Some(take_value(&mut iter, "--log-file")?),
            "--log-level" => {
                let value = take_value(&mut iter, "--log-level")?;
                log_level = Some(crate::output::LogLevel::parse(&value).ok_or_else(|| {
                    LinkError::config(format!(
                        "--log-level 取值必须是 error/warn/info/debug，收到 {value:?}"
                    ))
                })?);
            }
            "--user-agent" => {
                let value = take_value(&mut iter, "--user-agent")?;
                let value = value.trim();
                if value.is_empty() {
                    return Err(LinkError::config("--user-agent 不能为空"));
                }
                if value.chars().any(char::is_control) {
                    return Err(LinkError::config(
                        "--user-agent 不能包含控制字符（回车/换行会破坏 HTTP 头）",
                    ));
                }
                user_agent = Some(value.to_string());
            }
            "--rom" => rom = Some(PathBuf::from(take_value(&mut iter, "--rom")?)),
            "--rom-sha256" => rom_sha256 = Some(take_value(&mut iter, "--rom-sha256")?),
            "--caller" => caller = Some(take_value(&mut iter, "--caller")?),
            "--snapshot" => snapshot = Some(take_value(&mut iter, "--snapshot")?),
            "--local" => restore_local = true,
            "--out" => out = Some(PathBuf::from(take_value(&mut iter, "--out")?)),
            "--platform" => platform = Some(take_value(&mut iter, "--platform")?),
            "--emulator" => emulator = Some(take_value(&mut iter, "--emulator")?),
            "--core-build" => core_build = Some(take_value(&mut iter, "--core-build")?),
            "--scope" => label = Some(take_value(&mut iter, "--scope")?),
            "--game" => game = Some(take_value(&mut iter, "--game")?),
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
            "--secret-key-stdin" => secret_key_stdin = true,
            "--session-token-stdin" => session_token_stdin = true,
            "--dry-run" => dry_run = true,
            "--remote-root" => {
                config_patch.remote_root = Some(take_value(&mut iter, "--remote-root")?)
            }
            "--kind" => config_patch.kind = Some(take_value(&mut iter, "--kind")?),
            "--bucket" => config_patch.s3_bucket = Some(take_value(&mut iter, "--bucket")?),
            "--region" => config_patch.s3_region = Some(take_value(&mut iter, "--region")?),
            "--access-key" => {
                config_patch.s3_access_key = Some(take_value(&mut iter, "--access-key")?)
            }
            "--path-style" => {
                config_patch.s3_path_style = Some(take_value(&mut iter, "--path-style")?)
            }
            "--app" => {
                let value = take_value(&mut iter, "--app")?;
                if command == Command::LanHost {
                    lan.app = Some(value);
                } else {
                    config_patch.app = Some(value);
                }
            }
            "--ca-cert" => config_patch.ca_cert = Some(take_value(&mut iter, "--ca-cert")?),
            "--insecure" => config_patch.insecure = Some(true),
            "--active" => config_patch.active = Some(take_value(&mut iter, "--active")?),
            "--default-profile" => {
                config_patch.profile_default = Some(take_value(&mut iter, "--default-profile")?)
            }
            "--profile-path" => {
                config_patch.profile_path = Some(take_value(&mut iter, "--profile-path")?)
            }
            "--device-id" => config_patch.device_id = Some(take_value(&mut iter, "--device-id")?),
            "--identity-user-agent" => {
                config_patch.identity_user_agent =
                    Some(take_value(&mut iter, "--identity-user-agent")?)
            }
            "--config-log-file" => {
                config_patch.log_file = Some(take_value(&mut iter, "--config-log-file")?)
            }
            "--config-log-level" => {
                config_patch.log_level = Some(take_value(&mut iter, "--config-log-level")?)
            }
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
            "--listen" => lan.listen = Some(take_value(&mut iter, "--listen")?),
            "--port" => {
                let raw = take_value(&mut iter, "--port")?;
                lan.port = Some(raw.parse::<u16>().map_err(|_| {
                    LinkError::config(format!("--port 需要 0..=65535 的端口号，收到 {raw:?}"))
                })?);
            }
            "--name" => lan.name = Some(take_value(&mut iter, "--name")?),
            "--pair-window" => {
                let raw = take_value(&mut iter, "--pair-window")?;
                lan.pair_window = Some(parse_u64_flag("--pair-window", &raw)?);
            }
            "--pair-once" => lan.pair_once = true,
            "--max-body" => {
                let raw = take_value(&mut iter, "--max-body")?;
                lan.max_body = Some(parse_u64_flag("--max-body", &raw)?);
            }
            "--no-mdns" => lan.no_mdns = true,
            "--allow-public-source" => lan.allow_public_source = true,
            "--no-self-enroll" => lan.no_self_enroll = true,
            "--idle-exit" => {
                let raw = take_value(&mut iter, "--idle-exit")?;
                lan.idle_exit = Some(parse_u64_flag("--idle-exit", &raw)?);
            }
            "--uri" => lan.uri = Some(take_value(&mut iter, "--uri")?),
            "--addr" => lan.addr = Some(take_value(&mut iter, "--addr")?),
            "--code" => lan.code = Some(take_value(&mut iter, "--code")?),
            "--storage-id" => lan.storage_id = Some(take_value(&mut iter, "--storage-id")?),
            "--device-name" => lan.device_name = Some(take_value(&mut iter, "--device-name")?),
            "--activate" => lan.activate = true,
            "--replace" => lan.replace = true,
            "--timeout" => {
                let raw = take_value(&mut iter, "--timeout")?;
                lan.timeout = Some(parse_u64_flag("--timeout", &raw)?);
            }
            "--json" => json = true,
            "--offline" => offline = true,
            "--force" => force = true,
            "--full" => full = true,
            "--verbose" | "-v" => verbose = true,
            "--help" | "-h" => {
                return Ok(ParsedArgs {
                    command: Command::Help,
                    root: PathBuf::from(DEFAULT_ROOT),
                    explicit_root: false,
                    config: None,
                    storage: None,
                    profile: None,
                    profile_file: None,
                    data_dir: None,
                    log_file: None,
                    log_level: None,
                    user_agent: None,
                    rom: None,
                    rom_sha256: None,
                    caller: None,
                    snapshot: None,
                    restore_local: false,
                    out: None,
                    unit: None,

                    config_patch: crate::config::ConfigPatch::default(),
                    password_stdin: false,
                    secret_key_stdin: false,
                    session_token_stdin: false,
                    dry_run: false,
                    lan: LanArgs::default(),
                    json: false,
                    offline: false,
                    force: false,
                    full: false,
                    verbose: false,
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
    let env_root = std::env::var_os("LINKSAVE_ROOT")
        .or_else(|| std::env::var_os("SLOT_ROOT"))
        .map(PathBuf::from);
    let root = crate::model::resolve_root(root, env_root);

    if full && !matches!(command, Command::Sync | Command::Push | Command::Pull) {
        return Err(LinkError::config("--full 仅用于 sync/push/pull"));
    }
    if force
        && !matches!(
            command,
            Command::Push | Command::Pull | Command::ConfigInit | Command::LanReset
        )
    {
        return Err(LinkError::config(
            "--force 仅用于 push/pull/config init/lan reset；sync 冲突请用 --resolve upload|download",
        ));
    }
    validate_lan_args(command, &lan, force)?;
    if offline && command != Command::Status {
        return Err(LinkError::config("--offline 仅用于 status"));
    }
    if resolve.is_some() && command != Command::Sync {
        return Err(LinkError::config("--resolve 仅用于 sync"));
    }
    if only.is_some()
        && !matches!(
            command,
            Command::Sync
                | Command::Push
                | Command::Pull
                | Command::Verify
                | Command::History
                | Command::Restore
                | Command::ConflictsExport
        )
    {
        return Err(LinkError::config(
            "--only 仅用于 sync/push/pull/verify/history/restore",
        ));
    }
    if snapshot.is_some() && command != Command::Restore {
        return Err(LinkError::config("--snapshot 仅用于 restore"));
    }
    if restore_local && command != Command::Restore {
        return Err(LinkError::config("--local 仅用于 restore"));
    }
    if out.is_some() && command != Command::ConflictsExport {
        return Err(LinkError::config("--out 仅用于 conflicts export"));
    }
    if command == Command::ConflictsExport
        && out
            .as_deref()
            .map(|path| path.as_os_str().is_empty())
            .unwrap_or(true)
    {
        return Err(LinkError::config(
            "conflicts export 需要 --out <恢复包.tar>",
        ));
    }
    if command == Command::Restore && snapshot.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err(LinkError::config("restore 需要 --snapshot <备份目录名>"));
    }
    if !expect.is_empty() && command != Command::Sync {
        return Err(LinkError::config("--expect 仅用于 sync"));
    }
    if (rom.is_some() || rom_sha256.is_some())
        && !matches!(
            command,
            Command::Sync
                | Command::Push
                | Command::Pull
                | Command::Status
                | Command::Resolve
                | Command::Verify
                | Command::History
                | Command::Restore
                | Command::ConflictsExport
        )
    {
        return Err(LinkError::config(
            "--rom/--rom-sha256 仅用于 sync/push/pull/status/verify/resolve",
        ));
    }

    if core_build.is_some() && caller.is_some() {
        return Err(LinkError::config(
            "--core-build（共享核心版本）与 --caller（私有调用方）只能二选一",
        ));
    }

    let unit = match command {
        Command::Sync
        | Command::Push
        | Command::Pull
        | Command::Status
        | Command::Resolve
        | Command::Verify
        | Command::History
        | Command::Restore
        | Command::ConflictsExport => {
            let platform = platform
                .as_deref()
                .ok_or_else(|| LinkError::config("缺少 --platform 参数"))?;
            // Optional for a profile whose `units.state.scope` is `none`;
            // `Unit::new` enforces it for the default core-scoped layout.
            let emulator = emulator.as_deref().unwrap_or("");
            let game = game
                .as_deref()
                .ok_or_else(|| LinkError::config("缺少 --game 参数"))?;
            match (crate::profile::uses_label(), label.as_deref()) {
                (true, None) => {
                    return Err(LinkError::config(
                        "当前 profile 的 units.state.scope=label，需要 --scope 参数",
                    ));
                }
                (true, Some(_)) => {}
                (_, Some(_)) => {
                    return Err(LinkError::config(
                        "--scope 仅用于 profile 的 units.state.scope=label",
                    ));
                }
                _ => {}
            }
            let unit = Unit::new(platform, emulator, game)?.with_label(label.as_deref())?;
            let unit = if only == Some(Kind::Sav) {
                unit
            } else {
                match core_build.as_deref() {
                    Some(build) => unit.with_state_format(build)?,
                    None => unit,
                }
            };
            Some(unit)
        }
        _ => {
            if platform.is_some()
                || emulator.is_some()
                || core_build.is_some()
                || caller.is_some()
                || game.is_some()
                || label.is_some()
            {
                return Err(LinkError::config(
            "--platform/--emulator/--core-build/--caller/--scope/--game 仅用于 sync/push/pull/status/verify/resolve",
                ));
            }
            None
        }
    };

    if command != Command::ConfigSet
        && (!config_patch.is_empty() || password_stdin || secret_key_stdin || session_token_stdin)
    {
        return Err(LinkError::config(
            "--url/--user/--password-stdin/--remote-root/--kind/--bucket/--region/--access-key/--secret-key-stdin/--session-token-stdin/--path-style/--active/--timeout-secs/--retries/--default-profile/--profile-path/--device-id/--identity-user-agent/--config-log-file/--config-log-level 只能与 config set 一起使用",
        ));
    }

    Ok(ParsedArgs {
        command,
        root,
        explicit_root,
        config,
        storage,
        profile,
        profile_file,
        data_dir,
        log_file,
        log_level,
        user_agent,
        rom,
        rom_sha256,
        caller,
        snapshot,
        restore_local,
        out,
        unit,
        config_patch,
        password_stdin,
        secret_key_stdin,
        session_token_stdin,
        dry_run,
        lan,
        json,
        offline,
        force,
        full,
        verbose,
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

fn parse_u64_flag(flag: &str, raw: &str) -> Result<u64> {
    raw.parse::<u64>()
        .map_err(|_| LinkError::config(format!("{flag} 需要非负整数，收到 {raw:?}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash;

    fn parse_ok(args: &[&str]) -> ParsedArgs {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        parse(&args).unwrap()
    }

    fn parse_err(args: &[&str]) -> LinkError {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        parse(&args).unwrap_err()
    }

    #[test]
    fn parses_the_injectable_runtime_settings() {
        let parsed = parse_ok(&[
            "version",
            "--data-dir",
            "myApp",
            "--log-file",
            "logs/run.log",
            "--log-level",
            "debug",
            "--user-agent",
            "MyApp/1.2",
            "--storage",
            "http",
            "--root",
            "D:\\tmp\\sd",
        ]);
        assert_eq!(parsed.data_dir, Some(PathBuf::from("myApp")));
        assert_eq!(parsed.log_file.as_deref(), Some("logs/run.log"));
        assert_eq!(parsed.log_level, Some(crate::output::LogLevel::Debug));
        assert_eq!(parsed.user_agent.as_deref(), Some("MyApp/1.2"));
        assert_eq!(parsed.storage.as_deref(), Some("http"));
    }

    #[test]
    fn rejects_bad_identity_flags() {
        assert_eq!(
            parse_err(&["version", "--user-agent", ""]).kind(),
            ErrorKind::Config
        );
        assert_eq!(
            parse_err(&["version", "--user-agent", "a\r\nb"]).kind(),
            ErrorKind::Config
        );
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
            "--verbose",
        ]);
        assert_eq!(parsed.command, Command::Push);
        assert_eq!(parsed.unit.unwrap().game, "合金弹头");
        assert_eq!(parsed.root, PathBuf::from("D:\\tmp\\sd"));
        assert!(parsed.force);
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
        ]);
        assert_eq!(parsed.command, Command::Sync);
        assert_eq!(parsed.unit.unwrap().game, "合金弹头");
        assert_eq!(
            parsed.resolve,
            Some(ResolveSpec::all(crate::output::Direction::Upload))
        );
        assert!(!parsed.force);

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
    fn parses_verify_with_optional_unit_filter() {
        let parsed = parse_ok(&[
            "verify",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "game",
            "--only",
            "sav",
            "--json",
        ]);
        assert_eq!(parsed.command, Command::Verify);
        assert_eq!(parsed.only, Some(Kind::Sav));
        assert!(parsed.json);
        assert!(parse(&[
            "verify".to_string(),
            "--platform".to_string(),
            "GBA".to_string(),
            "--emulator".to_string(),
            "mgba".to_string(),
            "--game".to_string(),
            "game".to_string(),
            "--offline".to_string(),
        ])
        .is_err());
    }

    #[test]
    fn parses_history_and_restore_snapshot() {
        let history = parse_ok(&[
            "history",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "game",
            "--only",
            "sav",
        ]);
        assert_eq!(history.command, Command::History);
        assert_eq!(history.only, Some(Kind::Sav));

        let restore = parse_ok(&[
            "restore",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "game",
            "--snapshot",
            ".linksave-history.2026-10-20_10-00-00-abc",
        ]);
        assert_eq!(restore.command, Command::Restore);
        assert_eq!(
            restore.snapshot.as_deref(),
            Some(".linksave-history.2026-10-20_10-00-00-abc")
        );
        assert!(parse(&[
            "restore".to_string(),
            "--platform".to_string(),
            "GBA".to_string(),
            "--emulator".to_string(),
            "mgba".to_string(),
            "--game".to_string(),
            "game".to_string(),
        ])
        .is_err());
        assert!(parse(&[
            "push".to_string(),
            "--platform".to_string(),
            "GBA".to_string(),
            "--emulator".to_string(),
            "mgba".to_string(),
            "--game".to_string(),
            "game".to_string(),
            "--snapshot".to_string(),
            ".conflict.x".to_string(),
        ])
        .is_err());
        let local_restore = parse_ok(&[
            "restore",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "game",
            "--snapshot",
            "/tmp/game.conflict.2026-10-20_10-00-00.sav",
            "--local",
        ]);
        assert_eq!(local_restore.command, Command::Restore);
        assert!(local_restore.restore_local);
        let state_restore = parse_ok(&[
            "restore",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "game",
            "--snapshot",
            "/tmp/game.conflict.2026-10-20_10-00-00",
            "--local",
            "--only",
            "state",
        ]);
        assert!(state_restore.restore_local);
        assert_eq!(state_restore.only, Some(Kind::State));
        let packed = parse_ok(&[
            "conflicts",
            "export",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            "game",
            "--out",
            "local-conflicts.tar",
            "--only",
            "sav",
        ]);
        assert_eq!(packed.command, Command::ConflictsExport);
        assert_eq!(
            packed.out.as_deref(),
            Some(Path::new("local-conflicts.tar"))
        );
        assert_eq!(packed.only, Some(Kind::Sav));
        assert!(parse(&[
            "conflicts".to_string(),
            "export".to_string(),
            "--platform".to_string(),
            "GBA".to_string(),
            "--emulator".to_string(),
            "mgba".to_string(),
            "--game".to_string(),
            "game".to_string(),
        ])
        .is_err());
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
        assert_eq!(parse_err(&["version", "--full"]).kind(), ErrorKind::Config);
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
        assert_eq!(parse_err(&["sync"]).kind(), ErrorKind::Config);
    }

    #[test]
    fn parses_config_subcommands() {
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
        assert_eq!(parse_err(&["bogus"]).kind(), ErrorKind::Config);
        assert_eq!(parse_err(&["config"]).kind(), ErrorKind::Config);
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
        // `--only` is also accepted by push/pull (unit-scoped transfer).
        let parsed = parse_ok(&[
            "push",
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
                all: None,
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
                all: None,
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
            storage: None,
            profile: None,
            profile_file: None,
            data_dir: None,
            log_file: None,
            log_level: None,
            user_agent: None,
            rom,
            rom_sha256: None,
            caller: None,
            snapshot: None,
            restore_local: false,
            out: None,
            unit: Some(Unit::new("GBA", "mgba", game).unwrap()),
            json: false,
            config_patch: crate::config::ConfigPatch::default(),
            password_stdin: false,
            secret_key_stdin: false,
            session_token_stdin: false,
            dry_run: false,
            lan: LanArgs::default(),
            offline: false,
            force: false,
            full: false,
            verbose: false,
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
        for args in [vec!["config", "init", "--rom", "x.gba"]] {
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
