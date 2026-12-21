<script setup lang="ts">
// Interactive pre-upload FIR filter magnitude / phase preview chart (20 Hz – 20 kHz).
import { computed, ref, watch } from "vue";
import type { FilterCurveTrace } from "../api";

const props = defineProps<{
  freqsHz: number[];
  traces: FilterCurveTrace[];
  curtainEnabled?: boolean;
  curtainByChannel?: Record<string, number>;
}>();

const emit = defineEmits<{
  "update:curtain": [channels: string[], hz: number];
  "commit:curtain": [channels: string[], hz: number];
}>();

const COLORS = [
  "#F2A92C", "#FF6B35", "#3B8CE6", "#4ADE80", "#38BDF8",
  "#A78BFA", "#F472B6", "#FACC15", "#2DD4BF", "#FB7185",
];

const colorOf = (ch: string) => {
  const idx = props.traces.findIndex((t) => t.channel === ch);
  return COLORS[(idx >= 0 ? idx : 0) % COLORS.length];
};

const mode = ref<"mag" | "phase">("mag");
const curveKind = ref<"ref" | "flat">("ref");
const visible = ref<Set<string>>(new Set());
const hoverIdx = ref<number | null>(null);
const svgRef = ref<SVGSVGElement | null>(null);
const draggingCurtain = ref(false);
const editingCurtain = ref(false);
const curtainInputText = ref("");
const curtainInputRef = ref<HTMLInputElement | null>(null);
let pointerDownX = 0;
let pointerMoved = false;

watch(
  () => props.traces.map((t) => t.channel).join(","),
  () => {
    visible.value = new Set(props.traces.map((t) => t.channel));
    if (!props.traces.some((t) => t.flat_mag_db)) curveKind.value = "ref";
  },
  { immediate: true },
);

const hasFlat = computed(() => props.traces.some((t) => t.flat_mag_db !== null));

function toggleChannel(ch: string) {
  const next = new Set(visible.value);
  if (next.has(ch) && next.size > 1) next.delete(ch);
  else next.add(ch);
  visible.value = next;
}

function soloChannel(ch: string) {
  visible.value = new Set([ch]);
}

function showAll() {
  visible.value = new Set(props.traces.map((t) => t.channel));
}

defineExpose({ soloChannel, showAll });

const W = 760;
const H = 276;
const PAD = { left: 48, right: 20, top: 34, bottom: 28 };
const PW = W - PAD.left - PAD.right;
const PH = H - PAD.top - PAD.bottom;

const FREQ_TICKS = [20, 30, 50, 80, 100, 200, 500, 1000, 2000, 5000, 10000, 20000];
const fMin = Math.log10(20);
const fMax = Math.log10(20000);
const xOfFreq = (hz: number) => PAD.left + ((Math.log10(Math.min(20000, Math.max(20, hz))) - fMin) / (fMax - fMin)) * PW;
const freqOfX = (x: number) => {
  const clamped = Math.max(PAD.left, Math.min(W - PAD.right, x));
  const logF = fMin + ((clamped - PAD.left) / PW) * (fMax - fMin);
  return 10 ** logF;
};

// Channels controlled by dragging the graph curtain:
// - If only subwoofer(s) are visible, control those subwoofer(s) (40–350 Hz).
// - Otherwise control all visible non-subwoofer speaker channels (80–20000 Hz).
const curtainTargetChannels = computed(() => {
  const vis = props.traces.map((t) => t.channel).filter((c) => visible.value.has(c));
  const nonSubs = vis.filter((c) => !c.startsWith("SW"));
  return nonSubs.length ? nonSubs : vis;
});

const curtainIsSubOnly = computed(
  () => curtainTargetChannels.value.length > 0 && curtainTargetChannels.value.every((c) => c.startsWith("SW")),
);

const activeCurtainHz = computed(() => {
  const map = props.curtainByChannel;
  const targets = curtainTargetChannels.value;
  if (!map || !targets.length) return curtainIsSubOnly.value ? 250 : 20000;
  const first = map[targets[0]];
  return Number.isFinite(first) ? first : (curtainIsSubOnly.value ? 250 : 20000);
});

const curtainX = computed(() => xOfFreq(activeCurtainHz.value));

