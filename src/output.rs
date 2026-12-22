//! Stdout/stderr contract and logging.
//!
//! The host frontend parses stdout only. Every command ends with a fixed-order
//! block of `LINKSLOT_*` key/value lines; `LINKSLOT_STAGE=` lines may appear
//! before it while work progresses. Human readable text goes to stderr, and a
//! copy is appended to the log file (`<data-dir>/Logs/linksave.log` by default,
//! `--log-file` / `LINKSAVE_LOG_FILE` can move or disable it).
//!
//! Contract (project book v0.7 §4.4):
//! 1. `LINKSLOT_ACTION=sync|push|pull|resolve|status|net|config`  (always)
//! 2. `LINKSLOT_RESULT=ok|noop|conflict|error`            (always)
//! 3. `LINKSLOT_DIRECTION=upload|download`                (only for `sync` transfers)
//! 4. `LINKSLOT_VERSION=<n>`                              (only when known)
//! 5. `LINKSLOT_ERROR=none|net|...|busy`                  (always)
//! 6. `LINKSLOT_DETAIL=<single line Chinese text>`        (always)
//! 7. `LINKSLOT_CLOUD_VERSION|CLOUD_DEVICE|CLOUD_UPDATED` (optional, conflict)
//! 8. `LINKSLOT_LOCAL_VERSION|LOCAL_DEVICE|LOCAL_UPDATED` (optional, conflict)
//! 9. `LINKSLOT_CONFLICT=<path or URL>`                   (only when one was made)
//!
//! `LINKSLOT_DIRECTION` is also emitted *early* on its own as soon as the
//! sync direction is decided (before any file transfer), so the Slot panel can
//! draw the cartridge↔cloud animation without waiting for the final block.
//!
//! `LINKSLOT_STAGE` values are exactly `net|connect|upload|download|verify|commit`.
//!
//! # JSON contract (`--json`)
//!
//! With `--json` stdout carries newline-delimited JSON instead of the
//! `LINKSLOT_*` lines: zero or more `event` objects (`stage`, `direction`)
//! followed by exactly one `result` object, which is always the last line.
//! Human readable text keeps going to stderr.
//!
//! ```json
//! {"schema":"linksave/v1","protocol":1,"event":"stage","stage":"net"}
//! {"schema":"linksave/v1","protocol":1,"event":"result","action":"sync","ok":true,...}
//! ```
//!
//! `schema` and `protocol` are part of the stable contract; `detail` inside a
//! result is human text and may change or stay in Chinese at any time.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::error::{ErrorKind, LinkError};
use crate::unit::Kind;
use crate::util;

/// Machine contract version. Bumped only when a *stable* field changes shape.
pub const PROTOCOL: u32 = 1;
/// Envelope identity for every JSON line.
pub const SCHEMA: &str = "linksave/v1";
/// Features this build understands, reported by `version --json`.
pub const FEATURES: &[&str] = &[
    "sync",
    "status",
    "resolve",
    "state",
    "sav",
    "conflict-resolve",
    "remote-batch",
    "custom-models",
    "custom-layout",
    "data-dir",
    "log-control",
    "user-agent",
    "profile",
    "storage-trait",
    "config-owned",
    "rom-sha256",
    "hash-cache",
    "http-backend",
    "s3-backend",
    "state-format",
];

/// Capabilities of this concrete build. `lan-sync` is declared only when the
/// optional feature is compiled in, so frontends can probe support safely.
pub fn features() -> Vec<&'static str> {
    let mut out = FEATURES.to_vec();
    if cfg!(feature = "lan-sync") {
        out.push("lan-sync");
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
}

impl LogLevel {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "error" => Some(Self::Error),
            "warn" | "warning" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
        }
    }

    fn rank(level: &str) -> u8 {
        match level {
            "error" | "conflict" => 0,
            "warn" => 1,
            "info" | "progress" | "stage" | "direction" | "ok" => 2,
            "debug" => 3,
            _ => 2,
        }
    }
}

pub fn read_log_level(root: &Path) -> LogLevel {
    std::fs::read_to_string(crate::paths::log_level_file(root))
        .ok()
        .and_then(|text| LogLevel::parse(&text))
        .unwrap_or(LogLevel::Info)
}

/// Environment variable that overrides the log file path.
pub const LOG_FILE_ENV: &str = "LINKSAVE_LOG_FILE";
/// Environment variable that overrides the log level.
pub const LOG_LEVEL_ENV: &str = "LINKSAVE_LOG_LEVEL";

/// Where the diagnostic log goes and how verbose it is.
///
/// The defaults reproduce the historical behavior (the linkSlot UI reads both
/// the log and the level file), but a frontend can pass its own values:
///
/// - `--log-file <FILE>` / `LINKSAVE_LOG_FILE` moves or disables the file;
/// - `--log-level <error|warn|info|debug>` / `LINKSAVE_LOG_LEVEL` picks the level;
/// - the legacy `log_level.txt` is only consulted when neither is given.
///
/// Relative file paths are resolved against `<root>`, like `--data-dir`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogSettings {
    /// `None` disables the log file sink (stderr output is unaffected).
    pub file: Option<PathBuf>,
    pub level: LogLevel,
}

impl LogSettings {
    /// Default log: `<data-dir>/Logs/linksave.log` and the
    /// `<data-dir>/Config/log_level.txt` file.
    pub fn legacy(root: &Path) -> LogSettings {
        LogSettings {
            file: Some(crate::paths::log_file(root)),
            level: read_log_level(root),
        }
    }

