//! Native in-process DSP runtime + IR workspace invoked directly through Tauri IPC.
//!
//! No HTTP server, no WebSockets, no open localhost ports.

use crate::upload::{
    decompose_dirac_cell, decompose_xt32_bank, reconstruct_dirac_cell_ir, resample_fir, xt32_decimation_filters,
};
use avrcal_audyssey_dsp::bank::Bank;
use avrcal_audyssey_dsp::kind::{BankKind, Mode};
use avrcal_audyssey_dsp::wire::WireFilter;
use avrcal_dirac_filters::design::{CellDesign, LayerDesign};
use avrcal_dsp::align::{search_delay_and_polarity, xo_live_sum};
use avrcal_dsp::analysis::{
    cross_correlate, csd_waterfall, etc_db, group_delay_ms, schroeder_edc, step_response, unwrap_phase_deg,
};
use avrcal_dsp::biquad::{
    BiquadBounds, BiquadCoeffs, CrossoverShape, FilterKind, cascade_response, crossover_sections, filter_samples,
    filtfilt_samples, optimize_biquads, rbj_biquad,
};
use avrcal_dsp::diagnostics::{
    band_decay, excess_group_delay_ms, sweep_harmonics, transfer_coherence, wavelet_spectrogram,
};
use avrcal_dsp::fdw::fdw_response;
use avrcal_dsp::fft::impulse_frequency_response;
use avrcal_dsp::fir::{ConvolveMode, FirPhaseMode, convolve, deconvolve_regularized, synthesize_fir};
use avrcal_dsp::grid::{fractional_delay, interpolate_pchip_log_freq, log_frequency_grid};
use avrcal_dsp::phase::{PhaseDecomposition, decompose_phase, minimum_phase_impulse};
use avrcal_dsp::smoothing::{SmoothingKind, smooth_complex, smooth_magnitude_db};
use avrcal_dsp::target::{evaluate_target_curve, parse_house_curve, soft_limit_db};
use avrcal_dsp::trace::{
    AverageMode, ComplexCurve, LevelWeighting, TraceOp, apply_calibration, average_responses, rolloff_edges_hz,
    trace_arithmetic, weighted_level_db,
};
use avrcal_dsp::window::{
    IrWindowConfig, WindowKind, add_spl_offset, apply_ir_window, first_significant_peak, interpolated_peak,
    invert_polarity, offset_time_zero, peak_index,
};
use avrcal_measurement::manifest::{EqState, MeasurementRole, Mic, Receiver, Scale};
use avrcal_measurement::MeasurementSet;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct StoredIr {
    pub id: String,
    pub label: Option<String>,
    pub sample_rate: f64,
    pub samples: Vec<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoredIrSummary {
    pub id: String,
    pub label: Option<String>,
    pub sample_rate: f64,
    pub length: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActiveMeasurementResponse {
    pub position: u32,
    pub channel: String,
    pub reference_index: usize,
    pub ir_id: String,
    pub length: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActiveMeasurementMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub title: String,
    pub prefix: String,
    pub sample_rate: u32,
    pub channels: Vec<String>,
    pub positions: Vec<u32>,
    pub responses: Vec<ActiveMeasurementResponse>,
    pub loaded_at_unix: u64,
    pub created: String,
    pub role: MeasurementRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq_state: Option<EqState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validates: Option<String>,
    pub receiver: Receiver,
    pub mic: Mic,
    pub scale: Scale,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_volume: Option<String>,
    #[serde(default)]
    pub speaker_settings: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub extra: Value,
}

/// Shared in-process DSP dispatcher and IR workspace.
#[derive(Clone, Default)]
pub struct DspRuntime {
    workspace: Arc<RwLock<HashMap<String, StoredIr>>>,
    active_measurement: Arc<RwLock<Option<ActiveMeasurementMeta>>>,
    next_ir_id: Arc<AtomicU64>,
}

impl DspRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read a stored IR from the workspace (used when saving workspace IRs into the library).
    pub fn get_stored_ir(&self, id: &str) -> Option<StoredIr> {
        self.workspace.read().unwrap().get(id).cloned()
    }

    /// Load a [`MeasurementSet`] into the shared IR workspace under stable
    /// `pos{p}/{ch}` IDs so hosted apps can read it immediately via
    /// `impulse.measurements.current()` and `impulse.dsp.*`.
    pub fn load_measurement_set(&self, set: &MeasurementSet, title: impl Into<String>) -> ActiveMeasurementMeta {
        self.load_measurement_set_with_options(set, title, None, "", true)
    }

    /// Load a [`MeasurementSet`] into the shared IR workspace with an optional
    /// library ID, key prefix (e.g. `"val/"` for side-by-side raw vs validation
    /// comparisons), and control over whether it becomes `measurement.current`.
    pub fn load_measurement_set_with_options(
        &self,
        set: &MeasurementSet,
        title: impl Into<String>,
        id: Option<String>,
        prefix: &str,
        set_active: bool,
    ) -> ActiveMeasurementMeta {
        let rate = set.manifest.sample_rate;
        let clean_prefix = prefix.trim();
        let mut ws = self.workspace.write().unwrap();
        let mut responses = Vec::with_capacity(set.responses.len());
        for r in &set.responses {
            let ir_id = if clean_prefix.is_empty() {
                format!("pos{}/{}", r.position, r.channel)
            } else {
                format!("{clean_prefix}pos{}/{}", r.position, r.channel)
            };
            let samples: Vec<f64> = r.samples.iter().map(|&v| v as f64).collect();
            let length = samples.len();
            ws.insert(
                ir_id.clone(),
                StoredIr {
                    id: ir_id.clone(),
                    label: Some(format!("P{} {}", r.position + 1, r.channel)),
                    sample_rate: rate as f64,
                    samples,
                },
            );
            responses.push(ActiveMeasurementResponse {
                position: r.position,
                channel: r.channel.clone(),
                reference_index: r.reference_index,
                ir_id,
                length,
            });
        }
        drop(ws);
        let mut manifest = set.manifest.clone();
        manifest.infer_metadata_from_extra();
        let meta = ActiveMeasurementMeta {
            id,
            title: title.into(),
            prefix: clean_prefix.to_string(),
            sample_rate: rate,
            channels: set.channels(),
            positions: set.positions(),
            responses,
            loaded_at_unix: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            created: manifest.created,
            role: manifest.role,
            label: manifest.label,
            notes: manifest.notes,
            tags: manifest.tags,
            eq_state: manifest.eq_state,
            validates: manifest.validates,
            receiver: manifest.receiver,
            mic: manifest.mic,
            scale: manifest.scale,
            master_volume: manifest.master_volume,
            speaker_settings: manifest.speaker_settings,
            extra: manifest.extra,
        };
        if set_active {
            *self.active_measurement.write().unwrap() = Some(meta.clone());
        }
        meta
    }

    /// Execute one named DSP operation on a JSON payload.
    pub fn dispatch(&self, op: &str, payload: Value) -> Result<Value, String> {
        match op {
            "info" => Ok(json!({
                "product": "impulse",
                "version": env!("CARGO_PKG_VERSION"),
                "sdk_api": crate::forge::SDK_API_VERSION,
                "capabilities": [
                    "dsp",
                    "measurements",
                    "calibrations",
                    "storage",
                    "files",
                    "upload",
                    "hardware",
                    "session"
                ],
                "transport": "tauri-ipc",
                "dsp_endpoints": [
                    "log_grid", "pchip_interp", "fft", "ir_window", "offset_time_zero",
                    "invert_polarity", "add_spl_offset", "fractional_delay", "fdw",
                    "smooth", "min_phase", "unwrap_phase", "group_delay",
                    "excess_group_delay", "step_response", "etc", "schroeder_edc",
                    "band_decay", "csd_waterfall", "wavelet_spectrogram",
                    "cross_correlate", "coherence", "sweep_harmonics",
                    "biquad_response", "crossover", "filter_samples", "filtfilt",
                    "optimize_biquads", "synthesize_fir", "convolve", "deconvolve",
                    "trace_op", "average", "apply_calibration", "level", "rolloff",
                    "target_curve", "soft_limit", "xo_sum", "align_search",
                    "resample_fir", "xt32_decompose", "xt32_reconstruct",
                    "dirac_decompose", "dirac_reconstruct"
                ]
            })),
            "workspace.list" => {
                let map = self.workspace.read().unwrap();
                let mut items: Vec<StoredIrSummary> = map
                    .values()
                    .map(|ir| StoredIrSummary {
                        id: ir.id.clone(),
                        label: ir.label.clone(),
                        sample_rate: ir.sample_rate,
                        length: ir.samples.len(),
                    })
                    .collect();
                items.sort_by(|a, b| a.id.cmp(&b.id));
                to_json(items)
            }
            "workspace.put_ir" => {
                let req: PutIrRequest = from_json(payload)?;
                if req.samples.is_empty() || !(req.sample_rate > 0.0 && req.sample_rate.is_finite()) {
                    return Err("samples must be non-empty and sample_rate must be positive".into());
                }
                let id = req.id.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
                    let seq = self.next_ir_id.fetch_add(1, Ordering::Relaxed);
                    format!("ir-{seq}")
                });
                let summary = StoredIrSummary {
                    id: id.clone(),
                    label: req.label.clone(),
                    sample_rate: req.sample_rate,
                    length: req.samples.len(),
                };
                self.workspace.write().unwrap().insert(
                    id.clone(),
                    StoredIr { id, label: req.label, sample_rate: req.sample_rate, samples: req.samples },
                );
                to_json(summary)
            }
            "workspace.delete_ir" => {
                let req: DeleteIrRequest = from_json(payload)?;
                let removed = self.workspace.write().unwrap().remove(&req.id).is_some();
                Ok(json!({ "removed": removed }))
            }
            "workspace.get_ir" => {
                let req: DeleteIrRequest = from_json(payload)?;
                let map = self.workspace.read().unwrap();
                let ir = map.get(&req.id).ok_or_else(|| format!("unknown workspace ir_id: {:?}", req.id))?;
                Ok(json!({
                    "id": ir.id,
                    "label": ir.label,
                    "sample_rate": ir.sample_rate,
                    "samples": ir.samples,
                }))
            }
            "measurement.current" => {
                let active = self.active_measurement.read().unwrap().clone();
                to_json(active)
            }
            "log_grid" => {
                let req: LogGridRequest = from_json(payload)?;
                let freqs_hz = log_frequency_grid(req.start_hz, req.end_hz, req.ppo).map_err(|e| e.to_string())?;
                Ok(json!({ "freqs_hz": freqs_hz }))
            }
            "fft" => {
                let req: FftRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                let fr = impulse_frequency_response(&samples, fs, req.fft_len, req.log_grid)
                    .map_err(|e| e.to_string())?;
                to_json(fr)
            }
            "ir_window" => {
                let req: IrWindowRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                let cfg = IrWindowConfig {
                    left_ms: req.left_ms,
                    right_ms: req.right_ms,
                    left_kind: req.left_kind.unwrap_or(WindowKind::Tukey25),
                    right_kind: req.right_kind.unwrap_or(WindowKind::Tukey25),
                    ref_index: req.ref_index,
                };
                let windowed = apply_ir_window(&samples, fs, cfg).map_err(|e| e.to_string())?;
                let pk = peak_index(&windowed).map_err(|e| e.to_string())?;
                let interp_pk = interpolated_peak(&windowed).map_err(|e| e.to_string())?;
                let first_pk = first_significant_peak(&windowed, 0, 0.25).map_err(|e| e.to_string())?;
                if let Some(out_id) = req.out_id {
                    let stored = self.store_ir_under(out_id, fs, windowed)?;
                    Ok(json!({
                        "ir_id": stored.id,
                        "length": stored.length,
                        "sample_rate": stored.sample_rate,
                        "peak_index": pk,
                        "interpolated_peak": interp_pk,
                        "first_peak_index": first_pk,
                    }))
                } else {
                    to_json(IrWindowResponse {
                        samples: windowed,
                        peak_index: pk,
                        interpolated_peak: interp_pk,
                        first_peak_index: first_pk,
                    })
                }
            }
            "fractional_delay" => {
                let req: FractionalDelayRequest = from_json(payload)?;
                let (input, fs) = self.resolve_ir(req.samples.or(req.ir), req.ir_id.as_deref(), req.sample_rate)?;
                let samples = fractional_delay(&input, req.delay_samples).map_err(|e| e.to_string())?;
                self.finish_ir(req.out_id, fs, samples)
            }
            "smooth" => {
                let req: SmoothRequest = from_json(payload)?;
                if let Some(phase) = req.phase_deg {
                    let (mag_db, phase_deg) =
                        smooth_complex(&req.freqs_hz, &req.mag_db, &phase, req.smoothing).map_err(|e| e.to_string())?;
                    Ok(json!({ "mag_db": mag_db, "phase_deg": phase_deg }))
                } else {
                    let mag_db =
                        smooth_magnitude_db(&req.freqs_hz, &req.mag_db, req.smoothing).map_err(|e| e.to_string())?;
                    Ok(json!({ "mag_db": mag_db }))
                }
            }
            "min_phase" => {
                let req: MinPhaseRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                let decomposition =
                    decompose_phase(&samples, fs, req.fft_len, req.log_grid).map_err(|e| e.to_string())?;
                let min_phase_ir = if req.include_impulse.unwrap_or(false) {
                    Some(minimum_phase_impulse(&samples, req.fft_len).map_err(|e| e.to_string())?)
                } else {
                    None
                };
                to_json(MinPhaseResponse { decomposition, min_phase_ir })
            }
            "biquad_response" => {
                let req: BiquadResponseRequest = from_json(payload)?;
                let mut sections = Vec::with_capacity(req.filters.len());
                for f in req.filters {
                    sections.push(rbj_biquad(f, req.sample_rate).map_err(|e| e.to_string())?);
                }
                let (mag_db, phase_deg) =
                    cascade_response(&sections, &req.freqs_hz, req.sample_rate).map_err(|e| e.to_string())?;
                to_json(BiquadResponseReply { sections, mag_db, phase_deg })
            }
            "crossover" => {
                let req: CrossoverRequest = from_json(payload)?;
                let sections = crossover_sections(req.shape, req.is_highpass, req.order, req.freq_hz, req.sample_rate)
                    .map_err(|e| e.to_string())?;
                let (mag_db, phase_deg) =
                    cascade_response(&sections, &req.freqs_hz, req.sample_rate).map_err(|e| e.to_string())?;
                to_json(BiquadResponseReply { sections, mag_db, phase_deg })
            }
            "filter_samples" => {
                let req: FilterSamplesRequest = from_json(payload)?;
                let (input, fs) = self.resolve_ir(req.samples.or(req.ir), req.ir_id.as_deref(), req.sample_rate)?;
                let samples = filter_samples(&input, &req.sections);
                self.finish_ir(req.out_id, fs, samples)
            }
            "trace_op" => {
                let req: TraceOpRequest = from_json(payload)?;
                let empty = ComplexCurve { mag_db: Vec::new(), phase_deg: Vec::new() };
                let b = req.b.as_ref().unwrap_or(&empty);
                to_json(trace_arithmetic(&req.a, b, req.op).map_err(|e| e.to_string())?)
            }
            "average" => {
                let req: AverageRequest = from_json(payload)?;
                to_json(average_responses(&req.curves, req.mode).map_err(|e| e.to_string())?)
            }
            "level" => {
                let req: LevelRequest = from_json(payload)?;
                let level_db = weighted_level_db(
                    &req.freqs_hz,
                    &req.mag_db,
                    req.low_hz,
                    req.high_hz,
                    req.weighting.unwrap_or(LevelWeighting::Flat),
                )
                .map_err(|e| e.to_string())?;
                Ok(json!({ "level_db": level_db }))
            }
            "rolloff" => {
                let req: RolloffRequest = from_json(payload)?;
                let edges = rolloff_edges_hz(
                    &req.freqs_hz,
                    &req.mag_db,
                    req.ref_low_hz,
                    req.ref_high_hz,
                    req.search_low_hz,
                    req.search_high_hz,
                    req.threshold_db,
                )
                .map_err(|e| e.to_string())?;
                to_json(edges)
            }
            "target_curve" => {
                let req: TargetCurveRequest = from_json(payload)?;
                let pts = match (req.points, req.text) {
                    (Some(p), _) => p,
                    (None, Some(t)) => parse_house_curve(&t).map_err(|e| e.to_string())?,
                    (None, None) => return Err("provide either `points` or house-curve `text`".into()),
                };
                let target_db = evaluate_target_curve(&pts, &req.freqs_hz).map_err(|e| e.to_string())?;
                Ok(json!({ "points": pts, "target_db": target_db }))
            }
            "soft_limit" => {
                let req: SoftLimitRequest = from_json(payload)?;
                let limited = soft_limit_db(
                    &req.freqs_hz,
                    &req.values_db,
                    req.min_db,
                    req.max_db,
                    req.width_octaves.unwrap_or(0.5),
                )
                .map_err(|e| e.to_string())?;
                Ok(json!({ "values_db": limited }))
            }
            "xo_sum" => {
                let req: XoSumRequest = from_json(payload)?;
                let curve = xo_live_sum(
                    &req.freqs_hz,
                    &req.speaker,
                    &req.sub,
                    req.xo_hz,
                    req.shape.unwrap_or(CrossoverShape::LinkwitzRiley),
                    req.hp_order.unwrap_or(4),
                    req.lp_order.unwrap_or(4),
                    req.sub_delay_ms,
                    req.invert_sub,
                    req.sample_rate.unwrap_or(48000.0),
                )
                .map_err(|e| e.to_string())?;
                to_json(curve)
            }
            "align_search" => {
                let req: AlignSearchRequest = from_json(payload)?;
                let best = search_delay_and_polarity(
                    &req.freqs_hz,
                    &req.reference,
                    &req.candidate,
                    req.low_hz,
                    req.high_hz,
                    req.min_delay_ms,
                    req.max_delay_ms,
                    req.step_ms.unwrap_or(0.1),
                    req.allow_invert.unwrap_or(true),
                )
                .map_err(|e| e.to_string())?;
                to_json(best)
            }
            "resample_fir" => {
                let req: ResampleFirRequest = from_json(payload)?;
                let samples = resample_fir(&req.samples, req.from_rate, req.to_rate);
                Ok(json!({ "samples": samples, "rate": req.to_rate }))
            }
            "xt32_decompose" => {
                let req: Xt32DecomposeRequest = from_json(payload)?;
                let kind = parse_bank_kind(&req.kind)?;
                let rate = req.rate.unwrap_or(48000);
                let bank = decompose_xt32_bank(&req.samples, kind, rate)?;
                let cmd_id = if kind == BankKind::Subwoofer { "SW1" } else { "FL" };
                let wire = WireFilter::from_bank(&bank, cmd_id, Mode::Audyssey).map_err(|e| e.to_string())?;
                Ok(json!({
                    "kind": req.kind,
                    "rate": rate,
                    "bands": bank.bands(),
                    "flat": bank.to_flat(),
                    "wire": wire.taps(),
                }))
            }
            "xt32_reconstruct" => {
                let req: Xt32ReconstructRequest = from_json(payload)?;
                let kind = parse_bank_kind(&req.kind)?;
                let rate = req.rate.unwrap_or(48000);
                let bank = if let Some(bands) = req.bands {
                    Bank::new(kind, rate, bands).map_err(|e| e.to_string())?
                } else if let Some(flat) = req.flat {
                    Bank::from_flat(kind, rate, &flat).map_err(|e| e.to_string())?
                } else if let Some(wire) = req.wire {
                    let scale = avrcal_audyssey_dsp::wire::wire_scale() as f32;
                    let flat: Vec<f32> = wire.iter().take(kind.flat_len()).map(|&t| t / scale).collect();
                    Bank::from_flat(kind, rate, &flat).map_err(|e| e.to_string())?
                } else {
                    return Err("provide `bands`, `flat`, or `wire`".into());
                };
                let dec = xt32_decimation_filters(kind);
                let samples = avrcal_audyssey_dsp::bank::model::impulse_response(
                    &bank,
                    [&dec[0], &dec[1], &dec[2]],
                );
                Ok(json!({ "samples": samples, "rate": rate }))
            }
            "dirac_decompose" => {
                let req: DiracDecomposeRequest = from_json(payload)?;
                let cell = decompose_dirac_cell(&req.samples, req.diagonal.unwrap_or(true));
                to_json(cell)
            }
            "offset_time_zero" => {
                let req: OffsetTimeZeroRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                self.finish_ir(req.out_id, fs, offset_time_zero(&samples, req.new_zero_index))
            }
            "invert_polarity" => {
                let req: SimpleIrRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                self.finish_ir(req.out_id, fs, invert_polarity(&samples))
            }
            "add_spl_offset" => {
                let req: AddSplOffsetRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                self.finish_ir(req.out_id, fs, add_spl_offset(&samples, req.offset_db))
            }
            "fdw" => {
                let req: FdwRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                let fr = fdw_response(&samples, fs, req.cycles, &req.freqs_hz, req.window_kind, req.ref_index)
                    .map_err(|e| e.to_string())?;
                to_json(fr)
            }
            "synthesize_fir" => {
                let req: SynthesizeFirRequest = from_json(payload)?;
                let fs = req.sample_rate.unwrap_or(48000.0);
                let samples = synthesize_fir(
                    &req.freqs_hz,
                    &req.mag_db,
                    req.phase_deg.as_deref(),
                    fs,
                    req.taps,
                    req.mode.unwrap_or(FirPhaseMode::MinPhase),
                    req.window,
                )
                .map_err(|e| e.to_string())?;
                self.finish_ir(req.out_id, fs, samples)
            }
            "convolve" => {
                let req: ConvolveRequest = from_json(payload)?;
                let (a, fs) = self.resolve_ir(req.a, req.a_id.as_deref(), req.sample_rate)?;
                let (b, _) = self.resolve_ir(req.b, req.b_id.as_deref(), None)?;
                let samples = convolve(&a, &b, req.mode.unwrap_or(ConvolveMode::Causal)).map_err(|e| e.to_string())?;
                self.finish_ir(req.out_id, fs, samples)
            }
            "deconvolve" => {
                let req: DeconvolveRequest = from_json(payload)?;
                let (sig, fs) = self.resolve_ir(req.signal, req.signal_id.as_deref(), req.sample_rate)?;
                let (ref_ir, _) = self.resolve_ir(req.reference, req.reference_id.as_deref(), None)?;
                let samples = deconvolve_regularized(&sig, &ref_ir, req.reg_db.unwrap_or(-60.0), req.fft_len)
                    .map_err(|e| e.to_string())?;
                self.finish_ir(req.out_id, fs, samples)
            }
            "cross_correlate" => {
                let req: CrossCorrelateRequest = from_json(payload)?;
                let (a, fs_a) = self.resolve_ir(req.a, req.a_id.as_deref(), req.sample_rate)?;
                let (b, _) = self.resolve_ir(req.b, req.b_id.as_deref(), req.sample_rate)?;
                let res = cross_correlate(&a, &b, fs_a, req.max_lag_samples).map_err(|e| e.to_string())?;
                to_json(res)
            }
            "step_response" => {
                let req: StepResponseRequest = from_json(payload)?;
                let (samples, _) = self.resolve_ir(req.ir, req.ir_id.as_deref(), None)?;
                let step = step_response(&samples, req.normalize.unwrap_or(true)).map_err(|e| e.to_string())?;
                Ok(json!({ "samples": step }))
            }
            "etc" => {
                let req: SimpleIrRequest = from_json(payload)?;
                let (samples, _) = self.resolve_ir(req.ir, req.ir_id.as_deref(), None)?;
                let db = etc_db(&samples).map_err(|e| e.to_string())?;
                Ok(json!({ "etc_db": db }))
            }
            "schroeder_edc" => {
                let req: IrWithRateRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                let dec = schroeder_edc(&samples, fs).map_err(|e| e.to_string())?;
                to_json(dec)
            }
            "unwrap_phase" => {
                let req: UnwrapPhaseRequest = from_json(payload)?;
                Ok(json!({ "phase_deg": unwrap_phase_deg(&req.phase_deg) }))
            }
            "group_delay" => {
                let req: GroupDelayRequest = from_json(payload)?;
                let gd = group_delay_ms(&req.freqs_hz, &req.phase_deg).map_err(|e| e.to_string())?;
                Ok(json!({ "group_delay_ms": gd }))
            }
            "csd_waterfall" => {
                let req: WaterfallRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                let wf = csd_waterfall(&samples, fs, &req.slice_times_ms, req.window_ms.unwrap_or(100.0), &req.freqs_hz)
                    .map_err(|e| e.to_string())?;
                to_json(wf)
            }
            "apply_calibration" => {
                let req: ApplyCalibrationRequest = from_json(payload)?;
                let (cal_freqs, cal_db) = match (req.cal_freqs_hz, req.cal_db, req.cal_text) {
                    (Some(f), Some(d), _) => (f, d),
                    (_, _, Some(txt)) => {
                        let pts = parse_house_curve(&txt).map_err(|e| e.to_string())?;
                        let f: Vec<f64> = pts.iter().map(|p| p.0).collect();
                        let d: Vec<f64> = pts.iter().map(|p| p.1).collect();
                        (f, d)
                    }
                    _ => return Err("provide (`cal_freqs_hz` + `cal_db`) or `cal_text`".into()),
                };
                let out = apply_calibration(
                    &req.freqs_hz,
                    &req.curve,
                    &cal_freqs,
                    &cal_db,
                    req.cal_phase_deg.as_deref(),
                    req.invert.unwrap_or(false),
                )
                .map_err(|e| e.to_string())?;
                to_json(out)
            }
            "filtfilt" => {
                let req: FilterSamplesRequest = from_json(payload)?;
                let (input, fs) = self.resolve_ir(req.samples.or(req.ir), req.ir_id.as_deref(), req.sample_rate)?;
                let samples = filtfilt_samples(&input, &req.sections).map_err(|e| e.to_string())?;
                self.finish_ir(req.out_id, fs, samples)
            }
            "optimize_biquads" => {
                let req: OptimizeBiquadsRequest = from_json(payload)?;
                let res = optimize_biquads(
                    &req.freqs_hz,
                    &req.measured_db,
                    &req.target_db,
                    &req.initial_filters,
                    &req.bounds,
                    req.weights.as_deref(),
                    req.sample_rate.unwrap_or(48000.0),
                    req.max_iters.unwrap_or(40),
                )
                .map_err(|e| e.to_string())?;
                to_json(res)
            }
            "pchip_interp" => {
                let req: PchipInterpRequest = from_json(payload)?;
                let values = interpolate_pchip_log_freq(&req.freqs_hz, &req.values, &req.query_freqs_hz)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "values": values }))
            }
            "excess_group_delay" => {
                let req: ExcessGroupDelayRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                let res = excess_group_delay_ms(&samples, fs, req.fft_len, &req.freqs_hz).map_err(|e| e.to_string())?;
                to_json(res)
            }
            "wavelet_spectrogram" => {
                let req: WaveletSpectrogramRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                let res = wavelet_spectrogram(&samples, fs, &req.freqs_hz, &req.times_ms, req.cycles.unwrap_or(6.0))
                    .map_err(|e| e.to_string())?;
                to_json(res)
            }
            "band_decay" => {
                let req: BandDecayRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                let bands = req.bands_hz.unwrap_or_else(|| vec![63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0]);
                let res = band_decay(&samples, fs, &bands, req.octave_fraction.unwrap_or(1.0))
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "bands": res }))
            }
            "coherence" => {
                let req: CoherenceRequest = from_json(payload)?;
                let (input, fs) = self.resolve_ir(req.input, req.input_id.as_deref(), req.sample_rate)?;
                let (output, _) = self.resolve_ir(req.output, req.output_id.as_deref(), req.sample_rate)?;
                let res = transfer_coherence(&input, &output, fs, req.fft_len.unwrap_or(2048), req.hop_samples)
                    .map_err(|e| e.to_string())?;
                to_json(res)
            }
            "sweep_harmonics" => {
                let req: SweepHarmonicsRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                let res = sweep_harmonics(
                    &samples,
                    fs,
                    req.sweep_start_hz,
                    req.sweep_end_hz,
                    req.sweep_duration_s,
                    req.max_harmonic.unwrap_or(5),
                    &req.freqs_hz,
                )
                .map_err(|e| e.to_string())?;
                to_json(res)
            }
            "dirac_reconstruct" => {
                let req: DiracReconstructRequest = from_json(payload)?;
                if req.layers.len() != 4 {
                    return Err(format!("expected 4 Dirac layers, got {}", req.layers.len()));
                }
                let mut layers: [LayerDesign; 4] = Default::default();
                for (i, l) in req.layers.into_iter().enumerate() {
                    layers[i] = LayerDesign { taps: l.taps, bulk_delay: l.bulk_delay.unwrap_or(0) };
                }
                let samples = reconstruct_dirac_cell_ir(&CellDesign { layers });
                Ok(json!({ "samples": samples }))
            }
            other => Err(format!("unknown DSP operation: {other:?}")),
        }
    }

    fn store_ir_under(&self, id: String, sample_rate: f64, samples: Vec<f64>) -> Result<StoredIrSummary, String> {
        let trimmed = id.trim();
        let final_id = if trimmed.is_empty() {
            let seq = self.next_ir_id.fetch_add(1, Ordering::Relaxed);
            format!("ir-{seq}")
        } else {
            trimmed.to_string()
        };
        let summary = StoredIrSummary {
            id: final_id.clone(),
            label: None,
            sample_rate,
            length: samples.len(),
        };
        self.workspace.write().unwrap().insert(
            final_id.clone(),
            StoredIr { id: final_id, label: None, sample_rate, samples },
        );
        Ok(summary)
    }

    fn finish_ir(&self, out_id: Option<String>, sample_rate: f64, samples: Vec<f64>) -> Result<Value, String> {
        if let Some(id) = out_id {
            let stored = self.store_ir_under(id, sample_rate, samples)?;
            Ok(json!({ "ir_id": stored.id, "length": stored.length, "sample_rate": stored.sample_rate }))
        } else {
            Ok(json!({ "samples": samples }))
        }
    }

    fn resolve_ir(
        &self,
        ir: Option<Vec<f64>>,
        ir_id: Option<&str>,
        sample_rate: Option<f64>,
    ) -> Result<(Vec<f64>, f64), String> {
        if let Some(samples) = ir {
            return Ok((samples, sample_rate.unwrap_or(48000.0)));
        }
        if let Some(id) = ir_id {
            let map = self.workspace.read().unwrap();
            if let Some(stored) = map.get(id) {
                return Ok((stored.samples.clone(), sample_rate.unwrap_or(stored.sample_rate)));
            }
            return Err(format!("workspace ir_id {id:?} not found"));
        }
        Err("provide either `ir` samples or a stored `ir_id`".into())
    }
}

