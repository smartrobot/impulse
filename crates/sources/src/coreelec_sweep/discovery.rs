//! Zero-dependency mDNS (RFC 6762 / RFC 6763) discovery for CoreELEC / Kodi.
//!
//! Sends unicast-response (`QU = 1`) PTR queries to `224.0.0.251:5353` for:
//! - `_xbmc-jsonrpc-h._tcp.local.` (Kodi HTTP JSON-RPC, carries exact HTTP port)
//! - `_xbmc-jsonrpc._tcp.local.` (Kodi TCP JSON-RPC fallback when HTTP is disabled)
//!
//! Because queries go out from an ephemeral port with the `QU` bit set,
//! Avahi/CoreELEC answers directly via unicast without conflicting with the
//! host OS's mDNS daemon on port 5353.

use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

pub const MDNS_ADDR: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(224, 0, 0, 251), 5353);
pub const SERVICE_HTTP: &str = "_xbmc-jsonrpc-h._tcp.local";
pub const SERVICE_TCP: &str = "_xbmc-jsonrpc._tcp.local";

const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_SRV: u16 = 33;
const CLASS_IN_QU: u16 = 0x8001; // IN (1) | QU unicast-response bit (0x8000)

/// A CoreELEC / Kodi device found on the local network via mDNS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoreelecDevice {
    /// Friendly instance name advertised by Kodi (e.g. "CoreELEC").
    pub name: String,
    /// IPv4 address (or hostname fallback if no A record arrived).
    pub host: String,
    /// HTTP JSON-RPC port (exact from `_xbmc-jsonrpc-h._tcp`, or 8080 fallback).
    pub port: u16,
    /// mDNS target hostname (e.g. `CoreELEC.local`).
    pub hostname: Option<String>,
    /// `true` when `_xbmc-jsonrpc-h._tcp` (HTTP remote control) was advertised.
    pub http_advertised: bool,
}

/// Discover CoreELEC / Kodi devices on the LAN via mDNS.
pub async fn discover_coreelec(timeout: Duration) -> std::io::Result<Vec<CoreelecDevice>> {
    let sock = UdpSocket::bind("0.0.0.0:0").await?;
    let _ = sock.set_multicast_ttl_v4(255);

    let q_http = encode_query(1, SERVICE_HTTP, TYPE_PTR);
    let q_tcp = encode_query(2, SERVICE_TCP, TYPE_PTR);

    let _ = sock.send_to(&q_http, MDNS_ADDR).await;
    let _ = sock.send_to(&q_tcp, MDNS_ADDR).await;

    let mut acc = Accumulator::default();
    let deadline = Instant::now() + timeout;
    let mut resent = false;
    let resend_at = Instant::now() + Duration::from_millis(400).min(timeout / 2);
    let mut followups_sent = std::collections::HashSet::<String>::new();
    let mut buf = [0u8; 4096];

    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if !resent && now >= resend_at {
            resent = true;
            let _ = sock.send_to(&q_http, MDNS_ADDR).await;
            let _ = sock.send_to(&q_tcp, MDNS_ADDR).await;
        }
        let wait = (deadline - now).min(Duration::from_millis(120));
        match tokio::time::timeout(wait, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, src))) => {
                acc.ingest_packet(&buf[..n], src.ip());
                // If any PTR arrived without SRV/A in the additional section,
                // ask for SRV + A directly.
                for name in acc.missing_srv() {
                    if followups_sent.insert(format!("SRV:{name}")) {
                        let pkt = encode_query(3, &name, TYPE_SRV);
                        let _ = sock.send_to(&pkt, MDNS_ADDR).await;
                    }
                }
                for host in acc.missing_a() {
                    if followups_sent.insert(format!("A:{host}")) {
                        let pkt = encode_query(4, &host, TYPE_A);
                        let _ = sock.send_to(&pkt, MDNS_ADDR).await;
                    }
                }
            }
            Ok(Err(_)) => break,
            Err(_) => continue,
        }
    }

    Ok(acc.resolve())
}

