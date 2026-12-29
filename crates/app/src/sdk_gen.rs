//! Auto-generates `sdk/src/types.ts` directly from the Rust SDK types via `ts-rs`.
//!
//! Run `UPDATE_SDK_TYPES=1 cargo test -p avrcal-app sdk_types_match_rust` whenever
//! any Rust request/response struct changes. CI runs `cargo test --workspace`
//! without `UPDATE_SDK_TYPES` so Rust and TypeScript can never drift out of sync.

use crate::app_bridge::{
    AppPermissionsInfo, AvrUploadStatusOptions, CalibrationGetReply, DebugReply, DeletedReply, DenonVolumeReply,
    ListMeasurementsFilter, LoadMeasurementOptions, PathReply, PermissionRequestReply, PickerRequest, ReadBytesReply,
    ReadTextReply, SaveCalibrationOptions, StageUploadReply, StorageSetReply, WriteFileReply,
};
use crate::apps::{AppKind, AppPermission, InstalledApp};
use crate::commands::ReceiverInfo;
use crate::controller::SessionView;
use crate::dsp_api::{
    ActiveMeasurementMeta, ActiveMeasurementResponse, AddSplOffsetRequest, AlignSearchRequest,
    ApplyCalibrationRequest, AverageRequest, BandDecayReply, BandDecayRequest, BiquadResponseReply,
    BiquadResponseRequest, CoherenceRequest, ConvolveRequest, CrossCorrelateRequest, CrossoverRequest,
    DeconvolveRequest, DeleteIrRequest, DiracDecomposeRequest, DiracLayerInput, DiracReconstructReply,
    DiracReconstructRequest, EtcReply, ExcessGroupDelayRequest, FdwRequest, FftRequest, FilterSamplesRequest,
    FractionalDelayRequest, GroupDelayReply, GroupDelayRequest, ImpulseInfo, IrOutputReply, IrWindowReply,
    IrWindowRequest, IrWindowResponse, IrWindowStoredResponse, IrWithRateRequest, LevelReply, LevelRequest,
    LogGridReply, LogGridRequest, MinPhaseRequest, MinPhaseResponse, OffsetTimeZeroRequest, OptimizeBiquadsRequest,
    PchipInterpReply, PchipInterpRequest, PhaseReply, PutIrRequest, RemovedReply, ResampleFirReply, ResampleFirRequest,
    RolloffRequest, SamplesReply, SimpleIrRequest, SmoothReply, SmoothRequest, SoftLimitReply, SoftLimitRequest,
    StepResponseRequest, StoredIr, StoredIrRefReply, StoredIrSummary, SweepHarmonicsRequest, SynthesizeFirRequest,
    TargetCurveReply, TargetCurveRequest, TraceOpRequest, UnwrapPhaseRequest, WaterfallRequest,
    WaveletSpectrogramRequest, XoSumRequest, Xt32DecomposeReply, Xt32DecomposeRequest, Xt32ReconstructReply,
    Xt32ReconstructRequest,
};
use crate::forge::{AppSource, ForgeKind};
use crate::library::{
    LibraryCalibrationEntry, LibraryMeasurementEntry, MeasurementMetaPatch, SaveCalibrationMeta,
    SaveMeasurementRequest, SaveMeasurementResponseInput,
};
use crate::positions::{PositionState, PositionView};
use crate::review::{ChannelTrace, PolarityInfo, ReviewData};
use crate::upload::{AvrChannelSnapshot, AvrUploadStatus, DiracSlotSummary};
use avrcal_dirac_filters::design::{CellDesign, LayerDesign};
use avrcal_dsp::align::DelayPolarityResult;
use avrcal_dsp::analysis::{CrossCorrelationResult, SchroederDecay, WaterfallResult};
use avrcal_dsp::biquad::{BiquadBounds, BiquadCoeffs, CrossoverShape, FilterKind, OptimizeBiquadsResult};
use avrcal_dsp::diagnostics::{
    BandDecayEntry, CoherenceResult, ExcessGroupDelayResult, SweepHarmonicsResult, WaveletSpectrogramResult,
};
use avrcal_dsp::fft::FrequencyResponse;
use avrcal_dsp::fir::{ConvolveMode, FirPhaseMode};
use avrcal_dsp::phase::PhaseDecomposition;
use avrcal_dsp::smoothing::SmoothingKind;
use avrcal_dsp::trace::{AverageMode, ComplexCurve, LevelWeighting, RolloffEdges, TraceOp};
use avrcal_dsp::window::{IrWindowConfig, WindowKind};
use avrcal_measurement::manifest::{EqState, MeasurementRole, Mic, Receiver, Scale};
use avrcal_sources::receiver_sweep::MiniDspLevelAdjustment;
use avrcal_sources::{ChannelStatus, PositionReport};
use ts_rs::TS;

