// Typed access to the backend commands and events. The types mirror the Rust
// ones in crates/app (commands.rs, controller.rs, positions.rs, save.rs) and
// avrcal_sources (Event, PositionReport).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type AvrBrand =
  | "denon_marantz"
  | "arcam"
  | "yamaha"
  | "pioneer"
  | "onkyo"
  | "integra"
  | "anthem"
  | "nad"
  | "unknown"
  | "generic";

export type ControlProtocol =
  | "denon_telnet"
  | "eiscp"
  | "yamaha_yxc"
  | "anthem_ip"
  | "arcam_ip"
  | "nad_bluos";

export interface ReceiverInfo {
  host: string;
  name: string | null;
  model: string | null;
  manufacturer?: string | null;
  brand?: AvrBrand | null;
  dirac_port: number | null;
  dirac_rest_port: number | null;
  audyssey_port: number | null;
  control_protocol?: ControlProtocol | null;
  control_port?: number | null;
}

export interface DeviceInfo {
  name: string;
  id: string;
}

export interface StreamInfo {
  device: string;
  rate: number;
  device_channels: number;
  channel: number;
  sample_format: string;
  exclusive: boolean;
}

export interface MicCheck {
  stream: StreamInfo;
  frames: number;
  seconds: number;
  peak_dbfs: number;
  clipped: number;
  integrity_ok: boolean;
  errors: string[];
}

export interface ChannelStatus {
  id: string;
  measured: boolean;
  note: string | null;
}

export interface PositionReport {
  position: number;
  channels: ChannelStatus[];
  warnings: string[];
  failed: string | null;
  receiver_restored: boolean | null;
  /** USB mic: the mic's peak during the sweeps (dBFS). */
  peak_dbfs: number | null;
}

export interface PositionView {
  position: number;
  state: "ok" | "warnings" | "failed";
  report: PositionReport;
}

export interface MiniDspLevelAdjustment {
  unit_id: string;
  unit_name: string;
  output_index: number;
  label: string;
  source_channel: string;
  peak_dbfs: number;
  deviation_db: number;
  applied_gain_db: number;
  written_to_hardware: boolean;
  preset?: number | null;
}

export interface SessionView {
  kind: string | null;
  receiver: string | null;
  channels: string[];
  positions: PositionView[];
  next_position: number | null;
  can_finish: boolean;
  restore_blocked: boolean;
  ended: string | null;
  /** Positions may be measured (USB mic: after the level check). */
  level_ready: boolean;
  level_db: number | null;
  stimulus_gains: [number, number][];
  /** Audyssey mic: 1-based subwoofer indices supporting START_LVLM level matching. */
  sub_channels?: number[];
  /** Per-output MiniDSP level deviations and applied gains from the level check. */
  minidsp_levels?: MiniDspLevelAdjustment[];
}

export interface LevelPlan {
  level_db: number;
  stimulus_gains: [number, number][];
  done: boolean;
  reason: string;
}

/** One level-check run: a full sweep, the peak in each slot, the next step. */
export interface LevelStep {
  level_db: number;
  stimulus_gains: [number, number][];
  slot_names: string[];
  slot_peaks: number[];
  plan: LevelPlan | null;
  receiver_restored: boolean | null;
  failed: string | null;
  capture: string;
  minidsp_levels?: MiniDspLevelAdjustment[];
}

/** First Dirac pink-noise level-check probe volume (dB): safe & audible so it settles in one pass. */
export const LEVEL_START_DB = -35;
/** CoreELEC fast level probe starts at a safe -35 dB (cleanly above room noise so it settles in one pass). */
export const COREELEC_LEVEL_START_DB = -35;

export interface UsbStart {
  host: string;
  device: string;
  channel: number;
  exclusive: boolean;
  level_db: number;
  calibration: string | null;
}

export type CoreelecLayout = "2.0" | "5.1" | "7.1";
export type CoreelecMode = "raw" | "post_eq";

export interface CoreelecDevice {
  name: string;
  host: string;
  port: number;
  hostname: string | null;
  http_advertised: boolean;
}

export type MiniDspRawPrepMode = "mute_solo_only" | "prepare_dedicated_preset";

