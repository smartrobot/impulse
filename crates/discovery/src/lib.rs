//! Multi-brand AVR network discovery:
//! - SSDP / UPnP (`urn:schemas-dirac-com:diracio:2`, HEOS `X_AudysseyPort`,
//!   and UPnP manufacturer/model identification for Denon, Marantz, Yamaha,
//!   Onkyo, Integra, Pioneer, Arcam, Anthem, and NAD)
//! - eISCP UDP discovery (`:60128`) for Onkyo, Integra, and Pioneer
//! - Direct protocol probing on manual IP lookup (Yamaha YXC, Anthem `:14999`,
//!   Arcam `:50000`, NAD BluOS `:11000`, eISCP `:60128`)

pub mod protocols;

pub use protocols::{Brand, ControlProtocol};

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::{Instant, timeout};

pub const SSDP_MULTICAST: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(239, 255, 255, 250)), 1900);
pub const DIRAC_NS: &str = "urn:schemas-dirac-com:diracio:2";
const UPNP_NS: &str = "urn:schemas-upnp-org:device-1-0";
const SEARCH_TARGETS: &[&str] = &["upnp:rootdevice", "ssdp:all", DIRAC_NS];

/// Everything found for one receiver (one IP address).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receiver {
    pub host: IpAddr,
    pub name: Option<String>,
    pub model: Option<String>,
    pub manufacturer: Option<String>,
    pub brand: Brand,
    /// DiracIO gRPC port (`X_port`).
    pub dirac_port: Option<u16>,
    /// Dirac REST port (`X_rest_api`).
    pub dirac_rest_port: Option<u16>,
    /// `X_AudysseyPort` from the HEOS description, if published.
    pub audyssey_port: Option<u16>,
    /// Native IP control protocol, if detected.
    pub control_protocol: Option<ControlProtocol>,
    /// Native IP control port (e.g. `23`, `60128`, `80`, `14999`, `50000`, `11000`).
    pub control_port: Option<u16>,
    /// Description URLs read.
    pub descriptions: Vec<String>,
}

impl Receiver {
    pub fn new(host: IpAddr) -> Self {
        Self {
            host,
            name: None,
            model: None,
            manufacturer: None,
            brand: Brand::Unknown,
            dirac_port: None,
            dirac_rest_port: None,
            audyssey_port: None,
            control_protocol: None,
            control_port: None,
            descriptions: Vec::new(),
        }
    }

    pub fn dirac_address(&self) -> Option<String> {
        self.dirac_port.map(|p| format!("{}:{p}", self.host))
    }

    fn apply_hit(&mut self, hit: protocols::ProbeHit) {
        if self.brand == Brand::Unknown || hit.brand != Brand::Unknown {
            self.brand = hit.brand;
        }
        self.manufacturer = self.manufacturer.take().or(hit.manufacturer);
        if hit.model.is_some() {
            self.model = hit.model;
        }
        if self.name.is_none() {
            self.name = hit.name;
        }
        self.control_protocol = Some(hit.control_protocol);
        self.control_port = Some(hit.control_port);
    }
}

/// Fields read from one UPnP description document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Description {
    pub friendly_name: Option<String>,
    pub model_name: Option<String>,
    pub manufacturer: Option<String>,
    pub dirac_port: Option<u16>,
    pub dirac_rest_port: Option<u16>,
    pub audyssey_port: Option<u16>,
}

fn port(text: Option<&str>) -> Option<u16> {
    text?.trim().parse::<u16>().ok().filter(|p| *p != 0)
}

/// Parse a UPnP description. Unknown documents yield an empty Description.
pub fn parse_description(xml: &str) -> Result<Description, roxmltree::Error> {
    let doc = roxmltree::Document::parse(xml)?;
    let find = |ns: Option<&str>, local: &str| {
        doc.descendants()
            .find(|n| n.tag_name().name() == local && ns.is_none_or(|ns| n.tag_name().namespace() == Some(ns)))
            .and_then(|n| n.text())
    };
    Ok(Description {
        friendly_name: find(Some(UPNP_NS), "friendlyName").map(str::to_string),
        model_name: find(Some(UPNP_NS), "modelName").map(str::to_string),
        manufacturer: find(Some(UPNP_NS), "manufacturer").map(str::to_string),
        dirac_port: port(find(Some(DIRAC_NS), "X_port")),
        dirac_rest_port: port(find(Some(DIRAC_NS), "X_rest_api")),
        // Namespace not established; accept the local name anywhere.
        audyssey_port: port(find(None, "X_AudysseyPort")),
    })
}

/// The `LOCATION` header of an SSDP response.
pub fn parse_location(response: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(response).ok()?;
    text.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case("location").then(|| v.trim().to_string())
    })
}

fn m_search(st: &str) -> String {
    format!("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {st}\r\n\r\n")
}

/// Split `http://host:port/path`.
fn split_http_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = rest.split_once('/').map(|(a, p)| (a, format!("/{p}"))).unwrap_or((rest, "/".into()));
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().ok()?),
        None => (authority.to_string(), 80),
    };
    Some((host, port, path))
}