    /// Merge the CLI arguments, environment, `[log]` config section and the
    /// legacy defaults.
    ///
    /// `file` / `level` are the values already parsed from argv. An invalid
    /// `LINKSAVE_LOG_LEVEL` is a configuration error instead of a silent
    /// fallback, so a frontend never logs at a different level than asked. A
    /// broken `[log]` section is ignored here (the full config load reports it
    /// when the command actually needs the config); this keeps `version` usable
    /// with a malformed config.
    pub fn resolve(
        root: &Path,
        config: &crate::config::ConfigSections,
        file: Option<&str>,
        level: Option<LogLevel>,
    ) -> crate::error::Result<LogSettings> {
        let config_file = config.log.file.trim();
        let file = if let Some(value) = file {
            resolve_log_option(root, value, false)
        } else if let Some(value) = env_value(LOG_FILE_ENV) {
            resolve_log_option(root, &value, false)
        } else if !config_file.is_empty() {
            resolve_log_option(root, config_file, true)
        } else {
            Some(crate::paths::log_file(root))
        };
        let level = match level {
            Some(level) => level,
            None => match env_value(LOG_LEVEL_ENV) {
                Some(value) => LogLevel::parse(&value).ok_or_else(|| {
                    LinkError::config(format!(
                        "{LOG_LEVEL_ENV} 取值必须是 error/warn/info/debug，收到 {value:?}"
                    ))
                })?,
                None => {
                    LogLevel::parse(config.log.level.trim()).unwrap_or_else(|| read_log_level(root))
                }
            },
        };
        Ok(LogSettings { file, level })
    }
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// Resolve one log-file setting: `None` when disabled, otherwise a path.
/// CLI/env paths are `<root>`-relative; `[log].file` is `<data-dir>`-relative.
fn resolve_log_option(root: &Path, value: &str, from_config: bool) -> Option<PathBuf> {
    if disables_log_file(value) {
        return None;
    }
    let path = PathBuf::from(value.trim());
    if path.is_absolute() {
        return Some(path);
    }
    Some(if from_config {
        crate::paths::data_dir(root).join(path)
    } else {
        root.join(path)
    })
}

/// Values that turn the file sink off: empty, `none`, `off`, `-`.
fn disables_log_file(value: &str) -> bool {
    let value = value.trim();
    value.is_empty() || matches!(value, "none" | "off" | "-")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Net,
    Connect,
    Upload,
    Download,
    Verify,
    Commit,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Net => "net",
            Stage::Connect => "connect",
            Stage::Upload => "upload",
            Stage::Download => "download",
            Stage::Verify => "verify",
            Stage::Commit => "commit",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultKind {
    Ok,
    Noop,
    /// Some units transferred, at least one failed (`sync` with two units).
    Partial,
    Conflict,
    Error,
}

impl ResultKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ResultKind::Ok => "ok",
            ResultKind::Noop => "noop",
            ResultKind::Partial => "partial",
            ResultKind::Conflict => "conflict",
            ResultKind::Error => "error",
        }
    }
}

/// Direction of a `sync` transfer (`upload` = local → cloud,
/// `download` = cloud → local), exposed to the Slot UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Upload,
    Download,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Upload => "upload",
            Direction::Download => "download",
        }
    }
}

/// Optional cloud/local version details attached to a conflict so the UI can
/// show "云端 v7 / 设备 / 时间" without extra requests. Fields that are
/// unknown are omitted from the stdout block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictInfo {
    pub cloud_version: Option<u64>,
    pub cloud_device: Option<String>,
    pub cloud_updated: Option<String>,
    pub local_version: Option<u64>,
    pub local_device: Option<String>,
    pub local_updated: Option<String>,
}

impl ConflictInfo {
    /// The cloud side as a [`UnitSide`] (for the JSON contract).
    pub fn cloud_side(&self) -> UnitSide {
        UnitSide {
            version: self.cloud_version,
            device: self.cloud_device.clone(),
            updated: self.cloud_updated.clone(),
            files: None,
        }
    }

    /// The local side as a [`UnitSide`] (for the JSON contract).
    pub fn local_side(&self) -> UnitSide {
        UnitSide {
            version: self.local_version,
            device: self.local_device.clone(),
            updated: self.local_updated.clone(),
            files: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.cloud_version.is_none()
            && self.cloud_device.is_none()
            && self.cloud_updated.is_none()
            && self.local_version.is_none()
            && self.local_device.is_none()
            && self.local_updated.is_none()
    }
}

/// One side of a unit's version info (cloud or local), for the
/// `LINKSLOT_STATE_*` / `LINKSLOT_SAV_*` block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnitSide {
    pub version: Option<u64>,
    pub device: Option<String>,
    pub updated: Option<String>,
    pub files: Option<usize>,
}

impl UnitSide {
    /// JSON object for one side; unknown fields are omitted instead of `null`.
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        if let Some(version) = self.version {
            object.insert("version".to_string(), json!(version));
        }
        if let Some(device) = &self.device {
            object.insert("device".to_string(), json!(device));
        }
        if let Some(updated) = &self.updated {
            object.insert("updated_at".to_string(), json!(updated));
        }
        if let Some(files) = self.files {
            object.insert("files".to_string(), json!(files));
        }
        Value::Object(object)
    }

    pub fn is_empty(&self) -> bool {
        self.version.is_none()
            && self.device.is_none()
            && self.updated.is_none()
            && self.files.is_none()
    }
}

