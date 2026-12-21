<script setup lang="ts">
// Audyssey Subwoofer Level Matching (START_LVLM): plays the AVR's sub test
// noise and streams live SPL readings so the user can dial each sub's physical
// gain knob into the 75 dB target zone before Position 1.
import { computed, onBeforeUnmount, ref, watch } from "vue";
import Button from "primevue/button";
import Message from "primevue/message";
import Tag from "primevue/tag";
import { errorText } from "../api";
import { useSession } from "../stores/session";

const session = useSession();

const subs = computed(() => {
  const list = session.view?.sub_channels;
  return list && list.length ? list : [1];
});

const activeSub = ref<number>(subs.value[0] ?? 1);
const running = ref(false);
const checkedOnce = ref(false);
const lastBySub = ref<Record<number, number>>({});
const problem = ref<string | null>(null);
let activeRun: Promise<void> | null = null;

watch(subs, (list) => {
  if (!list.includes(activeSub.value)) activeSub.value = list[0] ?? 1;
});

// Live SPL reading: live stream value while running, or last captured value for activeSub.
const liveSpl = computed<number | null>(() => {
  if (running.value && session.progress.level !== null) return session.progress.level;
  return lastBySub.value[activeSub.value] ?? null;
});

watch(
  () => session.progress.level,
  (val) => {
    if (running.value && val !== null) {
      lastBySub.value = { ...lastBySub.value, [activeSub.value]: val };
      checkedOnce.value = true;
    }
  },
);

const meterPct = computed(() => {
  if (liveSpl.value === null) return 0;
  return Math.max(0, Math.min(100, ((liveSpl.value - 50) / 50) * 100));
});

const zone = computed<"idle" | "low" | "good" | "high">(() => {
  if (liveSpl.value === null) return "idle";
  if (liveSpl.value < 72) return "low";
  if (liveSpl.value <= 78) return "good";
  return "high";
});

const zoneText = computed(() => {
  if (zone.value === "low") return "Turn sub volume up";
  if (zone.value === "good") return "Target range (75 dB)";
  if (zone.value === "high") return "Turn sub volume down";
  return "Aim for 75 dB";
});

const zoneSeverity = computed<"secondary" | "info" | "success" | "warn">(() => {
  if (zone.value === "good") return "success";
  if (zone.value === "high") return "warn";
  if (zone.value === "low") return "info";
  return "secondary";
});

async function startTone(sub = activeSub.value) {
  if (running.value) {
    await stopTone();
  }
  activeSub.value = sub;
  problem.value = null;
  running.value = true;
  const run = (async () => {
    try {
      await session.audysseySubLevel(sub);
    } catch (e) {
      problem.value = errorText(e);
    } finally {
      running.value = false;
      activeRun = null;
    }
  })();
  activeRun = run;
  await run;
}

async function stopTone() {
  if (!running.value && !activeRun) return;
  session.cancel();
  if (activeRun) {
    await activeRun.catch(() => {});
  }
}

async function selectSub(sub: number) {
  if (sub === activeSub.value) return;
  const wasRunning = running.value;
  if (wasRunning) await stopTone();
  activeSub.value = sub;
  if (wasRunning) void startTone(sub);
}

async function continueToCapture() {
  problem.value = null;
  if (running.value) {
    await stopTone();
  }
  try {
    await session.skipLevel();
  } catch (e) {
    problem.value = errorText(e);
  }
}

onBeforeUnmount(() => {
  if (running.value) {
    session.cancel();
  }
});
</script>

