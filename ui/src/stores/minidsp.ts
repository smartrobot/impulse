// Single-host multi-MiniDSP Signal Chain store shared across Measure and Upload.
// Connects to one MiniDSP host and auto-loads all attached USB MiniDSPs
// (1..N units, 2x4 HD, Flex, Flex Eight, Flex HT/HTx, etc.) with true N×M routing.
import { defineStore } from "pinia";
import { computed, ref } from "vue";
import {
  api,
  type MiniDspDeviceStatus,
  type MiniDspMappedOutput,
  type MiniDspMatrixLink,
  type MiniDspUnitConfig,
  type ProbedMiniDspDevice,
} from "../api";

const STORAGE_KEY = "impulse.minidsp.chain.v4";

export function minidspUnitKey(d: Pick<ProbedMiniDspDevice, "host" | "port" | "device_index">): string {
  return `${d.host}:${d.port}#${d.device_index}`;
}

export function normalizeSourceChannel(ch: string): string {
  const up = ch.trim().toUpperCase();
  if (up === "LFE" || up === "SUB" || up === "SW") return "SW1";
  return up;
}

export interface SignalChainUnit {
  /** Whether this attached MiniDSP participates in the active signal chain. */
  enabled: boolean;
  config: MiniDspUnitConfig;
  inputs: number;
  outputsCount: number;
  dspRateHz: number;
  presetCount: number;
  status: MiniDspDeviceStatus | null;
}

interface PersistedState {
  host: string;
  port: number;
  units: SignalChainUnit[];
}

function loadSaved(): PersistedState {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return { host: "", port: 5380, units: [] };
    const parsed = JSON.parse(raw) as Partial<PersistedState>;
    const units = Array.isArray(parsed.units)
      ? parsed.units.map((u) => {
          const normalized: SignalChainUnit = {
            ...u,
            config: {
              ...u.config,
              master_volume_db:
                typeof u.config?.master_volume_db === "number" && Number.isFinite(u.config.master_volume_db)
                  ? u.config.master_volume_db
                  : typeof u.status?.master?.volume === "number" && Number.isFinite(u.status.master.volume)
                    ? u.status.master.volume
                    : null,
              safety: {
                preserve_input_peq: u.config?.safety?.preserve_input_peq ?? true,
                preserve_compressors: u.config?.safety?.preserve_compressors ?? true,
                preserve_crossovers: u.config?.safety?.preserve_crossovers ?? true,
                target_preset: u.config?.safety?.target_preset ?? null,
                // Never persist destructive preset overwrite mode across restarts so
                // the UI never reloads in an unconfirmed deadlocked state.
                confirm_overwrite_preset: false,
                raw_prep_mode: "mute_solo_only",
              },
            },
          };
          syncOutputsFromMatrix(normalized);
          // Clean up any stale unrouted outputs left checked from earlier versions.
          for (const out of normalized.config.outputs) {
            if (!out.source_channel) out.measure = false;
            if (typeof out.gain_db !== "number" || !Number.isFinite(out.gain_db)) out.gain_db = 0;
          }
          return normalized;
        })
      : [];
    return {
      host: typeof parsed.host === "string" ? parsed.host : "",
      port: typeof parsed.port === "number" && parsed.port > 0 ? parsed.port : 5380,
      units,
    };
  } catch {
    return { host: "", port: 5380, units: [] };
  }
}

function saveState(state: PersistedState) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(state));
  } catch {
    // Ignore storage errors in restricted environments.
  }
}

