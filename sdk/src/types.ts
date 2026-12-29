// AUTO-GENERATED from Rust types via `ts-rs` — DO NOT EDIT BY HAND.
// Regenerate with: UPDATE_SDK_TYPES=1 cargo test -p avrcal-app sdk_types_match_rust

export type JsonValue =
  | number
  | string
  | boolean
  | Array<JsonValue>
  | { [key in string]?: JsonValue }
  | null;

// --- Core DSP Types ---
export type FrequencyResponse = { freqs_hz: Array<number>, mag_db: Array<number>, phase_deg: Array<number>, };
export type WindowKind = "rectangular" | "hann" | "blackman" | "tukey25";
export type IrWindowConfig = { left_ms: number, right_ms: number, left_kind: WindowKind, right_kind: WindowKind, 
/**
 * Optional reference index; defaults to `peak_index(ir)`.
 */
ref_index: number | null, };
export type PhaseDecomposition = { freqs_hz: Array<number>, mag_db: Array<number>, total_phase_deg: Array<number>, min_phase_deg: Array<number>, excess_phase_deg: Array<number>, };
export type SmoothingKind = { "kind": "none" } | { "kind": "octave", fraction: number, } | { "kind": "variable" } | { "kind": "psychoacoustic" };
export type BiquadCoeffs = { b0: number, b1: number, b2: number, a1: number, a2: number, };
export type FilterKind = { "type": "peaking", freq_hz: number, q: number, gain_db: number, } | { "type": "low_shelf", freq_hz: number, q: number, gain_db: number, } | { "type": "high_shelf", freq_hz: number, q: number, gain_db: number, } | { "type": "low_pass", freq_hz: number, q: number, } | { "type": "high_pass", freq_hz: number, q: number, } | { "type": "band_pass", freq_hz: number, q: number, } | { "type": "notch", freq_hz: number, q: number, } | { "type": "all_pass", freq_hz: number, q: number, };
export type CrossoverShape = "butterworth" | "linkwitz_riley";
export type BiquadBounds = { min_freq_hz: number, max_freq_hz: number, min_q: number, max_q: number, min_gain_db: number, max_gain_db: number, };
export type OptimizeBiquadsResult = { filters: Array<FilterKind>, sections: Array<BiquadCoeffs>, eq_mag_db: Array<number>, residual_rms_db: number, iterations: number, };
export type ComplexCurve = { mag_db: Array<number>, phase_deg: Array<number>, };
export type TraceOp = { "op": "add" } | { "op": "sub" } | { "op": "mul" } | { "op": "div", reg_db?: number, } | { "op": "abs_mul" } | { "op": "abs_div" } | { "op": "db_add" } | { "op": "db_sub" } | { "op": "min" } | { "op": "max" } | { "op": "one_over_a", reg_db?: number, };
export type AverageMode = "rms_power" | "rms_magnitude" | "vector" | "db_mean" | "min" | "max";
export type LevelWeighting = "flat" | "a_weight" | "c_weight" | "pink";
export type RolloffEdges = { reference_db: number, low_hz: number, high_hz: number, };
export type DelayPolarityResult = { delay_ms: number, inverted: boolean, mean_level_db: number, };
export type FirPhaseMode = "min_phase" | "linear_phase" | "complex";
export type ConvolveMode = "full" | "causal" | "same";
export type CrossCorrelationResult = { 
/**
 * Integer lag in samples where `b` best aligns with `a` (positive => `b` arrives later than `a`).
 */
lag_samples: number, 
/**
 * Parabolically interpolated sub-sample lag.
 */
interpolated_lag_samples: number, 
/**
 * Lag in milliseconds (`interpolated_lag_samples / sample_rate * 1000`).
 */
lag_ms: number, 
/**
 * Normalized peak correlation in `[-1.0, 1.0]`.
 */
normalized_peak: number, 
/**
 * Polarity of the best correlation (`1` = same, `-1` = inverted).
 */
polarity: number, };
export type SchroederDecay = { edc_db: Array<number>, edt_s: number | null, t20_s: number | null, t30_s: number | null, };
export type WaterfallResult = { freqs_hz: Array<number>, slice_times_ms: Array<number>, 
/**
 * `slices_db[slice_idx][freq_idx]` in dB.
 */
slices_db: Array<Array<number>>, };
export type ExcessGroupDelayResult = { freqs_hz: Array<number>, total_gd_ms: Array<number>, min_phase_gd_ms: Array<number>, excess_gd_ms: Array<number>, };
export type WaveletSpectrogramResult = { freqs_hz: Array<number>, times_ms: Array<number>, 
/**
 * `slices_db[time_idx][freq_idx]` normalized so the global peak is `0 dB`.
 */
slices_db: Array<Array<number>>, 
/**
 * Peak-energy arrival time (ms relative to IR peak) at each frequency.
 */
peak_time_ms: Array<number>, };
export type BandDecayEntry = { center_hz: number, edt_s: number | null, t20_s: number | null, t30_s: number | null, 
/**
 * Speech clarity `C50` (dB): `10 * log10(E[0..50ms] / E[50ms..end])`.
 */
c50_db: number, 
/**
 * Music clarity `C80` (dB): `10 * log10(E[0..80ms] / E[80ms..end])`.
 */
c80_db: number, 
/**
 * Definition `D50` (%): `100 * E[0..50ms] / E[0..end]`.
 */
d50_pct: number, 
/**
 * Estimated noise-floor truncation point (ms after peak).
 */
truncation_ms: number, };
export type CoherenceResult = { freqs_hz: Array<number>, h1_mag_db: Array<number>, h1_phase_deg: Array<number>, h2_mag_db: Array<number>, 
/**
 * Magnitude-squared coherence `|Sxy|^2 / (Sxx * Syy)` in `[0.0, 1.0]`.
 */
coherence: Array<number>, segments: number, };
export type SweepHarmonicsResult = { freqs_hz: Array<number>, 
/**
 * Fundamental magnitude in dB.
 */
fundamental_db: Array<number>, 
/**
 * Harmonic curves `[H2, H3, ...]` in dB evaluated at fundamental frequency `f` (measured at `k * f`).
 */
harmonics_db: Array<Array<number>>, 
/**
 * Total Harmonic Distortion in percent (`100 * sqrt(sum(|Hk|^2)) / |H1|`).
 */
thd_pct: Array<number>, };
export type LayerDesign = { taps: Array<number>, bulk_delay: number, };
export type CellDesign = { layers: [LayerDesign, LayerDesign, LayerDesign, LayerDesign], };

