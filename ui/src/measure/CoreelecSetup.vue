<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { open } from "@tauri-apps/plugin-dialog";
import Button from "primevue/button";
import Listbox from "primevue/listbox";
import InputText from "primevue/inputtext";
import Checkbox from "primevue/checkbox";
import Message from "primevue/message";
import Tag from "primevue/tag";
import {
  api,
  errorText,
  type CoreelecDevice,
  type CoreelecLayout,
  type CoreelecMode,
  type CoreelecStart,
  type DeviceInfo,
  type MicCheck,
  type ReceiverInfo,
  type SessionView,
} from "../api";
import { useDialog } from "../dialog/useDialog";
import { useSession } from "../stores/session";
import { useMiniDsp } from "../stores/minidsp";

const props = withDefaults(
  defineProps<{ receiver?: ReceiverInfo | null; mode?: CoreelecMode; avrSpeakers?: string[] }>(),
  { mode: "post_eq", avrSpeakers: () => [] },
);
const emit = defineEmits<{ started: [SessionView] }>();
const { alert } = useDialog();
const session = useSession();
const mdsp = useMiniDsp();

const found = ref<CoreelecDevice[]>([]);
const scanning = ref(false);
const scanError = ref<string | null>(null);
const showAdvanced = ref(false);

const kodiHost = ref("");
const kodiPort = ref("8080");
const kodiUser = ref("");
const kodiPassword = ref("");
const authRequired = ref(false);
const probing = ref(false);
const manualPreset = ref<string>("5.1");
const sweepLevel = ref("-12");
const lfeOffset = ref("-10");
const kodiStatus = ref<{ ok: boolean; text: string } | null>(null);

const isAuthError = (msg: string) => /\b401\b|authentication required|unauthorized/i.test(msg);

const devices = ref<DeviceInfo[]>([]);
const device = ref("");
const channel = ref("1");
const exclusive = ref(true);
const calibration = ref<string | null>(null);
const check = ref<MicCheck | null>(null);
const busy = ref(false);
const error = ref<string | null>(null);

interface LayoutPreset {
  id: string;
  label: string;
  layout: CoreelecLayout;
  atmosSpeakers?: string[];
}

const layoutPresets: LayoutPreset[] = [
  { id: "2.0", label: "2.0 Stereo (FL, FR)", layout: "2.0" },
  { id: "5.1", label: "5.1 (FL, C, FR, SRA, SLA, SW1)", layout: "5.1" },
  { id: "7.1", label: "7.1 (FL, C, FR, SRA, SBR, SBL, SLA, SW1)", layout: "7.1" },
  {
    id: "5.1.2",
    label: "5.1.2 Atmos (+ TFL, TFR)",
    layout: "5.1",
    atmosSpeakers: ["FL", "C", "FR", "SRA", "SLA", "TFL", "TFR", "SW1"],
  },
  {
    id: "5.1.4",
    label: "5.1.4 Atmos (+ TFL, TFR, TRL, TRR)",
    layout: "5.1",
    atmosSpeakers: ["FL", "C", "FR", "SRA", "SLA", "TFL", "TFR", "TRL", "TRR", "SW1"],
  },
  {
    id: "7.1.2",
    label: "7.1.2 Atmos (+ TFL, TFR)",
    layout: "7.1",
    atmosSpeakers: ["FL", "C", "FR", "SRA", "SBR", "SBL", "SLA", "TFL", "TFR", "SW1"],
  },
  {
    id: "7.1.4",
    label: "7.1.4 Atmos (+ TFL, TFR, TRL, TRR)",
    layout: "7.1",
    atmosSpeakers: ["FL", "C", "FR", "SRA", "SBR", "SBL", "SLA", "TFL", "TFR", "TRL", "TRR", "SW1"],
  },
  {
    id: "9.1.4",
    label: "9.1.4 Atmos (+ FWL, FWR, TFL, TFR, TRL, TRR)",
    layout: "7.1",
    atmosSpeakers: ["FL", "C", "FR", "FWL", "FWR", "SRA", "SBR", "SBL", "SLA", "TFL", "TFR", "TRL", "TRR", "SW1"],
  },
  {
    id: "9.1.6",
    label: "9.1.6 Atmos (+ FWL, FWR, TFL, TFR, TML, TMR, TRL, TRR)",
    layout: "7.1",
    atmosSpeakers: ["FL", "C", "FR", "FWL", "FWR", "SRA", "SBR", "SBL", "SLA", "TFL", "TFR", "TML", "TMR", "TRL", "TRR", "SW1"],
  },
];

