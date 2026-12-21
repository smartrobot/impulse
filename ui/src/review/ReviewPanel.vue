<script setup lang="ts">
import { computed, ref, watch } from "vue";
import Button from "primevue/button";
import Tag from "primevue/tag";
import type { AppEntry, ChannelTrace, Exports, ReviewData } from "../api";
import AudioCharts, { type ChartView } from "./AudioCharts.vue";
import ExportOptions from "../measure/ExportOptions.vue";
import { channelColor, spatialAverage, type SmoothingMode } from "./dsp";

const props = defineProps<{
  review: ReviewData;
  registeredApps?: AppEntry[];
  canSave?: boolean;
  canBack?: boolean;
  busy?: boolean;
  exportsModel?: Exports;
}>();

const emit = defineEmits<{
  save: [];
  openApp: [string];
  back: [];
  newSession: [];
  "update:exportsModel": [Exports];
}>();

const view = ref<ChartView>("spl");
const smoothing = ref<SmoothingMode>("1/12");
const selectedPos = ref<number | "avg">(0);
const visible = ref<Set<string>>(new Set());
const waterfallChannel = ref<string>("SW1");

watch(
  () => props.review,
  (rev) => {
    visible.value = new Set(rev.channels);
    selectedPos.value = rev.positions.length > 1 ? "avg" : (rev.positions[0] ?? 0);
    waterfallChannel.value = rev.channels.includes("SW1") ? "SW1" : (rev.channels[0] ?? "FL");
  },
  { immediate: true },
);

const activeTraces = computed(() => {
  if (selectedPos.value === "avg") return spatialAverage(props.review.traces);
  return props.review.traces.filter((t) => t.position === selectedPos.value);
});

const summaryRows = computed(() => {
  const pos0 = props.review.traces.filter((t) => t.position === (props.review.positions[0] ?? 0));
  return pos0.length ? pos0 : activeTraces.value;
});

function toggleChannel(ch: string) {
  const next = new Set(visible.value);
  if (next.has(ch)) next.delete(ch);
  else next.add(ch);
  visible.value = next;
}

function soloFrontsAndSub() {
  visible.value = new Set(props.review.channels.filter((c) => ["FL", "C", "FR", "SW1"].includes(c)));
}

function showAll() {
  visible.value = new Set(props.review.channels);
}

const VIEWS: { id: ChartView; label: string }[] = [
  { id: "spl", label: "SPL / Frequency" },
  { id: "phase", label: "Phase & Group Delay" },
  { id: "impulse", label: "Impulse / Step" },
  { id: "etc", label: "ETC" },
  { id: "waterfall", label: "Waterfall (CSD)" },
];

const SMOOTHINGS: { id: SmoothingMode; label: string }[] = [
  { id: "off", label: "Raw" },
  { id: "1/24", label: "1/24" },
  { id: "1/12", label: "1/12" },
  { id: "1/6", label: "1/6" },
  { id: "1/3", label: "1/3" },
  { id: "psy", label: "Psy" },
];

function polaritySeverity(p: number): "success" | "warn" | "secondary" {
  if (p > 0) return "success";
  if (p < 0) return "warn";
  return "secondary";
}

function polarityLabel(p: number): string {
  if (p > 0) return "+ Normal";
  if (p < 0) return "− Inverted";
  return "~ Uncertain";
}

function bandSign(p: number | null | undefined): string {
  if (p === null || p === undefined) return "—";
  if (p > 0) return "+";
  if (p < 0) return "−";
  return "~";
}

function hasCrossoverInversion(row: ChannelTrace): boolean {
  const info = row.polarity_info;
  if (!info || row.polarity === 0) return false;
  return (
    (info.mid_polarity !== null && info.mid_polarity !== 0 && info.mid_polarity !== row.polarity) ||
    (info.hf_polarity !== null && info.hf_polarity !== 0 && info.hf_polarity !== row.polarity)
  );
}
</script>

