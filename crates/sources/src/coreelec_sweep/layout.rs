//! Read-only speaker layout query for Denon/Marantz AVRs.
//!
//! Priority order (all 100% read-only; never enters measurement mode):
//! 1. Denon/Marantz Web Setup server (`:11080` `speakers?type=4`) — fastest
//!    (<20 ms), works on all modern Denon/Marantz AVRs.
//! 2. Audyssey (`:1256` `GET_AVRSTS`) — works across Audyssey-capable receivers
//!    without entering Audyssey mode.
//! 3. DiracIO `GetSpeakers` — for Dirac-enabled receivers.
//! 4. Denon telnet `SSSPC ?` — fallback for older Denon/Marantz AVRs.

use avrcal_audyssey::AudysseyClient;
use avrcal_denon::Denon;
use avrcal_denon_web::DenonWeb;
use avrcal_denon_web::xml::DisplayState;
use avrcal_dirac::DiracClient;
use avrcal_dirac::proto::{Index, Void};
use crate::receiver_sweep::set::channel_code;
use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

const CANONICAL_ORDER: &[&str] = &[
    "FL", "C", "FR", "FWL", "FWR", "SLA", "SRA", "SBL", "SB", "SBR",
    "FHL", "FHR", "FDL", "FDR", "TFL", "TFR", "TML", "TMR", "SDL", "SDR",
    "TRL", "TRR", "SHL", "SHR", "RHL", "RHR", "BDL", "BDR", "CH", "TS",
    "SW1", "SW2", "SW3", "SW4",
];

fn sort_canonical(codes: &mut Vec<String>) {
    codes.sort_by_key(|c| CANONICAL_ORDER.iter().position(|o| o == c).unwrap_or(CANONICAL_ORDER.len()));
    codes.dedup();
}

/// Query the AVR's configured speaker codes (e.g. `["FL", "C", "FR", "SRA", "SLA", "TFL", "TFR", "SW1", "SW2"]`).
/// Purely read-only; never alters AVR state.
pub async fn query_speaker_layout(
    host: IpAddr,
    audyssey_port: Option<u16>,
    dirac_port: Option<u16>,
) -> Result<Vec<String>, String> {
    if let Ok(list) = query_via_denon_web(host).await
        && !list.is_empty()
    {
        return Ok(list);
    }
    if let Some(port) = audyssey_port
        && let Ok(list) = query_via_audyssey(host, port).await
        && !list.is_empty()
    {
        return Ok(list);
    }
    if let Some(port) = dirac_port
        && let Ok(list) = query_via_dirac(host, port).await
        && !list.is_empty()
    {
        return Ok(list);
    }
    query_via_denon_telnet(host).await
}

async fn query_via_denon_web(host: IpAddr) -> Result<Vec<String>, String> {
    let mut web = DenonWeb::new(host);
    web.timeout = Duration::from_secs(2);
    let distances = web.distances().await.map_err(|e| e.to_string())?;
    let mut codes: Vec<String> = distances
        .speakers
        .iter()
        .filter(|s| s.display != DisplayState::Hidden)
        .filter_map(|s| s.code.clone())
        .collect();
    sort_canonical(&mut codes);
    Ok(codes)
}

async fn query_via_audyssey(host: IpAddr, port: u16) -> Result<Vec<String>, String> {
    let host_str = host.to_string();
    let mut client = tokio::time::timeout(Duration::from_secs(2), AudysseyClient::connect(&host_str, port))
        .await
        .map_err(|_| "audyssey layout query timed out".to_string())?
        .map_err(|e| e.to_string())?;
    client.read_timeout = Duration::from_secs(2);
    let status = client.get_avr_status().await.map_err(|e| e.to_string())?;
    let (mut codes, sub_count, _) =
        crate::audyssey_mic::channels_from_status(&status).map_err(|e| e.to_string())?;
    // Ensure all configured physical sub outputs (SW1..=sub_count) appear in the layout.
    for i in 1..=sub_count.min(4) {
        let sw = format!("SW{i}");
        if !codes.contains(&sw) {
            codes.push(sw);
        }
    }
    sort_canonical(&mut codes);
    Ok(codes)
}

async fn query_via_dirac(host: IpAddr, port: u16) -> Result<Vec<String>, String> {
    let addr = format!("http://{host}:{port}");
    tokio::time::timeout(Duration::from_secs(2), async move {
        let mut client = DiracClient::connect(&addr).await.map_err(|e| e.to_string())?;
        let info = client.get_device_info(Void {}).await.map_err(|e| e.to_string())?;
        let mut codes = Vec::new();
        for i in 0..info.num_speakers {
            let name = client.get_speaker_info(Index { i }).await.map_err(|e| e.to_string())?.name;
            if let Some(code) = channel_code(&name)
                && !codes.contains(&code)
            {
                codes.push(code);
            }
        }
        Ok(codes)
    })
    .await
    .map_err(|_| "dirac layout query timed out".to_string())?
}