// --- Measurements, Session & Hardware Types ---
export type MeasurementRole = "unknown" | "raw" | "validation" | "reference" | "custom";
export type EqState = { 
/**
 * Active room correction system (`"off"`, `"audyssey"`, `"dirac"`, etc.).
 */
active_eq?: string | null, 
/**
 * Active receiver slot or speaker preset (e.g., `"Slot 2"`, `"Preset 1"`).
 */
slot_or_preset?: string | null, 
/**
 * Bass management state (`"bypassed"`, `"active"`, etc.).
 */
bass_management?: string | null, 
/**
 * Capture pipeline source (`"dirac_usb"`, `"audyssey_mic"`, `"coreelec_raw"`, `"coreelec_post_eq"`, `"app"`).
 */
source?: string | null, };
export type Receiver = { model: string | null, host: string | null, firmware: string | null, };
export type Mic = { "kind": "umik", serial: string | null, 
/**
 * Sensitivity factor from the cal file header (dB).
 */
sens_factor_db: number | null, 
/**
 * File name and SHA-256 of the calibration file, if one was used.
 */
cal_file: string | null, cal_file_sha256: string | null, 
/**
 * Whether the cal file's correction has been applied to the stored
 * responses (it is optional; uncorrected responses are still valid).
 */
correction_applied: boolean, } | { "kind": "audyssey", correction_applied: boolean, };
export type Scale = { 
/**
 * Factor applied to the raw deconvolved/received response to get the
 * stored samples; the same for every response in the set.
 */
factor: number, 
/**
 * How the factor was chosen (e.g. "1 / front-left reference peak").
 */
basis: string, };
export type ChannelStatus = { 
/**
 * Channel code ("FL", "C", "SW1", ...).
 */
id: string, 
/**
 * A response for this channel is in the set.
 */
measured: boolean, 
/**
 * What the source reported about it (e.g. the receiver's speaker-connect code).
 */
note: string | null, };
export type PositionReport = { 
/**
 * 0-based; 0 is the main listening position.
 */
position: number, channels: Array<ChannelStatus>, 
/**
 * Checks that failed but do not stop the measurement.
 */
warnings: Array<string>, 
/**
 * Why this position produced no usable responses.
 */
failed: string | null, 
/**
 * For sources that change receiver state: whether it was restored
 * (`None`: never changed).
 */
receiver_restored: boolean | null, 
/**
 * PC-side capture: the mic's peak during the sweeps (dBFS), to judge the
 * measurement volume. `None` when the receiver records.
 */
peak_dbfs: number | null, };
export type PositionState = "ok" | "warnings" | "failed";
export type PositionView = { position: number, state: PositionState, report: PositionReport, };
export type MiniDspLevelAdjustment = { unit_id: string, unit_name: string, 
/**
 * 0-based MiniDSP output index.
 */
output_index: number, 
/**
 * Channel label (e.g. `"SW1"`, `"SW2"`, `"FL_HF"`).
 */
label: string, 
/**
 * AVR source channel feeding this output (e.g. `"SW1"`, `"FL"`).
 */
source_channel: string, 
/**
 * Measured peak (dBFS) during the level probe.
 */
peak_dbfs: number, 
/**
 * Deviation (dB) relative to the main reference speaker (positive = louder than reference).
 */
deviation_db: number, 
/**
 * Output gain (dB) applied to this output on MiniDSP hardware (spare preset) or digitally.
 */
applied_gain_db: number, 
/**
 * True when `applied_gain_db` was written directly to the MiniDSP output.
 */
written_to_hardware: boolean, 
/**
 * 1-based MiniDSP preset slot when `written_to_hardware` is true.
 */
preset?: number | null, };
export type SessionView = { 
/**
 * "audyssey", "usb", or "coreelec"; `None` when no session is active.
 */
kind: string | null, receiver: string | null, 
/**
 * Channels known before measuring (Audyssey, CoreELEC); empty for USB.
 */
channels: Array<string>, positions: Array<PositionView>, next_position: number | null, can_finish: boolean, restore_blocked: boolean, 
/**
 * Why the source ended (cancel or error); its positions can still be saved.
 */
ended: string | null, 
/**
 * Positions may be measured: always for Audyssey and CoreELEC; after the
 * level check for the receiver-sweep USB mic.
 */
level_ready: boolean, 
/**
 * USB mic: the volume positions are measured at.
 */
level_db: number | null, 
/**
 * USB mic: per-speaker stimulus gains positions are measured with.
 */
stimulus_gains: Array<[number, number]>, 
/**
 * Audyssey mic: 1-based subwoofer indices supporting `START_LVLM` level matching.
 */
sub_channels: Array<number>, 
/**
 * Auto-saved session folder ID inside `sessions/` (e.g., `"session-1797800000"`).
 */
session_id?: string | null, 
/**
 * Per-output MiniDSP level deviations and applied gains from the level check.
 */
minidsp_levels?: Array<MiniDspLevelAdjustment>, };
export type PolarityInfo = { 
/**
 * Confidence in the primary LF/woofer polarity call (`0.0..=1.0`).
 * Calls below `0.35` are downgraded to `polarity = 0` (`~ Uncertain`).
 */
confidence: number, 
/**
 * Human-readable description of the primary passband used (e.g. `"Woofer 120–260 Hz"`).
 */
band_label: string, 
/**
 * Detected LF/woofer causal onset offset relative to broadband peak (ms).
 */
onset_ms: number, 
/**
 * Midrange band (`700–2500 Hz`) causal onset polarity (`+1`, `-1`, or `0` uncertain) for mains.
 */
mid_polarity: number | null, 
/**
 * High-frequency / tweeter band (`4.5–15 kHz`) causal onset polarity for mains.
 */
hf_polarity: number | null, 
/**
 * Normalized woofer-band cross-correlation `r` (`-1.0..=1.0`) against `FL` at the same position.
 * Positive means in-phase with `FL`; negative means inverted relative to `FL` (immune to global
 * mic/preamp/interface polarity inversion).
 */
rel_vs_ref: number | null, };
export type ChannelTrace = { position: number, channel: string, 
/**
 * Unsmoothed SPL magnitude (dB, shared relative scale across all channels).
 */
mag_db: Array<number>, 
/**
 * Arrival-aligned wrapped phase (degrees, -180..180).
 */
phase_deg: Array<number>, 
/**
 * Group delay (ms) derived from arrival-aligned phase.
 */
group_delay_ms: Array<number>, 
/**
 * Impulse response time axis (ms relative to channel peak) and signed normalized amplitude.
 */
ir_time_ms: Array<number>, ir_norm: Array<number>, 
/**
 * Step response time axis (ms relative to channel peak) and signed normalized amplitude.
 */
step_time_ms: Array<number>, step_norm: Array<number>, 
/**
 * Energy-Time Curve (dB relative to peak, -2..+60 ms).
 */
etc_time_ms: Array<number>, etc_db: Array<number>, 
/**
 * CSD waterfall slices: `waterfall_db[slice_idx][freq_idx]` (dB).
 */
waterfall_db: Array<Array<number>>, 
/**
 * Acoustic arrival time relative to `reference_index` (ms).
 */
arrival_ms: number, 
/**
 * Arrival offset relative to Front Left at position 0 (ms).
 */
rel_delay_ms: number, 
/**
 * Distance equivalent of `rel_delay_ms` (m).
 */
rel_distance_m: number, 
/**
 * Primary LF / woofer acoustic polarity (`+1` Normal, `-1` Inverted, `0` Uncertain).
 */
polarity: number, 
/**
 * Multi-way polarity breakdown, confidence, and relative correlation vs `FL`.
 */
polarity_info: PolarityInfo, 
/**
 * Band-averaged level relative to Front Left at position 0 (dB).
 */
rel_level_db: number, 
/**
 * Linear peak amplitude on the set's shared scale.
 */
peak_linear: number, };
export type ReviewData = { title: string, sample_rate: number, channels: Array<string>, positions: Array<number>, 
/**
 * Log-spaced frequency grid for SPL, phase, and group delay (Hz).
 */
freqs_hz: Array<number>, 
/**
 * Log-spaced bass/mid frequency grid for CSD waterfall (Hz).
 */
waterfall_freqs_hz: Array<number>, 
/**
 * Time slice offsets for CSD waterfall (ms).
 */
waterfall_times_ms: Array<number>, traces: Array<ChannelTrace>, };
export type Brand = "denon_marantz" | "arcam" | "yamaha" | "pioneer" | "onkyo" | "integra" | "anthem" | "nad" | "unknown";
export type ControlProtocol = "denon_telnet" | "eiscp" | "yamaha_yxc" | "anthem_ip" | "arcam_ip" | "nad_bluos";
export type ReceiverInfo = { host: string, name: string | null, model: string | null, manufacturer: string | null, brand: Brand, dirac_port: number | null, dirac_rest_port: number | null, audyssey_port: number | null, control_protocol: ControlProtocol | null, control_port: number | null, };
export type AvrChannelSnapshot = { channel: string, distance_m: number | null, level_db: number | null, crossover_hz: number | null, };
export type DiracSlotSummary = { 
/**
 * 0-based slot index (0..=2 -> UI displays Slot 1..3).
 */
index: number, name: string, occupied: boolean, active: boolean, inputs: number, outputs: number, };
export type AvrUploadStatus = { host: string, model: string | null, speaker_preset: number | null, active_eq: string | null, channels: Array<string>, channel_settings: Array<AvrChannelSnapshot>, audyssey_available: boolean, audyssey_eq_type: string | null, audyssey_dtype: string | null, audyssey_amp_assign: string | null, dirac_available: boolean, dirac_engine_rate_hz: number | null, dirac_active_slot: number | null, dirac_filtering_enabled: boolean | null, dirac_slots: Array<DiracSlotSummary>, notes: Array<string>, };

