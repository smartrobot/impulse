//! `SET_SETDAT` fields: speaker settings and Audyssey options from either
//! explicit [`ChannelSettings`] or an `.ady` file, plus the receiver's
//! `GET_AVRSTS` reply.

use crate::ady::{AdyChannel, AdyFile};
use crate::Error;

/// Per-channel speaker settings for direct `SET_SETDAT` construction without an `.ady`.
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelSettings {
    /// Channel command id, e.g. `FL`, `C`, `SW1`.
    pub command_id: String,
    /// Speaker type code: `"S"` (small), `"L"` (large), or `"E"` (subwoofer).
    pub speaker_type: String,
    /// Speaker distance in metres.
    pub distance_m: f32,
    /// Channel trim in dB.
    pub level_db: f32,
    /// Crossover frequency in Hz; `None` sends `"U"` (for subwoofers).
    pub crossover_hz: Option<u32>,
}

/// What the receiver reports in `GET_AVRSTS` and expects back.
#[derive(Clone, Debug, PartialEq)]
pub struct ReceiverSetup {
    pub amp_assign: String,
    pub assign_bin: String,
    /// The raw `SWSetup` JSON object; four-sub models only.
    pub sw_setup: Option<String>,
}

/// Audyssey options sent with the settings.
#[derive(Clone, Debug, PartialEq)]
pub struct SetdatOptions {
    pub dynamic_eq: bool,
    /// Dynamic EQ reference level offset (`0`, `5`, `10`, or `15` dB).
    pub dynamic_eq_ref_level: i32,
    pub dynamic_volume: bool,
    pub lfc: bool,
    pub lfc_level: i32,
    /// Dynamic Volume setting: `L`, `M` or `H`.
    pub dyn_set: char,
}

impl Default for SetdatOptions {
    fn default() -> Self {
        SetdatOptions {
            dynamic_eq: false,
            dynamic_eq_ref_level: 0,
            dynamic_volume: false,
            lfc: false,
            lfc_level: 4,
            dyn_set: 'M',
        }
    }
}

impl SetdatOptions {
    /// The `.ady` flags (off when absent), LFC level 4, Dynamic Volume `M`.
    pub fn from_ady(ady: &AdyFile) -> Self {
        SetdatOptions {
            dynamic_eq: ady.dynamic_eq.unwrap_or(false),
            dynamic_volume: ady.dynamic_volume.unwrap_or(false),
            lfc: ady.lfc.unwrap_or(false),
            ..Default::default()
        }
    }
}

fn missing(ch: &AdyChannel, field: &str) -> Error {
    Error::Input(format!("{}: {field} is required for the settings", ch.command_id))
}

fn list(items: &[(String, String)]) -> String {
    let inner: Vec<String> = items.iter().map(|(id, v)| format!("{{\"{id}\":{v}}}")).collect();
    format!("[{}]", inner.join(","))
}

