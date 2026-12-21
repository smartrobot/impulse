<script setup lang="ts">
import { onMounted, ref, watch } from "vue";
import Button from "primevue/button";
import Message from "primevue/message";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  api,
  errorText,
  type LibraryCalibrationEntry,
  type LibraryMeasurementEntry,
  type MeasurementRole,
  type ReviewData,
} from "../api";
import { useApps } from "../stores/apps";
import ReviewPanel from "../review/ReviewPanel.vue";

const ROLE_OPTIONS: { value: MeasurementRole; label: string }[] = [
  { value: "raw", label: "Raw (Pre-EQ)" },
  { value: "validation", label: "Validation (Post-EQ)" },
  { value: "reference", label: "Reference" },
  { value: "custom", label: "Custom" },
  { value: "unknown", label: "Unclassified" },
];

const appsStore = useApps();

const measurements = ref<LibraryMeasurementEntry[]>([]);
const calibrations = ref<LibraryCalibrationEntry[]>([]);
const reviewData = ref<ReviewData | null>(null);
const reviewDir = ref<string | null>(null);
const busy = ref(false);
const error = ref<string | null>(null);
const notice = ref<string | null>(null);

async function load() {
  error.value = null;
  const [mRes, cRes] = await Promise.allSettled([
    api.listLibraryMeasurements(),
    api.listLibraryCalibrations(),
  ]);
  measurements.value = mRes.status === "fulfilled" ? mRes.value : [];
  calibrations.value = cRes.status === "fulfilled" ? cRes.value : [];
}

async function importMeasurementFolder() {
  error.value = null;
  notice.value = null;
  try {
    const chosen = await openDialog({ directory: true, multiple: false });
    if (!chosen || Array.isArray(chosen)) return;
    busy.value = true;
    const entry = await api.importMeasurementDir(chosen);
    await load();
    notice.value = `Imported "${entry.label}".`;
  } catch (e) {
    error.value = errorText(e);
  } finally {
    busy.value = false;
  }
}

async function reviewMeasurement(entry: LibraryMeasurementEntry) {
  error.value = null;
  notice.value = null;
  busy.value = true;
  try {
    const [rev] = await Promise.all([api.loadReview(entry.dir), appsStore.refreshApps()]);
    reviewData.value = rev;
    reviewDir.value = entry.dir;
  } catch (e) {
    error.value = errorText(e);
  } finally {
    busy.value = false;
  }
}

async function loadMeasurementToWorkspace(entry: LibraryMeasurementEntry) {
  error.value = null;
  notice.value = null;
  try {
    const meta = await api.loadLibraryMeasurement(entry.id);
    appsStore.activeMeasurement = meta;
    notice.value = `Loaded "${entry.label}" into workspace.`;
  } catch (e) {
    error.value = errorText(e);
  }
}

async function setMeasurementRole(entry: LibraryMeasurementEntry, role: MeasurementRole) {
  error.value = null;
  try {
    const updated = await api.updateMeasurementMeta(entry.id, { role });
    measurements.value = measurements.value.map((m) => (m.id === updated.id ? updated : m));
  } catch (e) {
    error.value = errorText(e);
  }
}

async function deleteMeasurement(entry: LibraryMeasurementEntry) {
  error.value = null;
  notice.value = null;
  try {
    await api.deleteLibraryMeasurement(entry.id);
    await load();
    notice.value = `Removed "${entry.label}".`;
  } catch (e) {
    error.value = errorText(e);
  }
}

async function openInApp(appId: string) {
  error.value = null;
  try {
    await appsStore.openAppWithMeasurement(appId, reviewDir.value);
  } catch (e) {
    error.value = errorText(e);
  }
}

async function openCalibrationInUpload(entry: LibraryCalibrationEntry) {
  error.value = null;
  notice.value = null;
  busy.value = true;
  try {
    const preview = await api.inspectUploadFile(entry.path);
    appsStore.stageUploadForReview(preview);
  } catch (e) {
    error.value = errorText(e);
  } finally {
    busy.value = false;
  }
}

async function deleteCalibration(entry: LibraryCalibrationEntry) {
  error.value = null;
  notice.value = null;
  try {
    await api.deleteLibraryCalibration(entry.id);
    await load();
    notice.value = `Removed "${entry.title}".`;
  } catch (e) {
    error.value = errorText(e);
  }
}

function closeReview() {
  reviewData.value = null;
  reviewDir.value = null;
}

watch(
  () => appsStore.activeTab,
  (tab) => {
    if (tab === "library") {
      load();
    }
  },
);

onMounted(() => {
  load();
});
</script>

