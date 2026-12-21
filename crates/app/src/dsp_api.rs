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
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct StoredIr {
    pub id: String,
    pub label: Option<String>,
    pub sample_rate: f64,
    pub samples: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct StoredIrSummary {
    pub id: String,
    pub label: Option<String>,
    pub sample_rate: f64,
    pub length: usize,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct ActiveMeasurementResponse {
    pub position: u32,
    pub channel: String,
    pub reference_index: usize,
    pub ir_id: String,
    pub length: usize,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct ActiveMeasurementMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub title: String,
    pub prefix: String,
    pub sample_rate: u32,
    pub channels: Vec<String>,
    pub positions: Vec<u32>,
    pub responses: Vec<ActiveMeasurementResponse>,
    #[ts(type = "number")]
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
            "info" => to_json(ImpulseInfo {
                product: "impulse".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                sdk_api: crate::forge::SDK_API_VERSION,
                capabilities: vec![
                    "dsp".into(),
                    "measurements".into(),
                    "calibrations".into(),
                    "storage".into(),
                    "files".into(),
                    "upload".into(),
                    "hardware".into(),
                    "session".into(),
                ],
                transport: "tauri-ipc".into(),
                dsp_endpoints: vec![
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
                    "dirac_decompose", "dirac_reconstruct",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
            }),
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
                to_json(RemovedReply { removed })
            }
            "workspace.get_ir" => {
                let req: DeleteIrRequest = from_json(payload)?;
                let map = self.workspace.read().unwrap();
                let ir = map.get(&req.id).ok_or_else(|| format!("unknown workspace ir_id: {:?}", req.id))?;
                to_json(ir)
            }
            "measurement.current" => {
                let active = self.active_measurement.read().unwrap().clone();
                to_json(active)
            }
            "log_grid" => {
                let req: LogGridRequest = from_json(payload)?;
                let freqs_hz = log_frequency_grid(req.start_hz, req.end_hz, req.ppo).map_err(|e| e.to_string())?;
                to_json(LogGridReply { freqs_hz })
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
                    to_json(IrWindowReply::Stored(IrWindowStoredResponse {
                        ir_id: stored.id,
                        length: stored.length,
                        sample_rate: stored.sample_rate,
                        peak_index: pk,
                        interpolated_peak: interp_pk,
                        first_peak_index: first_pk,
                    }))
                } else {
                    to_json(IrWindowReply::Inline(IrWindowResponse {
                        samples: windowed,
                        peak_index: pk,
                        interpolated_peak: interp_pk,
                        first_peak_index: first_pk,
                    }))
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
                    to_json(SmoothReply { mag_db, phase_deg: Some(phase_deg) })
                } else {
                    let mag_db =
                        smooth_magnitude_db(&req.freqs_hz, &req.mag_db, req.smoothing).map_err(|e| e.to_string())?;
                    to_json(SmoothReply { mag_db, phase_deg: None })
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
                to_json(LevelReply { level_db })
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
                to_json(TargetCurveReply { points: pts, target_db })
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
                to_json(SoftLimitReply { values_db: limited })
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
                to_json(ResampleFirReply { samples, rate: req.to_rate })
            }
            "xt32_decompose" => {
                let req: Xt32DecomposeRequest = from_json(payload)?;
                let kind = parse_bank_kind(&req.kind)?;
                let rate = req.rate.unwrap_or(48000);
                let bank = decompose_xt32_bank(&req.samples, kind, rate)?;
                let cmd_id = if kind == BankKind::Subwoofer { "SW1" } else { "FL" };
                let wire = WireFilter::from_bank(&bank, cmd_id, Mode::Audyssey).map_err(|e| e.to_string())?;
                to_json(Xt32DecomposeReply {
                    kind: req.kind,
                    rate,
                    bands: bank.bands().clone(),
                    flat: bank.to_flat(),
                    wire: wire.taps().to_vec(),
                })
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
                to_json(Xt32ReconstructReply { samples, rate })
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
                to_json(SamplesReply { samples: step })
            }
            "etc" => {
                let req: SimpleIrRequest = from_json(payload)?;
                let (samples, _) = self.resolve_ir(req.ir, req.ir_id.as_deref(), None)?;
                let db = etc_db(&samples).map_err(|e| e.to_string())?;
                to_json(EtcReply { etc_db: db })
            }
            "schroeder_edc" => {
                let req: IrWithRateRequest = from_json(payload)?;
                let (samples, fs) = self.resolve_ir(req.ir, req.ir_id.as_deref(), req.sample_rate)?;
                let dec = schroeder_edc(&samples, fs).map_err(|e| e.to_string())?;
                to_json(dec)
            }
            "unwrap_phase" => {
                let req: UnwrapPhaseRequest = from_json(payload)?;
                to_json(PhaseReply { phase_deg: unwrap_phase_deg(&req.phase_deg) })
            }
            "group_delay" => {
                let req: GroupDelayRequest = from_json(payload)?;
                let gd = group_delay_ms(&req.freqs_hz, &req.phase_deg).map_err(|e| e.to_string())?;
                to_json(GroupDelayReply { group_delay_ms: gd })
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
                to_json(PchipInterpReply { values })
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
                to_json(BandDecayReply { bands: res })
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
                to_json(DiracReconstructReply { samples })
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
            to_json(IrOutputReply::Stored(StoredIrRefReply {
                ir_id: stored.id,
                length: stored.length,
                sample_rate: stored.sample_rate,
            }))
        } else {
            to_json(IrOutputReply::Inline(SamplesReply { samples }))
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

#[derive(Serialize, ts_rs::TS)]
pub struct ImpulseInfo {
    pub product: String,
    pub version: String,
    pub sdk_api: u32,
    pub capabilities: Vec<String>,
    pub transport: String,
    pub dsp_endpoints: Vec<String>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct RemovedReply {
    pub removed: bool,
}

#[derive(Serialize, ts_rs::TS)]
pub struct LogGridReply {
    pub freqs_hz: Vec<f64>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct IrWindowStoredResponse {
    pub ir_id: String,
    pub length: usize,
    pub sample_rate: f64,
    pub peak_index: usize,
    pub interpolated_peak: f64,
    pub first_peak_index: usize,
}

#[derive(Serialize, ts_rs::TS)]
#[serde(untagged)]
pub enum IrWindowReply {
    Inline(IrWindowResponse),
    Stored(IrWindowStoredResponse),
}

#[derive(Serialize, ts_rs::TS)]
pub struct SamplesReply {
    pub samples: Vec<f64>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct StoredIrRefReply {
    pub ir_id: String,
    pub length: usize,
    pub sample_rate: f64,
}

#[derive(Serialize, ts_rs::TS)]
#[serde(untagged)]
pub enum IrOutputReply {
    Inline(SamplesReply),
    Stored(StoredIrRefReply),
}

#[derive(Serialize, ts_rs::TS)]
pub struct SmoothReply {
    pub mag_db: Vec<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub phase_deg: Option<Vec<f64>>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct LevelReply {
    pub level_db: f64,
}

#[derive(Serialize, ts_rs::TS)]
pub struct TargetCurveReply {
    pub points: Vec<(f64, f64)>,
    pub target_db: Vec<f64>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct SoftLimitReply {
    pub values_db: Vec<f64>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct ResampleFirReply {
    pub samples: Vec<f32>,
    pub rate: u32,
}

#[derive(Serialize, ts_rs::TS)]
pub struct Xt32DecomposeReply {
    pub kind: String,
    pub rate: u32,
    pub bands: [Vec<f32>; 4],
    pub flat: Vec<f32>,
    pub wire: Vec<f32>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct Xt32ReconstructReply {
    pub samples: Vec<f32>,
    pub rate: u32,
}

#[derive(Serialize, ts_rs::TS)]
pub struct DiracReconstructReply {
    pub samples: Vec<f32>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct EtcReply {
    pub etc_db: Vec<f64>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct PhaseReply {
    pub phase_deg: Vec<f64>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct GroupDelayReply {
    pub group_delay_ms: Vec<f64>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct PchipInterpReply {
    pub values: Vec<f64>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct BandDecayReply {
    pub bands: Vec<avrcal_dsp::diagnostics::BandDecayEntry>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct PutIrRequest {
    #[ts(optional)]
    pub id: Option<String>,
    #[ts(optional)]
    pub label: Option<String>,
    pub sample_rate: f64,
    pub samples: Vec<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct DeleteIrRequest {
    pub id: String,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct LogGridRequest {
    pub start_hz: f64,
    pub end_hz: f64,
    pub ppo: f64,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct FftRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    #[ts(optional)]
    pub fft_len: Option<usize>,
    #[ts(optional)]
    pub log_grid: Option<(f64, f64, f64)>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct IrWindowRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    pub left_ms: f64,
    pub right_ms: f64,
    #[ts(optional)]
    pub left_kind: Option<WindowKind>,
    #[ts(optional)]
    pub right_kind: Option<WindowKind>,
    #[ts(optional)]
    pub ref_index: Option<usize>,
    #[ts(optional)]
    pub out_id: Option<String>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct IrWindowResponse {
    pub samples: Vec<f64>,
    pub peak_index: usize,
    pub interpolated_peak: f64,
    pub first_peak_index: usize,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct FractionalDelayRequest {
    #[ts(optional)]
    pub samples: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    pub delay_samples: f64,
    #[ts(optional)]
    pub out_id: Option<String>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct SmoothRequest {
    pub freqs_hz: Vec<f64>,
    pub mag_db: Vec<f64>,
    #[ts(optional)]
    pub phase_deg: Option<Vec<f64>>,
    pub smoothing: SmoothingKind,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct MinPhaseRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    #[ts(optional)]
    pub fft_len: Option<usize>,
    #[ts(optional)]
    pub log_grid: Option<(f64, f64, f64)>,
    #[ts(optional)]
    pub include_impulse: Option<bool>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct MinPhaseResponse {
    #[serde(flatten)]
    pub decomposition: PhaseDecomposition,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub min_phase_ir: Option<Vec<f64>>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct BiquadResponseRequest {
    pub filters: Vec<FilterKind>,
    pub freqs_hz: Vec<f64>,
    pub sample_rate: f64,
}

#[derive(Serialize, ts_rs::TS)]
pub struct BiquadResponseReply {
    pub sections: Vec<BiquadCoeffs>,
    pub mag_db: Vec<f64>,
    pub phase_deg: Vec<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct CrossoverRequest {
    pub shape: CrossoverShape,
    pub is_highpass: bool,
    pub order: usize,
    pub freq_hz: f64,
    pub freqs_hz: Vec<f64>,
    pub sample_rate: f64,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct FilterSamplesRequest {
    #[ts(optional)]
    pub samples: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    pub sections: Vec<BiquadCoeffs>,
    #[ts(optional)]
    pub out_id: Option<String>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct TraceOpRequest {
    pub a: ComplexCurve,
    #[ts(optional)]
    pub b: Option<ComplexCurve>,
    #[serde(flatten)]
    pub op: TraceOp,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct AverageRequest {
    pub curves: Vec<ComplexCurve>,
    pub mode: AverageMode,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct LevelRequest {
    pub freqs_hz: Vec<f64>,
    pub mag_db: Vec<f64>,
    pub low_hz: f64,
    pub high_hz: f64,
    #[ts(optional)]
    pub weighting: Option<LevelWeighting>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct RolloffRequest {
    pub freqs_hz: Vec<f64>,
    pub mag_db: Vec<f64>,
    pub ref_low_hz: f64,
    pub ref_high_hz: f64,
    pub search_low_hz: f64,
    pub search_high_hz: f64,
    pub threshold_db: f64,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct TargetCurveRequest {
    #[ts(optional)]
    pub text: Option<String>,
    #[ts(optional)]
    pub points: Option<Vec<(f64, f64)>>,
    pub freqs_hz: Vec<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct SoftLimitRequest {
    pub freqs_hz: Vec<f64>,
    pub values_db: Vec<f64>,
    pub min_db: f64,
    pub max_db: f64,
    #[ts(optional)]
    pub width_octaves: Option<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct XoSumRequest {
    pub freqs_hz: Vec<f64>,
    pub speaker: ComplexCurve,
    pub sub: ComplexCurve,
    pub xo_hz: f64,
    #[ts(optional)]
    pub shape: Option<CrossoverShape>,
    #[ts(optional)]
    pub hp_order: Option<usize>,
    #[ts(optional)]
    pub lp_order: Option<usize>,
    pub sub_delay_ms: f64,
    pub invert_sub: bool,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct AlignSearchRequest {
    pub freqs_hz: Vec<f64>,
    pub reference: ComplexCurve,
    pub candidate: ComplexCurve,
    pub low_hz: f64,
    pub high_hz: f64,
    pub min_delay_ms: f64,
    pub max_delay_ms: f64,
    #[ts(optional)]
    pub step_ms: Option<f64>,
    #[ts(optional)]
    pub allow_invert: Option<bool>,
}

fn parse_bank_kind(kind: &str) -> Result<BankKind, String> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "satellite" | "sat" | "speaker" => Ok(BankKind::Satellite),
        "subwoofer" | "sub" | "sw" => Ok(BankKind::Subwoofer),
        other => Err(format!("unknown XT32 bank kind {other:?} (expected 'satellite' or 'subwoofer')")),
    }
}

#[derive(Deserialize, ts_rs::TS)]
pub struct ResampleFirRequest {
    pub samples: Vec<f32>,
    pub from_rate: u32,
    pub to_rate: u32,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct Xt32DecomposeRequest {
    pub samples: Vec<f32>,
    pub kind: String,
    #[ts(optional)]
    pub rate: Option<u32>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct Xt32ReconstructRequest {
    pub kind: String,
    #[ts(optional)]
    pub rate: Option<u32>,
    #[ts(optional)]
    pub bands: Option<[Vec<f32>; 4]>,
    #[ts(optional)]
    pub flat: Option<Vec<f32>>,
    #[ts(optional)]
    pub wire: Option<Vec<f32>>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct DiracDecomposeRequest {
    pub samples: Vec<f32>,
    #[ts(optional)]
    pub diagonal: Option<bool>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct DiracLayerInput {
    #[serde(default)]
    pub taps: Vec<f32>,
    #[ts(optional)]
    pub bulk_delay: Option<u32>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct DiracReconstructRequest {
    pub layers: Vec<DiracLayerInput>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct SimpleIrRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    #[ts(optional)]
    pub out_id: Option<String>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct IrWithRateRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct OffsetTimeZeroRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    pub new_zero_index: isize,
    #[ts(optional)]
    pub out_id: Option<String>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct AddSplOffsetRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    pub offset_db: f64,
    #[ts(optional)]
    pub out_id: Option<String>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct FdwRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    pub cycles: f64,
    pub freqs_hz: Vec<f64>,
    #[ts(optional)]
    pub window_kind: Option<WindowKind>,
    #[ts(optional)]
    pub ref_index: Option<usize>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct SynthesizeFirRequest {
    pub freqs_hz: Vec<f64>,
    pub mag_db: Vec<f64>,
    #[ts(optional)]
    pub phase_deg: Option<Vec<f64>>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    pub taps: usize,
    #[ts(optional)]
    pub mode: Option<FirPhaseMode>,
    #[ts(optional)]
    pub window: Option<WindowKind>,
    #[ts(optional)]
    pub out_id: Option<String>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct ConvolveRequest {
    #[ts(optional)]
    pub a: Option<Vec<f64>>,
    #[ts(optional)]
    pub a_id: Option<String>,
    #[ts(optional)]
    pub b: Option<Vec<f64>>,
    #[ts(optional)]
    pub b_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    #[ts(optional)]
    pub mode: Option<ConvolveMode>,
    #[ts(optional)]
    pub out_id: Option<String>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct DeconvolveRequest {
    #[ts(optional)]
    pub signal: Option<Vec<f64>>,
    #[ts(optional)]
    pub signal_id: Option<String>,
    #[ts(optional)]
    pub reference: Option<Vec<f64>>,
    #[ts(optional)]
    pub reference_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    #[ts(optional)]
    pub reg_db: Option<f64>,
    #[ts(optional)]
    pub fft_len: Option<usize>,
    #[ts(optional)]
    pub out_id: Option<String>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct CrossCorrelateRequest {
    #[ts(optional)]
    pub a: Option<Vec<f64>>,
    #[ts(optional)]
    pub a_id: Option<String>,
    #[ts(optional)]
    pub b: Option<Vec<f64>>,
    #[ts(optional)]
    pub b_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    #[ts(optional)]
    pub max_lag_samples: Option<usize>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct StepResponseRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub normalize: Option<bool>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct UnwrapPhaseRequest {
    pub phase_deg: Vec<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct GroupDelayRequest {
    pub freqs_hz: Vec<f64>,
    pub phase_deg: Vec<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct WaterfallRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    pub slice_times_ms: Vec<f64>,
    #[ts(optional)]
    pub window_ms: Option<f64>,
    pub freqs_hz: Vec<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct ApplyCalibrationRequest {
    pub freqs_hz: Vec<f64>,
    pub curve: ComplexCurve,
    #[ts(optional)]
    pub cal_freqs_hz: Option<Vec<f64>>,
    #[ts(optional)]
    pub cal_db: Option<Vec<f64>>,
    #[ts(optional)]
    pub cal_phase_deg: Option<Vec<f64>>,
    #[ts(optional)]
    pub cal_text: Option<String>,
    #[ts(optional)]
    pub invert: Option<bool>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct OptimizeBiquadsRequest {
    pub freqs_hz: Vec<f64>,
    pub measured_db: Vec<f64>,
    pub target_db: Vec<f64>,
    pub initial_filters: Vec<FilterKind>,
    pub bounds: Vec<BiquadBounds>,
    #[ts(optional)]
    pub weights: Option<Vec<f64>>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    #[ts(optional)]
    pub max_iters: Option<usize>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct PchipInterpRequest {
    pub freqs_hz: Vec<f64>,
    pub values: Vec<f64>,
    pub query_freqs_hz: Vec<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct ExcessGroupDelayRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    #[ts(optional)]
    pub fft_len: Option<usize>,
    pub freqs_hz: Vec<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct WaveletSpectrogramRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    pub freqs_hz: Vec<f64>,
    pub times_ms: Vec<f64>,
    #[ts(optional)]
    pub cycles: Option<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct BandDecayRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    #[ts(optional)]
    pub bands_hz: Option<Vec<f64>>,
    #[ts(optional)]
    pub octave_fraction: Option<f64>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct CoherenceRequest {
    #[ts(optional)]
    pub input: Option<Vec<f64>>,
    #[ts(optional)]
    pub input_id: Option<String>,
    #[ts(optional)]
    pub output: Option<Vec<f64>>,
    #[ts(optional)]
    pub output_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    #[ts(optional)]
    pub fft_len: Option<usize>,
    #[ts(optional)]
    pub hop_samples: Option<usize>,
}

#[derive(Deserialize, ts_rs::TS)]
pub struct SweepHarmonicsRequest {
    #[ts(optional)]
    pub ir: Option<Vec<f64>>,
    #[ts(optional)]
    pub ir_id: Option<String>,
    #[ts(optional)]
    pub sample_rate: Option<f64>,
    pub sweep_start_hz: f64,
    pub sweep_end_hz: f64,
    pub sweep_duration_s: f64,
    #[ts(optional)]
    pub max_harmonic: Option<usize>,
    pub freqs_hz: Vec<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