/// Minimal HTTP/1.0 GET (descriptions are small, plain HTTP).
pub async fn http_get(url: &str, limit: usize, wait: Duration) -> std::io::Result<String> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("unsupported URL {url}"));
    let (host, port, path) = split_http_url(url).ok_or_else(bad)?;
    let fut = async {
        let mut s = TcpStream::connect((host.as_str(), port)).await?;
        s.write_all(format!("GET {path} HTTP/1.0\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n").as_bytes()).await?;
        let mut body = Vec::new();
        s.take(limit as u64).read_to_end(&mut body).await?;
        let text = String::from_utf8_lossy(&body).into_owned();
        let status_ok = text.starts_with("HTTP/1.") && text.split_whitespace().nth(1) == Some("200");
        let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
        if !status_ok {
            return Err(std::io::Error::other(format!("{url}: non-200 response")));
        }
        Ok(body)
    };
    timeout(wait, fut).await.map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, url.to_string()))?
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Where M-SEARCH is sent; add the receiver's IP:1900 for a unicast search.
    pub targets: Vec<SocketAddr>,
    /// Local address to bind (choose the interface on multi-homed hosts).
    pub bind: SocketAddr,
    /// How long to collect SSDP responses.
    pub listen: Duration,
    /// Only accept responses from this host.
    pub only_host: Option<IpAddr>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            targets: vec![SSDP_MULTICAST],
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            listen: Duration::from_secs(4),
            only_host: None,
        }
    }
}

impl Options {
    /// Multicast plus a unicast search to `host`, accepting only `host`.
    pub fn for_host(host: IpAddr) -> Self {
        Self { targets: vec![SSDP_MULTICAST, SocketAddr::new(host, 1900)], only_host: Some(host), ..Self::default() }
    }
}