fn from_json<T: for<'de> Deserialize<'de>>(v: Value) -> Result<T, String> {
    serde_json::from_value(v).map_err(|e| format!("invalid parameters: {e}"))
}

fn to_json<T: Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| format!("serialize result failed: {e}"))
}

#[derive(Deserialize)]
struct PutIrRequest {
    id: Option<String>,
    label: Option<String>,
    sample_rate: f64,
    samples: Vec<f64>,
}

#[derive(Deserialize)]
struct DeleteIrRequest {
    id: String,
}

#[derive(Deserialize)]
struct LogGridRequest {
    start_hz: f64,
    end_hz: f64,
    ppo: f64,
}

#[derive(Deserialize)]
struct FftRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    fft_len: Option<usize>,
    log_grid: Option<(f64, f64, f64)>,
}

#[derive(Deserialize)]
struct IrWindowRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    left_ms: f64,
    right_ms: f64,
    left_kind: Option<WindowKind>,
    right_kind: Option<WindowKind>,
    ref_index: Option<usize>,
    out_id: Option<String>,
}

#[derive(Serialize)]
struct IrWindowResponse {
    samples: Vec<f64>,
    peak_index: usize,
    interpolated_peak: f64,
    first_peak_index: usize,
}

#[derive(Deserialize)]
struct FractionalDelayRequest {
    samples: Option<Vec<f64>>,
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    delay_samples: f64,
    out_id: Option<String>,
}