// --- Apps, Libraries & Bridge Types ---
export type AppPermission = "dsp" | "measurements" | "files" | "avr:read" | "avr:write";
export type AppKind = "single-html" | "zip-bundle" | "local-dir" | "linked-dir";
export type ForgeKind = "github" | "gitlab" | "forgejo" | "release-json" | "direct-url";
export type AppSource = { forge: ForgeKind, 
/**
 * Origin URL for forge API calls (e.g., `"https://github.com"`, `"https://codeberg.org"`).
 */
host?: string | null, 
/**
 * Repository path on the forge (e.g., `"owner/repo"` or `"group/subgroup/repo"`).
 */
repo?: string | null, 
/**
 * Canonical source URL or repository page URL.
 */
url: string, 
/**
 * Cached HTTP ETag for conditional `If-None-Match` update checks.
 */
etag?: string | null, 
/**
 * Installed release tag (e.g., `"v1.2.0"`).
 */
release_tag?: string | null, };
export type InstalledApp = { id: string, name: string, description: string | null, version: string | null, author?: string | null, homepage?: string | null, min_impulse_version?: string | null, kind: AppKind, entry: string, source_url: string | null, source?: AppSource | null, linked_path?: string | null, sha256: string | null, installed_at_unix: number, requested_permissions: Array<AppPermission>, granted_permissions: Array<AppPermission>, accepts: Array<string>, roles: Array<string>, };
export type AppPermissionsInfo = { id: string, requested: Array<AppPermission>, granted: Array<AppPermission>, };
export type PermissionRequestReply = { permission: AppPermission, granted: boolean, };
export type StorageSetReply = { ok: boolean, };
export type PickerRequest = { title?: string, default_name?: string, extensions?: Array<string>, };
export type PathReply = { path: string, };
export type ReadTextReply = { path: string, content: string, };
export type WriteFileReply = { path: string, bytes: number, };
export type ReadBytesReply = { path: string, base64: string, bytes: number, };
export type ListMeasurementsFilter = { role?: MeasurementRole, tag?: string, };
export type LoadMeasurementOptions = { prefix?: string, set_active?: boolean, };
export type LibraryMeasurementEntry = { id: string, dir: string, label: string, created: string, modified_unix: number, role: MeasurementRole, notes?: string | null, tags: Array<string>, eq_state?: EqState | null, validates?: string | null, receiver: Receiver, mic: Mic, sample_rate: number, channels: Array<string>, positions: Array<number>, response_count: number, has_raw_captures: boolean, extra: JsonValue, };
export type MeasurementMetaPatch = { label?: string, role?: MeasurementRole, notes?: string | null, tags?: Array<string>, eq_state?: EqState | null, validates?: string | null, extra?: JsonValue, };
export type SaveMeasurementResponseInput = { position?: number, channel: string, reference_index?: number, 
/**
 * Load samples from an existing `DspRuntime` workspace IR ID.
 */
ir_id?: string, 
/**
 * Or provide inline samples directly.
 */
samples?: Array<number>, };
export type SaveMeasurementRequest = { id?: string, label?: string, role?: MeasurementRole, notes?: string, tags?: Array<string>, eq_state?: EqState, validates?: string, receiver?: Receiver, mic?: Mic, sample_rate?: number, scale?: Scale, master_volume?: string, speaker_settings?: { [key in string]: { [key in string]: string } }, extra?: JsonValue, overwrite?: boolean, responses: Array<SaveMeasurementResponseInput>, };
export type LibraryCalibrationEntry = { id: string, path: string, title: string, target: string, channels: Array<string>, created: string, created_at_unix: number, source_app?: string | null, measurement_id?: string | null, slot_or_preset?: string | null, notes?: string | null, tags: Array<string>, };
export type SaveCalibrationMeta = { id?: string, title?: string, measurement_id?: string, slot_or_preset?: string, notes?: string, tags?: Array<string>, overwrite?: boolean, };
export type SaveCalibrationOptions = { stage?: boolean, id?: string, title?: string, measurement_id?: string, slot_or_preset?: string, notes?: string, tags?: Array<string>, overwrite?: boolean, };
export type CalibrationGetReply = { entry: LibraryCalibrationEntry, payload: JsonValue, };
export type DeletedReply = { deleted: boolean, };
export type StageUploadReply = { staged: boolean, path: string, target: string, title: string, channels: number, };
export type AvrUploadStatusOptions = { audyssey_port?: number, dirac_port?: number, dirac_rest_port?: number, };
export type DenonVolumeReply = { mv: string, db: number, };
export type DebugReply = { debug: string, };