const selectedManualPreset = computed(
  () => layoutPresets.find((p) => p.id === manualPreset.value) ?? layoutPresets[1],
);

const ATMOS_OBJECT_RE = /^(FWL|FWR|FHL|FHR|TFL|TFR|TML|TMR|TRL|TRR|RHL|RHR)$/;

/** Speakers to sweep, collapsing multiple AVR subs to the single HDMI LFE channel. */
const detectedSweepSpeakers = computed<string[]>(() => {
  if (!props.avrSpeakers.length) return [];
  const out: string[] = [];
  let sawSub = false;
  for (const code of props.avrSpeakers) {
    if (code.startsWith("SW") || code === "LFE") {
      if (!sawSub) {
        out.push("SW1");
        sawSub = true;
      }
    } else {
      out.push(code);
    }
  }
  return out;
});

const effectiveAtmosSpeakers = computed<string[] | null>(() => {
  if (detectedSweepSpeakers.value.length) {
    return detectedSweepSpeakers.value.some((c) => ATMOS_OBJECT_RE.test(c))
      ? detectedSweepSpeakers.value
      : null;
  }
  return selectedManualPreset.value.atmosSpeakers ?? null;
});

/** Automatically derive the LPCM bed layout when the AVR has no heights or wides. */
const effectiveLayout = computed<CoreelecLayout>(() => {
  const spks = detectedSweepSpeakers.value;
  if (!spks.length) return selectedManualPreset.value.layout;
  if (spks.includes("SBL") || spks.includes("SBR")) return "7.1";
  if (spks.length <= 2 && !spks.includes("C") && !spks.includes("SW1")) return "2.0";
  return "5.1";
});

const hasAutoAvrControl = computed(() => {
  const host = props.receiver?.host?.trim();
  if (!host) return false;
  return !props.receiver?.brand || props.receiver.brand === "denon_marantz";
});

const isDirect = (d: DeviceInfo) => d.id.startsWith("hw:");
const isVirtualAudio = (d: DeviceInfo) =>
  /\b(vb-audio|cable output|virtual cable|stereo mix|loopback|blackhole)\b/i.test(d.name);
const label = (d: DeviceInfo) => `${d.name} — ${d.id}${isDirect(d) ? " (direct)" : ""}`;

function pickDevice(d: CoreelecDevice) {
  const changed = kodiHost.value.trim() !== d.host || Number(kodiPort.value) !== d.port;
  kodiHost.value = d.host;
  kodiPort.value = String(d.port);
  if (changed) {
    kodiUser.value = "";
    kodiPassword.value = "";
    authRequired.value = false;
  }
  kodiStatus.value = null;
  void testCoreelec(true);
}

async function scanCoreelec() {
  scanning.value = true;
  scanError.value = null;
  try {
    found.value = await api.discoverCoreelec();
    if (!kodiHost.value.trim() && found.value.length === 1) {
      pickDevice(found.value[0]);
    }
  } catch (e) {
    scanError.value = errorText(e);
  } finally {
    scanning.value = false;
  }
}