#[derive(Deserialize)]
struct SmoothRequest {
    freqs_hz: Vec<f64>,
    mag_db: Vec<f64>,
    phase_deg: Option<Vec<f64>>,
    smoothing: SmoothingKind,
}

#[derive(Deserialize)]
struct MinPhaseRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    fft_len: Option<usize>,
    log_grid: Option<(f64, f64, f64)>,
    include_impulse: Option<bool>,
}

#[derive(Serialize)]
struct MinPhaseResponse {
    #[serde(flatten)]
    decomposition: PhaseDecomposition,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_phase_ir: Option<Vec<f64>>,
}

#[derive(Deserialize)]
struct BiquadResponseRequest {
    filters: Vec<FilterKind>,
    freqs_hz: Vec<f64>,
    sample_rate: f64,
}

#[derive(Serialize)]
struct BiquadResponseReply {
    sections: Vec<BiquadCoeffs>,
    mag_db: Vec<f64>,
    phase_deg: Vec<f64>,
}

#[derive(Deserialize)]
struct CrossoverRequest {
    shape: CrossoverShape,
    is_highpass: bool,
    order: usize,
    freq_hz: f64,
    freqs_hz: Vec<f64>,
    sample_rate: f64,
}

#[derive(Deserialize)]
struct FilterSamplesRequest {
    samples: Option<Vec<f64>>,
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    sections: Vec<BiquadCoeffs>,
    out_id: Option<String>,
}