// --- DSP Workspace, Requests & Replies ---
export type ImpulseInfo = { product: string, version: string, sdk_api: number, capabilities: Array<string>, transport: string, dsp_endpoints: Array<string>, };
export type StoredIr = { id: string, label: string | null, sample_rate: number, samples: Array<number>, };
export type StoredIrSummary = { id: string, label: string | null, sample_rate: number, length: number, };
export type ActiveMeasurementResponse = { position: number, channel: string, reference_index: number, ir_id: string, length: number, };
export type ActiveMeasurementMeta = { id?: string | null, title: string, prefix: string, sample_rate: number, channels: Array<string>, positions: Array<number>, responses: Array<ActiveMeasurementResponse>, loaded_at_unix: number, created: string, role: MeasurementRole, label?: string | null, notes?: string | null, tags: Array<string>, eq_state?: EqState | null, validates?: string | null, receiver: Receiver, mic: Mic, scale: Scale, master_volume?: string | null, speaker_settings: { [key in string]: { [key in string]: string } }, extra: JsonValue, };
export type RemovedReply = { removed: boolean, };
export type LogGridReply = { freqs_hz: Array<number>, };
export type IrWindowResponse = { samples: Array<number>, peak_index: number, interpolated_peak: number, first_peak_index: number, };
export type IrWindowStoredResponse = { ir_id: string, length: number, sample_rate: number, peak_index: number, interpolated_peak: number, first_peak_index: number, };
export type IrWindowReply = IrWindowResponse | IrWindowStoredResponse;
export type SamplesReply = { samples: Array<number>, };
export type StoredIrRefReply = { ir_id: string, length: number, sample_rate: number, };
export type IrOutputReply = SamplesReply | StoredIrRefReply;
export type SmoothReply = { mag_db: Array<number>, phase_deg?: Array<number>, };
export type MinPhaseResponse = { min_phase_ir?: Array<number>, freqs_hz: Array<number>, mag_db: Array<number>, total_phase_deg: Array<number>, min_phase_deg: Array<number>, excess_phase_deg: Array<number>, };
export type BiquadResponseReply = { sections: Array<BiquadCoeffs>, mag_db: Array<number>, phase_deg: Array<number>, };
export type LevelReply = { level_db: number, };
export type TargetCurveReply = { points: Array<[number, number]>, target_db: Array<number>, };
export type SoftLimitReply = { values_db: Array<number>, };
export type ResampleFirReply = { samples: Array<number>, rate: number, };
export type Xt32DecomposeReply = { kind: string, rate: number, bands: [Array<number>, Array<number>, Array<number>, Array<number>], flat: Array<number>, wire: Array<number>, };
export type Xt32ReconstructReply = { samples: Array<number>, rate: number, };
export type DiracReconstructReply = { samples: Array<number>, };
export type EtcReply = { etc_db: Array<number>, };
export type PhaseReply = { phase_deg: Array<number>, };
export type GroupDelayReply = { group_delay_ms: Array<number>, };
export type PchipInterpReply = { values: Array<number>, };
export type BandDecayReply = { bands: Array<BandDecayEntry>, };
export type PutIrRequest = { id?: string, label?: string, sample_rate: number, samples: Array<number>, };
export type DeleteIrRequest = { id: string, };
export type LogGridRequest = { start_hz: number, end_hz: number, ppo: number, };
export type PchipInterpRequest = { freqs_hz: Array<number>, values: Array<number>, query_freqs_hz: Array<number>, };
export type FftRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, fft_len?: number, log_grid?: [number, number, number], };
export type IrWindowRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, left_ms: number, right_ms: number, left_kind?: WindowKind, right_kind?: WindowKind, ref_index?: number, out_id?: string, };
export type OffsetTimeZeroRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, new_zero_index: number, out_id?: string, };
export type SimpleIrRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, out_id?: string, };
export type IrWithRateRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, };
export type AddSplOffsetRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, offset_db: number, out_id?: string, };
export type FractionalDelayRequest = { samples?: Array<number>, ir?: Array<number>, ir_id?: string, sample_rate?: number, delay_samples: number, out_id?: string, };
export type FdwRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, cycles: number, freqs_hz: Array<number>, window_kind?: WindowKind, ref_index?: number, };
export type SmoothRequest = { freqs_hz: Array<number>, mag_db: Array<number>, phase_deg?: Array<number>, smoothing: SmoothingKind, };
export type MinPhaseRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, fft_len?: number, log_grid?: [number, number, number], include_impulse?: boolean, };
export type UnwrapPhaseRequest = { phase_deg: Array<number>, };
export type GroupDelayRequest = { freqs_hz: Array<number>, phase_deg: Array<number>, };
export type ExcessGroupDelayRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, fft_len?: number, freqs_hz: Array<number>, };
export type StepResponseRequest = { ir?: Array<number>, ir_id?: string, normalize?: boolean, };
export type BandDecayRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, bands_hz?: Array<number>, octave_fraction?: number, };
export type WaterfallRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, slice_times_ms: Array<number>, window_ms?: number, freqs_hz: Array<number>, };
export type WaveletSpectrogramRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, freqs_hz: Array<number>, times_ms: Array<number>, cycles?: number, };
export type CrossCorrelateRequest = { a?: Array<number>, a_id?: string, b?: Array<number>, b_id?: string, sample_rate?: number, max_lag_samples?: number, };
export type CoherenceRequest = { input?: Array<number>, input_id?: string, output?: Array<number>, output_id?: string, sample_rate?: number, fft_len?: number, hop_samples?: number, };
export type SweepHarmonicsRequest = { ir?: Array<number>, ir_id?: string, sample_rate?: number, sweep_start_hz: number, sweep_end_hz: number, sweep_duration_s: number, max_harmonic?: number, freqs_hz: Array<number>, };
export type BiquadResponseRequest = { filters: Array<FilterKind>, freqs_hz: Array<number>, sample_rate: number, };
export type CrossoverRequest = { shape: CrossoverShape, is_highpass: boolean, order: number, freq_hz: number, freqs_hz: Array<number>, sample_rate: number, };
export type FilterSamplesRequest = { samples?: Array<number>, ir?: Array<number>, ir_id?: string, sample_rate?: number, sections: Array<BiquadCoeffs>, out_id?: string, };
export type OptimizeBiquadsRequest = { freqs_hz: Array<number>, measured_db: Array<number>, target_db: Array<number>, initial_filters: Array<FilterKind>, bounds: Array<BiquadBounds>, weights?: Array<number>, sample_rate?: number, max_iters?: number, };
export type SynthesizeFirRequest = { freqs_hz: Array<number>, mag_db: Array<number>, phase_deg?: Array<number>, sample_rate?: number, taps: number, mode?: FirPhaseMode, window?: WindowKind, out_id?: string, };
export type ConvolveRequest = { a?: Array<number>, a_id?: string, b?: Array<number>, b_id?: string, sample_rate?: number, mode?: ConvolveMode, out_id?: string, };
export type DeconvolveRequest = { signal?: Array<number>, signal_id?: string, reference?: Array<number>, reference_id?: string, sample_rate?: number, reg_db?: number, fft_len?: number, out_id?: string, };
export type TraceOpRequest = { a: ComplexCurve, b?: ComplexCurve, } & ({ "op": "add" } | { "op": "sub" } | { "op": "mul" } | { "op": "div", reg_db?: number, } | { "op": "abs_mul" } | { "op": "abs_div" } | { "op": "db_add" } | { "op": "db_sub" } | { "op": "min" } | { "op": "max" } | { "op": "one_over_a", reg_db?: number, });
export type AverageRequest = { curves: Array<ComplexCurve>, mode: AverageMode, };
export type ApplyCalibrationRequest = { freqs_hz: Array<number>, curve: ComplexCurve, cal_freqs_hz?: Array<number>, cal_db?: Array<number>, cal_phase_deg?: Array<number>, cal_text?: string, invert?: boolean, };
export type LevelRequest = { freqs_hz: Array<number>, mag_db: Array<number>, low_hz: number, high_hz: number, weighting?: LevelWeighting, };
export type RolloffRequest = { freqs_hz: Array<number>, mag_db: Array<number>, ref_low_hz: number, ref_high_hz: number, search_low_hz: number, search_high_hz: number, threshold_db: number, };
export type TargetCurveRequest = { text?: string, points?: Array<[number, number]>, freqs_hz: Array<number>, };
export type SoftLimitRequest = { freqs_hz: Array<number>, values_db: Array<number>, min_db: number, max_db: number, width_octaves?: number, };
export type XoSumRequest = { freqs_hz: Array<number>, speaker: ComplexCurve, sub: ComplexCurve, xo_hz: number, shape?: CrossoverShape, hp_order?: number, lp_order?: number, sub_delay_ms: number, invert_sub: boolean, sample_rate?: number, };
export type AlignSearchRequest = { freqs_hz: Array<number>, reference: ComplexCurve, candidate: ComplexCurve, low_hz: number, high_hz: number, min_delay_ms: number, max_delay_ms: number, step_ms?: number, allow_invert?: boolean, };
export type ResampleFirRequest = { samples: Array<number>, from_rate: number, to_rate: number, };
export type Xt32DecomposeRequest = { samples: Array<number>, kind: string, rate?: number, };
export type Xt32ReconstructRequest = { kind: string, rate?: number, bands?: [Array<number>, Array<number>, Array<number>, Array<number>], flat?: Array<number>, wire?: Array<number>, };
export type DiracDecomposeRequest = { samples: Array<number>, diagonal?: boolean, };
export type DiracLayerInput = { taps: Array<number>, bulk_delay?: number, };
export type DiracReconstructRequest = { layers: Array<DiracLayerInput>, };

