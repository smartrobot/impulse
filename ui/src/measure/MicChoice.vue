<script setup lang="ts">
import { computed } from "vue";
import Button from "primevue/button";
import type { ReceiverInfo } from "../api";

const props = withDefaults(
  defineProps<{
    receiver: ReceiverInfo;
    selected?: "audyssey" | "usb" | "coreelec" | null;
    goal?: "raw" | "post_eq";
    hasMiniDsp?: boolean;
    requiresCoreelecForMiniDsp?: boolean;
    locked?: boolean;
  }>(),
  { goal: "raw", hasMiniDsp: false, requiresCoreelecForMiniDsp: false },
);
const emit = defineEmits<{ audyssey: []; usb: []; coreelec: [] }>();

const hasAudyssey = computed(() => props.receiver.audyssey_port !== null);
const hasDirac = computed(() => props.receiver.dirac_port !== null);
const isPostEq = computed(() => props.goal === "post_eq");
const blockedByMiniDsp = computed(() => props.requiresCoreelecForMiniDsp);

function chooseAudyssey() {
  if (props.locked || isPostEq.value || blockedByMiniDsp.value || !hasAudyssey.value) return;
  emit("audyssey");
}

function chooseUsb() {
  if (props.locked || !hasDirac.value || isPostEq.value || blockedByMiniDsp.value) return;
  emit("usb");
}
</script>

<template>
  <section class="section">
    <div class="mic-head">
      <h2>Microphone</h2>
      <small v-if="blockedByMiniDsp" class="muted">Requires CoreELEC / Kodi when bypassing MiniDSP filters.</small>
    </div>
    <div class="choices">
      <Button
        data-testid="mic-audyssey"
        severity="secondary"
        outlined
        :disabled="locked || isPostEq || blockedByMiniDsp || !hasAudyssey"
        class="choice"
        :class="{ selected: selected === 'audyssey', unavailable: isPostEq || blockedByMiniDsp || !hasAudyssey }"
        :aria-pressed="selected === 'audyssey' ? 'true' : 'false'"
        @click="chooseAudyssey"
      >
        <strong>Receiver's Audyssey mic</strong>
        <small v-if="blockedByMiniDsp" class="muted">Unavailable when bypassing MiniDSP filters.</small>
        <small v-else-if="isPostEq" class="muted">Raw calibration only.</small>
        <small v-else-if="!hasAudyssey" class="muted">Not available — this receiver does not support Audyssey.</small>
        <small v-else-if="hasMiniDsp" class="muted">Measures AVR channels through the active MiniDSP preset (no per-output soloing).</small>
        <small v-else class="muted">Plugged into the receiver. Receiver plays and records.</small>
      </Button>
      <Button
        data-testid="mic-usb"
        severity="secondary"
        outlined
        :disabled="locked || !hasDirac || isPostEq || blockedByMiniDsp"
        class="choice"
        :class="{ selected: selected === 'usb', unavailable: !hasDirac || isPostEq || blockedByMiniDsp }"
        :aria-pressed="selected === 'usb' ? 'true' : 'false'"
        @click="chooseUsb"
      >
        <strong>Measurement mic (AVR Dirac sweep)</strong>
        <small v-if="blockedByMiniDsp" class="muted">Unavailable when bypassing MiniDSP filters.</small>
        <small v-else-if="isPostEq" class="muted">Raw calibration only.</small>
        <small v-else-if="hasDirac && hasMiniDsp" class="muted">USB or XLR mic. Measures AVR channels through the active MiniDSP preset (no per-output soloing).</small>
        <small v-else-if="hasDirac" class="muted">USB or XLR mic on this computer. Receiver plays built-in sweeps.</small>
        <small v-else class="muted">Not available — this receiver does not support Dirac sweeps.</small>
      </Button>
      <Button
        data-testid="mic-coreelec"
        severity="secondary"
        outlined
        :disabled="locked"
        class="choice"
        :class="{ selected: selected === 'coreelec' }"
        :aria-pressed="selected === 'coreelec' ? 'true' : 'false'"
        @click="emit('coreelec')"
      >
        <strong>Measurement mic + CoreELEC / Kodi</strong>
        <small class="muted">
          {{ hasMiniDsp ? "USB or XLR mic. Sweeps over HDMI with per-output MiniDSP soloing." : "USB or XLR mic on this computer. Sweeps play over HDMI." }}
        </small>
      </Button>
    </div>
  </section>
</template>

<style scoped>
.mic-head {
  display: flex;
  justify-content: space-between;
  align-items: baseline;
  gap: 10px;
  flex-wrap: wrap;
}
.mic-head h2 { margin: 0; }
.unavailable {
  opacity: 0.4;
  cursor: not-allowed;
}
</style>