<template>
  <div class="library-page">
    <div v-if="reviewData" class="review-wrap">
      <div class="review-bar">
        <Button label="Back to Library" severity="secondary" size="small" @click="closeReview" />
      </div>
      <ReviewPanel
        :review="reviewData"
        :registered-apps="appsStore.measurementApps"
        :can-save="false"
        :can-back="false"
        @open-app="openInApp"
        @new-session="closeReview"
      />
    </div>

    <div v-else class="library-sections">
      <section class="card section">
        <div class="header-row">
          <div>
            <h2>Measurements</h2>
            <p class="muted subtitle">Saved room captures.</p>
          </div>
          <div class="actions">
            <Button label="Import Folder" severity="secondary" size="small" :disabled="busy" @click="importMeasurementFolder" />
            <Button label="Refresh" severity="secondary" size="small" :disabled="busy" @click="load" />
          </div>
        </div>

        <Message v-if="error" severity="error" :closable="false">{{ error }}</Message>
        <Message v-if="notice" severity="success" :closable="false">{{ notice }}</Message>

        <p v-if="!measurements.length" class="muted empty-msg">
          No saved measurements yet. Run a capture or click Import Folder.
        </p>
        <div v-else class="item-grid">
          <div v-for="m in measurements" :key="m.id" class="item-card">
            <div class="card-head">
              <strong>{{ m.label }}</strong>
              <span class="badge mono">{{ m.role }}</span>
            </div>
            <div class="muted mono meta">
              {{ m.positions.length }} pos · {{ m.channels.join(", ") }} · {{ (m.sample_rate / 1000).toFixed(0) }} kHz
            </div>
            <div v-if="m.created" class="muted mono meta">{{ m.created }}</div>
            <div class="role-row">
              <select
                class="role-select"
                :value="m.role"
                aria-label="Measurement role"
                @change="setMeasurementRole(m, ($event.target as HTMLSelectElement).value as MeasurementRole)"
              >
                <option v-for="opt in ROLE_OPTIONS" :key="opt.value" :value="opt.value">{{ opt.label }}</option>
              </select>
            </div>
            <div class="actions">
              <Button label="Review" size="small" :disabled="busy" @click="reviewMeasurement(m)" />
              <Button label="Load to Workspace" severity="secondary" size="small" :disabled="busy" @click="loadMeasurementToWorkspace(m)" />
              <Button label="Remove" severity="danger" text size="small" :disabled="busy" @click="deleteMeasurement(m)" />
            </div>
          </div>
        </div>
      </section>

      <section class="card section">
        <div class="header-row">
          <div>
            <h3>Calibrations</h3>
            <p class="muted subtitle">Saved filter packages.</p>
          </div>
        </div>

        <p v-if="!calibrations.length" class="muted empty-msg">
          No saved calibrations yet.
        </p>
        <div v-else class="item-grid">
          <div v-for="c in calibrations" :key="c.id" class="item-card">
            <div class="card-head">
              <strong>{{ c.title }}</strong>
              <span class="badge mono">{{ c.target }}</span>
            </div>
            <div class="muted mono meta">{{ c.channels.join(", ") }}</div>
            <div v-if="c.created" class="muted mono meta">{{ c.created }}</div>
            <div class="actions">
              <Button label="Open in Upload" size="small" :disabled="busy" @click="openCalibrationInUpload(c)" />
              <Button label="Remove" severity="danger" text size="small" :disabled="busy" @click="deleteCalibration(c)" />
            </div>
          </div>
        </div>
      </section>
    </div>
  </div>
</template>

<style scoped>
.library-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.library-sections {
  display: grid;
  gap: 14px;
}
.review-wrap {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.review-bar {
  display: flex;
  align-items: center;
  gap: 8px;
}
.header-row {
  display: flex;
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px;
  flex-wrap: wrap;
}
.subtitle {
  margin: 4px 0 0;
  font-size: 0.88rem;
}
.empty-msg {
  margin: 0;
  font-size: 0.86rem;
}
.item-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(290px, 1fr));
  gap: 12px;
}
.item-card {
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  border-radius: 10px;
  padding: 14px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.card-head {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
}
.badge {
  font-size: 0.72rem;
  padding: 2px 7px;
  border-radius: 999px;
  border: 1px solid var(--imp-border-hi);
  color: var(--imp-gold-hi);
  flex-shrink: 0;
}
.meta {
  font-size: 0.75rem;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.role-row {
  display: flex;
  align-items: center;
  gap: 8px;
}
.role-select {
  background: var(--imp-surface);
  color: var(--imp-text);
  border: 1px solid var(--imp-border);
  border-radius: 6px;
  padding: 4px 8px;
  font-size: 0.78rem;
}
.actions {
  margin-top: auto;
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
}
</style>