// --- Runtime SDK Interface (`window.impulse`) ---

export interface ImpulseDspWorkspace {
  list(): Promise<StoredIrSummary[]>;
  getIr(id: string): Promise<StoredIr>;
  putIr(payload: PutIrRequest): Promise<StoredIrSummary>;
  deleteIr(id: string): Promise<RemovedReply>;
}

export interface ImpulseDsp {
  workspace: ImpulseDspWorkspace;
  logGrid(payload: LogGridRequest): Promise<LogGridReply>;
  pchipInterp(payload: PchipInterpRequest): Promise<PchipInterpReply>;
  fft(payload: FftRequest): Promise<FrequencyResponse>;
  irWindow(payload: IrWindowRequest): Promise<IrWindowReply>;
  offsetTimeZero(payload: OffsetTimeZeroRequest): Promise<IrOutputReply>;
  invertPolarity(payload: SimpleIrRequest): Promise<IrOutputReply>;
  addSplOffset(payload: AddSplOffsetRequest): Promise<IrOutputReply>;
  fractionalDelay(payload: FractionalDelayRequest): Promise<IrOutputReply>;
  fdw(payload: FdwRequest): Promise<FrequencyResponse>;
  smooth(payload: SmoothRequest): Promise<SmoothReply>;
  minPhase(payload: MinPhaseRequest): Promise<MinPhaseResponse>;
  unwrapPhase(payload: UnwrapPhaseRequest): Promise<PhaseReply>;
  groupDelay(payload: GroupDelayRequest): Promise<GroupDelayReply>;
  excessGroupDelay(payload: ExcessGroupDelayRequest): Promise<ExcessGroupDelayResult>;
  stepResponse(payload: StepResponseRequest): Promise<SamplesReply>;
  etc(payload: SimpleIrRequest): Promise<EtcReply>;
  schroederEdc(payload: IrWithRateRequest): Promise<SchroederDecay>;
  bandDecay(payload: BandDecayRequest): Promise<BandDecayReply>;
  csdWaterfall(payload: WaterfallRequest): Promise<WaterfallResult>;
  waveletSpectrogram(payload: WaveletSpectrogramRequest): Promise<WaveletSpectrogramResult>;
  crossCorrelate(payload: CrossCorrelateRequest): Promise<CrossCorrelationResult>;
  coherence(payload: CoherenceRequest): Promise<CoherenceResult>;
  sweepHarmonics(payload: SweepHarmonicsRequest): Promise<SweepHarmonicsResult>;
  biquadResponse(payload: BiquadResponseRequest): Promise<BiquadResponseReply>;
  crossover(payload: CrossoverRequest): Promise<BiquadResponseReply>;
  filterSamples(payload: FilterSamplesRequest): Promise<IrOutputReply>;
  filtfilt(payload: FilterSamplesRequest): Promise<IrOutputReply>;
  optimizeBiquads(payload: OptimizeBiquadsRequest): Promise<OptimizeBiquadsResult>;
  synthesizeFir(payload: SynthesizeFirRequest): Promise<IrOutputReply>;
  convolve(payload: ConvolveRequest): Promise<IrOutputReply>;
  deconvolve(payload: DeconvolveRequest): Promise<IrOutputReply>;
  traceOp(payload: TraceOpRequest): Promise<ComplexCurve>;
  average(payload: AverageRequest): Promise<ComplexCurve>;
  applyCalibration(payload: ApplyCalibrationRequest): Promise<ComplexCurve>;
  level(payload: LevelRequest): Promise<LevelReply>;
  rolloff(payload: RolloffRequest): Promise<RolloffEdges>;
  targetCurve(payload: TargetCurveRequest): Promise<TargetCurveReply>;
  softLimit(payload: SoftLimitRequest): Promise<SoftLimitReply>;
  xoSum(payload: XoSumRequest): Promise<ComplexCurve>;
  alignSearch(payload: AlignSearchRequest): Promise<DelayPolarityResult>;
  resampleFir(payload: ResampleFirRequest): Promise<ResampleFirReply>;
  xt32Decompose(payload: Xt32DecomposeRequest): Promise<Xt32DecomposeReply>;
  xt32Reconstruct(payload: Xt32ReconstructRequest): Promise<Xt32ReconstructReply>;
  diracDecompose(payload: DiracDecomposeRequest): Promise<CellDesign>;
  diracReconstruct(payload: DiracReconstructRequest): Promise<DiracReconstructReply>;
}

