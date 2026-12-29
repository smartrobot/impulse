<script setup lang="ts">
// Guided 4-step IMPULSE AVR Upload workflow:
//   1. Receiver → 2. Load & Inspect Filters → 3. Target & Options → 4. Upload & Verify
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { open } from "@tauri-apps/plugin-dialog";
import Button from "primevue/button";
import Checkbox from "primevue/checkbox";
import InputText from "primevue/inputtext";
import Message from "primevue/message";
import Tag from "primevue/tag";
import {
  api,
  errorText,
  onUploadEvent,
  type AudysseyChannelOptions,
  type AudysseyCompileOptions,
  type AvrUploadStatus,
  type UploadExecutionResult,
  type UploadPackagePreview,
} from "../api";
import { useDialog } from "../dialog/useDialog";
import { useReceivers } from "../stores/receivers";
import { useApps } from "../stores/apps";
import ReceiverPanel from "../measure/ReceiverPanel.vue";
import FilterPreviewChart from "./FilterPreviewChart.vue";
import { simState } from "../previewMock";
import type { UnlistenFn } from "@tauri-apps/api/event";

type Stage = "receiver" | "load" | "target" | "transfer";

const { confirm, alert } = useDialog();
const rx = useReceivers();
const appsStore = useApps();

const stage = ref<Stage>("receiver");
const avrStatus = ref<AvrUploadStatus | null>(null);
const probingAvr = ref(false);
const probeError = ref<string | null>(null);

const pkg = ref<UploadPackagePreview | null>(null);
const loadingFile = ref(false);
const fileError = ref<string | null>(null);

const CROSSOVER_OPTIONS = [40, 60, 80, 90, 100, 110, 120, 150, 200, 250];
const LPF_OPTIONS = [80, 90, 100, 110, 120, 150, 200, 250];

// Audyssey/Denon speaker pairs that must share size and crossover in SET_SETDAT.
const AUDYSSEY_STEREO_PAIRS: Record<string, string> = {
  FL: "FR", FR: "FL",
  SLA: "SRA", SRA: "SLA",
  SBL: "SBR", SBR: "SBL",
  FHL: "FHR", FHR: "FHL",
  FWL: "FWR", FWR: "FWL",
  TFL: "TFR", TFR: "TFL",
  TML: "TMR", TMR: "TML",
  TRL: "TRR", TRR: "TRL",
  RHL: "RHR", RHR: "RHL",
  FDL: "FDR", FDR: "FDL",
  SDL: "SDR", SDR: "SDL",
  BDL: "BDR", BDR: "BDL",
  SHL: "SHR", SHR: "SHL",
};

function clampAudysseyDistance(v: number): number {
  if (!Number.isFinite(v)) return 0;
  return Math.round(Math.min(18, Math.max(0, v)) * 100) / 100;
}

function clampAudysseyTrim(v: number): number {
  if (!Number.isFinite(v)) return 0;
  return Math.round(Math.min(12, Math.max(-12, v)) * 2) / 2;
}

function fmtHz(hz: number): string {
  if (hz >= 19950) return "20 kHz";
  if (hz >= 1000) return `${(hz / 1000).toFixed(hz % 1000 === 0 ? 0 : 1)} kHz`;
  return `${Math.round(hz)} Hz`;
}

interface EditableChannelRow {
  channel: string;
  speaker_type: string;
  distance_m: number;
  trim_db: number;
  crossover_hz: number | null;
  midrange_compensation: boolean;
  rolloff_hz: number;
}

// Audyssey target & filter options
const targetPreset = ref<number>(1);
const audyHfRolloff = ref<number>(1);
const audyPairLrHpf = ref<boolean>(true);
const audyChannels = ref<Record<string, EditableChannelRow>>({});
const chartRef = ref<InstanceType<typeof FilterPreviewChart> | null>(null);
const recompiling = ref(false);
let recompileTimer: ReturnType<typeof setTimeout> | null = null;
const audyDynEq = ref(false);
const audyDynEqRef = ref<number>(0);
const audyDynVol = ref(false);
const audyDynVolSet = ref<"L" | "M" | "H">("M");
const audyLfc = ref(false);
const audyLfcLevel = ref<number>(4);
const audyApplyBass = ref(true);
const audySubOutput = ref<"LFE" | "LFE+Main">("LFE");
const audyLpfLfe = ref<number>(120);

// Dirac target options
const targetDiracSlot = ref<number>(0);
const diracName = ref("IMPULSE Calibration");
const diracDescription = ref("");
const diracReplace = ref(false);
const diracMute = ref(true);
const diracActivate = ref(false);

// Transfer state
const uploading = ref(false);
const progressLabel = ref("");
const progressDone = ref(0);
const progressTotal = ref(0);
const progressLog = ref<string[]>([]);
const uploadResult = ref<UploadExecutionResult | null>(null);
const uploadError = ref<string | null>(null);

let unlisten: UnlistenFn | null = null;

const STEP_ITEMS: { id: Stage; num: number; label: string }[] = [
  { id: "receiver", num: 1, label: "Receiver" },
  { id: "load", num: 2, label: "Load & Inspect" },
  { id: "target", num: 3, label: "Target & Options" },
  { id: "transfer", num: 4, label: "Upload & Verify" },
];

const stageRank = (s: Stage) => (s === "receiver" ? 1 : s === "load" ? 2 : s === "target" ? 3 : 4);

const progressPct = computed(() => {
  if (uploadResult.value) return 100;
  if (!progressTotal.value) return 0;
  return Math.min(100, Math.round((progressDone.value / progressTotal.value) * 100));
});

const avrChannelMap = computed(() => {
  const m = new Map<string, { distance_m: number | null; level_db: number | null }>();
  for (const s of avrStatus.value?.channel_settings ?? []) {
    m.set(s.channel, { distance_m: s.distance_m, level_db: s.level_db });
  }
  return m;
});

