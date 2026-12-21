<script setup lang="ts">
import { computed, ref } from "vue";
import type { ChannelTrace, ReviewData } from "../api";
import { channelColor, smoothDb, type SmoothingMode } from "./dsp";

export type ChartView = "spl" | "phase" | "impulse" | "etc" | "waterfall";

const props = defineProps<{
  review: ReviewData;
  traces: ChannelTrace[];
  visibleChannels: Set<string>;
  view: ChartView;
  smoothing: SmoothingMode;
  waterfallChannel: string;
}>();

const timeMode = ref<"step" | "impulse">("step");
const timeZoom = ref<"full" | "direct">("full");
const wfMode = ref<"3d" | "spectrogram">("3d");
const wfMaxHz = ref<300 | 500>(300);
const wfRangeDb = ref<30 | 45 | 60>(45);

const hoverIdx = ref<number | null>(null);
const hoverTimeMs = ref<number | null>(null);
const hoverEtcMs = ref<number | null>(null);
const hoverSpec = ref<{ hz: number; ms: number; db: number; x: number; y: number } | null>(null);

const W = 900;
const H = 384;
const PAD = { l: 58, r: 22, t: 20, b: 38 };
const PW = W - PAD.l - PAD.r;
const PH = H - PAD.t - PAD.b;

const activeTraces = computed(() => props.traces.filter((t) => props.visibleChannels.has(t.channel)));

// Log frequency X mapper (12 Hz .. 20 kHz)
const F_MIN = 12;
const F_MAX = 20000;
const LOG_MIN = Math.log10(F_MIN);
const LOG_MAX = Math.log10(F_MAX);
const xFreq = (f: number) => PAD.l + ((Math.log10(Math.max(f, F_MIN)) - LOG_MIN) / (LOG_MAX - LOG_MIN)) * PW;

const FREQ_TICKS = [20, 30, 50, 80, 100, 200, 300, 500, 1000, 2000, 5000, 10000, 20000];
const FREQ_MINOR = [15, 40, 60, 70, 90, 400, 600, 700, 800, 900, 3000, 4000, 6000, 7000, 8000, 9000, 15000];
const fmtHz = (f: number) => (f >= 1000 ? `${f / 1000}k` : `${f}`);

// Smoothed SPL series & dynamic Y bounds (rounded to 5 dB steps)
const splSeries = computed(() =>
  activeTraces.value.map((t) => ({
    channel: t.channel,
    color: channelColor(t.channel),
    values: smoothDb(props.review.freqs_hz, t.mag_db, props.smoothing),
    trace: t,
  })),
);

const splBounds = computed(() => {
  let lo = 45;
  let hi = 95;
  if (splSeries.value.length) {
    let min = Infinity;
    let max = -Infinity;
    for (const s of splSeries.value) {
      for (let i = 0; i < s.values.length; i++) {
        if (props.review.freqs_hz[i] < 18 || props.review.freqs_hz[i] > 20000) continue;
        const v = s.values[i];
        if (v < min) min = v;
        if (v > max) max = v;
      }
    }
    if (isFinite(min) && isFinite(max)) {
      hi = Math.ceil((max + 5) / 5) * 5;
      lo = Math.floor(Math.max(min - 5, hi - 50) / 5) * 5;
      if (hi - lo < 25) lo = hi - 30;
    }
  }
  const ticks: number[] = [];
  for (let d = lo; d <= hi; d += 5) ticks.push(d);
  return { lo, hi, ticks };
});

const ySpl = (db: number) => {
  const { lo, hi } = splBounds.value;
  return PAD.t + (1 - (db - lo) / Math.max(hi - lo, 1)) * PH;
};

function polylinePath(xs: number[], ys: number[]): string {
  if (!xs.length) return "";
  let d = `M ${xs[0].toFixed(1)} ${ys[0].toFixed(1)}`;
  for (let i = 1; i < xs.length; i++) {
    d += ` L ${xs[i].toFixed(1)} ${ys[i].toFixed(1)}`;
  }
  return d;
}

const splPaths = computed(() => {
  const xs = props.review.freqs_hz.map(xFreq);
  return splSeries.value.map((s) => ({
    channel: s.channel,
    color: s.color,
    d: polylinePath(xs, s.values.map(ySpl)),
  }));
});

// Phase (-180..180) + Group Delay (-5..40 ms) dual-pane coordinates
const PHASE_H = 430;
const H_TOP = 176;
const H_BOT = 176;
const TOP_Y0 = 16;
const BOT_Y0 = 216;

const yPhase = (deg: number) => TOP_Y0 + (1 - (deg + 180) / 360) * H_TOP;
const yGd = (ms: number) => BOT_Y0 + (1 - (ms + 5) / 45) * H_BOT;

const phasePaths = computed(() => {
  const xs = props.review.freqs_hz.map(xFreq);
  return activeTraces.value.map((t) => {
    let d = "";
    for (let i = 0; i < xs.length; i++) {
      const cmd = i === 0 || Math.abs(t.phase_deg[i] - t.phase_deg[i - 1]) > 170 ? "M" : "L";
      d += `${cmd} ${xs[i].toFixed(1)} ${yPhase(t.phase_deg[i]).toFixed(1)} `;
    }
    const gd = polylinePath(xs, t.group_delay_ms.map((g) => yGd(Math.max(-5, Math.min(40, g)))));
    return { channel: t.channel, color: channelColor(t.channel), phase: d, gd };
  });
});

// Time domain: Step (-3..20 ms) or Impulse (-4..24 ms), with Direct-Sound zoom (-2..+6 ms)
const timeBounds = computed(() => {
  if (timeZoom.value === "direct") return { lo: -2, hi: 6 };
  return timeMode.value === "step" ? { lo: -3, hi: 20 } : { lo: -4, hi: 24 };
});
const timeTicks = computed(() =>
  timeZoom.value === "direct" ? [-2, -1, 0, 1, 2, 3, 4, 5, 6] : [-4, -2, 0, 2, 5, 10, 15, 20, 24],
);
const xTime = (ms: number) => {
  const { lo, hi } = timeBounds.value;
  return PAD.l + ((ms - lo) / (hi - lo)) * PW;
};
const yNorm = (v: number) => PAD.t + (1 - (v + 1.08) / 2.16) * PH;