/// Encode a single-question mDNS query packet with `QU = 1` (unicast reply).
pub fn encode_query(id: u16, qname: &str, qtype: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes()); // standard query flags
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    out.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    encode_name(qname, &mut out);
    out.extend_from_slice(&qtype.to_be_bytes());
    out.extend_from_slice(&CLASS_IN_QU.to_be_bytes());
    out
}

fn encode_name(name: &str, out: &mut Vec<u8>) {
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            continue;
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
}

#[derive(Debug, Default)]
pub struct Accumulator {
    /// Lowercased instance full name -> (original instance name, is_http, sender_ip)
    instances: HashMap<String, (String, bool, Option<IpAddr>)>,
    /// Lowercased instance full name -> (port, target hostname)
    srvs: HashMap<String, (u16, String)>,
    /// Lowercased target hostname -> IPv4
    addrs: HashMap<String, Ipv4Addr>,
}

impl Accumulator {
    /// Parse a raw DNS/mDNS response packet and record PTR, SRV, and A records.
    pub fn ingest_packet(&mut self, pkt: &[u8], src_ip: IpAddr) {
        if pkt.len() < 12 {
            return;
        }
        let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
        // QR bit (0x8000) must be set for responses.
        if flags & 0x8000 == 0 {
            return;
        }
        let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
        let ancount = u16::from_be_bytes([pkt[6], pkt[7]]) as usize;
        let nscount = u16::from_be_bytes([pkt[8], pkt[9]]) as usize;
        let arcount = u16::from_be_bytes([pkt[10], pkt[11]]) as usize;

        let mut pos = 12usize;
        for _ in 0..qdcount {
            let Some((_, next)) = decode_name(pkt, pos) else { return };
            pos = next + 4;
            if pos > pkt.len() {
                return;
            }
        }

        let total_rr = ancount + nscount + arcount;
        for _ in 0..total_rr {
            let Some((rr_name, next)) = decode_name(pkt, pos) else { return };
            if next + 10 > pkt.len() {
                return;
            }
            let rtype = u16::from_be_bytes([pkt[next], pkt[next + 1]]);
            let rdlen = u16::from_be_bytes([pkt[next + 8], pkt[next + 9]]) as usize;
            let rdata_start = next + 10;
            let rdata_end = rdata_start + rdlen;
            if rdata_end > pkt.len() {
                return;
            }

            let rr_lower = rr_name.to_ascii_lowercase();
            match rtype {
                TYPE_PTR => {
                    if let Some((target, _)) = decode_name(pkt, rdata_start) {
                        let is_http = rr_lower == SERVICE_HTTP;
                        let is_tcp = rr_lower == SERVICE_TCP;
                        if is_http || is_tcp {
                            let key = target.to_ascii_lowercase();
                            self.instances
                                .entry(key)
                                .and_modify(|e| {
                                    if is_http {
                                        e.1 = true;
                                    }
                                })
                                .or_insert((target, is_http, Some(src_ip)));
                        }
                    }
                }
                TYPE_SRV => {
                    if rdlen >= 6 {
                        let port = u16::from_be_bytes([pkt[rdata_start + 4], pkt[rdata_start + 5]]);
                        if let Some((target, _)) = decode_name(pkt, rdata_start + 6) {
                            // Also register the instance if SRV arrived without PTR.
                            if rr_lower.ends_with(&format!(".{SERVICE_HTTP}")) {
                                self.instances
                                    .entry(rr_lower.clone())
                                    .and_modify(|e| e.1 = true)
                                    .or_insert((rr_name.clone(), true, Some(src_ip)));
                            } else if rr_lower.ends_with(&format!(".{SERVICE_TCP}")) {
                                self.instances
                                    .entry(rr_lower.clone())
                                    .or_insert((rr_name.clone(), false, Some(src_ip)));
                            }
                            self.srvs.insert(rr_lower, (port, target));
                        }
                    }
                }
                TYPE_A => {
                    if rdlen == 4 {
                        let ip = Ipv4Addr::new(
                            pkt[rdata_start],
                            pkt[rdata_start + 1],
                            pkt[rdata_start + 2],
                            pkt[rdata_start + 3],
                        );
                        self.addrs.insert(rr_lower, ip);
                    }
                }
                _ => {}
            }
            pos = rdata_end;
        }
    }

