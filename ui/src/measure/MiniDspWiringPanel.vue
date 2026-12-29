<script setup lang="ts">
// Physical cable wiring for 1..N external MiniDSPs on a single host.
// Strictly hardware & wiring only (Receiver -> MiniDSP Inputs -> Speaker/Sub Outputs).
// Sweep goals (Raw vs Post-EQ) and preset bypasses live in Step 2 (Method & Pattern).
import { computed, ref, watch } from "vue";
import Button from "primevue/button";
import Checkbox from "primevue/checkbox";
import InputText from "primevue/inputtext";
import Message from "primevue/message";
import { errorText } from "../api";
import { normalizeSourceChannel, useMiniDsp, type SignalChainUnit } from "../stores/minidsp";

const props = withDefaults(
  defineProps<{
    avrChannels?: string[];
    expanded?: boolean;
  }>(),
  { avrChannels: () => [], expanded: false },
);

const emit = defineEmits<{
  "update:expanded": [boolean];
}>();

const mdsp = useMiniDsp();

const hostInput = ref(mdsp.host || "");
const portInput = ref(String(mdsp.port || 5380));
const connecting = ref(false);
const connectError = ref<string | null>(null);
const activeTab = ref(0);

const isOpen = computed(() => props.expanded || mdsp.rig.length > 0);

watch(
  () => mdsp.rig.length,
  (len) => {
    if (activeTab.value >= len) activeTab.value = Math.max(0, len - 1);
  },
);

const CHANNEL_NAMES: Record<string, string> = {
  SW1: "Subwoofer (LFE)",
  FL: "Front Left",
  C: "Center",
  FR: "Front Right",
  SLA: "Surround Left",
  SRA: "Surround Right",
  SBL: "Surround Back Left",
  SBR: "Surround Back Right",
  FWL: "Front Wide Left",
  FWR: "Front Wide Right",
  FHL: "Front Height Left",
  FHR: "Front Height Right",
  TFL: "Top Front Left",
  TFR: "Top Front Right",
  TML: "Top Middle Left",
  TMR: "Top Middle Right",
  TRL: "Top Rear Left",
  TRR: "Top Rear Right",
  RHL: "Rear Height Left",
  RHR: "Rear Height Right",
};

const FALLBACK_CHANNELS = [
  "SW1", "FL", "C", "FR", "SLA", "SRA", "SBL", "SBR", "FWL", "FWR", "TFL", "TFR", "TRL", "TRR",
];

function channelOptionLabel(code: string): string {
  const friendly = CHANNEL_NAMES[code];
  return friendly ? `${code} — ${friendly}` : code;
}

const detectedAvrChannels = computed<string[]>(() => {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const ch of props.avrChannels) {
    const norm = normalizeSourceChannel(ch);
    if (!seen.has(norm)) {
      seen.add(norm);
      out.push(norm);
    }
  }
  return out;
});

const avrChannelOptions = computed<string[]>(() => {
  const seen = new Set<string>();
  const out: string[] = [];
  if (detectedAvrChannels.value.includes("SW1")) {
    seen.add("SW1");
    out.push("SW1");
  }
  for (const ch of detectedAvrChannels.value) {
    if (!seen.has(ch)) {
      seen.add(ch);
      out.push(ch);
    }
  }
  for (const ch of FALLBACK_CHANNELS) {
    if (!seen.has(ch)) {
      seen.add(ch);
      out.push(ch);
    }
  }
  return out;
});

const activeUnit = computed<SignalChainUnit | null>(() => mdsp.rig[activeTab.value] ?? null);

function isLinked(u: SignalChainUnit, inIdx: number, outIdx: number): boolean {
  return !!u.config.routing.find((l) => l.input_index === inIdx && l.output_index === outIdx)?.enabled;
}

async function connect() {
  const host = hostInput.value.trim();
  if (!host) return;
  connecting.value = true;
  connectError.value = null;
  try {
    const found = await mdsp.connectHost(host, Number(portInput.value) || 5380, detectedAvrChannels.value);
    activeTab.value = 0;
    if (!found.length) {
      connectError.value = `Connected to ${host}, but no USB MiniDSP devices were found.`;
    }
  } catch (e) {
    connectError.value = errorText(e);
  } finally {
    connecting.value = false;
  }
}