/// The `SET_SETDAT` fields in wire order, values as JSON text, from explicit
/// [`ChannelSettings`].
pub fn setdat_fields_from_channels(
    channels: &[ChannelSettings],
    rx: &ReceiverSetup,
    opts: &SetdatOptions,
) -> Result<Vec<(String, String)>, Error> {
    let mut sp = Vec::with_capacity(channels.len());
    let mut distance = Vec::with_capacity(channels.len());
    let mut level = Vec::with_capacity(channels.len());
    let mut crossover = Vec::with_capacity(channels.len());
    for ch in channels {
        if !ch.distance_m.is_finite() || !ch.level_db.is_finite() {
            return Err(Error::Input(format!("{}: distance and level must be finite", ch.command_id)));
        }
        let id = ch.command_id.clone();
        sp.push((id.clone(), format!("\"{}\"", ch.speaker_type)));
        distance.push((id.clone(), format!("{}", (ch.distance_m as f64 * 100.0).round() as i64)));
        level.push((id.clone(), format!("{}", (ch.level_db as f64 * 10.0).round() as i64)));
        let x = match ch.crossover_hz {
            Some(hz) => hz.to_string(),
            None => "\"U\"".into(),
        };
        crossover.push((id, x));
    }
    let b = |v: bool| v.to_string();
    let mut out = vec![
        ("AmpAssign", format!("\"{}\"", rx.amp_assign)),
        ("AssignBin", format!("\"{}\"", rx.assign_bin)),
        ("SpConfig", list(&sp)),
        ("Distance", list(&distance)),
        ("ChLevel", list(&level)),
        ("Crossover", list(&crossover)),
        ("AudyFinFlg", "\"NotFin\"".into()),
        ("AudyDynEq", b(opts.dynamic_eq)),
        ("AudyEqRef", opts.dynamic_eq_ref_level.to_string()),
        ("AudyDynVol", b(opts.dynamic_volume)),
        ("AudyDynSet", format!("\"{}\"", opts.dyn_set)),
        ("AudyMultEq", "true".into()),
        ("AudyEqSet", "\"Audy\"".into()),
        ("AudyLfc", b(opts.lfc)),
        ("AudyLfcLev", opts.lfc_level.to_string()),
    ];
    if let Some(sw) = &rx.sw_setup {
        out.push(("SWSetup", sw.clone()));
    }
    Ok(out.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// The `SET_SETDAT` fields in wire order, values as JSON text. Measured
/// (not skipped) channels, in `.ady` order.
pub fn setdat_fields(ady: &AdyFile, rx: &ReceiverSetup, opts: &SetdatOptions) -> Result<Vec<(String, String)>, Error> {
    let mut channels = Vec::new();
    for ch in ady.channels.iter().filter(|c| c.skip_measurement != Some(true)) {
        let sub = ch.is_subwoofer();
        let speaker_type = match (&ch.custom_speaker_type, ch.speaker_connect) {
            (Some(t), _) => t.clone(),
            (None, Some(3)) if sub => "E".into(),
            _ => return Err(missing(ch, "customSpeakerType")),
        };
        let distance_m = ch.custom_distance_m.ok_or_else(|| missing(ch, "customDistance"))?;
        let level_db = ch.custom_level_db.ok_or_else(|| missing(ch, "customLevel"))?;
        let crossover_hz = match (ch.custom_crossover_hz, sub) {
            (Some(hz), _) => Some(hz),
            (None, true) => None,
            (None, false) => return Err(missing(ch, "customCrossover")),
        };
        channels.push(ChannelSettings {
            command_id: ch.command_id.clone(),
            speaker_type,
            distance_m,
            level_db,
            crossover_hz,
        });
    }
    setdat_fields_from_channels(&channels, rx, opts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ady::AdyBuilder;

    fn file() -> AdyFile {
        AdyBuilder::new()
            .dynamic_eq(false)
            .channel("FL", vec![vec![1.0]])
            .custom_level_db(-6.5)
            .custom_distance_m(4.11)
            .custom_crossover_hz(60)
            .custom_speaker_type("S")
            .done()
            .channel("SW1", vec![vec![1.0]])
            .speaker_connect(3)
            .custom_level_db(3.0)
            .custom_distance_m(6.32)
            .done()
            .build()
    }

    fn rx() -> ReceiverSetup {
        ReceiverSetup { amp_assign: "Zone2".into(), assign_bin: "0102".into(), sw_setup: None }
    }

    #[test]
    fn values_and_order() {
        let f = setdat_fields(&file(), &rx(), &SetdatOptions::from_ady(&file())).unwrap();
        let keys: Vec<&str> = f.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["AmpAssign", "AssignBin", "SpConfig", "Distance", "ChLevel", "Crossover", "AudyFinFlg", "AudyDynEq", "AudyEqRef", "AudyDynVol", "AudyDynSet", "AudyMultEq", "AudyEqSet", "AudyLfc", "AudyLfcLev"]);
        let get = |k: &str| f.iter().find(|(key, _)| key == k).unwrap().1.as_str();
        assert_eq!(get("AmpAssign"), r#""Zone2""#);
        assert_eq!(get("SpConfig"), r#"[{"FL":"S"},{"SW1":"E"}]"#);
        assert_eq!(get("Distance"), r#"[{"FL":411},{"SW1":632}]"#);
        assert_eq!(get("ChLevel"), r#"[{"FL":-65},{"SW1":30}]"#);
        assert_eq!(get("Crossover"), r#"[{"FL":60},{"SW1":"U"}]"#);
        assert_eq!(get("AudyDynEq"), "false");
        assert_eq!(get("AudyLfcLev"), "4");
    }

    #[test]
    fn missing_custom_level_is_an_error() {
        let mut f = file();
        f.channels[0].custom_level_db = None;
        let e = setdat_fields(&f, &rx(), &SetdatOptions::from_ady(&f)).unwrap_err().to_string();
        assert!(e.contains("FL") && e.contains("customLevel"), "{e}");
    }

    #[test]
    fn sw_setup_is_last_when_present() {
        let mut r = rx();
        r.sw_setup = Some(r#"{"SWNum":1}"#.into());
        let f = setdat_fields(&file(), &r, &SetdatOptions::from_ady(&file())).unwrap();
        assert_eq!(f.last().unwrap(), &("SWSetup".to_string(), r#"{"SWNum":1}"#.to_string()));
    }

    #[test]
    fn skipped_channels_are_left_out() {
        let mut f = file();
        f.channels[1].skip_measurement = Some(true);
        let fields = setdat_fields(&f, &rx(), &SetdatOptions::from_ady(&f)).unwrap();
        assert!(fields.iter().all(|(_, v)| !v.contains("SW1")));
    }

    #[test]
    fn from_channels_works_without_ady() {
        let channels = [
            ChannelSettings {
                command_id: "FL".into(),
                speaker_type: "S".into(),
                distance_m: 4.11,
                level_db: -6.5,
                crossover_hz: Some(60),
            },
            ChannelSettings {
                command_id: "SW1".into(),
                speaker_type: "E".into(),
                distance_m: 6.32,
                level_db: 3.0,
                crossover_hz: None,
            },
        ];
        let direct = setdat_fields_from_channels(&channels, &rx(), &SetdatOptions::default()).unwrap();
        let from_ady = setdat_fields(&file(), &rx(), &SetdatOptions::from_ady(&file())).unwrap();
        assert_eq!(direct, from_ady);
    }
}
