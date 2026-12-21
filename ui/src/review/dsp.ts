// Client-side audio DSP utilities for interactive Review charts:
// fractional-octave smoothing, psychoacoustic smoothing, spatial power averaging, and channel colors.

import type { ChannelTrace } from "../api";

export type SmoothingMode = "off" | "1/24" | "1/12" | "1/6" | "1/3" | "psy";

const CHANNEL_COLORS: Record<string, string> = {
  FL: "#F2A92C", // Impulse Gold
  FR: "#3B8CE6", // Impulse Blue
  C: "#E05A38",  // Impulse Coral
  SW1: "#A87FFB", // Sub Violet
  SW2: "#D977FF",
  SLA: "#2DD4BF", // Studio Teal
  SRA: "#4ADE80", // Studio Green
  SBL: "#F472B6", // Rose
  SBR: "#94A3B8", // Silver
};

export function channelColor(ch: string): string {
  return CHANNEL_COLORS[ch] ?? "#C8C8D0";
}

/** Fractional-octave RMS power smoothing on a log-spaced dB curve. */
export function smoothDb(freqs: number[], db: number[], mode: SmoothingMode): number[] {
  if (mode === "off" || freqs.length !== db.length || freqs.length < 3) return db;
  const n = freqs.length;
  const power = db.map((v) => Math.pow(10, v / 10));
  const out = new Array<number>(n);

  for (let i = 0; i < n; i++) {
    const f = freqs[i];
    let oct: number;
    if (mode === "1/24") oct = 1 / 24;
    else if (mode === "1/12") oct = 1 / 12;
    else if (mode === "1/6") oct = 1 / 6;
    else if (mode === "1/3") oct = 1 / 3;
    else {
      // Psychoacoustic: 1/24 below 100 Hz, widening smoothly to 1/6 above 1 kHz
      const t = Math.max(0, Math.min(1, Math.log10(Math.max(f, 20) / 100) / Math.log10(10)));
      oct = (1 / 24) * (1 - t) + (1 / 6) * t;
    }
    const factor = Math.pow(2, oct / 2);
    const fLo = f / factor;
    const fHi = f * factor;
    let sum = 0;
    let wsum = 0;
    for (let j = i; j >= 0 && freqs[j] >= fLo; j--) {
      const dist = Math.abs(Math.log2(freqs[j] / f)) / (oct / 2);
      const w = 0.5 * (1 + Math.cos(Math.PI * Math.min(1, dist)));
      sum += power[j] * w;
      wsum += w;
    }
    for (let j = i + 1; j < n && freqs[j] <= fHi; j++) {
      const dist = Math.abs(Math.log2(freqs[j] / f)) / (oct / 2);
      const w = 0.5 * (1 + Math.cos(Math.PI * Math.min(1, dist)));
      sum += power[j] * w;
      wsum += w;
    }
    out[i] = 10 * Math.log10(Math.max(sum / Math.max(wsum, 1e-12), 1e-24));
  }
  return out;
}

/** Spatial RMS power average across multiple positions of the same channel. */
export function spatialAverage(traces: ChannelTrace[]): ChannelTrace[] {
  const byChannel = new Map<string, ChannelTrace[]>();
  for (const t of traces) {
    const arr = byChannel.get(t.channel) ?? [];
    arr.push(t);
    byChannel.set(t.channel, arr);
  }
  const averaged: ChannelTrace[] = [];
  for (const [, list] of byChannel) {
    const base = list[0];
    if (list.length === 1) {
      averaged.push(base);
      continue;
    }
    const mag_db = base.mag_db.map((_, idx) => {
      const p = list.reduce((s, t) => s + Math.pow(10, t.mag_db[idx] / 10), 0) / list.length;
      return 10 * Math.log10(Math.max(p, 1e-24));
    });
    const waterfall_db = base.waterfall_db.map((slice, si) =>
      slice.map((_, fi) => {
        const p = list.reduce((s, t) => s + Math.pow(10, (t.waterfall_db[si]?.[fi] ?? -60) / 10), 0) / list.length;
        return 10 * Math.log10(Math.max(p, 1e-24));
      }),
    );
    averaged.push({
      ...base,
      position: -1,
      mag_db,
      waterfall_db,
    });
  }
  return averaged;
}
