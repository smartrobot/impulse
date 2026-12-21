//! Plain exporters: 32-bit float WAV, headerless little-endian 32-bit float
//! `.pcm` (DRC-FIR's input format), and a numpy `.npz` of the whole set.

use crate::set::MeasurementSet;
use crate::{Error, Result};
use std::path::{Path, PathBuf};

pub fn write_wav_f32(path: &Path, samples: &[f32], sample_rate: u32) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let spec = hound::WavSpec { channels: 1, sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut w = hound::WavWriter::create(path, spec)?;
    for &s in samples {
        w.write_sample(s)?;
    }
    w.finalize()?;
    Ok(())
}

/// Mono 32-bit float WAV.
pub fn read_wav_f32(path: &Path) -> Result<(Vec<f32>, u32)> {
    let mut r = hound::WavReader::open(path)?;
    let spec = r.spec();
    if spec.channels != 1 || spec.sample_format != hound::SampleFormat::Float || spec.bits_per_sample != 32 {
        return Err(Error::Invalid(format!("{}: expected mono 32-bit float WAV, got {spec:?}", path.display())));
    }
    let samples = r.samples::<f32>().collect::<std::result::Result<Vec<_>, _>>()?;
    Ok((samples, spec.sample_rate))
}

/// Headerless little-endian f32 samples, as DRC-FIR reads them.
pub fn pcm_f32le(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// One `.pcm` per response, named `P{position}_{channel}.pcm`. The sample
/// rate is not in the file: DRC-FIR must be configured with
/// `set.manifest.sample_rate`.
pub fn write_drc_pcm(set: &MeasurementSet, dir: &Path) -> Result<Vec<PathBuf>> {
    set.validate()?;
    std::fs::create_dir_all(dir)?;
    let mut out = Vec::new();
    for r in &set.responses {
        let path = dir.join(format!("P{}_{}.pcm", r.position, r.channel));
        std::fs::write(&path, pcm_f32le(&r.samples))?;
        out.push(path);
    }
    Ok(out)
}

/// One float WAV per response, named `{channel}{position}.wav` (e.g.
/// `FL0.wav`, the usual naming for multi-position Audyssey data).
pub fn write_wavs(set: &MeasurementSet, dir: &Path) -> Result<Vec<PathBuf>> {
    set.validate()?;
    let mut out = Vec::new();
    for r in &set.responses {
        let path = dir.join(format!("{}{}.wav", r.channel, r.position));
        write_wav_f32(&path, &r.samples, set.manifest.sample_rate)?;
        out.push(path);
    }
    Ok(out)
}

/// numpy `.npy` (format 1.0): magic, version, header dict padded with spaces
/// to a multiple of 64 bytes and ended by a newline, then the raw data.
fn npy(descr: &str, shape: &[usize], data: &[u8]) -> Vec<u8> {
    let shape = match shape {
        [] => "()".to_string(),
        [n] => format!("({n},)"),
        dims => format!("({})", dims.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")),
    };
    let mut header = format!("{{'descr': '{descr}', 'fortran_order': False, 'shape': {shape}, }}");
    let unpadded = 10 + header.len() + 1;
    header.push_str(&" ".repeat(unpadded.next_multiple_of(64) - unpadded));
    header.push('\n');
    let mut out = b"\x93NUMPY\x01\x00".to_vec();
    out.extend_from_slice(&(header.len() as u16).to_le_bytes());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(data);
    out
}

/// Fixed-width UTF-32 strings (`<U{width}`), numpy's string dtype.
fn npy_strings(items: &[String], shape: &[usize]) -> Vec<u8> {
    let width = items.iter().map(|s| s.chars().count()).max().unwrap_or(0).max(1);
    let mut data = Vec::with_capacity(items.len() * width * 4);
    for s in items {
        let n = s.chars().count();
        data.extend(s.chars().flat_map(|c| (c as u32).to_le_bytes()));
        data.extend(std::iter::repeat_n(0u8, (width - n) * 4));
    }
    npy(&format!("<U{width}"), shape, &data)
}

/// The whole set as one numpy `.npz` (an uncompressed zip of `.npy` arrays),
/// loadable with `np.load(path)` and no pickle:
///
/// - `responses`: float32, (positions, channels, samples); `responses[p, i]`
///   is the impulse response of `channels[i]` at `positions[p]`. Shorter
///   responses and channels not measured at a position are NaN.
/// - `positions`: uint32 (positions,); `channels`: str (channels,), in the
///   set's first-seen order.
/// - `lengths`: uint32 (positions, channels), samples per response (0: absent);
///   `measured`: bool (positions, channels).
/// - `reference_index`: int64 (positions,), each position's shared time
///   reference; `sample_rate`: uint32 scalar; `manifest`: str scalar (JSON).
pub fn write_npz(set: &MeasurementSet, path: &Path) -> Result<()> {
    use std::io::Write;
    set.validate()?;
    let positions = set.positions();
    let channels = set.channels();
    let (np, nc) = (positions.len(), channels.len());
    let ns = set.responses.iter().map(|r| r.samples.len()).max().unwrap_or(0);
    let mut cube = vec![f32::NAN; np * nc * ns];
    let mut lengths = vec![0u32; np * nc];
    let mut reference = vec![0i64; np];
    for r in &set.responses {
        let p = positions.iter().position(|&x| x == r.position).expect("position listed");
        let c = channels.iter().position(|x| *x == r.channel).expect("channel listed");
        let at = (p * nc + c) * ns;
        cube[at..at + r.samples.len()].copy_from_slice(&r.samples);
        lengths[p * nc + c] = r.samples.len() as u32;
        reference[p] = r.reference_index as i64;
    }
    let le = |it: &mut dyn Iterator<Item = [u8; 4]>| it.flatten().collect::<Vec<u8>>();
    let mut manifest = set.manifest.clone();
    manifest.responses.clear();
    let arrays: Vec<(&str, Vec<u8>)> = vec![
        ("responses", npy("<f4", &[np, nc, ns], &le(&mut cube.iter().map(|v| v.to_le_bytes())))),
        ("positions", npy("<u4", &[np], &le(&mut positions.iter().map(|v| v.to_le_bytes())))),
        ("channels", npy_strings(&channels, &[nc])),
        ("lengths", npy("<u4", &[np, nc], &le(&mut lengths.iter().map(|v| v.to_le_bytes())))),
        ("measured", npy("|b1", &[np, nc], &lengths.iter().map(|&n| u8::from(n > 0)).collect::<Vec<_>>())),
        ("reference_index", npy("<i8", &[np], &reference.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>())),
        ("sample_rate", npy("<u4", &[], &set.manifest.sample_rate.to_le_bytes())),
        ("manifest", npy_strings(&[serde_json::to_string_pretty(&manifest)?], &[])),
    ];
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let zip_err = |e: zip::result::ZipError| Error::Invalid(format!("{}: {e}", path.display()));
    let mut z = zip::ZipWriter::new(std::fs::File::create(path)?);
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in arrays {
        z.start_file(format!("{name}.npy"), options).map_err(zip_err)?;
        z.write_all(&bytes)?;
    }
    z.finish().map_err(zip_err)?;
    Ok(())
}

/// Frequency response of one impulse response as text: a short `*` header,
/// then `frequency_Hz magnitude_dB phase_deg` per FFT bin from 0 Hz to
/// Nyquist. t = 0 is `reference_index` (the response is rotated so the
/// reference lands at sample 0 before the FFT, so the phase is relative to
/// the position's shared time reference).
pub fn frequency_response_text(samples: &[f32], rate: u32, reference_index: usize) -> String {
    let n = samples.len().max(2);
    let mut buf: Vec<f64> = (0..n).map(|i| samples.get((i + reference_index) % samples.len().max(1)).copied().unwrap_or(0.0) as f64).collect();
    let fft = realfft::RealFftPlanner::<f64>::new().plan_fft_forward(n);
    let mut spectrum = fft.make_output_vec();
    fft.process(&mut buf, &mut spectrum).expect("FFT sizes match");
    let mut s = String::with_capacity(spectrum.len() * 40 + 160);
    s.push_str("* Frequency response\n");
    s.push_str(&format!("* {n}-point FFT, {rate} Hz, t = 0 at sample {reference_index}\n"));
    s.push_str("* Freq(Hz) Magnitude(dB) Phase(degrees)\n");
    for (k, c) in spectrum.iter().enumerate() {
        let f = k as f64 * rate as f64 / n as f64;
        let db = 20.0 * c.norm().max(1e-30).log10();
        let ph = c.im.atan2(c.re).to_degrees();
        s.push_str(&format!("{f:.6} {db:.6} {ph:.6}\n"));
    }
    s
}

/// One frequency-response text file per response, `{channel}{position}.txt`.
pub fn write_frequency_responses(set: &MeasurementSet, dir: &Path) -> Result<Vec<PathBuf>> {
    set.validate()?;
    std::fs::create_dir_all(dir)?;
    let mut out = Vec::new();
    for r in &set.responses {
        let path = dir.join(format!("{}{}.txt", r.channel, r.position));
        std::fs::write(&path, frequency_response_text(&r.samples, set.manifest.sample_rate, r.reference_index))?;
        out.push(path);
    }
    Ok(out)
}