/// Machine readable result of one sync unit (`state` / `sav`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitOutcome {
    pub kind: Kind,
    pub result: ResultKind,
    pub direction: Option<Direction>,
    pub version: Option<u64>,
    pub error: ErrorKind,
    pub cloud: Option<UnitSide>,
    pub local: Option<UnitSide>,
}

impl UnitOutcome {
    /// JSON object for one unit's result block.
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("unit".to_string(), json!(self.kind.as_str()));
        object.insert("result".to_string(), json!(self.result.as_str()));
        object.insert("error".to_string(), json!(self.error.as_str()));
        if let Some(direction) = self.direction {
            object.insert("direction".to_string(), json!(direction.as_str()));
        }
        if let Some(version) = self.version {
            object.insert("version".to_string(), json!(version));
        }
        if let Some(cloud) = &self.cloud {
            if !cloud.is_empty() {
                object.insert("cloud".to_string(), cloud.to_json());
            }
        }
        if let Some(local) = &self.local {
            if !local.is_empty() {
                object.insert("local".to_string(), local.to_json());
            }
        }
        Value::Object(object)
    }

    pub fn prefix(&self) -> String {
        match &self.kind {
            Kind::State => "STATE".to_string(),
            Kind::Sav => "SAV".to_string(),
            Kind::Other(name) => name.to_ascii_uppercase(),
        }
    }
}

/// Final machine readable outcome of one command.
#[derive(Clone, Debug)]
pub struct Outcome {
    action: &'static str,
    result: ResultKind,
    direction: Option<Direction>,
    version: Option<u64>,
    error: ErrorKind,
    detail: String,
    conflict: Option<PathBuf>,
    conflict_info: Option<ConflictInfo>,
    units: Vec<UnitOutcome>,
    /// Command specific machine payload (identity for `resolve`, sides for `status`).
    data: Option<Value>,
}

impl Outcome {
    pub fn ok(action: &'static str, version: Option<u64>, detail: impl Into<String>) -> Self {
        Outcome {
            action,
            result: ResultKind::Ok,
            direction: None,
            version,
            error: ErrorKind::None,
            detail: detail.into(),
            conflict: None,
            conflict_info: None,
            units: Vec::new(),
            data: None,
        }
    }

    pub fn noop(action: &'static str, detail: impl Into<String>) -> Self {
        Outcome {
            action,
            result: ResultKind::Noop,
            direction: None,
            version: None,
            error: ErrorKind::None,
            detail: detail.into(),
            conflict: None,
            conflict_info: None,
            units: Vec::new(),
            data: None,
        }
    }

    /// A partial sync: `error` is the failing unit's category (it decides the
    /// exit code); the successful units keep what they transferred.
    pub fn partial(action: &'static str, error: ErrorKind, detail: impl Into<String>) -> Self {
        Outcome {
            action,
            result: ResultKind::Partial,
            direction: None,
            version: None,
            error,
            detail: detail.into(),
            conflict: None,
            conflict_info: None,
            units: Vec::new(),
            data: None,
        }
    }

    pub fn conflict(
        action: &'static str,
        kind: ErrorKind,
        detail: impl Into<String>,
        conflict: Option<PathBuf>,
    ) -> Self {
        Outcome {
            action,
            result: ResultKind::Conflict,
            direction: None,
            version: None,
            error: kind,
            detail: detail.into(),
            conflict,
            conflict_info: None,
            units: Vec::new(),
            data: None,
        }
    }

    pub fn error(
        action: &'static str,
        err: &LinkError,
        version: Option<u64>,
        conflict: Option<PathBuf>,
    ) -> Self {
        let kind = err.kind();
        let result = if kind.is_conflict() {
            ResultKind::Conflict
        } else {
            ResultKind::Error
        };
        Outcome {
            action,
            result,
            direction: None,
            version,
            error: kind,
            detail: err.detail(),
            conflict,
            conflict_info: None,
            units: Vec::new(),
            data: None,
        }
    }

    pub fn with_version(mut self, version: u64) -> Self {
        self.version = Some(version);
        self
    }

    pub fn with_direction(mut self, direction: Direction) -> Self {
        self.direction = Some(direction);
        self
    }

    pub fn with_conflict(mut self, path: Option<PathBuf>) -> Self {
        self.conflict = path;
        self
    }

    pub fn with_conflict_info(mut self, info: ConflictInfo) -> Self {
        if !info.is_empty() {
            self.conflict_info = Some(info);
        }
        self
    }

    /// Attach the per-unit results (`LINKSLOT_STATE_*` / `LINKSLOT_SAV_*`).
    pub fn with_units(mut self, units: Vec<UnitOutcome>) -> Self {
        self.units = units;
        self
    }

    pub fn units(&self) -> &[UnitOutcome] {
        &self.units
    }

    /// Attach a command specific machine payload (included as `data`).
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    pub fn data(&self) -> Option<&Value> {
        self.data.as_ref()
    }

    pub fn result(&self) -> ResultKind {
        self.result
    }

    pub fn direction(&self) -> Option<Direction> {
        self.direction
    }

    pub fn version(&self) -> Option<u64> {
        self.version
    }

