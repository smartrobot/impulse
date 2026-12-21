//! Exact parameter bytes for every command, and the response
//! status vocabulary. Section numbers refer to `docs/audyssey-wire-spec.md`.

use serde_json::Value;

/// Command names, as sent on the wire.
pub mod name {
    pub const GET_AVRINF: &str = "GET_AVRINF";
    pub const GET_AVRSTS: &str = "GET_AVRSTS";
    pub const ENTER_AUDY: &str = "ENTER_AUDY";
    pub const EXIT_AUDMD: &str = "EXIT_AUDMD";
    pub const ABORT_OPRT: &str = "ABORT_OPRT";
    pub const SET_POSNUM: &str = "SET_POSNUM";
    pub const START_CHNL: &str = "START_CHNL";
    pub const GET_RESPON: &str = "GET_RESPON";
    pub const START_LVLM: &str = "START_LVLM";
    pub const SET_SETDAT: &str = "SET_SETDAT";
    pub const SET_DISFIL: &str = "SET_DISFIL";
    pub const INIT_COEFS: &str = "INIT_COEFS";
    pub const SET_COEFDT: &str = "SET_COEFDT";
    pub const FINZ_COEFS: &str = "FINZ_COEFS";
    // Never observed on the wire: format unknown (§2).
    pub const CALIBRATE: &str = "CALIBRATE";
    pub const SET_EQCURV: &str = "SET_EQCURV";
    pub const GET_SPLSTS: &str = "GET_SPLSTS";
    pub const STRT_SPLST: &str = "STRT_SPLST";
    pub const SET_SWARBT: &str = "SET_SWARBT";
    pub const GET_REPORT: &str = "GET_REPORT";
}

/// §4.1: fields are requested by sending them with value "?".
pub const GET_AVRINF_QUERY: &str = r#"{"Ifver":"?","DType":"?","CoefWaitTime":"?","ADC":"?","SysDelay":"?","EQType":"?","SWLvMatch":"?","LFC":"?","Auro":"?","Upgrade":"?","DolbyVersion":"?"}"#;

/// §4.2
pub const GET_AVRSTS_QUERY: &str =
    r#"{"HPPlug":"?","Mic":"?","AmpAssign":"?","AssignBin":"?","ChSetup":"?","BTTXStatus":"?","SpPreset":"?","SWSetup":"?"}"#;

/// The `Comm` field of a response (§1.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Comm {
    Ack,
    InProgress,
    /// NACK with its `NackStatus` (`Mic_Off`, `HP_On`, `CanNotCom`, `Noise`, ...).
    Nack(Option<String>),
    /// Missing or unrecognised `Comm`.
    Other(Option<String>),
}

impl Comm {
    pub fn of(json: &Value) -> Self {
        match json.get("Comm").and_then(Value::as_str) {
            Some("ACK") => Comm::Ack,
            Some("INPROGRESS") => Comm::InProgress,
            Some("NACK") => Comm::Nack(json.get("NackStatus").and_then(Value::as_str).map(str::to_string)),
            other => Comm::Other(other.map(str::to_string)),
        }
    }

    /// True once the AVR has stopped sending INPROGRESS.
    pub fn is_final(&self) -> bool {
        !matches!(self, Comm::InProgress)
    }
}

fn quoted(s: &str) -> String {
    serde_json::to_string(s).expect("string")
}

/// §4.6: `{"Position":N,"ChSetup":["FL","C",...]}`. Codes are sent as given
/// (apply [`set_pos_channel_code`] first).
pub fn set_posnum(position: u8, channel_codes: &[&str]) -> String {
    let list: Vec<String> = channel_codes.iter().map(|c| quoted(c)).collect();
    format!(r#"{{"Position":{position},"ChSetup":[{}]}}"#, list.join(","))
}

/// Subwoofer mode from GET_AVRSTS `SWSetup.SWMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubMode {
    Directional,
    Other,
}

/// §4.6 channel code for SET_POSNUM and START_CHNL: only `SW1`..`SW4` change.
/// `sub_count` is the number of `SW*` entries with `"E"` in GET_AVRSTS ChSetup.
pub fn set_pos_channel_code(id: &str, sub_count: usize, mode: SubMode) -> String {
    if !matches!(id, "SW1" | "SW2" | "SW3" | "SW4") {
        return id.to_string();
    }
    match (sub_count, mode) {
        (1, _) => "SW1".into(),
        (_, SubMode::Directional) => id.into(),
        (2, _) => "SWMIX".into(),
        (3, _) => "SWMIX3".into(),
        (4, _) => "SWMIX4".into(),
        _ => id.into(),
    }
}

