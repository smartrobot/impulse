<script setup lang="ts">
import { onMounted, ref } from "vue";
import { open } from "@tauri-apps/plugin-dialog";
import Button from "primevue/button";
import Listbox from "primevue/listbox";
import InputText from "primevue/inputtext";
import Checkbox from "primevue/checkbox";
import Message from "primevue/message";
import Tag from "primevue/tag";
import { api, errorText, LEVEL_START_DB, type DeviceInfo, type MicCheck, type ReceiverInfo, type SessionView } from "../api";
import { useDialog } from "../dialog/useDialog";
import { useSession } from "../stores/session";

const props = defineProps<{ receiver: ReceiverInfo }>();
const emit = defineEmits<{ started: [SessionView] }>();
const { alert } = useDialog();
const session = useSession();

const devices = ref<DeviceInfo[]>([]);
const device = ref("");
const channel = ref("1");
const exclusive = ref(true);
const calibration = ref<string | null>(null);
const check = ref<MicCheck | null>(null);
const busy = ref(false);
const error = ref<string | null>(null);

// An ALSA hw: device is direct hardware access (Linux).
const isDirect = (d: DeviceInfo) => d.id.startsWith("hw:");
const isVirtualAudio = (d: DeviceInfo) =>
  /\b(vb-audio|cable output|virtual cable|stereo mix|loopback|blackhole)\b/i.test(d.name);
const label = (d: DeviceInfo) => `${d.name} — ${d.id}${isDirect(d) ? " (direct)" : ""}`;

onMounted(async () => {
  try {
    devices.value = await api.captureDevices();
    const preferred =
      devices.value.find((d) => /umik/i.test(d.name) && isDirect(d)) ??
      devices.value.find((d) => /umik/i.test(d.name)) ??
      devices.value.find((d) => !isVirtualAudio(d) && isDirect(d)) ??
      devices.value.find((d) => !isVirtualAudio(d)) ??
      devices.value[0];
    device.value = preferred?.id ?? "";
  } catch (e) {
    error.value = errorText(e);
  }
});

async function micCheck() {
  busy.value = true;
  check.value = null;
  try {
    check.value = await api.micCheck(device.value, Number(channel.value), exclusive.value);
  } catch (e) {
    await alert("Mic check failed", "The microphone could not be recorded.", errorText(e));
  } finally {
    busy.value = false;
  }
}

async function pickCalibration() {
  const path = await open({ multiple: false, directory: false, title: "Mic calibration file" });
  if (typeof path === "string") calibration.value = path;
}

async function start() {
  busy.value = true;
  try {
    await session.startUsb({ host: props.receiver.host, device: device.value, channel: Number(channel.value), exclusive: exclusive.value, level_db: LEVEL_START_DB, calibration: calibration.value });
    emit("started", session.view!);
  } catch (e) {
    await alert("Cannot start", "The settings were refused.", errorText(e));
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <section class="usb section">
    <h2>Measurement mic setup</h2>
    <Message v-if="error" severity="error" :closable="false">{{ error }}</Message>
    <label class="col">
      Device
      <Listbox v-model="device" :options="devices" :option-label="label" option-value="id" data-testid="device" list-style="max-height: 220px" />
    </label>
    <div class="row">
      <label>Input channel <InputText v-model="channel" type="number" min="1" data-testid="channel" class="num" /></label>
      <label><Checkbox v-model="exclusive" binary /> Direct / exclusive access (no system mixer or resampling)</label>
    </div>
    <div class="row">
      <Button :label="calibration ? 'Change calibration…' : 'Calibration file…'" severity="secondary" @click="pickCalibration" />
      <span class="muted">{{ calibration ?? "none (optional — recommended with a 90° cal file)" }}</span>
    </div>
    <div class="row">
      <Button label="Mic check (3 s)" data-testid="mic-check" severity="secondary" :loading="busy" :disabled="!device" @click="micCheck" />
      <template v-if="check">
        <Tag :severity="check.integrity_ok ? 'success' : 'danger'" :value="check.integrity_ok ? 'integrity ok' : 'integrity FAILED'" />
        <span>{{ check.stream.device }} · {{ check.peak_dbfs.toFixed(1) }} dBFS peak · {{ check.clipped }} clipped · {{ check.stream.exclusive ? "direct" : "shared" }}</span>
      </template>
    </div>
    <pre v-if="check?.errors.length" class="detail">{{ check.errors.join("\n") }}</pre>
    <Button label="Continue to the level check" data-testid="start-usb" :disabled="busy || !device" class="start" @click="start" />
  </section>
</template>

<style scoped>
.usb { display: grid; gap: 12px; max-width: 760px; }
.col { display: grid; gap: 6px; }
.row { display: flex; gap: 12px; align-items: center; flex-wrap: wrap; }
label { display: flex; gap: 8px; align-items: center; }
.num { width: 100px; }
.start { justify-self: start; }

</style>