onMounted(async () => {
  const loadDevices = async () => {
    try {
      devices.value = await api.captureDevices();
      const preferred =
        devices.value.find((d) => /umik/i.test(d.name) && isDirect(d)) ??
        devices.value.find((d) => /umik/i.test(d.name)) ??
        devices.value.find((d) => !isVirtualAudio(d) && isDirect(d)) ??
        devices.value.find((d) => !isVirtualAudio(d)) ??
        devices.value[0];
      device.value = preferred?.id ?? "";
    } catch (e) {
      error.value = errorText(e);
    }
  };
  await Promise.all([loadDevices(), scanCoreelec()]);
});

async function testCoreelec(silent = false) {
  const host = kodiHost.value.trim();
  if (!host) return;
  probing.value = true;
  if (!silent) {
    busy.value = true;
    kodiStatus.value = null;
  }
  try {
    const reply = await api.testCoreelec(
      host,
      Number(kodiPort.value) || 8080,
      kodiUser.value || null,
      kodiPassword.value || null,
    );
    if (!kodiUser.value && !kodiPassword.value) {
      authRequired.value = false;
    }
    kodiStatus.value = { ok: true, text: reply };
  } catch (e) {
    const msg = errorText(e);
    if (isAuthError(msg)) {
      authRequired.value = true;
      kodiStatus.value = { ok: false, text: "Authentication required — enter Kodi username & password" };
    } else if (!silent) {
      kodiStatus.value = { ok: false, text: msg };
    }
  } finally {
    probing.value = false;
    if (!silent) busy.value = false;
  }
}

async function micCheck() {
  busy.value = true;
  check.value = null;
  try {
    check.value = await api.micCheck(device.value, Number(channel.value), exclusive.value);
  } catch (e) {
    await alert("Mic check failed", "The microphone could not be recorded.", errorText(e));
  } finally {
    busy.value = false;
  }
}

async function pickCalibration() {
  const path = await open({ multiple: false, directory: false, title: "Mic calibration file" });
  if (typeof path === "string") calibration.value = path;
}

