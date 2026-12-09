//! Core build / private caller identity for save states.
//!
//! Save states are only guaranteed to load in the core build that wrote them
//! (and sometimes only in a version window of it). The file itself usually
//! cannot tell us which core/build produced it: RetroArch's `RASTATE` wrapper
//! carries a container version but no core identity, and only some cores embed
//! a private format version. The only reliable source is the caller that
//! launched the core.
//!
//! LinkSave therefore supports two save-state modes:
//!
//! - **shared** (`--core-build <token>`): the caller declares a core build /
//!   compatibility token. All callers with the same token share one cloud
//!   lane; a different token gets another lane, so different versions never
//!   overwrite each other.
//! - **private** (no `--core-build`): the lane is keyed by a caller id instead.
//!   The caller id comes from `--caller` / `LINKSAVE_CALLER`, or defaults to
//!   the active frontend profile id, so each frontend's devices keep one
//!   private lane by default. Pass the same `--caller` explicitly to name or
//!   split that lane.
//!
//! The cloud lane is derived from the identity: `<base>@<slug>-<hash>`
//! (`<base>` is the existing core/label scope, or empty for a scope-less
//! profile). The full identity is recorded in `meta.json` (`state_format`).

use serde::{Deserialize, Serialize};

use crate::error::{ErrorKind, LinkError, Result};
use crate::hash;
use crate::unit;

/// Upper bound for a caller-supplied build/caller token, in bytes.
pub const TOKEN_MAX_BYTES: usize = 200;
/// Upper bound for the readable part of a lane slug.
const SLUG_MAX_BYTES: usize = 24;
/// Hex characters of the identity hash appended to the slug.
const LANE_HASH_CHARS: usize = 8;

/// Save-state writer identity.
///
/// Exactly one of `build` (shared, `--core-build`) or `caller` (private) is
/// set. `core` is the libretro core id when the caller knows it; a private
/// lane may omit it for a profile whose state unit has no core scope.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StateFormat {
    /// libretro core id (the real core, never a composite lane).
    pub core: String,
    /// Shared-mode build/version token; equality is the compatibility contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// Private-mode caller id (`--caller` / default profile+device).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<String>,
}

impl StateFormat {
    /// Shared mode: a caller-supplied core build token.
    ///
    /// `core` must be a real core id (the same shape `--emulator` accepts);
    /// `build` is trimmed, must be non-empty, at most [`TOKEN_MAX_BYTES`]
    /// printable ASCII bytes, and is otherwise opaque.
    pub fn new(core: &str, build: &str) -> Result<StateFormat> {
        unit::validate_core(core)?;
        let build = build.trim();
        validate_token(build, "核心构建标识（--core-build）")?;
        Ok(StateFormat {
            core: core.to_string(),
            build: Some(build.to_string()),
            caller: None,
        })
    }

    /// Private mode: a caller id instead of a core build.
    ///
    /// `core` may be empty when the active profile has no core-scoped state
    /// unit; the caller id is the identity in that case.
    pub fn private(core: &str, caller: &str) -> Result<StateFormat> {
        if !core.is_empty() {
            unit::validate_core(core)?;
        }
        let caller = caller.trim();
        validate_token(caller, "调用方标识（--caller）")?;
        Ok(StateFormat {
            core: core.to_string(),
            build: None,
            caller: Some(caller.to_string()),
        })
    }

    pub fn core(&self) -> &str {
        &self.core
    }

    pub fn build(&self) -> Option<&str> {
        self.build.as_deref()
    }

    pub fn caller(&self) -> Option<&str> {
        self.caller.as_deref()
    }

    pub fn is_private(&self) -> bool {
        self.caller.is_some()
    }

    /// Whether two identities may share a save-state lane.
    ///
    /// Shared mode is exact (`core` + `build`); private mode is caller-only,
    /// because the core is informational there and a frontend may not know it
    /// on every invocation.
    pub fn compatible_with(&self, other: &StateFormat) -> bool {
        match (&self.caller, &other.caller, &self.build, &other.build) {
            (Some(left), Some(right), None, None) => left == right,
            (None, None, Some(left), Some(right)) => self.core == other.core && left == right,
            _ => false,
        }
    }

    /// Human-readable identity for details/provenance messages.
    pub fn describe(&self) -> String {
        match (&self.caller, &self.build) {
            (Some(caller), _) => format!("私有 {caller}"),
            (None, Some(build)) => format!("{} / {build}", self.core),
            _ => "无效的核心构建标识".to_string(),
        }
    }