const timePaths = computed(() =>
  activeTraces.value.map((t) => {
    const ts = timeMode.value === "step" ? t.step_time_ms : t.ir_time_ms;
    const ys = timeMode.value === "step" ? t.step_norm : t.ir_norm;
    return {
      channel: t.channel,
      color: channelColor(t.channel),
      polarity: t.polarity,
      ts,
      ys,
      d: polylinePath(ts.map(xTime), ys.map(yNorm)),
    };
  }),
);

function sampleSeries(ts: number[], ys: number[], target: number): number | null {
  if (!ts.length) return null;
  let best = 0;
  let dist = Infinity;
  for (let i = 0; i < ts.length; i++) {
    const d = Math.abs(ts[i] - target);
    if (d < dist) {
      dist = d;
      best = i;
    }
  }
  return ys[best] ?? null;
}

const timeHoverReadout = computed(() => {
  if (hoverTimeMs.value === null) return null;
  const ms = hoverTimeMs.value;
  return {
    ms,
    x: xTime(ms),
    items: timePaths.value.map((p) => ({
      channel: p.channel,
      color: p.color,
      val: sampleSeries(p.ts, p.ys, ms) ?? 0,
    })),
  };
});

// Dedicated full-height ETC (-2..60 ms, -60..0 dB)
const xEtc = (ms: number) => PAD.l + ((ms + 2) / 62) * PW;
const yEtc = (db: number) => PAD.t + (1 - (db + 60) / 60) * PH;
const etcPaths = computed(() =>
  activeTraces.value.map((t) => ({
    channel: t.channel,
    color: channelColor(t.channel),
    ts: t.etc_time_ms,
    ys: t.etc_db,
    d: polylinePath(t.etc_time_ms.map(xEtc), t.etc_db.map((v) => yEtc(Math.max(-60, Math.min(0, v))))),
  })),
);

const etcHoverReadout = computed(() => {
  if (hoverEtcMs.value === null) return null;
  const ms = hoverEtcMs.value;
  return {
    ms,
    distM: ms * 0.343,
    distFt: ms * 1.125,
    x: xEtc(ms),
    items: etcPaths.value.map((p) => ({
      channel: p.channel,
      color: p.color,
      db: sampleSeries(p.ts, p.ys, ms) ?? -60,
    })),
  };
});

// Dedicated 3D CSD Waterfall & 2D Spectrogram (20..300 or 20..500 Hz, 0..300 ms)
const wfTrace = computed(
  () =>
    props.traces.find((t) => t.channel === props.waterfallChannel) ??
    activeTraces.value[0] ??
    props.traces[0] ??
    null,
);

const WF_MIN = 20;
const WF_H = 458;
const WF_WALL_X0 = 64;
const WF_WALL_Y0 = 28;
const WF_WALL_H = 216;
const WF_WALL_Y1 = WF_WALL_Y0 + WF_WALL_H; // 244
const WF_BASE_W = 676; // back-right X = 740
const WF_DEPTH_X = 96; // front-left X = 160, front-right X = 836
const WF_DEPTH_Y = 168; // front floor Y = 412

const wfFreqTicks = computed(() =>
  wfMaxHz.value === 300
    ? [20, 30, 40, 50, 60, 80, 100, 150, 200, 300]
    : [20, 30, 40, 60, 80, 100, 150, 200, 300, 500],
);

const wfFreqNorm = (f: number) =>
  (Math.log10(Math.max(WF_MIN, Math.min(wfMaxHz.value, f))) - Math.log10(WF_MIN)) /
  (Math.log10(wfMaxHz.value) - Math.log10(WF_MIN));

// Compute peak/floor dB rounded cleanly to 5 dB steps for the selected frequency span
const wfScale = computed(() => {
  const t = wfTrace.value;
  if (!t || !t.waterfall_db.length) {
    return { topDb: 95, floorDb: 50, ticks: [50, 60, 70, 80, 90] };
  }
  const freqs = props.review.waterfall_freqs_hz;
  let peak = -Infinity;
  for (const slice of t.waterfall_db) {
    for (let i = 0; i < freqs.length; i++) {
      if (freqs[i] > wfMaxHz.value * 1.02) continue;
      const v = slice[i];
      if (v !== undefined && v > peak) peak = v;
    }
  }
  if (!isFinite(peak)) peak = 90;
  const topDb = Math.ceil((peak + 3) / 5) * 5;
  const floorDb = topDb - wfRangeDb.value;
  const step = wfRangeDb.value >= 60 ? 10 : 5;
  const ticks: number[] = [];
  for (let d = floorDb; d <= topDb; d += step) ticks.push(d);
  return { topDb, floorDb, ticks };
});

// Color ramp by time depth (0 = back hot gold -> mid amber/cyan -> front cool sky-blue)
function wfStrokeColor(frac: number): string {
  if (frac < 0.12) return "#FFE484";
  if (frac < 0.30) return "#F5A623";
  if (frac < 0.52) return "#38BDF8";
  if (frac < 0.76) return "#60A5FA";
  return "#818CF8";
}

// Opaque ridge body fill so front slices cleanly occlude back slices (hidden-line removal!)
function wfBodyFill(frac: number): string {
  // Subtle dark tint shifted slightly brighter near the front so depth layers stay distinct
  const r = Math.round(16 + (1 - frac) * 14);
  const g = Math.round(16 + (1 - frac) * 8 + frac * 6);
  const b = Math.round(24 + frac * 18);
  return `rgb(${r},${g},${b})`;
}