#[derive(Deserialize)]
struct TraceOpRequest {
    a: ComplexCurve,
    b: Option<ComplexCurve>,
    #[serde(flatten)]
    op: TraceOp,
}

#[derive(Deserialize)]
struct AverageRequest {
    curves: Vec<ComplexCurve>,
    mode: AverageMode,
}

#[derive(Deserialize)]
struct LevelRequest {
    freqs_hz: Vec<f64>,
    mag_db: Vec<f64>,
    low_hz: f64,
    high_hz: f64,
    weighting: Option<LevelWeighting>,
}

#[derive(Deserialize)]
struct RolloffRequest {
    freqs_hz: Vec<f64>,
    mag_db: Vec<f64>,
    ref_low_hz: f64,
    ref_high_hz: f64,
    search_low_hz: f64,
    search_high_hz: f64,
    threshold_db: f64,
}

#[derive(Deserialize)]
struct TargetCurveRequest {
    text: Option<String>,
    points: Option<Vec<(f64, f64)>>,
    freqs_hz: Vec<f64>,
}

#[derive(Deserialize)]
struct SoftLimitRequest {
    freqs_hz: Vec<f64>,
    values_db: Vec<f64>,
    min_db: f64,
    max_db: f64,
    width_octaves: Option<f64>,
}

