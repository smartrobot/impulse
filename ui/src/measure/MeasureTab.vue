<script setup lang="ts">
// Guided 4-step IMPULSE measurement workflow:
//   1. System → 2. Method & Pattern → 3. Guided Capture → 4. Review & Save
import { computed, onMounted, ref, watch } from "vue";
import { open } from "@tauri-apps/plugin-dialog";
import Button from "primevue/button";
import Message from "primevue/message";
import Tag from "primevue/tag";
import { api, AUDYSSEY_PORT, errorText, type Exports, type ReviewData } from "../api";
import { useDialog } from "../dialog/useDialog";
import { useSession } from "../stores/session";
import { useReceivers } from "../stores/receivers";
import { useMiniDsp } from "../stores/minidsp";
import { useApps } from "../stores/apps";
import ReceiverPanel from "./ReceiverPanel.vue";
import MiniDspWiringPanel from "./MiniDspWiringPanel.vue";
import MiniDspRawGoalPanel from "./MiniDspRawGoalPanel.vue";
import MicChoice from "./MicChoice.vue";
import UsbSetup from "./UsbSetup.vue";
import CoreelecSetup from "./CoreelecSetup.vue";
import ProgressPanel from "./ProgressPanel.vue";
import ExportOptions from "./ExportOptions.vue";
import LevelCheck from "./LevelCheck.vue";
import AudysseySubLevel from "./AudysseySubLevel.vue";
import RoomPlacementDiagram from "./RoomPlacementDiagram.vue";
import MicOrientationGraphic from "./MicOrientationGraphic.vue";
import ReviewPanel from "../review/ReviewPanel.vue";
import { PATTERNS, patternById, type PatternId } from "./patterns";
import { simState } from "../previewMock";

type Stage = "receiver" | "setup" | "capture" | "review" | "saved";

const { confirm, alert } = useDialog();
const session = useSession();
const rx = useReceivers();
const mdsp = useMiniDsp();
const appsStore = useApps();

const stage = ref<Stage>("receiver");
const dspExpanded = ref(false);
const changingReceiver = ref(false);
const goal = ref<"raw" | "post_eq">("raw");
const mic = ref<"audyssey" | "usb" | "coreelec" | null>(null);
const patternId = ref<PatternId>("single");
const exportsModel = ref<Exports>({ npz: true, ir_wav: false, ir_pcm: false, fr_text: false, ady_template: null });

// Focused position in Step 3: null = next position to place/measure, number = inspect completed position
const focus = ref<number | null>(null);
const reviewData = ref<ReviewData | null>(null);
const reviewDir = ref<string | null>(null);
const loadingReview = ref(false);
const startingAudyssey = ref(false);

const stateLabel = { ok: "done", warnings: "done", failed: "failed" } as const;
const stateSeverity = { ok: "success", warnings: "warn", failed: "danger" } as const;

const pattern = computed(() => patternById(patternId.value));

const focused = computed(() => session.view?.positions.find((p) => p.position === focus.value) ?? null);

// Active position highlighted on the room SVG diagram
const activeRoomPosition = computed(() => {
  if (session.measuring !== null && session.measuring >= 0) return session.measuring;
  if (focus.value !== null) return focus.value;
  return session.view?.next_position ?? 0;
});

// Previous completed position (used to draw the "Move Mic" arrow to the next target)
const previousRoomPosition = computed(() => {
  if (focus.value !== null) return null;
  const done = session.view?.positions ?? [];
  if (!done.length) return null;
  return done[done.length - 1].position;
});

const activePoint = computed(
  () => pattern.value.points.find((p) => p.index === activeRoomPosition.value) ?? pattern.value.points[0],
);

const remainingInPattern = computed(() => {
  const doneCount = session.view?.positions.filter((p) => p.state !== "failed").length ?? 0;
  return Math.max(0, pattern.value.count - doneCount);
});

const hasMeasuredPosition = computed(() => (session.view?.positions.length ?? 0) > 0);
const hasAutoRawBypass = computed(() => {
  const r = rx.selected;
  if (!r) return false;
  return !r.brand || r.brand === "denon_marantz" || r.audyssey_port !== null;
});

const displayChannels = computed(() =>
  session.view?.channels.length ? session.view.channels : rx.speakers,
);

const displayLayoutTag = computed(() => {
  const chs = displayChannels.value;
  if (!chs.length) return rx.layoutTag;
  const subs = chs.filter((c) => c.startsWith("SW")).length;
  const heights = chs.filter((c) => /^(FHL|FHR|TFL|TFR|TML|TMR|TRL|TRR|RHL|RHR)$/.test(c)).length;
  const beds = chs.length - subs - heights;
  return heights > 0 ? `${beds}.${subs}.${heights}` : `${beds}.${subs}`;
});

function steps(position: number): string[] {
  const pt = pattern.value.points[position];
  if (position === 0) {
    return [
      "Put the mic at the main listening position, at ear height, pointing straight up.",
      "Mic exactly centred between the left and right speakers.",
      ...(session.usesUsbMic ? ["Use the mic's 90° calibration file."] : []),
      ...(session.isCoreelec ? ["Select the AVR preset and calibration you want to verify (or turn EQ off for raw capture), and set your listening volume."] : []),
      "Keep the room quiet while the speakers play.",
    ];
  }
  return [
    pt?.instruction ?? "Move the mic 30–60 cm from position 1 (left, right, in front or behind), still at ear height, pointing straight up.",
    "Keep the room quiet while the speakers play.",
  ];
}