const compatibility = computed(() => {
  const issues: { severity: "warn" | "error"; text: string }[] = [];
  if (!pkg.value) return issues;
  for (const w of pkg.value.warnings) {
    issues.push({ severity: "warn", text: w });
  }
  const st = avrStatus.value;
  if (!st) return issues;
  if (pkg.value.target === "audyssey" && !st.audyssey_available) {
    issues.push({ severity: "error", text: "Receiver did not answer on Audyssey interface (:1256)." });
  }
  if (pkg.value.target === "dirac" && !st.dirac_available) {
    issues.push({ severity: "error", text: "Receiver does not advertise Dirac Live (DiracIO)." });
  }
  if (pkg.value.target === "dirac" && st.dirac_engine_rate_hz && Math.abs(st.dirac_engine_rate_hz - 48000) > 1) {
    issues.push({
      severity: "error",
      text: `Dirac engine is at ${st.dirac_engine_rate_hz.toFixed(0)} Hz (must be 48000 Hz before uploading).`,
    });
  }
  if (st.channels.length) {
    const avrSet = new Set(st.channels);
    const missing = pkg.value.channels.map((c) => c.channel).filter((id) => !avrSet.has(id));
    if (missing.length) {
      issues.push({
        severity: "warn",
        text: `Channels in file not currently active on AVR: ${missing.join(", ")}.`,
      });
    }
  }
  return issues;
});

const hasBlockingError = computed(() => compatibility.value.some((i) => i.severity === "error"));

const selectedDiracSlotInfo = computed(
  () => avrStatus.value?.dirac_slots.find((s) => s.index === targetDiracSlot.value) ?? null,
);

const canStartUpload = computed(() => {
  if (!rx.selected?.host || !pkg.value || uploading.value || hasBlockingError.value) return false;
  if (pkg.value.target === "dirac") {
    if (!diracName.value.trim()) return false;
    if (selectedDiracSlotInfo.value?.occupied && !diracReplace.value) return false;
  }
  return true;
});

async function refreshAvrStatus() {
  if (!rx.selected?.host) {
    avrStatus.value = null;
    return;
  }
  probingAvr.value = true;
  probeError.value = null;
  try {
    const st = await api.inspectAvrUploadStatus(
      rx.selected.host,
      rx.selected.audyssey_port,
      rx.selected.dirac_port,
      rx.selected.dirac_rest_port,
    );
    avrStatus.value = st;
    if (st.speaker_preset === 1 || st.speaker_preset === 2) {
      targetPreset.value = st.speaker_preset;
    }
  } catch (e) {
    probeError.value = errorText(e);
  } finally {
    probingAvr.value = false;
  }
}

watch(
  () => rx.selected?.host,
  (host) => {
    if (host) {
      void refreshAvrStatus();
      if (stage.value === "receiver") stage.value = "load";
    }
  },
  { immediate: true },
);

onMounted(async () => {
  unlisten = await onUploadEvent((e) => {
    if (e.kind === "step") {
      progressLabel.value = e.label;
      progressDone.value = e.completed;
      progressTotal.value = e.total;
      progressLog.value.push(`[${e.completed}/${e.total}] ${e.label}`);
    } else {
      progressLog.value.push(e.line);
    }
  });
});

onBeforeUnmount(() => {
  if (recompileTimer) clearTimeout(recompileTimer);
  unlisten?.();
  unlisten = null;
});

function receiverChosen() {
  if (uploading.value) return;
  void refreshAvrStatus();
  stage.value = "load";
}

async function pickCalibrationFile() {
  const chosen = await open({
    multiple: false,
    directory: false,
    title: "Select calibration file (.ady or .impcal.json)",
    filters: [
      { name: "All Calibration Files (.ady, .impcal.json)", extensions: ["ady", "json"] },
      { name: "Audyssey File (.ady)", extensions: ["ady"] },
      { name: "IMPULSE Calibration JSON (.impcal.json)", extensions: ["json"] },
    ],
  });
  if (typeof chosen !== "string") return;
  await loadFile(chosen);
}

function buildAudysseyCompileOptions(): AudysseyCompileOptions {
  const channels: Record<string, AudysseyChannelOptions> = {};
  for (const [id, row] of Object.entries(audyChannels.value)) {
    const isSub = id.startsWith("SW") || row.speaker_type === "E";
    channels[id] = {
      speaker_type: row.speaker_type,
      distance_m: Number.isFinite(row.distance_m) ? clampAudysseyDistance(row.distance_m) : null,
      trim_db: Number.isFinite(row.trim_db) ? clampAudysseyTrim(row.trim_db) : null,
      crossover_hz: isSub || row.speaker_type === "L" ? null : row.crossover_hz,
      midrange_compensation: isSub ? false : row.midrange_compensation,
      rolloff_hz: Number.isFinite(row.rolloff_hz) && row.rolloff_hz > 20 ? row.rolloff_hz : null,
    };
  }
  return {
    hf_rolloff_type: audyHfRolloff.value,
    pair_lr_hpf: audyPairLrHpf.value,
    channels,
  };
}

function populateEditableChannels(preview: UploadPackagePreview) {
  const next: Record<string, EditableChannelRow> = {};
  for (const ch of preview.channels) {
    const isSub = ch.channel.startsWith("SW") || ch.speaker_type === "E";
    next[ch.channel] = {
      channel: ch.channel,
      speaker_type: ch.speaker_type ?? (isSub ? "E" : "S"),
      distance_m: ch.distance_m ?? 3.0,
      trim_db: ch.trim_db ?? 0.0,
      crossover_hz: isSub || ch.speaker_type === "L" ? null : (ch.crossover_hz ?? 80),
      midrange_compensation: Boolean(ch.midrange_compensation),
      rolloff_hz: ch.rolloff_hz ?? (isSub ? 250 : 20000),
    };
  }
  audyChannels.value = next;
}