function roundCurtainHz(raw: number, isSub: boolean): number {
  const minHz = isSub ? 40 : 80;
  const maxHz = isSub ? 350 : 20000;
  const hz = Math.min(maxHz, Math.max(minHz, raw));
  if (isSub) return Math.round(hz / 5) * 5;
  if (hz >= 19500) return 20000;
  if (hz < 1000) return Math.round(hz / 10) * 10;
  if (hz < 5000) return Math.round(hz / 50) * 50;
  return Math.round(hz / 100) * 100;
}

function fmtCurtainHz(hz: number): string {
  if (hz >= 19950) return "20 kHz";
  if (hz >= 1000) return `${(hz / 1000).toFixed(hz % 1000 === 0 ? 0 : 1)} kHz`;
  return `${Math.round(hz)} Hz`;
}

function hzFromClientX(clientX: number): number {
  const svg = svgRef.value;
  if (!svg) return activeCurtainHz.value;
  const rect = svg.getBoundingClientRect();
  const relX = ((clientX - rect.left) / rect.width) * W;
  return roundCurtainHz(freqOfX(relX), curtainIsSubOnly.value);
}

function onCurtainPointerDown(ev: PointerEvent, fromLabel = false) {
  if (!props.curtainEnabled || editingCurtain.value) return;
  ev.preventDefault();
  ev.stopPropagation();
  draggingCurtain.value = true;
  pointerDownX = ev.clientX;
  pointerMoved = !fromLabel;
  hoverIdx.value = null;
  (ev.currentTarget as Element).setPointerCapture(ev.pointerId);
  if (!fromLabel) {
    const hz = hzFromClientX(ev.clientX);
    emit("update:curtain", curtainTargetChannels.value, hz);
  }
}

function onCurtainPointerMove(ev: PointerEvent) {
  if (!draggingCurtain.value) return;
  ev.preventDefault();
  if (Math.abs(ev.clientX - pointerDownX) >= 4) {
    pointerMoved = true;
  }
  if (!pointerMoved) return;
  const hz = hzFromClientX(ev.clientX);
  emit("update:curtain", curtainTargetChannels.value, hz);
}

function onCurtainPointerUp(ev: PointerEvent) {
  if (!draggingCurtain.value) return;
  draggingCurtain.value = false;
  if (!pointerMoved) {
    openCurtainEditor();
    return;
  }
  const hz = hzFromClientX(ev.clientX);
  emit("commit:curtain", curtainTargetChannels.value, hz);
}

function openCurtainEditor() {
  curtainInputText.value = String(Math.round(activeCurtainHz.value));
  editingCurtain.value = true;
  requestAnimationFrame(() => {
    curtainInputRef.value?.focus();
    curtainInputRef.value?.select();
  });
}

function parseFreqInput(raw: string): number | null {
  const s = raw.trim().toLowerCase().replace(/hz$/i, "").trim();
  if (!s) return null;
  if (s.endsWith("k")) {
    const n = Number(s.slice(0, -1).trim());
    return Number.isFinite(n) && n > 0 ? n * 1000 : null;
  }
  const n = Number(s);
  return Number.isFinite(n) && n > 0 ? n : null;
}

function commitCurtainInput() {
  if (!editingCurtain.value) return;
  editingCurtain.value = false;
  const parsed = parseFreqInput(curtainInputText.value);
  if (parsed === null) return;
  const minHz = curtainIsSubOnly.value ? 40 : 80;
  const maxHz = curtainIsSubOnly.value ? 350 : 20000;
  const clamped = Math.round(Math.min(maxHz, Math.max(minHz, parsed)));
  emit("commit:curtain", curtainTargetChannels.value, clamped);
}

function cancelCurtainInput() {
  editingCurtain.value = false;
}

const curtainPillX = computed(() => Math.min(W - PAD.right - 74, Math.max(PAD.left, curtainX.value - 37)));

const yRange = computed<[number, number]>(() => {
  if (mode.value === "phase") return [-180, 180];
  let lo = -12;
  let hi = 12;
  for (const t of props.traces) {
    if (!visible.value.has(t.channel)) continue;
    const ys = curveKind.value === "flat" && t.flat_mag_db ? t.flat_mag_db : t.mag_db;
    for (const v of ys) {
      if (Number.isFinite(v) && v > -48 && v < 36) {
        if (v < lo) lo = v;
        if (v > hi) hi = v;
      }
    }
  }
  return [Math.max(-36, Math.floor(lo / 6) * 6 - 3), Math.min(24, Math.ceil(hi / 6) * 6 + 3)];
});