function verdict(peak: number): { severity: "success" | "warn"; text: string } {
  const at = `Mic peak during the sweeps: ${peak.toFixed(1)} dBFS`;
  if (peak >= -3) return { severity: "warn", text: `${at}, close to clipping. Turn the receiver down 3–6 dB (or lower the mic gain) and re-measure.` };
  if (peak < -40) return { severity: "warn", text: `${at}, quiet. Turn the receiver up or raise the mic gain, then re-measure for a cleaner result.` };
  return { severity: "success", text: `${at}, a good level.` };
}

onMounted(async () => {
  await session.init();
  if (session.active) {
    stage.value = "capture";
    mic.value = session.isCoreelec ? "coreelec" : session.isUsb ? "usb" : "audyssey";
    const done = session.view!.positions;
    if (done.length > 1) patternId.value = done.length <= 3 ? "multi3" : done.length <= 6 ? "multi6" : "multi8";
    const failedPos = done.find((p) => p.state === "failed");
    focus.value = failedPos
      ? failedPos.position
      : session.view!.next_position === null && done.length
        ? done[done.length - 1].position
        : null;
  }
});

// Hand-off from Upload tab: "Verify with Post-EQ Measurement →"
watch(
  () => appsStore.postEqVerifyNonce,
  (n) => {
    if (!n || session.active) return;
    goal.value = "post_eq";
    mic.value = "coreelec";
    stage.value = rx.selected ? "setup" : "receiver";
  },
);

const hasMiniDsp = computed(() => mdsp.units.length > 0);
const requiresCoreelecForMiniDsp = computed(() => goal.value === "raw" && hasMiniDsp.value && mdsp.usesDedicatedPreset);
const systemProgram = computed(() => mdsp.buildProgram(rx.speakers));
const compactReceiverBar = computed(
  () => !!rx.selected && (mdsp.rig.length > 0 || dspExpanded.value) && !changingReceiver.value,
);

function receiverChosen(r: { audyssey_port: number | null; dirac_port: number | null }) {
  if (session.active) return;
  changingReceiver.value = false;
  if (r.audyssey_port === null && r.dirac_port === null) {
    mic.value = "coreelec";
  }
}

function continueToSetup() {
  if (!rx.selected) return;
  if (requiresCoreelecForMiniDsp.value || (rx.selected.audyssey_port === null && rx.selected.dirac_port === null)) {
    mic.value = "coreelec";
  }
  stage.value = "setup";
}

watch(requiresCoreelecForMiniDsp, (required) => {
  if (required) mic.value = "coreelec";
});

async function startAudysseyCapture() {
  if (!rx.selected || session.active || startingAudyssey.value) return;
  startingAudyssey.value = true;
  try {
    await session.startAudyssey(rx.selected.host, rx.selected.audyssey_port ?? AUDYSSEY_PORT);
    focus.value = null;
    stage.value = "capture";
  } catch (e) {
    await alert("The receiver is not ready", "Fix what it reports, then click Continue to retry.", errorText(e));
  } finally {
    startingAudyssey.value = false;
  }
}

async function openSavedReview() {
  const dir = await open({ directory: true, multiple: false, title: "Open saved measurement set folder" });
  if (typeof dir !== "string") return;
  loadingReview.value = true;
  try {
    const [rev] = await Promise.all([api.loadReview(dir), appsStore.refreshApps()]);
    session.forgetSaved();
    reviewData.value = rev;
    reviewDir.value = dir;
    stage.value = "review";
  } catch (e) {
    await alert("Could not open measurement set", "Select a folder containing manifest.json and ir/.", errorText(e));
  } finally {
    loadingReview.value = false;
  }
}

async function openDemoReview() {
  loadingReview.value = true;
  try {
    const [rev] = await Promise.all([api.loadReview("/sim/demo"), appsStore.refreshApps()]);
    session.forgetSaved();
    reviewData.value = rev;
    reviewDir.value = "/sim/demo";
    stage.value = "review";
  } finally {
    loadingReview.value = false;
  }
}

async function enterReview() {
  loadingReview.value = true;
  try {
    const [rev] = await Promise.all([api.sessionReview(), appsStore.refreshApps()]);
    reviewData.value = rev;
    reviewDir.value = null;
    stage.value = "review";
  } catch (e) {
    await alert("Review unavailable", "Measure at least one position first.", errorText(e));
  } finally {
    loadingReview.value = false;
  }
}

async function openInRegisteredApp(appId: string) {
  try {
    await appsStore.openAppWithMeasurement(appId, reviewDir.value);
  } catch (e) {
    await alert("Could not send capture to app", "Failed to load the measurement set into the DSP workspace.", errorText(e));
  }
}