async function recompileAdyPreview() {
  if (!pkg.value || !pkg.value.is_ady) return;
  recompiling.value = true;
  fileError.value = null;
  try {
    const updated = await api.inspectUploadFile(pkg.value.path, buildAudysseyCompileOptions());
    pkg.value = updated;
  } catch (e) {
    fileError.value = errorText(e);
  } finally {
    recompiling.value = false;
  }
}

function scheduleAdyRecompile(immediate = false) {
  if (!pkg.value?.is_ady) return;
  if (recompileTimer) clearTimeout(recompileTimer);
  if (immediate) {
    void recompileAdyPreview();
  } else {
    recompileTimer = setTimeout(() => {
      void recompileAdyPreview();
    }, 180);
  }
}

function setAllMrc(enabled: boolean) {
  for (const row of Object.values(audyChannels.value)) {
    if (!row.channel.startsWith("SW") && row.speaker_type !== "E") {
      row.midrange_compensation = enabled;
    }
  }
  scheduleAdyRecompile(true);
}

const curtainByChannel = computed<Record<string, number>>(() => {
  const out: Record<string, number> = {};
  for (const [id, row] of Object.entries(audyChannels.value)) {
    out[id] = row.rolloff_hz;
  }
  return out;
});

function onCurtainUpdate(channels: string[], hz: number) {
  for (const ch of channels) {
    const row = audyChannels.value[ch];
    if (row) row.rolloff_hz = hz;
  }
}

function onCurtainCommit(channels: string[], hz: number) {
  onCurtainUpdate(channels, hz);
  scheduleAdyRecompile(true);
}

function focusChannelOnChart(ch: string) {
  chartRef.value?.soloChannel(ch);
}

function onSpeakerTypeChange(row: EditableChannelRow) {
  if (row.speaker_type === "L") {
    row.crossover_hz = null;
  } else if (row.speaker_type === "S" && row.crossover_hz === null) {
    row.crossover_hz = 80;
  }
  const partnerId = AUDYSSEY_STEREO_PAIRS[row.channel];
  const partner = partnerId ? audyChannels.value[partnerId] : undefined;
  if (partner && partner.speaker_type !== "E") {
    partner.speaker_type = row.speaker_type;
    partner.crossover_hz = row.crossover_hz;
  }
}

function onCrossoverChange(row: EditableChannelRow) {
  const partnerId = AUDYSSEY_STEREO_PAIRS[row.channel];
  const partner = partnerId ? audyChannels.value[partnerId] : undefined;
  if (partner && partner.speaker_type === "S") {
    partner.crossover_hz = row.crossover_hz;
  }
}

function onDistanceBlur(row: EditableChannelRow) {
  row.distance_m = clampAudysseyDistance(row.distance_m);
}

function onTrimBlur(row: EditableChannelRow) {
  row.trim_db = clampAudysseyTrim(row.trim_db);
}

function applyPreview(preview: UploadPackagePreview) {
  fileError.value = null;
  uploadResult.value = null;
  uploadError.value = null;
  pkg.value = preview;
  if (preview.target === "audyssey") {
    if (preview.preset === 1 || preview.preset === 2) targetPreset.value = preview.preset;
    audyHfRolloff.value = preview.hf_rolloff_type ?? 1;
    audyPairLrHpf.value = preview.pair_lr_hpf ?? true;
    populateEditableChannels(preview);
    audyDynEq.value = preview.dynamic_eq;
    audyDynEqRef.value = preview.dynamic_eq_ref_level ?? 0;
    audyDynVol.value = preview.dynamic_volume;
    audyDynVolSet.value =
      preview.dynamic_volume_setting === "L" || preview.dynamic_volume_setting === "H"
        ? preview.dynamic_volume_setting
        : "M";
    audyLfc.value = preview.lfc;
    audyLfcLevel.value = preview.lfc_level ?? 4;
    audySubOutput.value = preview.subwoofer_output?.toLowerCase().includes("main") ? "LFE+Main" : "LFE";
    audyLpfLfe.value = preview.lpf_for_lfe ?? 120;
    audyApplyBass.value = Boolean(preview.subwoofer_output || preview.lpf_for_lfe);
  } else {
    audyChannels.value = {};
    targetDiracSlot.value = preview.dirac_slot ?? 0;
    diracName.value = preview.title || "IMPULSE Calibration";
    diracDescription.value = preview.dirac_description ?? "";
    diracReplace.value = false;
  }
}

watch(
  () => appsStore.stagedUpload,
  (staged) => {
    if (!staged) return;
    applyPreview(staged.preview);
    stage.value = rx.selected ? "load" : "receiver";
    appsStore.clearStagedUpload();
  },
  { immediate: true },
);

async function loadFile(path: string) {
  loadingFile.value = true;
  fileError.value = null;
  uploadResult.value = null;
  uploadError.value = null;
  try {
    const preview = await api.inspectUploadFile(path);
    applyPreview(preview);
  } catch (e) {
    fileError.value = errorText(e);
  } finally {
    loadingFile.value = false;
  }
}

