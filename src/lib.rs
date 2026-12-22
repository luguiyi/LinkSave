//! LinkSave — WebDAV save-state sync for handheld frontends.
//!
//! This is the standalone CLI a frontend spawns through its wrapper script
//! (the linkSlot card uses `/bin/sh <root>/System/linkSlot/shell/linkslot.sh`,
//! or directly on a host).
//! It is deliberately synchronous (no tokio) and has no UI: it pushes/pulls a
//! set of save units over WebDAV and reports the result through the
//! `LINKSLOT_*`/JSON stdout contract.
//!
//! Feature layout:
//! - default build: HTTP only. HTTPS configs are rejected with a clear
//!   configuration error (exit code 3), so the crate builds without a C
//!   toolchain on Windows hosts.
//! - `tls-rustls`: HTTPS support (rustls + webpki-roots, optional `ca_cert`).

pub mod cache;
pub mod cli;
pub mod config;
pub mod device;
pub mod error;
pub mod hash;
pub mod hashcache;
pub mod http_backend;
pub mod identity;
#[cfg(feature = "lan-sync")]
pub mod lan;
pub mod layout;
pub mod meta;
pub mod migrate;
pub mod model;
pub mod output;
pub mod paths;
pub mod profile;
pub mod remote;
pub mod s3;
pub mod state_format;
pub mod storage;
pub mod store;
pub mod sync;
pub mod unit;
pub mod util;
pub mod webdav;

pub use error::{ErrorKind, LinkError};
pub use output::{Outcome, ResultKind};