    pub fn conflict_path(&self) -> Option<&Path> {
        self.conflict.as_deref()
    }

    pub fn conflict_info(&self) -> Option<&ConflictInfo> {
        self.conflict_info.as_ref()
    }

    pub fn error_kind(&self) -> ErrorKind {
        self.error
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }

    pub fn exit_code(&self) -> i32 {
        match self.result {
            ResultKind::Ok | ResultKind::Noop => 0,
            ResultKind::Conflict => self.error.exit_code().max(2),
            // partial: the failing unit's category decides (net=1, config=3,
            // fs/verify/busy=4).
            ResultKind::Partial | ResultKind::Error => self.error.exit_code().max(1),
        }
    }

    /// The machine result object emitted by `--json`.
    ///
    /// Stable fields: `schema`, `protocol`, `event`, `action`, `ok`, `result`,
    /// `error`, `direction`, `version`, `units`, `conflict_units`,
    /// `conflict_path`, `cloud`, `local`. `detail` is human text and is not
    /// covered by the compatibility promise.
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("schema".to_string(), json!(SCHEMA));
        object.insert("protocol".to_string(), json!(PROTOCOL));
        object.insert("event".to_string(), json!("result"));
        object.insert("action".to_string(), json!(self.action));
        object.insert(
            "ok".to_string(),
            json!(matches!(self.result, ResultKind::Ok | ResultKind::Noop)),
        );
        object.insert("result".to_string(), json!(self.result.as_str()));
        object.insert("error".to_string(), json!(self.error.as_str()));
        if let Some(direction) = self.direction {
            object.insert("direction".to_string(), json!(direction.as_str()));
        }
        if let Some(version) = self.version {
            object.insert("version".to_string(), json!(version));
        }
        object.insert("detail".to_string(), json!(one_line(&self.detail)));
        if let Some(info) = &self.conflict_info {
            if let Some(value) = info.cloud_side().to_json().as_object() {
                object.insert("cloud".to_string(), Value::Object(value.clone()));
            }
            if let Some(value) = info.local_side().to_json().as_object() {
                object.insert("local".to_string(), Value::Object(value.clone()));
            }
        }
        if let Some(path) = &self.conflict {
            object.insert("conflict_path".to_string(), json!(path.to_string_lossy()));
        }
        let conflicts: Vec<&str> = self
            .units
            .iter()
            .filter(|unit| matches!(unit.result, ResultKind::Conflict))
            .map(|unit| unit.kind.as_str())
            .collect();
        if !conflicts.is_empty() {
            object.insert("conflict_units".to_string(), json!(conflicts));
        }
        if !self.units.is_empty() {
            object.insert(
                "units".to_string(),
                Value::Array(self.units.iter().map(UnitOutcome::to_json).collect()),
            );
        }
        if let Some(data) = &self.data {
            object.insert("data".to_string(), data.clone());
        }
        Value::Object(object)
    }

    /// The final `LINKSLOT_*` block, in the fixed order of the stdout contract.
    pub fn print(&self, out: &mut dyn Write) -> io::Result<()> {
        write_line(out, "LINKSLOT_ACTION", self.action)?;
        write_line(out, "LINKSLOT_RESULT", self.result.as_str())?;
        if let Some(direction) = self.direction {
            write_line(out, "LINKSLOT_DIRECTION", direction.as_str())?;
        }
        if let Some(version) = self.version {
            write_line(out, "LINKSLOT_VERSION", &version.to_string())?;
        }
        write_line(out, "LINKSLOT_ERROR", self.error.as_str())?;
        write_line(out, "LINKSLOT_DETAIL", &one_line(&self.detail))?;
        if let Some(info) = &self.conflict_info {
            if let Some(version) = info.cloud_version {
                write_line(out, "LINKSLOT_CLOUD_VERSION", &version.to_string())?;
            }
            if let Some(device) = &info.cloud_device {
                write_line(out, "LINKSLOT_CLOUD_DEVICE", device)?;
            }
            if let Some(updated) = &info.cloud_updated {
                write_line(out, "LINKSLOT_CLOUD_UPDATED", updated)?;
            }
            if let Some(version) = info.local_version {
                write_line(out, "LINKSLOT_LOCAL_VERSION", &version.to_string())?;
            }
            if let Some(device) = &info.local_device {
                write_line(out, "LINKSLOT_LOCAL_DEVICE", device)?;
            }
            if let Some(updated) = &info.local_updated {
                write_line(out, "LINKSLOT_LOCAL_UPDATED", updated)?;
            }
        }
        if let Some(path) = &self.conflict {
            write_line(out, "LINKSLOT_CONFLICT", &path.to_string_lossy())?;
        }
        if let Some(data) = &self.data {
            write_line(out, "LINKSLOT_DATA", &data.to_string())?;
        }
        for unit in &self.units {
            let prefix = unit.prefix();
            write_line(
                out,
                &format!("LINKSLOT_{prefix}_RESULT"),
                unit.result.as_str(),
            )?;
            if let Some(direction) = unit.direction {
                write_line(
                    out,
                    &format!("LINKSLOT_{prefix}_DIRECTION"),
                    direction.as_str(),
                )?;
            }
            if let Some(version) = unit.version {
                write_line(
                    out,
                    &format!("LINKSLOT_{prefix}_VERSION"),
                    &version.to_string(),
                )?;
            }
            if matches!(unit.result, ResultKind::Conflict | ResultKind::Error) {
                write_line(
                    out,
                    &format!("LINKSLOT_{prefix}_ERROR"),
                    unit.error.as_str(),
                )?;
            }
            if let Some(side) = &unit.cloud {
                write_side(out, &prefix, "CLOUD", side)?;
            }
            if let Some(side) = &unit.local {
                write_side(out, &prefix, "LOCAL", side)?;
            }
        }
        for unit in &self.units {
            if unit.result == ResultKind::Conflict {
                write_line(out, "LINKSLOT_CONFLICT_UNIT", unit.kind.as_str())?;
            }
        }
        out.flush()
    }

    /// Short human readable summary for stderr.
    pub fn summary(&self) -> String {
        match self.result {
            ResultKind::Ok => match self.version {
                Some(v) => format!("{}（版本 {v}）", self.detail),
                None => self.detail.clone(),
            },
            ResultKind::Noop | ResultKind::Partial | ResultKind::Conflict | ResultKind::Error => {
                self.detail.clone()
            }
        }
    }
}