async function afterPosition(position: number) {
  const v = session.view!;
  const p = v.positions.find((x) => x.position === position);
  if (v.restore_blocked) {
    await alert(
      "Receiver not restored",
      "The receiver may still be in measurement mode or at the test volume. Check its mode and volume on the receiver, then press OK.",
      [p?.report.failed, ...(p?.report.warnings ?? []), ...session.progress.log].filter(Boolean).join("\n"),
    );
    await session.ackRestore();
  } else if (remainingInPattern.value === 0) {
    await session.releaseReceiver();
  }
}

async function measure(position: number) {
  const v = session.view;
  if (!v) return;
  if (v.kind === "audyssey" && position === 0 && v.positions.length > 0) {
    const go = await confirm(
      "Re-measure position 1",
      "Position 1 sets the receiver's reference. Re-measuring it restarts the session and will discard every position measured so far.",
      "Restart",
    );
    if (!go) return;
    try {
      await session.restart();
    } catch (e) {
      await alert("Restart failed", "The receiver could not be restarted.", errorText(e));
      await session.refresh();
      return;
    }
  }
  const n = position + 1;
  focus.value = position;
  try {
    await session.measure(position);
    await afterPosition(position);
  } catch (e) {
    const ended = session.view?.ended
      ? "The session ended. The positions measured so far can still be saved."
      : "Nothing was recorded for this position.";
    await alert(`Position ${n} stopped`, ended, errorText(e));
  }
}

function selectRoomNode(idx: number) {
  if (session.measuring !== null) return;
  const exists = session.view?.positions.some((p) => p.position === idx);
  if (exists) {
    focus.value = idx;
  } else if (session.view?.next_position === idx) {
    focus.value = null;
  }
}

async function remove(position: number) {
  if (!(await confirm(`Delete position ${position + 1}`, "Its capture is kept in the saved folder under failed/. Later positions are renumbered when saving.", "Delete"))) return;
  try {
    await session.remove(position);
    focus.value = null;
  } catch (e) {
    await alert("Cannot delete", "", errorText(e));
  }
}

async function finish() {
  const dir = await open({ directory: true, multiple: false, title: "Folder for the measurement set" });
  if (typeof dir !== "string") return;
  try {
    try {
      await session.save(dir, false, exportsModel.value);
    } catch (e) {
      const text = errorText(e);
      if (!text.includes("not empty")) throw e;
      if (!(await confirm("Folder is not empty", `${text}. Write the measurement set into it anyway? Files with the same names are replaced.`, "Write anyway"))) return;
      await session.save(dir, true, exportsModel.value);
    }
  } catch (e) {
    await alert("Saving failed", "", errorText(e));
    return;
  }
  // Load review graphs before closing the active session so the user stays on
  // the interactive charts after saving instead of being dumped onto a blank card.
  if (!reviewData.value) {
    try {
      const [rev] = await Promise.all([api.sessionReview(), appsStore.refreshApps()]);
      reviewData.value = rev;
    } catch {
      // Fallback to the saved confirmation card if review data is unavailable.
    }
  } else {
    void appsStore.refreshApps();
  }
  if (session.saved?.dir) {
    reviewDir.value = session.saved.dir;
  }
  stage.value = reviewData.value ? "review" : "saved";
  try {
    await session.end();
  } catch (e) {
    await alert("Saved, but leaving the session failed", "The receiver may still be in measurement mode. Check it, or switch it off and on.", errorText(e));
  }
}

async function startAgain() {
  if (session.view?.positions.length && !(await confirm("Start again", "Positions that were not saved are lost.", "Start again"))) return;
  try {
    await session.end();
  } catch (e) {
    await alert("Ending the session reported an error", "Check the receiver.", errorText(e));
  }
  session.forgetSaved();
  reviewData.value = null;
  stage.value = rx.selected ? "setup" : "receiver";
  mic.value = null;
  focus.value = null;
}

async function backToSetup() {
  if (session.measuring !== null) return;
  if (session.active) {
    const n = session.view?.positions.length ?? 0;
    if (n > 0) {
      const go = await confirm(
        "Return to Method & Pattern",
        `This will end the active session and discard ${n} captured ${n === 1 ? "position" : "positions"}.`,
        "Return to setup",
      );
      if (!go) return;
    }
    try {
      await session.end();
    } catch (e) {
      await alert("Ending the session reported an error", "Check the receiver.", errorText(e));
    }
  }
  session.forgetSaved();
  reviewData.value = null;
  focus.value = null;
  stage.value = rx.selected ? "setup" : "receiver";
}

function clickStep(id: Stage) {
  if (id === "setup" && session.active) {
    void backToSetup();
    return;
  }
  if (id === "review" && !reviewData.value && hasMeasuredPosition.value) {
    void enterReview();
    return;
  }
  stage.value = id;
}

const STEP_ITEMS: { id: Stage; num: number; label: string }[] = [
  { id: "receiver", num: 1, label: "System" },
  { id: "setup", num: 2, label: "Method & Pattern" },
  { id: "capture", num: 3, label: "Guided Capture" },
  { id: "review", num: 4, label: "Review & Save" },
];

const stageRank = (s: Stage) =>
  s === "receiver" ? 1 : s === "setup" ? 2 : s === "capture" ? 3 : 4;
</script>