fn push_decl<T: TS>(out: &mut String, cfg: &ts_rs::Config) {
    let decl = T::decl(cfg);
    let trimmed = decl.trim();
    if trimmed.starts_with("export ") {
        out.push_str(trimmed);
    } else {
        out.push_str("export ");
        out.push_str(trimmed);
    }
    out.push('\n');
}

/// Render the full generated TypeScript definitions for `impulse-sdk`.
pub fn generate_sdk_types() -> String {
    let cfg = ts_rs::Config::default();
    let mut out = String::with_capacity(32 * 1024);
    out.push_str(
        "// AUTO-GENERATED from Rust types via `ts-rs` — DO NOT EDIT BY HAND.\n\
         // Regenerate with: UPDATE_SDK_TYPES=1 cargo test -p avrcal-app sdk_types_match_rust\n\n\
         export type JsonValue =\n\
         \x20 | number\n\
         \x20 | string\n\
         \x20 | boolean\n\
         \x20 | Array<JsonValue>\n\
         \x20 | { [key in string]?: JsonValue }\n\
         \x20 | null;\n\n",
    );

    // Core DSP types (`avrcal-dsp` + `avrcal-dirac-filters`)
    out.push_str("// --- Core DSP Types ---\n");
    push_decl::<FrequencyResponse>(&mut out, &cfg);
    push_decl::<WindowKind>(&mut out, &cfg);
    push_decl::<IrWindowConfig>(&mut out, &cfg);
    push_decl::<PhaseDecomposition>(&mut out, &cfg);
    push_decl::<SmoothingKind>(&mut out, &cfg);
    push_decl::<BiquadCoeffs>(&mut out, &cfg);
    push_decl::<FilterKind>(&mut out, &cfg);
    push_decl::<CrossoverShape>(&mut out, &cfg);
    push_decl::<BiquadBounds>(&mut out, &cfg);
    push_decl::<OptimizeBiquadsResult>(&mut out, &cfg);
    push_decl::<ComplexCurve>(&mut out, &cfg);
    push_decl::<TraceOp>(&mut out, &cfg);
    push_decl::<AverageMode>(&mut out, &cfg);
    push_decl::<LevelWeighting>(&mut out, &cfg);
    push_decl::<RolloffEdges>(&mut out, &cfg);
    push_decl::<DelayPolarityResult>(&mut out, &cfg);
    push_decl::<FirPhaseMode>(&mut out, &cfg);
    push_decl::<ConvolveMode>(&mut out, &cfg);
    push_decl::<CrossCorrelationResult>(&mut out, &cfg);
    push_decl::<SchroederDecay>(&mut out, &cfg);
    push_decl::<WaterfallResult>(&mut out, &cfg);
    push_decl::<ExcessGroupDelayResult>(&mut out, &cfg);
    push_decl::<WaveletSpectrogramResult>(&mut out, &cfg);
    push_decl::<BandDecayEntry>(&mut out, &cfg);
    push_decl::<CoherenceResult>(&mut out, &cfg);
    push_decl::<SweepHarmonicsResult>(&mut out, &cfg);
    push_decl::<LayerDesign>(&mut out, &cfg);
    push_decl::<CellDesign>(&mut out, &cfg);
    out.push('\n');

    // Measurements, Session, Review, Hardware & Upload
    out.push_str("// --- Measurements, Session & Hardware Types ---\n");
    push_decl::<MeasurementRole>(&mut out, &cfg);
    push_decl::<EqState>(&mut out, &cfg);
    push_decl::<Receiver>(&mut out, &cfg);
    push_decl::<Mic>(&mut out, &cfg);
    push_decl::<Scale>(&mut out, &cfg);
    push_decl::<ChannelStatus>(&mut out, &cfg);
    push_decl::<PositionReport>(&mut out, &cfg);
    push_decl::<PositionState>(&mut out, &cfg);
    push_decl::<PositionView>(&mut out, &cfg);
    push_decl::<MiniDspLevelAdjustment>(&mut out, &cfg);
    push_decl::<SessionView>(&mut out, &cfg);
    push_decl::<PolarityInfo>(&mut out, &cfg);
    push_decl::<ChannelTrace>(&mut out, &cfg);
    push_decl::<ReviewData>(&mut out, &cfg);
    push_decl::<avrcal_discovery::Brand>(&mut out, &cfg);
    push_decl::<avrcal_discovery::ControlProtocol>(&mut out, &cfg);
    push_decl::<ReceiverInfo>(&mut out, &cfg);
    push_decl::<AvrChannelSnapshot>(&mut out, &cfg);
    push_decl::<DiracSlotSummary>(&mut out, &cfg);
    push_decl::<AvrUploadStatus>(&mut out, &cfg);
    out.push('\n');

    // Apps, Libraries & Bridge Types
    out.push_str("// --- Apps, Libraries & Bridge Types ---\n");
    push_decl::<AppPermission>(&mut out, &cfg);
    push_decl::<AppKind>(&mut out, &cfg);
    push_decl::<ForgeKind>(&mut out, &cfg);
    push_decl::<AppSource>(&mut out, &cfg);
    push_decl::<InstalledApp>(&mut out, &cfg);
    push_decl::<AppPermissionsInfo>(&mut out, &cfg);
    push_decl::<PermissionRequestReply>(&mut out, &cfg);
    push_decl::<StorageSetReply>(&mut out, &cfg);
    push_decl::<PickerRequest>(&mut out, &cfg);
    push_decl::<PathReply>(&mut out, &cfg);
    push_decl::<ReadTextReply>(&mut out, &cfg);
    push_decl::<WriteFileReply>(&mut out, &cfg);
    push_decl::<ReadBytesReply>(&mut out, &cfg);
    push_decl::<ListMeasurementsFilter>(&mut out, &cfg);
    push_decl::<LoadMeasurementOptions>(&mut out, &cfg);
    push_decl::<LibraryMeasurementEntry>(&mut out, &cfg);
    push_decl::<MeasurementMetaPatch>(&mut out, &cfg);
    push_decl::<SaveMeasurementResponseInput>(&mut out, &cfg);
    push_decl::<SaveMeasurementRequest>(&mut out, &cfg);
    push_decl::<LibraryCalibrationEntry>(&mut out, &cfg);
    push_decl::<SaveCalibrationMeta>(&mut out, &cfg);
    push_decl::<SaveCalibrationOptions>(&mut out, &cfg);
    push_decl::<CalibrationGetReply>(&mut out, &cfg);
    push_decl::<DeletedReply>(&mut out, &cfg);
    push_decl::<StageUploadReply>(&mut out, &cfg);
    push_decl::<AvrUploadStatusOptions>(&mut out, &cfg);
    push_decl::<DenonVolumeReply>(&mut out, &cfg);
    push_decl::<DebugReply>(&mut out, &cfg);
    out.push('\n');

    // DSP Workspace, Requests & Replies
    out.push_str("// --- DSP Workspace, Requests & Replies ---\n");
    push_decl::<ImpulseInfo>(&mut out, &cfg);
    push_decl::<StoredIr>(&mut out, &cfg);
    push_decl::<StoredIrSummary>(&mut out, &cfg);
    push_decl::<ActiveMeasurementResponse>(&mut out, &cfg);
    push_decl::<ActiveMeasurementMeta>(&mut out, &cfg);
    push_decl::<RemovedReply>(&mut out, &cfg);
    push_decl::<LogGridReply>(&mut out, &cfg);
    push_decl::<IrWindowResponse>(&mut out, &cfg);
    push_decl::<IrWindowStoredResponse>(&mut out, &cfg);
    push_decl::<IrWindowReply>(&mut out, &cfg);
    push_decl::<SamplesReply>(&mut out, &cfg);
    push_decl::<StoredIrRefReply>(&mut out, &cfg);
    push_decl::<IrOutputReply>(&mut out, &cfg);
    push_decl::<SmoothReply>(&mut out, &cfg);
    push_decl::<MinPhaseResponse>(&mut out, &cfg);
    push_decl::<BiquadResponseReply>(&mut out, &cfg);
    push_decl::<LevelReply>(&mut out, &cfg);
    push_decl::<TargetCurveReply>(&mut out, &cfg);
    push_decl::<SoftLimitReply>(&mut out, &cfg);
    push_decl::<ResampleFirReply>(&mut out, &cfg);
    push_decl::<Xt32DecomposeReply>(&mut out, &cfg);
    push_decl::<Xt32ReconstructReply>(&mut out, &cfg);
    push_decl::<DiracReconstructReply>(&mut out, &cfg);
    push_decl::<EtcReply>(&mut out, &cfg);
    push_decl::<PhaseReply>(&mut out, &cfg);
    push_decl::<GroupDelayReply>(&mut out, &cfg);
    push_decl::<PchipInterpReply>(&mut out, &cfg);
    push_decl::<BandDecayReply>(&mut out, &cfg);
    push_decl::<PutIrRequest>(&mut out, &cfg);
    push_decl::<DeleteIrRequest>(&mut out, &cfg);
    push_decl::<LogGridRequest>(&mut out, &cfg);
    push_decl::<PchipInterpRequest>(&mut out, &cfg);
    push_decl::<FftRequest>(&mut out, &cfg);
    push_decl::<IrWindowRequest>(&mut out, &cfg);
    push_decl::<OffsetTimeZeroRequest>(&mut out, &cfg);
    push_decl::<SimpleIrRequest>(&mut out, &cfg);
    push_decl::<IrWithRateRequest>(&mut out, &cfg);
    push_decl::<AddSplOffsetRequest>(&mut out, &cfg);
    push_decl::<FractionalDelayRequest>(&mut out, &cfg);
    push_decl::<FdwRequest>(&mut out, &cfg);
    push_decl::<SmoothRequest>(&mut out, &cfg);
    push_decl::<MinPhaseRequest>(&mut out, &cfg);
    push_decl::<UnwrapPhaseRequest>(&mut out, &cfg);
    push_decl::<GroupDelayRequest>(&mut out, &cfg);
    push_decl::<ExcessGroupDelayRequest>(&mut out, &cfg);
    push_decl::<StepResponseRequest>(&mut out, &cfg);
    push_decl::<BandDecayRequest>(&mut out, &cfg);
    push_decl::<WaterfallRequest>(&mut out, &cfg);
    push_decl::<WaveletSpectrogramRequest>(&mut out, &cfg);
    push_decl::<CrossCorrelateRequest>(&mut out, &cfg);
    push_decl::<CoherenceRequest>(&mut out, &cfg);
    push_decl::<SweepHarmonicsRequest>(&mut out, &cfg);
    push_decl::<BiquadResponseRequest>(&mut out, &cfg);
    push_decl::<CrossoverRequest>(&mut out, &cfg);
    push_decl::<FilterSamplesRequest>(&mut out, &cfg);
    push_decl::<OptimizeBiquadsRequest>(&mut out, &cfg);
    push_decl::<SynthesizeFirRequest>(&mut out, &cfg);
    push_decl::<ConvolveRequest>(&mut out, &cfg);
    push_decl::<DeconvolveRequest>(&mut out, &cfg);
    push_decl::<TraceOpRequest>(&mut out, &cfg);
    push_decl::<AverageRequest>(&mut out, &cfg);
    push_decl::<ApplyCalibrationRequest>(&mut out, &cfg);
    push_decl::<LevelRequest>(&mut out, &cfg);
    push_decl::<RolloffRequest>(&mut out, &cfg);
    push_decl::<TargetCurveRequest>(&mut out, &cfg);
    push_decl::<SoftLimitRequest>(&mut out, &cfg);
    push_decl::<XoSumRequest>(&mut out, &cfg);
    push_decl::<AlignSearchRequest>(&mut out, &cfg);
    push_decl::<ResampleFirRequest>(&mut out, &cfg);
    push_decl::<Xt32DecomposeRequest>(&mut out, &cfg);
    push_decl::<Xt32ReconstructRequest>(&mut out, &cfg);
    push_decl::<DiracDecomposeRequest>(&mut out, &cfg);
    push_decl::<DiracLayerInput>(&mut out, &cfg);
    push_decl::<DiracReconstructRequest>(&mut out, &cfg);
    out.push('\n');

    out.push_str(SDK_INTERFACE_BLOCK);
    out
}