<template>
  <section class="review-wrap" data-testid="review-panel">
    <!-- Top bar: title + graph tabs + controls -->
    <div class="review-header">
      <div>
        <h2>Acoustic Review — {{ review.title }}</h2>
        <small class="muted">
          {{ review.positions.length }} {{ review.positions.length === 1 ? "position" : "positions" }} ·
          {{ review.channels.length }} channels · {{ (review.sample_rate / 1000).toFixed(0) }} kHz
        </small>
      </div>
      <div class="tab-pills">
        <button
          v-for="v in VIEWS"
          :key="v.id"
          :data-testid="`chart-tab-${v.id}`"
          :class="['tab-btn', { active: view === v.id }]"
          @click="view = v.id"
        >
          {{ v.label }}
        </button>
      </div>
    </div>

    <!-- Controls row: channel toggles, smoothing, position selector -->
    <div class="controls-bar">
      <div v-if="view !== 'waterfall'" class="ch-pills">
        <button
          v-for="ch in review.channels"
          :key="ch"
          :data-testid="`ch-toggle-${ch}`"
          :class="['ch-pill', { off: !visible.has(ch) }]"
          @click="toggleChannel(ch)"
        >
          <span class="ch-dot" :style="{ background: channelColor(ch) }" />
          {{ ch }}
        </button>
        <button class="mini-link" @click="showAll">All</button>
        <button class="mini-link" @click="soloFrontsAndSub">LCR+SW</button>
      </div>
      <div v-else class="ch-pills">
        <span class="seg-lbl">Channel</span>
        <button
          v-for="ch in review.channels"
          :key="ch"
          :data-testid="`wf-ch-${ch}`"
          :class="['ch-pill', { off: waterfallChannel !== ch }]"
          @click="waterfallChannel = ch"
        >
          <span class="ch-dot" :style="{ background: channelColor(ch) }" />
          {{ ch }}
        </button>
      </div>

      <div class="right-controls">
        <div v-if="view === 'spl'" class="seg-group" title="Fractional-octave smoothing">
          <span class="seg-lbl">Smooth</span>
          <button
            v-for="s in SMOOTHINGS"
            :key="s.id"
            :class="['seg-btn', { active: smoothing === s.id }]"
            @click="smoothing = s.id"
          >
            {{ s.label }}
          </button>
        </div>

        <div v-if="review.positions.length > 1" class="seg-group">
          <span class="seg-lbl">Position</span>
          <select v-model="selectedPos" class="ctl-select">
            <option value="avg">Spatial Avg ({{ review.positions.length }} pts)</option>
            <option v-for="p in review.positions" :key="p" :value="p">Position {{ p + 1 }}</option>
          </select>
        </div>
      </div>
    </div>

    <!-- Main interactive plot -->
    <AudioCharts
      :review="review"
      :traces="activeTraces"
      :visible-channels="visible"
      :view="view"
      :smoothing="smoothing"
      :waterfall-channel="waterfallChannel"
    />

    <!-- Bottom grid: Telemetry table + Save/Export card -->
    <div class="bottom-grid">
      <div class="card table-card">
        <div class="table-head">
          <h3>Channel Alignment &amp; Polarity (Position 1)</h3>
          <small class="muted">Hover any LF Polarity badge for multi-way bands &amp; FL phase correlation</small>
        </div>
        <table class="metrics-table mono">
          <thead>
            <tr>
              <th>Channel</th>
              <th>Rel Delay</th>
              <th>Distance</th>
              <th>LF Polarity</th>
              <th>Rel Level</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="row in summaryRows" :key="row.channel">
              <td>
                <span class="ch-dot" :style="{ background: channelColor(row.channel) }" />
                <strong>{{ row.channel }}</strong>
              </td>
              <td>{{ row.rel_delay_ms >= 0 ? "+" : "" }}{{ row.rel_delay_ms.toFixed(2) }} ms</td>
              <td>{{ row.rel_distance_m >= 0 ? "+" : "" }}{{ row.rel_distance_m.toFixed(2) }} m</td>
              <td>
                <span class="pol-wrap" tabindex="0">
                  <Tag :severity="polaritySeverity(row.polarity)" :value="polarityLabel(row.polarity)" />
                  <span v-if="row.polarity_info" class="pol-tip" role="tooltip">
                    <span class="pol-tip-head">
                      <strong>{{ row.polarity_info.band_label }}</strong>
                      <span>{{ Math.round(row.polarity_info.confidence * 100) }}% conf · {{ row.polarity_info.onset_ms >= 0 ? "+" : "" }}{{ row.polarity_info.onset_ms.toFixed(1) }} ms</span>
                    </span>
                    <span v-if="row.polarity_info.mid_polarity !== null || row.polarity_info.hf_polarity !== null" class="pol-tip-bands">
                      <span>LF <b>{{ bandSign(row.polarity) }}</b></span>
                      <span>Mid <b>{{ bandSign(row.polarity_info.mid_polarity) }}</b></span>
                      <span>HF <b>{{ bandSign(row.polarity_info.hf_polarity) }}</b></span>
                    </span>
                    <span v-if="row.polarity_info.rel_vs_ref !== null" class="pol-tip-rel">
                      vs FL:
                      <b :class="row.polarity_info.rel_vs_ref >= 0 ? 'rel-ok' : 'rel-inv'">
                        {{ row.polarity_info.rel_vs_ref >= 0 ? "In phase" : "Opposite" }}
                        (r = {{ row.polarity_info.rel_vs_ref >= 0 ? "+" : "" }}{{ row.polarity_info.rel_vs_ref.toFixed(2) }})
                      </b>
                    </span>
                    <span v-if="hasCrossoverInversion(row)" class="pol-tip-note">
                      Opposing Mid/HF is normal for 2nd-order crossovers.
                    </span>
                  </span>
                </span>
              </td>
              <td>{{ row.rel_level_db >= 0 ? "+" : "" }}{{ row.rel_level_db.toFixed(1) }} dB</td>
            </tr>
          </tbody>
        </table>
      </div>

      <div class="right-stack">
        <!-- Registered Apps that accept a measurement_set -->
        <div v-if="registeredApps?.length" class="card apps-handoff" data-testid="review-open-apps">
          <div class="handoff-head">
            <h3>Open in App</h3>
            <small class="muted">Loads this measurement directly into the app's DSP workspace</small>
          </div>
          <div class="handoff-list">
            <div v-for="app in registeredApps" :key="app.id" class="handoff-row">
              <div class="handoff-info">
                <div class="handoff-title">
                  <strong>{{ app.name }}</strong>
                  <Tag v-for="r in app.roles ?? []" :key="r" severity="secondary" :value="r" />
                </div>
                <small v-if="app.description" class="muted">{{ app.description }}</small>
              </div>
              <Button
                :data-testid="`open-in-app-${app.id}`"
                label="Open"
                icon="pi pi-external-link"
                size="small"
                :disabled="busy"
                @click="emit('openApp', app.id)"
              />
            </div>
          </div>
        </div>

        <div v-if="exportsModel && canSave" class="card export-card">
          <ExportOptions :model-value="exportsModel" @update:model-value="emit('update:exportsModel', $event)" />
          <div class="actions">
            <Button
              data-testid="finish"
              label="Save Measurement Set…"
              icon="pi pi-save"
              :disabled="busy"
              @click="emit('save')"
            />
            <Button v-if="canBack" label="Back to Capture" severity="secondary" outlined :disabled="busy" @click="emit('back')" />
            <Button label="New Session" severity="secondary" text :disabled="busy" @click="emit('newSession')" />
          </div>
        </div>
        <div v-else-if="canBack" class="card export-card">
          <div class="actions">
            <Button label="Back to Capture" severity="secondary" outlined :disabled="busy" @click="emit('back')" />
            <Button label="New Session" severity="secondary" text :disabled="busy" @click="emit('newSession')" />
          </div>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.review-wrap { display: grid; gap: 14px; }