<template>
  <section class="workflow" data-testid="measure-panel">
    <!-- Top 5-Step Guided Workflow Stepper -->
    <nav class="stepper" aria-label="Calibration workflow steps">
      <div class="steps-track">
        <button
          v-for="item in STEP_ITEMS"
          :key="item.id"
          :data-testid="`step-${item.id}`"
          :class="[
            'step-chip',
            {
              active: stage === item.id || (stage === 'saved' && item.id === 'review'),
              done: stageRank(stage) > item.num,
            },
          ]"
          :disabled="
            session.measuring !== null ||
            (item.id === 'receiver' && session.active) ||
            (item.id === 'setup' && !rx.selected) ||
            (item.id === 'capture' && !session.active) ||
            (item.id === 'review' && !hasMeasuredPosition && !reviewData)
          "
          @click="clickStep(item.id)"
        >
          <span class="step-num">{{ stageRank(stage) > item.num ? "✓" : item.num }}</span>
          <span>{{ item.label }}</span>
        </button>
      </div>

      <div class="stepper-actions">
        <span v-if="rx.selected && stage !== 'receiver'" class="rx-pill mono">
          {{ rx.selected.model ?? rx.selected.host }}{{ displayLayoutTag ? ` · ${displayLayoutTag}` : "" }}{{ mdsp.units.length ? ` · +${mdsp.units.length} MiniDSP` : "" }}
        </span>
        <Button
          v-if="!session.active && stage !== 'review'"
          label="Open Saved Set…"
          icon="pi pi-folder-open"
          severity="secondary"
          text
          size="small"
          :loading="loadingReview"
          @click="openSavedReview"
        />
        <Button
          v-if="simState.enabled && stage !== 'review'"
          label="Preview Graphs"
          icon="pi pi-chart-line"
          severity="secondary"
          outlined
          size="small"
          data-testid="preview-graphs"
          @click="openDemoReview"
        />
      </div>
    </nav>

    <!-- STAGE 1: SYSTEM (RECEIVER + OPTIONAL EXTERNAL MINIDSP WIRING) -->
    <div v-show="stage === 'receiver'" class="stage-pane" data-testid="system-stage">
      <!-- Compact Receiver Summary Bar when MiniDSP wiring is expanded -->
      <div v-if="compactReceiverBar && rx.selected" class="card rx-summary-bar">
        <div class="rx-sum-left">
          <span class="dot-ok" />
          <span class="muted small">Receiver</span>
          <span class="mono small">
            {{ rx.selected.model ?? rx.selected.host }}<template v-if="rx.layoutTag"> · {{ rx.layoutTag }} detected</template><template v-if="rx.speakers.length">: {{ rx.speakers.join(", ") }}</template>
          </span>
        </div>
        <Button label="Change" severity="secondary" text size="small" @click="changingReceiver = true" />
      </div>

      <div v-show="!compactReceiverBar" class="card">
        <ReceiverPanel :locked="session.active" :layout-tag="rx.layoutTag" @select="receiverChosen" />
      </div>

      <MiniDspWiringPanel
        v-if="rx.selected"
        v-model:expanded="dspExpanded"
        :avr-channels="rx.speakers"
      />

      <div v-if="rx.selected" class="card system-footer" data-testid="system-footer">
        <div class="footer-status">
          <span class="dot-ok" />
          <span v-if="systemProgram.finalChannels.length" class="small">
            <template v-if="hasMiniDsp">
              <span class="mono">Will measure {{ systemProgram.finalChannels.length }} channels: {{ systemProgram.finalChannels.join(", ") }}</span>
              <span v-if="systemProgram.mutedLabels.length" class="muted"> · Muted in sweep: {{ systemProgram.mutedLabels.join(", ") }}</span>
            </template>
            <template v-else>
              <span class="muted">Ready to measure </span>
              <strong>{{ systemProgram.finalChannels.length }} channels</strong>
              <span class="muted"> on {{ rx.selected.model ?? rx.selected.host }} ({{ systemProgram.finalChannels.join(", ") }})</span>
            </template>
          </span>
          <span v-else class="muted small">
            Ready with <strong>{{ rx.selected.model ?? rx.selected.host }}</strong>
          </span>
          <Tag v-if="systemProgram.warnings.length" severity="warn" :value="systemProgram.warnings[0]" />
        </div>
        <Button
          label="Continue to Method & Pattern →"
          data-testid="system-continue"
          @click="continueToSetup"
        />
      </div>
    </div>

    <!-- STAGE 2: GOAL, METHOD, PATTERN & SETUP -->
    <div v-if="rx.selected" v-show="stage === 'setup'" class="stage-pane">
      <div class="setup-stack">
        <!-- Unified Measurement Goal: Raw Calibration vs Post-EQ Verification (controls AVR + MiniDSP together) -->
        <div class="card goal-card">
          <div class="pattern-head">
            <h2>Measurement Goal</h2>
            <small class="muted">
              {{
                hasMiniDsp
                  ? "Choose whether to capture an uncalibrated room baseline or verify your existing calibration across both AVR and MiniDSP."
                  : hasAutoRawBypass
                    ? "Raw calibration bypasses AVR EQ & bass management automatically; Post-EQ measures your active setup untouched."
                    : "For raw calibration, set your AVR to Pure Direct / EQ Off before measuring; for Post-EQ, leave your active calibration enabled."
              }}
            </small>
          </div>
          <div class="choices">
            <Button
              data-testid="goal-raw"
              severity="secondary"
              outlined
              class="choice"
              :class="{ selected: goal === 'raw' }"
              :aria-pressed="goal === 'raw' ? 'true' : 'false'"
              @click="goal = 'raw'"
            >
              <strong>Raw Room Calibration</strong>
              <small class="muted">
                {{
                  hasAutoRawBypass
                    ? "AVR EQ & bass management are bypassed automatically so IMPULSE measures your true room response."
                    : "Measure with Room EQ off / Pure Direct enabled on your receiver."
                }}
              </small>
            </Button>
            <Button
              data-testid="goal-post-eq"
              severity="secondary"
              outlined
              class="choice"
              :class="{ selected: goal === 'post_eq' }"
              :aria-pressed="goal === 'post_eq' ? 'true' : 'false'"
              @click="goal = 'post_eq'; mic = 'coreelec'"
            >
              <strong>Post-EQ Verification</strong>
              <small class="muted">
                {{
                  hasMiniDsp
                    ? "Both your AVR and MiniDSP active calibrations are measured untouched to verify final results."
                    : "Measures your active calibration untouched over HDMI."
                }}
              </small>
            </Button>
          </div>

          <MiniDspRawGoalPanel v-if="goal === 'raw' && hasMiniDsp" />
        </div>

        <div class="card">
          <MicChoice
            :receiver="rx.selected"
            :selected="mic"
            :goal="goal"
            :has-mini-dsp="hasMiniDsp"
            :requires-coreelec-for-mini-dsp="requiresCoreelecForMiniDsp"
            :locked="session.active"
            @audyssey="mic = 'audyssey'"
            @usb="mic = 'usb'"
            @coreelec="mic = 'coreelec'"
          />
        </div>

        <!-- Measurement Pattern selector (1, 3, 6, or 8 positions) -->
        <div class="card pattern-card">
          <div class="pattern-head">
            <h2>Measurement Points</h2>
            <small class="muted">Choose 1 point for a quick check or 3–8 points for spatial averaging across the seating area.</small>
          </div>
          <div class="pattern-grid">
            <button
              v-for="p in PATTERNS"
              :key="p.id"
              :data-testid="`pattern-${p.id}`"
              :class="['pat-btn', { selected: patternId === p.id }]"
              :aria-pressed="patternId === p.id ? 'true' : 'false'"
              @click="patternId = p.id"
            >
              <!-- Mini SVG dot-map icon -->
              <svg viewBox="0 0 80 54" class="pat-svg">
                <rect x="14" y="24" width="52" height="18" rx="4" fill="#171720" stroke="#2D2D3B" stroke-width="1.2" />
                <circle
                  v-for="pt in p.points"
                  :key="pt.index"
                  :cx="40 + (pt.x - 320) * 0.22"
                  :cy="30 + (pt.y - 274) * 0.24"
                  :r="pt.index === 0 ? 3.8 : 2.8"
                  :fill="pt.index === 0 ? '#F2A92C' : '#80C8FF'"
                />
              </svg>
              <div class="pat-text">
                <strong>{{ p.name }}</strong>
                <small class="muted">{{ p.tagline }}</small>
              </div>
            </button>
          </div>
        </div>

        <!-- Method-specific setup -->
        <UsbSetup v-if="goal === 'raw' && mic === 'usb'" :receiver="rx.selected" @started="stage = 'capture'" />
        <CoreelecSetup
          v-if="goal === 'post_eq' || mic === 'coreelec'"
          :receiver="rx.selected"
          :mode="goal"
          :avr-speakers="rx.speakers"
          @started="stage = 'capture'"
        />

        <div class="stage-footer">
          <Button label="← Back to System" severity="secondary" text @click="stage = 'receiver'" />
          <Button
            v-if="goal === 'raw' && mic === 'audyssey' && !requiresCoreelecForMiniDsp"
            data-testid="start-audyssey"
            label="Start Guided Capture →"
            icon="pi pi-arrow-right"
            iconPos="right"
            :loading="startingAudyssey"
            :disabled="session.active"
            @click="startAudysseyCapture"
          />
        </div>
      </div>
    </div>

    <!-- STAGE 3: GUIDED MIC PLACEMENT & CAPTURE -->
    <div v-if="stage === 'capture' && session.view" class="capture-grid">
      <!-- Left: Interactive Room & Mic Placement SVG -->
      <div class="capture-left">
        <RoomPlacementDiagram
          :points="pattern.points"
          :positions="session.view.positions"
          :active-position="activeRoomPosition"
          :previous-position="previousRoomPosition"
          :active-channel="session.progress.channel"
          :channels="displayChannels"
          :measuring="session.measuring !== null"
          @select="selectRoomNode"
        />

        <!-- Position chips strip -->
        <div v-if="session.view.positions.length" class="chips-bar">
          <span class="muted small">Captured:</span>
          <Button
            v-for="p in session.view.positions"
            :key="p.position"
            :data-testid="`chip-${p.position}`"
            :label="`${p.position + 1}`"
            :icon="p.state === 'failed' ? 'pi pi-times' : p.state === 'warnings' ? 'pi pi-exclamation-triangle' : 'pi pi-check'"
            :severity="stateSeverity[p.state]"
            :outlined="focus !== p.position"
            size="small"
            :disabled="session.measuring !== null"
            @click="focus = p.position"
          />
        </div>
      </div>

      <!-- Right: Focused Placement / Sweep / Result card -->
      <div class="capture-right">
        <MicOrientationGraphic :calibration90="session.usesUsbMic" />

        <Message v-if="session.view.ended" severity="error" :closable="false">Session ended: {{ session.view.ended }}</Message>

        <div class="guide card" data-testid="guide">
          <ProgressPanel
            v-if="session.measuring !== null && session.measuring >= 0"
            :position="session.measuring"
            :channel="session.progress.channel"
            :step="session.progress.step"
            :level="session.usesUsbMic ? session.progress.level : null"
            :log="session.progress.log"
            @cancel="session.cancel()"
          />

          <AudysseySubLevel v-else-if="!session.view.level_ready && session.isAudyssey" />
          <LevelCheck v-else-if="!session.view.level_ready" />

          <!-- Focused completed position -->
          <template v-else-if="focused">
            <div class="guide-head">
              <h3>
                Position {{ focused.position + 1 }} {{ stateLabel[focused.state] }}
              </h3>
              <Tag :severity="stateSeverity[focused.state]" :value="focused.state" />
            </div>
            <div class="chs">
              <Tag v-for="c in focused.report.channels" :key="c.id" :value="c.id" :severity="c.measured ? 'info' : 'secondary'" />
            </div>
            <Message v-if="focused.report.failed" severity="error" :closable="false">{{ focused.report.failed }}</Message>
            <Message v-if="focused.report.peak_dbfs !== null" :severity="verdict(focused.report.peak_dbfs).severity" :closable="false" data-testid="level-verdict">
              {{ verdict(focused.report.peak_dbfs).text }}
            </Message>
            <Message v-for="w in focused.report.warnings" :key="w" severity="warn" :closable="false">{{ w }}</Message>

            <p v-if="focused.state === 'failed'" class="muted small">
              Fix the issue above, then re-measure Position {{ focused.position + 1 }}.
            </p>
            <p v-else-if="remainingInPattern > 0 && session.view.next_position !== null" class="move-hint">
              <strong>Next:</strong> Move mic to Position {{ session.view.next_position + 1 }} ({{ pattern.points[session.view.next_position]?.shortLabel ?? "next spot" }}) — {{ remainingInPattern }} remaining in your {{ pattern.name }} pattern.
            </p>
            <p v-else class="muted small">
              {{ pattern.count === 1 ? "Position 1 captured." : `All ${pattern.count} positions captured.` }}
            </p>

            <div class="actions">
              <Button
                v-if="focused.state === 'failed'"
                :data-testid="`remeasure-${focused.position}`"
                :label="`Re-measure position ${focused.position + 1}`"
                icon="pi pi-refresh"
                :disabled="session.busy || !!session.view.ended || (session.view.kind === 'audyssey' && focused.position > 0 && session.view.next_position === null)"
                @click="measure(focused.position)"
              />
              <template v-else>
                <Button
                  v-if="session.view.next_position !== null && remainingInPattern > 0"
                  data-testid="add-position"
                  :label="`Move to position ${session.view.next_position + 1}`"
                  icon="pi pi-arrow-right"
                  :disabled="!session.canMeasureNext"
                  @click="focus = null"
                />
                <Button
                  v-else-if="session.view.can_finish"
                  data-testid="go-review"
                  label="Review Graphs & Save →"
                  icon="pi pi-chart-line"
                  :loading="loadingReview"
                  @click="enterReview"
                />
                <Button
                  v-if="session.view.next_position !== null && remainingInPattern === 0"
                  data-testid="add-position"
                  :label="`Add position ${session.view.next_position + 1}`"
                  icon="pi pi-plus"
                  severity="secondary"
                  outlined
                  :disabled="!session.canMeasureNext"
                  @click="focus = null"
                />
                <Button
                  :data-testid="`remeasure-${focused.position}`"
                  label="Re-measure"
                  severity="secondary"
                  :disabled="session.busy || !!session.view.ended || (session.view.kind === 'audyssey' && focused.position > 0 && session.view.next_position === null)"
                  @click="measure(focused.position)"
                />
              </template>
              <Button v-if="focused.position !== 0" :data-testid="`delete-${focused.position}`" label="Delete" severity="danger" text :disabled="session.busy" @click="remove(focused.position)" />
            </div>
          </template>

          <!-- Ready to place / move mic for next position -->
          <template v-else-if="session.view.next_position !== null">
            <div class="guide-head">
              <h3>
                {{ session.view.next_position === 0 ? "Place mic at Position 1 — Main Listening Position" : `Move mic to Position ${session.view.next_position + 1} — ${activePoint?.label ?? ""}` }}
              </h3>
              <Tag severity="secondary" :value="`${session.view.positions.length} / ${pattern.count}`" />
            </div>
            <p v-if="session.usesUsbMic && session.view.level_db !== null" class="muted small" data-testid="level-set">
              Level check: sweeps at {{ session.view.level_db }} dB{{ session.view.stimulus_gains.length ? `, test signal ${session.view.stimulus_gains.map(([i, d]) => `${session.view?.channels[i] ?? `speaker ${i + 1}`}: ${d} dB`).join(", ")}` : "" }}.
            </p>
            <div v-if="session.view.minidsp_levels?.length" class="minidsp-level-summary" data-testid="minidsp-level-summary">
              <div v-for="m in session.view.minidsp_levels" :key="`${m.unit_id}-${m.output_index}`" class="mdsp-lv-row mono small">
                <strong>{{ m.label }}</strong>
                <span class="muted">{{ m.peak_dbfs.toFixed(1) }} dBFS ({{ m.deviation_db >= 0 ? "+" : "" }}{{ m.deviation_db.toFixed(1) }} dB vs ref)</span>
                <span>
                  Gain: {{ m.applied_gain_db >= 0 ? "+" : "" }}{{ m.applied_gain_db.toFixed(1) }} dB
                  {{ m.written_to_hardware ? `on ${m.unit_name} Out ${m.output_index + 1}${m.preset ? ` (Preset ${m.preset})` : ""}` : "(digital trim)" }}
                </span>
              </div>
            </div>
            <ul class="steps">
              <li v-for="s in steps(session.view.next_position)" :key="s">{{ s }}</li>
            </ul>
            <div class="actions">
              <Button
                data-testid="measure-position"
                :label="`Measure position ${session.view.next_position + 1}`"
                icon="pi pi-play"
                :disabled="!session.canMeasureNext"
                @click="measure(session.view.next_position)"
              />
            </div>
          </template>
          <div v-if="session.measuring === null" class="guide-back">
            <Button
              data-testid="back-to-setup"
              label="← Back to Method & Pattern"
              severity="secondary"
              text
              size="small"
              :disabled="session.busy"
              @click="backToSetup"
            />
          </div>
        </div>

        <!-- Quick Review & Export bar whenever >= 1 position is captured -->
        <div v-if="session.view.positions.length && session.measuring === null" class="card quick-save">
          <div class="quick-save-top">
            <Button
              v-if="session.view.can_finish && (!focused || remainingInPattern > 0)"
              label="Review Graphs →"
              icon="pi pi-chart-line"
              severity="secondary"
              outlined
              :loading="loadingReview"
              @click="enterReview"
            />
            <Button
              data-testid="finish"
              label="Finish and save…"
              icon="pi pi-save"
              severity="success"
              :disabled="!session.view.can_finish || session.busy"
              @click="finish"
            />
          </div>
          <ExportOptions v-model="exportsModel" />
        </div>
      </div>
    </div>

    <!-- STAGE 4: AUDIO-NERD REVIEW & EXPORT -->
    <div v-if="stage === 'review' && reviewData" class="stage-pane">
      <div v-if="session.saved" class="card saved-banner" data-testid="saved-banner">
        <div class="saved-banner-head">
          <div class="saved-banner-info">
            <span class="saved-badge"><i class="pi pi-check-circle" /> Measurement Set Saved</span>
            <span class="muted small">
              {{ session.saved.positions }} {{ session.saved.positions === 1 ? "position" : "positions" }} ({{ session.saved.responses }} responses) →
              <code class="mono">{{ session.saved.dir }}</code>
            </span>
          </div>
          <Button label="New Session" icon="pi pi-refresh" severity="secondary" outlined size="small" @click="startAgain" />
        </div>
        <div v-if="session.saved.exports.length" class="saved-exports">
          <code v-for="e in session.saved.exports" :key="e" class="mono export-pill">{{ e }}</code>
        </div>
        <Message v-for="e in session.saved.export_errors" :key="e" severity="warn" :closable="false">Not written — {{ e }}</Message>
      </div>
      <ReviewPanel
        :review="reviewData"
        :registered-apps="appsStore.measurementApps"
        :can-save="!!session.view?.can_finish"
        :can-back="session.active"
        :busy="session.busy"
        v-model:exports-model="exportsModel"
        @save="finish"
        @open-app="openInRegisteredApp"
        @back="stage = session.active ? 'capture' : 'receiver'"
        @new-session="startAgain"
      />
    </div>

    <!-- SAVED CONFIRMATION -->
    <div v-if="stage === 'saved' && session.saved" class="card saved-card">
      <h2>Measurement Set Saved</h2>
      <p>Saved {{ session.saved.positions }} positions ({{ session.saved.responses }} responses) to <code class="mono">{{ session.saved.dir }}</code>.</p>
      <ul v-if="session.saved.exports.length">
        <li v-for="e in session.saved.exports" :key="e"><code class="mono">{{ e }}</code></li>
      </ul>
      <Message v-for="e in session.saved.export_errors" :key="e" severity="warn" :closable="false">Not written — {{ e }}</Message>
      <div class="actions">
        <Button v-if="reviewData" label="Back to Review Graphs" severity="secondary" outlined @click="stage = 'review'" />
        <Button label="Measure again" @click="startAgain" />
      </div>
    </div>
  </section>
