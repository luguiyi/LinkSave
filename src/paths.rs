//! Private data directory resolution: config, cache, lock, work, device id, logs.
//!
//! By default every private file lives in `<root>/linksave/...`. A frontend (or
//! a linkSlot card, via `--data-dir linkSlot`) can move the whole set with
//! `--data-dir`: the public save directories and the cloud layout are never
//! affected — only LinkSave's own bookkeeping moves.
//!
//! Resolution is per-thread state installed by the CLI before dispatch, the
//! same pattern as [`crate::layout`] and [`crate::model::custom`]: the modules
//! that own these files keep taking `root` and ask here for the concrete paths,
//! so no call site has to thread a settings struct through.
//!
//! A relative `--data-dir` is resolved against `root`; an absolute one is used
//! as is. File names inside the directory are unchanged.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

/// Neutral private namespace (`Config/`, `Logs/`, ...) under the card root.
pub const DEFAULT_DATA_DIR: &str = "linksave";

/// Legacy linkSlot private namespace; a linkSlot deployment passes
/// `--data-dir linkSlot` explicitly.
pub const LEGACY_DATA_DIR: &str = "linkSlot";

thread_local! {
    /// `--data-dir` for the current invocation; `None` means the legacy layout.
    static DATA_DIR: RefCell<Option<PathBuf>> = RefCell::new(None);
}

/// Install (or clear) the `--data-dir` override for the current thread.
pub fn install(dir: Option<PathBuf>) {
    DATA_DIR.with(|cell| *cell.borrow_mut() = dir);
}

/// The raw override, for diagnostics and tests.
pub fn override_dir() -> Option<PathBuf> {
    DATA_DIR.with(|cell| cell.borrow().clone())
}

/// True when `--data-dir` relocated the private namespace.
pub fn is_relocated() -> bool {
    override_dir().is_some()
}

/// The private namespace root for `root`.
pub fn data_dir(root: &Path) -> PathBuf {
    match override_dir() {
        Some(dir) if dir.is_absolute() => dir,
        Some(dir) => root.join(dir),
        None => root.join(DEFAULT_DATA_DIR),
    }
}

/// `[.../]Config/` — config, storages, cache, device id, lock, work, log level.
pub fn config_dir(root: &Path) -> PathBuf {
    data_dir(root).join("Config")
}

/// `<config_dir>/config.toml`.
pub fn config_file(root: &Path) -> PathBuf {
    config_dir(root).join("config.toml")
}

/// `<config_dir>/cache/` — one `<sha256>.json` per synced unit.
pub fn cache_dir(root: &Path) -> PathBuf {
    config_dir(root).join("cache")
}

/// `<config_dir>/device.txt` — the persisted device id.
pub fn device_file(root: &Path) -> PathBuf {
    config_dir(root).join("device.txt")
}

/// `<config_dir>/linksave.lock` — the cross-process sync lock.
pub fn lock_file(root: &Path) -> PathBuf {
    config_dir(root).join("linksave.lock")
}

/// `<config_dir>/work/` — private staging for the battery save.
pub fn sav_work_dir(root: &Path) -> PathBuf {
    config_dir(root).join("work")
}

/// `<config_dir>/log_level.txt` — the level file the linkSlot UI writes.
pub fn log_level_file(root: &Path) -> PathBuf {
    config_dir(root).join("log_level.txt")
}

/// Default log file (`<data_dir>/Logs/linksave.log`).
pub fn log_file(root: &Path) -> PathBuf {
    data_dir(root).join("Logs").join("linksave.log")
}

/// `<data_dir>/Lan/` — persistent LAN host identity, hub, device registry and
/// staging. Kept inside the private data directory so changing `--data-dir`
/// yields an independent host identity and hub.
pub fn lan_dir(root: &Path) -> PathBuf {
    data_dir(root).join("Lan")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "linksave-paths-{tag}-{}",
            crate::util::unique_suffix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_to_the_neutral_namespace() {
        install(None);
        let root = PathBuf::from("/mnt/sdcard");
        assert_eq!(data_dir(&root), root.join("linksave"));
        assert_eq!(config_file(&root), root.join("linksave/Config/config.toml"));
        assert_eq!(cache_dir(&root), root.join("linksave/Config/cache"));
        assert_eq!(lock_file(&root), root.join("linksave/Config/linksave.lock"));
        assert_eq!(log_file(&root), root.join("linksave/Logs/linksave.log"));
        assert_eq!(
            log_level_file(&root),
            root.join("linksave/Config/log_level.txt")
        );
        assert!(!is_relocated());
    }

    #[test]
    fn a_relative_data_dir_is_resolved_against_the_root() {
        install(Some(PathBuf::from("myApp")));
        let root = PathBuf::from("/mnt/sdcard");
        assert_eq!(data_dir(&root), root.join("myApp"));
        assert_eq!(config_dir(&root), root.join("myApp/Config"));
        assert_eq!(cache_dir(&root), root.join("myApp/Config/cache"));
        assert!(is_relocated());
        install(None);
    }

    #[test]
    fn an_absolute_data_dir_is_used_verbatim() {
        let elsewhere = temp_root("abs");
        install(Some(elsewhere.clone()));
        let root = PathBuf::from("/mnt/sdcard");
        assert_eq!(data_dir(&root), elsewhere);
        assert_eq!(config_file(&root), elsewhere.join("Config/config.toml"));
        install(None);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn install_none_restores_the_legacy_layout() {
        install(Some(PathBuf::from("elsewhere")));
        assert!(is_relocated());
        install(None);
        assert!(!is_relocated());
        assert_eq!(data_dir(Path::new("/x")), Path::new("/x/linksave"));
    }
}