const yTicks = computed(() => {
  const [lo, hi] = yRange.value;
  if (mode.value === "phase") return [-180, -90, 0, 90, 180];
  const step = hi - lo > 30 ? 6 : 3;
  const ticks: number[] = [];
  for (let y = Math.ceil(lo / step) * step; y <= hi; y += step) ticks.push(y);
  return ticks;
});

const yOfVal = (v: number) => {
  const [lo, hi] = yRange.value;
  const clamped = Math.max(lo, Math.min(hi, v));
  return PAD.top + ((hi - clamped) / Math.max(1, hi - lo)) * PH;
};

const paths = computed(() =>
  props.traces
    .filter((t) => visible.value.has(t.channel))
    .map((t) => {
      const ys =
        mode.value === "phase"
          ? t.phase_deg
          : curveKind.value === "flat" && t.flat_mag_db
            ? t.flat_mag_db
            : t.mag_db;
      const pts: string[] = [];
      for (let i = 0; i < props.freqsHz.length && i < ys.length; i++) {
        const x = xOfFreq(props.freqsHz[i]);
        const y = yOfVal(ys[i]);
        pts.push(`${i === 0 ? "M" : "L"}${x.toFixed(1)},${y.toFixed(1)}`);
      }
      return { channel: t.channel, color: colorOf(t.channel), d: pts.join(" ") };
    }),
);

function onMove(ev: MouseEvent) {
  if (draggingCurtain.value) return;
  const svg = ev.currentTarget as SVGSVGElement;
  const rect = svg.getBoundingClientRect();
  const relX = ((ev.clientX - rect.left) / rect.width) * W;
  if (relX < PAD.left || relX > W - PAD.right) {
    hoverIdx.value = null;
    return;
  }
  const logF = fMin + ((relX - PAD.left) / PW) * (fMax - fMin);
  const hz = 10 ** logF;
  let best = 0;
  let bestErr = Infinity;
  for (let i = 0; i < props.freqsHz.length; i++) {
    const err = Math.abs(props.freqsHz[i] - hz);
    if (err < bestErr) {
      bestErr = err;
      best = i;
    }
  }
  hoverIdx.value = best;
}

const hoverReadout = computed(() => {
  const i = hoverIdx.value;
  if (i === null || i >= props.freqsHz.length) return null;
  const hz = props.freqsHz[i];
  const rows = props.traces
    .filter((t) => visible.value.has(t.channel))
    .map((t) => {
      const val =
        mode.value === "phase"
          ? t.phase_deg[i]
          : curveKind.value === "flat" && t.flat_mag_db
            ? t.flat_mag_db[i]
            : t.mag_db[i];
      return {
        channel: t.channel,
        color: colorOf(t.channel),
        text: mode.value === "phase" ? `${val?.toFixed(0) ?? "0"}°` : `${val >= 0 ? "+" : ""}${val?.toFixed(1) ?? "0.0"} dB`,
      };
    });
  return { x: xOfFreq(hz), hzText: hz >= 1000 ? `${(hz / 1000).toFixed(2)} kHz` : `${hz.toFixed(0)} Hz`, rows };
});
</script>