function setMasterVolume(rigIndex: number, raw: string | undefined) {
  if (raw === undefined || raw.trim() === "") {
    mdsp.mutateUnit(rigIndex, (d) => {
      d.config.master_volume_db = null;
    });
    return;
  }
  const num = Number(raw);
  if (!Number.isFinite(num)) return;
  const clamped = Math.max(-127.5, Math.min(0, Math.round(num * 2) / 2));
  mdsp.mutateUnit(rigIndex, (d) => {
    d.config.master_volume_db = clamped;
  });
}

function setOutputGain(rigIndex: number, outIdx: number, raw: string | undefined) {
  const num = Number(raw);
  if (!Number.isFinite(num)) return;
  const clamped = Math.max(-72, Math.min(12, Math.round(num * 2) / 2));
  mdsp.mutateUnit(rigIndex, (d) => {
    d.config.outputs[outIdx].gain_db = clamped;
  });
}

function disconnect() {
  mdsp.disconnect();
  connectError.value = null;
  emit("update:expanded", false);
}
</script>

<template>
  <!-- COLLAPSED OPTIONAL PROMPT (zero noise when user has no MiniDSP) -->
  <section v-if="!isOpen" class="card optional-dsp" data-testid="minidsp-prompt">
    <div class="opt-left">
      <div class="opt-icon"><i class="pi pi-sliders-h" /></div>
      <div>
        <h3>Using an external DSP?</h3>
        <p class="muted small">Only needed if a MiniDSP sits between your receiver and your subwoofers or speakers.</p>
      </div>
    </div>
    <Button
      label="Add MiniDSP"
      icon="pi pi-plus"
      severity="secondary"
      outlined
      data-testid="add-minidsp-btn"
      @click="emit('update:expanded', true)"
    />
  </section>

  <!-- EXPANDED EXTERNAL DSP PANEL -->
  <section v-else class="card dsp-card" data-testid="minidsp-wiring-panel">
    <!-- Not connected yet: clean host IP connect row -->
    <template v-if="!mdsp.rig.length">
      <div class="dsp-head">
        <div>
          <h2>External DSP (MiniDSP)</h2>
          <p class="muted small">Connect to your MiniDSP host to load all attached USB MiniDSPs and map your speaker cables.</p>
        </div>
        <Button
          label="Cancel"
          severity="secondary"
          text
          size="small"
          data-testid="cancel-minidsp-btn"
          @click="emit('update:expanded', false)"
        />
      </div>

      <div class="connect-row">
        <label class="field">
          <span>MiniDSP Host IP</span>
          <InputText
            v-model="hostInput"
            placeholder="e.g. 192.168.1.100"
            data-testid="minidsp-host"
            class="host-in"
            @keyup.enter="connect"
          />
        </label>
        <label class="field">
          <span>Port</span>
          <InputText
            v-model="portInput"
            type="number"
            min="1"
            max="65535"
            data-testid="minidsp-port"
            class="port-in"
            @keyup.enter="connect"
          />
        </label>
        <Button
          label="Connect"
          icon="pi pi-link"
          data-testid="minidsp-connect"
          :loading="connecting"
          :disabled="!hostInput.trim()"
          @click="connect"
        />
      </div>

      <Message v-if="connectError" severity="error" :closable="false">{{ connectError }}</Message>
    </template>

    <!-- Connected: Device tabs + Left-to-Right Visual Cable Flow -->
    <template v-else>
      <div class="dsp-head">
        <div class="dsp-title">
          <h2>External DSP (MiniDSP)</h2>
          <span class="host-badge mono">
            <span class="dot-ok" />
            {{ mdsp.host }}:{{ mdsp.port }}
          </span>
        </div>

        <div class="dsp-actions">
          <Button
            icon="pi pi-refresh"
            severity="secondary"
            outlined
            size="small"
            data-testid="minidsp-connect"
            :loading="connecting"
            title="Rescan attached MiniDSPs"
            @click="connect"
          />
          <Button
            icon="pi pi-times"
            severity="secondary"
            outlined
            size="small"
            data-testid="minidsp-disconnect"
            title="Disconnect MiniDSP host"
            @click="disconnect"
          />
        </div>
      </div>

      <Message v-if="connectError" severity="error" :closable="false">{{ connectError }}</Message>

      <!-- Device tabs + concise scope note -->
      <div class="device-bar">
        <div class="device-tabs">
          <button
            v-for="(u, idx) in mdsp.rig"
            :key="u.config.id"
            type="button"
            :data-testid="`minidsp-tab-${idx}`"
            :class="['dev-tab', { active: activeTab === idx, off: !u.enabled }]"
            @click="activeTab = idx"
          >
            <span :class="['tab-dot', { on: u.enabled }]" />
            <span>{{ u.config.name }} · {{ u.inputs }} in / {{ u.outputsCount }} out</span>
          </button>
        </div>

        <div class="bar-right">
          <label v-if="activeUnit" class="master-vol-field">
            <span class="small muted">Master Vol (dB)</span>
            <InputText
              type="number"
              min="-127.5"
              max="0"
              step="0.5"
              :model-value="activeUnit.config.master_volume_db !== null && activeUnit.config.master_volume_db !== undefined ? String(activeUnit.config.master_volume_db) : (typeof activeUnit.status?.master?.volume === 'number' ? String(activeUnit.status.master.volume) : '')"
              :data-testid="`minidsp-master-vol-${activeTab}`"
              placeholder="0"
              class="master-vol-in mono"
              :disabled="!activeUnit.enabled"
              @update:model-value="(v) => setMasterVolume(activeTab, v)"
            />
          </label>
          <label v-if="activeUnit && mdsp.rig.length > 1" class="check-inline">
            <Checkbox
              :model-value="activeUnit.enabled"
              :data-testid="`minidsp-enable-${activeTab}`"
              binary
              @update:model-value="(v) => mdsp.mutateUnit(activeTab, (d) => { d.enabled = !!v; })"
            />
            <span class="small muted">Active</span>
          </label>
        </div>
      </div>

      <!-- Left-to-Right Visual Cable / Signal-Flow Workspace -->
      <div v-if="activeUnit" :class="['flow-grid', { disabled: !activeUnit.enabled }]" :data-testid="`minidsp-unit-${activeTab}`">
        <!-- Left Column: Receiver -> MiniDSP Inputs -->
        <div class="flow-col inputs-col">
          <span class="col-eyebrow">Inputs</span>

          <div class="input-list">
            <div
              v-for="(inCh, inIdx) in activeUnit.config.input_channels"
              :key="`in-${inIdx}`"
              :class="['input-card', { plugged: !!inCh }]"
            >
              <div class="input-card-head">
                <span class="mono small" :class="inCh ? 'gold-txt' : 'muted'">Input {{ inIdx + 1 }}</span>
                <span v-if="inCh" class="tiny muted">Assigned</span>
                <span v-else class="tiny muted">Unassigned</span>
              </div>
              <select
                :value="inCh ?? ''"
                :data-testid="`minidsp-in-${activeTab}-${inIdx}`"
                class="clean-select"
                :disabled="!activeUnit.enabled"
                @change="(e) => mdsp.setInputChannel(activeTab, inIdx, (e.target as HTMLSelectElement).value || null)"
              >
                <option value="">Not connected</option>
                <option v-for="opt in avrChannelOptions" :key="opt" :value="opt">
                  {{ channelOptionLabel(opt) }}
                </option>
              </select>
            </div>
          </div>

          <p class="muted tiny flow-hint">
            Assign the AVR channel connected to each MiniDSP input, then select which inputs feed each output.
          </p>
        </div>

        <!-- Center Signal Flow Bridge -->
        <div class="flow-bridge" aria-hidden="true">
          <i class="pi pi-arrow-right bridge-arrow" />
          <span class="mono tiny muted">Routes</span>
        </div>

        <!-- Right Column: MiniDSP Outputs -> Speakers / Subwoofers -->
        <div class="flow-col outputs-col" :data-testid="`minidsp-matrix-${activeTab}`">
          <div class="out-hdr">
            <span class="col-eyebrow">Output</span>
            <span class="col-eyebrow">Input</span>
            <span class="col-eyebrow">Label</span>
            <span class="col-eyebrow">Out Trim (dB)</span>
            <span class="col-eyebrow">Sweep</span>
          </div>

          <div class="out-rows">
            <div
              v-for="(o, oIdx) in activeUnit.config.outputs"
              :key="o.output_index"
              :class="['out-row', { unused: !o.source_channel }]"
            >
              <div class="out-id">
                <span :class="['out-dot', o.source_channel ? (o.measure ? 'gold' : 'muted-dot') : 'off']" />
                <span class="mono small" :class="{ muted: !o.source_channel }">Out {{ o.output_index + 1 }}</span>
              </div>

              <div class="feed-chips">
                <button
                  v-for="(inCh, inIdx) in activeUnit.config.input_channels"
                  :key="`c-${inIdx}-${o.output_index}`"
                  type="button"
                  :data-testid="`minidsp-cell-${activeTab}-${inIdx}-${o.output_index}`"
                  :class="['in-chip mono', { on: isLinked(activeUnit, inIdx, o.output_index) }]"
                  :disabled="!activeUnit.enabled || !inCh"
                  :title="inCh ? `Route Input ${inIdx + 1} (${inCh}) to Output ${o.output_index + 1}` : `Assign Input ${inIdx + 1} first`"
                  @click="mdsp.toggleCrosspoint(activeTab, inIdx, o.output_index)"
                >
                  In {{ inIdx + 1 }}
                </button>
              </div>

              <div class="out-name">
                <InputText
                  v-if="o.source_channel"
                  :model-value="o.label"
                  :data-testid="`minidsp-out-label-${activeTab}-${oIdx}`"
                  placeholder="e.g. SW1"
                  class="name-in mono"
                  :disabled="!activeUnit.enabled"
                  @update:model-value="(v) => mdsp.mutateUnit(activeTab, (d) => { d.config.outputs[oIdx].label = String(v ?? ''); })"
                />
                <span v-else class="small muted pad-x">Unused</span>
              </div>

              <div class="out-gain">
                <InputText
                  v-if="o.source_channel"
                  type="number"
                  min="-72"
                  max="12"
                  step="0.5"
                  :model-value="String(o.gain_db ?? 0)"
                  :data-testid="`minidsp-out-gain-${activeTab}-${oIdx}`"
                  class="gain-in mono"
                  :disabled="!activeUnit.enabled"
                  @update:model-value="(v) => setOutputGain(activeTab, oIdx, v)"
                />
                <span v-else class="small muted pad-x">—</span>
              </div>

              <div class="out-sweep">
                <button
                  v-if="o.source_channel"
                  type="button"
                  :data-testid="`minidsp-out-measure-${activeTab}-${oIdx}`"
                  :class="['sweep-pill', { on: o.measure }]"
                  :disabled="!activeUnit.enabled"
                  :title="o.measure ? 'Measured during sweeps (click to mute, e.g. for bass shakers)' : 'Muted during sweeps (click to include in sweeps)'"
                  @click="mdsp.mutateUnit(activeTab, (d) => { d.config.outputs[oIdx].measure = !d.config.outputs[oIdx].measure; })"
                >
                  <i :class="o.measure ? 'pi pi-volume-up' : 'pi pi-volume-off'" />
                  <span>{{ o.measure ? "Measure" : "Muted" }}</span>
                </button>
                <span v-else class="small muted pad-x">—</span>
              </div>
            </div>
          </div>
        </div>
      </div>
    </template>
  </section>