export interface MiniDspSafetyPolicy {
  preserve_input_peq: boolean;
  preserve_compressors: boolean;
  preserve_crossovers: boolean;
  target_preset: number | null;
  confirm_overwrite_preset: boolean;
  raw_prep_mode: MiniDspRawPrepMode;
}

export interface MiniDspMappedOutput {
  output_index: number;
  label: string;
  source_channel: string;
  input_index?: number | null;
  gain_db?: number;
  measure: boolean;
  protected: boolean;
}

export interface MiniDspMatrixLink {
  input_index: number;
  output_index: number;
  enabled: boolean;
  gain_db: number;
}

export interface MiniDspUnitConfig {
  id: string;
  name: string;
  host: string;
  port: number;
  device_index: number;
  output_peq_bands: number;
  master_volume_db?: number | null;
  safety: MiniDspSafetyPolicy;
  input_channels: (string | null)[];
  routing: MiniDspMatrixLink[];
  outputs: MiniDspMappedOutput[];
}

export interface MiniDspDeviceVersion {
  hw_id: number;
  fw_major: number;
  fw_minor: number;
  dsp_version: number;
  serial: number;
}

export interface MiniDspDeviceSummary {
  url: string;
  version: MiniDspDeviceVersion;
  product_name: string;
}

export interface MiniDspMasterStatus {
  preset?: number | null;
  source?: string | null;
  volume?: number | null;
  mute?: boolean | null;
  dirac?: boolean | null;
}

export interface MiniDspDeviceStatus {
  master: MiniDspMasterStatus;
  input_levels: number[];
  output_levels: number[];
}

export interface MiniDspDeviceProfile {
  model: string;
  inputs: number;
  outputs: number;
  dsp_rate_hz: number;
  preset_count: number;
  output_peq_bands: number;
  output_crossover_groups: number;
  max_delay_ms: number;
  total_fir_taps: number;
  max_fir_taps_per_output: number;
  has_dirac: boolean;
  supports_config_readback: boolean;
}

export type MiniDspPeqFilter =
  | { kind: "peaking"; freq_hz: number; gain_db: number; q: number }
  | { kind: "low_shelf"; freq_hz: number; gain_db: number; q: number }
  | { kind: "high_shelf"; freq_hz: number; gain_db: number; q: number }
  | { kind: "low_pass"; freq_hz: number; q: number }
  | { kind: "high_pass"; freq_hz: number; q: number }
  | { kind: "all_pass"; freq_hz: number; q: number }
  | { kind: "bypass" };

export interface MiniDspOutputUpload {
  output_index: number;
  label?: string | null;
  gain_db?: number | null;
  delay_ms?: number | null;
  invert?: boolean | null;
  mute?: boolean | null;
  peq_filters: MiniDspPeqFilter[];
  bypass_unused_peq: boolean;
}

export interface MiniDspUploadRequest {
  host: string;
  port: number;
  device_index: number;
  safety: MiniDspSafetyPolicy;
  outputs: MiniDspOutputUpload[];
}

export interface MiniDspUploadResult {
  host: string;
  port: number;
  device_index: number;
  product_name: string;
  dsp_rate_hz: number;
  preset: number;
  outputs_written: number;
  biquads_written: number;
  fir_taps_written: number;
  preserved: string[];
}

export interface ProbedMiniDspDevice {
  host: string;
  port: number;
  device_index: number;
  summary: MiniDspDeviceSummary;
  status: MiniDspDeviceStatus;
  profile: MiniDspDeviceProfile;
}

export interface CoreelecStart {
  mode: CoreelecMode;
  kodi_host: string;
  kodi_port: number;
  kodi_user: string | null;
  kodi_password: string | null;
  layout: CoreelecLayout;
  sweep_level_dbfs: number;
  lfe_offset_db: number;
  receiver_host: string | null;
  avr_brand?: AvrBrand | null;
  device: string;
  channel: number;
  exclusive: boolean;
  calibration: string | null;
  atmos_clip_dir?: string | null;
  atmos_speakers?: string[] | null;
  minidsp_units?: MiniDspUnitConfig[];
}

