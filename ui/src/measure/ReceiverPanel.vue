<script setup lang="ts">
// The receivers found on the network, as boxes to click (like the mic choice).
// Only receivers are shown; other network devices are dropped by the store.
import { onMounted, ref } from "vue";
import Button from "primevue/button";
import InputText from "primevue/inputtext";
import Message from "primevue/message";
import { useReceivers } from "../stores/receivers";
import type { ReceiverInfo } from "../api";

defineProps<{ locked?: boolean }>();
const emit = defineEmits<{ select: [ReceiverInfo] }>();
const rx = useReceivers();
const manual = ref("");

function choose(r: ReceiverInfo) {
  rx.select(r);
  emit("select", r);
}

onMounted(async () => {
  if (!rx.found.length) await rx.discover();
  const only = rx.autoPick();
  if (only) emit("select", only);
});
</script>

<template>
  <section class="section">
    <h2>Receiver</h2>
    <p v-if="rx.searching" class="muted">Searching the network…</p>
    <p v-else-if="!rx.receivers.length && !rx.error" class="muted">No receiver answered. Check it is on, or enter its IP.</p>
    <div data-testid="receivers" class="choices">
      <Button
        v-for="r in rx.receivers"
        :key="r.host"
        :data-testid="`receiver-${r.host}`"
        :aria-pressed="rx.selected?.host === r.host ? 'true' : 'false'"
        severity="secondary"
        outlined
        class="choice"
        :class="{ selected: rx.selected?.host === r.host }"
        :disabled="locked"
        @click="choose(r)"
      >
        <strong>{{ r.model ?? r.name ?? "Receiver" }}</strong>
        <small class="muted">{{ r.host }}</small>
      </Button>
    </div>
    <div v-if="!locked" class="row">
      <Button label="Rescan" icon="pi pi-refresh" severity="secondary" :loading="rx.searching" @click="rx.discover()" />
      <InputText v-model="manual" data-testid="manual-ip" placeholder="IP address, e.g. 192.168.1.87" />
      <Button label="Find" data-testid="manual-find" :disabled="rx.searching || !manual.trim()" @click="rx.discover(manual.trim())" />
    </div>
    <Message v-if="rx.error" severity="error" :closable="false">{{ rx.error }}</Message>
  </section>
</template>

<style scoped>
.row { display: flex; gap: 8px; align-items: center; }
</style>