    /// Re-validate a value that came from JSON (cloud `meta.json` / cache).
    pub fn validate(&self) -> Result<()> {
        match (&self.build, &self.caller) {
            (Some(build), None) => {
                if self.core.is_empty() {
                    return Err(LinkError::new(
                        ErrorKind::Server,
                        "state_format 的共享模式缺少 core",
                    ));
                }
                unit::validate_core(&self.core)?;
                if build != build.trim() {
                    return Err(LinkError::new(
                        ErrorKind::Server,
                        "state_format.build 不能带首尾空白",
                    ));
                }
                validate_token(build, "state_format.build")
            }
            (None, Some(caller)) => {
                if !self.core.is_empty() {
                    unit::validate_core(&self.core)?;
                }
                if caller != caller.trim() {
                    return Err(LinkError::new(
                        ErrorKind::Server,
                        "state_format.caller 不能带首尾空白",
                    ));
                }
                validate_token(caller, "state_format.caller")
            }
            _ => Err(LinkError::new(
                ErrorKind::Server,
                "state_format 必须且只能包含 build（共享）或 caller（私有）之一",
            )),
        }
    }

    /// Stable, path-safe lane id: `<readable-slug>-<hash8>`.
    ///
    /// Private lanes get a `private-` prefix. The hash is computed from the
    /// full `(mode, core, token)`, so two identities that sanitize to the same
    /// slug never share a lane, and a shared build can never collide with a
    /// private caller.
    pub fn lane(&self) -> String {
        let (mode, token) = match (&self.build, &self.caller) {
            (Some(build), None) => ("shared", build.as_str()),
            (None, Some(caller)) => ("private", caller.as_str()),
            _ => ("invalid", ""),
        };
        let mut input = Vec::with_capacity(mode.len() + self.core.len() + token.len() + 2);
        input.extend_from_slice(mode.as_bytes());
        input.push(0);
        // Private identity is the caller id; the core is informational and may
        // be omitted on one invocation and present on the next. Shared lanes
        // include the core so two cores with the same version string differ.
        if !self.is_private() {
            input.extend_from_slice(self.core.as_bytes());
            input.push(0);
        }
        input.extend_from_slice(token.as_bytes());
        let digest = hash::sha256_hex(&input);
        let readable = if mode == "private" {
            format!("private-{}", slug(token))
        } else {
            slug(token)
        };
        format!("{readable}-{}", &digest[..LANE_HASH_CHARS])
    }

    /// JSON view used by `resolve`/`status`/`cache query`.
    ///
    /// `mode` is `shared` or `private`; exactly one of `build`/`caller` is
    /// present.
    pub fn as_json(&self) -> serde_json::Value {
        let mut value = serde_json::json!({
            "core": self.core,
            "mode": if self.is_private() { "private" } else { "shared" },
        });
        if let Some(build) = &self.build {
            value["build"] = serde_json::Value::String(build.clone());
        }
        if let Some(caller) = &self.caller {
            value["caller"] = serde_json::Value::String(caller.clone());
        }
        value
    }

    /// Cloud scope segment for a state unit.
    ///
    /// `base` is the existing state scope: a core id, a label, or `""` for a
    /// profile whose state unit has no scope. A scoped lane is
    /// `<base>@<lane>`; a scope-less profile gets the bare lane.
    pub fn cloud_scope(&self, base: &str) -> String {
        if base.is_empty() {
            self.lane()
        } else {
            format!("{base}@{}", self.lane())
        }
    }
}

fn validate_token(token: &str, label: &str) -> Result<()> {
    if token.is_empty() {
        return Err(LinkError::new(
            ErrorKind::Config,
            format!("{label} 不能为空"),
        ));
    }
    if token.len() > TOKEN_MAX_BYTES {
        return Err(LinkError::new(
            ErrorKind::Config,
            format!(
                "{label} 过长（{} 字节，上限 {TOKEN_MAX_BYTES}）",
                token.len()
            ),
        ));
    }
    if !token
        .bytes()
        .all(|byte| (0x20..=0x7e).contains(&byte) && byte != 0x7f)
    {
        return Err(LinkError::new(
            ErrorKind::Config,
            format!("{label} 只能包含可打印 ASCII 字符"),
        ));
    }
    Ok(())
}