// REW/TEF-style 3D projection: t = 0 ms at the BACK, advancing FORWARD to t = 300 ms
const wf3dSlices = computed(() => {
  const t = wfTrace.value;
  if (!t || !t.waterfall_db.length) return [];
  const freqs = props.review.waterfall_freqs_hz;
  const times = props.review.waterfall_times_ms;
  const { topDb, floorDb } = wfScale.value;
  const spanDb = Math.max(topDb - floorDb, 1);
  const slices = t.waterfall_db.length;

  // Keep only frequency points within [WF_MIN, wfMaxHz]
  const activeIdx: number[] = [];
  for (let i = 0; i < freqs.length; i++) {
    if (freqs[i] >= WF_MIN * 0.99 && freqs[i] <= wfMaxHz.value * 1.005) activeIdx.push(i);
  }
  if (activeIdx.length < 2) return [];

  // Painter's order: draw s = 0 (back, 0 ms) FIRST, up to s = slices - 1 (front, 300 ms) LAST!
  const out: {
    s: number;
    tMs: number;
    line: string;
    fill: string;
    stroke: string;
    bodyFill: string;
    strokeWidth: number;
    showTimeTick: boolean;
    tickX: number;
    tickY: number;
  }[] = [];

  for (let s = 0; s < slices; s++) {
    const frac = s / Math.max(slices - 1, 1); // 0 = back (0 ms), 1 = front (300 ms)
    const xOff = WF_WALL_X0 + frac * WF_DEPTH_X;
    const yFloor = WF_WALL_Y1 + frac * WF_DEPTH_Y;
    const row = t.waterfall_db[s];

    const pts: [number, number][] = activeIdx.map((fi) => {
      const u = wfFreqNorm(freqs[fi]);
      const x = xOff + u * WF_BASE_W;
      const v = Math.max(floorDb, Math.min(topDb, row[fi] ?? floorDb));
      const h = ((v - floorDb) / spanDb) * WF_WALL_H;
      return [x, yFloor - h];
    });

    const line = `M ${pts.map(([x, y]) => `${x.toFixed(1)} ${y.toFixed(1)}`).join(" L ")}`;
    const fill = `${line} L ${pts[pts.length - 1][0].toFixed(1)} ${yFloor.toFixed(1)} L ${pts[0][0].toFixed(1)} ${yFloor.toFixed(1)} Z`;
    const tMs = times[s] ?? s * 12.5;
    const showTimeTick = s === 0 || s === slices - 1 || Math.abs(tMs % 50) < 0.6;

    out.push({
      s,
      tMs,
      line,
      fill,
      stroke: wfStrokeColor(frac),
      bodyFill: wfBodyFill(frac),
      strokeWidth: s === 0 || s === slices - 1 ? 2.1 : 1.45,
      showTimeTick,
      tickX: xOff + WF_BASE_W + 8,
      tickY: yFloor + 3.5,
    });
  }
  return out;
});

// 2D Spectrogram heatmap color ramp (0 = floor -> 1 = peak)
function heatColor(u: number): string {
  const c = Math.max(0, Math.min(1, u));
  const stops: [number, number, number, number][] = [
    [0.0, 10, 10, 18],
    [0.22, 22, 42, 86],
    [0.45, 37, 99, 235],
    [0.66, 6, 182, 212],
    [0.84, 245, 158, 11],
    [1.0, 254, 243, 138],
  ];
  for (let i = 1; i < stops.length; i++) {
    if (c <= stops[i][0]) {
      const [t0, r0, g0, b0] = stops[i - 1];
      const [t1, r1, g1, b1] = stops[i];
      const k = (c - t0) / Math.max(t1 - t0, 1e-6);
      const r = Math.round(r0 + (r1 - r0) * k);
      const g = Math.round(g0 + (g1 - g0) * k);
      const b = Math.round(b0 + (b1 - b0) * k);
      return `rgb(${r},${g},${b})`;
    }
  }
  return "rgb(254,243,138)";
}

const SPEC_X0 = 64;
const SPEC_Y0 = 24;
const SPEC_W = 744;
const SPEC_H = 382;

const specCells = computed(() => {
  const t = wfTrace.value;
  if (!t || !t.waterfall_db.length) return [];
  const freqs = props.review.waterfall_freqs_hz;
  const { topDb, floorDb } = wfScale.value;
  const spanDb = Math.max(topDb - floorDb, 1);
  const slices = t.waterfall_db.length;

  const activeIdx: number[] = [];
  for (let i = 0; i < freqs.length; i++) {
    if (freqs[i] >= WF_MIN * 0.99 && freqs[i] <= wfMaxHz.value * 1.005) activeIdx.push(i);
  }
  if (activeIdx.length < 2) return [];

  const rowH = SPEC_H / slices;
  const cells: { x: number; y: number; w: number; h: number; fill: string }[] = [];
  for (let s = 0; s < slices; s++) {
    const y = SPEC_Y0 + s * rowH;
    const row = t.waterfall_db[s];
    for (let j = 0; j < activeIdx.length; j++) {
      const fi = activeIdx[j];
      const u0 = j === 0 ? 0 : (wfFreqNorm(freqs[activeIdx[j - 1]]) + wfFreqNorm(freqs[fi])) * 0.5;
      const u1 = j + 1 === activeIdx.length ? 1 : (wfFreqNorm(freqs[fi]) + wfFreqNorm(freqs[activeIdx[j + 1]])) * 0.5;
      const x = SPEC_X0 + u0 * SPEC_W;
      const w = Math.max(1, (u1 - u0) * SPEC_W + 0.6);
      const v = row[fi] ?? floorDb;
      cells.push({ x, y, w, h: rowH + 0.6, fill: heatColor((v - floorDb) / spanDb) });
    }
  }
  return cells;
});

function onSplMove(e: MouseEvent) {
  const svg = e.currentTarget as SVGSVGElement;
  const rect = svg.getBoundingClientRect();
  const relX = ((e.clientX - rect.left) / rect.width) * W;
  if (relX < PAD.l || relX > W - PAD.r) {
    hoverIdx.value = null;
    return;
  }
  const u = (relX - PAD.l) / PW;
  const f = Math.pow(10, LOG_MIN + u * (LOG_MAX - LOG_MIN));
  let best = 0;
  let dist = Infinity;
  props.review.freqs_hz.forEach((hz, i) => {
    const d = Math.abs(hz - f);
    if (d < dist) {
      dist = d;
      best = i;
    }
  });
  hoverIdx.value = best;
}

function onTimeMove(e: MouseEvent) {
  const svg = e.currentTarget as SVGSVGElement;
  const rect = svg.getBoundingClientRect();
  const relX = ((e.clientX - rect.left) / rect.width) * W;
  if (relX < PAD.l || relX > W - PAD.r) {
    hoverTimeMs.value = null;
    return;
  }
  const { lo, hi } = timeBounds.value;
  hoverTimeMs.value = lo + ((relX - PAD.l) / PW) * (hi - lo);
}

function onEtcMove(e: MouseEvent) {
  const svg = e.currentTarget as SVGSVGElement;
  const rect = svg.getBoundingClientRect();
  const relX = ((e.clientX - rect.left) / rect.width) * W;
  if (relX < PAD.l || relX > W - PAD.r) {
    hoverEtcMs.value = null;
    return;
  }
  hoverEtcMs.value = -2 + ((relX - PAD.l) / PW) * 62;
}

