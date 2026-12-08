//! Optional machine/core overlay (`--models-file`).
//!
//! The built-in tables describe the machines linkSlot ships with. A frontend
//! that uses different platform directories or core ids can supply its own
//! table; the overlay is consulted **before** the built-in one and only for the
//! entries it defines. The overlay is per-thread state: the CLI installs it
//! once from `--models-file` and every validation in that process sees it.

use std::cell::RefCell;
use std::path::Path;

use serde::Deserialize;

use crate::error::{LinkError, Result};

/// Longest accepted platform directory / core id (bytes).
const MAX_PLATFORM: usize = 200;
const MAX_CORE: usize = 32;

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CustomModels {
    #[serde(default)]
    pub platforms: Vec<CustomPlatform>,
    #[serde(default)]
    pub cores: Vec<CustomCore>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CustomPlatform {
    pub dir: String,
    #[serde(default)]
    pub rom_ext: Vec<String>,
    #[serde(default)]
    pub cores: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CustomCore {
    pub id: String,
    #[serde(default)]
    pub machines: Vec<String>,
}

thread_local! {
    static CUSTOM: RefCell<Option<CustomModels>> = const { RefCell::new(None) };
}

/// Install the overlay for the current thread (replaces any previous one).
pub fn install(models: CustomModels) {
    CUSTOM.with(|cell| *cell.borrow_mut() = Some(models));
}

/// Drop the overlay (tests and one-shot commands).
pub fn clear() {
    CUSTOM.with(|cell| *cell.borrow_mut() = None);
}

/// True when an overlay is active.
pub fn active() -> bool {
    CUSTOM.with(|cell| cell.borrow().is_some())
}

/// Run `f` with the active overlay, if any.
pub fn with<R>(f: impl FnOnce(Option<&CustomModels>) -> R) -> R {
    CUSTOM.with(|cell| f(cell.borrow().as_ref()))
}

impl CustomModels {
    /// Read and validate a models file.
    pub fn load(path: &Path) -> Result<CustomModels> {
        let text = std::fs::read_to_string(path).map_err(|error| {
            LinkError::config(format!(
                "无法读取 --models-file {}：{error}",
                path.display()
            ))
        })?;
        CustomModels::parse(&text)
    }

    pub fn parse(text: &str) -> Result<CustomModels> {
        let models: CustomModels = serde_json::from_str(text)
            .map_err(|error| LinkError::config(format!("--models-file 解析失败：{error}")))?;
        models.validate()?;
        Ok(models)
    }

    fn validate(&self) -> Result<()> {
        if self.platforms.is_empty() && self.cores.is_empty() {
            return Err(LinkError::config(
                "--models-file 没有定义任何 platforms 或 cores",
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for platform in &self.platforms {
            validate_segment(&platform.dir, "platforms[].dir", MAX_PLATFORM)?;
            if !seen.insert(platform.dir.as_str()) {
                return Err(LinkError::config(format!(
                    "--models-file 里平台目录「{}」重复",
                    platform.dir
                )));
            }
            for extension in &platform.rom_ext {
                validate_extension(extension)?;
            }
            for core in &platform.cores {
                validate_core_id(core)?;
            }
        }
        let mut seen = std::collections::HashSet::new();
        for core in &self.cores {
            validate_core_id(&core.id)?;
            if !seen.insert(core.id.as_str()) {
                return Err(LinkError::config(format!(
                    "--models-file 里核心 id「{}」重复",
                    core.id
                )));
            }
            for machine in &core.machines {
                validate_segment(machine, "cores[].machines[]", MAX_PLATFORM)?;
            }
        }
        Ok(())
    }

    pub fn platform(&self, dir: &str) -> Option<&CustomPlatform> {
        self.platforms.iter().find(|platform| platform.dir == dir)
    }

    pub fn core(&self, id: &str) -> Option<&CustomCore> {
        self.cores.iter().find(|core| core.id == id)
    }

    /// ROM extensions for a platform (dots stripped), when the overlay knows it.
    pub fn rom_ext(&self, platform: &str) -> Option<Vec<String>> {
        self.platform(platform).map(|entry| {
            entry
                .rom_ext
                .iter()
                .map(|extension| extension.trim_start_matches('.').to_ascii_lowercase())
                .filter(|extension| !extension.is_empty())
                .collect()
        })
    }

    /// Decide a `(platform, emulator)` pair when the overlay covers it.
    ///
    /// `None` means "the overlay has no opinion"; the built-in tables decide.
    pub fn check_pair(&self, platform: &str, emulator: &str) -> Option<Result<()>> {
        let custom_platform = self.platform(platform);
        let custom_core = self.core(emulator);
        if custom_platform.is_none() && custom_core.is_none() {
            return None;
        }
        let known = match (custom_platform, custom_core) {
            (Some(entry), Some(core)) => {
                entry.cores.iter().any(|id| id == emulator)
                    && core.machines.iter().any(|machine| machine == platform)
            }
            (Some(entry), None) => entry.cores.iter().any(|id| id == emulator),
            (None, Some(core)) => core.machines.iter().any(|machine| machine == platform),
            (None, None) => unreachable!("checked above"),
        };
        Some(if known {
            Ok(())
        } else {
            Err(LinkError::config(format!(
                "{emulator} 不支持 {platform}（来自 --models-file）"
            )))
        })
    }

    /// Every platform directory the overlay defines.
    pub fn platform_dirs(&self) -> impl Iterator<Item = &str> {
        self.platforms.iter().map(|platform| platform.dir.as_str())
    }

    /// Every core id the overlay defines.
    pub fn core_ids(&self) -> impl Iterator<Item = &str> {
        self.cores.iter().map(|core| core.id.as_str())
    }
}

fn validate_segment(value: &str, label: &str, max: usize) -> Result<()> {
    if value.is_empty() {
        return Err(LinkError::config(format!(
            "--models-file 的 {label} 不能为空"
        )));
    }
    if value == "." || value == ".." {
        return Err(LinkError::config(format!(
            "--models-file 的 {label} 不能是 . 或 .."
        )));
    }
    if value.len() > max {
        return Err(LinkError::config(format!(
            "--models-file 的 {label} 过长（{} 字节，上限 {max}）",
            value.len()
        )));
    }
    if value.contains('/') || value.contains('\\') {
        return Err(LinkError::config(format!(
            "--models-file 的 {label} 不能包含路径分隔符"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(LinkError::config(format!(
            "--models-file 的 {label} 不能包含控制字符"
        )));
    }
    Ok(())
}

fn validate_core_id(value: &str) -> Result<()> {
    validate_segment(value, "core id", MAX_CORE)?;
    if !value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(LinkError::config(format!(
            "--models-file 的 core id 只允许 ASCII 字母数字和 - _，收到 {value:?}"
        )));
    }
    Ok(())
}

fn validate_extension(value: &str) -> Result<()> {
    let trimmed = value.trim_start_matches('.');
    if trimmed.is_empty()
        || trimmed.len() > 16
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(LinkError::config(format!(
            "--models-file 的 rom_ext 无效：{value:?}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "platforms": [
            {"dir": "XYZ", "rom_ext": [".xyz", "zip"], "cores": ["mycore"]}
        ],
        "cores": [
            {"id": "mycore", "machines": ["XYZ"]}
        ]
    }"#;

    #[test]
    fn parses_and_decides_pairs() {
        let models = CustomModels::parse(SAMPLE).unwrap();
        assert!(models.check_pair("XYZ", "mycore").unwrap().is_ok());
        assert!(models.check_pair("XYZ", "mgba").unwrap().is_err());
        assert_eq!(models.rom_ext("XYZ").unwrap(), ["xyz", "zip"]);
        assert!(models.check_pair("GBA", "mgba").is_none());
    }

    #[test]
    fn rejects_traversal_and_duplicates() {
        let bad = r#"{"platforms":[{"dir":"../x"}]}"#;
        assert!(CustomModels::parse(bad).is_err());
        let dup = r#"{"platforms":[{"dir":"A"},{"dir":"A"}]}"#;
        assert!(CustomModels::parse(dup).is_err());
        let empty = r#"{}"#;
        assert!(CustomModels::parse(empty).is_err());
    }
}