async function startUpload() {
  if (!rx.selected || !pkg.value || !canStartUpload.value) return;
  const targetDesc =
    pkg.value.target === "audyssey"
      ? `Audyssey Speaker Preset ${targetPreset.value} on ${rx.selected.model ?? rx.selected.host}`
      : `Dirac Slot ${targetDiracSlot.value + 1} (${diracName.value}) on ${rx.selected.model ?? rx.selected.host}`;
  const go = await confirm(
    "Upload calibration to AVR",
    `Write "${pkg.value.title}" (${pkg.value.channels.length} channels) to ${targetDesc}?`,
    "Upload now",
  );
  if (!go) return;

  stage.value = "transfer";
  uploading.value = true;
  uploadResult.value = null;
  uploadError.value = null;
  progressLabel.value = "Preparing transfer…";
  progressDone.value = 0;
  progressTotal.value = 0;
  progressLog.value = [];

  try {
    if (pkg.value.target === "audyssey") {
      uploadResult.value = await api.uploadAudyssey({
        host: rx.selected.host,
        audyssey_port: rx.selected.audyssey_port,
        path: pkg.value.path,
        preset: targetPreset.value,
        dynamic_eq: audyDynEq.value,
        dynamic_eq_ref_level: audyDynEqRef.value,
        dynamic_volume: audyDynVol.value,
        dynamic_volume_setting: audyDynVolSet.value,
        lfc: audyLfc.value,
        lfc_level: audyLfcLevel.value,
        apply_bass_settings: audyApplyBass.value,
        subwoofer_output: audyApplyBass.value ? audySubOutput.value : null,
        lpf_for_lfe: audyApplyBass.value ? audyLpfLfe.value : null,
        options: buildAudysseyCompileOptions(),
      });
    } else {
      if (!rx.selected.dirac_port) {
        throw "Selected receiver does not advertise a DiracIO port.";
      }
      uploadResult.value = await api.uploadDirac({
        host: rx.selected.host,
        dirac_port: rx.selected.dirac_port,
        dirac_rest_port: rx.selected.dirac_rest_port,
        path: pkg.value.path,
        slot: targetDiracSlot.value,
        name: diracName.value.trim(),
        description: diracDescription.value.trim() || null,
        replace_existing: diracReplace.value,
        mute: diracMute.value,
        activate: diracActivate.value,
      });
    }
    void refreshAvrStatus();
  } catch (e) {
    uploadError.value = errorText(e);
    await alert("Upload failed", "The transfer stopped and cleanup was attempted. Check the receiver.", uploadError.value);
  } finally {
    uploading.value = false;
  }
}

function resetUpload() {
  pkg.value = null;
  uploadResult.value = null;
  uploadError.value = null;
  progressLog.value = [];
  stage.value = rx.selected ? "load" : "receiver";
}

function fmtDelta(fileVal: number | null, avrVal: number | null, decimals = 2): string {
  if (fileVal === null || avrVal === null) return "";
  const d = fileVal - avrVal;
  if (Math.abs(d) < 0.05) return "";
  return `(${d > 0 ? "+" : ""}${d.toFixed(decimals)})`;
}
</script>