function onSpecMove(e: MouseEvent) {
  const t = wfTrace.value;
  if (!t || !t.waterfall_db.length) return;
  const svg = e.currentTarget as SVGSVGElement;
  const rect = svg.getBoundingClientRect();
  const relX = ((e.clientX - rect.left) / rect.width) * W;
  const relY = ((e.clientY - rect.top) / rect.height) * WF_H;
  if (relX < SPEC_X0 || relX > SPEC_X0 + SPEC_W || relY < SPEC_Y0 || relY > SPEC_Y0 + SPEC_H) {
    hoverSpec.value = null;
    return;
  }
  const u = (relX - SPEC_X0) / SPEC_W;
  const hz = Math.pow(10, Math.log10(WF_MIN) + u * (Math.log10(wfMaxHz.value) - Math.log10(WF_MIN)));
  const s = Math.min(t.waterfall_db.length - 1, Math.max(0, Math.floor(((relY - SPEC_Y0) / SPEC_H) * t.waterfall_db.length)));
  const freqs = props.review.waterfall_freqs_hz;
  let bestFi = 0;
  let dist = Infinity;
  for (let i = 0; i < freqs.length; i++) {
    const d = Math.abs(freqs[i] - hz);
    if (d < dist) {
      dist = d;
      bestFi = i;
    }
  }
  hoverSpec.value = {
    hz: freqs[bestFi] ?? hz,
    ms: props.review.waterfall_times_ms[s] ?? s * 12.5,
    db: t.waterfall_db[s][bestFi] ?? wfScale.value.floorDb,
    x: relX,
    y: relY,
  };
}

const hoverReadout = computed(() => {
  if (hoverIdx.value === null) return null;
  const i = hoverIdx.value;
  const hz = props.review.freqs_hz[i];
  if (hz === undefined) return null;
  return {
    x: xFreq(hz),
    hz,
    items: splSeries.value.map((s) => ({
      channel: s.channel,
      color: s.color,
      db: s.values[i],
      phase: s.trace.phase_deg[i],
      gd: s.trace.group_delay_ms[i],
    })),
  };
});
</script>

