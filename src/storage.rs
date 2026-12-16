//! Storage backend abstraction.
//!
//! The sync engine only talks to this trait; WebDAV and the optional HTTP
//! backend are adapters. A future S3 backend (or an in-memory test double) can
//! be added without touching the planning/arbitration code.
//!
//! All paths are **storage-relative** segment lists (below `remote_root`), never
//! absolute URLs. The adapter owns TLS, retries, timeouts, credentials and
//! percent-encoding.
//!
//! `remote batch` is the process-level projection of this trait for extension
//! binaries; its request/result schema stays independent of the backend kind.

use crate::config::Config;
use crate::error::Result;
use crate::output::Reporter;
use crate::webdav::{DavClient, DavTarget};

// Re-exported so callers depend on `storage`, not the WebDAV module.
pub use crate::webdav::{DavEntry, MoveOutcome};

/// Open the active configured backend.
pub fn open(config: &Config, rep: &mut Reporter) -> Result<Box<dyn Storage>> {
    match config.active_storage_kind() {
        "http" => Ok(Box::new(crate::http_backend::HttpStorage::new(
            config, rep,
        )?)),
        "s3" => Ok(Box::new(crate::s3::S3Storage::new(config, rep)?)),
        _ => open_webdav(config, rep),
    }
}

/// Open the configured WebDAV backend as a boxed storage adapter.
pub fn open_webdav(config: &Config, rep: &mut Reporter) -> Result<Box<dyn Storage>> {
    Ok(Box::new(DavClient::new(config, rep)?))
}

/// Open a non-active WebDAV target (used by `remote batch` by storage id).
pub fn open_webdav_target(target: &DavTarget<'_>, rep: &mut Reporter) -> Result<Box<dyn Storage>> {
    Ok(Box::new(DavClient::from_target(target, rep)?))
}

/// Open a non-active HTTP target (used by `remote batch` by storage id).
pub fn open_http_target(target: &DavTarget<'_>, rep: &mut Reporter) -> Result<Box<dyn Storage>> {
    Ok(Box::new(crate::http_backend::HttpStorage::from_target(
        target, rep,
    )?))
}

/// What a backend can do. The sync engine falls back to direct PUT when MOVE is
/// unsupported; future backends may advertise fewer operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub get: bool,
    pub put: bool,
    pub mkdir: bool,
    pub list: bool,
    pub stat: bool,
    pub delete: bool,
    /// Server-side `MOVE` (the engine falls back to PUT when it is rejected).
    pub rename: bool,
}

impl Capabilities {
    /// A WebDAV server supports the full v1 operation set.
    pub const WEBDAV: Capabilities = Capabilities {
        get: true,
        put: true,
        mkdir: true,
        list: true,
        stat: true,
        delete: true,
        rename: true,
    };

    /// The linksave-server HTTP backend v1 supports the same set.
    pub const HTTP: Capabilities = Capabilities::WEBDAV;

    /// S3-compatible object storage: `move_to` is CopyObject + DeleteObject
    /// and reports failure through `MoveOutcome` so callers can fall back.
    pub const S3: Capabilities = Capabilities::WEBDAV;
}

/// Backend operations the sync engine and `remote batch` rely on.
pub trait Storage {
    fn capabilities(&self) -> Capabilities;

    /// GET; `Ok(None)` on 404/410.
    fn get(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<Vec<u8>>>;
    /// GET with a hard response-body limit.
    fn get_limited(
        &self,
        rep: &mut Reporter,
        rel: &[&str],
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>>;
    /// PROPFIND depth 1; `Ok(None)` on 404/410.
    fn list(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<Vec<DavEntry>>>;
    /// PROPFIND depth 0; `Ok(None)` on 404/410.
    fn stat(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<DavEntry>>;
    fn put(&self, rep: &mut Reporter, rel: &[&str], bytes: &[u8]) -> Result<()>;
    /// DELETE; `Ok(false)` when it did not exist.
    fn delete(&self, rep: &mut Reporter, rel: &[&str]) -> Result<bool>;
    /// Create one collection (an existing one is success).
    fn mkcol(&self, rep: &mut Reporter, rel: &[&str]) -> Result<()>;
    /// Create every parent up to `rel`.
    fn ensure_dir(&self, rep: &mut Reporter, rel: &[&str]) -> Result<()>;
    /// MOVE, reporting unsupported/conflict so the caller can fall back.
    fn move_to(&self, rep: &mut Reporter, from: &[&str], to: &[&str]) -> Result<MoveOutcome>;
    /// Human-readable location of a storage path (WebDAV URL or backend key),
    /// used for conflict/backup messages. Never carries credentials.
    fn location(&self, rel: &[&str]) -> String;
    /// Cheap connectivity probe (WebDAV: PROPFIND on the root).
    fn probe(&self, rep: &mut Reporter) -> Result<u16>;
}

impl Storage for DavClient {
    fn capabilities(&self) -> Capabilities {
        Capabilities::WEBDAV
    }

    fn get(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<Vec<u8>>> {
        DavClient::get(self, rep, rel)
    }

    fn get_limited(
        &self,
        rep: &mut Reporter,
        rel: &[&str],
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>> {
        DavClient::get_limited(self, rep, rel, max_bytes)
    }

    fn list(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<Vec<DavEntry>>> {
        DavClient::list(self, rep, rel)
    }

    fn stat(&self, rep: &mut Reporter, rel: &[&str]) -> Result<Option<DavEntry>> {
        DavClient::stat(self, rep, rel)
    }

    fn put(&self, rep: &mut Reporter, rel: &[&str], bytes: &[u8]) -> Result<()> {
        DavClient::put(self, rep, rel, bytes)
    }

    fn delete(&self, rep: &mut Reporter, rel: &[&str]) -> Result<bool> {
        DavClient::delete(self, rep, rel)
    }

    fn mkcol(&self, rep: &mut Reporter, rel: &[&str]) -> Result<()> {
        DavClient::mkcol(self, rep, rel)
    }

    fn ensure_dir(&self, rep: &mut Reporter, rel: &[&str]) -> Result<()> {
        DavClient::ensure_dir(self, rep, rel)
    }

    fn move_to(&self, rep: &mut Reporter, from: &[&str], to: &[&str]) -> Result<MoveOutcome> {
        DavClient::move_to(self, rep, from, to)
    }

    fn location(&self, rel: &[&str]) -> String {
        DavClient::url_for(self, rel)
    }

    fn probe(&self, rep: &mut Reporter) -> Result<u16> {
        DavClient::probe(self, rep)
    }
}