<template>
  <section class="workflow" data-testid="upload-panel">
    <!-- Top 4-Step Guided Upload Stepper -->
    <nav class="stepper" aria-label="Upload workflow steps">
      <div class="steps-track">
        <button
          v-for="item in STEP_ITEMS"
          :key="item.id"
          :class="[
            'step-chip',
            {
              active: stage === item.id,
              done: stageRank(stage) > item.num || (item.id === 'transfer' && !!uploadResult),
            },
          ]"
          :disabled="
            uploading ||
            (item.id === 'load' && !rx.selected) ||
            (item.id === 'target' && (!rx.selected || !pkg)) ||
            (item.id === 'transfer' && !uploadResult && !uploadError && !uploading)
          "
          @click="stage = item.id"
        >
          <span class="step-num">{{ stageRank(stage) > item.num || (item.id === "transfer" && !!uploadResult) ? "✓" : item.num }}</span>
          <span>{{ item.label }}</span>
        </button>
      </div>

      <div class="stepper-actions">
        <span v-if="rx.selected" class="rx-pill mono">
          {{ rx.selected.model ?? rx.selected.host }}
          <template v-if="avrStatus?.speaker_preset"> · Preset {{ avrStatus.speaker_preset }}</template>
        </span>
        <Button
          v-if="rx.selected && !uploading"
          label="Refresh AVR"
          icon="pi pi-refresh"
          severity="secondary"
          text
          size="small"
          :loading="probingAvr"
          @click="refreshAvrStatus"
        />
      </div>
    </nav>

    <!-- STAGE 1: SELECT RECEIVER -->
    <div v-if="stage === 'receiver'" class="stage-pane">
      <div class="card stage-card">
        <ReceiverPanel :locked="uploading" @select="receiverChosen" />
        <div v-if="rx.selected" class="stage-footer">
          <Button label="Continue to Load & Inspect →" @click="stage = 'load'" />
        </div>
      </div>
    </div>

    <!-- STAGE 2: LOAD & INSPECT CALIBRATION -->
    <div v-if="stage === 'load' && rx.selected" class="stage-pane">
      <!-- Live AVR Read-Only Status Strip -->
      <div class="card status-card" data-testid="avr-upload-status">
        <div class="card-head">
          <h2>Receiver Status</h2>
          <div class="status-pills">
            <Tag v-if="avrStatus?.speaker_preset" severity="info" :value="`Active: Preset ${avrStatus.speaker_preset}`" />
            <Tag v-if="avrStatus?.active_eq" severity="secondary" :value="avrStatus.active_eq" />
            <Tag
              v-if="avrStatus"
              :severity="avrStatus.audyssey_available ? 'success' : 'secondary'"
              :value="avrStatus.audyssey_available ? `Audyssey ${avrStatus.audyssey_eq_type ?? 'Ready'}` : 'Audyssey unavailable'"
            />
            <Tag
              v-if="avrStatus?.dirac_available"
              :severity="avrStatus.dirac_engine_rate_hz && Math.abs(avrStatus.dirac_engine_rate_hz - 48000) > 1 ? 'danger' : 'success'"
              :value="`Dirac ${avrStatus.dirac_slots.length} slots · ${avrStatus.dirac_engine_rate_hz ? `${(avrStatus.dirac_engine_rate_hz / 1000).toFixed(0)} kHz` : 'Ready'}`"
            />
          </div>
        </div>
        <Message v-if="probeError" severity="warn" :closable="false">{{ probeError }}</Message>
        <Message v-for="n in avrStatus?.notes ?? []" :key="n" severity="warn" :closable="false">{{ n }}</Message>
      </div>

      <!-- File Picker Card -->
      <div class="card picker-card">
        <div class="card-head">
          <div>
            <h2>Calibration Package</h2>
            <small class="muted">Supports <code>.ady</code> and <code>.impcal.json</code> calibration files.</small>
          </div>
          <div class="picker-actions">
            <Button
              data-testid="pick-upload-file"
              :label="pkg ? 'Change file…' : 'Open calibration file…'"
              icon="pi pi-folder-open"
              :loading="loadingFile"
              @click="pickCalibrationFile"
            />
            <template v-if="simState.enabled">
              <Button
                data-testid="sim-load-audyssey"
                label="Demo .impcal.json (Audyssey)"
                severity="secondary"
                outlined
                size="small"
                @click="loadFile('/sim/demo-audyssey.impcal.json')"
              />
              <Button
                data-testid="sim-load-dirac"
                label="Demo .impcal.json (Dirac)"
                severity="secondary"
                outlined
                size="small"
                @click="loadFile('/sim/demo-dirac.impcal.json')"
              />
            </template>
          </div>
        </div>
        <Message v-if="fileError" severity="error" :closable="false">{{ fileError }}</Message>

        <template v-if="pkg">
          <div class="pkg-summary" data-testid="upload-pkg-summary">
            <div class="pkg-title-row">
              <strong>{{ pkg.title }}</strong>
              <Tag :severity="pkg.target === 'dirac' ? 'info' : 'warn'" :value="pkg.format_label" />
              <Tag v-if="pkg.dirac_is_mimo" severity="success" value="MIMO / Cross-channel" />
              <span class="muted small mono">{{ pkg.channels.length }} channels</span>
              <span v-if="pkg.model" class="muted small">· {{ pkg.model }}</span>
            </div>
            <p v-if="pkg.notes" class="muted small">{{ pkg.notes }}</p>
          </div>

          <Message
            v-for="(issue, i) in compatibility"
            :key="i"
            :severity="issue.severity"
            :closable="false"
          >
            {{ issue.text }}
          </Message>

          <!-- Audyssey .ady Filter Curve Options -->
          <div v-if="pkg.target === 'audyssey' && pkg.is_ady" class="ady-toolbar" data-testid="ady-filter-options">
            <label class="tool-group">
              <span class="muted small">HF Roll-Off</span>
              <select
                v-model.number="audyHfRolloff"
                data-testid="ady-hf-rolloff"
                class="mini-select"
                @change="scheduleAdyRecompile(true)"
              >
                <option :value="0">Flat (Off)</option>
                <option :value="1">HF Roll-off 1</option>
                <option :value="2">HF Roll-off 2</option>
              </select>
            </label>

            <label class="opt-row small">
              <Checkbox
                v-model="audyPairLrHpf"
                binary
                input-id="opt-lr-hpf"
                data-testid="ady-pair-lr"
                @update:model-value="scheduleAdyRecompile(true)"
              />
              <span>Pair L/R low-end roll-off</span>
            </label>

            <div class="tool-group">
              <span class="muted small">Midrange Comp</span>
              <Button label="All On" severity="secondary" size="small" outlined @click="setAllMrc(true)" />
              <Button label="All Off" severity="secondary" size="small" outlined @click="setAllMrc(false)" />
            </div>
          </div>

          <!-- Interactive Pre-Upload Filter Frequency Response Graph -->
          <FilterPreviewChart
            ref="chartRef"
            :freqs-hz="pkg.freqs_hz"
            :traces="pkg.traces"
            :curtain-enabled="Boolean(pkg.target === 'audyssey' && pkg.is_ady)"
            :curtain-by-channel="curtainByChannel"
            @update:curtain="onCurtainUpdate"
            @commit:curtain="onCurtainCommit"
          />

          <!-- Channel Settings Table (Editable for Audyssey) -->
          <div class="table-wrap">
            <table class="ch-table" data-testid="upload-channel-table">
              <thead>
                <tr v-if="pkg.target === 'audyssey'">
                  <th>Channel</th>
                  <th>Size</th>
                  <th>Distance (m)</th>
                  <th>Trim (dB)</th>
                  <th>Crossover</th>
                  <th v-if="pkg.is_ady">MRC (2 kHz)</th>
                  <th v-if="pkg.is_ady">Curtain (Hz)</th>
                  <th>Filter</th>
                </tr>
                <tr v-else>
                  <th>Channel</th>
                  <th>Input Gain</th>
                  <th>Input Delay</th>
                  <th>Filter</th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="ch in pkg.channels" :key="ch.channel">
                  <td class="mono"><strong>{{ ch.channel }}</strong></td>
                  <template v-if="pkg.target === 'audyssey' && audyChannels[ch.channel]">
                    <td>
                      <span v-if="ch.channel.startsWith('SW') || audyChannels[ch.channel].speaker_type === 'E'">Sub</span>
                      <select
                        v-else
                        v-model="audyChannels[ch.channel].speaker_type"
                        class="mini-select"
                        :aria-label="`${ch.channel} size`"
                        @change="onSpeakerTypeChange(audyChannels[ch.channel])"
                      >
                        <option value="S">Small</option>
                        <option value="L">Large</option>
                      </select>
                    </td>
                    <td class="mono">
                      <input
                        v-model.number="audyChannels[ch.channel].distance_m"
                        type="number"
                        step="0.01"
                        min="0"
                        max="18"
                        class="num-input"
                        :aria-label="`${ch.channel} distance`"
                        @blur="onDistanceBlur(audyChannels[ch.channel])"
                      />
                      <span v-if="fmtDelta(audyChannels[ch.channel].distance_m, avrChannelMap.get(ch.channel)?.distance_m ?? null, 2)" class="muted delta">
                        {{ fmtDelta(audyChannels[ch.channel].distance_m, avrChannelMap.get(ch.channel)?.distance_m ?? null, 2) }}
                      </span>
                    </td>
                    <td class="mono">
                      <input
                        v-model.number="audyChannels[ch.channel].trim_db"
                        type="number"
                        step="0.5"
                        min="-12"
                        max="12"
                        class="num-input"
                        :aria-label="`${ch.channel} trim`"
                        @blur="onTrimBlur(audyChannels[ch.channel])"
                      />
                      <span v-if="fmtDelta(audyChannels[ch.channel].trim_db, avrChannelMap.get(ch.channel)?.level_db ?? null, 1)" class="muted delta">
                        {{ fmtDelta(audyChannels[ch.channel].trim_db, avrChannelMap.get(ch.channel)?.level_db ?? null, 1) }}
                      </span>
                    </td>
                    <td class="mono">
                      <select
                        v-if="!ch.channel.startsWith('SW') && audyChannels[ch.channel].speaker_type === 'S'"
                        v-model.number="audyChannels[ch.channel].crossover_hz"
                        class="mini-select"
                        :aria-label="`${ch.channel} crossover`"
                        @change="onCrossoverChange(audyChannels[ch.channel])"
                      >
                        <option v-for="hz in CROSSOVER_OPTIONS" :key="hz" :value="hz">{{ hz }} Hz</option>
                      </select>
                      <span v-else class="muted">—</span>
                    </td>
                    <td v-if="pkg.is_ady">
                      <input
                        v-if="!ch.channel.startsWith('SW') && audyChannels[ch.channel].speaker_type !== 'E'"
                        v-model="audyChannels[ch.channel].midrange_compensation"
                        type="checkbox"
                        :data-testid="`mrc-${ch.channel}`"
                        :aria-label="`${ch.channel} midrange compensation`"
                        @change="scheduleAdyRecompile(true)"
                      />
                      <span v-else class="muted">—</span>
                    </td>
                    <td v-if="pkg.is_ady" class="mono">
                      <button
                        type="button"
                        class="curtain-chip mono"
                        :data-testid="`curtain-${ch.channel}`"
                        :title="`Solo ${ch.channel} on graph to drag its curtain`"
                        @click="focusChannelOnChart(ch.channel)"
                      >
                        {{ fmtHz(audyChannels[ch.channel].rolloff_hz) }}
                      </button>
                    </td>
                    <td class="mono muted">{{ ch.filter_taps }} taps{{ ch.has_flat_curve ? " (Ref + Flat)" : "" }}</td>
                  </template>
                  <template v-else>
                    <td class="mono">{{ ch.gain_db !== null ? `${ch.gain_db >= 0 ? "+" : ""}${ch.gain_db.toFixed(1)} dB` : "0.0 dB" }}</td>
                    <td class="mono">{{ ch.delay_ms !== null ? `${ch.delay_ms.toFixed(2)} ms` : "0.00 ms" }}</td>
                    <td class="mono muted">{{ ch.filter_taps }} taps · 4-layer MRFIR</td>
                  </template>
                </tr>
              </tbody>
            </table>
          </div>
        </template>
      </div>

      <div class="stage-footer">
        <Button label="← Back to Receiver" severity="secondary" text @click="stage = 'receiver'" />
        <Button
          v-if="pkg"
          data-testid="goto-target"
          label="Continue to Target & Options →"
          :disabled="hasBlockingError"
          @click="stage = 'target'"
        />
      </div>
    </div>

    <!-- STAGE 3: TARGET PRESET / SLOT & OPTIONS -->
    <div v-if="stage === 'target' && rx.selected && pkg" class="stage-pane">
      <!-- Audyssey Options -->
      <div v-if="pkg.target === 'audyssey'" class="card options-card" data-testid="audyssey-upload-options">
        <h2>Audyssey Target Preset &amp; Options</h2>
        <div class="slot-grid">
          <button
            v-for="p in [1, 2]"
            :key="p"
            type="button"
            :data-testid="`preset-${p}`"
            :class="['slot-card', { selected: targetPreset === p }]"
            @click="targetPreset = p"
          >
            <div class="slot-head">
              <strong>Speaker Preset {{ p }}</strong>
              <Tag v-if="avrStatus?.speaker_preset === p" severity="info" value="Currently active" />
            </div>
            <small class="muted">Flashes settings, display curves &amp; 32/44.1/48 kHz XT32 filters to Preset {{ p }}.</small>
          </button>
        </div>

        <div class="opt-list">
          <div class="opt-row">
            <Checkbox v-model="audyDynEq" binary input-id="opt-dyneq" />
            <label for="opt-dyneq">Dynamic EQ</label>
            <select
              v-if="audyDynEq"
              v-model.number="audyDynEqRef"
              data-testid="audy-dyneq-ref"
              class="mini-select"
              aria-label="Dynamic EQ reference level offset"
            >
              <option :value="0">Ref Offset 0 dB</option>
              <option :value="5">Ref Offset 5 dB</option>
              <option :value="10">Ref Offset 10 dB</option>
              <option :value="15">Ref Offset 15 dB</option>
            </select>
          </div>
          <div class="opt-row">
            <Checkbox v-model="audyDynVol" binary input-id="opt-dynvol" />
            <label for="opt-dynvol">Dynamic Volume</label>
            <select v-if="audyDynVol" v-model="audyDynVolSet" class="mini-select" aria-label="Dynamic Volume level">
              <option value="L">Light</option>
              <option value="M">Medium</option>
              <option value="H">Heavy</option>
            </select>
          </div>
          <div class="opt-row">
            <Checkbox v-model="audyLfc" binary input-id="opt-lfc" />
            <label for="opt-lfc">Audyssey LFC (Low Frequency Containment)</label>
            <select
              v-if="audyLfc"
              v-model.number="audyLfcLevel"
              data-testid="audy-lfc-level"
              class="mini-select"
              aria-label="Audyssey LFC containment level"
            >
              <option v-for="lvl in [1, 2, 3, 4, 5, 6, 7]" :key="lvl" :value="lvl">Level {{ lvl }}</option>
            </select>
          </div>
          <div class="opt-row">
            <Checkbox v-model="audyApplyBass" binary input-id="opt-bass" />
            <label for="opt-bass">Apply bass settings</label>
            <template v-if="audyApplyBass">
              <select v-model="audySubOutput" class="mini-select" aria-label="Subwoofer output mode">
                <option value="LFE">LFE</option>
                <option value="LFE+Main">LFE+Main</option>
              </select>
              <select v-model.number="audyLpfLfe" class="mini-select" aria-label="LPF for LFE">
                <option v-for="hz in LPF_OPTIONS" :key="hz" :value="hz">LPF {{ hz }} Hz</option>
              </select>
            </template>
          </div>
        </div>
      </div>

      <!-- Dirac Options -->
      <div v-else class="card options-card" data-testid="dirac-upload-options">
        <h2>Dirac Live Target Slot &amp; Options</h2>
        <div class="slot-grid">
          <button
            v-for="idx in [0, 1, 2]"
            :key="idx"
            type="button"
            :data-testid="`dirac-slot-${idx}`"
            :class="['slot-card', { selected: targetDiracSlot === idx }]"
            @click="targetDiracSlot = idx; diracReplace = false"
          >
            <div class="slot-head">
              <strong>Slot {{ idx + 1 }}</strong>
              <Tag
                v-if="avrStatus?.dirac_slots.find((s) => s.index === idx)?.active"
                severity="success"
                value="Active"
              />
              <Tag
                v-else-if="avrStatus?.dirac_slots.find((s) => s.index === idx)?.occupied"
                severity="warn"
                value="Occupied"
              />
              <Tag v-else severity="secondary" value="Empty" />
            </div>
            <small class="muted mono">
              {{ avrStatus?.dirac_slots.find((s) => s.index === idx)?.name || "Empty slot" }}
            </small>
          </button>
        </div>

        <div class="field-grid">
          <label class="field">
            <span class="muted small">Slot name</span>
            <InputText v-model="diracName" data-testid="dirac-slot-name" placeholder="IMPULSE Calibration" />
          </label>
          <label class="field">
            <span class="muted small">Description</span>
            <InputText v-model="diracDescription" placeholder="Optional description" />
          </label>
        </div>

        <div class="opt-list">
          <label v-if="selectedDiracSlotInfo?.occupied" class="opt-row warn-row">
            <Checkbox v-model="diracReplace" binary input-id="opt-replace" data-testid="dirac-replace" />
            <span>Overwrite existing slot "{{ selectedDiracSlotInfo.name }}"</span>
          </label>
          <label class="opt-row">
            <Checkbox v-model="diracMute" binary input-id="opt-mute" />
            <span>Mute receiver during transfer (recommended)</span>
          </label>
          <label class="opt-row">
            <Checkbox v-model="diracActivate" binary input-id="opt-activate" />
            <span>Activate slot immediately after upload (native import + select)</span>
          </label>
        </div>
      </div>

      <div class="stage-footer">
        <Button label="← Back to Inspect" severity="secondary" text @click="stage = 'load'" />
        <Button
          data-testid="start-upload"
          label="Upload to AVR →"
          icon="pi pi-upload"
          :disabled="!canStartUpload"
          @click="startUpload"
        />
      </div>
    </div>

    <!-- STAGE 4: UPLOAD & VERIFY -->
    <div v-if="stage === 'transfer'" class="stage-pane">
      <div class="card transfer-card" data-testid="upload-transfer">
        <div class="card-head">
          <h2>{{ uploading ? "Uploading to AVR…" : uploadResult ? "Upload Verified" : "Upload Stopped" }}</h2>
          <Tag
            v-if="uploadResult"
            severity="success"
            :value="`${uploadResult.filters_sent} filter blocks verified`"
          />
          <Tag v-else-if="uploading" severity="info" :value="`${progressPct}%`" />
          <Tag v-else severity="danger" value="Failed" />
        </div>

        <div class="upload-bar" role="progressbar" :aria-valuenow="progressPct" aria-valuemin="0" aria-valuemax="100">
          <div :class="['upload-bar-fill', { done: !!uploadResult, failed: !!uploadError }]" :style="{ width: `${progressPct}%` }" />
        </div>
        <p v-if="uploading && progressLabel" class="muted small mono">{{ progressLabel }}</p>

        <Message v-if="uploadError" severity="error" :closable="false">{{ uploadError }}</Message>

        <div v-if="uploadResult" class="success-box" data-testid="upload-success">
          <strong>{{ uploadResult.summary }}</strong>
          <ul>
            <li v-for="d in uploadResult.details" :key="d">{{ d }}</li>
          </ul>
          <div class="actions">
            <Button
              data-testid="verify-post-eq"
              label="Verify with Post-EQ Measurement →"
              icon="pi pi-chart-line"
              @click="appsStore.requestPostEqVerify()"
            />
            <Button label="Upload Another File" severity="secondary" outlined @click="resetUpload" />
          </div>
        </div>

        <pre v-if="progressLog.length" class="log mono">{{ progressLog.join("\n") }}</pre>

        <div v-if="!uploading && !uploadResult" class="actions">
          <Button label="← Back to Options" severity="secondary" outlined @click="stage = 'target'" />
        </div>
      </div>
    </div>

    <Transition name="toast-fade">
      <div v-if="recompiling" class="status-toast" role="status" aria-live="polite">
        <i class="pi pi-spin pi-spinner" />
        <span>Updating curves…</span>
      </div>
    </Transition>
  </section>
