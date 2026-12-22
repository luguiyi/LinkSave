//! mDNS discovery (P2).
//!
//! Address discovery is optional in the LAN design: manual `--addr/--code` or
//! a pairing URI is always the primary path, and mDNS results are untrusted
//! hints that never change SPKI pins. This build exposes the command contract
//! and keeps it side-effect free; active `_linksave._tcp.local.` browsing is
//! deferred to the P2 milestone rather than returning unauthenticated data as
//! if it were verified.

use crate::error::Result;

#[derive(Clone, Debug, serde::Serialize)]
pub struct DiscoveredHost {
    pub host_id: String,
    pub hub_id: String,
    pub name: String,
    pub app: String,
    pub addresses: Vec<String>,
    pub port: u16,
    pub pairing_open: bool,
}

pub fn discover(_timeout_secs: u64) -> Result<Vec<DiscoveredHost>> {
    // No multicast socket is opened in this milestone. Returning an empty list
    // is an honest "nothing discovered" result; manual address input works.
    Ok(Vec::new())
}
