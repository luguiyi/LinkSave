//! Frontend profiles (`linksave/profile/1`).
//!
//! A profile describes the *frontend-specific* facts LinkSave must not hardcode:
//! platform directories, ROM extensions, core ids and the local state/sav
//! layout. linkSlot is just one profile (`linkslot`); `generic` is the neutral
//! default for a plain single-file frontend.
//!
//! # Scope of this implementation stage
//!
//! The profile parser/validator accepts the full `linksave/profile/1` shape,
//! but the sync engine currently applies only the parts that map onto the
//! existing two-unit model:
//!
//! - `platforms` (dir / cloud / rom_ext / cores);
//! - `roots` and `units.state.layout` (`ring` or `plain`);
//! - `units.state.scope` (`core`, `none` or `label`) and the local path
//!   templates (`units.state.local` / `units.sav.local`);
//! - extra units (`units.<name>`): single-file or directory/ring, with their
//!   own cloud directory.
//!
//! Cloud templates are constrained to the canonical V2 layout and `units` must
//! contain `state` + `sav`; extra units are single-file or ring-directory, and
//! `sav` is still single-file. `units.state.files` patterns are applied to
//! scanning, pull replacement and meta validation. Those limits are enforced
//! here instead of silently ignoring a profile field.
//!
//! Installation is per-thread state, exactly like [`crate::layout`] and
//! [`crate::model::custom`]: the CLI installs one profile before parsing so
//! platform/core validation and local paths all see it.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{LinkError, Result};
use crate::layout::{LocalLayout, StateLayout};

/// Schema identifier of a profile document.
pub const SCHEMA: &str = "linksave/profile/1";
/// Built-in profiles shipped with the binary.
pub const BUILTINS: [&str; 2] = ["linkslot", "generic"];
/// Ring size the engine currently implements (the profile field is reserved).
pub const ENGINE_RING_MAX: usize = crate::unit::RING_MAX;

