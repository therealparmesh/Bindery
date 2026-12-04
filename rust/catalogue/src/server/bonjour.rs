//! Advertise the Content server's OPDS catalogue to local readers.
use crate::Result;
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use std::{net::SocketAddr, time::Duration};

pub(super) struct Announcement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Announcement {
    pub(super) fn start(address: SocketAddr, feed_path: &str) -> Result<Self> {
        let host = hostname::get()?;
        let host = deunicode::deunicode(
            host.to_string_lossy()
                .split('.')
                .next()
                .unwrap_or("Unknown"),
        );
        let suffix = format!(" port {})", address.port());
        let prefix = format!("Books in calibre (on {host}");
        let label = format!(
            "{}{suffix}",
            &prefix[..prefix.floor_char_boundary((63 - suffix.len()).min(prefix.len()))]
        );
        let ip = address.ip();
        let mut info = ServiceInfo::new(
            "_calibre._tcp.local.",
            &label,
            &format!("{host}.local."),
            if ip.is_unspecified() {
                String::new()
            } else {
                ip.to_string()
            },
            address.port(),
            &[("path", feed_path)][..],
        )?;
        let daemon = ServiceDaemon::new()?;
        let registered = (|| {
            if ip.is_unspecified() {
                info = info.enable_addr_auto();
                if ip.is_ipv4() {
                    info.set_interfaces(vec![IfKind::IPv4]);
                }
            } else if ip.is_loopback() {
                // Loopback interfaces are excluded by mdns-sd until explicitly enabled.
                daemon.disable_interface(IfKind::All)?;
                daemon.enable_interface(IfKind::Addr(ip))?;
                info.set_interfaces(vec![IfKind::Addr(ip)]);
                // Only this host can bind this loopback address and listening port.
                info.set_requires_probe(false);
            }
            let fullname = info.get_fullname().to_owned();
            daemon.register(info)?;
            Ok::<_, mdns_sd::Error>(fullname)
        })();
        match registered {
            Ok(fullname) => Ok(Self { daemon, fullname }),
            Err(e) => {
                let _ = daemon.shutdown();
                Err(e.into())
            }
        }
    }
}

impl Drop for Announcement {
    fn drop(&mut self) {
        if let Ok(done) = self.daemon.unregister(&self.fullname) {
            let _ = done.recv_timeout(Duration::from_millis(500));
        }
        let _ = self.daemon.shutdown();
    }
}
