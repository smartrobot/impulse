<script setup lang="ts">
// The USB-mic level check: one sweep at a safe volume measures every
// speaker; the volume (and a hot speaker's test signal) is set from it to put
// the loudest at the target; a second sweep confirms. Nothing is assumed.
import { computed, ref } from "vue";
import Button from "primevue/button";
import Message from "primevue/message";
import { COREELEC_LEVEL_START_DB, errorText, LEVEL_START_DB, type LevelStep } from "../api";
import { useSession } from "../stores/session";
import ProgressPanel from "./ProgressPanel.vue";

const session = useSession();
const startLevelDb = computed(() => (session.isCoreelec ? COREELEC_LEVEL_START_DB : LEVEL_START_DB));
const runs = ref<LevelStep[]>([]);
const running = ref(false);
const currentLevelDb = ref<number | null>(null);
const stopped = ref(false);
const problem = ref<string | null>(null);
/** Never more runs than this in one check. */
const MAX_RUNS = 8;

const fmt = (v: number) => v.toFixed(1);
const fmtSigned = (v: number) => `${v >= 0 ? "+" : ""}${v.toFixed(1)} dB`;
const gainLabel = (i: number) => session.view?.channels[i] ?? `speaker ${i + 1}`;
const gainsText = (g: [number, number][]) => (g.length ? g.map(([i, d]) => `${gainLabel(i)}: ${d} dB`).join(", ") : "none");
const latestMiniDspLevels = computed(() => {
  for (let i = runs.value.length - 1; i >= 0; i--) {
    const lv = runs.value[i].minidsp_levels;
    if (lv?.length) return lv;
  }
  return [];
});

async function run() {
  running.value = true;
  stopped.value = false;
  problem.value = null;
  runs.value = [];
  let level = startLevelDb.value;
  let gains: [number, number][] = [];
  let prevLevel: number | null = null;
  let prevLoudest: number | null = null;
  try {
    for (let i = 0; i < MAX_RUNS && !stopped.value; i++) {
      currentLevelDb.value = level;
      const step = await session.levelStep(level, gains);
      runs.value.push(step);
      if (step.failed || !step.plan) {
        problem.value = step.failed ?? "the sweep did not complete";
        return;
      }
      if (step.plan.done) {
        await session.useLevel(step.plan.level_db, step.plan.stimulus_gains);
        return;
      }
      const loudest = step.slot_peaks.length ? Math.max(...step.slot_peaks) : null;
      if (loudest !== null && loudest <= -90) {
        problem.value = `No microphone signal detected (${loudest.toFixed(1)} dBFS). Check that the right measurement microphone is plugged in and selected.`;
        return;
      }
      if (
        prevLevel !== null &&
        prevLoudest !== null &&
        loudest !== null &&
        level >= prevLevel + 6 &&
        loudest < prevLoudest + 2.5
      ) {
        problem.value = `Microphone level did not increase when receiver volume was raised (${prevLevel} dB to ${level} dB). Check that the right microphone and AVR input are active.`;
        return;
      }
      prevLevel = level;
      prevLoudest = loudest;
      level = step.plan.level_db;
      gains = step.plan.stimulus_gains;
    }
    if (!stopped.value) problem.value = `no settled level after ${MAX_RUNS} runs`;
  } catch (e) {
    problem.value = errorText(e);
  } finally {
    running.value = false;
    currentLevelDb.value = null;
  }
}

function stop() {
  stopped.value = true;
  session.cancel();
}

async function keepCurrentVolume() {
  problem.value = null;
  try {
    await session.skipLevel();
  } catch (e) {
    problem.value = errorText(e);
  }
}
</script>

<template>
  <div class="level">
    <h3>Level check</h3>
    <p v-if="session.isCoreelec">
      Plays a quick check on Center (or Front Left) and Subwoofer at {{ COREELEC_LEVEL_START_DB }} dB to set the AVR volume near −34 dBFS
      and attenuate a hot sub if needed. The receiver is restored when you finish.
    </p>
    <p v-else>
      Plays a short pink-noise check on Center (or Front Left) and Subwoofer at {{ LEVEL_START_DB }} dB to set the AVR volume near −34 dBFS
      and attenuate a hot sub in one pass. Raw AVR mode stays active until you finish measuring.
    </p>
    <ProgressPanel
      v-if="running"
      :header="currentLevelDb !== null ? `Checking level (${currentLevelDb} dB)` : 'Checking level'"
      :channel="session.progress.channel"
      :step="session.progress.step"
      :level="session.progress.level"
      :log="session.progress.log"
      cancel-label="Stop"
      cancel-test-id="level-stop"
      @cancel="stop"
    />
    <table v-if="runs.length" class="runs">
      <thead>
        <tr>
          <th>Run</th>
          <th>Volume</th>
          <th v-for="n in runs[0].slot_names" :key="n">{{ n }}</th>
          <th>Next</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="(r, i) in runs" :key="i">
          <td>{{ i + 1 }}</td>
          <td>{{ r.level_db }} dB<small v-if="r.stimulus_gains.length"> ({{ gainsText(r.stimulus_gains) }})</small></td>
          <td v-if="r.failed && !r.slot_peaks.length" class="reason" :colspan="runs[0].slot_names.length + 1">{{ r.failed }}</td>
          <template v-else>
            <td v-for="(p, k) in r.slot_peaks" :key="k">{{ fmt(p) }}</td>
            <td class="reason">{{ r.plan?.reason ?? r.failed }}</td>
          </template>
        </tr>
      </tbody>
    </table>
    <table v-if="latestMiniDspLevels.length" class="runs" data-testid="minidsp-level-table">
      <thead>
        <tr>
          <th>Output</th>
          <th>Peak</th>
          <th>Deviation vs Ref</th>
          <th>Gain Applied</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="m in latestMiniDspLevels" :key="`${m.unit_id}-${m.output_index}`">
          <td>{{ m.label }} <small class="muted">({{ m.unit_name }} Out {{ m.output_index + 1 }})</small></td>
          <td>{{ fmt(m.peak_dbfs) }} dBFS</td>
          <td>{{ fmtSigned(m.deviation_db) }}</td>
          <td class="reason">
            {{ fmtSigned(m.applied_gain_db) }}
            <small v-if="m.written_to_hardware"> MiniDSP Master{{ m.preset ? ` (+ Preset ${m.preset})` : "" }}</small>
            <small v-else> digital trim</small>
          </td>
        </tr>
      </tbody>
    </table>
    <Message v-if="problem" severity="error" :closable="false">{{ problem }}</Message>
    <div v-if="!running" class="actions">
      <Button data-testid="level-check" :label="runs.length ? 'Run the level check again' : 'Run the level check'" icon="pi pi-play" @click="run" />
      <Button
        data-testid="level-skip"
        label="Keep current AVR volume"
        severity="secondary"
        outlined
        @click="keepCurrentVolume"
      />
    </div>
  </div>
</template>

<style scoped>
.level { display: grid; gap: 10px; }
.level h3, .level p { margin: 0; }
.live { font-size: 0.82rem; color: var(--imp-gold-hi); }
.runs { border-collapse: collapse; font-size: 0.9rem; }
.runs th, .runs td { padding: 3px 8px; border-bottom: 1px solid var(--p-content-border-color); text-align: right; white-space: nowrap; }
.runs th:first-child, .runs td:first-child { text-align: left; }
.reason { text-align: left !important; white-space: normal !important; color: var(--p-text-muted-color); }
.actions { display: flex; gap: 8px; }
</style>
