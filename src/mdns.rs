//! mDNS announcement: the server answers for `<name>.local` on the home
//! network, next to the responder built into Windows (both share UDP 5353).

use std::collections::HashMap;

use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};

pub const DEFAULT_NAME: &str = "f";
const SERVICE_TYPE: &str = "_http._tcp.local.";

pub struct Mdns {
    daemon: Option<ServiceDaemon>,
    fullname: Option<String>,
    port: u16,
}

/// A host label: latin letters, digits and hyphens, 1 to 63 characters.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Mdns {
    pub fn disabled() -> Self {
        Mdns { daemon: None, fullname: None, port: 0 }
    }

    pub fn start(name: &str, port: u16) -> Self {
        let daemon = match ServiceDaemon::new() {
            Ok(daemon) => daemon,
            Err(e) => {
                crate::log_error!("mDNS is not available: {e}");
                return Mdns::disabled();
            }
        };
        // Only IPv4 addresses are announced: link-local IPv6 addresses need
        // a scope id that browsers cannot use in a URL.
        if let Err(e) = daemon.disable_interface(IfKind::IPv6) {
            crate::log_warn!("mDNS: cannot switch IPv6 off: {e}");
        }
        let mut mdns = Mdns { daemon: Some(daemon), fullname: None, port };
        mdns.register(name);
        mdns
    }

    fn register(&mut self, name: &str) {
        let Some(daemon) = self.daemon.as_ref() else { return };
        let host = format!("{name}.local.");
        // Addresses are filled in by the daemon and follow network changes,
        // so the name keeps working when Wi-Fi connects after the service
        // has started or the address changes.
        let info = ServiceInfo::new(SERVICE_TYPE, name, &host, "", self.port, None::<HashMap<String, String>>)
            .map(|info| info.enable_addr_auto());
        match info {
            Ok(info) => {
                let fullname = info.get_fullname().to_string();
                match daemon.register(info) {
                    Ok(()) => {
                        crate::log_info!("mDNS: announcing {name}.local");
                        self.fullname = Some(fullname);
                    }
                    Err(e) => crate::log_error!("mDNS: cannot announce {name}.local: {e}"),
                }
            }
            Err(e) => crate::log_error!("mDNS: bad service description: {e}"),
        }
    }

    /// Switches the announced name without restarting the server.
    pub fn rename(&mut self, name: &str) {
        self.unregister();
        self.register(name);
    }

    fn unregister(&mut self) {
        if let (Some(daemon), Some(fullname)) = (self.daemon.as_ref(), self.fullname.take()) {
            if let Ok(receiver) = daemon.unregister(&fullname) {
                // Wait briefly so the goodbye packet goes out.
                let _ = receiver.recv_timeout(std::time::Duration::from_secs(1));
            }
        }
    }

    pub fn stop(&mut self) {
        self.unregister();
        if let Some(daemon) = self.daemon.take() {
            let _ = daemon.shutdown();
        }
    }
}