<template>
  <div class="chart-wrap" data-testid="filter-preview-chart">
    <div class="chart-toolbar">
      <div class="ch-pills">
        <button
          v-for="t in traces"
          :key="t.channel"
          type="button"
          :class="['ch-pill', { active: visible.has(t.channel) }]"
          @click="toggleChannel(t.channel)"
        >
          <span class="dot" :style="{ background: colorOf(t.channel) }" />
          {{ t.channel }}
        </button>
        <button type="button" class="ch-pill ghost" @click="showAll">All</button>
      </div>
      <div class="mode-pills">
        <button v-if="hasFlat" type="button" :class="['mode-btn', { active: curveKind === 'ref' }]" @click="curveKind = 'ref'">
          Reference
        </button>
        <button v-if="hasFlat" type="button" :class="['mode-btn', { active: curveKind === 'flat' }]" @click="curveKind = 'flat'">
          Flat
        </button>
        <button type="button" :class="['mode-btn', { active: mode === 'mag' }]" @click="mode = 'mag'">Magnitude</button>
        <button type="button" :class="['mode-btn', { active: mode === 'phase' }]" @click="mode = 'phase'">Phase</button>
      </div>
    </div>

    <div class="telemetry-bar mono">
      <template v-if="hoverReadout">
        <span class="hz">{{ hoverReadout.hzText }}</span>
        <span v-for="r in hoverReadout.rows" :key="r.channel" class="t-item">
          <span class="dot" :style="{ background: r.color }" />
          {{ r.channel }} {{ r.text }}
        </span>
      </template>
      <span v-else class="muted">
        {{
          curtainEnabled
            ? "Drag the vertical curtain on the graph to set the upper correction limit, or hover to inspect gain & phase."
            : "Hover across the filter curve to inspect exact gain & phase before uploading."
        }}
      </span>
    </div>

    <div class="svg-stage">
      <svg ref="svgRef" :viewBox="`0 0 ${W} ${H}`" :class="['chart-svg', { dragging: draggingCurtain }]" @mousemove="onMove" @mouseleave="hoverIdx = null">
        <defs>
          <pattern id="curtain-hatch" width="8" height="8" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
            <line x1="0" y1="0" x2="0" y2="8" stroke="rgba(242,169,44,0.14)" stroke-width="2" />
          </pattern>
          <clipPath id="filter-plot-clip">
            <rect :x="PAD.left" :y="PAD.top" :width="PW" :height="PH" />
          </clipPath>
        </defs>

        <!-- Plot area -->
        <rect :x="PAD.left" :y="PAD.top" :width="PW" :height="PH" fill="#0D0D12" stroke="#262632" stroke-width="1" rx="4" />

        <!-- Horizontal grid & 0 dB reference -->
        <g v-for="y in yTicks" :key="`y-${y}`">
          <line
            :x1="PAD.left"
            :x2="W - PAD.right"
            :y1="yOfVal(y)"
            :y2="yOfVal(y)"
            :stroke="y === 0 ? 'rgba(242,169,44,0.35)' : 'rgba(255,255,255,0.06)'"
            :stroke-dasharray="y === 0 ? '4 4' : undefined"
          />
          <text :x="PAD.left - 7" :y="yOfVal(y) + 3.5" text-anchor="end" class="axis-lbl mono">
            {{ mode === "phase" ? `${y}°` : `${y > 0 ? `+${y}` : y}` }}
          </text>
        </g>

        <!-- Vertical log-frequency grid -->
        <g v-for="f in FREQ_TICKS" :key="`f-${f}`">
          <line :x1="xOfFreq(f)" :x2="xOfFreq(f)" :y1="PAD.top" :y2="H - PAD.bottom" stroke="rgba(255,255,255,0.055)" />
          <text :x="xOfFreq(f)" :y="H - 9" text-anchor="middle" class="axis-lbl mono">
            {{ f >= 1000 ? `${f / 1000}k` : f }}
          </text>
        </g>

        <!-- Filter curves (clipped to 20 Hz–20 kHz plot area) -->
        <g clip-path="url(#filter-plot-clip)">
          <path
            v-for="p in paths"
            :key="p.channel"
            :d="p.d"
            fill="none"
            :stroke="p.color"
            stroke-width="2"
            stroke-linejoin="round"
            stroke-linecap="round"
          />
        </g>

        <!-- Hover cursor -->
        <line
          v-if="hoverReadout && !draggingCurtain"
          :x1="hoverReadout.x"
          :x2="hoverReadout.x"
          :y1="PAD.top"
          :y2="H - PAD.bottom"
          stroke="rgba(255,255,255,0.35)"
          stroke-dasharray="3 3"
        />

        <!-- Draggable Frequency Correction Curtain (.ady) -->
        <g v-if="curtainEnabled" class="curtain-layer" data-testid="chart-curtain">
          <!-- Shaded uncorrected region to the right of the curtain -->
          <rect
            v-if="W - PAD.right - curtainX > 0.5"
            :x="curtainX"
            :y="PAD.top"
            :width="Math.max(0, W - PAD.right - curtainX)"
            :height="PH"
            fill="rgba(10, 10, 14, 0.58)"
            pointer-events="none"
          />
          <rect
            v-if="W - PAD.right - curtainX > 0.5"
            :x="curtainX"
            :y="PAD.top"
            :width="Math.max(0, W - PAD.right - curtainX)"
            :height="PH"
            fill="url(#curtain-hatch)"
            pointer-events="none"
          />

          <!-- Vertical curtain line + draggable hit zone -->
          <g
            class="curtain-handle"
            data-testid="chart-curtain-handle"
            @pointerdown="(e) => onCurtainPointerDown(e, false)"
            @pointermove="onCurtainPointerMove"
            @pointerup="onCurtainPointerUp"
            @pointercancel="onCurtainPointerUp"
          >
            <rect
              :x="curtainX - 10"
              :y="PAD.top"
              width="20"
              :height="PH"
              fill="transparent"
            />
            <line
              :x1="curtainX"
              :x2="curtainX"
              :y1="PAD.top - 8"
              :y2="H - PAD.bottom"
              stroke="#F2A92C"
              stroke-width="2"
            />
          </g>

          <!-- Pill handle above top edge of graph (drag or click to type Hz) -->
          <g
            v-if="!editingCurtain"
            class="curtain-handle"
            data-testid="chart-curtain-label"
            @pointerdown="(e) => onCurtainPointerDown(e, true)"
            @pointermove="onCurtainPointerMove"
            @pointerup="onCurtainPointerUp"
            @pointercancel="onCurtainPointerUp"
          >
            <title>Drag to move curtain, or click to enter frequency</title>
            <rect
              :x="curtainPillX"
              :y="4"
              width="74"
              height="22"
              rx="11"
              fill="#191B24"
              stroke="#F2A92C"
              stroke-width="1.4"
            />
            <text
              :x="curtainPillX + 37"
              :y="18.5"
              text-anchor="middle"
              class="curtain-pill-lbl mono"
            >
              ◀ {{ fmtCurtainHz(activeCurtainHz) }} ▶
            </text>
          </g>
        </g>
      </svg>

      <!-- Inline frequency input when clicking the curtain pill -->
      <input
        v-if="curtainEnabled && editingCurtain"
        ref="curtainInputRef"
        v-model="curtainInputText"
        type="text"
        class="curtain-inline-input mono"
        data-testid="chart-curtain-input"
        aria-label="Enter curtain frequency in Hz"
        placeholder="Hz"
        :style="{ left: `${(curtainPillX / W) * 100}%`, width: `${(74 / W) * 100}%` }"
        @keydown.enter.prevent="commitCurtainInput"
        @keydown.escape.prevent="cancelCurtainInput"
        @blur="commitCurtainInput"
      />
    </div>
  </div>