fn write_line(out: &mut dyn Write, key: &str, value: &str) -> io::Result<()> {
    writeln!(out, "{key}={value}")
}

/// Emit one unit side's optional fields (`LINKSLOT_{P}_{SIDE}_VERSION` etc.).
fn write_side(out: &mut dyn Write, prefix: &str, side: &str, info: &UnitSide) -> io::Result<()> {
    if let Some(version) = info.version {
        write_line(
            out,
            &format!("LINKSLOT_{prefix}_{side}_VERSION"),
            &version.to_string(),
        )?;
    }
    if let Some(device) = &info.device {
        write_line(out, &format!("LINKSLOT_{prefix}_{side}_DEVICE"), device)?;
    }
    if let Some(updated) = &info.updated {
        write_line(out, &format!("LINKSLOT_{prefix}_{side}_UPDATED"), updated)?;
    }
    if let Some(files) = info.files {
        write_line(
            out,
            &format!("LINKSLOT_{prefix}_{side}_FILES"),
            &files.to_string(),
        )?;
    }
    Ok(())
}

/// Collapse a message to a single printable line (the contract forbids
/// newlines inside `LINKSLOT_*` values).
pub fn one_line(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    let mut last_space = false;
    for ch in text.chars() {
        let ch = if ch.is_control() { ' ' } else { ch };
        if ch == ' ' {
            if last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        cleaned.push(ch);
    }
    cleaned.trim().to_string()
}

/// Writes stage lines and human readable diagnostics, and appends to the log.
pub struct Reporter<'a> {
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
    verbose: bool,
    level: LogLevel,
    log: Option<File>,
    log_path: Option<PathBuf>,
    last_stage: Option<Stage>,
    /// When true, stdout carries newline-delimited JSON (`--json`).
    json: bool,
}

impl<'a> Reporter<'a> {
    /// Historical configuration: the legacy linkSlot log path and level file.
    pub fn new(root: &Path, verbose: bool, out: &'a mut dyn Write, err: &'a mut dyn Write) -> Self {
        Reporter::new_with_log(LogSettings::legacy(root), verbose, out, err)
    }

    /// Explicit log configuration (`--log-file` / `--log-level` / env).
    pub fn new_with_log(
        settings: LogSettings,
        verbose: bool,
        out: &'a mut dyn Write,
        err: &'a mut dyn Write,
    ) -> Self {
        let log_path = settings.file.clone();
        let log = log_path.as_deref().and_then(open_log);
        Reporter {
            out,
            err,
            verbose,
            level: settings.level,
            log,
            log_path,
            last_stage: None,
            json: false,
        }
    }

    /// Switch stdout to the JSON contract (`--json`).
    pub fn with_json(mut self, json: bool) -> Self {
        self.json = json;
        self
    }

    pub fn is_json(&self) -> bool {
        self.json
    }

    /// Write one NDJSON event line and flush it.
    fn event(&mut self, mut value: Value) {
        if let Value::Object(object) = &mut value {
            object.insert("schema".to_string(), json!(SCHEMA));
            object.insert("protocol".to_string(), json!(PROTOCOL));
        }
        let line = serde_json::to_string(&value).unwrap_or_default();
        if writeln!(self.out, "{line}").is_ok() {
            let _ = self.out.flush();
        }
    }

    pub fn verbose(&self) -> bool {
        self.verbose
    }

    pub fn level(&self) -> LogLevel {
        self.level
    }

    pub fn log_path(&self) -> Option<&Path> {
        self.log_path.as_deref()
    }

    /// Emit `LINKSLOT_STAGE=<stage>` when the stage changes; flushed at once so
    /// the Slot panel can poll it line by line.
    ///
    /// A broken stdout pipe must not abort a sync (the frontend may have
    /// cancelled); write errors are logged and ignored.
    pub fn stage(&mut self, stage: Stage) {
        if self.last_stage == Some(stage) {
            return;
        }
        self.last_stage = Some(stage);
        if self.json {
            self.event(json!({"event": "stage", "stage": stage.as_str()}));
        } else if writeln!(self.out, "LINKSLOT_STAGE={}", stage.as_str()).is_ok() {
            let _ = self.out.flush();
        }
        self.log("stage", stage.as_str());
    }

