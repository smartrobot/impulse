<script setup lang="ts">
import Panel from "primevue/panel";
import ProgressBar from "primevue/progressbar";
import Button from "primevue/button";

const props = defineProps<{
  position?: number;
  header?: string;
  channel: string | null;
  step: number;
  level: number | null;
  log: string[];
  cancelLabel?: string;
  cancelTestId?: string;
}>();
const emit = defineEmits<{ cancel: [] }>();
// -80 dBFS .. 0 dBFS as 0..100 %.
const meter = (dbfs: number) => Math.max(0, Math.min(100, Math.round((dbfs + 80) * 1.25)));
const title = () => props.header ?? `Measuring position ${(props.position ?? 0) + 1}`;
</script>

<template>
  <Panel data-testid="progress" :header="title()">
    <template #icons>
      <Button
        :label="cancelLabel ?? 'Cancel'"
        severity="danger"
        size="small"
        :data-testid="cancelTestId ?? 'cancel'"
        @click="emit('cancel')"
      />
    </template>
    <p v-if="channel">{{ channel }} playing ({{ step }})</p>
    <p v-else class="muted">Waiting for the receiver…</p>
    <ProgressBar v-if="level !== null" :value="meter(level)" :show-value="false" style="height: 14px" />
    <small v-if="level !== null">{{ level.toFixed(1) }} dBFS</small>
    <pre v-if="log.length" class="detail">{{ log.join("\n") }}</pre>
  </Panel>
</template>
