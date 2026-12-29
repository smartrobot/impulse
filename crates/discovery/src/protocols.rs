//! Native network discovery and unicast probes for multi-brand AVRs:
//! - **Onkyo / Integra / Pioneer:** eISCP UDP discovery (`:60128`, `!xECNQSTN`)
//! - **Yamaha:** YXC HTTP JSON (`:80/YamahaExtendedControl/v1/system/getDeviceInfo`)
//! - **Anthem:** Anthem IP Control TCP (`:14999`, `IDM?;`)
//! - **NAD:** BluOS HTTP XML (`:11000/SyncStatus`)
//! - **Arcam:** Arcam IP Control TCP (`:50000`, software version query `0x21 0x01 0x04 0x01 0xF0 0x0D`)

use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::{Instant, timeout};

pub const EISCP_PORT: u16 = 60128;
pub const YAMAHA_YXC_PORT: u16 = 80;
pub const ANTHEM_PORT: u16 = 14999;
pub const ARCAM_PORT: u16 = 50000;
pub const NAD_BLUOS_PORT: u16 = 11000;
pub const DENON_TELNET_PORT: u16 = 23;

/// Identified AVR brand family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum Brand {
    DenonMarantz,
    Arcam,
    Yamaha,
    Pioneer,
    Onkyo,
    Integra,
    Anthem,
    Nad,
    #[default]
    Unknown,
}

/// Native network control protocol discovered on the receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum ControlProtocol {
    DenonTelnet,
    Eiscp,
    YamahaYxc,
    AnthemIp,
    ArcamIp,
    NadBluos,
}

/// Information discovered by one protocol-specific probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeHit {
    pub host: IpAddr,
    pub brand: Brand,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub name: Option<String>,
    pub control_protocol: ControlProtocol,
    pub control_port: u16,
}

/// Classify a receiver brand from UPnP manufacturer / model strings.
pub fn classify_brand(manufacturer: Option<&str>, model: Option<&str>) -> Brand {
    let mfg = manufacturer.unwrap_or("").to_ascii_lowercase();
    let mdl = model.unwrap_or("").to_ascii_lowercase();

    if mfg.contains("denon") || mfg.contains("marantz") || mfg.contains("sound united") || mfg.contains("d&m") {
        return Brand::DenonMarantz;
    }
    if mfg.contains("yamaha") || mdl.starts_with("rx-a") || mdl.starts_with("rx-v") || mdl.starts_with("cx-a") {
        return Brand::Yamaha;
    }
    if mfg.contains("integra") || mdl.starts_with("drx-") || mdl.starts_with("drc-") || mdl.starts_with("dtr-") || mdl.starts_with("dhc-") {
        return Brand::Integra;
    }
    if mfg.contains("pioneer") || mdl.starts_with("vsx-") || mdl.starts_with("vsa-") || mdl.starts_with("sc-lx") || mdl.starts_with("elite") {
        return Brand::Pioneer;
    }
    if mfg.contains("onkyo") || mdl.starts_with("tx-rz") || mdl.starts_with("tx-nr") || mdl.starts_with("pr-rz") || mdl.starts_with("ht-r") {
        return Brand::Onkyo;
    }
    if mfg.contains("arcam") || mdl.starts_with("avr") && (mdl.contains("arcam") || matches!(mdl.as_str(), "avr5" | "avr10" | "avr11" | "avr20" | "avr21" | "avr30" | "avr31" | "av40" | "av41")) {
        return Brand::Arcam;
    }
    if mfg.contains("anthem") || mdl.starts_with("mrx") || mdl.starts_with("avm") {
        return Brand::Anthem;
    }
    if mfg.contains("nad") || mfg.contains("lenbrook") || mdl.starts_with("t758") || mdl.starts_with("t778") || mdl.starts_with("m17") || mdl.starts_with("m33") {
        return Brand::Nad;
    }
    if mdl.starts_with("avr-x") || mdl.starts_with("avr-s") || mdl.starts_with("avc-") || mdl.starts_with("cinema ") || mdl.starts_with("sr") || mdl.starts_with("av10") || mdl.starts_with("av20") || mdl.starts_with("av30") {
        return Brand::DenonMarantz;
    }
    Brand::Unknown
}

