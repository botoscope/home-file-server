//! mDNS announcement: the server answers for `<name>.local` on the home
//! network, next to the responder built into Windows (both share UDP 5353).

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use socket2::{Domain, Protocol, Socket, Type};

pub const DEFAULT_NAME: &str = "f";
const SERVICE_TYPE: &str = "_http._tcp.local.";

const MDNS_PORT: u16 = 5353;
const MDNS_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);

pub struct Mdns {
    daemon: Option<ServiceDaemon>,
    fullname: Option<String>,
    port: u16,
    direct: Option<DirectAnswers>,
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
        Mdns { daemon: None, fullname: None, port: 0, direct: None }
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
        let mut mdns = Mdns { daemon: Some(daemon), fullname: None, port, direct: DirectAnswers::start(name) };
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
        if let Some(direct) = &self.direct {
            *direct.name.lock().unwrap_or_else(|e| e.into_inner()) = name.to_string();
        }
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
        if let Some(direct) = self.direct.take() {
            direct.stop();
        }
        self.unregister();
        if let Some(daemon) = self.daemon.take() {
            let _ = daemon.shutdown();
        }
    }
}

// ------------------------------------------------- answers to one-shot queries

/// A client that asks for a name from a port other than 5353 ("one-shot"
/// query, RFC 6762 section 6.7) must get the answer straight back to that
/// port. Android phones resolve `.local` names this way. The mdns-sd daemon
/// sends every answer to the multicast group only, which such a client never
/// hears, so these queries are answered here, on a second socket that shares
/// UDP 5353.
struct DirectAnswers {
    name: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

/// How often the multicast group is joined again, to follow network changes
/// (Wi-Fi that connects after the service has started).
const REJOIN_EVERY: Duration = Duration::from_secs(30);

impl DirectAnswers {
    fn start(name: &str) -> Option<Self> {
        let socket = match open_socket() {
            Ok(socket) => socket,
            Err(e) => {
                crate::log_warn!("mDNS: phones may not find the name, direct answers are off: {e}");
                return None;
            }
        };
        let name = Arc::new(Mutex::new(name.to_string()));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_name, thread_stop) = (name.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("mdns-direct".into())
            .spawn(move || direct_loop(socket, thread_name, thread_stop))
            .ok()?;
        Some(DirectAnswers { name, stop, thread })
    }

    fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.thread.join();
    }
}

fn open_socket() -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.bind(&SocketAddr::from(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, MDNS_PORT)).into())?;
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    Ok(socket.into())
}

fn ipv4_interfaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|iface| match iface.addr {
            if_addrs::IfAddr::V4(v4) => Some((v4.ip, v4.netmask)),
            _ => None,
        })
        .collect()
}

/// The address of this computer in the network the question came from.
fn address_for(client: Ipv4Addr, interfaces: &[(Ipv4Addr, Ipv4Addr)]) -> Option<Ipv4Addr> {
    let same_network = |(ip, mask): &(Ipv4Addr, Ipv4Addr)| {
        let mask = u32::from(*mask);
        mask != 0 && u32::from(*ip) & mask == u32::from(client) & mask
    };
    interfaces
        .iter()
        .find(|iface| same_network(iface))
        .or_else(|| interfaces.iter().find(|(ip, _)| !ip.is_loopback() && !ip.is_link_local()))
        .map(|(ip, _)| *ip)
}

fn direct_loop(socket: UdpSocket, name: Arc<Mutex<String>>, stop: Arc<AtomicBool>) {
    let mut buf = [0u8; 1500];
    let mut joined_at: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        if joined_at.map_or(true, |at| at.elapsed() >= REJOIN_EVERY) {
            for (ip, _) in ipv4_interfaces() {
                // Fails when already joined: that is fine.
                let _ = socket.join_multicast_v4(&MDNS_GROUP, &ip);
            }
            joined_at = Some(Instant::now());
        }
        let (len, from) = match socket.recv_from(&mut buf) {
            Ok(received) => received,
            Err(_) => continue, // read timeout, or a network hiccup
        };
        // Questions from port 5353 are ordinary multicast ones: the daemon answers them.
        let IpAddr::V4(client) = from.ip() else { continue };
        if from.port() == MDNS_PORT {
            continue;
        }
        let host = format!("{}.local", name.lock().unwrap_or_else(|e| e.into_inner()));
        let Some(address) = address_for(client, &ipv4_interfaces()) else { continue };
        if let Some(answer) = direct_answer(&buf[..len], &host, address) {
            let _ = socket.send_to(&answer, from);
        }
    }
}

const TYPE_A: u16 = 1;
const TYPE_AAAA: u16 = 28;
const TYPE_ANY: u16 = 255;
/// One-shot answers must not be cached for long (RFC 6762: at most 10 s).
const DIRECT_TTL: u32 = 10;