async function start() {
  busy.value = true;
  try {
    const receiverHost = props.receiver?.host?.trim() || null;
    const payload: CoreelecStart = {
      mode: props.mode,
      kodi_host: kodiHost.value.trim(),
      kodi_port: Number(kodiPort.value) || 8080,
      kodi_user: kodiUser.value || null,
      kodi_password: kodiPassword.value || null,
      layout: effectiveLayout.value,
      sweep_level_dbfs: Number(sweepLevel.value),
      lfe_offset_db: Number(lfeOffset.value),
      receiver_host: receiverHost,
      device: device.value,
      channel: Number(channel.value),
      exclusive: exclusive.value,
      calibration: calibration.value,
    };
    if (props.receiver?.brand && props.receiver.brand !== "unknown") {
      payload.avr_brand = props.receiver.brand;
    }
    if (effectiveAtmosSpeakers.value) {
      payload.atmos_speakers = effectiveAtmosSpeakers.value;
    }
    if (mdsp.units.length) {
      payload.minidsp_units =
        props.mode === "post_eq"
          ? mdsp.units.map((u) => ({
              ...u,
              safety: {
                ...u.safety,
                raw_prep_mode: "mute_solo_only",
                target_preset: null,
                confirm_overwrite_preset: false,
              },
            }))
          : mdsp.units;
    }
    await session.startCoreelec(payload);
    emit("started", session.view!);
  } catch (e) {
    const msg = errorText(e);
    if (isAuthError(msg)) {
      authRequired.value = true;
      kodiStatus.value = { ok: false, text: "Authentication required — enter Kodi username & password" };
    } else {
      await alert("Cannot start", "The CoreELEC settings were refused.", msg);
    }
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <section class="coreelec card">
    <div class="head">
      <div>
        <h3>CoreELEC / Kodi</h3>
        <small class="muted">
          {{
            mode === "raw"
              ? hasAutoAvrControl
                ? "EQ and bass management are bypassed during sweeps and restored after."
                : "Set your AVR to Pure Direct / EQ Off and choose your speaker layout below."
              : "Measures your active calibration untouched."
          }}
        </small>
      </div>
      <Button
        :label="showAdvanced ? 'Hide advanced' : 'Advanced'"
        icon="pi pi-sliders-h"
        severity="secondary"
        text
        size="small"
        @click="showAdvanced = !showAdvanced"
      />
    </div>

    <Message v-if="error" severity="error" :closable="false">{{ error }}</Message>
    <Message v-if="scanError" severity="warn" :closable="false">{{ scanError }}</Message>

    <!-- 2-column compact studio layout -->
    <div class="two-col">
      <!-- Left: CoreELEC playback target -->
      <div class="pane">
        <div class="pane-title">
          <strong>1. CoreELEC / Kodi Player</strong>
          <Button
            label="Rescan"
            icon="pi pi-refresh"
            data-testid="scan-coreelec"
            severity="secondary"
            text
            size="small"
            :loading="scanning"
            @click="scanCoreelec"
          />
        </div>

        <div v-if="found.length" class="choices">
          <Button
            v-for="d in found"
            :key="`${d.host}:${d.port}`"
            :data-testid="`coreelec-device-${d.host}`"
            severity="secondary"
            outlined
            class="choice"
            :class="{ selected: kodiHost.trim() === d.host && Number(kodiPort) === d.port }"
            :aria-pressed="kodiHost.trim() === d.host && Number(kodiPort) === d.port ? 'true' : 'false'"
            @click="pickDevice(d)"
          >
            <strong>{{ d.name }}</strong>
            <small class="muted mono">
              {{ d.host }}:{{ d.port }}{{ d.http_advertised ? "" : " · enable HTTP remote control" }}
            </small>
          </Button>
        </div>
        <p v-else-if="scanning" class="muted small">Searching via mDNS…</p>

        <div class="row">
          <label class="field">
            <span>Host</span>
            <InputText v-model="kodiHost" placeholder="192.168.1.50" data-testid="kodi-host" class="host" />
          </label>
          <label class="field">
            <span>Port</span>
            <InputText v-model="kodiPort" type="number" min="1" max="65535" data-testid="kodi-port" class="num" />
          </label>
          <Button
            label="Test"
            data-testid="test-coreelec"
            severity="secondary"
            size="small"
            :loading="busy || probing"
            :disabled="!kodiHost.trim()"
            @click="testCoreelec(false)"
          />
        </div>
        <div v-if="authRequired" class="row" data-testid="kodi-auth">
          <label class="field">
            <span>Username</span>
            <InputText v-model="kodiUser" placeholder="kodi" data-testid="kodi-user" class="cred" />
          </label>
          <label class="field">
            <span>Password</span>
            <InputText v-model="kodiPassword" type="password" placeholder="password" data-testid="kodi-password" class="cred" />
          </label>
        </div>
        <Tag
          v-if="kodiStatus"
          :severity="kodiStatus.ok ? 'success' : 'danger'"
          :value="kodiStatus.ok ? `Connected: ${kodiStatus.text}` : kodiStatus.text"
          data-testid="kodi-status"
          class="status-tag"
        />

        <div v-if="detectedSweepSpeakers.length" class="detected-layout" data-testid="detected-layout">
          <span class="muted small">AVR speakers ({{ detectedSweepSpeakers.length }})</span>
          <span class="mono small">{{ detectedSweepSpeakers.join(", ") }}</span>
        </div>
        <label v-else class="field">
          <span>Speaker layout</span>
          <select v-model="manualPreset" data-testid="coreelec-layout" class="layout-select">
            <option v-for="p in layoutPresets" :key="p.id" :value="p.id">{{ p.label }}</option>
          </select>
        </label>
      </div>

      <!-- Right: USB microphone -->
      <div class="pane">
        <div class="pane-title">
          <strong>2. Measurement Microphone</strong>
          <Button
            label="Mic check (3 s)"
            data-testid="mic-check"
            severity="secondary"
            size="small"
            :loading="busy"
            :disabled="!device"
            @click="micCheck"
          />
        </div>

        <Listbox
          v-model="device"
          :options="devices"
          :option-label="label"
          option-value="id"
          data-testid="device"
          list-style="max-height: 120px"
        />

        <div class="row">
          <Button
            :label="calibration ? 'Change 90° cal…' : '90° Calibration file…'"
            severity="secondary"
            size="small"
            @click="pickCalibration"
          />
          <span class="muted small truncate">{{ calibration ?? "optional (recommended — 90° cal file)" }}</span>
        </div>

        <div v-if="check" class="row small">
          <Tag :severity="check.integrity_ok ? 'success' : 'danger'" :value="check.integrity_ok ? 'integrity ok' : 'integrity FAILED'" />
          <span class="mono">{{ check.peak_dbfs.toFixed(1) }} dBFS · {{ check.clipped }} clipped</span>
        </div>
        <pre v-if="check?.errors.length" class="detail">{{ check.errors.join("\n") }}</pre>
      </div>
    </div>

    <!-- Collapsible Advanced row -->
    <div v-if="showAdvanced" class="advanced">
      <label class="field">
        <span>Main (dBFS)</span>
        <InputText v-model="sweepLevel" type="number" min="-40" max="-3" step="1" data-testid="sweep-level" class="num" />
      </label>
      <label class="field">
        <span>LFE offset (dB)</span>
        <InputText v-model="lfeOffset" type="number" min="-24" max="0" step="1" data-testid="lfe-offset" class="num" />
      </label>
      <label class="field">
        <span>Mic Ch</span>
        <InputText v-model="channel" type="number" min="1" data-testid="channel" class="num" />
      </label>
      <label class="check-lbl"><Checkbox v-model="exclusive" binary /> Direct / exclusive access</label>
    </div>

    <Message v-if="mode === 'raw' && mdsp.hasUnconfirmedOverwrite" severity="warn" :closable="false">
      Confirm the MiniDSP spare preset above before starting capture.
    </Message>

    <div class="footer">
      <Button
        label="Start Capture Session →"
        data-testid="start-coreelec"
        :disabled="busy || !device || !kodiHost.trim() || (authRequired && !kodiUser.trim() && !kodiPassword) || (mode === 'raw' && mdsp.hasUnconfirmedOverwrite)"
        @click="start"
      />
    </div>
  </section>
</template>

<style scoped>
.coreelec { display: grid; gap: 14px; }
.head { display: flex; justify-content: space-between; align-items: flex-start; gap: 12px; }
.head-actions { display: flex; align-items: center; gap: 4px; }
.two-col { display: grid; grid-template-columns: 1fr 1fr; gap: 18px; }
@media (max-width: 820px) { .two-col { grid-template-columns: 1fr; } }
.pane { display: grid; gap: 10px; align-content: start; }
.pane-title { display: flex; justify-content: space-between; align-items: center; }
.row { display: flex; gap: 8px; align-items: flex-end; flex-wrap: wrap; }
.field { display: grid; gap: 4px; font-size: 0.8rem; color: var(--imp-muted); }
.host { width: 155px; }
.cred { width: 120px; }
.num { width: 76px; }
.layout-select {
  padding: 7px 10px;
  border-radius: 7px;
  border: 1px solid var(--imp-border-hi);
  background: var(--imp-surface-2);
  color: var(--imp-text);
  font-size: 0.84rem;
}
.detected-layout {
  display: grid;
  gap: 3px;
  padding: 8px 10px;
  border-radius: 8px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
}
.status-tag { justify-self: start; }
.small { font-size: 0.8rem; }
.truncate { max-width: 240px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.advanced {
  display: flex;
  gap: 12px;
  align-items: flex-end;
  flex-wrap: wrap;
  padding-top: 12px;
  border-top: 1px solid var(--imp-border);
}
.check-lbl { display: inline-flex; gap: 8px; align-items: center; font-size: 0.82rem; padding-bottom: 6px; }
.footer { display: flex; justify-content: flex-end; }
</style>