    /// Emit an early `LINKSLOT_DIRECTION=` line as soon as `sync` has decided
    /// where the data will flow. This happens before the first byte is
    /// transferred so the Slot animation can react immediately; the final
    /// block repeats the same key.
    ///
    /// Write errors are intentionally ignored (cancelled frontend).
    pub fn direction(&mut self, direction: Direction) {
        if self.json {
            self.event(json!({"event": "direction", "direction": direction.as_str()}));
        } else if writeln!(self.out, "LINKSLOT_DIRECTION={}", direction.as_str()).is_ok() {
            let _ = self.out.flush();
        }
        self.log("direction", direction.as_str());
    }

    /// Write one raw stdout line without echoing it to the log.
    pub fn raw_stdout(&mut self, line: &str) {
        let _ = writeln!(self.out, "{line}");
        let _ = self.out.flush();
    }

    /// Emit one `event:"lan"` NDJSON event in JSON mode. Pairing events carry
    /// the one-time code/URI, so this method never writes to the log file.
    pub fn lan_event(&mut self, event_type: &str, data: Value) {
        if self.json {
            self.event(json!({
                "event": "lan",
                "type": event_type,
                "action": "lan.host",
                "data": data,
            }));
        }
    }

    /// Human-facing line on stderr that must never reach the persistent log
    /// (used for pairing codes / URIs outside JSON mode).
    pub fn stderr_only(&mut self, message: impl AsRef<str>) {
        let _ = writeln!(self.err, "{}", message.as_ref());
        let _ = self.err.flush();
    }

    /// Human readable progress (shown regardless of `--verbose`, stderr only).
    pub fn progress(&mut self, message: impl AsRef<str>) {
        let message = message.as_ref();
        let _ = writeln!(self.err, "{message}");
        let _ = self.err.flush();
        self.log("progress", message);
    }

    /// Detail lines: stderr only with `--verbose`, written when the log level
    /// is `info` or `debug`.
    pub fn info(&mut self, message: impl AsRef<str>) {
        let message = message.as_ref();
        if self.verbose {
            let _ = writeln!(self.err, "[linksave] {message}");
            let _ = self.err.flush();
        }
        self.log("info", message);
    }

    /// Verbose diagnostic lines, written only at the `debug` level.
    pub fn debug(&mut self, message: impl AsRef<str>) {
        let message = message.as_ref();
        if self.verbose {
            let _ = writeln!(self.err, "[linksave:debug] {message}");
            let _ = self.err.flush();
        }
        self.log("debug", message);
    }

    /// Warning: always stderr (short, actionable) and the log.
    pub fn warn(&mut self, message: impl AsRef<str>) {
        let message = message.as_ref();
        let _ = writeln!(self.err, "linksave: 警告：{message}");
        let _ = self.err.flush();
        self.log("warn", message);
    }

    /// Final human readable summary line.
    pub fn summary(&mut self, outcome: &Outcome) {
        let line = format!("linksave: {}", outcome.summary());
        let _ = writeln!(self.err, "{line}");
        let _ = self.err.flush();
        self.log(
            match outcome.result() {
                ResultKind::Error => "error",
                ResultKind::Conflict => "conflict",
                _ => "ok",
            },
            &format!(
                "{} result={} error={} {}",
                outcome.action,
                outcome.result().as_str(),
                outcome.error_kind().as_str(),
                line
            ),
        );
    }

    /// Emit the final `LINKSLOT_*` block (must be the last thing on stdout)
    /// plus the human summary on stderr.
    pub fn finish(&mut self, outcome: &Outcome) {
        if self.json {
            let value = outcome.to_json();
            self.event(value);
        } else if let Err(err) = outcome.print(&mut *self.out) {
            self.log("error", &format!("写 stdout 失败：{err}"));
        }
        self.summary(outcome);
    }

    pub fn log(&mut self, level: &str, message: &str) {
        if LogLevel::rank(level) > LogLevel::rank(self.level.as_str()) {
            return;
        }
        let Some(file) = self.log.as_mut() else {
            return;
        };
        let _ = writeln!(
            file,
            "{} [{level}] {}",
            util::now_iso8601(),
            one_line(message)
        );
        let _ = file.flush();
    }
}