</template>

<style scoped>
.workflow {
  display: grid;
  gap: 16px;
  padding: 6px 8px 24px;
  max-width: 1180px;
  margin: 0 auto;
}
.stepper {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 8px 12px;
  border-radius: 12px;
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  flex-wrap: wrap;
}
.steps-track { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.step-chip {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  padding: 6px 12px;
  border-radius: 999px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--imp-muted);
  font-size: 0.82rem;
  font-weight: 500;
  cursor: pointer;
}
.step-chip:disabled { cursor: default; opacity: 0.45; }
.step-chip.active {
  background: rgba(242, 169, 44, 0.14);
  border-color: rgba(242, 169, 44, 0.55);
  color: var(--imp-gold-hi);
  opacity: 1;
}
.step-chip.done { color: var(--imp-text); opacity: 0.9; }
.step-num {
  width: 20px;
  height: 20px;
  border-radius: 999px;
  display: inline-grid;
  place-items: center;
  font-size: 0.74rem;
  font-weight: 700;
  background: var(--imp-surface-3);
  color: var(--imp-text);
}
.step-chip.active .step-num { background: var(--imp-gold); color: #0a0a0b; }
.step-chip.done .step-num { background: rgba(74, 222, 128, 0.2); color: var(--imp-green); }
.stepper-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.rx-pill {
  font-size: 0.76rem;
  padding: 4px 10px;
  border-radius: 999px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  color: var(--imp-muted);
}

.stage-pane { display: grid; gap: 14px; }
.stage-card { display: grid; gap: 14px; max-width: 820px; }
.stage-footer { display: flex; justify-content: flex-end; gap: 10px; align-items: center; }

.card-head { display: flex; align-items: center; justify-content: space-between; gap: 10px; flex-wrap: wrap; }
.card-head h2 { margin: 0; }
.status-card, .picker-card, .options-card, .transfer-card { display: grid; gap: 14px; }
.status-pills, .picker-actions, .actions { display: flex; gap: 8px; flex-wrap: wrap; align-items: center; }

.pkg-summary {
  padding: 10px 14px;
  border-radius: 10px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  display: grid;
  gap: 4px;
}
.pkg-title-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }

