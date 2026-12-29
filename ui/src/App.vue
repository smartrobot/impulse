<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from "vue";
import Tabs from "primevue/tabs";
import TabList from "primevue/tablist";
import Tab from "primevue/tab";
import TabPanels from "primevue/tabpanels";
import TabPanel from "primevue/tabpanel";
import Dialog from "./dialog/Dialog.vue";
import ImpulseLogo from "./components/ImpulseLogo.vue";
import SplashScreen from "./components/SplashScreen.vue";
import UpdateModal from "./components/UpdateModal.vue";
import MeasureTab from "./measure/MeasureTab.vue";
import LibraryTab from "./library/LibraryTab.vue";
import UploadTab from "./upload/UploadTab.vue";
import AppsTab from "./apps/AppsTab.vue";
import { api, onUploadStaged, type AppEntry, type SelfUpdateInfo } from "./api";
import { attachAppBridge, notifyMeasurementLoaded } from "./apps/bridge";
import { useApps } from "./stores/apps";
import { simState } from "./previewMock";
import type { UnlistenFn } from "@tauri-apps/api/event";

// One tab per top-level area: Measure, Library, Upload, and Apps.
const tabs = [
  { id: "measure", label: "Measure" },
  { id: "library", label: "Library" },
  { id: "upload", label: "Upload" },
  { id: "apps", label: "Apps" },
] as const;
const appsStore = useApps();

// Popped-out native Tauri window mode (`index.html?runApp=<id>`): render full-bleed
// with the audited Tauri IPC bridge instead of the main tabbed shell.
const runAppId = new URLSearchParams(window.location.search).get("runApp");
const standaloneApp = ref<AppEntry | null>(null);
const standaloneFrame = ref<HTMLIFrameElement | null>(null);
let detachStandaloneBridge: (() => void) | null = null;
let unlistenUploadStaged: UnlistenFn | null = null;

const SKIP_VERSION_KEY = "impulse.skippedUpdateVersion";
const updateInfo = ref<SelfUpdateInfo | null>(null);
const updateModalOpen = ref(false);
const checkingSelfUpdate = ref(false);
const upToDateNotice = ref(false);
let upToDateTimer: ReturnType<typeof setTimeout> | null = null;

function readSkippedVersion(): string | null {
  try {
    return localStorage.getItem(SKIP_VERSION_KEY);
  } catch {
    return null;
  }
}

async function checkForAppUpdate(manual = false) {
  if (checkingSelfUpdate.value) return;
  checkingSelfUpdate.value = true;
  upToDateNotice.value = false;
  try {
    const info = await api.checkImpulseUpdate();
    updateInfo.value = info;
    if (info.update_available) {
      const skipped = readSkippedVersion();
      if (manual || !info.latest_version || info.latest_version !== skipped) {
        updateModalOpen.value = true;
      }
    } else if (manual) {
      upToDateNotice.value = true;
      if (upToDateTimer) clearTimeout(upToDateTimer);
      upToDateTimer = setTimeout(() => {
        upToDateNotice.value = false;
      }, 3000);
    }
  } catch {
    // Offline or rate-limited: stay quiet on background check.
  } finally {
    checkingSelfUpdate.value = false;
  }
}

function handleVersionPillClick() {
  if (updateInfo.value?.update_available) {
    updateModalOpen.value = true;
    return;
  }
  void checkForAppUpdate(true);
}

function handleSkipVersion(version: string) {
  try {
    localStorage.setItem(SKIP_VERSION_KEY, version);
  } catch {
    // Ignore storage errors
  }
  updateModalOpen.value = false;
}

onMounted(async () => {
  if (runAppId) {
    detachStandaloneBridge = attachAppBridge(
      () => standaloneFrame.value,
      () => standaloneApp.value?.id ?? null,
    );
    const apps = await api.listApps();
    standaloneApp.value = apps.find((a) => a.id === runAppId) ?? null;
    return;
  }
  unlistenUploadStaged = await onUploadStaged((preview) => {
    appsStore.stageUploadForReview(preview);
  });
  void checkForAppUpdate(false);
});

async function onStandaloneFrameLoad() {
  if (!standaloneApp.value) return;
  try {
    const current = (await api.appBridgeCall(
      standaloneApp.value.id,
      "measurements",
      "current",
      {},
    )) as import("./api").ActiveMeasurementMeta | null;
    if (current) {
      notifyMeasurementLoaded(standaloneFrame.value, current);
    }
  } catch {
    // App may not hold `measurements` permission yet; ignore silently.
  }
}

onBeforeUnmount(() => {
  detachStandaloneBridge?.();
  detachStandaloneBridge = null;
  unlistenUploadStaged?.();
  unlistenUploadStaged = null;
  if (upToDateTimer) clearTimeout(upToDateTimer);
});
</script>