</template>

<style scoped>
.workflow {
  display: grid;
  gap: 16px;
  padding: 6px 8px 24px;
  max-width: 1180px;
  margin: 0 auto;
}
.stepper {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 8px 12px;
  border-radius: 12px;
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  flex-wrap: wrap;
}
.steps-track { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.step-chip {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  padding: 6px 12px;
  border-radius: 999px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--imp-muted);
  font-size: 0.82rem;
  font-weight: 500;
  cursor: pointer;
}
.step-chip:disabled { cursor: default; opacity: 0.45; }
.step-chip.active {
  background: rgba(242, 169, 44, 0.14);
  border-color: rgba(242, 169, 44, 0.55);
  color: var(--imp-gold-hi);
  opacity: 1;
}
.step-chip.done { color: var(--imp-text); opacity: 0.9; }
.step-num {
  width: 20px;
  height: 20px;
  border-radius: 999px;
  display: inline-grid;
  place-items: center;
  font-size: 0.74rem;
  font-weight: 700;
  background: var(--imp-surface-3);
  color: var(--imp-text);
}
.step-chip.active .step-num { background: var(--imp-gold); color: #0a0a0b; }
.step-chip.done .step-num { background: rgba(74, 222, 128, 0.2); color: var(--imp-green); }

.stepper-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.rx-pill {
  font-size: 0.76rem;
  padding: 4px 10px;
  border-radius: 999px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  color: var(--imp-muted);
}

.stage-pane { display: grid; gap: 14px; }
.stage-card { display: grid; gap: 14px; max-width: 820px; }
.rx-summary-bar {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 12px;
  padding: 12px 18px;
}
.rx-sum-left { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.dot-ok {
  width: 8px;
  height: 8px;
  border-radius: 999px;
  background: var(--imp-green);
  flex-shrink: 0;
}
.system-footer {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 14px;
  flex-wrap: wrap;
}
.footer-status { display: flex; align-items: center; gap: 9px; flex-wrap: wrap; }
.goal-card { display: grid; gap: 14px; }
.setup-stack { display: grid; gap: 14px; }
.stage-footer { display: flex; justify-content: space-between; align-items: center; gap: 8px; }

/* Pattern picker */
.pattern-card { display: grid; gap: 10px; }
.pattern-head { display: flex; align-items: baseline; justify-content: space-between; gap: 10px; flex-wrap: wrap; }
.pattern-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(210px, 1fr)); gap: 10px; }
.pat-btn {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px 12px;
  border-radius: 10px;
  border: 1px solid var(--imp-border);
  background: var(--imp-surface-2);
  color: var(--imp-text);
  text-align: left;
  cursor: pointer;
  transition: border-color 0.15s ease, background 0.15s ease;
}
.pat-btn:hover { border-color: var(--imp-border-hi); }
.pat-btn.selected {
  border-color: var(--imp-gold);
  background: rgba(242, 169, 44, 0.09);
  box-shadow: inset 0 0 0 1px rgba(242, 169, 44, 0.4);
}
.pat-svg { width: 58px; height: 40px; flex: none; }
.pat-text { display: grid; gap: 2px; font-size: 0.84rem; }