</template>

<style scoped>
.chart-wrap { display: grid; gap: 8px; }
.chart-toolbar { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
.ch-pills, .mode-pills { display: flex; gap: 5px; flex-wrap: wrap; align-items: center; }
.ch-pill, .mode-btn {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 4px 9px;
  border-radius: 999px;
  border: 1px solid var(--imp-border);
  background: var(--imp-surface-2);
  color: var(--imp-muted);
  font-size: 0.76rem;
  font-weight: 600;
  cursor: pointer;
}
.ch-pill.active { color: var(--imp-text); border-color: var(--imp-border-hi); background: var(--imp-surface-3); }
.ch-pill.ghost { background: transparent; }
.mode-btn.active {
  background: rgba(242, 169, 44, 0.16);
  border-color: rgba(242, 169, 44, 0.55);
  color: var(--imp-gold-hi);
}
.dot { width: 7px; height: 7px; border-radius: 50%; display: inline-block; }
.telemetry-bar {
  display: flex;
  gap: 10px;
  flex-wrap: wrap;
  align-items: center;
  min-height: 20px;
  font-size: 0.76rem;
}
.hz { color: var(--imp-gold-hi); font-weight: 700; }
.t-item { display: inline-flex; align-items: center; gap: 4px; color: var(--imp-text); }
.svg-stage { position: relative; }
.chart-svg { width: 100%; height: auto; display: block; cursor: crosshair; user-select: none; }
.chart-svg.dragging { cursor: ew-resize; }
.curtain-handle { cursor: ew-resize; }
.curtain-pill-lbl { fill: #F8C96C; font-size: 9px; font-weight: 700; pointer-events: none; }
.curtain-inline-input {
  position: absolute;
  top: 2px;
  min-width: 72px;
  height: 24px;
  padding: 0 8px;
  border-radius: 12px;
  border: 1.5px solid #F2A92C;
  background: #191B24;
  color: #F8C96C;
  font-size: 0.76rem;
  font-weight: 700;
  text-align: center;
  outline: none;
}
.axis-lbl { fill: #8c8c9c; font-size: 9.5px; }
</style>
