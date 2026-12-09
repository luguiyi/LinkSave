//! Local layout roots (`--layout`).
//!
//! LinkSave's built-in layout is the card layout linkSlot uses:
//! `States/<platform>/<core>/<game>/`, `Saves/<platform>/<game>.sav`,
//! `Games/<platform>/`. A frontend whose directories differ can override the
//! three roots with `--layout <preset|file>`. The `generic` preset (or
//! `"state_layout": "single"` in a layout file) stores save states as one
//! `<game>.state` file instead of the linkSlot ring directory.
//!
//! The layout is per-thread state installed before parsing, exactly like the
//! custom models overlay.

use std::cell::RefCell;
use std::path::Path;

use serde::Deserialize;

use crate::error::{LinkError, Result};

/// How the save-state unit is stored locally.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StateLayout {
    /// linkSlot card layout: a directory with `resume.state` plus the ring.
    #[default]
    Ring,
    /// One file per game: `<states_root>/<platform>/<game>.state`.
    Single,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LocalLayout {
    #[serde(default = "default_states")]
    pub states_root: String,
    #[serde(default = "default_saves")]
    pub saves_root: String,
    #[serde(default = "default_games")]
    pub games_root: String,
    #[serde(default)]
    pub state_layout: StateLayout,
}

fn default_states() -> String {
    "States".to_string()
}

fn default_saves() -> String {
    "Saves".to_string()
}

fn default_games() -> String {
    "Games".to_string()
}

impl Default for LocalLayout {
    fn default() -> Self {
        LocalLayout {
            states_root: default_states(),
            saves_root: default_saves(),
            games_root: default_games(),
            state_layout: StateLayout::Ring,
        }
    }
}

thread_local! {
    static LAYOUT: RefCell<LocalLayout> = RefCell::new(LocalLayout::default());
    static APP: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Default cloud `layout.json` app name (neutral build default).
pub const DEFAULT_APP: &str = "linksave";

/// Install (or clear) the cloud `app` name for this invocation.
pub fn install_app(app: Option<String>) {
    APP.with(|cell| *cell.borrow_mut() = app);
}

/// The cloud `app` name this invocation accepts and writes.
pub fn app() -> String {
    APP.with(|cell| cell.borrow().clone())
        .unwrap_or_else(|| DEFAULT_APP.to_string())
}

/// Install a layout for the current thread.
pub fn install(layout: LocalLayout) {
    LAYOUT.with(|cell| *cell.borrow_mut() = layout);
}

/// Restore the built-in linkSlot layout.
pub fn reset() {
    LAYOUT.with(|cell| *cell.borrow_mut() = LocalLayout::default());
}

pub fn with<R>(f: impl FnOnce(&LocalLayout) -> R) -> R {
    LAYOUT.with(|cell| f(&cell.borrow()))
}

pub fn states_root() -> String {
    with(|layout| layout.states_root.clone())
}

pub fn saves_root() -> String {
    with(|layout| layout.saves_root.clone())
}

pub fn games_root() -> String {
    with(|layout| layout.games_root.clone())
}

/// True when save states are single files (`<game>.state`) instead of the
/// linkSlot ring directory.
pub fn is_single_state() -> bool {
    with(|layout| layout.state_layout == StateLayout::Single)
}

/// Resolve `--layout`: a preset name or a JSON file path.
pub fn resolve(spec: &str) -> Result<LocalLayout> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err(LinkError::config("--layout 不能为空"));
    }
    if spec == "linkslot" || spec == "default" {
        return Ok(LocalLayout::default());
    }
    if spec == "generic" {
        // Single-file states, default roots: the common libretro-ish shape.
        return Ok(LocalLayout {
            state_layout: StateLayout::Single,
            ..LocalLayout::default()
        });
    }
    let path = Path::new(spec);
    if path.is_file() {
        let text = std::fs::read_to_string(path).map_err(|error| {
            LinkError::config(format!("无法读取 --layout {}：{error}", path.display()))
        })?;
        return LocalLayout::parse(&text);
    }
    Err(LinkError::config(format!(
        "--layout 取值为 linkslot、generic 或一个布局 JSON 文件，收到 {spec:?}"
    )))
}

impl LocalLayout {
    pub fn parse(text: &str) -> Result<LocalLayout> {
        let layout: LocalLayout = serde_json::from_str(text)
            .map_err(|error| LinkError::config(format!("--layout 解析失败：{error}")))?;
        layout.validate()?;
        Ok(layout)
    }

    fn validate(&self) -> Result<()> {
        for (label, root) in [
            ("states_root", &self.states_root),
            ("saves_root", &self.saves_root),
            ("games_root", &self.games_root),
        ] {
            validate_root(root).map_err(|detail| {
                LinkError::config(format!("--layout 的 {label} 无效：{detail}"))
            })?;
        }
        if self.states_root == self.saves_root || self.states_root == self.games_root {
            return Err(LinkError::config(
                "--layout 的 states_root 不能与别的根目录相同",
            ));
        }
        Ok(())
    }
}

pub(crate) fn validate_root(root: &str) -> std::result::Result<(), String> {
    if root.trim().is_empty() {
        return Err("不能为空".to_string());
    }
    if root.starts_with('/') || root.starts_with('\\') {
        return Err("必须是相对路径".to_string());
    }
    for segment in root.split(['/', '\\']) {
        if segment.is_empty() {
            return Err("不能包含空路径段".to_string());
        }
        if segment == "." || segment == ".." {
            return Err("不能包含 . 或 .. 段".to_string());
        }
        if segment.chars().any(char::is_control) {
            return Err("不能包含控制字符".to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nested_relative_root_is_accepted() {
        let layout = LocalLayout::parse(
            r#"{"states_root":"emu/states","saves_root":"emu/saves","games_root":"emu/roms"}"#,
        )
        .unwrap();
        assert_eq!(layout.games_root, "emu/roms");
    }

    #[test]
    fn traversal_absolute_and_shared_roots_are_refused() {
        assert!(LocalLayout::parse(r#"{"states_root":"../x"}"#).is_err());
        assert!(LocalLayout::parse(r#"{"states_root":"/abs"}"#).is_err());
        assert!(LocalLayout::parse(r#"{"states_root":"S","saves_root":"S"}"#).is_err());
    }

    #[test]
    fn the_default_layout_matches_link_slot() {
        let layout = LocalLayout::default();
        assert_eq!(layout.states_root, "States");
        assert_eq!(layout.saves_root, "Saves");
        assert_eq!(layout.games_root, "Games");
    }
}