/// Build an eISCP packet wrapping `payload` (e.g. `"!xECNQSTN\r\n"`).
pub fn encode_eiscp(payload: &str) -> Vec<u8> {
    let data = payload.as_bytes();
    let mut pkt = Vec::with_capacity(16 + data.len());
    pkt.extend_from_slice(b"ISCP");
    pkt.extend_from_slice(&16u32.to_be_bytes());
    pkt.extend_from_slice(&(data.len() as u32).to_be_bytes());
    pkt.push(0x01); // version
    pkt.extend_from_slice(&[0x00, 0x00, 0x00]); // reserved
    pkt.extend_from_slice(data);
    pkt
}

/// Parse an eISCP `!1ECN<model>/<port>/<area>/<id>` discovery reply.
pub fn parse_eiscp_ecn(host: IpAddr, packet: &[u8]) -> Option<ProbeHit> {
    if packet.len() < 20 || &packet[0..4] != b"ISCP" {
        return None;
    }
    let header_len = u32::from_be_bytes(packet[4..8].try_into().ok()?) as usize;
    let data_len = u32::from_be_bytes(packet[8..12].try_into().ok()?) as usize;
    if header_len < 16 || packet.len() < header_len {
        return None;
    }
    let end = (header_len + data_len).min(packet.len());
    let text = std::str::from_utf8(&packet[header_len..end]).ok()?;
    let trimmed = text.trim_end_matches(['\r', '\n', '\x1a', '\0']);
    let body = trimmed
        .strip_prefix("!1ECN")
        .or_else(|| trimmed.strip_prefix("!xECN"))?;
    let mut parts = body.split('/');
    let model = parts.next()?.trim();
    if model.is_empty() {
        return None;
    }
    let port = parts
        .next()
        .and_then(|p| p.trim().parse::<u16>().ok())
        .filter(|&p| p != 0)
        .unwrap_or(EISCP_PORT);
    let brand = match classify_brand(None, Some(model)) {
        Brand::Unknown => Brand::Onkyo,
        b => b,
    };
    let mfg = match brand {
        Brand::Integra => "Integra",
        Brand::Pioneer => "Pioneer",
        _ => "Onkyo",
    };
    Some(ProbeHit {
        host,
        brand,
        manufacturer: Some(mfg.into()),
        model: Some(model.into()),
        name: None,
        control_protocol: ControlProtocol::Eiscp,
        control_port: port,
    })
}

/// Broadcast (or unicast to `only_host`) eISCP discovery on UDP `:60128` for Onkyo / Integra / Pioneer.
pub async fn discover_eiscp(
    bind: SocketAddr,
    target_override: Option<SocketAddr>,
    only_host: Option<IpAddr>,
    listen: Duration,
) -> Vec<ProbeHit> {
    let Ok(sock) = UdpSocket::bind(bind).await else {
        return Vec::new();
    };
    let _ = sock.set_broadcast(true);
    let target = target_override.unwrap_or_else(|| {
        let ip = only_host.unwrap_or(IpAddr::V4(Ipv4Addr::BROADCAST));
        SocketAddr::new(ip, EISCP_PORT)
    });
    let pkt = encode_eiscp("!xECNQSTN\r\n");
    for _ in 0..2 {
        let _ = sock.send_to(&pkt, target).await;
    }

    let mut hits = Vec::new();
    let deadline = Instant::now() + listen;
    let mut buf = vec![0u8; 2048];
    while let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await {
        if only_host.is_some_and(|h| h != from.ip()) {
            continue;
        }
        if let Some(hit) = parse_eiscp_ecn(from.ip(), &buf[..n])
            && !hits.iter().any(|h: &ProbeHit| h.host == hit.host)
        {
            hits.push(hit);
        }
    }
    hits
}