/** Derive each output's primary AVR `source_channel` & `input_index` from active N×M matrix links. */
export function syncOutputsFromMatrix(unit: SignalChainUnit): SignalChainUnit {
  const inChs = unit.config.input_channels;
  for (const out of unit.config.outputs) {
    const activeLinks = unit.config.routing.filter(
      (l) => l.output_index === out.output_index && l.enabled && inChs[l.input_index],
    );
    if (activeLinks.length > 0) {
      // Prefer SW1/LFE if summed with other inputs; otherwise first routed input.
      const subLink = activeLinks.find((l) => normalizeSourceChannel(inChs[l.input_index] ?? "") === "SW1");
      const primary = subLink ?? activeLinks[0];
      out.input_index = primary.input_index;
      out.source_channel = normalizeSourceChannel(inChs[primary.input_index] ?? "SW1");
    } else {
      out.input_index = null;
      out.source_channel = "";
    }
  }
  return unit;
}

function nextChannelLabel(sourceChannel: string, rigUnits: SignalChainUnit[], extraUnit?: SignalChainUnit): string {
  const used = new Set<string>();
  const collect = (u: SignalChainUnit) => {
    for (const o of u.config.outputs) {
      if (o.source_channel && o.label.trim()) used.add(o.label.trim().toUpperCase());
    }
  };
  for (const u of rigUnits) collect(u);
  if (extraUnit) collect(extraUnit);

  if (sourceChannel === "SW1") {
    let n = 1;
    while (used.has(`SW${n}`)) n += 1;
    return `SW${n}`;
  }
  if (!used.has(sourceChannel.toUpperCase())) return sourceChannel;
  let n = 2;
  while (used.has(`${sourceChannel.toUpperCase()}_${n}`)) n += 1;
  return `${sourceChannel}_${n}`;
}

function buildUnitFromProbed(d: ProbedMiniDspDevice): SignalChainUnit {
  const id = minidspUnitKey(d);
  const nIn = Math.max(1, d.profile.inputs);
  const nOut = Math.max(1, d.profile.outputs);

  // MiniDSP hardware cannot report cable wiring or routing, so start unassigned.
  const input_channels: (string | null)[] = Array.from({ length: nIn }, () => null);
  const routing: MiniDspMatrixLink[] = [];
  for (let i = 0; i < nIn; i++) {
    for (let o = 0; o < nOut; o++) {
      routing.push({ input_index: i, output_index: o, enabled: false, gain_db: 0 });
    }
  }

  const outputs: MiniDspMappedOutput[] = Array.from({ length: nOut }, (_, o) => ({
    output_index: o,
    label: `Out${o + 1}`,
    source_channel: "",
    input_index: null,
    gain_db: 0,
    measure: false,
    protected: true,
  }));

  return syncOutputsFromMatrix({
    enabled: true,
    config: {
      id,
      name: `${d.summary.product_name} #${d.device_index + 1}`,
      host: d.host,
      port: d.port,
      device_index: d.device_index,
      output_peq_bands: d.profile.output_peq_bands,
      master_volume_db:
        typeof d.status?.master?.volume === "number" && Number.isFinite(d.status.master.volume)
          ? d.status.master.volume
          : null,
      safety: {
        preserve_input_peq: true,
        preserve_compressors: true,
        preserve_crossovers: true,
        target_preset: null,
        confirm_overwrite_preset: false,
        raw_prep_mode: "mute_solo_only",
      },
      input_channels,
      routing,
      outputs,
    },
    inputs: nIn,
    outputsCount: nOut,
    dspRateHz: d.profile.dsp_rate_hz,
    presetCount: d.profile.preset_count,
    status: d.status,
  });
}

export interface AvrChannelRoute {
  channel: string;
  /** Empty if wired directly from AVR to speaker; otherwise e.g. ["2x4HD #1 In 1"]. */
  routedTo: string[];
}

export interface SignalChainProgram {
  avrRoutes: AvrChannelRoute[];
  finalChannels: string[];
  soloLabels: string[];
  mutedLabels: string[];
  warnings: string[];
}