    fn missing_srv(&self) -> Vec<String> {
        self.instances
            .iter()
            .filter(|(k, _)| !self.srvs.contains_key(*k))
            .map(|(_, (orig, _, _))| orig.clone())
            .collect()
    }

    fn missing_a(&self) -> Vec<String> {
        self.srvs
            .values()
            .filter(|(_, host)| !self.addrs.contains_key(&host.to_ascii_lowercase()))
            .map(|(_, host)| host.clone())
            .collect()
    }

    /// Combine collected PTR / SRV / A records into deduplicated devices.
    /// When the same host advertises both `_xbmc-jsonrpc-h._tcp` (HTTP) and
    /// `_xbmc-jsonrpc._tcp` (TCP), keep the HTTP entry with its exact port.
    pub fn resolve(&self) -> Vec<CoreelecDevice> {
        // Deduplicate by resolved IP/host, preferring `http_advertised == true`.
        let mut by_host: BTreeMap<String, CoreelecDevice> = BTreeMap::new();

        for (key, (orig_instance, is_http, src_ip)) in &self.instances {
            let (port, target_host) = match self.srvs.get(key) {
                Some((p, h)) => (*p, Some(h.clone())),
                None => (super::kodi::DEFAULT_KODI_PORT, None),
            };
            let ip = target_host
                .as_deref()
                .and_then(|h| self.addrs.get(&h.to_ascii_lowercase()).copied())
                .or_else(|| match src_ip {
                    Some(IpAddr::V4(v4)) if !v4.is_unspecified() => Some(*v4),
                    _ => None,
                });
            let host = match ip {
                Some(v4) => v4.to_string(),
                None => match &target_host {
                    Some(h) => h.clone(),
                    None => continue,
                },
            };
            let friendly = instance_friendly_name(orig_instance);
            let dev = CoreelecDevice {
                name: friendly,
                host: host.clone(),
                port: if *is_http { port } else { super::kodi::DEFAULT_KODI_PORT },
                hostname: target_host,
                http_advertised: *is_http,
            };
            by_host
                .entry(host)
                .and_modify(|existing| {
                    if dev.http_advertised && !existing.http_advertised {
                        *existing = dev.clone();
                    }
                })
                .or_insert(dev);
        }

        let mut list: Vec<CoreelecDevice> = by_host.into_values().collect();
        list.sort_by(|a, b| b.http_advertised.cmp(&a.http_advertised).then_with(|| a.name.cmp(&b.name)));
        list
    }
}

fn instance_friendly_name(instance: &str) -> String {
    let lower = instance.to_ascii_lowercase();
    for suffix in [format!(".{SERVICE_HTTP}"), format!(".{SERVICE_TCP}")] {
        if lower.ends_with(&suffix) {
            let raw = &instance[..instance.len() - suffix.len()];
            return raw.trim().to_string();
        }
    }
    instance.split('.').next().unwrap_or(instance).to_string()
}

/// Decode a DNS wire-format domain name with pointer (`0xC0`) decompression.
fn decode_name(pkt: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut pos = start;
    let mut jumped = false;
    let mut end_pos = start;
    let mut hops = 0usize;

    loop {
        if pos >= pkt.len() || hops > 32 {
            return None;
        }
        let len = pkt[pos];
        if len == 0 {
            if !jumped {
                end_pos = pos + 1;
            }
            break;
        }
        if len & 0xC0 == 0xC0 {
            if pos + 1 >= pkt.len() {
                return None;
            }
            let offset = (((len & 0x3F) as usize) << 8) | (pkt[pos + 1] as usize);
            if !jumped {
                end_pos = pos + 2;
                jumped = true;
            }
            pos = offset;
            hops += 1;
        } else {
            let l = len as usize;
            let s = pos + 1;
            let e = s + l;
            if e > pkt.len() {
                return None;
            }
            labels.push(String::from_utf8_lossy(&pkt[s..e]).into_owned());
            pos = e;
        }
    }

    Some((labels.join("."), end_pos))
}