const SDK_INTERFACE_BLOCK: &str = r#"// --- Runtime SDK Interface (`window.impulse`) ---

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
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp_api::DspRuntime;
    use serde_json::json;
    use std::path::PathBuf;

    fn snake_to_camel(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut upper = false;
        for ch in s.chars() {
            if ch == '_' {
                upper = true;
            } else if upper {
                out.push(ch.to_ascii_uppercase());
                upper = false;
            } else {
                out.push(ch);
            }
        }
        out
    }

    #[test]
    fn sdk_covers_all_dsp_endpoints_and_js_bridge() {
        let rt = DspRuntime::new();
        let info = rt.dispatch("info", json!({})).unwrap();
        let endpoints: Vec<String> = info["dsp_endpoints"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert!(!endpoints.is_empty());

        let generated = generate_sdk_types();
        let bridge_js = include_str!("../assets/impulse.js");

        for ep in &endpoints {
            let method = snake_to_camel(ep);
            assert!(
                generated.contains(&format!("  {method}(")),
                "generated ImpulseDsp interface is missing method `{method}` for endpoint `{ep}`"
            );
            assert!(
                bridge_js.contains(&format!("dsp(\"{ep}\"")),
                "crates/app/assets/impulse.js is missing bridge wrapper for endpoint `{ep}`"
            );
        }
    }

    #[test]
    fn sdk_types_match_rust() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let target = repo_root.join("sdk/src/types.ts");
        let generated = generate_sdk_types();

        if std::env::var("UPDATE_SDK_TYPES").as_deref() == Ok("1") {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&target, &generated).unwrap();
            return;
        }

        let existing = std::fs::read_to_string(&target).unwrap_or_else(|e| {
            panic!(
                "missing {}: {e}\nRun `UPDATE_SDK_TYPES=1 cargo test -p avrcal-app sdk_types_match_rust` to generate it.",
                target.display()
            )
        });
        assert_eq!(
            existing, generated,
            "sdk/src/types.ts is out of date with Rust types.\nRun `UPDATE_SDK_TYPES=1 cargo test -p avrcal-app sdk_types_match_rust`."
        );
    }
}
