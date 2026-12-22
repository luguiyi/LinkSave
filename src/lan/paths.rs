//! Object path validation and save-unit path classification for the LAN host.
//!
//! Every object request maps a validated storage-relative path below the hub
//! root. Paths are rejected rather than repaired: absolute paths, empty
//! segments, `.`/`..`, backslashes, control characters, Windows-reserved names
//! and overlong segments never reach the filesystem.

pub const MAX_SEGMENT_BYTES: usize = 200;
pub const MAX_PATH_BYTES: usize = 1024;
pub const TEMP_MARKER: &str = ".linksave-tmp.";
pub const META_NAME: &str = "meta.json";

/// Validate one path segment. Returns an explanation on failure.
pub fn validate_segment(segment: &str) -> Result<(), String> {
    if segment.is_empty() {
        return Err("路径包含空段".to_string());
    }
    if segment == "." || segment == ".." {
        return Err("路径不能包含 . 或 ..".to_string());
    }
    if segment.len() > MAX_SEGMENT_BYTES {
        return Err(format!("路径段超过 {MAX_SEGMENT_BYTES} 字节"));
    }
    if segment.chars().any(|ch| {
        ch.is_control() || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
    }) {
        return Err("路径段包含非法字符".to_string());
    }
    if segment.ends_with('.') || segment.ends_with(' ') {
        return Err("路径段不能以点或空格结尾".to_string());
    }
    let stem = segment.split('.').next().unwrap_or(segment).trim();
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit()
            && upper.as_bytes()[3] != b'0');
    if reserved {
        return Err("路径段使用了 Windows 保留名".to_string());
    }
    Ok(())
}

/// Validate a raw query `path` value. Only `allow_empty` callers (`list`,
/// `stat`, `mkdir` of the hub root) may pass an empty path.
pub fn parse_object_path(raw: &str, allow_empty: bool) -> Result<Vec<String>, String> {
    if raw.len() > MAX_PATH_BYTES {
        return Err(format!("路径总长度超过 {MAX_PATH_BYTES} 字节"));
    }
    if raw.contains('\\') {
        return Err("路径不能包含反斜杠".to_string());
    }
    if raw.is_empty() {
        if allow_empty {
            return Ok(Vec::new());
        }
        return Err("path 不能为空".to_string());
    }
    let mut out = Vec::new();
    for segment in raw.split('/') {
        validate_segment(segment)?;
        out.push(segment.to_string());
    }
    Ok(out)
}

/// Split a temp object basename `<logical>.linksave-tmp.<token>`.
pub fn split_temp_name(base: &str) -> Option<(String, String)> {
    let index = base.rfind(TEMP_MARKER)?;
    if index == 0 {
        return None;
    }
    let logical = &base[..index];
    let token = &base[index + TEMP_MARKER.len()..];
    if token.is_empty()
        || token
            .chars()
            .any(|ch| matches!(ch, '/' | '\\' | '\0' | '\r' | '\n'))
        || logical.is_empty()
        || logical == "."
        || logical == ".."
    {
        return None;
    }
    Some((logical.to_string(), token.to_string()))
}

/// Same recognition as `linksave-server`'s `looksLikeSaveUnitDir`: a 64-hex
/// ROM SHA-256 segment followed by `sav`, `state`, or `state/<scope>` and
/// nothing else.
pub fn looks_like_save_unit_dir(segments: &[String]) -> bool {
    for (index, part) in segments.iter().enumerate() {
        if part.len() != 64 || !part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        let Some(next) = segments.get(index + 1).map(String::as_str) else {
            continue;
        };
        let rest = segments.len().saturating_sub(index + 2);
        match next {
            "sav" => return rest == 0,
            "state" => {
                return rest == 0
                    || (rest == 1
                        && segments
                            .get(index + 2)
                            .is_some_and(|scope| !scope.is_empty()));
            }
            _ => {}
        }
    }
    false
}

/// `true` when `segments` is a temp object directly inside an active save
/// unit directory.
pub fn is_unit_temp_path(segments: &[String]) -> bool {
    if segments.len() < 2 {
        return false;
    }
    let Some(last) = segments.last() else {
        return false;
    };
    split_temp_name(last).is_some() && looks_like_save_unit_dir(&segments[..segments.len() - 1])
}

/// Relative `a/b` form for tx keys (never used as a filesystem path).
pub fn join_segments(segments: &[String]) -> String {
    segments.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segs(value: &str) -> Vec<String> {
        value.split('/').map(str::to_string).collect()
    }

    #[test]
    fn rejects_traversal_absolute_backslash_control_and_reserved_names() {
        for bad in [
            "/abs",
            "a//b",
            "a/../b",
            "a/./b",
            "a\\b",
            "a/",
            "CON",
            "con.txt",
            "a/COM1",
            "C:",
            "a: b",
            "aux",
            "name.",
            "name ",
            "bad\u{0007}",
        ] {
            assert!(
                parse_object_path(bad, false).is_err(),
                "{bad:?} should fail"
            );
        }
        let long = "x".repeat(MAX_SEGMENT_BYTES + 1);
        assert!(parse_object_path(&long, false).is_err());
    }

    #[test]
    fn accepts_unicode_and_spaces_and_root_only_when_allowed() {
        assert_eq!(
            parse_object_path("GBA/合金 弹头/state/mgba", false).unwrap(),
            segs("GBA/合金 弹头/state/mgba")
        );
        assert!(parse_object_path("", true).unwrap().is_empty());
        assert!(parse_object_path("", false).is_err());
    }

    #[test]
    fn recognizes_unit_dirs_and_temp_names() {
        let sha = "a".repeat(64);
        assert!(looks_like_save_unit_dir(&segs(&format!("GBA/{sha}/sav"))));
        assert!(looks_like_save_unit_dir(&segs(&format!(
            "GBA/{sha}/state/mgba"
        ))));
        assert!(!looks_like_save_unit_dir(&segs(&format!(
            "GBA/{sha}/state/mgba/extra"
        ))));
        assert!(!looks_like_save_unit_dir(&segs(&format!("GBA/{sha}/foo"))));
        assert_eq!(
            split_temp_name("resume.state.linksave-tmp.abc123"),
            Some(("resume.state".to_string(), "abc123".to_string()))
        );
        assert_eq!(split_temp_name("meta.json"), None);
    }
}