#[derive(Deserialize)]
struct XoSumRequest {
    freqs_hz: Vec<f64>,
    speaker: ComplexCurve,
    sub: ComplexCurve,
    xo_hz: f64,
    shape: Option<CrossoverShape>,
    hp_order: Option<usize>,
    lp_order: Option<usize>,
    sub_delay_ms: f64,
    invert_sub: bool,
    sample_rate: Option<f64>,
}

#[derive(Deserialize)]
struct AlignSearchRequest {
    freqs_hz: Vec<f64>,
    reference: ComplexCurve,
    candidate: ComplexCurve,
    low_hz: f64,
    high_hz: f64,
    min_delay_ms: f64,
    max_delay_ms: f64,
    step_ms: Option<f64>,
    allow_invert: Option<bool>,
}

fn parse_bank_kind(kind: &str) -> Result<BankKind, String> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "satellite" | "sat" | "speaker" => Ok(BankKind::Satellite),
        "subwoofer" | "sub" | "sw" => Ok(BankKind::Subwoofer),
        other => Err(format!("unknown XT32 bank kind {other:?} (expected 'satellite' or 'subwoofer')")),
    }
}

#[derive(Deserialize)]
struct ResampleFirRequest {
    samples: Vec<f32>,
    from_rate: u32,
    to_rate: u32,
}

