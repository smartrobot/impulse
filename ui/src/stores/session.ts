// The measurement session as the backend reports it (SessionView), plus what
// the page shows while measuring. The backend decides what is allowed; this
// store only mirrors it and calls the commands.
import { defineStore } from "pinia";
import { computed, ref } from "vue";
import { api, onMeasureEvent, type CoreelecStart, type Exports, type LevelStep, type SaveResult, type SessionView, type UsbStart } from "../api";

export interface Progress {
  channel: string | null;
  step: number;
  level: number | null;
  log: string[];
}

const emptyProgress = (): Progress => ({ channel: null, step: 0, level: null, log: [] });

export const useSession = defineStore("session", () => {
  const view = ref<SessionView | null>(null);
  const measuring = ref<number | null>(null);
  const progress = ref<Progress>(emptyProgress());
  const saved = ref<SaveResult | null>(null);
  const busy = ref(false);
  let listening = false;

  const active = computed(() => !!view.value?.kind);
  const isAudyssey = computed(() => view.value?.kind === "audyssey");
  const isUsb = computed(() => view.value?.kind === "usb");
  const isCoreelec = computed(() => view.value?.kind === "coreelec");
  const usesUsbMic = computed(() => isUsb.value || isCoreelec.value);
  const canMeasureNext = computed(
    () => !!view.value && view.value.next_position !== null && !view.value.restore_blocked && !busy.value,
  );

  /** Subscribe to measure events (once) and load the backend's session. */
  async function init() {
    if (!listening) {
      listening = true;
      await onMeasureEvent((e) => {
        if (e.kind === "progress") Object.assign(progress.value, { channel: e.channel || null, step: e.step });
        else if (e.kind === "level") progress.value.level = e.peak_dbfs;
        else progress.value.log.push(e.line);
      });
    }
    await refresh();
  }

  async function refresh() {
    const v = await api.sessionView();
    view.value = v.kind ? v : null;
  }

  async function startAudyssey(host: string, port: number) {
    view.value = await api.startAudyssey(host, port);
  }

  async function startUsb(cfg: UsbStart) {
    view.value = await api.startUsb(cfg);
  }

  async function startCoreelec(cfg: CoreelecStart) {
    view.value = await api.startCoreelec(cfg);
  }

  /** Measure a position; on an error the view is refreshed and the error rethrown. */
  async function measure(position: number) {
    busy.value = true;
    measuring.value = position;
    progress.value = emptyProgress();
    try {
      view.value = await api.measure(position);
      return view.value;
    } catch (e) {
      await refresh();
      throw e;
    } finally {
      measuring.value = null;
      busy.value = false;
    }
  }

  /** One level-check run (progress shows like a measurement). */
  async function levelStep(levelDb: number, gains: [number, number][]): Promise<LevelStep> {
    busy.value = true;
    measuring.value = -1;
    progress.value = emptyProgress();
    try {
      return await api.levelStep(levelDb, gains);
    } finally {
      measuring.value = null;
      busy.value = false;
    }
  }

  async function useLevel(levelDb: number, gains: [number, number][]) {
    view.value = await api.useLevel(levelDb, gains);
  }

  async function skipLevel() {
    view.value = await api.skipLevel();
  }

  /** Audyssey: stream live subwoofer SPL readings until cancelled. */
  async function audysseySubLevel(sub: number) {
    busy.value = true;
    measuring.value = -1;
    progress.value = emptyProgress();
    try {
      await api.audysseySubLevel(sub);
    } finally {
      measuring.value = null;
      busy.value = false;
    }
  }

  const cancel = () => api.cancel();

  async function restart() {
    view.value = await api.restart();
  }

  async function remove(position: number) {
    view.value = await api.deletePosition(position);
  }

  async function ackRestore() {
    view.value = await api.ackRestore();
  }

  async function releaseReceiver() {
    try {
      const v = await api.releaseReceiver();
      if (v?.kind) view.value = v;
    } catch {
      // Non-fatal if handler is absent in unit tests.
    }
  }

  async function save(dir: string, overwrite: boolean, exports: Exports) {
    busy.value = true;
    try {
      saved.value = await api.save(dir, overwrite, exports);
      return saved.value;
    } finally {
      busy.value = false;
    }
  }

  /** End the session on the backend; the page forgets it even if that fails. */
  async function end() {
    try {
      await api.endSession();
    } finally {
      view.value = null;
    }
  }

  function forgetSaved() {
    saved.value = null;
  }

  return {
    view, measuring, progress, saved, busy, active, isAudyssey, isUsb, isCoreelec, usesUsbMic, canMeasureNext,
    init, refresh, startAudyssey, startUsb, startCoreelec, measure, levelStep, useLevel, skipLevel, audysseySubLevel, cancel, restart, remove, ackRestore, releaseReceiver, save, end, forgetSaved,
  };
});