.table-wrap { overflow-x: auto; }
.ch-table { width: 100%; border-collapse: collapse; font-size: 0.84rem; }
.ch-table th, .ch-table td {
  padding: 7px 10px;
  border-bottom: 1px solid var(--imp-border);
  text-align: left;
  white-space: nowrap;
}
.ch-table th { color: var(--imp-muted); font-weight: 600; font-size: 0.76rem; text-transform: uppercase; letter-spacing: 0.04em; }

.slot-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 10px; }
.slot-card {
  display: grid;
  gap: 6px;
  padding: 12px 14px;
  border-radius: 10px;
  border: 1px solid var(--imp-border);
  background: var(--imp-surface-2);
  color: var(--imp-text);
  text-align: left;
  cursor: pointer;
}
.slot-card:hover { border-color: var(--imp-border-hi); }
.slot-card.selected {
  border-color: var(--imp-gold);
  background: rgba(242, 169, 44, 0.09);
  box-shadow: inset 0 0 0 1px rgba(242, 169, 44, 0.4);
}
.slot-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; }

.field-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(240px, 1fr)); gap: 12px; }
.field { display: grid; gap: 4px; }

.opt-list { display: grid; gap: 10px; }
.opt-row { display: inline-flex; align-items: center; gap: 8px; font-size: 0.88rem; cursor: pointer; }
.warn-row { color: var(--imp-gold-hi); font-weight: 500; }
.mini-select {
  background: var(--imp-surface-2);
  color: var(--imp-text);
  border: 1px solid var(--imp-border);
  border-radius: 6px;
  padding: 3px 8px;
  font-size: 0.82rem;
}
.ady-toolbar {
  display: flex;
  align-items: center;
  gap: 14px;
  flex-wrap: wrap;
  padding: 10px 12px;
  border-radius: 10px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
}
.tool-group {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}
.num-input {
  width: 68px;
  background: var(--imp-surface-2);
  color: var(--imp-text);
  border: 1px solid var(--imp-border);
  border-radius: 6px;
  padding: 3px 6px;
  font-size: 0.82rem;
  font-family: inherit;
}
.curtain-chip {
  padding: 2px 8px;
  border-radius: 6px;
  border: 1px solid var(--imp-border);
  background: var(--imp-surface-2);
  color: var(--imp-gold-hi);
  font-size: 0.78rem;
  cursor: pointer;
}
.curtain-chip:hover {
  border-color: var(--imp-gold);
}
.delta {
  margin-left: 5px;
  font-size: 0.76rem;
}
.status-toast {
  position: fixed;
  right: 22px;
  bottom: 22px;
  z-index: 60;
  pointer-events: none;
  display: inline-flex;
  align-items: center;
  gap: 8px;
  padding: 9px 14px;
  border-radius: 10px;
  background: rgba(20, 26, 38, 0.94);
  border: 1px solid rgba(59, 140, 230, 0.5);
  color: var(--imp-blue-hi);
  font-size: 0.84rem;
  font-weight: 500;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.45);
}
.toast-fade-enter-active,
.toast-fade-leave-active {
  transition: opacity 0.14s ease, transform 0.14s ease;
}
.toast-fade-enter-from,
.toast-fade-leave-to {
  opacity: 0;
  transform: translateY(6px);
}

.success-box {
  display: grid;
  gap: 10px;
  padding: 14px 16px;
  border-radius: 10px;
  background: rgba(74, 222, 128, 0.07);
  border: 1px solid rgba(74, 222, 128, 0.35);
}
.upload-bar {
  height: 10px;
  border-radius: 999px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  overflow: hidden;
}
.upload-bar-fill {
  height: 100%;
  border-radius: 999px;
  background: var(--imp-gold);
  transition: width 0.16s ease-out, background-color 0.2s ease;
}
.upload-bar-fill.done { background: var(--imp-green); }
.upload-bar-fill.failed { background: #ef4444; }
.success-box ul { margin: 0; padding-left: 1.2rem; display: grid; gap: 4px; font-size: 0.86rem; }
.log {
  margin: 0;
  padding: 10px 12px;
  border-radius: 8px;
  background: #0d0d12;
  border: 1px solid var(--imp-border);
  max-height: 220px;
  overflow-y: auto;
  font-size: 0.76rem;
  color: var(--imp-muted);
}
.small { font-size: 0.82rem; }
</style>