#[derive(Deserialize)]
struct Xt32DecomposeRequest {
    samples: Vec<f32>,
    kind: String,
    rate: Option<u32>,
}

#[derive(Deserialize)]
struct Xt32ReconstructRequest {
    kind: String,
    rate: Option<u32>,
    bands: Option<[Vec<f32>; 4]>,
    flat: Option<Vec<f32>>,
    wire: Option<Vec<f32>>,
}

#[derive(Deserialize)]
struct DiracDecomposeRequest {
    samples: Vec<f32>,
    diagonal: Option<bool>,
}

#[derive(Deserialize)]
struct DiracLayerInput {
    #[serde(default)]
    taps: Vec<f32>,
    bulk_delay: Option<u32>,
}

#[derive(Deserialize)]
struct DiracReconstructRequest {
    layers: Vec<DiracLayerInput>,
}

#[derive(Deserialize)]
struct SimpleIrRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    out_id: Option<String>,
}

#[derive(Deserialize)]
struct IrWithRateRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
}

#[derive(Deserialize)]
struct OffsetTimeZeroRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    new_zero_index: isize,
    out_id: Option<String>,
}

#[derive(Deserialize)]
struct AddSplOffsetRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    offset_db: f64,
    out_id: Option<String>,
}

#[derive(Deserialize)]
struct FdwRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    cycles: f64,
    freqs_hz: Vec<f64>,
    window_kind: Option<WindowKind>,
    ref_index: Option<usize>,
}