/// Lowercase, path-safe, human-readable prefix of the lane.
fn slug(token: &str) -> String {
    let mut out = String::with_capacity(SLUG_MAX_BYTES);
    let mut last_dash = false;
    for ch in token.chars() {
        let lower = ch.to_ascii_lowercase();
        let keep = lower.is_ascii_alphanumeric() || lower == '.' || lower == '_' || lower == '-';
        if keep {
            out.push(lower);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= SLUG_MAX_BYTES {
            break;
        }
    }
    let trimmed = out.trim_matches(|ch| ch == '-' || ch == '.');
    if trimmed.is_empty() {
        "token".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_shared_token_has_the_same_lane() {
        let a = StateFormat::new("mgba", "0.10.5").unwrap();
        let b = StateFormat::new("mgba", "0.10.5").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.lane(), b.lane());
        assert_eq!(a.cloud_scope("mgba"), b.cloud_scope("mgba"));
        assert!(!a.is_private());
    }

    #[test]
    fn different_shared_tokens_get_different_lanes() {
        let a = StateFormat::new("mgba", "0.10.5").unwrap();
        let b = StateFormat::new("mgba", "0.11.0").unwrap();
        assert_ne!(a.lane(), b.lane());
        assert_ne!(a.cloud_scope("mgba"), b.cloud_scope("mgba"));
        let c = StateFormat::new("gpsp", "0.10.5").unwrap();
        assert_ne!(a.lane(), c.lane());
    }

    #[test]
    fn private_lanes_are_keyed_by_the_caller() {
        let a = StateFormat::private("mgba", "alice").unwrap();
        let b = StateFormat::private("mgba", "alice").unwrap();
        let c = StateFormat::private("mgba", "bob").unwrap();
        assert_eq!(a, b);
        assert_ne!(a.lane(), c.lane());
        assert!(a.lane().starts_with("private-"));
        assert!(a.is_private());
        assert_eq!(a.caller(), Some("alice"));
        assert_eq!(a.build(), None);
    }

    #[test]
    fn a_private_lane_never_collides_with_a_shared_lane() {
        let shared = StateFormat::new("mgba", "alice").unwrap();
        let private = StateFormat::private("mgba", "alice").unwrap();
        assert_ne!(shared.lane(), private.lane());
        assert_ne!(shared.cloud_scope("mgba"), private.cloud_scope("mgba"));
    }

    #[test]
    fn private_mode_may_omit_the_core() {
        let f = StateFormat::private("", "linkslot/device").unwrap();
        f.validate().unwrap();
        assert_eq!(f.core(), "");
        assert!(f.cloud_scope("").starts_with("private-"));

        // The caller id is the private identity; whether this invocation knew
        // the core must not split the lane.
        let with_core = StateFormat::private("mgba", "linkslot/device").unwrap();
        assert_eq!(with_core.lane(), f.lane());
        assert!(with_core.compatible_with(&f));
    }

    #[test]
    fn shared_identity_requires_the_same_core_and_build() {
        let a = StateFormat::new("mgba", "1.0").unwrap();
        let b = StateFormat::new("mgba", "1.0").unwrap();
        let c = StateFormat::new("gpsp", "1.0").unwrap();
        let d = StateFormat::new("mgba", "2.0").unwrap();
        assert!(a.compatible_with(&b));
        assert!(!a.compatible_with(&c));
        assert!(!a.compatible_with(&d));
        assert!(!a.compatible_with(&StateFormat::private("mgba", "1.0").unwrap()));
    }

    #[test]
    fn lane_is_path_safe_and_bounded() {
        let f = StateFormat::new("mgba", "linkSlot/1.3.0+patches:abc def").unwrap();
        let lane = f.lane();
        assert!(!lane.contains('/'));
        assert!(!lane.contains(' '));
        assert!(!lane.contains('+'));
        assert!(lane.len() <= SLUG_MAX_BYTES + 1 + LANE_HASH_CHARS);
        assert!(lane.starts_with("linkslot"));
        assert_eq!(lane.rsplit_once('-').unwrap().1.len(), LANE_HASH_CHARS);

        let p = StateFormat::private("", "linkSlot/device 1").unwrap();
        let lane = p.lane();
        assert!(!lane.contains('/') && !lane.contains(' '));
        assert!(lane.starts_with("private-linkslot"));
    }

    #[test]
    fn rejects_bad_tokens() {
        assert!(StateFormat::new("mgba", "").is_err());
        assert!(StateFormat::new("mgba", "   ").is_err());
        assert!(StateFormat::new("mgba", "a\nb").is_err());
        assert!(StateFormat::new("mgba", &"x".repeat(TOKEN_MAX_BYTES + 1)).is_err());
        assert!(StateFormat::new("", "1.0").is_err());
        assert!(StateFormat::new("mg ba", "1.0").is_err());
        assert!(StateFormat::private("mgba", "").is_err());
        assert!(StateFormat::private("mgba", "a\nb").is_err());
        // The token is trimmed, not rejected for surrounding spaces.
        let f = StateFormat::new("mgba", " 1.0 ").unwrap();
        assert_eq!(f.build(), Some("1.0"));
        let p = StateFormat::private("", " alice ").unwrap();
        assert_eq!(p.caller(), Some("alice"));
    }

    #[test]
    fn roundtrips_through_json() {
        let shared = StateFormat::new("mgba", "0.10.5+aarch64").unwrap();
        let text = serde_json::to_string(&shared).unwrap();
        let parsed: StateFormat = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, shared);
        parsed.validate().unwrap();

        let private = StateFormat::private("", "linkslot/rg34xx").unwrap();
        let text = serde_json::to_string(&private).unwrap();
        assert!(!text.contains("build"), "{text}");
        let parsed: StateFormat = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, private);
        parsed.validate().unwrap();
    }

    #[test]
    fn rejects_missing_or_both_modes() {
        let mut f = StateFormat::new("mgba", "1.0").unwrap();
        f.caller = Some("alice".to_string());
        assert!(f.validate().is_err());

        let mut f = StateFormat::private("mgba", "alice").unwrap();
        f.build = Some("1.0".to_string());
        assert!(f.validate().is_err());

        let mut f = StateFormat::private("mgba", "alice").unwrap();
        f.caller = None;
        assert!(f.validate().is_err());
    }
}