</template>

<style scoped>
.optional-dsp {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 16px;
  flex-wrap: wrap;
}
.opt-left { display: flex; align-items: center; gap: 14px; }
.opt-left p { margin: 2px 0 0; }
.opt-icon {
  width: 36px;
  height: 36px;
  border-radius: 8px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--imp-muted);
  flex-shrink: 0;
}

.dsp-card { display: grid; gap: 16px; }
.dsp-head {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
}
.dsp-head p { margin: 3px 0 0; }
.dsp-title { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
.dsp-title h2 { margin: 0; }
.dsp-actions { display: flex; gap: 6px; }

.host-badge {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  padding: 4px 10px;
  border-radius: 999px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  font-size: 0.78rem;
}
.dot-ok {
  width: 7px;
  height: 7px;
  border-radius: 999px;
  background: var(--imp-green);
  display: inline-block;
}

.connect-row { display: flex; gap: 10px; align-items: flex-end; flex-wrap: wrap; }
.field { display: grid; gap: 5px; font-size: 0.78rem; color: var(--imp-muted); }
.host-in { width: 220px; }
.port-in { width: 82px; }

.device-bar {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
  padding-bottom: 12px;
  border-bottom: 1px solid var(--imp-border);
}
.device-tabs { display: flex; gap: 8px; flex-wrap: wrap; }
.dev-tab {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  padding: 7px 13px;
  border-radius: 7px;
  border: 1px solid var(--imp-border);
  background: var(--imp-surface);
  color: var(--imp-muted);
  font-size: 0.83rem;
  font-weight: 500;
  cursor: pointer;
}
.dev-tab.active {
  border-color: var(--imp-gold);
  background: var(--imp-surface-2);
  color: var(--imp-text);
}
.dev-tab.off { opacity: 0.55; }
.tab-dot {
  width: 7px;
  height: 7px;
  border-radius: 999px;
  background: var(--imp-muted);
}
.tab-dot.on { background: var(--imp-green); }
.bar-right { display: flex; align-items: center; gap: 14px; flex-wrap: wrap; }
.master-vol-field { display: inline-flex; align-items: center; gap: 8px; }
.master-vol-in { width: 84px; padding: 5px 8px; font-size: 0.82rem; text-align: right; }

.flow-grid {
  display: grid;
  grid-template-columns: minmax(230px, 3.6fr) 44px minmax(460px, 7.4fr);
  gap: 12px;
  align-items: stretch;
}
@media (max-width: 900px) {
  .flow-grid { grid-template-columns: 1fr; }
  .flow-bridge { display: none; }
}
.flow-grid.disabled { opacity: 0.48; }

.flow-col {
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  border-radius: 10px;
  padding: 14px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.col-eyebrow {
  font-size: 0.72rem;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.05em;
  color: var(--imp-muted);
}

.input-list { display: grid; gap: 10px; }
.input-card {
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  border-radius: 8px;
  padding: 10px 12px;
  display: grid;
  gap: 8px;
}
.input-card.plugged { border-color: var(--imp-gold); }
.input-card-head { display: flex; justify-content: space-between; align-items: center; gap: 8px; }
.gold-txt { color: var(--imp-gold); font-weight: 600; }
.sig-pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  font-size: 0.74rem;
  color: var(--imp-green);
}
.flow-hint {
  margin: auto 0 0;
  padding-top: 10px;
  border-top: 1px solid var(--imp-border);
  line-height: 1.45;
}

.flow-bridge {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 4px;
}
.bridge-arrow { color: var(--imp-gold); font-size: 1rem; }

.out-hdr,
.out-row {
  display: grid;
  grid-template-columns: 70px minmax(105px, 1.1fr) minmax(105px, 1.1fr) 92px 104px;
  gap: 8px;
  align-items: center;
}
.out-hdr {
  padding: 0 10px 8px;
  border-bottom: 1px solid var(--imp-border);
}
.out-rows { display: grid; gap: 8px; }
.out-row {
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  border-radius: 8px;
  padding: 8px 10px;
}
.out-row.unused { opacity: 0.72; }
.out-id { display: flex; align-items: center; gap: 8px; }
.out-dot { width: 7px; height: 7px; border-radius: 999px; flex-shrink: 0; }
.out-dot.gold { background: var(--imp-gold); }
.out-dot.muted-dot { background: var(--imp-muted); }
.out-dot.off { background: var(--imp-border-hi); }

.feed-chips { display: flex; gap: 5px; flex-wrap: wrap; }
.in-chip {
  padding: 4px 9px;
  border-radius: 6px;
  border: 1px solid var(--imp-border);
  background: var(--imp-surface-2);
  color: var(--imp-muted);
  font-size: 0.75rem;
  cursor: pointer;
  transition: border-color 0.14s ease, color 0.14s ease, background 0.14s ease;
}
.in-chip:hover:not(:disabled) { border-color: var(--imp-border-hi); color: var(--imp-text); }
.in-chip.on {
  border-color: var(--imp-gold);
  background: rgba(242, 169, 44, 0.14);
  color: var(--imp-gold-hi);
}
.in-chip:disabled { opacity: 0.32; cursor: not-allowed; }

.clean-select {
  width: 100%;
  padding: 6px 8px;
  border-radius: 6px;
  border: 1px solid var(--imp-border);
  background: var(--imp-surface-2);
  color: var(--imp-text);
  font-size: 0.82rem;
}
.sweep-pill {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  width: 100%;
  padding: 5px 10px;
  border-radius: 6px;
  border: 1px solid var(--imp-border);
  background: var(--imp-surface-2);
  color: var(--imp-muted);
  font-size: 0.78rem;
  font-weight: 500;
  cursor: pointer;
  white-space: nowrap;
  transition: border-color 0.14s ease, color 0.14s ease, background 0.14s ease;
}
.sweep-pill:hover:not(:disabled) { border-color: var(--imp-border-hi); color: var(--imp-text); }
.sweep-pill.on {
  border-color: rgba(74, 222, 128, 0.45);
  background: rgba(74, 222, 128, 0.1);
  color: var(--imp-green);
}
.sweep-pill:disabled { opacity: 0.4; cursor: not-allowed; }

.name-in { width: 100%; padding: 5px 8px; font-size: 0.8rem; }
.gain-in { width: 100%; padding: 5px 6px; font-size: 0.8rem; text-align: right; }
.pad-x { padding-left: 8px; }

.check-inline { display: inline-flex; gap: 6px; align-items: center; cursor: pointer; }
.small { font-size: 0.82rem; }
.tiny { font-size: 0.74rem; }
</style>