#[derive(Deserialize)]
struct SynthesizeFirRequest {
    freqs_hz: Vec<f64>,
    mag_db: Vec<f64>,
    phase_deg: Option<Vec<f64>>,
    sample_rate: Option<f64>,
    taps: usize,
    mode: Option<FirPhaseMode>,
    window: Option<WindowKind>,
    out_id: Option<String>,
}

#[derive(Deserialize)]
struct ConvolveRequest {
    a: Option<Vec<f64>>,
    a_id: Option<String>,
    b: Option<Vec<f64>>,
    b_id: Option<String>,
    sample_rate: Option<f64>,
    mode: Option<ConvolveMode>,
    out_id: Option<String>,
}

#[derive(Deserialize)]
struct DeconvolveRequest {
    signal: Option<Vec<f64>>,
    signal_id: Option<String>,
    reference: Option<Vec<f64>>,
    reference_id: Option<String>,
    sample_rate: Option<f64>,
    reg_db: Option<f64>,
    fft_len: Option<usize>,
    out_id: Option<String>,
}

#[derive(Deserialize)]
struct CrossCorrelateRequest {
    a: Option<Vec<f64>>,
    a_id: Option<String>,
    b: Option<Vec<f64>>,
    b_id: Option<String>,
    sample_rate: Option<f64>,
    max_lag_samples: Option<usize>,
}

#[derive(Deserialize)]
struct StepResponseRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    normalize: Option<bool>,
}

#[derive(Deserialize)]
struct UnwrapPhaseRequest {
    phase_deg: Vec<f64>,
}

#[derive(Deserialize)]
struct GroupDelayRequest {
    freqs_hz: Vec<f64>,
    phase_deg: Vec<f64>,
}

#[derive(Deserialize)]
struct WaterfallRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    slice_times_ms: Vec<f64>,
    window_ms: Option<f64>,
    freqs_hz: Vec<f64>,
}

#[derive(Deserialize)]
struct ApplyCalibrationRequest {
    freqs_hz: Vec<f64>,
    curve: ComplexCurve,
    cal_freqs_hz: Option<Vec<f64>>,
    cal_db: Option<Vec<f64>>,
    cal_phase_deg: Option<Vec<f64>>,
    cal_text: Option<String>,
    invert: Option<bool>,
}

#[derive(Deserialize)]
struct OptimizeBiquadsRequest {
    freqs_hz: Vec<f64>,
    measured_db: Vec<f64>,
    target_db: Vec<f64>,
    initial_filters: Vec<FilterKind>,
    bounds: Vec<BiquadBounds>,
    weights: Option<Vec<f64>>,
    sample_rate: Option<f64>,
    max_iters: Option<usize>,
}

#[derive(Deserialize)]
struct PchipInterpRequest {
    freqs_hz: Vec<f64>,
    values: Vec<f64>,
    query_freqs_hz: Vec<f64>,
}

#[derive(Deserialize)]
struct ExcessGroupDelayRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    fft_len: Option<usize>,
    freqs_hz: Vec<f64>,
}

#[derive(Deserialize)]
struct WaveletSpectrogramRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    freqs_hz: Vec<f64>,
    times_ms: Vec<f64>,
    cycles: Option<f64>,
}

#[derive(Deserialize)]
struct BandDecayRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    bands_hz: Option<Vec<f64>>,
    octave_fraction: Option<f64>,
}

#[derive(Deserialize)]
struct CoherenceRequest {
    input: Option<Vec<f64>>,
    input_id: Option<String>,
    output: Option<Vec<f64>>,
    output_id: Option<String>,
    sample_rate: Option<f64>,
    fft_len: Option<usize>,
    hop_samples: Option<usize>,
}

#[derive(Deserialize)]
struct SweepHarmonicsRequest {
    ir: Option<Vec<f64>>,
    ir_id: Option<String>,
    sample_rate: Option<f64>,
    sweep_start_hz: f64,
    sweep_end_hz: f64,
    sweep_duration_s: f64,
    max_harmonic: Option<usize>,
    freqs_hz: Vec<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsp_runtime_stores_ir_and_runs_biquad_and_fft() {
        let rt = DspRuntime::new();
        let mut ir = vec![0.0; 1024];
        ir[0] = 1.0;

        let stored = rt
            .dispatch("workspace.put_ir", json!({ "id": "unit", "sample_rate": 48000.0, "samples": ir }))
            .unwrap();
        assert_eq!(stored["id"], "unit");

        let fft = rt
            .dispatch("fft", json!({ "ir_id": "unit", "fft_len": 1024, "log_grid": [20.0, 20000.0, 12.0] }))
            .unwrap();
        assert!(fft["mag_db"][0].as_f64().unwrap().abs() < 1e-9);

        let eq = rt
            .dispatch(
                "biquad_response",
                json!({
                    "filters": [{ "type": "peaking", "freq_hz": 1000.0, "q": 2.0, "gain_db": -6.0 }],
                    "freqs_hz": [1000.0],
                    "sample_rate": 48000.0
                }),
            )
            .unwrap();
        assert!((eq["mag_db"][0].as_f64().unwrap() - (-6.0)).abs() < 1e-6);
    }