/** Extra formats written next to the measurement set (IR WAVs, always written). */
export interface Exports {
  npz: boolean;
  /** Impulse responses as 32-bit float WAV (ir-wav/). */
  ir_wav: boolean;
  /** Impulse responses as raw 32-bit float PCM (ir-pcm/). */
  ir_pcm: boolean;
  /** Frequency responses as text: Hz, dB, degrees (fr/). */
  fr_text: boolean;
  /** A MultEQ-app .ady to write the responses into; null = no .ady. */
  ady_template: string | null;
}

export interface SaveResult {
  dir: string;
  positions: number;
  responses: number;
  exports: string[];
  export_errors: string[];
}

export interface PolarityInfo {
  confidence: number;
  band_label: string;
  onset_ms: number;
  mid_polarity: number | null;
  hf_polarity: number | null;
  rel_vs_ref: number | null;
}

export interface ChannelTrace {
  position: number;
  channel: string;
  mag_db: number[];
  phase_deg: number[];
  group_delay_ms: number[];
  ir_time_ms: number[];
  ir_norm: number[];
  step_time_ms: number[];
  step_norm: number[];
  etc_time_ms: number[];
  etc_db: number[];
  waterfall_db: number[][];
  arrival_ms: number;
  rel_delay_ms: number;
  rel_distance_m: number;
  /** Primary LF / woofer acoustic polarity: +1 Normal, -1 Inverted, 0 Uncertain. */
  polarity: number;
  polarity_info?: PolarityInfo;
  rel_level_db: number;
  peak_linear: number;
}

export interface ReviewData {
  title: string;
  sample_rate: number;
  channels: string[];
  positions: number[];
  freqs_hz: number[];
  waterfall_freqs_hz: number[];
  waterfall_times_ms: number[];
  traces: ChannelTrace[];
}

export type MeasureEvent =
  | { kind: "progress"; channel: string; step: number }
  | { kind: "level"; peak_dbfs: number }
  | { kind: "log"; line: string };

export type UploadEvent =
  | { kind: "step"; label: string; completed: number; total: number }
  | { kind: "log"; line: string };

export interface AvrChannelSnapshot {
  channel: string;
  distance_m: number | null;
  level_db: number | null;
  crossover_hz: number | null;
}

export interface DiracSlotSummary {
  index: number;
  name: string;
  occupied: boolean;
  active: boolean;
  inputs: number;
  outputs: number;
}

export interface AvrUploadStatus {
  host: string;
  model: string | null;
  speaker_preset: number | null;
  active_eq: string | null;
  channels: string[];
  channel_settings: AvrChannelSnapshot[];
  audyssey_available: boolean;
  audyssey_eq_type: string | null;
  audyssey_dtype: string | null;
  audyssey_amp_assign: string | null;
  dirac_available: boolean;
  dirac_engine_rate_hz: number | null;
  dirac_active_slot: number | null;
  dirac_filtering_enabled: boolean | null;
  dirac_slots: DiracSlotSummary[];
  notes: string[];
}

export interface AudysseyChannelOptions {
  speaker_type?: string | null;
  distance_m?: number | null;
  trim_db?: number | null;
  crossover_hz?: number | null;
  midrange_compensation?: boolean | null;
  rolloff_hz?: number | null;
}

export interface AudysseyCompileOptions {
  hf_rolloff_type?: number | null;
  pair_lr_hpf?: boolean | null;
  channels?: Record<string, AudysseyChannelOptions>;
}

export interface UploadChannelPreview {
  channel: string;
  speaker_type: string | null;
  distance_m: number | null;
  trim_db: number | null;
  crossover_hz: number | null;
  midrange_compensation?: boolean | null;
  rolloff_hz?: number | null;
  gain_db: number | null;
  delay_ms: number | null;
  filter_taps: number;
  has_flat_curve: boolean;
}

export interface FilterCurveTrace {
  channel: string;
  mag_db: number[];
  phase_deg: number[];
  flat_mag_db: number[] | null;
}