fn open_log(path: &Path) -> Option<File> {
    let dir = path.parent()?;
    std::fs::create_dir_all(dir).ok()?;
    OpenOptions::new().create(true).append(true).open(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(outcome: &Outcome) -> String {
        let mut buf: Vec<u8> = Vec::new();
        outcome.print(&mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn prints_fixed_block_order() {
        let info = ConflictInfo {
            cloud_version: Some(8),
            cloud_device: Some("rg34xx-other".to_string()),
            cloud_updated: Some("2026-10-20T10:00:00Z".to_string()),
            local_version: Some(7),
            local_device: Some("rg34xx-test".to_string()),
            local_updated: Some("2026-10-19T09:00:00Z".to_string()),
        };
        let outcome = Outcome::ok("sync", Some(9), "推送成功")
            .with_direction(Direction::Upload)
            .with_conflict(Some(PathBuf::from("/mnt/sdcard/States/x.conflict")))
            .with_conflict_info(info);
        let text = render(&outcome);
        let keys: Vec<&str> = text
            .lines()
            .map(|line| line.split('=').next().unwrap())
            .collect();
        assert_eq!(
            keys,
            [
                "LINKSLOT_ACTION",
                "LINKSLOT_RESULT",
                "LINKSLOT_DIRECTION",
                "LINKSLOT_VERSION",
                "LINKSLOT_ERROR",
                "LINKSLOT_DETAIL",
                "LINKSLOT_CLOUD_VERSION",
                "LINKSLOT_CLOUD_DEVICE",
                "LINKSLOT_CLOUD_UPDATED",
                "LINKSLOT_LOCAL_VERSION",
                "LINKSLOT_LOCAL_DEVICE",
                "LINKSLOT_LOCAL_UPDATED",
                "LINKSLOT_CONFLICT"
            ]
        );
        assert!(text.contains("LINKSLOT_RESULT=ok"));
        assert!(text.contains("LINKSLOT_ERROR=none"));
        assert!(text.contains("LINKSLOT_DIRECTION=upload"));
    }

    #[test]
    fn optional_conflict_keys_are_omitted_when_unknown() {
        let info = ConflictInfo {
            cloud_version: Some(2),
            local_device: Some("rg34xx-test".to_string()),
            ..ConflictInfo::default()
        };
        let outcome = Outcome::conflict("sync", ErrorKind::NoCache, "无法判断", None)
            .with_conflict_info(info);
        let text = render(&outcome);
        assert!(text.contains("LINKSLOT_CLOUD_VERSION=2"));
        assert!(text.contains("LINKSLOT_LOCAL_DEVICE=rg34xx-test"));
        assert!(!text.contains("LINKSLOT_CLOUD_DEVICE"));
        assert!(!text.contains("LINKSLOT_CLOUD_UPDATED"));
        assert!(!text.contains("LINKSLOT_LOCAL_VERSION"));
        assert!(!text.contains("LINKSLOT_LOCAL_UPDATED"));
        assert!(!text.contains("LINKSLOT_DIRECTION"));
        assert!(!text.contains("LINKSLOT_CONFLICT="));
    }

    #[test]
    fn empty_conflict_info_is_not_printed() {
        let outcome = Outcome::conflict("sync", ErrorKind::Forked, "分叉", None)
            .with_conflict_info(ConflictInfo::default());
        assert!(outcome.conflict_info().is_none());
        assert!(!render(&outcome).contains("LINKSLOT_CLOUD_"));
    }

    #[test]
    fn omits_version_and_conflict_when_unknown() {
        let outcome = Outcome::noop("pull", "已是最新");
        let text = render(&outcome);
        assert!(!text.contains("LINKSLOT_VERSION"));
        assert!(!text.contains("LINKSLOT_CONFLICT"));
        assert!(text.contains("LINKSLOT_RESULT=noop"));
        assert!(text.contains("LINKSLOT_ERROR=none"));
    }

    #[test]
    fn conflict_outcome_uses_conflict_exit_code() {
        let outcome = Outcome::conflict("push", ErrorKind::RemoteNewer, "云端更新", None);
        assert_eq!(outcome.exit_code(), 2);
        assert_eq!(outcome.result(), ResultKind::Conflict);
        let text = render(&outcome);
        assert!(text.contains("LINKSLOT_ERROR=remote-newer"));
    }

    #[test]
    fn prints_per_unit_keys_and_conflict_units() {
        let side = |version| UnitSide {
            version: Some(version),
            device: Some("rg34xx-a".to_string()),
            updated: Some("2026-10-22T21:00:00Z".to_string()),
            files: Some(4),
        };
        let outcome = Outcome::ok("sync", None, "已同步：即时 v2 / 电池 v3").with_units(vec![
            UnitOutcome {
                kind: Kind::State,
                result: ResultKind::Ok,
                direction: Some(Direction::Upload),
                version: Some(2),
                error: ErrorKind::None,
                cloud: Some(side(2)),
                local: Some(side(2)),
            },
            UnitOutcome {
                kind: Kind::Sav,
                result: ResultKind::Conflict,
                direction: None,
                version: None,
                error: ErrorKind::Forked,
                cloud: Some(side(3)),
                local: Some(side(3)),
            },
        ]);
        let text = render(&outcome);
        assert!(text.contains("LINKSLOT_STATE_RESULT=ok"));
        assert!(text.contains("LINKSLOT_STATE_DIRECTION=upload"));
        assert!(text.contains("LINKSLOT_STATE_VERSION=2"));
        assert!(text.contains("LINKSLOT_STATE_CLOUD_FILES=4"));
        assert!(text.contains("LINKSLOT_SAV_RESULT=conflict"));
        assert!(text.contains("LINKSLOT_SAV_ERROR=forked"));
        assert!(text.contains("LINKSLOT_SAV_CLOUD_VERSION=3"));
        assert!(text.contains("LINKSLOT_CONFLICT_UNIT=sav"));
        assert!(!text.contains("LINKSLOT_CONFLICT_UNIT=state"));
        // Per-unit blocks come after the legacy block.
        assert!(
            text.find("LINKSLOT_STATE_RESULT").unwrap() > text.find("LINKSLOT_DETAIL").unwrap()
        );
    }

    #[test]
    fn partial_result_uses_the_failing_category_exit_code() {
        let outcome = Outcome::partial("sync", ErrorKind::Net, "即时存档已同步，电池存档失败");
        assert_eq!(outcome.result(), ResultKind::Partial);
        assert_eq!(outcome.exit_code(), 1);
        let text = render(&outcome);
        assert!(text.contains("LINKSLOT_RESULT=partial"));
        assert!(text.contains("LINKSLOT_ERROR=net"));

        let outcome = Outcome::partial("sync", ErrorKind::Fs, "即时存档已同步，电池存档失败");
        assert_eq!(outcome.exit_code(), 4);
    }

    #[test]
    fn detail_is_single_line() {
        let outcome = Outcome::ok("push", None, "第一行\n第二行\r\n第三行");
        let text = render(&outcome);
        let detail = text
            .lines()
            .find(|line| line.starts_with("LINKSLOT_DETAIL="))
            .unwrap();
        assert_eq!(detail, "LINKSLOT_DETAIL=第一行 第二行 第三行");
    }

    #[test]
    fn reporter_emits_early_direction_before_stage() {
        let root = std::env::temp_dir().join(format!("linkslot-out-{}", util::unique_suffix()));
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        {
            let mut rep = Reporter::new(&root, true, &mut out, &mut err);
            rep.direction(Direction::Download);
            rep.stage(Stage::Download);
        }
        let out = String::from_utf8(out).unwrap();
        assert_eq!(
            out,
            "LINKSLOT_DIRECTION=download\nLINKSLOT_STAGE=download\n"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reporter_emits_stage_only_on_change() {
        let root = std::env::temp_dir().join(format!("linkslot-out-{}", util::unique_suffix()));
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        {
            let mut rep = Reporter::new(&root, true, &mut out, &mut err);
            rep.stage(Stage::Net);
            rep.stage(Stage::Net);
            rep.stage(Stage::Connect);
            rep.info("细节");
            rep.progress("正在连接网络");
        }
        let out = String::from_utf8(out).unwrap();
        assert_eq!(out, "LINKSLOT_STAGE=net\nLINKSLOT_STAGE=connect\n");
        let err = String::from_utf8(err).unwrap();
        assert!(err.contains("正在连接网络"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn log_level_filters_debug_lines_but_keeps_warnings() {
        let root = std::env::temp_dir().join(format!("linkslot-out-{}", util::unique_suffix()));
        std::fs::create_dir_all(root.join("linksave/Config")).unwrap();
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        {
            let mut rep = Reporter::new(&root, false, &mut out, &mut err);
            rep.info("普通信息");
            rep.debug("wifi debug 细节");
            rep.warn("警告保留");
        }
        let text = std::fs::read_to_string(crate::paths::log_file(&root)).unwrap();
        assert!(text.contains("[info] 普通信息"));
        assert!(!text.contains("wifi debug 细节"));
        assert!(text.contains("[warn] 警告保留"));

        std::fs::write(crate::paths::log_level_file(&root), "debug\n").unwrap();
        {
            let mut rep = Reporter::new(&root, false, &mut out, &mut err);
            rep.debug("wifi debug 细节");
        }
        let text = std::fs::read_to_string(crate::paths::log_file(&root)).unwrap();
        assert!(text.contains("[debug] wifi debug 细节"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_log_level_falls_back_to_info() {
        let root = std::env::temp_dir().join(format!("linkslot-out-{}", util::unique_suffix()));
        std::fs::create_dir_all(root.join("linksave/Config")).unwrap();
        std::fs::write(crate::paths::log_level_file(&root), "verbose-please\n").unwrap();
        assert_eq!(read_log_level(&root), LogLevel::Info);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_log_settings_resolve_relative_paths_against_the_root() {
        let root = std::env::temp_dir().join(format!("linkslot-out-{}", util::unique_suffix()));
        let settings = LogSettings::resolve(
            &root,
            &Default::default(),
            Some("logs/custom.log"),
            Some(LogLevel::Debug),
        )
        .unwrap();
        assert_eq!(settings.file, Some(root.join("logs/custom.log")));
        assert_eq!(settings.level, LogLevel::Debug);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_log_settings_keep_absolute_paths() {
        let root = std::env::temp_dir().join(format!("linkslot-out-{}", util::unique_suffix()));
        let elsewhere =
            std::env::temp_dir().join(format!("linkslot-log-{}", util::unique_suffix()));
        let settings = LogSettings::resolve(
            &root,
            &Default::default(),
            Some(elsewhere.to_str().unwrap()),
            Some(LogLevel::Warn),
        )
        .unwrap();
        assert_eq!(settings.file, Some(elsewhere));
        assert_eq!(settings.level, LogLevel::Warn);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn log_file_can_be_disabled() {
        for value in ["", "-", "none", "off"] {
            let root = std::env::temp_dir().join(format!("linkslot-out-{}", util::unique_suffix()));
            let settings = LogSettings::resolve(
                &root,
                &Default::default(),
                Some(value),
                Some(LogLevel::Info),
            )
            .unwrap();
            assert_eq!(
                settings.file, None,
                "value {value:?} should disable the file"
            );
        }
    }

    #[test]
    fn a_reporter_without_a_log_file_still_reports_to_stderr() {
        let root = std::env::temp_dir().join(format!("linkslot-out-{}", util::unique_suffix()));
        let mut out: Vec<u8> = Vec::new();
        let mut err: Vec<u8> = Vec::new();
        {
            let settings = LogSettings {
                file: None,
                level: LogLevel::Debug,
            };
            let mut rep = Reporter::new_with_log(settings, true, &mut out, &mut err);
            rep.debug("无日志文件");
        }
        assert!(String::from_utf8(err).unwrap().contains("无日志文件"));
        assert!(!crate::paths::log_file(&root).exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