<template>
  <div class="chart-card" data-testid="audio-chart">
    <!-- Sub-toolbar: chart-specific controls + live hover telemetry -->
    <div class="chart-meta">
      <div v-if="view === 'impulse'" class="meta-row">
        <div class="sub-toggle">
          <button :class="['pill', { active: timeMode === 'step' }]" @click="timeMode = 'step'">Step Response (Polarity)</button>
          <button :class="['pill', { active: timeMode === 'impulse' }]" @click="timeMode = 'impulse'">Impulse Response</button>
        </div>
        <div class="sub-toggle">
          <button :class="['pill', { active: timeZoom === 'direct' }]" @click="timeZoom = 'direct'">Direct (−2..6 ms)</button>
          <button :class="['pill', { active: timeZoom === 'full' }]" @click="timeZoom = 'full'">Full</button>
        </div>
        <div v-if="timeHoverReadout" class="readout mono">
          <span class="hz-badge">{{ timeHoverReadout.ms >= 0 ? "+" : "" }}{{ timeHoverReadout.ms.toFixed(2) }} ms</span>
          <span v-for="item in timeHoverReadout.items" :key="item.channel" class="readout-item">
            <i class="dot" :style="{ background: item.color }" />
            {{ item.channel }}: {{ (item.val * 100).toFixed(0) }}%
          </span>
        </div>
      </div>

      <div v-else-if="view === 'etc'" class="meta-row">
        <div v-if="etcHoverReadout" class="readout mono">
          <span class="hz-badge">
            {{ etcHoverReadout.ms >= 0 ? "+" : "" }}{{ etcHoverReadout.ms.toFixed(1) }} ms
            <template v-if="etcHoverReadout.ms > 0"> (+{{ etcHoverReadout.distM.toFixed(2) }} m / {{ etcHoverReadout.distFt.toFixed(1) }} ft)</template>
          </span>
          <span v-for="item in etcHoverReadout.items" :key="item.channel" class="readout-item">
            <i class="dot" :style="{ background: item.color }" />
            {{ item.channel }}: {{ item.db.toFixed(1) }} dB
          </span>
        </div>
        <div v-else class="muted small">
          Hover across ETC for exact reflection time, path distance, and dB below direct sound
        </div>
      </div>

      <div v-else-if="view === 'waterfall'" class="meta-row">
        <div class="sub-toggle">
          <button data-testid="wf-mode-3d" :class="['pill', { active: wfMode === '3d' }]" @click="wfMode = '3d'">3D Waterfall</button>
          <button data-testid="wf-mode-spec" :class="['pill', { active: wfMode === 'spectrogram' }]" @click="wfMode = 'spectrogram'">2D Spectrogram</button>
        </div>
        <div class="sub-toggle">
          <button :class="['pill', { active: wfMaxHz === 300 }]" @click="wfMaxHz = 300">20–300 Hz</button>
          <button :class="['pill', { active: wfMaxHz === 500 }]" @click="wfMaxHz = 500">20–500 Hz</button>
        </div>
        <div class="sub-toggle">
          <button v-for="rng in ([30, 45, 60] as const)" :key="rng" :class="['pill', { active: wfRangeDb === rng }]" @click="wfRangeDb = rng">
            {{ rng }} dB
          </button>
        </div>
        <div v-if="wfMode === 'spectrogram' && hoverSpec" class="readout mono">
          <span class="hz-badge">{{ hoverSpec.hz.toFixed(1) }} Hz · {{ hoverSpec.ms.toFixed(0) }} ms</span>
          <span class="readout-item">{{ hoverSpec.db.toFixed(1) }} dB</span>
        </div>
      </div>

      <div v-else-if="hoverReadout" class="readout mono">
        <span class="hz-badge">{{ hoverReadout.hz >= 1000 ? `${(hoverReadout.hz / 1000).toFixed(2)} kHz` : `${hoverReadout.hz.toFixed(1)} Hz` }}</span>
        <span v-for="item in hoverReadout.items" :key="item.channel" class="readout-item">
          <i class="dot" :style="{ background: item.color }" />
          {{ item.channel }}:
          <template v-if="view === 'spl'">{{ item.db.toFixed(1) }} dB</template>
          <template v-else>{{ item.phase.toFixed(0) }}° · {{ item.gd.toFixed(1) }} ms</template>
        </span>
      </div>

      <div v-else class="muted small">
        Hover across the graph for exact Hz / dB / phase telemetry
      </div>
    </div>

    <!-- 1. SPL / Frequency Response -->
    <svg
      v-if="view === 'spl'"
      :viewBox="`0 0 ${W} ${H}`"
      class="plot-svg"
      @mousemove="onSplMove"
      @mouseleave="hoverIdx = null"
    >
      <defs>
        <clipPath id="spl-plot-clip">
          <rect :x="PAD.l" :y="PAD.t" :width="PW" :height="PH" />
        </clipPath>
      </defs>
      <rect :x="PAD.l" :y="PAD.t" :width="PW" :height="PH" fill="#0B0B0F" stroke="#282838" />
      <g v-for="db in splBounds.ticks" :key="db">
        <line :x1="PAD.l" :x2="W - PAD.r" :y1="ySpl(db)" :y2="ySpl(db)" :stroke="db % 10 === 0 ? '#272736' : '#181823'" />
        <text v-if="db % 5 === 0" :x="PAD.l - 9" :y="ySpl(db) + 3.5" text-anchor="end" class="ax-lbl">{{ db }}</text>
      </g>
      <g v-for="f in FREQ_MINOR" :key="`m-${f}`">
        <line :x1="xFreq(f)" :x2="xFreq(f)" :y1="PAD.t" :y2="H - PAD.b" stroke="#13131C" />
      </g>
      <g v-for="f in FREQ_TICKS" :key="f">
        <line :x1="xFreq(f)" :x2="xFreq(f)" :y1="PAD.t" :y2="H - PAD.b" :stroke="[100, 1000, 10000].includes(f) ? '#2C2C3D' : '#1B1B26'" />
        <text :x="xFreq(f)" :y="H - PAD.b + 17" text-anchor="middle" class="ax-lbl">{{ fmtHz(f) }}</text>
      </g>
      <text x="15" :y="PAD.t + PH / 2" text-anchor="middle" :transform="`rotate(-90 15 ${PAD.t + PH / 2})`" class="ax-title">SPL (dB rel)</text>

      <g clip-path="url(#spl-plot-clip)">
        <path
          v-for="p in splPaths"
          :key="p.channel"
          :d="p.d"
          fill="none"
          :stroke="p.color"
          stroke-width="2.1"
          stroke-linejoin="round"
        />
        <g v-if="hoverReadout">
          <line :x1="hoverReadout.x" :x2="hoverReadout.x" :y1="PAD.t" :y2="H - PAD.b" stroke="rgba(255,226,122,0.55)" stroke-dasharray="3 3" />
          <circle
            v-for="item in hoverReadout.items"
            :key="item.channel"
            :cx="hoverReadout.x"
            :cy="ySpl(item.db)"
            r="3.8"
            :fill="item.color"
            stroke="#0A0A0B"
            stroke-width="1.3"
          />
        </g>
      </g>
    </svg>

    <!-- 2. Phase & Group Delay -->
    <svg
      v-else-if="view === 'phase'"
      :viewBox="`0 0 ${W} ${PHASE_H}`"
      class="plot-svg"
      @mousemove="onSplMove"
      @mouseleave="hoverIdx = null"
    >
      <defs>
        <clipPath id="phase-top-clip">
          <rect :x="PAD.l" :y="TOP_Y0" :width="PW" :height="H_TOP" />
        </clipPath>
        <clipPath id="phase-bot-clip">
          <rect :x="PAD.l" :y="BOT_Y0" :width="PW" :height="H_BOT" />
        </clipPath>
      </defs>

      <!-- Top: Excess Phase -->
      <rect :x="PAD.l" :y="TOP_Y0" :width="PW" :height="H_TOP" fill="#0B0B0F" stroke="#282838" />
      <g v-for="deg in [-180, -90, 0, 90, 180]" :key="deg">
        <line :x1="PAD.l" :x2="W - PAD.r" :y1="yPhase(deg)" :y2="yPhase(deg)" :stroke="deg === 0 ? '#343448' : '#1A1A25'" />
        <text :x="PAD.l - 9" :y="yPhase(deg) + 3.5" text-anchor="end" class="ax-lbl">{{ deg }}°</text>
      </g>
      <g v-for="f in FREQ_TICKS" :key="`pt-${f}`">
        <line :x1="xFreq(f)" :x2="xFreq(f)" :y1="TOP_Y0" :y2="TOP_Y0 + H_TOP" :stroke="[100, 1000, 10000].includes(f) ? '#29293A' : '#181823'" />
      </g>
      <g clip-path="url(#phase-top-clip)">
        <path v-for="p in phasePaths" :key="`ph-${p.channel}`" :d="p.phase" fill="none" :stroke="p.color" stroke-width="1.7" opacity="0.92" />
        <circle
          v-for="item in hoverReadout?.items ?? []"
          :key="`phc-${item.channel}`"
          :cx="hoverReadout!.x"
          :cy="yPhase(item.phase)"
          r="3.2"
          :fill="item.color"
          stroke="#0A0A0B"
          stroke-width="1.1"
        />
      </g>
      <text :x="PAD.l + 10" :y="TOP_Y0 + 15" class="pane-tag">Excess Phase (arrival-aligned)</text>

      <!-- Bottom: Group Delay -->
      <rect :x="PAD.l" :y="BOT_Y0" :width="PW" :height="H_BOT" fill="#0B0B0F" stroke="#282838" />
      <g v-for="ms in [0, 10, 20, 30, 40]" :key="ms">
        <line :x1="PAD.l" :x2="W - PAD.r" :y1="yGd(ms)" :y2="yGd(ms)" :stroke="ms === 0 ? '#343448' : '#1A1A25'" />
        <text :x="PAD.l - 9" :y="yGd(ms) + 3.5" text-anchor="end" class="ax-lbl">{{ ms }} ms</text>
      </g>
      <g v-for="f in FREQ_TICKS" :key="`gd-${f}`">
        <line :x1="xFreq(f)" :x2="xFreq(f)" :y1="BOT_Y0" :y2="BOT_Y0 + H_BOT" :stroke="[100, 1000, 10000].includes(f) ? '#29293A' : '#181823'" />
        <text :x="xFreq(f)" :y="BOT_Y0 + H_BOT + 18" text-anchor="middle" class="ax-lbl">{{ fmtHz(f) }}</text>
      </g>
      <g clip-path="url(#phase-bot-clip)">
        <path v-for="p in phasePaths" :key="`g-${p.channel}`" :d="p.gd" fill="none" :stroke="p.color" stroke-width="1.9" stroke-linejoin="round" />
        <circle
          v-for="item in hoverReadout?.items ?? []"
          :key="`gdc-${item.channel}`"
          :cx="hoverReadout!.x"
          :cy="yGd(Math.max(-5, Math.min(40, item.gd)))"
          r="3.2"
          :fill="item.color"
          stroke="#0A0A0B"
          stroke-width="1.1"
        />
      </g>
      <text :x="PAD.l + 10" :y="BOT_Y0 + 15" class="pane-tag">Group Delay (ms, 1/6-oct smoothed)</text>

      <line
        v-if="hoverReadout"
        :x1="hoverReadout.x"
        :x2="hoverReadout.x"
        :y1="TOP_Y0"
        :y2="BOT_Y0 + H_BOT"
        stroke="rgba(255,226,122,0.48)"
        stroke-dasharray="3 3"
      />
    </svg>

    <!-- 3. Impulse & Step Response (Polarity) -->
    <svg
      v-else-if="view === 'impulse'"
      :viewBox="`0 0 ${W} ${H}`"
      class="plot-svg"
      @mousemove="onTimeMove"
      @mouseleave="hoverTimeMs = null"
    >
      <defs>
        <clipPath id="impulse-plot-clip">
          <rect :x="PAD.l" :y="PAD.t" :width="PW" :height="PH" />
        </clipPath>
      </defs>
      <rect :x="PAD.l" :y="PAD.t" :width="PW" :height="PH" fill="#0B0B0F" stroke="#282838" />
      <g v-for="v in [-1, -0.5, 0, 0.5, 1]" :key="v">
        <line :x1="PAD.l" :x2="W - PAD.r" :y1="yNorm(v)" :y2="yNorm(v)" :stroke="v === 0 ? '#38384E' : '#1A1A25'" />
        <text :x="PAD.l - 9" :y="yNorm(v) + 3.5" text-anchor="end" class="ax-lbl">{{ v > 0 ? `+${v}` : v }}</text>
      </g>
      <g v-for="ms in timeTicks" :key="ms">
        <line
          v-if="ms >= timeBounds.lo && ms <= timeBounds.hi"
          :x1="xTime(ms)"
          :x2="xTime(ms)"
          :y1="PAD.t"
          :y2="H - PAD.b"
          :stroke="ms === 0 ? 'rgba(242,169,44,0.55)' : '#1A1A25'"
          :stroke-dasharray="ms === 0 ? '4 4' : undefined"
        />
        <text v-if="ms >= timeBounds.lo && ms <= timeBounds.hi" :x="xTime(ms)" :y="H - PAD.b + 17" text-anchor="middle" class="ax-lbl">{{ ms }} ms</text>
      </g>
      <g clip-path="url(#impulse-plot-clip)">
        <path
          v-for="p in timePaths"
          :key="p.channel"
          :d="p.d"
          fill="none"
          :stroke="p.color"
          stroke-width="2.1"
          stroke-linejoin="round"
        />
        <g v-if="timeHoverReadout">
          <line :x1="timeHoverReadout.x" :x2="timeHoverReadout.x" :y1="PAD.t" :y2="H - PAD.b" stroke="rgba(255,226,122,0.5)" stroke-dasharray="3 3" />
          <circle
            v-for="item in timeHoverReadout.items"
            :key="item.channel"
            :cx="timeHoverReadout.x"
            :cy="yNorm(item.val)"
            r="3.4"
            :fill="item.color"
            stroke="#0A0A0B"
            stroke-width="1.2"
          />
        </g>
      </g>
      <text :x="PAD.l + 10" :y="PAD.t + 16" class="pane-tag">
        {{ timeMode === "step" ? "Normalized Step Response — negative initial step indicates inverted acoustic polarity" : "Normalized Impulse Response (peak-aligned)" }}
      </text>
    </svg>

    <!-- 4. Dedicated Full-Height Energy-Time Curve (ETC) -->
    <svg
      v-else-if="view === 'etc'"
      :viewBox="`0 0 ${W} ${H}`"
      class="plot-svg"
      @mousemove="onEtcMove"
      @mouseleave="hoverEtcMs = null"
    >
      <defs>
        <clipPath id="etc-plot-clip">
          <rect :x="PAD.l" :y="PAD.t" :width="PW" :height="PH" />
        </clipPath>
      </defs>
      <rect :x="PAD.l" :y="PAD.t" :width="PW" :height="PH" fill="#0B0B0F" stroke="#282838" />
      <g v-for="db in [0, -10, -15, -20, -30, -40, -50, -60]" :key="db">
        <line
          :x1="PAD.l"
          :x2="W - PAD.r"
          :y1="yEtc(db)"
          :y2="yEtc(db)"
          :stroke="db === -15 ? 'rgba(224,90,56,0.55)' : db === -20 ? 'rgba(242,169,44,0.38)' : '#1A1A25'"
          :stroke-dasharray="db === -15 || db === -20 ? '5 4' : undefined"
        />
        <text v-if="db !== -15" :x="PAD.l - 9" :y="yEtc(db) + 3.5" text-anchor="end" class="ax-lbl">{{ db }} dB</text>
        <text v-else :x="W - PAD.r - 6" :y="yEtc(db) - 4" text-anchor="end" class="ref-lbl">−15 dB reflection target</text>
      </g>
      <g v-for="ms in [0, 5, 10, 15, 20, 25, 30, 40, 50, 60]" :key="ms">
        <line :x1="xEtc(ms)" :x2="xEtc(ms)" :y1="PAD.t" :y2="H - PAD.b" :stroke="ms === 0 ? 'rgba(242,169,44,0.45)' : '#181823'" />
        <text :x="xEtc(ms)" :y="H - PAD.b + 17" text-anchor="middle" class="ax-lbl">{{ ms }} ms</text>
      </g>
      <g clip-path="url(#etc-plot-clip)">
        <path v-for="p in etcPaths" :key="`etc-${p.channel}`" :d="p.d" fill="none" :stroke="p.color" stroke-width="1.9" opacity="0.94" stroke-linejoin="round" />
        <g v-if="etcHoverReadout">
          <line :x1="etcHoverReadout.x" :x2="etcHoverReadout.x" :y1="PAD.t" :y2="H - PAD.b" stroke="rgba(255,226,122,0.5)" stroke-dasharray="3 3" />
          <circle
            v-for="item in etcHoverReadout.items"
            :key="item.channel"
            :cx="etcHoverReadout.x"
            :cy="yEtc(Math.max(-60, Math.min(0, item.db)))"
            r="3.4"
            :fill="item.color"
            stroke="#0A0A0B"
            stroke-width="1.2"
          />
        </g>
      </g>
      <text :x="W - PAD.r - 10" :y="PAD.t + 16" text-anchor="end" class="pane-tag">Energy-Time Curve (ETC) · Early Reflections</text>
    </svg>

    <!-- 5. Dedicated Full-Size CSD Waterfall (3D REW-style) or 2D Spectrogram -->
    <svg
      v-else-if="wfMode === '3d'"
      :viewBox="`0 0 ${W} ${WF_H}`"
      class="plot-svg"
      data-testid="waterfall-3d"
    >
      <!-- Back wall (t = 0 ms plane) -->
      <rect
        :x="WF_WALL_X0"
        :y="WF_WALL_Y0"
        :width="WF_BASE_W"
        :height="WF_WALL_H"
        fill="#0C0C12"
        stroke="#2A2A3B"
      />
      <!-- Perspective floor (t = 0 ms back -> t = 300 ms front) -->
      <polygon
        :points="`${WF_WALL_X0},${WF_WALL_Y1} ${WF_WALL_X0 + WF_BASE_W},${WF_WALL_Y1} ${WF_WALL_X0 + WF_DEPTH_X + WF_BASE_W},${WF_WALL_Y1 + WF_DEPTH_Y} ${WF_WALL_X0 + WF_DEPTH_X},${WF_WALL_Y1 + WF_DEPTH_Y}`"
        fill="#08080D"
        stroke="#2A2A3B"
      />
      <!-- Left side perspective wall -->
      <polygon
        :points="`${WF_WALL_X0},${WF_WALL_Y0} ${WF_WALL_X0},${WF_WALL_Y1} ${WF_WALL_X0 + WF_DEPTH_X},${WF_WALL_Y1 + WF_DEPTH_Y} ${WF_WALL_X0 + WF_DEPTH_X},${WF_WALL_Y0 + WF_DEPTH_Y}`"
        fill="rgba(16,16,26,0.35)"
        stroke="#1F1F2E"
      />

      <!-- Back-wall horizontal dB SPL gridlines & labels -->
      <g v-for="db in wfScale.ticks" :key="`wdb-${db}`">
        <line
          :x1="WF_WALL_X0"
          :x2="WF_WALL_X0 + WF_BASE_W"
          :y1="WF_WALL_Y1 - ((db - wfScale.floorDb) / Math.max(wfScale.topDb - wfScale.floorDb, 1)) * WF_WALL_H"
          :y2="WF_WALL_Y1 - ((db - wfScale.floorDb) / Math.max(wfScale.topDb - wfScale.floorDb, 1)) * WF_WALL_H"
          :stroke="db % 10 === 0 ? '#272738' : '#181824'"
        />
        <text
          :x="WF_WALL_X0 - 9"
          :y="WF_WALL_Y1 - ((db - wfScale.floorDb) / Math.max(wfScale.topDb - wfScale.floorDb, 1)) * WF_WALL_H + 3.5"
          text-anchor="end"
          class="ax-lbl"
        >
          {{ db }} dB
        </text>
      </g>

      <!-- Frequency gridlines on back wall + angled depth lines on floor + front Hz ticks -->
      <g v-for="f in wfFreqTicks" :key="`wf-${f}`">
        <line
          :x1="WF_WALL_X0 + wfFreqNorm(f) * WF_BASE_W"
          :x2="WF_WALL_X0 + wfFreqNorm(f) * WF_BASE_W"
          :y1="WF_WALL_Y0"
          :y2="WF_WALL_Y1"
          :stroke="[50, 100, 200].includes(f) ? '#28283A' : '#181823'"
        />
        <line
          :x1="WF_WALL_X0 + wfFreqNorm(f) * WF_BASE_W"
          :x2="WF_WALL_X0 + WF_DEPTH_X + wfFreqNorm(f) * WF_BASE_W"
          :y1="WF_WALL_Y1"
          :y2="WF_WALL_Y1 + WF_DEPTH_Y"
          :stroke="[50, 100, 200].includes(f) ? '#252536' : '#161621'"
        />
        <text
          :x="WF_WALL_X0 + WF_DEPTH_X + wfFreqNorm(f) * WF_BASE_W"
          :y="WF_WALL_Y1 + WF_DEPTH_Y + 19"
          text-anchor="middle"
          class="ax-lbl"
        >
          {{ f }}
        </text>
      </g>
      <text
        :x="WF_WALL_X0 + WF_DEPTH_X + WF_BASE_W / 2"
        :y="WF_H - 6"
        text-anchor="middle"
        class="ax-title"
      >
        Frequency (Hz) — {{ waterfallChannel }} CSD Decay (0 ms back → 300 ms front)
      </text>

      <!-- Floor time-depth reference lines (50, 100, 150, 200, 250 ms) -->
      <g v-for="tMs in [50, 100, 150, 200, 250]" :key="`wft-${tMs}`">
        <line
          :x1="WF_WALL_X0 + (tMs / 300) * WF_DEPTH_X"
          :x2="WF_WALL_X0 + (tMs / 300) * WF_DEPTH_X + WF_BASE_W"
          :y1="WF_WALL_Y1 + (tMs / 300) * WF_DEPTH_Y"
          :y2="WF_WALL_Y1 + (tMs / 300) * WF_DEPTH_Y"
          stroke="#191926"
        />
      </g>

      <!-- Opaque back-to-front CSD waterfall ridges (t = 0 ms back -> t = 300 ms front) -->
      <g v-for="sl in wf3dSlices" :key="sl.s">
        <path :d="sl.fill" :fill="sl.bodyFill" fill-opacity="0.96" />
        <path :d="sl.line" fill="none" :stroke="sl.stroke" :stroke-width="sl.strokeWidth" stroke-linejoin="round" />
      </g>
      <!-- Render time-depth labels in a top layer so foreground ridges never occlude "0 ms" -->
      <g>
        <text
          v-for="sl in wf3dSlices.filter((x) => x.showTimeTick)"
          :key="`t-${sl.s}`"
          :x="sl.tickX + 2"
          :y="sl.tickY"
          class="wf-lbl wf-lbl-top"
        >
          {{ Math.round(sl.tMs) }} ms
        </text>
      </g>

      <text :x="WF_WALL_X0 + 10" :y="WF_WALL_Y0 - 8" class="pane-tag">
        CSD Waterfall · {{ waterfallChannel }} (20–{{ wfMaxHz }} Hz · {{ wfRangeDb }} dB range)
      </text>
    </svg>

    <!-- 5b. 2D Spectrogram (Frequency X vs Decay Time Y, color = dB) -->
    <svg
      v-else
      :viewBox="`0 0 ${W} ${WF_H}`"
      class="plot-svg"
      data-testid="waterfall-spec"
      @mousemove="onSpecMove"
      @mouseleave="hoverSpec = null"
    >
      <rect :x="SPEC_X0" :y="SPEC_Y0" :width="SPEC_W" :height="SPEC_H" fill="#0A0A12" stroke="#282838" />
      <g>
        <rect
          v-for="(c, idx) in specCells"
          :key="idx"
          :x="c.x"
          :y="c.y"
          :width="c.w"
          :height="c.h"
          :fill="c.fill"
        />
      </g>

      <!-- Frequency grid & labels -->
      <g v-for="f in wfFreqTicks" :key="`sf-${f}`">
        <line
          :x1="SPEC_X0 + wfFreqNorm(f) * SPEC_W"
          :x2="SPEC_X0 + wfFreqNorm(f) * SPEC_W"
          :y1="SPEC_Y0"
          :y2="SPEC_Y0 + SPEC_H"
          stroke="rgba(255,255,255,0.12)"
          stroke-dasharray="2 3"
        />
        <text :x="SPEC_X0 + wfFreqNorm(f) * SPEC_W" :y="SPEC_Y0 + SPEC_H + 18" text-anchor="middle" class="ax-lbl">
          {{ f }} Hz
        </text>
      </g>

      <!-- Decay time grid & labels (0 ms top -> 300 ms bottom) -->
      <g v-for="tMs in [0, 50, 100, 150, 200, 250, 300]" :key="`st-${tMs}`">
        <line
          :x1="SPEC_X0"
          :x2="SPEC_X0 + SPEC_W"
          :y1="SPEC_Y0 + (tMs / 300) * SPEC_H"
          :y2="SPEC_Y0 + (tMs / 300) * SPEC_H"
          stroke="rgba(255,255,255,0.12)"
        />
        <text :x="SPEC_X0 - 9" :y="SPEC_Y0 + (tMs / 300) * SPEC_H + 3.5" text-anchor="end" class="ax-lbl">{{ tMs }} ms</text>
      </g>

      <!-- Vertical dB color legend bar -->
      <defs>
        <linearGradient id="spec-legend-grad" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="rgb(254,243,138)" />
          <stop offset="16%" stop-color="rgb(245,158,11)" />
          <stop offset="34%" stop-color="rgb(6,182,212)" />
          <stop offset="55%" stop-color="rgb(37,99,235)" />
          <stop offset="78%" stop-color="rgb(22,42,86)" />
          <stop offset="100%" stop-color="rgb(10,10,18)" />
        </linearGradient>
      </defs>
      <rect :x="SPEC_X0 + SPEC_W + 16" :y="SPEC_Y0" width="14" :height="SPEC_H" fill="url(#spec-legend-grad)" stroke="#2A2A3B" />
      <g v-for="db in wfScale.ticks" :key="`sl-${db}`">
        <text
          :x="SPEC_X0 + SPEC_W + 36"
          :y="SPEC_Y0 + (1 - (db - wfScale.floorDb) / Math.max(wfScale.topDb - wfScale.floorDb, 1)) * SPEC_H + 3.5"
          class="ax-lbl"
        >
          {{ db }} dB
        </text>
      </g>

      <!-- Hover crosshair -->
      <g v-if="hoverSpec">
        <line :x1="hoverSpec.x" :x2="hoverSpec.x" :y1="SPEC_Y0" :y2="SPEC_Y0 + SPEC_H" stroke="rgba(255,255,255,0.65)" stroke-dasharray="3 3" />
        <line :x1="SPEC_X0" :x2="SPEC_X0 + SPEC_W" :y1="hoverSpec.y" :y2="hoverSpec.y" stroke="rgba(255,255,255,0.65)" stroke-dasharray="3 3" />
      </g>

      <text :x="SPEC_X0" :y="SPEC_Y0 - 8" class="pane-tag">
        Spectrogram · {{ waterfallChannel }} (20–{{ wfMaxHz }} Hz · 0–300 ms)
      </text>
    </svg>
  </div>