/* Stage 3: Guided Capture 2-column layout */
.capture-grid {
  display: grid;
  grid-template-columns: 1.2fr 1fr;
  gap: 16px;
  align-items: start;
}
@media (max-width: 960px) {
  .capture-grid { grid-template-columns: 1fr; }
}
.capture-left, .capture-right { display: grid; gap: 12px; }
.chips-bar { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.guide { display: grid; gap: 12px; }
.guide-back { padding-top: 8px; border-top: 1px solid var(--imp-border); display: flex; justify-content: flex-start; }
.guide-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
.steps { margin: 0; padding-left: 1.2rem; display: grid; gap: 5px; font-size: 0.88rem; }
.chs { display: flex; gap: 5px; flex-wrap: wrap; }
.actions { display: flex; gap: 8px; flex-wrap: wrap; }
.move-hint {
  margin: 0;
  padding: 9px 12px;
  border-radius: 8px;
  background: rgba(242, 169, 44, 0.10);
  border: 1px solid rgba(242, 169, 44, 0.35);
  font-size: 0.85rem;
}
.quick-save { display: grid; gap: 10px; }
.quick-save-top { display: flex; gap: 8px; flex-wrap: wrap; }
.saved-card { display: grid; gap: 10px; max-width: 720px; }
.saved-banner {
  display: grid;
  gap: 8px;
  border-color: rgba(74, 222, 128, 0.35);
  background: rgba(74, 222, 128, 0.06);
}
.saved-banner-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.saved-banner-info { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.saved-badge {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-weight: 600;
  color: var(--imp-green);
}
.saved-exports { display: flex; gap: 6px; flex-wrap: wrap; }
.export-pill {
  font-size: 0.74rem;
  padding: 2px 8px;
  border-radius: 6px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  color: var(--imp-muted);
}
.minidsp-level-summary {
  display: grid;
  gap: 5px;
  padding: 8px 10px;
  border-radius: 8px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
}
.mdsp-lv-row {
  display: flex;
  flex-wrap: wrap;
  gap: 6px 12px;
  align-items: baseline;
}
.small { font-size: 0.82rem; }
</style>