.review-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.tab-pills {
  display: flex;
  gap: 6px;
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  padding: 4px;
  border-radius: 10px;
}
.tab-btn {
  border: none;
  background: transparent;
  color: var(--imp-muted);
  padding: 6px 12px;
  border-radius: 7px;
  font-size: 0.82rem;
  font-weight: 500;
  cursor: pointer;
}
.tab-btn.active {
  background: var(--imp-gold);
  color: #0a0a0b;
  font-weight: 600;
}
.controls-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.ch-pills { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.ch-pill {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 4px 10px;
  border-radius: 999px;
  border: 1px solid var(--imp-border-hi);
  background: var(--imp-surface);
  color: var(--imp-text);
  font-size: 0.78rem;
  font-weight: 600;
  cursor: pointer;
}
.ch-pill.off { opacity: 0.35; border-color: var(--imp-border); }
.ch-dot { width: 8px; height: 8px; border-radius: 999px; display: inline-block; margin-right: 4px; }
.mini-link {
  background: none;
  border: none;
  color: var(--imp-muted);
  font-size: 0.76rem;
  cursor: pointer;
  padding: 4px 6px;
}
.mini-link:hover { color: var(--imp-gold-hi); }

.right-controls { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.seg-group {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  border-radius: 8px;
  padding: 3px 6px;
}
.seg-lbl { font-size: 0.74rem; color: var(--imp-muted); padding: 0 4px; }
.seg-btn {
  border: none;
  background: transparent;
  color: var(--imp-muted);
  padding: 3px 7px;
  border-radius: 5px;
  font-size: 0.76rem;
  cursor: pointer;
}
.seg-btn.active { background: rgba(242, 169, 44, 0.2); color: var(--imp-gold-hi); font-weight: 600; }
.ctl-select {
  background: var(--imp-surface-2);
  color: var(--imp-text);
  border: 1px solid var(--imp-border);
  border-radius: 6px;
  padding: 3px 8px;
  font-size: 0.78rem;
}

.bottom-grid {
  display: grid;
  grid-template-columns: 1.35fr 1fr;
  gap: 14px;
}
@media (max-width: 900px) {
  .bottom-grid { grid-template-columns: 1fr; }
}
.table-card, .export-card, .apps-handoff { display: grid; gap: 10px; align-content: start; }
.table-card { overflow: visible; }
.table-head { display: grid; gap: 2px; }
.table-head h3 { margin: 0; }
.pol-wrap {
  position: relative;
  display: inline-flex;
  align-items: center;
  cursor: help;
}
.pol-tip {
  position: absolute;
  left: 50%;
  bottom: calc(100% + 8px);
  transform: translateX(-50%);
  width: max-content;
  max-width: 270px;
  padding: 8px 10px;
  border-radius: 8px;
  background: rgba(15, 19, 28, 0.98);
  border: 1px solid rgba(255, 255, 255, 0.14);
  box-shadow: 0 10px 26px rgba(0, 0, 0, 0.55);
  color: #e6edf7;
  font-family: system-ui, -apple-system, sans-serif;
  font-size: 0.74rem;
  line-height: 1.4;
  display: none;
  gap: 4px;
  z-index: 40;
  pointer-events: none;
}
.pol-wrap:hover .pol-tip,
.pol-wrap:focus-visible .pol-tip {
  display: grid;
}
.pol-tip-head {
  display: flex;
  justify-content: space-between;
  gap: 10px;
  color: #cbd5e1;
}
.pol-tip-head strong { color: #f8fafc; }
.pol-tip-bands {
  display: flex;
  gap: 10px;
  font-family: ui-monospace, SFMono-Regular, monospace;
  color: #94a3b8;
}
.pol-tip-bands b { color: #f8fafc; }
.pol-tip-rel { color: #cbd5e1; }
.pol-tip-rel .rel-ok { color: #4ade80; }
.pol-tip-rel .rel-inv { color: #fbbf24; }
.pol-tip-note {
  color: #94a3b8;
  font-size: 0.7rem;
  border-top: 1px solid rgba(255, 255, 255, 0.08);
  padding-top: 4px;
}
.right-stack { display: grid; gap: 14px; align-content: start; }
.handoff-head { display: grid; gap: 2px; }
.handoff-list { display: grid; gap: 6px; }
.handoff-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 9px 10px;
  border-radius: 8px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
}
.handoff-info { display: grid; gap: 3px; min-width: 0; }
.handoff-title { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; font-size: 0.86rem; }
.metrics-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 0.8rem;
}
.metrics-table th {
  text-align: left;
  color: var(--imp-muted);
  font-weight: 500;
  padding: 6px 8px;
  border-bottom: 1px solid var(--imp-border);
}
.metrics-table td {
  padding: 7px 8px;
  border-bottom: 1px solid rgba(255, 255, 255, 0.04);
}
.actions { display: flex; gap: 8px; flex-wrap: wrap; margin-top: 6px; }
</style>