async fn query_via_denon_telnet(host: IpAddr) -> Result<Vec<String>, String> {
    let mut d = Denon::new(host.to_string());
    d.quiet = Duration::from_millis(350);
    d.max_wait = Duration::from_secs(2);
    let lines = d.command("SSSPC ?").await.map_err(|e| e.to_string())?;
    let parsed = parse_ssspc_lines(&lines);
    if parsed.is_empty() {
        return Err("receiver did not report speaker configuration".into());
    }
    Ok(parsed)
}

/// Parse Denon/Marantz `SSSPC ?` telnet lines into canonical channel codes.
pub fn parse_ssspc_lines(lines: &[String]) -> Vec<String> {
    let mut flags: HashMap<String, String> = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.trim().split_once(' ')
            && k.starts_with("SSSPC")
        {
            // Keep first value or overwrite; ignore `1SP`/`2SP` count lines for SBK when YES/NO is present.
            if k == "SSSPCSBK" && matches!(v, "1SP" | "2SP") && flags.contains_key(k) {
                continue;
            }
            flags.insert(k.to_string(), v.trim().to_string());
        }
    }
    if flags.is_empty() {
        return Vec::new();
    }
    let is_on = |key: &str| {
        flags
            .get(key)
            .is_some_and(|v| !matches!(v.as_str(), "NO" | "NON" | "OFF" | "NONE"))
    };

    let mut out = Vec::new();
    if is_on("SSSPCFRO") {
        out.push("FL".into());
        if is_on("SSSPCCEN") {
            out.push("C".into());
        }
        out.push("FR".into());
    }
    if is_on("SSSPCFWL") || is_on("SSSPCFWD") {
        out.push("FWL".into());
        out.push("FWR".into());
    }
    if is_on("SSSPCSUA") {
        out.push("SRA".into());
        out.push("SLA".into());
    }
    if is_on("SSSPCSBK") {
        out.push("SBR".into());
        out.push("SBL".into());
    }
    if is_on("SSSPCFRH") || is_on("SSSPCFHL") {
        out.push("FHL".into());
        out.push("FHR".into());
    }
    if is_on("SSSPCTFR") || is_on("SSSPCTFL") {
        out.push("TFL".into());
        out.push("TFR".into());
    }
    if is_on("SSSPCTPM") || is_on("SSSPCTML") {
        out.push("TML".into());
        out.push("TMR".into());
    }
    if is_on("SSSPCTPR") || is_on("SSSPCTRL") {
        out.push("TRL".into());
        out.push("TRR".into());
    }
    if is_on("SSSPCRHE") || is_on("SSSPCRHL") {
        out.push("RHL".into());
        out.push("RHR".into());
    }
    // Subwoofers: `SSSPCSWF 1SP` .. `4SP`, or `SSSPCSWF YES`
    let sub_count = match flags.get("SSSPCSWF").map(String::as_str) {
        Some("4SP") => 4,
        Some("3SP") => 3,
        Some("2SP") => 2,
        Some("1SP") | Some("YES") => 1,
        Some("NO") | Some("NON") | Some("NONE") => 0,
        _ => 1,
    };
    for i in 1..=sub_count {
        out.push(format!("SW{i}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_x3800h_5_1_and_7_4_4_ssspc() {
        let lines_51: Vec<String> = [
            "SSSPCFRO YES",
            "SSSPCCEN YES",
            "SSSPCSUA YES",
            "SSSPCSBK NO",
            "SSSPCSBK 1SP",
            "SSSPCSWM STD",
            "SSSPCSWF 1SP",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(parse_ssspc_lines(&lines_51), vec!["FL", "C", "FR", "SRA", "SLA", "SW1"]);

        let lines_744: Vec<String> = [
            "SSSPCFRO YES",
            "SSSPCCEN YES",
            "SSSPCSUA YES",
            "SSSPCSBK YES",
            "SSSPCTFR YES",
            "SSSPCTPR YES",
            "SSSPCSWF 4SP",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            parse_ssspc_lines(&lines_744),
            vec!["FL", "C", "FR", "SRA", "SLA", "SBR", "SBL", "TFL", "TFR", "TRL", "TRR", "SW1", "SW2", "SW3", "SW4"]
        );
        assert!(parse_ssspc_lines(&[]).is_empty(), "empty telnet reply must not fabricate 2.1");
    }
}