/// Builds the answer to a one-shot query, or `None` when the packet is not a
/// question about `host`. An address question gets the address; a question
/// for an IPv6 address gets an empty answer, so the client does not wait.
fn direct_answer(query: &[u8], host: &str, address: Ipv4Addr) -> Option<Vec<u8>> {
    if query.len() < 12 || query[2] & 0x80 != 0 {
        return None; // too short, or an answer and not a question
    }
    let questions = u16::from_be_bytes([query[4], query[5]]) as usize;
    let mut offset = 12;
    let mut echoed: Vec<(Vec<u8>, u16)> = Vec::new(); // (name as sent, type)
    for _ in 0..questions.min(8) {
        let start = offset;
        let mut labels: Vec<String> = Vec::new();
        loop {
            let len = *query.get(offset)? as usize;
            offset += 1;
            if len == 0 {
                break;
            }
            if len & 0xc0 != 0 {
                return None; // compressed names do not occur in such questions
            }
            let label = query.get(offset..offset + len)?;
            labels.push(String::from_utf8_lossy(label).to_ascii_lowercase());
            offset += len;
        }
        let name_bytes = query[start..offset].to_vec();
        let qtype = u16::from_be_bytes([*query.get(offset)?, *query.get(offset + 1)?]);
        let qclass = u16::from_be_bytes([*query.get(offset + 2)?, *query.get(offset + 3)?]) & 0x7fff;
        offset += 4;
        let wanted = matches!(qtype, TYPE_A | TYPE_AAAA | TYPE_ANY) && (qclass == 1 || qclass == 255);
        if wanted && labels.join(".") == host.to_ascii_lowercase() {
            echoed.push((name_bytes, qtype));
        }
    }
    if echoed.is_empty() {
        return None;
    }
    let answers = echoed.iter().filter(|(_, qtype)| *qtype != TYPE_AAAA).count() as u16;
    let mut out = Vec::with_capacity(128);
    out.extend_from_slice(&query[0..2]); // the same id
    out.extend_from_slice(&[0x84, 0x00]); // answer, authoritative
    out.extend_from_slice(&(echoed.len() as u16).to_be_bytes());
    out.extend_from_slice(&answers.to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    let mut name_at: Vec<u16> = Vec::new();
    for (name_bytes, qtype) in &echoed {
        name_at.push(out.len() as u16);
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&qtype.to_be_bytes());
        out.extend_from_slice(&[0, 1]); // class IN
    }
    for ((_, qtype), at) in echoed.iter().zip(&name_at) {
        if *qtype == TYPE_AAAA {
            continue;
        }
        out.extend_from_slice(&(0xc000 | at).to_be_bytes()); // pointer to the name above
        out.extend_from_slice(&TYPE_A.to_be_bytes());
        out.extend_from_slice(&[0, 1]);
        out.extend_from_slice(&DIRECT_TTL.to_be_bytes());
        out.extend_from_slice(&[0, 4]);
        out.extend_from_slice(&address.octets());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(host: &str, qtype: u16, id: u16) -> Vec<u8> {
        let mut q = Vec::new();
        q.extend_from_slice(&id.to_be_bytes());
        q.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        for label in host.split('.') {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.push(0);
        q.extend_from_slice(&qtype.to_be_bytes());
        q.extend_from_slice(&[0, 1]);
        q
    }

    #[test]
    fn one_shot_address_question_is_answered() {
        let ip = Ipv4Addr::new(192, 168, 1, 45);
        let answer = direct_answer(&question("F.Local", TYPE_A, 0x1234), "f.local", ip).expect("answer");
        assert_eq!(&answer[0..2], &[0x12, 0x34]); // same id
        assert_eq!(answer[2] & 0x80, 0x80); // an answer
        assert_eq!(&answer[4..8], &[0, 1, 0, 1]); // one question echoed, one record
        assert_eq!(&answer[answer.len() - 4..], &ip.octets());
        assert_eq!(&answer[answer.len() - 10..answer.len() - 6], &DIRECT_TTL.to_be_bytes());
    }

    #[test]
    fn ipv6_question_gets_an_empty_answer_and_others_none() {
        let ip = Ipv4Addr::new(192, 168, 1, 45);
        let answer = direct_answer(&question("f.local", TYPE_AAAA, 7), "f.local", ip).expect("answer");
        assert_eq!(&answer[4..8], &[0, 1, 0, 0]);
        assert!(direct_answer(&question("other.local", TYPE_A, 7), "f.local", ip).is_none());
        assert!(direct_answer(&question("f.local", 12, 7), "f.local", ip).is_none()); // PTR
        let mut response = question("f.local", TYPE_A, 7);
        response[2] = 0x84;
        assert!(direct_answer(&response, "f.local", ip).is_none());
        assert!(direct_answer(&[1, 2, 3], "f.local", ip).is_none());
    }

    #[test]
    fn the_address_of_the_clients_network_is_chosen() {
        let interfaces = [
            (Ipv4Addr::new(127, 0, 0, 1), Ipv4Addr::new(255, 0, 0, 0)),
            (Ipv4Addr::new(10, 0, 0, 5), Ipv4Addr::new(255, 255, 255, 0)),
            (Ipv4Addr::new(192, 168, 1, 45), Ipv4Addr::new(255, 255, 255, 0)),
        ];
        assert_eq!(address_for(Ipv4Addr::new(192, 168, 1, 41), &interfaces), Some(Ipv4Addr::new(192, 168, 1, 45)));
        assert_eq!(address_for(Ipv4Addr::new(127, 0, 0, 1), &interfaces), Some(Ipv4Addr::new(127, 0, 0, 1)));
        assert_eq!(address_for(Ipv4Addr::new(172, 16, 0, 9), &interfaces), Some(Ipv4Addr::new(10, 0, 0, 5)));
    }
}
