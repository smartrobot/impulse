//! A measurement set in memory, and its folder form.

use crate::manifest::{Manifest, Position, ResponseMeta, SCHEMA_VERSION};
use crate::{Error, Result};
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub position: u32,
    pub channel: String,
    /// Shared time reference of the position (see [`ResponseMeta`]).
    pub reference_index: usize,
    pub samples: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeasurementSet {
    /// Manifest without `positions`/`responses`, which are derived from
    /// [`Self::responses`] when writing.
    pub manifest: Manifest,
    pub responses: Vec<Response>,
}

/// File name of a response inside the set folder.
pub fn response_file(position: u32, channel: &str) -> String {
    format!("ir/P{position}_{channel}.wav")
}

impl MeasurementSet {
    pub fn new(manifest: Manifest) -> Self {
        Self { manifest, responses: Vec::new() }
    }

    pub fn get(&self, position: u32, channel: &str) -> Option<&Response> {
        self.responses.iter().find(|r| r.position == position && r.channel == channel)
    }

    /// Positions in index order.
    pub fn positions(&self) -> Vec<u32> {
        let mut p: Vec<u32> = self.responses.iter().map(|r| r.position).collect();
        p.sort_unstable();
        p.dedup();
        p
    }

    /// Channels in first-seen order.
    pub fn channels(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for r in &self.responses {
            if !out.contains(&r.channel) {
                out.push(r.channel.clone());
            }
        }
        out
    }

    /// Structural checks: unique (position, channel), finite samples,
    /// reference inside the response, and one shared reference per position.
    pub fn validate(&self) -> Result<()> {
        let mut seen = std::collections::BTreeSet::new();
        let mut reference = std::collections::BTreeMap::new();
        for r in &self.responses {
            if !seen.insert((r.position, r.channel.clone())) {
                return Err(Error::Invalid(format!("duplicate response P{} {}", r.position, r.channel)));
            }
            if r.channel.is_empty() || r.channel.contains(['/', '\\']) {
                return Err(Error::Invalid(format!("bad channel name {:?}", r.channel)));
            }
            if r.samples.is_empty() || r.reference_index >= r.samples.len() {
                return Err(Error::Invalid(format!("P{} {}: reference index outside the response", r.position, r.channel)));
            }
            if r.samples.iter().any(|s| !s.is_finite()) {
                return Err(Error::Invalid(format!("P{} {}: non-finite sample", r.position, r.channel)));
            }
            if *reference.entry(r.position).or_insert(r.reference_index) != r.reference_index {
                return Err(Error::Invalid(format!("P{}: channels disagree on the reference index", r.position)));
            }
        }
        if self.manifest.sample_rate == 0 {
            return Err(Error::Invalid("sample rate is 0".into()));
        }
        Ok(())
    }

    /// Write `manifest.json` and one float WAV per response into `dir`.
    pub fn write(&self, dir: &Path) -> Result<()> {
        self.validate()?;
        std::fs::create_dir_all(dir.join("ir"))?;
        let mut manifest = self.manifest.clone();
        manifest.schema_version = SCHEMA_VERSION;
        manifest.responses.clear();
        let known: Vec<u32> = manifest.positions.iter().map(|p| p.index).collect();
        for p in self.positions() {
            if !known.contains(&p) {
                manifest.positions.push(Position { index: p, label: None });
            }
        }
        manifest.positions.sort_by_key(|p| p.index);
        for r in &self.responses {
            let file = response_file(r.position, &r.channel);
            crate::export::write_wav_f32(&dir.join(&file), &r.samples, manifest.sample_rate)?;
            manifest.responses.push(ResponseMeta {
                position: r.position,
                channel: r.channel.clone(),
                file,
                samples: r.samples.len(),
                reference_index: r.reference_index,
            });
        }
        std::fs::write(dir.join("manifest.json"), serde_json::to_string_pretty(&manifest)? + "\n")?;
        Ok(())
    }

    pub fn read(dir: &Path) -> Result<Self> {
        let manifest: Manifest = serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json"))?)?;
        if manifest.schema_version != SCHEMA_VERSION {
            return Err(Error::Invalid(format!("unsupported schema version {}", manifest.schema_version)));
        }
        let mut responses = Vec::new();
        for m in &manifest.responses {
            if m.file.contains("..") || Path::new(&m.file).is_absolute() {
                return Err(Error::Invalid(format!("response path {:?} leaves the set folder", m.file)));
            }
            let (samples, rate) = crate::export::read_wav_f32(&dir.join(&m.file))?;
            if rate != manifest.sample_rate || samples.len() != m.samples {
                return Err(Error::Invalid(format!("{}: {} samples at {rate} Hz, manifest says {} at {}", m.file, samples.len(), m.samples, manifest.sample_rate)));
            }
            responses.push(Response { position: m.position, channel: m.channel.clone(), reference_index: m.reference_index, samples });
        }
        let set = Self { manifest, responses };
        set.validate()?;
        Ok(set)
    }
}