export interface ImpulseSDK {
  info(): Promise<ImpulseInfo>;
  permissions(): Promise<AppPermissionsInfo>;
  requestPermission(permission: AppPermission, reason?: string): Promise<PermissionRequestReply>;
  apps: {
    list(): Promise<InstalledApp[]>;
  };
  storage: {
    get(key: string): Promise<JsonValue | null>;
    set(key: string, value: JsonValue): Promise<StorageSetReply>;
    delete(key: string): Promise<RemovedReply>;
    keys(): Promise<string[]>;
  };
  upload: {
    stage(calibration: JsonValue | { calibration_id: string }): Promise<StageUploadReply>;
  };
  files: {
    pickFile(opts?: PickerRequest): Promise<PathReply | null>;
    pickDirectory(opts?: PickerRequest): Promise<PathReply | null>;
    pickSaveFile(opts?: PickerRequest): Promise<PathReply | null>;
    readText(path: string): Promise<ReadTextReply>;
    writeText(path: string, content: string): Promise<WriteFileReply>;
    readBytes(path: string): Promise<ReadBytesReply>;
    writeBytes(path: string, base64: string): Promise<WriteFileReply>;
  };
  measurements: {
    current(): Promise<ActiveMeasurementMeta | null>;
    list(filter?: ListMeasurementsFilter): Promise<LibraryMeasurementEntry[]>;
    get(id: string): Promise<LibraryMeasurementEntry>;
    load(id: string, opts?: LoadMeasurementOptions): Promise<ActiveMeasurementMeta>;
    save(payload: SaveMeasurementRequest): Promise<LibraryMeasurementEntry>;
    updateMeta(id: string, patch: MeasurementMetaPatch): Promise<LibraryMeasurementEntry>;
    delete(id: string): Promise<DeletedReply>;
    review(id?: string): Promise<ReviewData>;
    fromSession(): Promise<ActiveMeasurementMeta>;
    loadSet(path: string): Promise<ActiveMeasurementMeta>;
  };
  calibrations: {
    list(): Promise<LibraryCalibrationEntry[]>;
    get(id: string): Promise<CalibrationGetReply>;
    save(payload: JsonValue, meta?: SaveCalibrationOptions): Promise<LibraryCalibrationEntry>;
    delete(id: string): Promise<DeletedReply>;
  };
  session: {
    status(): Promise<SessionView>;
  };
  hardware: {
    discover(host?: string): Promise<ReceiverInfo[]>;
    avrUploadStatus(host: string, opts?: AvrUploadStatusOptions): Promise<AvrUploadStatus>;
    denon: {
      volume(host: string): Promise<DenonVolumeReply>;
      setVolume(host: string, db: number): Promise<DenonVolumeReply>;
    };
    audyssey: {
      avrInfo(host: string, port?: number): Promise<JsonValue>;
      avrStatus(host: string, port?: number): Promise<JsonValue>;
    };
    dirac: {
      deviceInfo(address: string): Promise<DebugReply>;
      operationMode(address: string): Promise<DebugReply>;
    };
  };
  dsp: ImpulseDsp;
}

declare global {
  interface Window {
    impulse: ImpulseSDK;
  }
}
