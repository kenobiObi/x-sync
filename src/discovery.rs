//! Zeroconf (mDNS) announcement so the phone finds the computer without typing an IP.

use crate::config::MDNS_SERVICE_TYPE;
use anyhow::{Context, Result};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use std::collections::HashMap;

pub struct Announcer {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Announcer {
    pub fn start(name: &str, server_id: &str, fingerprint: &str, port: u16) -> Result<Self> {
        let daemon = ServiceDaemon::new().context("cannot start mDNS")?;
        // Instance names must be unique on the network: append a short id.
        let instance = format!("{} ({})", name, &server_id[..6.min(server_id.len())]);
        let host = format!("{}-remotelink.local.", sanitize_host(name));
        let mut props = HashMap::new();
        props.insert("id".to_string(), server_id.to_string());
        props.insert("fp".to_string(), fingerprint.to_string());
        props.insert("name".to_string(), name.to_string());
        props.insert("v".to_string(), crate::config::PROTOCOL_VERSION.to_string());

        let info = ServiceInfo::new(MDNS_SERVICE_TYPE, &instance, &host, "", port, props)
            .context("invalid mDNS service")?
            .enable_addr_auto();
        let fullname = info.get_fullname().to_string();
        daemon.register(info).context("cannot register the mDNS service")?;
        Ok(Self { daemon, fullname })
    }

    pub fn stop(self) {
        if let Ok(rx) = self.daemon.unregister(&self.fullname) {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(1));
        }
        let _ = self.daemon.shutdown();
    }
}

fn sanitize_host(name: &str) -> String {
    let host: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let host = host.trim_matches('-');
    if host.is_empty() { "linux".to_string() } else { host.to_string() }
}
