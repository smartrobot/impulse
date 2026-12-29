<script setup lang="ts">
// Step 1 Receiver picker: uniform discovered AVR cards across all supported brands.
import { onMounted, ref } from "vue";
import Button from "primevue/button";
import InputText from "primevue/inputtext";
import Message from "primevue/message";
import { useReceivers } from "../stores/receivers";
import type { ReceiverInfo } from "../api";

defineProps<{ locked?: boolean; layoutTag?: string | null }>();
const emit = defineEmits<{ select: [ReceiverInfo] }>();
const rx = useReceivers();
const manual = ref("");

function choose(r: ReceiverInfo) {
  rx.select(r);
  emit("select", r);
}

function protocolTags(r: ReceiverInfo): string[] {
  const tags: string[] = [];
  if (r.audyssey_port !== null) tags.push("Audyssey");
  if (r.dirac_port !== null) tags.push("Dirac");
  if (r.control_protocol === "eiscp") tags.push("eISCP");
  else if (r.control_protocol === "yamaha_yxc") tags.push("YXC");
  else if (r.control_protocol === "anthem_ip") tags.push("IP Control");
  else if (r.control_protocol === "arcam_ip") tags.push("IP Control");
  else if (r.control_protocol === "nad_bluos") tags.push("BluOS");
  return tags;
}

onMounted(async () => {
  if (!rx.found.length) await rx.discover();
  const only = rx.autoPick();
  if (only) emit("select", only);
});
</script>

<template>
  <section class="rx-section">
    <header class="rx-head">
      <div>
        <h2>Audio Receiver (AVR)</h2>
        <p class="muted small">Select your home theater receiver on the local network.</p>
      </div>
      <div v-if="!locked" class="rx-tools">
        <div class="find-group">
          <InputText
            v-model="manual"
            data-testid="manual-ip"
            placeholder="IP address, e.g. 192.168.1.87"
            class="ip-in mono"
            @keyup.enter="manual.trim() && rx.discover(manual.trim())"
          />
          <Button
            label="Find"
            data-testid="manual-find"
            severity="secondary"
            size="small"
            :disabled="rx.searching || !manual.trim()"
            @click="rx.discover(manual.trim())"
          />
        </div>
        <Button
          label="Rescan"
          icon="pi pi-refresh"
          severity="secondary"
          outlined
          size="small"
          :loading="rx.searching"
          @click="rx.discover()"
        />
      </div>
    </header>

    <p v-if="rx.searching" class="muted small">Searching the network…</p>
    <p v-else-if="!rx.receivers.length && !rx.error" class="muted small">No receiver answered. Check it is on, or enter its IP.</p>

    <div v-if="rx.receivers.length" data-testid="receivers" class="choices">
      <Button
        v-for="r in rx.receivers"
        :key="r.host"
        :data-testid="`receiver-${r.host}`"
        :aria-pressed="rx.selected?.host === r.host ? 'true' : 'false'"
        severity="secondary"
        outlined
        class="choice rx-card"
        :class="{ selected: rx.selected?.host === r.host }"
        :disabled="locked"
        @click="choose(r)"
      >
        <div class="rx-card-top">
          <strong>{{ r.model ?? r.name ?? "Receiver" }}</strong>
          <i v-if="rx.selected?.host === r.host" class="pi pi-check-circle check-gold" />
        </div>
        <small class="muted mono">
          {{ r.host }}<template v-if="protocolTags(r).length"> · {{ protocolTags(r).join(" · ") }}</template>
        </small>
        <div class="rx-card-foot">
          <span v-if="rx.selected?.host === r.host" class="status-ok">
            <span class="dot-ok" />Connected{{ layoutTag ? ` · ${layoutTag} layout` : "" }}
          </span>
          <span v-else class="muted tiny">Discovered on network</span>
          <span v-if="rx.selected?.host === r.host" class="gold-lbl tiny">Selected</span>
        </div>
      </Button>
    </div>

    <Message v-if="rx.error" severity="error" :closable="false">{{ rx.error }}</Message>
  </section>
</template>

<style scoped>
.rx-section { display: grid; gap: 14px; }
.rx-head {
  display: flex;
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px;
  flex-wrap: wrap;
}
.rx-head h2 { margin: 0; }
.rx-head p { margin: 3px 0 0; }
.rx-tools { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
.find-group { display: flex; gap: 6px; align-items: center; }
.ip-in { width: 205px; font-size: 0.82rem; }
.rx-card { width: 100%; }
.rx-card-top {
  width: 100%;
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
}
.check-gold { color: var(--imp-gold); font-size: 1rem; }
.rx-card-foot {
  width: 100%;
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
  margin-top: 6px;
  padding-top: 8px;
  border-top: 1px solid var(--imp-border);
}
.status-ok {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 0.76rem;
  color: var(--imp-green);
}
.dot-ok {
  width: 7px;
  height: 7px;
  border-radius: 999px;
  background: var(--imp-green);
}
.gold-lbl { color: var(--imp-gold); font-weight: 500; }
.small { font-size: 0.84rem; }
.tiny { font-size: 0.75rem; }
</style>