export const useMiniDsp = defineStore("minidsp", () => {
  const initial = loadSaved();
  const host = ref(initial.host);
  const port = ref(initial.port);
  const rig = ref<SignalChainUnit[]>(initial.units);

  function persist() {
    saveState({ host: host.value, port: port.value, units: rig.value });
  }

  /** Active wire configs passed to `start_coreelec`. */
  const units = computed<MiniDspUnitConfig[]>(() =>
    rig.value.filter((u) => u.enabled).map((u) => syncOutputsFromMatrix(u).config),
  );

  /** Connect to ONE MiniDSP host and load all attached USB MiniDSPs. */
  async function connectHost(targetHost: string, targetPort = 5380, _avrChannels: string[] = []): Promise<SignalChainUnit[]> {
    const cleanHost = targetHost.trim();
    const cleanPort = targetPort || 5380;
    const probed = await api.probeMinidsp(cleanHost, cleanPort);

    const prevById = new Map(rig.value.map((u) => [u.config.id, u]));

    const next: SignalChainUnit[] = probed.map((d) => {
      const existing = prevById.get(minidspUnitKey(d));
      if (existing) {
        const synced = syncOutputsFromMatrix({
          ...existing,
          inputs: d.profile.inputs,
          outputsCount: d.profile.outputs,
          dspRateHz: d.profile.dsp_rate_hz,
          presetCount: d.profile.preset_count,
          status: d.status,
        });
        if (
          synced.config.master_volume_db == null &&
          typeof d.status?.master?.volume === "number" &&
          Number.isFinite(d.status.master.volume)
        ) {
          synced.config.master_volume_db = d.status.master.volume;
        }
        for (const o of synced.config.outputs) {
          if (!o.source_channel) o.measure = false;
        }
        return synced;
      }
      return buildUnitFromProbed(d);
    });

    host.value = cleanHost;
    port.value = cleanPort;
    rig.value = next;
    persist();
    return next;
  }

  async function refreshMeters() {
    if (!rig.value.length) return;
    await Promise.all(
      rig.value.map(async (u) => {
        try {
          u.status = await api.minidspStatus(u.config.host, u.config.port, u.config.device_index);
        } catch {
          // Best-effort status refresh.
        }
      }),
    );
  }

  function mutateUnit(index: number, fn: (u: SignalChainUnit) => void) {
    const target = rig.value[index];
    if (!target) return;
    fn(target);
    syncOutputsFromMatrix(target);
    persist();
  }

  /** Assign or unplug an AVR channel on a MiniDSP input without leaving dangling routes or warnings. */
  function setInputChannel(unitIndex: number, inIndex: number, channel: string | null) {
    mutateUnit(unitIndex, (u) => {
      const next = channel ? normalizeSourceChannel(channel) : null;
      u.config.input_channels[inIndex] = next;
      if (!next) {
        for (const l of u.config.routing) {
          if (l.input_index === inIndex) l.enabled = false;
        }
      }
      syncOutputsFromMatrix(u);
      for (const o of u.config.outputs) {
        if (!o.source_channel) {
          o.measure = false;
        }
      }
    });
  }

  /** Toggle one N×M crosspoint cleanly: auto-enables/disables Measure and replaces placeholder labels. */
  function toggleCrosspoint(unitIndex: number, inIndex: number, outIndex: number) {
    mutateUnit(unitIndex, (u) => {
      if (!u.config.input_channels[inIndex]) return;
      const out = u.config.outputs.find((o) => o.output_index === outIndex);
      const hadSource = !!out?.source_channel;

      const existing = u.config.routing.find((l) => l.input_index === inIndex && l.output_index === outIndex);
      if (existing) {
        existing.enabled = !existing.enabled;
      } else {
        u.config.routing.push({ input_index: inIndex, output_index: outIndex, enabled: true, gain_db: 0 });
      }

      syncOutputsFromMatrix(u);
      if (!out) return;

      if (!hadSource && out.source_channel) {
        out.measure = true;
        if (!out.label.trim() || /^Out\d+$/i.test(out.label.trim())) {
          out.label = nextChannelLabel(out.source_channel, rig.value, u);
        }
      } else if (!out.source_channel) {
        out.measure = false;
      }
    });
  }

  function disconnect() {
    rig.value = [];
    persist();
  }

  function reset() {
    host.value = "";
    port.value = 5380;
    rig.value = [];
    persist();
  }

  const hasUnconfirmedOverwrite = computed(() =>
    rig.value.some(
      (u) =>
        u.enabled &&
        u.config.safety.raw_prep_mode === "prepare_dedicated_preset" &&
        (u.config.safety.target_preset === null || !u.config.safety.confirm_overwrite_preset),
    ),
  );

  const usesDedicatedPreset = computed(() =>
    rig.value.some((u) => u.enabled && u.config.safety.raw_prep_mode === "prepare_dedicated_preset"),
  );

  function buildProgram(avrChannels: string[]): SignalChainProgram {
    const base: string[] = [];
    let sawSub = false;
    for (const ch of avrChannels) {
      const norm = normalizeSourceChannel(ch);
      if (norm.startsWith("SW")) {
        if (!sawSub) {
          base.push("SW1");
          sawSub = true;
        }
      } else if (!base.includes(norm)) {
        base.push(norm);
      }
    }

    const active = rig.value.filter((u) => u.enabled);
    const routeMap = new Map<string, string[]>();
    for (const u of active) {
      u.config.input_channels.forEach((ch, idx) => {
        if (!ch) return;
        const norm = normalizeSourceChannel(ch);
        const list = routeMap.get(norm) ?? [];
        list.push(`${u.config.name} In ${idx + 1}`);
        routeMap.set(norm, list);
      });
    }

    const avrRoutes: AvrChannelRoute[] = base.map((ch) => ({
      channel: ch,
      routedTo: routeMap.get(ch) ?? [],
    }));

    const bySource = new Map<string, string[]>();
    const unmeasuredBySource = new Set<string>();
    const mutedLabels: string[] = [];
    const warnings: string[] = [];
    const seenLabels = new Set<string>();

    for (const u of active) {
      syncOutputsFromMatrix(u);
      for (const o of u.config.outputs) {
        const lbl = o.label.trim() || `Out${o.output_index + 1}`;
        const src = o.source_channel ? normalizeSourceChannel(o.source_channel) : "";
        if (!src) {
          // Unused / unconnected output — silently ignored.
          continue;
        }
        if (!o.measure) {
          unmeasuredBySource.add(src);
          mutedLabels.push(lbl);
          continue;
        }
        if (seenLabels.has(lbl)) {
          warnings.push(`Duplicate speaker name "${lbl}" — give each measured output a unique name.`);
        }
        seenLabels.add(lbl);
        const list = bySource.get(src) ?? [];
        list.push(lbl);
        bySource.set(src, list);
      }
    }

    const soloedSources = new Set<string>();
    const soloLabels: string[] = [];
    for (const [src, labels] of bySource.entries()) {
      const renamed = labels.length === 1 && normalizeSourceChannel(labels[0]) !== src;
      const hasMutedSibling = unmeasuredBySource.has(src);
      if (labels.length > 1 || renamed || hasMutedSibling) {
        soloedSources.add(src);
        soloLabels.push(...labels);
      }
    }

    const finalChannels = base.filter((c) => !soloedSources.has(normalizeSourceChannel(c)));
    for (const lbl of soloLabels) {
      if (!finalChannels.includes(lbl)) finalChannels.push(lbl);
    }

    return { avrRoutes, finalChannels, soloLabels, mutedLabels, warnings };
  }

  return {
    host,
    port,
    rig,
    units,
    hasUnconfirmedOverwrite,
    usesDedicatedPreset,
    connectHost,
    refreshMeters,
    mutateUnit,
    setInputChannel,
    toggleCrosspoint,
    disconnect,
    reset,
    buildProgram,
  };
});