/// Search via SSDP + eISCP + brand-specific IP probes, read every advertised
/// description, and merge by host.
pub async fn discover(opts: &Options) -> std::io::Result<Vec<Receiver>> {
    let sock = UdpSocket::bind(opts.bind).await?;
    // One unreachable target (e.g. no multicast route) must not stop the others.
    let mut sent_any = false;
    let mut last_err = None;
    for _ in 0..2 {
        for t in &opts.targets {
            for st in SEARCH_TARGETS {
                match sock.send_to(m_search(st).as_bytes(), t).await {
                    Ok(_) => sent_any = true,
                    Err(e) => last_err = Some(e),
                }
            }
        }
    }
    if !sent_any {
        return Err(last_err.unwrap_or_else(|| std::io::Error::other("no search targets")));
    }

    // Run LAN eISCP broadcast (Onkyo / Integra / Pioneer) in parallel with SSDP
    // unless the caller targeted a custom local test socket.
    let run_lan_probes = opts.only_host.is_some() || opts.targets.contains(&SSDP_MULTICAST);
    let eiscp_fut = async {
        if run_lan_probes && opts.only_host.is_none() {
            protocols::discover_eiscp(
                opts.bind,
                None,
                None,
                opts.listen.min(Duration::from_millis(1200)),
            )
            .await
        } else {
            Vec::new()
        }
    };
    let host_probes_fut = async {
        if let Some(ip) = opts.only_host {
            protocols::probe_host_protocols(ip, Duration::from_millis(1200)).await
        } else {
            Vec::new()
        }
    };
    let ssdp_fut = async {
        let mut locations: BTreeSet<(IpAddr, String)> = BTreeSet::new();
        let deadline = Instant::now() + opts.listen;
        let mut buf = vec![0u8; 65535];
        while let Ok(r) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await {
            // ICMP port-unreachable after a unicast probe surfaces here on some
            // platforms (Windows); keep listening.
            let Ok((n, from)) = r else { continue };
            if opts.only_host.is_some_and(|h| h != from.ip()) {
                continue;
            }
            if let Some(loc) = parse_location(&buf[..n]) {
                // Only follow descriptions served by the responder itself.
                if split_http_url(&loc).is_some_and(|(h, _, _)| h.parse::<IpAddr>().ok() == Some(from.ip())) {
                    locations.insert((from.ip(), loc));
                }
            }
        }
        locations
    };

    let (locations, eiscp_hits, direct_hits) = tokio::join!(ssdp_fut, eiscp_fut, host_probes_fut);

    let mut by_host: BTreeMap<IpAddr, Receiver> = BTreeMap::new();
    for (host, url) in locations {
        let Ok(xml) = http_get(&url, 1 << 20, Duration::from_secs(3)).await else { continue };
        let Ok(d) = parse_description(&xml) else { continue };
        let r = by_host.entry(host).or_insert_with(|| Receiver::new(host));
        r.descriptions.push(url);
        r.dirac_port = r.dirac_port.or(d.dirac_port);
        r.dirac_rest_port = r.dirac_rest_port.or(d.dirac_rest_port);
        r.audyssey_port = r.audyssey_port.or(d.audyssey_port);
        r.manufacturer = r.manufacturer.take().or(d.manufacturer);
        r.model = r.model.take().or(d.model_name);
        // Prefer the HEOS friendly name (e.g. "Home Theater") over the Dirac one.
        if d.dirac_port.is_none() || r.name.is_none() {
            r.name = d.friendly_name.or(r.name.take());
        }
    }

    for hit in eiscp_hits.into_iter().chain(direct_hits) {
        let r = by_host.entry(hit.host).or_insert_with(|| Receiver::new(hit.host));
        r.apply_hit(hit);
    }

    // Finalize brand classification + targeted control-port verification for SSDP hosts.
    for r in by_host.values_mut() {
        if r.brand == Brand::Unknown {
            r.brand = if r.audyssey_port.is_some() {
                Brand::DenonMarantz
            } else {
                protocols::classify_brand(r.manufacturer.as_deref(), r.model.as_deref())
            };
        }
        if r.control_protocol.is_none() {
            match r.brand {
                Brand::DenonMarantz if r.audyssey_port.is_some() || r.dirac_port.is_some() => {
                    r.control_protocol = Some(ControlProtocol::DenonTelnet);
                    r.control_port = Some(protocols::DENON_TELNET_PORT);
                }
                Brand::Yamaha if run_lan_probes => {
                    if let Some(hit) = protocols::probe_yamaha_yxc(r.host, protocols::YAMAHA_YXC_PORT, Duration::from_millis(800)).await {
                        r.apply_hit(hit);
                    }
                }
                Brand::Nad if run_lan_probes => {
                    if let Some(hit) = protocols::probe_nad_bluos(r.host, protocols::NAD_BLUOS_PORT, Duration::from_millis(800)).await {
                        r.apply_hit(hit);
                    }
                }
                Brand::Arcam if run_lan_probes => {
                    if let Some(hit) = protocols::probe_arcam_ip(r.host, protocols::ARCAM_PORT, Duration::from_millis(800)).await {
                        r.apply_hit(hit);
                    }
                }
                Brand::Anthem if run_lan_probes => {
                    if let Some(hit) = protocols::probe_anthem_ip(r.host, protocols::ANTHEM_PORT, Duration::from_millis(800)).await {
                        r.apply_hit(hit);
                    }
                }
                _ => {}
            }
        }
    }

    Ok(by_host.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub const DIRAC_XML: &str = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0" xmlns:diracns="urn:schemas-dirac-com:diracio:2">
  <device><friendlyName>AVR-X3800H</friendlyName><modelName>AVR-X3800H</modelName>
    <diracns:X_port>36180</diracns:X_port><diracns:X_rest_api>8090</diracns:X_rest_api>
    <diracns:X_type>Stimuli;Filtering</diracns:X_type></device></root>"#;

    #[test]
    fn parses_dirac_description() {
        let d = parse_description(DIRAC_XML).unwrap();
        assert_eq!(d.dirac_port, Some(36180));
        assert_eq!(d.dirac_rest_port, Some(8090));
        assert_eq!(d.model_name.as_deref(), Some("AVR-X3800H"));
        assert_eq!(d.audyssey_port, None);
    }

    #[test]
    fn x_port_outside_dirac_namespace_is_ignored() {
        let xml = r#"<root xmlns="urn:schemas-upnp-org:device-1-0"><device><X_port>1</X_port></device></root>"#;
        assert_eq!(parse_description(xml).unwrap().dirac_port, None);
    }

    #[test]
    fn parses_audyssey_port_and_location() {
        let xml = r#"<root xmlns="urn:schemas-upnp-org:device-1-0" xmlns:dm="urn:schemas-denon-com:device"><device>
            <friendlyName>Home Theater</friendlyName><dm:X_AudysseyPort>1256</dm:X_AudysseyPort></device></root>"#;
        assert_eq!(parse_description(xml).unwrap().audyssey_port, Some(1256));
        let resp = b"HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=180\r\nLocation: http://192.168.1.87:35719/Device.xml\r\n\r\n";
        assert_eq!(parse_location(resp).as_deref(), Some("http://192.168.1.87:35719/Device.xml"));
    }

    #[tokio::test]
    async fn discovers_against_fake_responder() {
        // HTTP server for the description.
        let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_port = http.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = http.accept().await.unwrap();
                let mut req = [0u8; 1024];
                let _ = s.read(&mut req).await;
                let body = DIRAC_XML;
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
            }
        });
        // SSDP responder.
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ssdp = udp.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            loop {
                let (_, from) = udp.recv_from(&mut buf).await.unwrap();
                let resp = format!("HTTP/1.1 200 OK\r\nLOCATION: http://127.0.0.1:{http_port}/Device.xml\r\n\r\n");
                udp.send_to(resp.as_bytes(), from).await.unwrap();
            }
        });
        let opts = Options {
            targets: vec![ssdp],
            bind: "127.0.0.1:0".parse().unwrap(),
            listen: Duration::from_millis(300),
            only_host: None,
        };
        let found = discover(&opts).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].dirac_address().as_deref(), Some("127.0.0.1:36180"));
        assert_eq!(found[0].dirac_rest_port, Some(8090));
    }
}