export interface UploadPackagePreview {
  path: string;
  target: "audyssey" | "dirac";
  is_ady?: boolean;
  hf_rolloff_type?: number;
  pair_lr_hpf?: boolean;
  format_label: string;
  title: string;
  model: string | null;
  created_by: string | null;
  notes: string | null;
  channels: UploadChannelPreview[];
  preset: number | null;
  dynamic_eq: boolean;
  dynamic_eq_ref_level?: number;
  dynamic_volume: boolean;
  dynamic_volume_setting: string;
  lfc: boolean;
  lfc_level: number;
  subwoofer_output: string | null;
  lpf_for_lfe: number | null;
  dirac_slot: number | null;
  dirac_description: string | null;
  dirac_filter_type: string | null;
  dirac_cell_count: number;
  dirac_is_mimo: boolean;
  freqs_hz: number[];
  traces: FilterCurveTrace[];
  warnings: string[];
}

export interface AudysseyUploadRequest {
  host: string;
  audyssey_port: number | null;
  path: string;
  preset: number | null;
  dynamic_eq: boolean;
  dynamic_eq_ref_level?: number | null;
  dynamic_volume: boolean;
  dynamic_volume_setting: string | null;
  lfc: boolean;
  lfc_level: number | null;
  apply_bass_settings: boolean;
  subwoofer_output?: string | null;
  lpf_for_lfe?: number | null;
  options?: AudysseyCompileOptions | null;
}

export interface DiracUploadRequest {
  host: string;
  dirac_port: number;
  dirac_rest_port: number | null;
  path: string;
  slot: number;
  name: string;
  description: string | null;
  replace_existing: boolean;
  mute: boolean;
  activate: boolean;
}

export interface UploadExecutionResult {
  target: string;
  summary: string;
  filters_sent: number;
  verified: boolean;
  details: string[];
}

/** The receiver's Audyssey port when discovery did not report one. */
export const AUDYSSEY_PORT = 1256;

export interface ToolkitInfo {
  protocol: string;
  transport: string;
}

export type AppKind = "single-html" | "zip-bundle" | "local-dir" | "linked-dir";

export type ForgeKind = "github" | "gitlab" | "forgejo" | "release-json" | "direct-url";

export interface AppSource {
  forge: ForgeKind;
  host?: string | null;
  repo?: string | null;
  url: string;
  etag?: string | null;
  release_tag?: string | null;
}

export interface AppUpdateInfo {
  id: string;
  current_version: string | null;
  latest_version: string | null;
  update_available: boolean;
  compatible: boolean;
  incompatibility_reason?: string | null;
  forge?: ForgeKind | null;
  release_url?: string | null;
  release_notes?: string | null;
  error?: string | null;
}

export interface SelfUpdateInfo {
  current_version: string;
  latest_version?: string | null;
  update_available: boolean;
  release_url?: string | null;
  download_url?: string | null;
  asset_name?: string | null;
  release_notes?: string | null;
  published_at?: string | null;
}

export type MeasurementRole = "unknown" | "raw" | "validation" | "reference" | "custom";

export interface EqState {
  active_eq?: string | null;
  slot_or_preset?: string | null;
  bass_management?: string | null;
  source?: string | null;
}

export interface LibraryMeasurementEntry {
  id: string;
  dir: string;
  label: string;
  created: string;
  modified_unix: number;
  role: MeasurementRole;
  notes?: string | null;
  tags: string[];
  eq_state?: EqState | null;
  validates?: string | null;
  receiver: { model: string | null; host: string | null; firmware: string | null };
  mic: Record<string, unknown>;
  sample_rate: number;
  channels: string[];
  positions: number[];
  response_count: number;
  has_raw_captures: boolean;
  extra?: unknown;
}

export interface MeasurementMetaPatch {
  label?: string;
  role?: MeasurementRole;
  notes?: string | null;
  tags?: string[];
  eq_state?: EqState | null;
  validates?: string | null;
}

export interface LibraryCalibrationEntry {
  id: string;
  path: string;
  title: string;
  target: string;
  channels: string[];
  created: string;
  created_at_unix: number;
  source_app?: string | null;
  measurement_id?: string | null;
  slot_or_preset?: string | null;
  notes?: string | null;
  tags: string[];
}