<template>
  <div class="sub-level" data-testid="audyssey-sub-level">
    <div class="sub-head">
      <h3>Subwoofer level check</h3>
      <Tag :severity="zoneSeverity" :value="zoneText" />
    </div>
    <p class="muted small">
      Plays subwoofer test noise so you can adjust each subwoofer's volume knob near <strong>75 dB</strong> before measuring.
    </p>

    <div v-if="subs.length > 1" class="sub-tabs">
      <Button
        v-for="s in subs"
        :key="s"
        :data-testid="`sub-select-${s}`"
        size="small"
        :severity="activeSub === s ? 'primary' : 'secondary'"
        :outlined="activeSub !== s"
        @click="selectSub(s)"
      >
        <span>SW{{ s }}</span>
        <span v-if="lastBySub[s] !== undefined" class="mono sub-pill-db">{{ lastBySub[s].toFixed(1) }}</span>
      </Button>
    </div>

    <div class="meter-card">
      <div class="meter-readout">
        <span class="sub-label mono">SW{{ activeSub }}</span>
        <span :class="['spl-value', 'mono', zone]" data-testid="sub-spl-value">
          {{ liveSpl !== null ? `${liveSpl.toFixed(1)} dB` : "--.- dB" }}
        </span>
        <span class="target-hint muted small">Target: 75 dB</span>
      </div>

      <div class="meter-track" aria-label="Subwoofer SPL meter">
        <div class="target-zone" title="72–78 dB target range" />
        <div class="target-tick" title="75 dB target" />
        <div v-if="liveSpl !== null" :class="['meter-fill', zone]" :style="{ width: `${meterPct}%` }" />
        <div v-if="liveSpl !== null" :class="['meter-needle', zone]" :style="{ left: `${meterPct}%` }" />
      </div>

      <div class="meter-scale mono">
        <span>50 dB</span>
        <span>65</span>
        <span class="target-mark">75 dB</span>
        <span>85</span>
        <span>100 dB</span>
      </div>
    </div>

    <Message v-if="problem" severity="error" :closable="false">{{ problem }}</Message>

    <div class="actions">
      <Button
        v-if="!running"
        data-testid="sub-level-start"
        :label="`Play SW${activeSub} test tone`"
        icon="pi pi-volume-up"
        @click="startTone(activeSub)"
      />
      <Button
        v-else
        data-testid="sub-level-stop"
        label="Stop tone"
        icon="pi pi-stop"
        severity="warn"
        @click="stopTone"
      />
      <Button
        data-testid="sub-level-continue"
        :label="running ? 'Done — Continue →' : checkedOnce ? 'Continue to Position 1 →' : 'Skip'"
        :severity="running || checkedOnce ? 'success' : 'secondary'"
        :outlined="!running && !checkedOnce"
        @click="continueToCapture"
      />
    </div>
  </div>
</template>

<style scoped>
.sub-level { display: grid; gap: 12px; }
.sub-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
.sub-head h3, .sub-level p { margin: 0; }
.sub-tabs { display: flex; gap: 6px; flex-wrap: wrap; }
.sub-pill-db { margin-left: 6px; font-size: 0.78rem; opacity: 0.85; }

.meter-card {
  display: grid;
  gap: 10px;
  padding: 14px 16px;
  border-radius: 10px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
}
.meter-readout {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 10px;
}
.sub-label {
  font-size: 0.82rem;
  font-weight: 600;
  color: var(--imp-muted);
  padding: 2px 8px;
  border-radius: 6px;
  background: var(--imp-surface-3);
}
.spl-value {
  font-size: 2rem;
  font-weight: 700;
  letter-spacing: -0.02em;
  color: var(--imp-text);
  font-variant-numeric: tabular-nums;
}
.spl-value.good { color: var(--imp-green); }
.spl-value.high { color: var(--imp-gold-hi); }
.spl-value.low { color: #80c8ff; }

.meter-track {
  position: relative;
  height: 16px;
  border-radius: 999px;
  background: #14141b;
  border: 1px solid var(--imp-border);
  overflow: hidden;
}
.target-zone {
  position: absolute;
  left: 44%;
  width: 12%;
  top: 0;
  bottom: 0;
  background: rgba(74, 222, 128, 0.22);
  border-left: 1px dashed rgba(74, 222, 128, 0.5);
  border-right: 1px dashed rgba(74, 222, 128, 0.5);
}
.target-tick {
  position: absolute;
  left: 50%;
  top: 0;
  bottom: 0;
  width: 2px;
  transform: translateX(-50%);
  background: rgba(74, 222, 128, 0.8);
  z-index: 2;
}
.meter-fill {
  position: absolute;
  left: 0;
  top: 0;
  bottom: 0;
  transition: width 0.14s ease-out;
  opacity: 0.45;
}
.meter-fill.low { background: #60a5fa; }
.meter-fill.good { background: var(--imp-green); }
.meter-fill.high { background: var(--imp-gold); }

.meter-needle {
  position: absolute;
  top: -1px;
  bottom: -1px;
  width: 4px;
  border-radius: 2px;
  transform: translateX(-50%);
  transition: left 0.14s ease-out;
  z-index: 3;
}
.meter-needle.low { background: #80c8ff; box-shadow: 0 0 8px rgba(128, 200, 255, 0.7); }
.meter-needle.good { background: var(--imp-green); box-shadow: 0 0 8px rgba(74, 222, 128, 0.7); }
.meter-needle.high { background: var(--imp-gold-hi); box-shadow: 0 0 8px rgba(242, 169, 44, 0.8); }

.meter-scale {
  display: flex;
  justify-content: space-between;
  font-size: 0.72rem;
  color: var(--imp-muted);
}
.target-mark { color: var(--imp-green); font-weight: 600; }

.actions { display: flex; gap: 8px; flex-wrap: wrap; }
.small { font-size: 0.82rem; }
</style>
