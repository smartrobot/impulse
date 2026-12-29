// Dev-only interactive workflow simulator (activated via ?preview=1 outside Tauri).
// Simulates AVR discovery, CoreELEC mDNS, level checks, real-time channel-by-channel
// sweeps with live mic peak events, cancel/error states, and physically realistic
// multi-position room acoustics for the Review graphs — no real sweeps needed.

import { reactive } from "vue";
import type { ChannelTrace, PositionView, ReviewData, SessionView } from "./api";

export type SimFault = "none" | "clip" | "kodi_unreachable" | "restore_warn";

export const simState = reactive({
  enabled: false,
  fastMode: true,
  fault: "none" as SimFault,
});

function logGrid(minHz: number, maxHz: number, n: number): number[] {
  const lo = Math.log(minHz);
  const hi = Math.log(maxHz);
  return Array.from({ length: n }, (_, i) => Math.exp(lo + (i / (n - 1)) * (hi - lo)));
}

/** Synthesize physically realistic, multi-position acoustic review data. */
export function buildSimulatedReview(title: string, channels: string[], positions: number[]): ReviewData {
  const freqs = logGrid(10, 22000, 240);
  const wfFreqs = logGrid(20, 500, 120);
  const wfTimes = Array.from({ length: 25 }, (_, i) => i * 12.5);
  const chList = channels.length ? channels : ["FL", "C", "FR", "SRA", "SLA", "SW1"];
  const posList = positions.length ? positions : [0];

  const baseProfile: Record<string, { delayMs: number; polarity: number; levelDb: number; isSub?: boolean; sbirHz: number }> = {
    FL: { delayMs: 0.0, polarity: -1, levelDb: 0.0, sbirHz: 138 },
    C: { delayMs: -0.42, polarity: -1, levelDb: 0.4, sbirHz: 152 },
    FR: { delayMs: 0.14, polarity: -1, levelDb: -0.3, sbirHz: 126 },
    SRA: { delayMs: -3.25, polarity: 1, levelDb: -1.1, sbirHz: 185 },
    SLA: { delayMs: -3.12, polarity: 1, levelDb: -0.8, sbirHz: 174 },
    SBL: { delayMs: -4.1, polarity: 1, levelDb: -1.4, sbirHz: 165 },
    SBR: { delayMs: -4.2, polarity: 1, levelDb: -1.3, sbirHz: 170 },
    SW1: { delayMs: 4.85, polarity: 1, levelDb: 7.5, isSub: true, sbirHz: 72 },
  };

  const traces: ChannelTrace[] = [];
  for (const pos of posList) {
    const posSeed = (pos + 1) * 1.37;
    for (const ch of chList) {
      const cfg = baseProfile[ch] ?? { delayMs: 0, polarity: 1, levelDb: 0, sbirHz: 150 };
      const seatShift = pos === 0 ? 0 : Math.sin(posSeed * 2.1 + ch.charCodeAt(0)) * 0.45;
      const delayMs = cfg.delayMs + seatShift;

      const mag_db = freqs.map((f) => {
        if (cfg.isSub) {
          // Dual 18" extension down to 16 Hz, LPF rolloff above 100 Hz, room modes at 38 & 72 Hz
          const hp = -24 * Math.log10(1 + Math.pow(17 / f, 2));
          const lp = -24 * Math.log10(1 + Math.pow(f / 115, 2.6));
          const mode38 = (6.8 - pos * 0.35) * Math.exp(-Math.pow((f - 38.5) / 4.2, 2));
          const mode72 = (4.5 * Math.cos(pos * 0.7)) * Math.exp(-Math.pow((f - 72) / 7.5, 2));
          const dip56 = -5.5 * Math.exp(-Math.pow((f - (56 + pos * 1.5)) / 5.5, 2));
          return 75 + cfg.levelDb + hp + lp + mode38 + mode72 + dip56;
        }
        // Studio monitor (JBL 4412 style): clean 45 Hz-20 kHz, subtle room modes + SBIR + natural HF tilt
        const lfRoll = -18 * Math.log10(1 + Math.pow(44 / f, 2.2));
        const hfTilt = f > 1200 ? -1.1 * Math.log2(f / 1200) : 0;
        const mode38 = 4.2 * Math.exp(-Math.pow((f - 38.5) / 4.8, 2));
        const sbir = (-7.2 + pos * 0.4) * Math.exp(-Math.pow((f - (cfg.sbirHz + pos * 5)) / 14, 2));
        const comb =
          1.8 * Math.sin(Math.log(f) * 9.5 + posSeed + ch.charCodeAt(0)) * Math.exp(-Math.pow(Math.log10(f / 650), 2));
        const presence = 1.2 * Math.exp(-Math.pow((Math.log10(f) - Math.log10(2600)) / 0.14, 2));
        return 75 + cfg.levelDb + lfRoll + hfTilt + mode38 + sbir + comb + presence;
      });

      const phase_deg = freqs.map((f) => {
        const raw = cfg.isSub
          ? -140 * Math.log10(f / 20) + (cfg.polarity < 0 ? 180 : 0)
          : -55 * Math.log10(f / 100) + 28 * Math.sin(Math.log(f) * 2.2 + posSeed) + (cfg.polarity < 0 ? 180 : 0);
        let d = ((raw + 180) % 360 + 360) % 360 - 180;
        if (d > 180) d -= 360;
        return d;
      });

      const group_delay_ms = freqs.map((f) => {
        if (cfg.isSub) {
          return Math.max(0, 26 * Math.exp(-f / 42) + 8 * Math.exp(-Math.pow((f - 38.5) / 5.5, 2)) + 3.5);
        }
        return Math.max(-1, 14 * Math.exp(-f / 62) + 4.5 * Math.exp(-Math.pow((f - cfg.sbirHz) / 18, 2)) + 0.6);
      });

      // Impulse response (-4..+24 ms)
      const ir_time_ms = Array.from({ length: 240 }, (_, i) => -4 + (i / 239) * 28);
      const ir_norm = ir_time_ms.map((t) => {
        if (t < -0.5) return 0;
        const main = cfg.isSub
          ? cfg.polarity * Math.exp(-Math.pow((t - 2.2) / 3.2, 2)) * Math.cos(t * 0.48)
          : cfg.polarity * Math.exp(-Math.pow(t / 0.28, 2)) * Math.cos(t * 5.2);
        const refl1 = 0.24 * Math.exp(-Math.pow((t - 5.6) / 0.45, 2)) * Math.sin(t * 4.1);
        const refl2 = -0.15 * Math.exp(-Math.pow((t - 11.4) / 0.6, 2)) * Math.cos(t * 3.3);
        const decay = 0.08 * Math.exp(-Math.max(0, t) / 10) * Math.sin(t * 2.7 + posSeed);
        return Math.max(-1, Math.min(1, main + refl1 + refl2 + (t > 0.6 ? decay : 0)));
      });

      // Step response (-3..+20 ms): clearly shows negative vs positive polarity!
      const step_time_ms = Array.from({ length: 200 }, (_, i) => -3 + (i / 199) * 23);
      const step_norm = step_time_ms.map((t) => {
        if (t < -0.2) return 0;
        if (cfg.isSub) {
          const rise = 1 - Math.exp(-Math.max(0, t) / 2.8);
          return cfg.polarity * rise * Math.exp(-Math.max(0, t) / 14) * Math.cos(Math.max(0, t) * 0.22);
        }
        const rise = 1 / (1 + Math.exp(-(t - 0.15) * 9));
        const ring = Math.exp(-Math.max(0, t) / 4.2) * (0.88 + 0.16 * Math.cos(t * 1.4));
        return Math.max(-1, Math.min(1, cfg.polarity * rise * ring));
      });

      // ETC (-2..+60 ms)
      const etc_time_ms = Array.from({ length: 220 }, (_, i) => -2 + (i / 219) * 62);
      const etc_db = etc_time_ms.map((t) => {
        if (t < -0.4) return -54 + Math.sin(t * 17) * 1.5;
        const direct = Math.exp(-Math.pow(t / (cfg.isSub ? 3.5 : 0.45), 2));
        const floor = 0.015 * Math.exp(-Math.max(0, t) / 26);
        const r1 = 0.28 * Math.exp(-Math.pow((t - 6.2) / 0.9, 2));
        const r2 = 0.16 * Math.exp(-Math.pow((t - 13.8) / 1.1, 2));
        const r3 = 0.1 * Math.exp(-Math.pow((t - 24.5) / 1.4, 2));
        const env = Math.max(direct, floor + r1 + r2 + r3);
        return Math.max(-60, Math.min(0, 20 * Math.log10(Math.max(env, 1e-4))));
      });

      // CSD Waterfall (20..500 Hz, 8 slices 0..300 ms): room modes at 38.5 Hz & 72 Hz ring longer!
      const waterfall_db = wfTimes.map((tMs) =>
        wfFreqs.map((f) => {
          const base = cfg.isSub
            ? 82 - 20 * Math.log10(1 + Math.pow(f / 115, 2.4))
            : 75 - 16 * Math.log10(1 + Math.pow(44 / f, 2.1));
          const mode38 = 8.5 * Math.exp(-Math.pow((f - 38.5) / 4.2, 2)) * Math.exp(-tMs / 240);
          const mode72 = 5.5 * Math.exp(-Math.pow((f - 72) / 6.5, 2)) * Math.exp(-tMs / 170);
          const mode145 = 3.2 * Math.exp(-Math.pow((f - 145) / 11, 2)) * Math.exp(-tMs / 110);
          const decay = -(tMs / 300) * 34;
          return base + decay + mode38 + mode72 + mode145;
        }),
      );

      traces.push({
        position: pos,
        channel: ch,
        mag_db,
        phase_deg,
        group_delay_ms,
        ir_time_ms,
        ir_norm,
        step_time_ms,
        step_norm,
        etc_time_ms,
        etc_db,
        waterfall_db,
        arrival_ms: delayMs,
        rel_delay_ms: delayMs,
        rel_distance_m: delayMs * 0.343,
        polarity: cfg.polarity,
        polarity_info: {
          confidence: cfg.isSub ? 0.89 : 0.94,
          band_label: cfg.isSub ? "Sub (<100 Hz)" : "Woofer (120–260 Hz)",
          onset_ms: cfg.isSub ? 1.4 : 1.65,
          mid_polarity: cfg.isSub ? null : -cfg.polarity,
          hf_polarity: cfg.isSub ? null : cfg.polarity,
          rel_vs_ref: cfg.isSub || ch === "FL" ? null : cfg.polarity === -1 ? 0.92 : -0.84,
        },
        rel_level_db: cfg.levelDb,
        peak_linear: 0.72,
      });
    }
  }

  return {
    title,
    sample_rate: 48000,
    channels: chList,
    positions: posList,
    freqs_hz: freqs,
    waterfall_freqs_hz: wfFreqs,
    waterfall_times_ms: wfTimes,
    traces,
  };
}