    #[test]
    fn load_measurement_set_populates_workspace_and_current_metadata() {
        use avrcal_measurement::Response;
        use avrcal_measurement::manifest::{Manifest, Mic, Receiver, Scale};

        let rt = DspRuntime::new();
        let manifest = Manifest::new(
            Receiver { model: Some("AVR-X3800H".into()), host: None, firmware: None },
            Mic::Umik { serial: None, sens_factor_db: None, cal_file: None, cal_file_sha256: None, correction_applied: false },
            48000,
            Scale { factor: 1.0, basis: "unit".into() },
        );
        let mut set = MeasurementSet::new(manifest);
        set.responses.push(Response { position: 0, channel: "FL".into(), reference_index: 12, samples: vec![0.0, 1.0, 0.0, 0.0] });
        set.responses.push(Response { position: 0, channel: "SW1".into(), reference_index: 12, samples: vec![0.0, 0.5, 0.25, 0.0] });

        let meta = rt.load_measurement_set(&set, "CoreELEC");
        assert_eq!(meta.channels, vec!["FL", "SW1"]);
        assert_eq!(meta.responses.len(), 2);

        let cur = rt.dispatch("measurement.current", json!({})).unwrap();
        assert_eq!(cur["title"], "CoreELEC");
        assert_eq!(cur["responses"][0]["ir_id"], "pos0/FL");

        let ir = rt.dispatch("workspace.get_ir", json!({ "id": "pos0/SW1" })).unwrap();
        assert_eq!(ir["samples"][1], 0.5);

        // Side-by-side prefixed load (e.g. validation set loaded alongside raw)
        let mut val_set = set.clone();
        val_set.manifest.role = avrcal_measurement::MeasurementRole::Validation;
        let val_meta = rt.load_measurement_set_with_options(
            &val_set,
            "Slot 2 Check",
            Some("val-1".into()),
            "val/",
            false,
        );
        assert_eq!(val_meta.role, avrcal_measurement::MeasurementRole::Validation);
        assert_eq!(val_meta.responses[0].ir_id, "val/pos0/FL");
        assert!(rt.get_stored_ir("val/pos0/FL").is_some());
        // Active measurement stayed unchanged when set_active=false
        let cur_after = rt.dispatch("measurement.current", json!({})).unwrap();
        assert_eq!(cur_after["title"], "CoreELEC");
    }

    #[test]
    fn dsp_runtime_exposes_hardware_multirate_packing_primitives() {
        let rt = DspRuntime::new();
        let mut ir = vec![0.0f32; 512];
        ir[0] = 1.0;

        let res = rt
            .dispatch("resample_fir", json!({ "samples": ir, "from_rate": 48000, "to_rate": 32000 }))
            .unwrap();
        let r_samples = res["samples"].as_array().unwrap();
        assert!(!r_samples.is_empty());
        assert!((r_samples[0].as_f64().unwrap() - 1.0).abs() < 1e-4);

        let dec = rt
            .dispatch("xt32_decompose", json!({ "samples": ir, "kind": "satellite", "rate": 48000 }))
            .unwrap();
        assert_eq!(dec["wire"].as_array().unwrap().len(), 1024);

        let rec = rt
            .dispatch("xt32_reconstruct", json!({ "wire": dec["wire"], "kind": "satellite", "rate": 48000 }))
            .unwrap();
        let rec_sum: f64 = rec["samples"].as_array().unwrap().iter().filter_map(Value::as_f64).sum();
        assert!((rec_sum - 1.0).abs() < 0.01);

        let d_cell = rt
            .dispatch("dirac_decompose", json!({ "samples": ir, "diagonal": true }))
            .unwrap();
        let d_rec = rt
            .dispatch("dirac_reconstruct", json!({ "layers": d_cell["layers"] }))
            .unwrap();
        assert!((d_rec["samples"][0].as_f64().unwrap() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn dsp_runtime_acoustic_building_blocks_roundtrip() {
        let rt = DspRuntime::new();
        let grid = rt.dispatch("log_grid", json!({ "start_hz": 20.0, "end_hz": 20000.0, "ppo": 24.0 })).unwrap();
        let freqs = grid["freqs_hz"].clone();
        let n = freqs.as_array().unwrap().len();
        let flat_db = vec![0.0; n];
        let flat_ph = vec![0.0; n];

        // Calibration application (+3 dB flat cal)
        let cal = rt
            .dispatch(
                "apply_calibration",
                json!({
                    "freqs_hz": freqs,
                    "curve": { "mag_db": flat_db, "phase_deg": flat_ph },
                    "cal_text": "20 3.0\n20000 3.0",
                    "invert": false
                }),
            )
            .unwrap();
        assert!((cal["mag_db"][0].as_f64().unwrap() - 3.0).abs() < 1e-9);

        // Unary 1 / A regularized inverse
        let inv = rt.dispatch("trace_op", json!({ "a": cal, "op": "one_over_a", "reg_db": -80.0 })).unwrap();
        assert!((inv["mag_db"][0].as_f64().unwrap() - (-3.0)).abs() < 1e-4);

        // Synthesize FIR -> convolve with unit impulse -> FDW / ETC / step / cross-correlate
        let fir = rt
            .dispatch(
                "synthesize_fir",
                json!({ "freqs_hz": freqs, "mag_db": inv["mag_db"], "sample_rate": 48000.0, "taps": 512, "mode": "min_phase" }),
            )
            .unwrap();
        assert_eq!(fir["samples"].as_array().unwrap().len(), 512);

        let mut delta = vec![0.0; 512];
        delta[0] = 1.0;
        let conv = rt.dispatch("convolve", json!({ "a": delta, "b": fir["samples"], "mode": "causal" })).unwrap();
        let xc = rt.dispatch("cross_correlate", json!({ "a": fir["samples"], "b": conv["samples"], "sample_rate": 48000.0 })).unwrap();
        assert_eq!(xc["lag_samples"].as_i64().unwrap(), 0);

        let etc = rt.dispatch("etc", json!({ "ir": fir["samples"] })).unwrap();
        assert_eq!(etc["etc_db"].as_array().unwrap().len(), 512);

        let step = rt.dispatch("step_response", json!({ "ir": delta })).unwrap();
        assert!((step["samples"][10].as_f64().unwrap() - 1.0).abs() < 1e-12);

        // Zero-copy workspace chaining with `out_id`
        rt.dispatch("workspace.put_ir", json!({ "id": "src", "sample_rate": 48000.0, "samples": delta })).unwrap();
        let w = rt
            .dispatch("ir_window", json!({ "ir_id": "src", "left_ms": 5.0, "right_ms": 5.0, "out_id": "win" }))
            .unwrap();
        assert_eq!(w["ir_id"], "win");
        assert!(w.get("samples").is_none());
        let inv_ir = rt.dispatch("invert_polarity", json!({ "ir_id": "win", "out_id": "inv" })).unwrap();
        assert_eq!(inv_ir["ir_id"], "inv");
        let got = rt.dispatch("workspace.get_ir", json!({ "id": "inv" })).unwrap();
        assert!((got["samples"][0].as_f64().unwrap() - (-1.0)).abs() < 1e-12);
    }
}