/// Minimal HTTP GET helper returning the body on HTTP 200.
async fn http_get_200(host: IpAddr, port: u16, path: &str, wait: Duration) -> Option<String> {
    let fut = async {
        let mut s = TcpStream::connect((host, port)).await.ok()?;
        let req = format!("GET {path} HTTP/1.0\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).await.ok()?;
        let mut raw = Vec::new();
        s.take(256 * 1024).read_to_end(&mut raw).await.ok()?;
        let text = String::from_utf8_lossy(&raw);
        let status_ok = text.starts_with("HTTP/1.") && text.split_whitespace().nth(1) == Some("200");
        if !status_ok {
            return None;
        }
        let (_, body) = text.split_once("\r\n\r\n")?;
        Some(body.to_string())
    };
    timeout(wait, fut).await.ok().flatten()
}

/// Probe Yamaha Extended Control (`GET /YamahaExtendedControl/v1/system/getDeviceInfo`).
pub async fn probe_yamaha_yxc(host: IpAddr, port: u16, wait: Duration) -> Option<ProbeHit> {
    let body = http_get_200(host, port, "/YamahaExtendedControl/v1/system/getDeviceInfo", wait).await?;
    let val: serde_json::Value = serde_json::from_str(&body).ok()?;
    if val.get("response_code").and_then(|v| v.as_i64()) != Some(0) {
        return None;
    }
    let model = val.get("model_name").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    Some(ProbeHit {
        host,
        brand: Brand::Yamaha,
        manufacturer: Some("Yamaha".into()),
        model,
        name: None,
        control_protocol: ControlProtocol::YamahaYxc,
        control_port: port,
    })
}

/// Probe NAD / BluOS (`GET :11000/SyncStatus`).
pub async fn probe_nad_bluos(host: IpAddr, port: u16, wait: Duration) -> Option<ProbeHit> {
    let xml = http_get_200(host, port, "/SyncStatus", wait).await?;
    let doc = roxmltree::Document::parse(&xml).ok()?;
    let root = doc.root_element();
    if root.tag_name().name() != "SyncStatus" {
        return None;
    }
    let brand_attr = root.attribute("brand").unwrap_or("");
    let model = root.attribute("modelName").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let name = root.attribute("name").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let brand = classify_brand(Some(brand_attr), model.as_deref());
    if brand != Brand::Nad {
        return None;
    }
    Some(ProbeHit {
        host,
        brand: Brand::Nad,
        manufacturer: Some("NAD".into()),
        model,
        name,
        control_protocol: ControlProtocol::NadBluos,
        control_port: port,
    })
}

/// Probe Anthem IP Control (`TCP :14999`, sends `IDM?;`, expects `IDM<model>;`).
pub async fn probe_anthem_ip(host: IpAddr, port: u16, wait: Duration) -> Option<ProbeHit> {
    let fut = async {
        let mut s = TcpStream::connect((host, port)).await.ok()?;
        s.write_all(b"IDM?;\r\n").await.ok()?;
        let mut buf = [0u8; 512];
        let n = s.read(&mut buf).await.ok()?;
        let text = std::str::from_utf8(&buf[..n]).ok()?;
        for part in text.split(';') {
            let t = part.trim();
            if let Some(model) = t.strip_prefix("IDM") {
                let model = model.trim();
                if !model.is_empty() {
                    return Some(ProbeHit {
                        host,
                        brand: Brand::Anthem,
                        manufacturer: Some("Anthem".into()),
                        model: Some(model.to_string()),
                        name: None,
                        control_protocol: ControlProtocol::AnthemIp,
                        control_port: port,
                    });
                }
            }
        }
        None
    };
    timeout(wait, fut).await.ok().flatten()
}

/// Probe Arcam IP Control (`TCP :50000`, software version query `0x21 0x01 0x04 0x01 0xF0 0x0D`).
pub async fn probe_arcam_ip(host: IpAddr, port: u16, wait: Duration) -> Option<ProbeHit> {
    let fut = async {
        let mut s = TcpStream::connect((host, port)).await.ok()?;
        s.write_all(&[0x21, 0x01, 0x04, 0x01, 0xF0, 0x0D]).await.ok()?;
        let mut buf = [0u8; 64];
        let n = s.read(&mut buf).await.ok()?;
        // Valid Arcam reply: Start 0x21, Zone 0x01, CC 0x04, Answer 0x00 (OK)
        if n >= 6 && buf[0] == 0x21 && buf[2] == 0x04 && buf[3] == 0x00 {
            return Some(ProbeHit {
                host,
                brand: Brand::Arcam,
                manufacturer: Some("Arcam".into()),
                model: None,
                name: None,
                control_protocol: ControlProtocol::ArcamIp,
                control_port: port,
            });
        }
        None
    };
    timeout(wait, fut).await.ok().flatten()
}

/// Run all direct protocol probes in parallel against a single host IP (used for manual IP lookup).
pub async fn probe_host_protocols(host: IpAddr, wait: Duration) -> Vec<ProbeHit> {
    let (eiscp, yamaha, anthem, arcam, nad) = tokio::join!(
        discover_eiscp(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            None,
            Some(host),
            wait.min(Duration::from_millis(900)),
        ),
        probe_yamaha_yxc(host, YAMAHA_YXC_PORT, wait),
        probe_anthem_ip(host, ANTHEM_PORT, wait),
        probe_arcam_ip(host, ARCAM_PORT, wait),
        probe_nad_bluos(host, NAD_BLUOS_PORT, wait),
    );
    let mut hits = eiscp;
    if let Some(h) = yamaha {
        hits.push(h);
    }
    if let Some(h) = anthem {
        hits.push(h);
    }
    if let Some(h) = arcam {
        hits.push(h);
    }
    if let Some(h) = nad {
        hits.push(h);
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_eiscp_for_onkyo_integra_and_pioneer() {
        let ip: IpAddr = "192.168.1.40".parse().unwrap();
        let onkyo = encode_eiscp("!1ECNTX-RZ50/60128/DX/0009B0123456\x1a\r\n");
        let hit = parse_eiscp_ecn(ip, &onkyo).unwrap();
        assert_eq!(hit.brand, Brand::Onkyo);
        assert_eq!(hit.model.as_deref(), Some("TX-RZ50"));
        assert_eq!(hit.control_port, 60128);

        let integra = encode_eiscp("!1ECNDRX-5.4/60128/DX/0009B0999999\x1a\r\n");
        let hit = parse_eiscp_ecn(ip, &integra).unwrap();
        assert_eq!(hit.brand, Brand::Integra);
        assert_eq!(hit.model.as_deref(), Some("DRX-5.4"));

        let pioneer = encode_eiscp("!1ECNVSX-LX505/60128/DX/0009B0888888\x1a\r\n");
        let hit = parse_eiscp_ecn(ip, &pioneer).unwrap();
        assert_eq!(hit.brand, Brand::Pioneer);
        assert_eq!(hit.model.as_deref(), Some("VSX-LX505"));
    }

    #[tokio::test]
    async fn probes_yamaha_anthem_arcam_and_nad_against_mock_listeners() {
        // Yamaha YXC mock
        let yam = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let yam_port = yam.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = yam.accept().await.unwrap();
            let mut b = [0u8; 512];
            let _ = s.read(&mut b).await;
            let body = r#"{"response_code":0,"model_name":"RX-A6A","device_id":"abc"}"#;
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
        });
        let hit = probe_yamaha_yxc("127.0.0.1".parse().unwrap(), yam_port, Duration::from_secs(1)).await.unwrap();
        assert_eq!(hit.brand, Brand::Yamaha);
        assert_eq!(hit.model.as_deref(), Some("RX-A6A"));

        // Anthem mock
        let ant = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ant_port = ant.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = ant.accept().await.unwrap();
            let mut b = [0u8; 64];
            let _ = s.read(&mut b).await;
            let _ = s.write_all(b"IDMMRX 740;\r\n").await;
        });
        let hit = probe_anthem_ip("127.0.0.1".parse().unwrap(), ant_port, Duration::from_secs(1)).await.unwrap();
        assert_eq!(hit.brand, Brand::Anthem);
        assert_eq!(hit.model.as_deref(), Some("MRX 740"));

        // Arcam mock
        let arc = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let arc_port = arc.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = arc.accept().await.unwrap();
            let mut b = [0u8; 64];
            let _ = s.read(&mut b).await;
            let _ = s.write_all(&[0x21, 0x01, 0x04, 0x00, 0x02, 0x01, 0x54, 0x0D]).await;
        });
        let hit = probe_arcam_ip("127.0.0.1".parse().unwrap(), arc_port, Duration::from_secs(1)).await.unwrap();
        assert_eq!(hit.brand, Brand::Arcam);

        // NAD BluOS mock
        let nad = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let nad_port = nad.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = nad.accept().await.unwrap();
            let mut b = [0u8; 512];
            let _ = s.read(&mut b).await;
            let body = r#"<SyncStatus brand="NAD" modelName="T778" name="Theater"/>"#;
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
        });
        let hit = probe_nad_bluos("127.0.0.1".parse().unwrap(), nad_port, Duration::from_secs(1)).await.unwrap();
        assert_eq!(hit.brand, Brand::Nad);
        assert_eq!(hit.model.as_deref(), Some("T778"));
        assert_eq!(hit.name.as_deref(), Some("Theater"));
    }
}