</template>

<style scoped>
.chart-card {
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  border-radius: 12px;
  padding: 12px 14px 10px;
  display: grid;
  gap: 8px;
}
.chart-meta {
  display: flex;
  align-items: center;
  justify-content: space-between;
  min-height: 28px;
  gap: 10px;
  flex-wrap: wrap;
}
.meta-row {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  width: 100%;
}
.small { font-size: 0.8rem; }
.plot-svg { width: 100%; height: auto; display: block; }
.ax-lbl { font-size: 10.5px; fill: #9c9cb2; font-family: ui-monospace, monospace; }
.ax-title { font-size: 11px; fill: #b0b0c6; font-weight: 600; }
.pane-tag { font-size: 11px; fill: #c2c2d6; font-weight: 600; }
.ref-lbl { font-size: 9.5px; fill: #e07a5f; font-family: ui-monospace, monospace; }
.wf-lbl { font-size: 10px; fill: #9c9cb2; font-family: ui-monospace, monospace; }
.wf-lbl-top { paint-order: stroke; stroke: #0a0a0f; stroke-width: 3.5px; stroke-linejoin: round; }
.readout {
  display: flex;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
  font-size: 0.78rem;
}
.hz-badge {
  background: rgba(242, 169, 44, 0.16);
  color: var(--imp-gold-hi);
  padding: 2px 8px;
  border-radius: 999px;
  font-weight: 600;
}
.readout-item { display: inline-flex; align-items: center; gap: 5px; color: #dcdce6; }
.dot { width: 7px; height: 7px; border-radius: 999px; display: inline-block; }
.sub-toggle { display: flex; gap: 5px; }
.pill {
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  color: var(--imp-muted);
  border-radius: 999px;
  padding: 4px 11px;
  font-size: 0.76rem;
  cursor: pointer;
}
.pill.active {
  border-color: var(--imp-gold);
  color: var(--imp-gold-hi);
  background: rgba(242, 169, 44, 0.12);
}
</style>