/// §4.6: each channel id is transformed with
/// [`set_pos_channel_code`], then skipped if the list built so far already
/// *contains it as a substring*, so e.g. two subwoofers in
/// non-Directional mode give one `"SWMIX"`.
pub fn set_posnum_app(position: u8, channel_ids: &[&str], sub_count: usize, mode: SubMode) -> String {
    let mut list = String::new();
    for (i, id) in channel_ids.iter().enumerate() {
        let code = set_pos_channel_code(id, sub_count, mode);
        if !list.contains(&code) {
            if i != 0 {
                list.push(',');
            }
            list.push('"');
            list.push_str(&code);
            list.push('"');
        }
    }
    format!(r#"{{"Position":{position},"ChSetup":[{list}]}}"#)
}

/// §4.7 `{"Channel":"<code>"}` (code transformed like SET_POSNUM).
pub fn start_chnl(code: &str) -> String {
    format!(r#"{{"Channel":{}}}"#, quoted(code))
}

/// §4.8 `{"ChData":"<id>"}`, untransformed id (e.g. `SW1`).
pub fn get_respon(id: &str) -> String {
    format!(r#"{{"ChData":{}}}"#, quoted(id))
}

/// §4.9 `{"SWNum":"SW<k>"}`, k is 1-based.
pub fn start_lvlm(sub: u8) -> String {
    format!(r#"{{"SWNum":"SW{sub}"}}"#)
}

/// Display curve type for SET_DISFIL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqType {
    Audy,
    Flat,
}

impl EqType {
    pub fn as_str(self) -> &'static str {
        match self {
            EqType::Audy => "Audy",
            EqType::Flat => "Flat",
        }
    }
}

/// §4.11 `{"EqType":..,"ChData":..,"FilData":[61],"DispData":[9]}`.
/// Values are integers, truncated toward zero.
pub fn set_disfil(eq: EqType, id: &str, fil_data: &[i32], disp_data: &[i32]) -> String {
    let join = |v: &[i32]| v.iter().map(i32::to_string).collect::<Vec<_>>().join(",");
    format!(
        r#"{{"EqType":"{}","ChData":{},"FilData":[{}],"DispData":[{}]}}"#,
        eq.as_str(),
        quoted(id),
        join(fil_data),
        join(disp_data)
    )
}

/// §4.10: the largest SET_SETDAT parameter.
pub const SETDAT_CHUNK_LIMIT: usize = 510;

/// §4.10 chunking: fields are appended in order as
/// `"Key":value`; when a field would bring the running chunk to >= 510 bytes,
/// the chunk is closed and the field is retried in a fresh one.
///
/// `fields` are `(key, raw JSON value text)`. Returns the chunk strings.
/// Errors if a single field cannot fit in an empty chunk.
pub fn set_setdat_chunks(fields: &[(&str, String)]) -> Result<Vec<String>, String> {
    let mut chunks = Vec::new();
    let mut current = String::from("{");
    let mut i = 0;
    while i < fields.len() {
        let (key, value) = &fields[i];
        let candidate = format!("{current}{}:{value}", quoted(key));
        if candidate.len() >= SETDAT_CHUNK_LIMIT {
            if current == "{" {
                return Err(format!("field {key} alone is {} bytes", candidate.len()));
            }
            current.pop(); // trailing ','
            current.push('}');
            chunks.push(std::mem::replace(&mut current, String::from("{")));
            continue; // retry this field in the new chunk
        }
        current = candidate;
        if i + 1 == fields.len() {
            current.push('}');
            chunks.push(std::mem::take(&mut current));
        } else {
            current.push(',');
        }
        i += 1;
    }
    Ok(chunks)
}

/// §4.10: the request sent after FINZ_COEFS.
pub const SETDAT_FIN: &str = r#"{"AudyFinFlg":"Fin"}"#;

/// Coefficient transfer (SET_COEFDT, §4.13, §6).
pub mod coef {
    use crate::packet::MAX_PARAMS;

    /// Header byte 0 (§6.1).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Curve {
        /// HighFrequencyRollOff1/2, the "Audyssey" (Reference) curve.
        Audyssey = 0,
        Flat = 1,
    }

    /// Header byte 1 (§6.1, sample rate index).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Rate {
        Hz32000 = 0,
        Hz44100 = 1,
        Hz48000 = 2,
    }

    /// Coefficient wire format, chosen by GET_AVRINF `DType` (§6.3).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DataType {
        Float,
        /// FixedA/B/C: Q1.31 little-endian, ones'-complement negatives.
        Fixed,
    }

    impl DataType {
        pub fn from_dtype(s: &str) -> Self {
            if s.starts_with("Fixed") { DataType::Fixed } else { DataType::Float }
        }
    }

    pub fn header(curve: Curve, rate: Rate, channel_code: u8) -> [u8; 4] {
        [curve as u8, rate as u8, channel_code, 0]
    }

    /// Q1.31 fixed-point encoding (§6.3).
    pub fn q31(x: f32) -> u32 {
        let mag = x.abs();
        let m = if mag >= 1.0 { 0x7FFF_FFFF } else { (mag as f64 * 2147483648.0) as u32 & 0x7FFF_FFFF };
        if x < 0.0 { !m | 0x8000_0000 } else { m }
    }

    /// `header ‖ coefficients` in the device's format. Taps are sent as given:
    /// the ×10^-0.45 prescale and 6-decimal rounding are not applied here.
    pub fn payload(header: [u8; 4], taps: &[f32], dtype: DataType) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + 4 * taps.len());
        out.extend_from_slice(&header);
        for &t in taps {
            match dtype {
                DataType::Float => out.extend_from_slice(&t.to_le_bytes()),
                DataType::Fixed => out.extend_from_slice(&q31(t).to_le_bytes()),
            }
        }
        out
    }

    /// SET_COEFDT header byte 2 for a channel's command id (§6.2).
    /// `xt32` selects the MultEQXT32 column;
    /// `griffin_lite` applies the model override ([`is_griffin_lite`]).
    /// Subwoofers map by id: SW1 13, SW2 14, SW3 33, SW4 34 (SWMix2-style
    /// types share id SW1/SW2, see §6.2). `None`: no code (0xFF, unmapped).
    pub fn channel_code(command_id: &str, xt32: bool, griffin_lite: bool) -> Option<u8> {
        Some(match command_id {
            "FL" => 0,
            "C" => 1,
            "FR" => 2,
            "SRA" | "SR" => 3,
            "TFR" => 4,
            "TMR" => 5,
            "TRR" => 6,
            "SBR" => 7,
            "SBL" | "SBC" => 8,
            "TRL" => 9,
            "TML" => 10,
            "TFL" => 11,
            "SLA" | "SL" => 12,
            "SW1" => 13,
            "SW2" => 14,
            "FHL" => 16,
            "CH" => 18,
            "FHR" => 20,
            "FWR" => 21,
            "SHR" => 22,
            "FDR" => 23,
            "SDR" => 24,
            "SDL" => 25,
            "FDL" => 26,
            "SHL" => 27,
            "FWL" => 28,
            "TS" => 29,
            "SW3" => 33,
            "SW4" => 34,
            "SRB" if !xt32 => 5,
            "SLB" if !xt32 => 10,
            "RHR" => if xt32 { 19 } else { 23 },
            "RHL" => if xt32 { 17 } else { 26 },
            "BDR" => if griffin_lite { 31 } else { 24 },
            "BDL" => if griffin_lite { 32 } else { 25 },
            _ => return None,
        })
    }

    /// Models with the Griffin-Lite channel-code override.
    pub fn is_griffin_lite(model: &str) -> bool {
        const PREFIXES: &[&str] = &[
            "X8500H", "A110", "X6700H", "X4700H", "AV7706", "SR8015", "SR7015", "AV 10", "A1H", "X3800H",
            "X4800H", "CINEMA 50", "CINEMA 40", "CINEMA 30", "X6800H",
        ];
        let m = model.trim_start_matches("AVR-").trim_start_matches("AVC-");
        PREFIXES.iter().any(|p| m.starts_with(p) || model.starts_with(p))
    }

    /// One SET_COEFDT packet's parameters and sequence numbers.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Chunk {
        pub cur_seq: u8,
        pub last_seq: u8,
        pub params: Vec<u8>,
    }

    /// Split a payload for SET_COEFDT (§4.13).
    ///
    /// `app_copy_quirk = true` uses the captured chunking: the last
    /// byte of every chunk is zeroed, and for a payload that is an exact multiple of 512 bytes `lastSeq` is
    /// `L/512 - 1` with a 0-byte final chunk, so the last 512 bytes are never
    /// sent (unreachable with XT32 tap counts). Every captured transfer
    /// uses this path.
    ///
    /// `app_copy_quirk = false` sends every byte intact in full 512-byte
    /// chunks (never observed on a receiver).
    ///
    /// Errors for an empty payload or more than 256 chunks (the sequence
    /// fields are one byte).
    pub fn chunks(payload: &[u8], app_copy_quirk: bool) -> Result<Vec<Chunk>, String> {
        let len = payload.len();
        if len == 0 {
            return Err("empty coefficient payload".into());
        }
        let count = len.div_ceil(MAX_PARAMS);
        if count > 256 {
            return Err(format!("{count} chunks exceed the 1-byte sequence range"));
        }
        let last = count - 1;
        Ok((0..count)
            .map(|k| {
                let start = k * MAX_PARAMS;
                let end = if app_copy_quirk && len % MAX_PARAMS == 0 && k == last {
                    start // a 0-byte final chunk when L % 512 == 0
                } else {
                    (start + MAX_PARAMS).min(len)
                };
                let mut params = payload[start..end].to_vec();
                if app_copy_quirk {
                    if let Some(b) = params.last_mut() {
                        *b = 0;
                    }
                }
                Chunk { cur_seq: k as u8, last_seq: last as u8, params }
            })
            .collect())
    }

    /// Taps per channel by MultEQ type (§6.4): (satellite, subwoofer).
    pub fn taps(eq_type: &str) -> Option<(usize, usize)> {
        match eq_type {
            "MultEQXT32" => Some((1024, 704)),
            "MultEQXT" => Some((512, 512)),
            "MultEQ" => Some((128, 512)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_lengths_match_captures() {
        assert_eq!(GET_AVRINF_QUERY.len(), 152);
        assert_eq!(GET_AVRSTS_QUERY.len(), 116);
    }

    #[test]
    fn set_pos_codes() {
        assert_eq!(set_pos_channel_code("SW1", 1, SubMode::Other), "SW1");
        assert_eq!(set_pos_channel_code("SW1", 2, SubMode::Other), "SWMIX");
        assert_eq!(set_pos_channel_code("SW2", 3, SubMode::Other), "SWMIX3");
        assert_eq!(set_pos_channel_code("SW2", 2, SubMode::Directional), "SW2");
        assert_eq!(set_pos_channel_code("SWMIX1", 1, SubMode::Other), "SWMIX1");
        assert_eq!(set_posnum(1, &["FL", "C"]), r#"{"Position":1,"ChSetup":["FL","C"]}"#);
    }

    #[test]
    fn chunk_counts_match_captures() {
        let sat = coef::chunks(&vec![1; 4 + 4 * 1024], true).unwrap();
        assert_eq!(sat.len(), 9);
        assert!(sat.iter().all(|c| c.last_seq == 8 && *c.params.last().unwrap() == 0));
        assert_eq!(sat[8].params.len(), 4);
        let sub = coef::chunks(&vec![1; 4 + 4 * 704], true).unwrap();
        assert_eq!(sub.len(), 6);
        assert_eq!(sub[5].params.len(), 260);
    }

    #[test]
    fn chunk_edge_cases() {
        assert!(coef::chunks(&[], true).is_err());
        assert!(coef::chunks(&vec![1; 512 * 257], false).is_err());
        // Exact multiple: lastSeq = L/512 - 1 and a 0-byte final chunk.
        let app = coef::chunks(&vec![1; 1024], true).unwrap();
        assert_eq!(app.iter().map(|c| (c.cur_seq, c.last_seq, c.params.len())).collect::<Vec<_>>(), vec![(0, 1, 512), (1, 1, 0)]);
        let clean = coef::chunks(&vec![1; 1024], false).unwrap();
        assert_eq!(clean.iter().map(|c| c.params.len()).collect::<Vec<_>>(), vec![512, 512]);
        assert!(clean.iter().all(|c| c.params.iter().all(|&b| b == 1)));
    }

    #[test]
    fn set_posnum_app_dedupes_channel_ids() {
        let two_subs = set_posnum_app(1, &["FL", "C", "FR", "SW1", "SW2"], 2, SubMode::Other);
        assert_eq!(two_subs, r#"{"Position":1,"ChSetup":["FL","C","FR","SWMIX"]}"#);
        let one_sub = set_posnum_app(2, &["FL", "SW1"], 1, SubMode::Other);
        assert_eq!(one_sub, r#"{"Position":2,"ChSetup":["FL","SW1"]}"#);
    }

    #[test]
    fn channel_codes() {
        use coef::{channel_code, is_griffin_lite};
        assert!(is_griffin_lite("AVR-X3800H"));
        let g = is_griffin_lite("AVR-X3800H");
        // Captured transfer: FL C FR SLA SRA SW1 -> 00 01 02 0c 03 0d.
        let ids = ["FL", "C", "FR", "SLA", "SRA", "SW1"];
        assert_eq!(ids.map(|i| channel_code(i, true, g).unwrap()), [0, 1, 2, 12, 3, 13]);
        assert_eq!(channel_code("BDR", true, true), Some(31));
        assert_eq!(channel_code("RHL", true, false), Some(17));
        assert_eq!(channel_code("SRB", true, false), None);
        assert_eq!(channel_code("SRB", false, false), Some(5));
    }

    #[test]
    fn q31_ones_complement() {
        assert_eq!(coef::q31(0.0), 0);
        assert_eq!(coef::q31(1.5), 0x7FFF_FFFF);
        assert_eq!(coef::q31(0.5), 0x4000_0000);
        assert_eq!(coef::q31(-0.5), !0x4000_0000u32 | 0x8000_0000);
    }
}
