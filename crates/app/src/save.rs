//! Writing the finished session: the measurement set (positions
//! renumbered without gaps), its `.npz`, and the raw captures.

use avrcal_measurement::MeasurementSet;
use avrcal_measurement::ady::{AdyExportOptions, export_ady};
use avrcal_measurement::export::{write_drc_pcm, write_frequency_responses, write_npz, write_wavs};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Extra formats to write next to the measurement set (manifest + IR WAVs,
/// which is always written).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Exports {
    /// `set.npz` (numpy).
    #[serde(default)]
    pub npz: bool,
    /// `ir-wav/{channel}{position}.wav`: impulse responses as 32-bit float WAV.
    #[serde(default)]
    pub ir_wav: bool,
    /// `ir-pcm/P{position}_{channel}.pcm`: impulse responses as raw 32-bit
    /// float (little-endian, no header; the rate is in the manifest).
    #[serde(default)]
    pub ir_pcm: bool,
    /// `fr/{channel}{position}.txt`: frequency responses as text (Hz, dB, degrees).
    #[serde(default)]
    pub fr_text: bool,
    /// `measurement.ady`: the responses written into this MultEQ-app `.ady`.
    #[serde(default)]
    pub ady_template: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SaveResult {
    pub dir: String,
    pub positions: usize,
    pub responses: usize,
    /// The extra formats written (file or folder paths).
    pub exports: Vec<String>,
    /// Formats that could not be written, as "<format>: <error>"; the set and
    /// the other formats were saved.
    pub export_errors: Vec<String>,
}

/// Rewrite each response's position through `map` (`(old, new)`); responses
/// of unmapped positions are dropped.
pub fn renumber(set: &mut MeasurementSet, map: &[(u32, u32)]) {
    set.responses.retain_mut(|r| match map.iter().find(|(old, _)| *old == r.position) {
        Some((_, new)) => {
            r.position = *new;
            true
        }
        None => false,
    });
    set.manifest.positions.clear();
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Write `dir/manifest.json` + `dir/ir/` and the chosen [`Exports`], copy each kept
/// capture folder `(old position, folder)` to `dir/captures/pos{new}` and each
/// failed capture folder to `dir/failed/<name>`. Refuses a folder that
/// exists and is not empty unless `overwrite`.
pub fn save(
    mut set: MeasurementSet,
    map: &[(u32, u32)],
    dir: &Path,
    overwrite: bool,
    captures: &[(u32, PathBuf)],
    failed: &[PathBuf],
    exports: &Exports,
) -> Result<SaveResult, String> {
    let e = |what: &str, err: &dyn std::fmt::Display| format!("{what}: {err}");
    if !overwrite && dir.read_dir().map(|mut d| d.next().is_some()).unwrap_or(false) {
        return Err(format!("{} is not empty", dir.display()));
    }
    renumber(&mut set, map);
    set.write(dir).map_err(|err| e(&dir.display().to_string(), &err))?;
    let mut written = Vec::new();
    let mut errors = Vec::new();
    let mut export = |name: &str, path: PathBuf, result: Result<(), String>| match result {
        Ok(()) => written.push(path.display().to_string()),
        Err(err) => errors.push(format!("{name}: {err}")),
    };
    if exports.npz {
        let path = dir.join("set.npz");
        export(".npz", path.clone(), write_npz(&set, &path).map_err(|err| err.to_string()));
    }
    if exports.ir_wav {
        let path = dir.join("ir-wav");
        export("impulse response WAV", path.clone(), write_wavs(&set, &path).map(|_| ()).map_err(|err| err.to_string()));
    }
    if exports.ir_pcm {
        let path = dir.join("ir-pcm");
        export("impulse response PCM", path.clone(), write_drc_pcm(&set, &path).map(|_| ()).map_err(|err| err.to_string()));
    }
    if exports.fr_text {
        let path = dir.join("fr");
        export("frequency response text", path.clone(), write_frequency_responses(&set, &path).map(|_| ()).map_err(|err| err.to_string()));
    }
    if let Some(template) = &exports.ady_template {
        let path = dir.join("measurement.ady");
        let result = std::fs::read_to_string(template)
            .map_err(|err| format!("{template}: {err}"))
            .and_then(|text| export_ady(&set, &text, &AdyExportOptions::default()).map_err(|err| err.to_string()))
            .and_then(|(ady, _)| std::fs::write(&path, ady).map_err(|err| err.to_string()));
        export(".ady", path, result);
    }
    for (old, folder) in captures {
        if let Some((_, new)) = map.iter().find(|(o, _)| o == old) {
            let to = dir.join("captures").join(format!("pos{new}"));
            copy_dir(folder, &to).map_err(|err| e(&folder.display().to_string(), &err))?;
        }
    }
    for folder in failed {
        let name = folder.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        copy_dir(folder, &dir.join("failed").join(name)).map_err(|err| e(&folder.display().to_string(), &err))?;
    }
    Ok(SaveResult {
        dir: dir.display().to_string(),
        positions: set.positions().len(),
        responses: set.responses.len(),
        exports: written,
        export_errors: errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use avrcal_measurement::manifest::Receiver;
    use avrcal_measurement::{Manifest, MeasurementSet, Mic, Response, Scale};

    fn set() -> MeasurementSet {
        let m = Manifest::new(Receiver { model: None, host: None, firmware: None }, Mic::Audyssey { correction_applied: false }, 48000, Scale { factor: 1.0, basis: "t".into() });
        let mut s = MeasurementSet::new(m);
        for (p, ch) in [(0, "FL"), (0, "C"), (2, "FL")] {
            s.responses.push(Response { position: p, channel: ch.into(), reference_index: 1, samples: vec![0.0, 1.0, 0.5] });
        }
        s
    }

    #[test]
    fn save_writes_set_npz_and_renumbered_captures() {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("work");
        for p in ["pos0", "pos2", "failed-pos1"] {
            std::fs::create_dir_all(work.join(p)).unwrap();
            std::fs::write(work.join(p).join("summary.json"), p).unwrap();
        }
        let out = tmp.path().join("out");
        let r = save(
            set(),
            &[(0, 0), (2, 1)],
            &out,
            false,
            &[(0, work.join("pos0")), (2, work.join("pos2"))],
            &[work.join("failed-pos1")],
            &Exports { npz: true, ..Exports::default() },
        )
        .unwrap();
        assert_eq!((r.positions, r.responses), (2, 3));
        let back = MeasurementSet::read(&out).unwrap();
        assert_eq!(back.positions(), [0, 1]);
        assert!(out.join("set.npz").exists());
        assert_eq!(std::fs::read_to_string(out.join("captures/pos1/summary.json")).unwrap(), "pos2");
        assert_eq!(std::fs::read_to_string(out.join("failed/failed-pos1/summary.json")).unwrap(), "failed-pos1");
    }

    #[test]
    fn save_refuses_a_non_empty_folder() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("x"), "").unwrap();
        let err = save(set(), &[(0, 0), (2, 1)], tmp.path(), false, &[], &[], &Exports::default()).unwrap_err();
        assert!(err.contains("not empty"), "{err}");
        save(set(), &[(0, 0), (2, 1)], tmp.path(), true, &[], &[], &Exports::default()).unwrap();
    }

    #[test]
    fn save_writes_only_the_chosen_export_formats() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out");
        let r = save(set(), &[(0, 0), (2, 1)], &out, false, &[], &[], &Exports { ir_wav: true, ir_pcm: true, fr_text: true, ..Exports::default() }).unwrap();
        assert!(out.join("manifest.json").exists() && out.join("ir").is_dir(), "the measurement set (IR WAVs) is always written");
        assert!(out.join("ir-wav/FL1.wav").exists());
        assert!(out.join("ir-pcm/P1_FL.pcm").exists());
        assert!(out.join("fr/C0.txt").exists());
        assert!(!out.join("set.npz").exists(), "npz not chosen");
        assert!(!out.join("measurement.ady").exists());
        assert_eq!(r.exports.len(), 3);
        assert!(r.export_errors.is_empty());
    }

    #[test]
    fn a_failed_export_keeps_the_rest_and_reports_why() {
        let tmp = tempfile::tempdir().unwrap();
        let template = tmp.path().join("app.ady");
        std::fs::write(&template, "{ not json").unwrap();
        let out = tmp.path().join("out");
        let r = save(
            set(),
            &[(0, 0), (2, 1)],
            &out,
            false,
            &[],
            &[],
            &Exports { npz: true, ady_template: Some(template.display().to_string()), ..Exports::default() },
        )
        .unwrap();
        assert!(out.join("manifest.json").exists() && out.join("set.npz").exists());
        assert!(!out.join("measurement.ady").exists());
        assert_eq!(r.export_errors.len(), 1);
        assert!(r.export_errors[0].starts_with(".ady:"), "{:?}", r.export_errors);
    }
}
