<script setup lang="ts">
import { computed } from "vue";
import Button from "primevue/button";
import type { ReceiverInfo } from "../api";

const props = withDefaults(
  defineProps<{
    receiver: ReceiverInfo;
    selected?: "audyssey" | "usb" | "coreelec" | null;
    goal?: "raw" | "post_eq";
    locked?: boolean;
  }>(),
  { goal: "raw" },
);
const emit = defineEmits<{ audyssey: []; usb: []; coreelec: [] }>();

const hasDirac = computed(() => props.receiver.dirac_port !== null);
const isPostEq = computed(() => props.goal === "post_eq");

function chooseAudyssey() {
  if (props.locked || isPostEq.value) return;
  emit("audyssey");
}

function chooseUsb() {
  if (props.locked || !hasDirac.value || isPostEq.value) return;
  emit("usb");
}
</script>

<template>
  <section class="section">
    <h2>Microphone</h2>
    <div class="choices">
      <Button
        data-testid="mic-audyssey"
        severity="secondary"
        outlined
        :disabled="locked || isPostEq"
        class="choice"
        :class="{ selected: selected === 'audyssey', unavailable: isPostEq }"
        :aria-pressed="selected === 'audyssey' ? 'true' : 'false'"
        @click="chooseAudyssey"
      >
        <strong>Receiver's Audyssey mic</strong>
        <small v-if="isPostEq" class="muted">Raw calibration only.</small>
        <small v-else class="muted">Plugged into the receiver. Receiver plays and records.</small>
      </Button>
      <Button
        data-testid="mic-usb"
        severity="secondary"
        outlined
        :disabled="locked || !hasDirac || isPostEq"
        class="choice"
        :class="{ selected: selected === 'usb', unavailable: !hasDirac || isPostEq }"
        :aria-pressed="selected === 'usb' ? 'true' : 'false'"
        @click="chooseUsb"
      >
        <strong>Measurement mic (AVR Dirac sweep)</strong>
        <small v-if="isPostEq" class="muted">Raw calibration only.</small>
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
        <small class="muted">USB or XLR mic on this computer. Sweeps play over HDMI.</small>
      </Button>
    </div>
  </section>
</template>

<style scoped>
.unavailable {
  opacity: 0.4;
  cursor: not-allowed;
}
</style>