const MAX_PLATFORM: usize = 200;
const MAX_CORE: usize = 32;
const MAX_PROFILE_ID: usize = 64;
const MAX_EXTENSION: usize = 16;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Profile {
    pub schema: String,
    pub id: String,
    pub platforms: Vec<PlatformDef>,
    #[serde(default)]
    pub roots: Roots,
    pub units: BTreeMap<String, UnitDef>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PlatformDef {
    /// Local directory name; also the CLI `--platform` value.
    pub dir: String,
    /// Cloud path segment. P1 requires it to equal `dir`.
    #[serde(default)]
    pub cloud: Option<String>,
    #[serde(default)]
    pub rom_ext: Vec<String>,
    #[serde(default)]
    pub cores: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Roots {
    #[serde(default = "default_games")]
    pub games: String,
    #[serde(default = "default_states")]
    pub states: String,
    #[serde(default = "default_saves")]
    pub saves: String,
}

impl Default for Roots {
    fn default() -> Roots {
        Roots {
            games: default_games(),
            states: default_states(),
            saves: default_saves(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct UnitDef {
    /// `none`, `core` or `label` (P1: state=core, sav=none).
    pub scope: String,
    /// Local path template. Directory templates end with `/`.
    #[serde(default)]
    pub local: String,
    /// Cloud path template (P1: canonical V2 layout only).
    #[serde(default)]
    pub cloud: String,
    #[serde(default)]
    pub files: FilesDef,
    /// `ring` or `plain`; only meaningful for the state unit.
    #[serde(default)]
    pub layout: Option<String>,
    #[serde(default)]
    pub ring: Option<RingDef>,
}

/// File-name globs for one unit (`*`, `?`).
///
/// For `units.state`, `patterns` is the local/cloud whitelist (must include the
/// primary `resume.state`), `thumbnail` only classifies thumbnails for ring
/// counting, and `primary` is currently fixed to `resume.state`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct FilesDef {
    #[serde(default)]
    pub primary: Option<String>,
    #[serde(default, rename = "match")]
    pub patterns: Vec<String>,
    #[serde(default)]
    pub thumbnail: Vec<String>,
    #[serde(default)]
    pub single: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RingDef {
    #[serde(default = "default_ring_max")]
    pub max: usize,
}

fn default_games() -> String {
    "roms".to_string()
}
fn default_states() -> String {
    "states".to_string()
}
fn default_saves() -> String {
    "saves".to_string()
}
fn default_ring_max() -> usize {
    ENGINE_RING_MAX
}

/// One loaded profile plus where it came from (for `profile show`).
#[derive(Clone, Debug)]
pub struct LoadedProfile {
    pub profile: Profile,
    pub source: String,
}

thread_local! {
    static PROFILE: RefCell<Option<LoadedProfile>> = const { RefCell::new(None) };
}

/// Install a profile for the current thread; also applies its local layout.
pub fn install(loaded: LoadedProfile) {
    let layout = layout_for(&loaded.profile);
    crate::layout::install(layout);
    PROFILE.with(|cell| *cell.borrow_mut() = Some(loaded));
}

/// Drop the profile and restore the built-in linkSlot layout.
pub fn clear() {
    PROFILE.with(|cell| *cell.borrow_mut() = None);
    crate::layout::reset();
}

/// True when a profile is installed.
pub fn active() -> bool {
    PROFILE.with(|cell| cell.borrow().is_some())
}

/// Run `f` with the installed profile, if any.
pub fn with<R>(f: impl FnOnce(Option<&LoadedProfile>) -> R) -> R {
    PROFILE.with(|cell| f(cell.borrow().as_ref()))
}

/// The installed profile (cloned) and its source.
pub fn current() -> Option<LoadedProfile> {
    PROFILE.with(|cell| cell.borrow().clone())
}

/// `--platform` validation when a profile is active.
///
/// `None` means "no profile, fall back to the legacy tables"; `Some(verdict)`
/// is the profile's answer.
pub fn check_platform(platform: &str) -> Option<Result<()>> {
    with(|loaded| {
        loaded.map(|loaded| {
            if loaded
                .profile
                .platforms
                .iter()
                .any(|def| def.dir == platform)
            {
                Ok(())
            } else {
                Err(config_error(format!(
                    "profile {} 只认识平台 {}，收到 {platform:?}",
                    loaded.profile.id,
                    loaded.profile.platform_dirs().join("/")
                )))
            }
        })
    })
}

/// `--emulator` validation when a profile is active.
pub fn check_pair(platform: &str, emulator: &str) -> Option<Result<()>> {
    with(|loaded| {
        loaded.map(|loaded| {
            let Some(def) = loaded
                .profile
                .platforms
                .iter()
                .find(|def| def.dir == platform)
            else {
                return Err(config_error(format!(
                    "profile {} 只认识平台 {}",
                    loaded.profile.id,
                    loaded.profile.platform_dirs().join("/")
                )));
            };
            if def.cores.iter().any(|core| core == emulator) {
                Ok(())
            } else {
                Err(config_error(format!(
                    "profile {} 的 {platform} 只支持核心 {}，收到 {emulator:?}",
                    loaded.profile.id,
                    def.cores.join("/")
                )))
            }
        })
    })
}

/// ROM extensions for a platform when a profile is active.
pub fn rom_extensions(platform: &str) -> Option<Vec<String>> {
    with(|loaded| {
        loaded.map(|loaded| {
            loaded
                .profile
                .platforms
                .iter()
                .find(|def| def.dir == platform)
                .map(|def| def.rom_ext.clone())
                .unwrap_or_default()
        })
    })
}

/// Local template of the state unit, when a profile is active.
pub fn state_local_template() -> Option<String> {
    with(|loaded| {
        loaded.and_then(|loaded| {
            loaded
                .profile
                .units
                .get("state")
                .map(|unit| unit.local.clone())
        })
    })
}

/// File patterns of the state unit, when a profile is active.
pub fn state_files() -> Option<FilesDef> {
    with(|loaded| {
        loaded
            .and_then(|loaded| loaded.profile.units.get("state"))
            .map(|unit| unit.files.clone())
    })
}

/// Local template of one unit by name.
pub fn unit_local_template(name: &str) -> Option<String> {
    with(|loaded| {
        loaded
            .and_then(|loaded| loaded.profile.units.get(name))
            .map(|unit| unit.local.clone())
    })
}

/// Scope of one unit by name.
pub fn unit_scope(name: &str) -> Option<String> {
    with(|loaded| {
        loaded
            .and_then(|loaded| loaded.profile.units.get(name))
            .map(|unit| unit.scope.clone())
    })
}

/// File patterns of one unit by name.
pub fn unit_files(name: &str) -> Option<FilesDef> {
    with(|loaded| {
        loaded
            .and_then(|loaded| loaded.profile.units.get(name))
            .map(|unit| unit.files.clone())
    })
}

/// Unit names declared by the active profile, `state`/`sav` first.
///
/// Without a profile the legacy two-unit set is returned. The order is stable
/// so `layout.json` and stdout stay deterministic.
pub fn unit_names() -> Vec<String> {
    let mut names: Vec<String> = with(|loaded| {
        loaded.map(|loaded| loaded.profile.units.keys().cloned().collect::<Vec<_>>())
    })
    .unwrap_or_else(|| vec!["state".to_string(), "sav".to_string()]);
    names.sort_by_key(|name| match name.as_str() {
        "state" => (0, String::new()),
        "sav" => (1, String::new()),
        _ => (2, name.clone()),
    });
    names
}

/// Cloud platform segment for a local platform directory.
///
/// A profile may map different local directories (`gba`, `GBA`) onto one cloud
/// segment; without a profile (or for an unknown dir) the local value is used.
pub fn cloud_platform(local: &str) -> String {
    with(|loaded| {
        loaded
            .and_then(|loaded| loaded.profile.platforms.iter().find(|def| def.dir == local))
            .map(|def| def.cloud.clone().unwrap_or_else(|| def.dir.clone()))
    })
    .unwrap_or_else(|| local.to_string())
}

/// True when any declared unit is scoped by core (default without a profile).
pub fn requires_core() -> bool {
    with(|loaded| {
        loaded.map(|loaded| {
            loaded
                .profile
                .units
                .values()
                .any(|unit| unit.scope == "core")
        })
    })
    .unwrap_or(true)
}

/// True when any declared unit is scoped by a user label.
pub fn uses_label() -> bool {
    with(|loaded| {
        loaded.map(|loaded| {
            loaded
                .profile
                .units
                .values()
                .any(|unit| unit.scope == "label")
        })
    })
    .unwrap_or(false)
}

/// Active state scope: `core` (default), `none`, or `label`.
pub fn state_scope() -> String {
    with(|loaded| {
        loaded
            .and_then(|loaded| loaded.profile.units.get("state"))
            .map(|unit| unit.scope.clone())
            .unwrap_or_else(|| "core".to_string())
    })
}

/// True when the active profile declares a core-less state unit
/// (`units.state.scope = "none"`). Without a profile the legacy core-scoped
/// behavior applies.
pub fn state_scope_is_none() -> bool {
    state_scope() == "none"
}

/// Local template of the sav unit, when a profile is active.
pub fn sav_local_template() -> Option<String> {
    with(|loaded| {
        loaded.and_then(|loaded| {
            loaded
                .profile
                .units
                .get("sav")
                .map(|unit| unit.local.clone())
        })
    })
}

/// Expand a local path template for a unit.
///
/// The template is validated at load time (relative, safe segments), and the
/// substituted values are already validated FAT segments, so the result stays
/// under the card root.
pub fn expand_local(
    template: &str,
    platform: &str,
    scope: &str,
    game: &str,
    root: &Path,
) -> PathBuf {
    let expanded = template
        .replace("{states}", &crate::layout::states_root())
        .replace("{saves}", &crate::layout::saves_root())
        .replace("{games}", &crate::layout::games_root())
        .replace("{platform}", platform)
        .replace("{core}", scope)
        .replace("{label}", scope)
        .replace("{scope}", scope)
        .replace("{game}", game);
    root.join(expanded.trim_end_matches('/'))
}

impl Profile {
    /// Parse and validate a profile document.
    pub fn parse(text: &str) -> Result<Profile> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let profile: Profile = serde_json::from_str(text)
            .map_err(|error| config_error(format!("profile 解析失败：{error}")))?;
        profile.validate()?;
        Ok(profile)
    }

    /// Load a built-in name or a profile file.
    pub fn load(spec: &str) -> Result<LoadedProfile> {
        let spec = spec.trim();
        if spec.is_empty() {
            return Err(config_error("--profile 不能为空"));
        }
        if BUILTINS.contains(&spec) {
            let profile = builtin(spec).expect("builtin listed above");
            return Ok(LoadedProfile {
                source: format!("builtin:{spec}"),
                profile,
            });
        }
        let path = Path::new(spec);
        if !path.is_file() {
            return Err(config_error(format!(
                "未知 profile {spec:?}（内置：{}；或给一个 profile JSON 文件路径）",
                BUILTINS.join("/")
            )));
        }
        let text = std::fs::read_to_string(path).map_err(|error| {
            config_error(format!("无法读取 profile {}：{error}", path.display()))
        })?;
        Ok(LoadedProfile {
            profile: Profile::parse(&text)?,
            source: path.display().to_string(),
        })
    }

    pub fn platform_dirs(&self) -> Vec<String> {
        self.platforms.iter().map(|def| def.dir.clone()).collect()
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema != SCHEMA {
            return Err(config_error(format!(
                "profile schema 必须是 {SCHEMA:?}，收到 {:?}",
                self.schema
            )));
        }
        validate_id(&self.id, "profile.id", MAX_PROFILE_ID)?;
        if self.platforms.is_empty() {
            return Err(config_error("profile 至少要定义一个 platform"));
        }

        let mut dirs = BTreeSet::new();
        let mut clouds = BTreeSet::new();
        for def in &self.platforms {
            validate_segment(&def.dir, "platforms[].dir", MAX_PLATFORM)?;
            let cloud = def.cloud.as_deref().unwrap_or(&def.dir);
            validate_segment(cloud, "platforms[].cloud", MAX_PLATFORM)?;
            if !dirs.insert(def.dir.clone()) {
                return Err(config_error(format!(
                    "profile 里平台目录「{}」重复",
                    def.dir
                )));
            }
            if !clouds.insert(cloud.to_string()) {
                return Err(config_error(format!("profile 里云端平台段「{cloud}」重复")));
            }
            if def.rom_ext.is_empty() {
                return Err(config_error(format!(
                    "platform「{}」至少需要一个 rom_ext",
                    def.dir
                )));
            }
            let mut extensions = BTreeSet::new();
            for extension in &def.rom_ext {
                let normalized = validate_extension(extension)?;
                if !extensions.insert(normalized) {
                    return Err(config_error(format!("platform「{}」的扩展名重复", def.dir)));
                }
            }
            let mut cores = BTreeSet::new();
            for core in &def.cores {
                validate_core_id(core)?;
                if !cores.insert(core.as_str()) {
                    return Err(config_error(format!(
                        "platform「{}」的核心「{core}」重复",
                        def.dir
                    )));
                }
            }
        }

        self.roots.validate()?;

        if !self.units.contains_key("state") || !self.units.contains_key("sav") {
            return Err(config_error("profile 的 units 至少必须包含 state 与 sav"));
        }

        let state = self.units.get("state").expect("checked above");
        match state.scope.as_str() {
            "core" => {
                for def in &self.platforms {
                    if def.cores.is_empty() {
                        return Err(config_error(format!(
                            "scope=core 时 platform「{}」至少需要一个 core",
                            def.dir
                        )));
                    }
                }
                if state.cloud != "{platform}/{sha}/state/{scope}" {
                    return Err(config_error(
                        "scope=core 时 units.state.cloud 必须是 \"{platform}/{sha}/state/{scope}\"",
                    ));
                }
            }
            "none" => {
                if state.local.contains("{core}") || state.local.contains("{scope}") {
                    return Err(config_error(
                        "scope=none 时 units.state.local 不能包含 {core}/{scope}",
                    ));
                }
                if state.cloud != "{platform}/{sha}/state" {
                    return Err(config_error(
                        "scope=none 时 units.state.cloud 必须是 \"{platform}/{sha}/state\"",
                    ));
                }
            }
            "label" => {
                if state.local.contains("{core}") {
                    return Err(config_error(
                        "scope=label 时 units.state.local 不能包含 {core}，请使用 {label}/{scope}",
                    ));
                }
                if !state.local.contains("{label}") && !state.local.contains("{scope}") {
                    return Err(config_error(
                        "scope=label 时 units.state.local 必须包含 {label} 或 {scope}",
                    ));
                }
                if state.cloud != "{platform}/{sha}/state/{scope}" {
                    return Err(config_error(
                        "scope=label 时 units.state.cloud 必须是 \"{platform}/{sha}/state/{scope}\"",
                    ));
                }
            }
            other => {
                return Err(config_error(format!(
                    "units.state.scope 只支持 core/none/label（收到 {other:?}）"
                )));
            }
        }
        let sav = self.units.get("sav").expect("checked above");
        validate_scope(sav, "sav", "none")?;

        let state_layout = state.layout.as_deref().unwrap_or("ring");
        if !matches!(state_layout, "ring" | "plain") {
            return Err(config_error("units.state.layout 只支持 ring 或 plain"));
        }
        validate_template(&state.local, "units.state.local", MAX_PLATFORM)?;
        let state_is_dir = state.local.ends_with('/');
        if (state_layout == "ring") != state_is_dir {
            return Err(config_error(
                "units.state.local 必须与 layout 匹配：ring 以 `/` 结尾，plain 不以 `/` 结尾",
            ));
        }
        validate_template(&sav.local, "units.sav.local", MAX_PLATFORM)?;
        if sav.local.ends_with('/') {
            return Err(config_error(
                "units.sav.local 必须是文件路径，不能以 `/` 结尾",
            ));
        }
        if sav.local.contains("{core}") {
            return Err(config_error("units.sav.local 不能包含 {core}"));
        }

        if sav.cloud != "{platform}/{sha}/sav" {
            return Err(config_error(
                "units.sav.cloud 必须是 \"{platform}/{sha}/sav\"",
            ));
        }
        if let Some(ring) = &state.ring {
            if ring.max != ENGINE_RING_MAX {
                return Err(config_error(format!(
                    "P1 的 ring.max 固定为 {ENGINE_RING_MAX}，收到 {}",
                    ring.max
                )));
            }
        }
        if !state.files.patterns.is_empty()
            && !state
                .files
                .patterns
                .iter()
                .any(|pattern| crate::unit::glob_match(pattern, crate::unit::RESUME))
        {
            return Err(config_error(
                "units.state.files.match 必须覆盖主文件 resume.state",
            ));
        }
        if let Some(primary) = state.files.primary.as_deref() {
            if !primary.is_empty() && primary != crate::unit::RESUME {
                return Err(config_error(format!(
                    "units.state.files.primary 目前必须是 {}（云端主文件名固定）",
                    crate::unit::RESUME
                )));
            }
        }
        validate_files(&state.files, "units.state.files")?;
        validate_files(&sav.files, "units.sav.files")?;

        let mut extra_names: Vec<&String> = self
            .units
            .keys()
            .filter(|name| name.as_str() != "state" && name.as_str() != "sav")
            .collect();
        extra_names.sort();
        let mut extra_needs_cores = false;
        for name in extra_names {
            let unit = &self.units[name];
            crate::unit::validate_unit_name(name)?;
            let local_label = format!("units.{name}.local");
            validate_template(&unit.local, &local_label, MAX_PLATFORM)?;
            let local_is_dir = unit.local.ends_with('/');
            let layout =
                unit.layout
                    .as_deref()
                    .unwrap_or(if local_is_dir { "ring" } else { "plain" });
            if !matches!(layout, "ring" | "plain") {
                return Err(config_error(format!(
                    "units.{name}.layout 只支持 ring 或 plain"
                )));
            }
            if (layout == "ring") != local_is_dir {
                return Err(config_error(format!(
                    "units.{name}.local 必须与 layout 匹配：ring 以 `/` 结尾，plain 不以 `/` 结尾"
                )));
            }
            let cloud_none = format!("{{platform}}/{{sha}}/{name}");
            let cloud_scoped = format!("{{platform}}/{{sha}}/{name}/{{scope}}");
            match unit.scope.as_str() {
                "none" => {
                    if unit.local.contains("{core}")
                        || unit.local.contains("{label}")
                        || unit.local.contains("{scope}")
                    {
                        return Err(config_error(format!(
                            "{local_label} 在 scope=none 时不能包含 core/label/scope 变量"
                        )));
                    }
                    if unit.cloud != cloud_none {
                        return Err(config_error(format!(
                            "units.{name}.cloud 必须是 {cloud_none:?}"
                        )));
                    }
                }
                "core" => {
                    if !unit.local.contains("{core}") {
                        return Err(config_error(format!(
                            "{local_label} 在 scope=core 时必须包含 {{core}}"
                        )));
                    }
                    if unit.cloud != cloud_scoped {
                        return Err(config_error(format!(
                            "units.{name}.cloud 必须是 {cloud_scoped:?}"
                        )));
                    }
                    extra_needs_cores = true;
                }
                "label" => {
                    if unit.local.contains("{core}") {
                        return Err(config_error(format!(
                            "{local_label} 在 scope=label 时不能包含 {{core}}"
                        )));
                    }
                    if !unit.local.contains("{label}") && !unit.local.contains("{scope}") {
                        return Err(config_error(format!(
                            "{local_label} 在 scope=label 时必须包含 {{label}} 或 {{scope}}"
                        )));
                    }
                    if unit.cloud != cloud_scoped {
                        return Err(config_error(format!(
                            "units.{name}.cloud 必须是 {cloud_scoped:?}"
                        )));
                    }
                }
                other => {
                    return Err(config_error(format!(
                        "units.{name}.scope 只支持 core/none/label（收到 {other:?}）"
                    )));
                }
            }
            if unit.files.patterns.is_empty() {
                return Err(config_error(format!(
                    "units.{name}.files.match 不能为空（决定该单元的文件白名单）"
                )));
            }
            validate_files(&unit.files, &format!("units.{name}.files"))?;
        }
        if extra_needs_cores {
            for def in &self.platforms {
                if def.cores.is_empty() {
                    return Err(config_error(format!(
                        "有 scope=core 的附加单元时 platform「{}」至少需要一个 core",
                        def.dir
                    )));
                }
            }
        }
        Ok(())
    }
}

impl Roots {
    fn validate(&self) -> Result<()> {
        for (label, root) in [
            ("roots.states", &self.states),
            ("roots.saves", &self.saves),
            ("roots.games", &self.games),
        ] {
            crate::layout::validate_root(root)
                .map_err(|detail| config_error(format!("profile {label} 无效：{detail}")))?;
        }
        if self.states == self.saves || self.states == self.games || self.saves == self.games {
            return Err(config_error(
                "profile 的 roots 不能有重复目录（states/saves/games 必须不同）",
            ));
        }
        Ok(())
    }
}

/// Local layout implied by a profile.
pub fn layout_for(profile: &Profile) -> LocalLayout {
    let single = profile
        .units
        .get("state")
        .and_then(|unit| unit.layout.as_deref())
        .is_some_and(|layout| layout == "plain");
    LocalLayout {
        states_root: profile.roots.states.clone(),
        saves_root: profile.roots.saves.clone(),
        games_root: profile.roots.games.clone(),
        state_layout: if single {
            StateLayout::Single
        } else {
            StateLayout::Ring
        },
    }
}

// ---------------------------------------------------------------------------
// Built-in profiles
// ---------------------------------------------------------------------------

/// Look up a built-in profile by name.
pub fn builtin(name: &str) -> Option<Profile> {
    let layout = match name {
        "linkslot" => "ring",
        "generic" => "plain",
        _ => return None,
    };
    let generic = name == "generic";
    let platforms = builtin_platforms();
    let mut units = BTreeMap::new();
    units.insert(
        "state".to_string(),
        UnitDef {
            scope: if generic { "none" } else { "core" }.to_string(),
            local: if layout == "ring" {
                "{states}/{platform}/{core}/{game}/".to_string()
            } else {
                "{states}/{platform}/{game}.state".to_string()
            },
            cloud: if generic {
                "{platform}/{sha}/state".to_string()
            } else {
                "{platform}/{sha}/state/{scope}".to_string()
            },
            files: FilesDef {
                primary: Some("resume.state".to_string()),
                patterns: if layout == "ring" {
                    vec!["*.state".to_string(), "*.png".to_string()]
                } else {
                    vec!["*.state".to_string()]
                },
                thumbnail: if layout == "ring" {
                    vec!["*.png".to_string()]
                } else {
                    Vec::new()
                },
                single: false,
            },
            layout: Some(layout.to_string()),
            ring: (layout == "ring").then_some(RingDef {
                max: ENGINE_RING_MAX,
            }),
        },
    );
    units.insert(
        "sav".to_string(),
        UnitDef {
            scope: "none".to_string(),
            local: "{saves}/{platform}/{game}.sav".to_string(),
            cloud: "{platform}/{sha}/sav".to_string(),
            files: FilesDef {
                primary: None,
                patterns: vec!["*.sav".to_string(), "*.srm".to_string()],
                thumbnail: Vec::new(),
                single: true,
            },
            layout: None,
            ring: None,
        },
    );
    Some(Profile {
        schema: SCHEMA.to_string(),
        id: name.to_string(),
        platforms,
        roots: if generic {
            Roots {
                games: "roms".to_string(),
                states: "states".to_string(),
                saves: "saves".to_string(),
            }
        } else {
            Roots {
                games: "Games".to_string(),
                states: "States".to_string(),
                saves: "Saves".to_string(),
            }
        },
        units,
    })
}

fn builtin_platforms() -> Vec<PlatformDef> {
    let mut platforms = Vec::new();
    for machine in crate::model::MACHINES {
        let mut cores: Vec<String> = machine
            .cores
            .iter()
            .map(|core| (*core).to_string())
            .collect();
        for core in crate::model::CORES {
            if core.machines.iter().any(|id| id.0 == machine.dir)
                && !cores.iter().any(|known| known == core.id.0)
            {
                cores.push(core.id.0.to_string());
            }
        }
        platforms.push(PlatformDef {
            dir: machine.dir.to_string(),
            cloud: None,
            rom_ext: machine
                .rom_ext
                .iter()
                .map(|extension| (*extension).to_string())
                .collect(),
            cores,
        });
    }
    platforms
}

// ---------------------------------------------------------------------------
// Validation helpers
// ---------------------------------------------------------------------------

/// Profile errors name the exact file/field, so the generic "check config.toml"
/// hint would be misleading.
fn config_error(message: impl Into<String>) -> LinkError {
    LinkError::config(message).without_hint()
}

fn validate_scope(unit: &UnitDef, name: &str, expected: &str) -> Result<()> {
    if unit.scope != expected {
        return Err(config_error(format!(
            "P1 只支持 units.{name}.scope = {expected:?}，收到 {:?}",
            unit.scope
        )));
    }
    Ok(())
}

fn validate_id(value: &str, label: &str, max: usize) -> Result<()> {
    if value.is_empty() || value.len() > max {
        return Err(config_error(format!("{label} 必须是 1–{max} 个字符的标识")));
    }
    let mut chars = value.chars();
    if !chars.next().is_some_and(|ch| ch.is_ascii_alphanumeric()) {
        return Err(config_error(format!("{label} 必须以字母或数字开头")));
    }
    if !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') {
        return Err(config_error(format!("{label} 只能包含字母、数字、_ 和 -")));
    }
    Ok(())
}

fn validate_segment(value: &str, label: &str, max: usize) -> Result<()> {
    if value.is_empty() || value.len() > max {
        return Err(config_error(format!("{label} 必须是 1–{max} 字节的路径段")));
    }
    if value == "." || value == ".." {
        return Err(config_error(format!("{label} 不能是 . 或 ..")));
    }
    for ch in value.chars() {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            return Err(config_error(format!("{label} 含非法字符 {ch:?}")));
        }
    }
    Ok(())
}

fn validate_extension(value: &str) -> Result<String> {
    let normalized = value
        .strip_prefix('.')
        .unwrap_or(value)
        .to_ascii_lowercase();
    if normalized.is_empty() || normalized.len() > MAX_EXTENSION {
        return Err(config_error(format!(
            "rom_ext {value:?} 必须是 1–{MAX_EXTENSION} 个字符"
        )));
    }
    if !normalized.chars().all(|ch| ch.is_ascii_alphanumeric()) {
        return Err(config_error(format!(
            "rom_ext {value:?} 只能包含字母和数字"
        )));
    }
    Ok(normalized)
}

fn validate_core_id(value: &str) -> Result<()> {
    validate_id(value, "core id", MAX_CORE)
}

fn validate_template(template: &str, label: &str, max: usize) -> Result<()> {
    if template.is_empty() {
        return Err(config_error(format!("{label} 不能为空")));
    }
    if template.starts_with('/') || template.starts_with('\\') {
        return Err(config_error(format!("{label} 必须是相对路径")));
    }
    for ch in template.chars() {
        if ch.is_control() || ch == '\\' {
            return Err(config_error(format!("{label} 含非法字符")));
        }
    }
    let segments: Vec<&str> = template.split('/').collect();
    for (index, segment) in segments.iter().enumerate() {
        if segment.is_empty() {
            if index + 1 == segments.len() {
                continue; // trailing slash marks a directory template
            }
            return Err(config_error(format!("{label} 不能有空路径段")));
        }
        if *segment == "." || *segment == ".." {
            return Err(config_error(format!("{label} 不能包含 . 或 .. 路径段")));
        }
        if segment.len() > max {
            return Err(config_error(format!(
                "{label} 的路径段过长（{} 字节）",
                segment.len()
            )));
        }
        validate_placeholders(segment, label)?;
    }
    Ok(())
}

fn validate_placeholders(segment: &str, label: &str) -> Result<()> {
    const ALLOWED: [&str; 8] = [
        "platform", "core", "label", "scope", "game", "states", "saves", "games",
    ];
    let mut rest = segment;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            return Err(config_error(format!("{label} 里有未闭合的变量")));
        };
        let name = &after[..close];
        if !ALLOWED.contains(&name) {
            return Err(config_error(format!("{label} 含未知变量 {{{name}}}")));
        }
        rest = &after[close + 1..];
    }
    if segment.contains('}') && !segment.contains('{') {
        return Err(config_error(format!("{label} 里有未配对的 }}")));
    }
    Ok(())
}

fn validate_files(files: &FilesDef, label: &str) -> Result<()> {
    for pattern in files
        .patterns
        .iter()
        .chain(files.thumbnail.iter())
        .chain(files.primary.iter())
    {
        if pattern.is_empty()
            || pattern.contains('/')
            || pattern.contains('\\')
            || pattern.contains("..")
            || pattern.chars().any(char::is_control)
        {
            return Err(config_error(format!(
                "{label} 的模式 {pattern:?} 不是安全的文件名 glob"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(tag: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "linksave-profile-{tag}-{}",
            crate::util::unique_suffix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("profile.json");
        std::fs::write(&path, text).unwrap();
        path
    }

    fn custom_profile(extra: &str) -> String {
        format!(
            r#"{{
  "schema": "linksave/profile/1",
  "id": "demo",
  "platforms": [{{"dir": "XYZ", "rom_ext": ["xyz"], "cores": ["mycore"]}}],
  "roots": {{"games": "roms", "states": "states", "saves": "saves"}},
  "units": {{
    "state": {{
      "scope": "core",
      "local": "{{states}}/{{platform}}/{{core}}/{{game}}/",
      "cloud": "{{platform}}/{{sha}}/state/{{scope}}",
      "layout": "ring",
      "ring": {{"max": 10}}
    }},
    "sav": {{
      "scope": "none",
      "local": "{{saves}}/{{platform}}/{{game}}.srm",
      "cloud": "{{platform}}/{{sha}}/sav"
    }}
  }}
  {extra}
}}"#
        )
    }

    fn extra_profile() -> String {
        r#"{
  "schema": "linksave/profile/1",
  "id": "extras",
  "platforms": [{"dir": "XYZ", "rom_ext": ["xyz"], "cores": []}],
  "roots": {"games": "roms", "states": "states", "saves": "saves"},
  "units": {
    "state": {
      "scope": "none",
      "local": "{states}/{platform}/{game}.state",
      "cloud": "{platform}/{sha}/state",
      "layout": "plain"
    },
    "sav": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.srm",
      "cloud": "{platform}/{sha}/sav"
    },
    "cheats": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.cht",
      "cloud": "{platform}/{sha}/cheats",
      "files": {"match": ["*.cht"]}
    }
  }
}"#
        .to_string()
    }

    fn label_profile() -> String {
        r#"{
  "schema": "linksave/profile/1",
  "id": "labelled",
  "platforms": [{"dir": "XYZ", "rom_ext": ["xyz"], "cores": []}],
  "roots": {"games": "roms", "states": "states", "saves": "saves"},
  "units": {
    "state": {
      "scope": "label",
      "local": "{states}/{platform}/{label}/{game}/",
      "cloud": "{platform}/{sha}/state/{scope}",
      "layout": "ring",
      "ring": {"max": 10}
    },
    "sav": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.srm",
      "cloud": "{platform}/{sha}/sav"
    }
  }
}"#
        .to_string()
    }

    fn core_less_profile() -> String {
        r#"{
  "schema": "linksave/profile/1",
  "id": "nocore",
  "platforms": [{"dir": "XYZ", "rom_ext": ["xyz"], "cores": []}],
  "roots": {"games": "roms", "states": "states", "saves": "saves"},
  "units": {
    "state": {
      "scope": "none",
      "local": "{states}/{platform}/{game}.state",
      "cloud": "{platform}/{sha}/state",
      "layout": "plain"
    },
    "sav": {
      "scope": "none",
      "local": "{saves}/{platform}/{game}.srm",
      "cloud": "{platform}/{sha}/sav"
    }
  }
}"#
        .to_string()
    }

    #[test]
    fn builtins_validate_and_differ_in_state_layout() {
        for name in BUILTINS {
            let profile = builtin(name).unwrap();
            profile.validate().unwrap();
        }
        assert_eq!(
            builtin("linkslot").unwrap().units["state"]
                .layout
                .as_deref(),
            Some("ring")
        );
        assert_eq!(
            builtin("generic").unwrap().units["state"].layout.as_deref(),
            Some("plain")
        );
    }

    #[test]
    fn a_core_less_state_profile_is_accepted() {
        let profile = Profile::parse(&core_less_profile()).unwrap();
        assert_eq!(profile.units["state"].scope, "none");
        assert_eq!(profile.platforms[0].cores, Vec::<String>::new());
        let layout = layout_for(&profile);
        assert_eq!(layout.state_layout, StateLayout::Single);
    }

    #[test]
    fn a_platform_can_map_a_different_cloud_segment() {
        let text =
            core_less_profile().replace(r#""dir": "XYZ""#, r#""dir": "xyz", "cloud": "XYZ""#);
        let profile = Profile::parse(&text).unwrap();
        assert_eq!(profile.platforms[0].dir, "xyz");
        assert_eq!(profile.platforms[0].cloud.as_deref(), Some("XYZ"));
        install(LoadedProfile {
            profile,
            source: "test".to_string(),
        });
        assert_eq!(cloud_platform("xyz"), "XYZ");
        clear();
    }

    #[test]
    fn a_core_less_state_profile_rejects_core_paths() {
        let text = core_less_profile().replace(
            r#""cloud": "{platform}/{sha}/state""#,
            r#""cloud": "{platform}/{sha}/state/{scope}""#,
        );
        assert!(Profile::parse(&text).is_err());

        let text = core_less_profile().replace(
            r#""local": "{states}/{platform}/{game}.state""#,
            r#""local": "{states}/{platform}/{core}/{game}.state""#,
        );
        assert!(Profile::parse(&text).is_err());
    }

    #[test]
    fn a_state_file_whitelist_must_cover_the_primary_file() {
        let text = core_less_profile().replace(
            r#""layout": "plain""#,
            r#""layout": "plain",
      "files": {"match": ["*.png"]}"#,
        );
        let err = Profile::parse(&text).unwrap_err();
        assert!(err.message().contains("resume.state"), "{err}");
    }

    #[test]
    fn a_profile_can_declare_extra_units() {
        let profile = Profile::parse(&extra_profile()).unwrap();
        assert!(profile.units.contains_key("cheats"));
        assert_eq!(profile.units.len(), 3);
        assert_eq!(profile.units["cheats"].scope, "none");
    }

    #[test]
    fn extra_units_require_a_cloud_segment_and_file_whitelist() {
        let text = extra_profile().replace(
            r#""cloud": "{platform}/{sha}/cheats""#,
            r#""cloud": "{platform}/{sha}/extra""#,
        );
        assert!(Profile::parse(&text).is_err());

        let text = extra_profile().replace(r#""files": {"match": ["*.cht"]}"#, "");
        assert!(Profile::parse(&text).is_err());
    }

    #[test]
    fn a_label_state_profile_is_accepted() {
        let profile = Profile::parse(&label_profile()).unwrap();
        assert_eq!(profile.units["state"].scope, "label");
        assert_eq!(profile.platforms[0].cores, Vec::<String>::new());
        assert_eq!(layout_for(&profile).state_layout, StateLayout::Ring);
    }

    #[test]
    fn a_label_state_profile_requires_label_but_not_core() {
        let text = label_profile().replace("{label}", "{core}");
        assert!(Profile::parse(&text).is_err());

        let text = label_profile().replace(
            r#""cloud": "{platform}/{sha}/state/{scope}""#,
            r#""cloud": "{platform}/{sha}/state""#,
        );
        assert!(Profile::parse(&text).is_err());
    }

    #[test]
    fn a_custom_profile_parses_and_resolves_its_layout() {
        let path = temp_file("custom", &custom_profile(""));
        let loaded = Profile::load(path.to_str().unwrap()).unwrap();
        assert_eq!(loaded.profile.id, "demo");
        assert_eq!(loaded.profile.platforms[0].dir, "XYZ");
        let layout = layout_for(&loaded.profile);
        assert_eq!(layout.states_root, "states");
        assert_eq!(layout.state_layout, StateLayout::Ring);
    }

    #[test]
    fn unknown_platforms_and_cores_are_rejected_against_the_profile() {
        let path = temp_file("pairs", &custom_profile(""));
        let loaded = Profile::load(path.to_str().unwrap()).unwrap();
        install(loaded);
        assert!(check_platform("XYZ").unwrap().is_ok());
        assert!(check_platform("GBA").unwrap().is_err());
        assert!(check_pair("XYZ", "mycore").unwrap().is_ok());
        assert!(check_pair("XYZ", "mgba").unwrap().is_err());
        clear();
    }

    #[test]
    fn rejects_the_wrong_schema_and_duplicate_platforms() {
        let text = custom_profile("").replace("linksave/profile/1", "other/1");
        let path = temp_file("schema", &text);
        assert!(Profile::load(path.to_str().unwrap()).is_err());

        let text = custom_profile("").replace(
            r#"{"dir": "XYZ", "rom_ext": ["xyz"], "cores": ["mycore"]}"#,
            r#"{"dir": "XYZ", "rom_ext": ["xyz"], "cores": ["mycore"]},
    {"dir": "XYZ", "rom_ext": ["xyz"], "cores": ["mycore"]}"#,
        );
        let path = temp_file("dup", &text);
        assert!(Profile::load(path.to_str().unwrap()).is_err());
    }

    #[test]
    fn rejects_unsafe_roots_templates_and_extra_units() {
        for (tag, text) in [
            (
                "root",
                custom_profile("").replace(r#""states": "states""#, r#""states": "../escape""#),
            ),
            (
                "template",
                custom_profile("").replace(
                    r#""local": "{states}/{platform}/{core}/{game}/""#,
                    r#""local": "../{game}/""#,
                ),
            ),
            (
                "unit",
                custom_profile("").replace(
                    r#""sav": {"#,
                    r#""cheats": {"scope": "none", "local": "{saves}/c", "cloud": "x"}, "sav": {"#,
                ),
            ),
        ] {
            let path = temp_file(tag, &text);
            assert!(
                Profile::load(path.to_str().unwrap()).is_err(),
                "{tag} should be rejected"
            );
        }
    }

    #[test]
    fn expansion_uses_the_profile_roots_and_unit_fields() {
        install(Profile::load(temp_file("expand", &custom_profile("")).to_str().unwrap()).unwrap());
        let root = Path::new("/mnt/sdcard");
        let state = expand_local(
            state_local_template().unwrap().as_str(),
            "XYZ",
            "mycore",
            "Demo",
            root,
        );
        assert_eq!(state, root.join("states/XYZ/mycore/Demo"));
        let sav = expand_local(
            sav_local_template().unwrap().as_str(),
            "XYZ",
            "mycore",
            "Demo",
            root,
        );
        assert_eq!(sav, root.join("saves/XYZ/Demo.srm"));
        clear();
    }
}