export interface ActiveMeasurementResponse {
  position: number;
  channel: string;
  reference_index: number;
  ir_id: string;
  length: number;
}

export interface ActiveMeasurementMeta {
  id?: string | null;
  title: string;
  prefix?: string;
  sample_rate: number;
  channels: string[];
  positions: number[];
  responses: ActiveMeasurementResponse[];
  loaded_at_unix: number;
  created?: string;
  role?: MeasurementRole;
  label?: string | null;
  notes?: string | null;
  tags?: string[];
  eq_state?: EqState | null;
  validates?: string | null;
}

export type AppPermission = "dsp" | "measurements" | "files" | "avr:read" | "avr:write";

export interface AppEntry {
  id: string;
  name: string;
  description: string | null;
  version: string | null;
  author?: string | null;
  homepage?: string | null;
  min_impulse_version?: string | null;
  kind: AppKind;
  entry: string;
  source_url: string | null;
  source?: AppSource | null;
  linked_path?: string | null;
  sha256: string | null;
  installed_at_unix: number;
  requested_permissions?: AppPermission[];
  granted_permissions?: AppPermission[];
  accepts?: string[];
  roles?: string[];
  url: string;
}

export const api = {
  discover: (host?: string) => invoke<ReceiverInfo[]>("discover", { host: host ?? null }),
  receiverVolume: (host: string) => invoke<number>("receiver_volume", { host }),
  receiverSpeakers: (host: string, audysseyPort: number | null = null, diracPort: number | null = null) =>
    invoke<string[]>("receiver_speakers", { host, audysseyPort, diracPort }),
  captureDevices: () => invoke<DeviceInfo[]>("capture_devices"),
  micCheck: (device: string, channel: number, exclusive: boolean, seconds = 3) =>
    invoke<MicCheck>("mic_check", { device, channel, exclusive, seconds }),
  startAudyssey: (host: string, port: number) => invoke<SessionView>("start_audyssey", { host, port }),
  startUsb: (cfg: UsbStart) => invoke<SessionView>("start_usb", { cfg }),
  discoverCoreelec: () => invoke<CoreelecDevice[]>("discover_coreelec"),
  testCoreelec: (host: string, port: number, user: string | null = null, password: string | null = null) =>
    invoke<string>("test_coreelec", { host, port, user, password }),
  startCoreelec: (cfg: CoreelecStart) => invoke<SessionView>("start_coreelec", { cfg }),
  measure: (position: number) => invoke<SessionView>("measure", { position }),
  levelStep: (levelDb: number, gains: [number, number][]) => invoke<LevelStep>("level_step", { levelDb, gains }),
  useLevel: (levelDb: number, gains: [number, number][]) => invoke<SessionView>("use_level", { levelDb, gains }),
  skipLevel: () => invoke<SessionView>("skip_level"),
  audysseySubLevel: (sub: number) => invoke<void>("audyssey_sub_level", { sub }),
  showMainWindow: () => invoke<void>("show_main_window"),
  cancel: () => invoke<void>("cancel"),
  restart: () => invoke<SessionView>("restart"),
  deletePosition: (position: number) => invoke<SessionView>("delete_position", { position }),
  ackRestore: () => invoke<SessionView>("ack_restore"),
  releaseReceiver: () => invoke<SessionView>("release_receiver"),
  save: (dir: string, overwrite: boolean, exports: Exports) => invoke<SaveResult>("save", { dir, overwrite, exports }),
  sessionReview: () => invoke<ReviewData>("session_review"),
  loadReview: (dir: string) => invoke<ReviewData>("load_review", { dir }),
  loadSessionToWorkspace: () => invoke<ActiveMeasurementMeta>("load_session_to_workspace"),
  loadDirToWorkspace: (dir: string) => invoke<ActiveMeasurementMeta>("load_dir_to_workspace", { dir }),
  listLibraryMeasurements: () => invoke<LibraryMeasurementEntry[]>("list_library_measurements"),
  loadLibraryMeasurement: (id: string, prefix?: string | null) =>
    invoke<ActiveMeasurementMeta>("load_library_measurement", { id, prefix: prefix ?? null }),
  updateMeasurementMeta: (id: string, patch: MeasurementMetaPatch) =>
    invoke<LibraryMeasurementEntry>("update_measurement_meta", { id, patch }),
  importMeasurementDir: (dir: string, label?: string | null, role?: MeasurementRole | null) =>
    invoke<LibraryMeasurementEntry>("import_measurement_dir", {
      dir,
      label: label ?? null,
      role: role ?? null,
    }),
  deleteLibraryMeasurement: (id: string) => invoke<void>("delete_library_measurement", { id }),
  listLibraryCalibrations: () => invoke<LibraryCalibrationEntry[]>("list_library_calibrations"),
  deleteLibraryCalibration: (id: string) => invoke<void>("delete_library_calibration", { id }),
  endSession: () => invoke<void>("end_session"),
  sessionView: () => invoke<SessionView>("session_view"),
  toolkitInfo: () => invoke<ToolkitInfo>("toolkit_info"),
  listApps: () => invoke<AppEntry[]>("list_apps"),
  installAppUrl: (url: string, name?: string | null) =>
    invoke<AppEntry>("install_app_url", { url, name: name ?? null }),
  installAppPath: (path: string, name?: string | null) =>
    invoke<AppEntry>("install_app_path", { path, name: name ?? null }),
  linkAppDir: (path: string, name?: string | null) =>
    invoke<AppEntry>("link_app_dir", { path, name: name ?? null }),
  checkImpulseUpdate: () => invoke<SelfUpdateInfo>("check_impulse_update"),
  openExternalUrl: (url: string) => invoke<void>("open_external_url", { url }),
  checkAppUpdates: () => invoke<AppUpdateInfo[]>("check_app_updates"),
  refreshApp: (id: string) => invoke<AppEntry>("refresh_app", { id }),
  removeApp: (id: string) => invoke<void>("remove_app", { id }),
  setAppPermissions: (id: string, permissions: AppPermission[]) =>
    invoke<AppEntry>("set_app_permissions", { id, permissions }),
  appBridgeCall: (appId: string, namespace: string, op: string, payload: Record<string, unknown> = {}) =>
    invoke<unknown>("app_bridge_call", { appId, namespace, op, payload }),
  openAppWindow: (id: string) => invoke<void>("open_app_window", { id }),
  inspectAvrUploadStatus: (
    host: string,
    audysseyPort: number | null = null,
    diracPort: number | null = null,
    diracRestPort: number | null = null,
  ) => invoke<AvrUploadStatus>("inspect_avr_upload_status", { host, audysseyPort, diracPort, diracRestPort }),
  inspectUploadFile: (path: string, options: AudysseyCompileOptions | null = null) =>
    invoke<UploadPackagePreview>("inspect_upload_file", { path, options }),
  uploadAudyssey: (req: AudysseyUploadRequest) => invoke<UploadExecutionResult>("upload_audyssey", { req }),
  uploadDirac: (req: DiracUploadRequest) => invoke<UploadExecutionResult>("upload_dirac", { req }),
  probeMinidsp: (host: string, port: number | null = 5380) =>
    invoke<ProbedMiniDspDevice[]>("probe_minidsp", { host, port }),
  minidspStatus: (host: string, port: number | null = 5380, deviceIndex = 0) =>
    invoke<MiniDspDeviceStatus>("minidsp_status", { host, port, deviceIndex }),
  uploadMinidsp: (req: MiniDspUploadRequest) =>
    invoke<MiniDspUploadResult>("upload_minidsp", { req }),
};

export function onMeasureEvent(cb: (e: MeasureEvent) => void): Promise<UnlistenFn> {
  return listen<MeasureEvent>("measure-event", (e) => cb(e.payload));
}

export function onUploadEvent(cb: (e: UploadEvent) => void): Promise<UnlistenFn> {
  return listen<UploadEvent>("upload-event", (e) => cb(e.payload));
}

export function onUploadStaged(cb: (preview: UploadPackagePreview) => void): Promise<UnlistenFn> {
  return listen<UploadPackagePreview>("upload-staged", (e) => cb(e.payload));
}

/** Errors arrive as the backend's text; show them as they are. */
export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e);
}