export function installPreviewMock() {
  if (!import.meta.env.DEV || "__TAURI_INTERNALS__" in window) return;
  const params = new URLSearchParams(location.search);
  if (!params.has("preview")) return;

  simState.enabled = !params.has("clean");

  let cbId = 1;
  const callbacks = new Map<number, (v: unknown) => void>();
  const eventListeners = new Map<string, Set<number>>();

  function emitEvent(eventName: string, payload: unknown) {
    const ids = eventListeners.get(eventName);
    if (!ids) return;
    for (const id of ids) {
      callbacks.get(id)?.({ event: eventName, payload });
    }
  }

  const rx = {
    host: "192.168.1.87",
    name: "Denon AVR-X3800H",
    model: "AVR-X3800H",
    dirac_port: 36180,
    dirac_rest_port: 8090,
    audyssey_port: 1256,
  };

  let cancelled = false;
  let session: SessionView = {
    kind: null,
    receiver: null,
    channels: [],
    positions: [],
    next_position: null,
    can_finish: false,
    restore_blocked: false,
    ended: null,
    level_ready: false,
    level_db: null,
    stimulus_gains: [],
  };

  const recomputeNext = () => {
    const taken = new Set(session.positions.map((p) => p.position));
    let next: number | null = null;
    for (let i = 0; i < 8; i++) {
      if (!taken.has(i)) {
        next = i;
        break;
      }
    }
    session.next_position = session.ended ? null : next;
    session.can_finish =
      session.positions.length > 0 &&
      session.positions.every((p) => p.state !== "failed") &&
      !session.restore_blocked;
  };

  const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

  async function runSimulatedSweep(channels: string[]) {
    cancelled = false;
    const stepMs = simState.fastMode ? 240 : 650;
    const slots = [...channels, `${channels[0] ?? "FL"} repeat`];
    emitEvent("measure-event", { kind: "log", line: `[SIM] Starting ${slots.length}-slot 48 kHz sweep` });
    for (let i = 0; i < slots.length; i++) {
      if (cancelled) {
        emitEvent("measure-event", { kind: "log", line: "[SIM] Sweep cancelled" });
        throw "cancelled";
      }
      emitEvent("measure-event", { kind: "progress", channel: slots[i], step: i + 1 });
      const peak = slots[i] === "SW1" ? -14.2 : -18.5 + Math.sin(i * 1.4) * 2.5;
      emitEvent("measure-event", { kind: "level", peak_dbfs: simState.fault === "clip" ? -0.4 : peak });
      await sleep(stepMs);
    }
    emitEvent("measure-event", { kind: "log", line: "[SIM] Clock drift +14.2 ppm · residual 0.02 samples · IRs extracted" });
  }

  const w = window as unknown as Record<string, unknown>;
  w.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener(eventName: string, id: number) {
      eventListeners.get(eventName)?.delete(id);
    },
  };
  w.__TAURI_INTERNALS__ = {
    transformCallback(cb: (v: unknown) => void) {
      const id = cbId++;
      callbacks.set(id, cb);
      return id;
    },
    unregisterCallback(id: number) {
      callbacks.delete(id);
    },
    async invoke(cmd: string, args: Record<string, unknown> = {}) {
      switch (cmd) {
        case "session_view":
          return { ...session, positions: [...session.positions] };
        case "discover":
          return [rx];
        case "receiver_speakers":
          return ["FL", "C", "FR", "SRA", "SLA", "SBR", "SBL", "TFL", "TFR", "TRL", "TRR", "SW1", "SW2"];
        case "discover_coreelec":
          if (simState.fault === "kodi_unreachable") return [];
          return [
            { name: "CoreELEC · Theater", host: "192.168.1.50", port: 8080, hostname: "CoreELEC.local", http_advertised: true },
          ];
        case "capture_devices":
          return [
            { name: "USB Measurement Mic (48 kHz)", id: "hw:CARD=USBMic,DEV=0" },
            { name: "USB Measurement Mic (PipeWire)", id: "pipewire" },
          ];
        case "mic_check":
          await sleep(simState.fastMode ? 350 : 1200);
          return {
            stream: { device: "USB Measurement Mic (48 kHz)", rate: 48000, device_channels: 1, channel: 1, sample_format: "i32", exclusive: true },
            frames: 144000,
            seconds: 3.0,
            peak_dbfs: -49.4,
            clipped: 0,
            integrity_ok: true,
            errors: [],
          };
        case "test_coreelec":
          if (simState.fault === "kodi_unreachable") throw "connection to 192.168.1.50:8080 failed: connection refused";
          return "Kodi 21.1 (pong)";
        case "start_audyssey":
          session = {
            kind: "audyssey",
            receiver: "AVR-X3800H",
            channels: ["FL", "C", "FR", "SRA", "SLA", "SW1"],
            positions: [],
            next_position: 0,
            can_finish: false,
            restore_blocked: false,
            ended: null,
            level_ready: false,
            level_db: null,
            stimulus_gains: [],
            sub_channels: [1],
          };
          return { ...session };
        case "start_usb":
          session = {
            kind: "usb",
            receiver: "AVR-X3800H (192.168.1.87)",
            channels: ["FL", "C", "FR", "SRA", "SLA", "SW1"],
            positions: [],
            next_position: 0,
            can_finish: false,
            restore_blocked: false,
            ended: null,
            level_ready: false,
            level_db: null,
            stimulus_gains: [],
          };
          return { ...session };
        case "start_coreelec": {
          const cfg = (args.cfg ?? {}) as {
            kodi_host?: string;
            kodi_port?: number;
            layout?: string;
            receiver_host?: string | null;
            atmos_speakers?: string[] | null;
          };
          const ch =
            cfg.atmos_speakers && cfg.atmos_speakers.length > 0
              ? [...cfg.atmos_speakers]
              : cfg.layout === "7.1"
                ? ["FL", "C", "FR", "SRA", "SBR", "SBL", "SLA", "SW1"]
                : cfg.layout === "2.0"
                  ? ["FL", "FR"]
                  : ["FL", "C", "FR", "SRA", "SLA", "SW1"];
          session = {
            kind: "coreelec",
            receiver: `CoreELEC (${cfg.kodi_host ?? "192.168.1.50"}:${cfg.kodi_port ?? 8080})`,
            channels: ch,
            positions: [],
            next_position: 0,
            can_finish: false,
            restore_blocked: false,
            ended: null,
            level_ready: !cfg.receiver_host,
            level_db: null,
            stimulus_gains: [],
          };
          return { ...session };
        }
        case "level_step": {
          const levelDb = Number(args.levelDb ?? -45);
          const chs = session.channels.length ? session.channels : ["FL", "C", "FR", "SRA", "SLA", "SW1"];
          await runSimulatedSweep(chs);
          const slots = [...chs, `${chs[0]} repeat`];
          const subIdx = chs.findIndex((c) => c.startsWith("SW") || c === "LFE");
          if (levelDb <= -42) {
            const peaks = slots.map((_, i) => (i === subIdx ? -35.4 : -48.5 + (i % 3) * 0.4));
            const nextGains: [number, number][] = subIdx >= 0 ? [[subIdx, -8]] : [];
            return {
              level_db: levelDb,
              stimulus_gains: [],
              slot_names: slots,
              slot_peaks: peaks,
              plan: { level_db: -26.5, stimulus_gains: nextGains, done: false, reason: "loudest slot -35.4 dBFS -> stepping to -26.5 dB" },
              receiver_restored: true,
              failed: null,
              capture: "/sim/level1",
            };
          }
          const peaks = slots.map((_, i) => -30.2 - (i % 3) * 0.4);
          return {
            level_db: levelDb,
            stimulus_gains: (args.gains as [number, number][]) ?? [],
            slot_names: slots,
            slot_peaks: peaks,
            plan: { level_db: levelDb, stimulus_gains: (args.gains as [number, number][]) ?? [], done: true, reason: `loudest slot -30.2 dBFS: within 3 dB of -30 dBFS, measure at ${levelDb} dB` },
            receiver_restored: true,
            failed: null,
            capture: "/sim/level2",
          };
        }
        case "use_level":
          session.level_ready = true;
          session.level_db = Number(args.levelDb ?? -26.5);
          session.stimulus_gains = (args.gains as [number, number][]) ?? [];
          return { ...session };
        case "skip_level":
          session.level_ready = true;
          session.level_db = null;
          session.stimulus_gains = [];
          return { ...session };
        case "audyssey_sub_level": {
          cancelled = false;
          let step = 0;
          while (!cancelled && step < 120) {
            const db = 74.6 + Math.sin(step * 0.45) * 1.1;
            emitEvent("measure-event", { kind: "level", peak_dbfs: db });
            step++;
            await sleep(220);
          }
          return null;
        }
        case "show_main_window":
          return null;
        case "measure": {
          const pos = Number(args.position ?? 0);
          if (simState.fault === "kodi_unreachable" && session.kind === "coreelec") {
            throw "CoreELEC unreachable: connection to 192.168.1.50:8080 failed";
          }
          const chs = session.channels.length ? session.channels : ["FL", "C", "FR", "SRA", "SLA", "SW1"];
          await runSimulatedSweep(chs);
          const restored = session.kind === "usb" ? (simState.fault === "restore_warn" ? false : true) : null;
          const peak = simState.fault === "clip" ? -0.4 : -17.6 - pos * 0.4;
          const pv: PositionView = {
            position: pos,
            state: simState.fault === "clip" ? "warnings" : "ok",
            report: {
              position: pos,
              channels: chs.map((id) => ({ id, measured: true, note: null })),
              warnings: simState.fault === "clip" ? ["microphone input clipped during SW1 sweep"] : [],
              failed: null,
              receiver_restored: restored,
              peak_dbfs: session.kind === "audyssey" ? null : peak,
            },
          };
          session.positions = [...session.positions.filter((p) => p.position !== pos), pv].sort((a, b) => a.position - b.position);
          if (restored === false) session.restore_blocked = true;
          recomputeNext();
          return { ...session, positions: [...session.positions] };
        }
        case "cancel":
          cancelled = true;
          return null;
        case "restart":
          session.positions = [];
          recomputeNext();
          return { ...session };
        case "delete_position": {
          const pos = Number(args.position ?? 1);
          session.positions = session.positions.filter((p) => p.position !== pos);
          recomputeNext();
          return { ...session, positions: [...session.positions] };
        }
        case "ack_restore":
          session.restore_blocked = false;
          recomputeNext();
          return { ...session };
        case "release_receiver":
          if (session.kind === "audyssey") {
            session.next_position = null;
          }
          return { ...session };
        case "session_review":
          return buildSimulatedReview(
            session.receiver ?? "Simulated Theater",
            session.channels,
            session.positions.map((p) => p.position),
          );
        case "load_review":
          return buildSimulatedReview("Living Room · AVR-X3800H", ["FL", "C", "FR", "SRA", "SLA", "SW1"], [0, 1, 2]);
        case "save":
          return {
            dir: String(args.dir ?? "/sim/impulse-capture"),
            positions: session.positions.length,
            responses: session.positions.length * Math.max(session.channels.length, 6),
            exports: ["/sim/impulse-capture/set.npz", "/sim/impulse-capture/ir-wav"],
            export_errors: [],
          };
        case "end_session":
          session = {
            kind: null,
            receiver: null,
            channels: [],
            positions: [],
            next_position: null,
            can_finish: false,
            restore_blocked: false,
            ended: null,
            level_ready: false,
            level_db: null,
            stimulus_gains: [],
          };
          return null;
        case "toolkit_info":
          return { protocol: "impulse://localhost", transport: "tauri-ipc" };
        case "inspect_avr_upload_status":
          return {
            host: String(args.host ?? "192.168.1.87"),
            model: "AVR-X3800H",
            speaker_preset: 1,
            active_eq: "Audyssey Reference",
            channels: ["FL", "C", "FR", "SLA", "SRA", "SW1"],
            channel_settings: [
              { channel: "FL", distance_m: 4.09, level_db: -2.0, crossover_hz: 80 },
              { channel: "C", distance_m: 4.33, level_db: -3.5, crossover_hz: 80 },
              { channel: "FR", distance_m: 4.14, level_db: -2.0, crossover_hz: 80 },
              { channel: "SLA", distance_m: 1.88, level_db: -4.0, crossover_hz: 80 },
              { channel: "SRA", distance_m: 1.70, level_db: -4.5, crossover_hz: 80 },
              { channel: "SW1", distance_m: 6.69, level_db: -5.5, crossover_hz: null },
            ],
            audyssey_available: true,
            audyssey_eq_type: "MultEQXT32",
            audyssey_dtype: "Float",
            audyssey_amp_assign: "Zone2",
            dirac_available: true,
            dirac_engine_rate_hz: 48000,
            dirac_active_slot: -1,
            dirac_filtering_enabled: false,
            dirac_slots: [
              { index: 0, name: "Living Room Default", occupied: true, active: false, inputs: 6, outputs: 6 },
              { index: 1, name: "", occupied: false, active: false, inputs: 6, outputs: 6 },
              { index: 2, name: "", occupied: false, active: false, inputs: 6, outputs: 6 },
            ],
            notes: [],
          };
        case "inspect_upload_file": {
          const p = String(args.path ?? "");
          const isDirac = p.includes("dirac");
          const freqs = Array.from({ length: 120 }, (_, i) => 15 * (22000 / 15) ** (i / 119));
          const chs = ["FL", "C", "FR", "SLA", "SRA", "SW1"];
          const traces = chs.map((ch, idx) => {
            const isSub = ch === "SW1";
            const mag = freqs.map((f) => {
              if (isSub) {
                const shelf = f < 80 ? 3.5 * Math.exp(-(((Math.log10(f) - Math.log10(38)) / 0.22) ** 2)) : -6 * Math.log2(f / 80);
                return Math.max(-24, shelf - 3.2 * Math.exp(-(((Math.log10(f) - Math.log10(52)) / 0.08) ** 2)));
              }
              const modeDip = -4.5 * Math.exp(-(((Math.log10(f) - Math.log10(72 + idx * 9)) / 0.07) ** 2));
              const hfRoll = f > 4000 ? -1.8 * Math.log2(f / 4000) : 0;
              return modeDip + hfRoll + (idx % 2 === 0 ? 0.6 : -0.4);
            });
            const flat = isDirac ? null : mag.map((v, i) => (freqs[i] > 4000 ? v + 1.6 * Math.log2(freqs[i] / 4000) : v));
            const phase = freqs.map((f) => Math.sin(Math.log10(f) * 4 + idx) * 28);
            return { channel: ch, mag_db: mag, phase_deg: phase, flat_mag_db: flat };
          });
          if (isDirac) {
            return {
              path: p,
              target: "dirac",
              is_ady: false,
              hf_rolloff_type: 0,
              pair_lr_hpf: false,
              format_label: "IMPULSE Dirac v1",
              title: "Living Room MIMO +6dB",
              model: "AVR-X3800H",
              created_by: "IMPULSE Simulator",
              notes: "4-layer multirate FIR with bass cross-routing into SW1.",
              channels: chs.map((c, i) => ({
                channel: c,
                speaker_type: null,
                distance_m: null,
                trim_db: null,
                crossover_hz: null,
                midrange_compensation: null,
                rolloff_hz: null,
                gain_db: i === 5 ? -2.0 : 0.0,
                delay_ms: i === 5 ? 1.45 : i * 0.12,
                filter_taps: 1024,
                has_flat_curve: false,
              })),
              preset: null,
              dynamic_eq: false,
              dynamic_eq_ref_level: 0,
              dynamic_volume: false,
              dynamic_volume_setting: "M",
              lfc: false,
              lfc_level: 4,
              subwoofer_output: null,
              lpf_for_lfe: null,
              dirac_slot: 1,
              dirac_description: "MIMO bass-managed multirate design",
              dirac_filter_type: "Dirac Live",
              dirac_cell_count: 27,
              dirac_is_mimo: true,
              freqs_hz: freqs,
              traces,
              warnings: [],
            };
          }
          return {
            path: p,
            target: "audyssey",
            is_ady: p.endsWith(".ady"),
            hf_rolloff_type: 1,
            pair_lr_hpf: true,
            format_label: "IMPULSE Calibration v1",
            title: "Living Room Calibration",
            model: "Denon AVR-X3800H",
            created_by: "IMPULSE",
            notes: null,
            channels: [
              { channel: "FL", speaker_type: "S", distance_m: 4.10, trim_db: -2.0, crossover_hz: 80, midrange_compensation: false, rolloff_hz: 20000, gain_db: null, delay_ms: null, filter_taps: 1024, has_flat_curve: true },
              { channel: "C", speaker_type: "S", distance_m: 4.32, trim_db: -3.0, crossover_hz: 80, midrange_compensation: false, rolloff_hz: 20000, gain_db: null, delay_ms: null, filter_taps: 1024, has_flat_curve: true },
              { channel: "FR", speaker_type: "S", distance_m: 4.15, trim_db: -2.0, crossover_hz: 80, midrange_compensation: false, rolloff_hz: 20000, gain_db: null, delay_ms: null, filter_taps: 1024, has_flat_curve: true },
              { channel: "SLA", speaker_type: "S", distance_m: 1.90, trim_db: -4.0, crossover_hz: 80, midrange_compensation: false, rolloff_hz: 20000, gain_db: null, delay_ms: null, filter_taps: 1024, has_flat_curve: true },
              { channel: "SRA", speaker_type: "S", distance_m: 1.72, trim_db: -4.5, crossover_hz: 80, midrange_compensation: false, rolloff_hz: 20000, gain_db: null, delay_ms: null, filter_taps: 1024, has_flat_curve: true },
              { channel: "SW1", speaker_type: "E", distance_m: 5.45, trim_db: -5.0, crossover_hz: null, midrange_compensation: null, rolloff_hz: 250, gain_db: null, delay_ms: null, filter_taps: 704, has_flat_curve: true },
            ],
            preset: 2,
            dynamic_eq: false,
            dynamic_eq_ref_level: 0,
            dynamic_volume: false,
            dynamic_volume_setting: "M",
            lfc: false,
            lfc_level: 4,
            subwoofer_output: "LFE",
            lpf_for_lfe: 120,
            dirac_slot: null,
            dirac_description: null,
            dirac_filter_type: null,
            dirac_cell_count: 0,
            dirac_is_mimo: false,
            freqs_hz: freqs,
            traces,
            warnings: [],
          };
        }
        case "upload_audyssey": {
          const req = (args.req ?? {}) as { preset?: number | null };
          const steps = [
            "Entering Audyssey mode",
            "Sending speaker settings (SET_SETDAT)",
            "Sending display curves (SET_DISFIL)",
            "Sending 32 kHz XT32 filters (12/36)",
            "Sending 44.1 kHz XT32 filters (24/36)",
            "Sending 48 kHz XT32 filters (36/36)",
            "Finalizing DSP coefficients (FINZ_COEFS)",
            "Exiting Audyssey mode (EXIT_AUDMD)",
          ];
          const delay = simState.fastMode ? 120 : 280;
          for (let i = 0; i < steps.length; i++) {
            emitEvent("upload-event", { kind: "step", label: steps[i], completed: i + 1, total: steps.length });
            await sleep(delay);
          }
          return {
            target: "audyssey",
            summary: `Uploaded Living Room Calibration to Audyssey (Preset ${req.preset ?? 1})`,
            filters_sent: 36,
            verified: true,
            details: [
              "Transferred 36 filters (6 channels × 3 rates × Reference & Flat)",
              `Stored in Speaker Preset ${req.preset ?? 1}`,
              "Subwoofer mode set to LFE · LPF 120 Hz",
            ],
          };
        }
        case "upload_dirac": {
          const req = (args.req ?? {}) as { slot?: number; name?: string; activate?: boolean };
          const slotNum = (req.slot ?? 0) + 1;
          const steps = [
            "Connecting to DiracIO",
            `Uploading 27 multirate cells to Dirac Slot ${slotNum}`,
            `Verified Slot ${slotNum} readback ("${req.name ?? "IMPULSE"}")`,
            ...(req.activate ? [`Activating Dirac Slot ${slotNum} (OPDLSSL${slotNum}IMP ON + PSDIRAC ${slotNum})`] : []),
            "Complete",
          ];
          const delay = simState.fastMode ? 140 : 320;
          for (let i = 0; i < steps.length; i++) {
            emitEvent("upload-event", { kind: "step", label: steps[i], completed: i + 1, total: steps.length });
            await sleep(delay);
          }
          return {
            target: "dirac",
            summary: `Uploaded "${req.name ?? "IMPULSE"}" to Dirac Slot ${slotNum}${req.activate ? " and activated" : ""}`,
            filters_sent: 27,
            verified: true,
            details: [
              `Slot ${slotNum} committed (27 multirate cells)`,
              `Readback name: ${req.name ?? "IMPULSE"}`,
              ...(req.activate ? [`Activated Slot ${slotNum} (confirmed: true)`] : []),
            ],
          };
        }
        case "list_apps":
          return [
            {
              id: "sim-filter-designer",
              name: "Filter Designer (Demo)",
              description: "Example registered calibration app that receives captured measurement sets directly.",
              version: "0.1.0",
              kind: "zip-bundle",
              entry: "index.html",
              source_url: null,
              sha256: "deadbeef01234567",
              installed_at_unix: 100,
              accepts: ["measurement_set"],
              roles: ["calibration"],
              url: "about:blank",
            },
          ];
        case "load_session_to_workspace":
        case "load_dir_to_workspace": {
          const chs = session.channels.length ? session.channels : ["FL", "C", "FR", "SRA", "SLA", "SW1"];
          const pts = session.positions.length ? session.positions.map((p) => p.position) : [0, 1, 2];
          return {
            title: session.receiver ?? "Simulated Theater",
            sample_rate: 48000,
            channels: chs,
            positions: pts,
            responses: pts.flatMap((position) =>
              chs.map((channel) => ({
                position,
                channel,
                reference_index: 512,
                ir_id: `pos${position}/${channel}`,
                length: 16384,
              })),
            ),
            loaded_at_unix: Math.floor(Date.now() / 1000),
          };
        }
        case "check_impulse_update":
          return {
            current_version: "0.1.3",
            latest_version: "0.1.3",
            update_available: false,
            release_url: null,
            download_url: null,
            asset_name: null,
            release_notes: null,
            published_at: null,
          };
        case "open_external_url":
          return null;
        case "plugin:dialog|open":
          return "/sim/impulse-capture";
        case "plugin:event|listen": {
          const ev = String(args.event ?? "");
          const handler = Number(args.handler ?? 0);
          if (!eventListeners.has(ev)) eventListeners.set(ev, new Set());
          eventListeners.get(ev)!.add(handler);
          return handler;
        }
        case "plugin:event|unlisten":
          return null;
        default:
          return null;
      }
    },
  };
}
