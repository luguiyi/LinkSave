//! ROM SHA-256 cache.
//!
//! Hashing a large ROM on every `resolve`/`sync` is the dominant startup cost,
//! so the digest is cached under the private data directory keyed by the ROM
//! path plus its size and mtime. A file that changed size/mtime is re-hashed;
//! a corrupt/missing cache is ignored. The cache is an optimization only: the
//! digest always describes the bytes at the time of the first hash, and
//! `--rom-sha256` still bypasses the file entirely.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{fs_error, LinkError, Result};
use crate::hash;
use crate::paths;

const FILE_NAME: &str = "rom-hashes.json";

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Entry {
    size: u64,
    /// Seconds/nanoseconds since the Unix epoch; `None` when the platform has
    /// no mtime (the entry is then never reused).
    modified_secs: Option<u64>,
    modified_nanos: Option<u32>,
    sha256: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Cache {
    #[serde(default)]
    entries: BTreeMap<String, Entry>,
}

impl Cache {
    fn load(path: &Path) -> Cache {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) {
        // Best effort: a read-only card must not turn a successful sync into a
        // failure because the optimization could not be persisted.
        let Some(parent) = path.parent() else {
            return;
        };
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
        let Ok(bytes) = serde_json::to_vec_pretty(self) else {
            return;
        };
        let tmp = path.with_file_name(format!("{FILE_NAME}.tmp.{}", crate::util::unique_suffix()));
        if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn modified_parts(meta: &std::fs::Metadata) -> (Option<u64>, Option<u32>) {
    let Some(modified) = meta.modified().ok() else {
        return (None, None);
    };
    let Ok(duration) = modified.duration_since(std::time::UNIX_EPOCH) else {
        return (None, None);
    };
    (Some(duration.as_secs()), Some(duration.subsec_nanos()))
}

/// SHA-256 of `rom`, using the per-card cache when the file is unchanged.
pub fn rom_digest(root: &Path, rom: &Path) -> Result<String> {
    let meta = std::fs::metadata(rom)
        .map_err(|err| fs_error(format!("无法读取 {}", rom.display()), err))?;
    if !meta.is_file() {
        return Err(LinkError::new(
            crate::error::ErrorKind::Fs,
            format!("{} 不是普通文件", rom.display()),
        ));
    }
    let key = rom.to_string_lossy().to_string();
    let (modified_secs, modified_nanos) = modified_parts(&meta);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    // FAT/exFAT mtimes have 2-second granularity: a file rewritten within the
    // same bucket can look unchanged. Treat very recent mtimes as uncacheable
    // (and never trust an existing entry for them) to avoid a stale digest.
    let mtime_is_recent = modified_secs
        .map(|secs| now.saturating_sub(secs) < 2)
        .unwrap_or(true);
    let path = cache_path(root);
    let mut cache = Cache::load(&path);
    if !mtime_is_recent {
        if let Some(entry) = cache.entries.get(&key) {
            if entry.size == meta.len()
                && entry.modified_secs == modified_secs
                && entry.modified_nanos == modified_nanos
                && hash::is_valid_digest(&entry.sha256)
            {
                return Ok(entry.sha256.clone());
            }
        }
    }

    let digest = hash::sha256_file(rom)?;
    // Re-stat after hashing: if the file changed while we read it, do not
    // persist a digest that may describe a mix of old/new bytes.
    if let Ok(after) = std::fs::metadata(rom) {
        let (after_secs, after_nanos) = modified_parts(&after);
        let stable = after.len() == meta.len()
            && after_secs == modified_secs
            && after_nanos == modified_nanos
            && after_secs.is_some();
        if stable && !mtime_is_recent {
            cache.entries.insert(
                key,
                Entry {
                    size: meta.len(),
                    modified_secs,
                    modified_nanos,
                    sha256: digest.clone(),
                },
            );
            cache.save(&path);
        }
    }
    Ok(digest)
}

fn cache_path(root: &Path) -> PathBuf {
    paths::cache_dir(root).join(FILE_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "linksave-hashcache-{tag}-{}",
            crate::util::unique_suffix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_rom(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn age_file(path: &Path, seconds: u64) {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(seconds);
        file.set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
    }

    #[test]
    fn caches_the_digest_for_a_stable_file() {
        let root = temp_root("hit");
        let rom = root.join("Games/GBA/demo.gba");
        write_rom(&rom, b"rom bytes");
        let first = rom_digest(&root, &rom).unwrap();
        assert_eq!(first, hash::sha256_hex(b"rom bytes"));
        // A just-written file is intentionally not cached (FAT mtime window).
        assert!(Cache::load(&cache_path(&root)).entries.is_empty());

        age_file(&rom, 10);
        assert_eq!(rom_digest(&root, &rom).unwrap(), first);
        let cache = Cache::load(&cache_path(&root));
        assert_eq!(
            cache.entries[&rom.to_string_lossy().to_string()].sha256,
            first
        );

        // A same-size rewrite is never served from the cache.
        write_rom(&rom, b"new bytes");
        let second = rom_digest(&root, &rom).unwrap();
        assert_eq!(second, hash::sha256_hex(b"new bytes"));
        assert_ne!(first, second);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_corrupt_cache_is_ignored() {
        let root = temp_root("corrupt");
        let rom = root.join("demo.gba");
        write_rom(&rom, b"bytes");
        std::fs::create_dir_all(paths::cache_dir(&root)).unwrap();
        std::fs::write(cache_path(&root), b"not json").unwrap();
        assert_eq!(rom_digest(&root, &rom).unwrap(), hash::sha256_hex(b"bytes"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