<template>
  <div v-if="runAppId" class="standalone-app">
    <iframe
      v-if="standaloneApp"
      ref="standaloneFrame"
      class="standalone-frame"
      sandbox="allow-scripts allow-same-origin allow-downloads allow-forms allow-modals"
      :src="standaloneApp.url"
      :title="standaloneApp.name"
      @load="onStandaloneFrameLoad"
    />
    <Dialog />
  </div>
  <div v-else class="app">
    <SplashScreen />
    <header class="brand-bar">
      <div class="brand-left">
        <ImpulseLogo :size="30" />
        <div class="brand-text">
          <span class="wordmark">IMPULSE</span>
          <span class="subtitle">Room Acoustics &amp; Calibration</span>
        </div>
      </div>

      <div class="brand-right">
        <div v-if="simState.enabled" class="sim-bar" data-testid="sim-bar">
          <span class="sim-pill">SIMULATOR</span>
          <label class="sim-ctl">
            <input v-model="simState.fastMode" type="checkbox" />
            Fast sweeps
          </label>
          <label class="sim-ctl">
            Fault:
            <select v-model="simState.fault" class="sim-select">
              <option value="none">None (clean)</option>
              <option value="clip">Mic clip warning</option>
              <option value="kodi_unreachable">Kodi unreachable</option>
              <option value="restore_warn">AVR restore warning</option>
            </select>
          </label>
        </div>

        <button
          type="button"
          class="version-pill mono"
          :class="{ 'has-update': updateInfo?.update_available }"
          data-testid="version-pill"
          :disabled="checkingSelfUpdate"
          :title="updateInfo?.update_available ? 'Click to download update' : 'Click to check for updates'"
          @click="handleVersionPillClick"
        >
          <template v-if="checkingSelfUpdate">Checking…</template>
          <template v-else-if="updateInfo?.update_available">Update v{{ updateInfo.latest_version }}</template>
          <template v-else-if="upToDateNotice">Up to date</template>
          <template v-else-if="updateInfo?.current_version">v{{ updateInfo.current_version }}</template>
          <template v-else>Check updates</template>
        </button>
      </div>
    </header>

    <Tabs v-model:value="appsStore.activeTab" class="main-tabs">
      <TabList>
        <Tab v-for="t in tabs" :key="t.id" :value="t.id">{{ t.label }}</Tab>
      </TabList>
      <TabPanels>
        <TabPanel value="measure"><MeasureTab /></TabPanel>
        <TabPanel value="library"><LibraryTab /></TabPanel>
        <TabPanel value="upload"><UploadTab /></TabPanel>
        <TabPanel value="apps"><AppsTab /></TabPanel>
      </TabPanels>
    </Tabs>
    <Dialog />
    <UpdateModal
      :visible="updateModalOpen"
      :info="updateInfo"
      @close="updateModalOpen = false"
      @skip="handleSkipVersion"
    />
  </div>
</template>

<style scoped>
.brand-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 20px;
  border-bottom: 1px solid var(--imp-border);
  background: rgba(10, 10, 11, 0.92);
  flex-wrap: wrap;
}
.brand-left {
  display: flex;
  align-items: center;
  gap: 10px;
}
.brand-text {
  display: flex;
  align-items: baseline;
  gap: 10px;
}
.wordmark {
  font-size: 1.02rem;
  font-weight: 700;
  letter-spacing: 0.22em;
  background: linear-gradient(90deg, #ffffff 0%, #d4d4dc 52%, #8c8c98 100%);
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
}
.subtitle {
  font-size: 0.78rem;
  color: var(--imp-muted);
}
.brand-right {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}
.version-pill {
  font-size: 0.74rem;
  padding: 4px 10px;
  border-radius: 999px;
  border: 1px solid var(--imp-border);
  background: var(--imp-surface-2);
  color: var(--imp-muted);
  cursor: pointer;
  transition: border-color 0.15s ease, color 0.15s ease, background 0.15s ease;
}
.version-pill:hover {
  border-color: var(--imp-border-hi);
  color: var(--imp-text);
}
.version-pill.has-update {
  border-color: rgba(242, 169, 44, 0.6);
  background: rgba(242, 169, 44, 0.14);
  color: var(--imp-gold-hi);
  font-weight: 600;
}
.sim-bar {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 4px 10px;
  border-radius: 999px;
  background: rgba(59, 140, 230, 0.10);
  border: 1px solid rgba(59, 140, 230, 0.35);
  font-size: 0.76rem;
}
.sim-pill {
  font-weight: 700;
  letter-spacing: 0.08em;
  color: var(--imp-blue-hi);
}
.sim-ctl {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  color: var(--imp-text);
}
.sim-select {
  background: var(--imp-surface-2);
  color: var(--imp-text);
  border: 1px solid var(--imp-border);
  border-radius: 6px;
  padding: 2px 6px;
  font-size: 0.75rem;
}
.main-tabs {
  flex: 1;
  display: flex;
  flex-direction: column;
}
.main-tabs :deep(.p-tablist),
.main-tabs :deep(.p-tabpanels) {
  background: transparent;
}
.main-tabs :deep(.p-tabpanels) {
  flex: 1;
}
.standalone-app {
  width: 100vw;
  height: 100vh;
  margin: 0;
  padding: 0;
  display: flex;
}
.standalone-frame {
  width: 100%;
  height: 100%;
  border: 0;
  background: #0f131a;
}
</style>
