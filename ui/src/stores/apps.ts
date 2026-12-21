// Shared state between Measure/Review and the Apps toolkit tab:
// registered apps that accept a measurement_set, active tab, and workspace handoff.
import { defineStore } from "pinia";
import { computed, ref } from "vue";
import { api, type ActiveMeasurementMeta, type AppEntry, type UploadPackagePreview } from "../api";

export const useApps = defineStore("apps", () => {
  const activeTab = ref<"measure" | "library" | "upload" | "apps">("measure");
  const apps = ref<AppEntry[]>([]);
  const activeMeasurement = ref<ActiveMeasurementMeta | null>(null);
  const launchRequest = ref<{ appId: string; nonce: number } | null>(null);
  const stagedUpload = ref<{ preview: UploadPackagePreview; nonce: number } | null>(null);
  const postEqVerifyNonce = ref(0);

  function requestPostEqVerify() {
    postEqVerifyNonce.value++;
    activeTab.value = "measure";
  }

  function stageUploadForReview(preview: UploadPackagePreview) {
    stagedUpload.value = { preview, nonce: Date.now() };
    activeTab.value = "upload";
  }

  function clearStagedUpload() {
    stagedUpload.value = null;
  }

  const measurementApps = computed(() =>
    apps.value.filter((a) => Array.isArray(a.accepts) && a.accepts.includes("measurement_set")),
  );

  async function refreshApps() {
    try {
      apps.value = await api.listApps();
    } catch {
      apps.value = [];
    }
  }

  async function openAppWithMeasurement(appId: string, loadedDir: string | null = null) {
    activeMeasurement.value = loadedDir
      ? await api.loadDirToWorkspace(loadedDir)
      : await api.loadSessionToWorkspace();
    activeTab.value = "apps";
    launchRequest.value = { appId, nonce: Date.now() };
  }

  function clearLaunch() {
    launchRequest.value = null;
  }

  return {
    activeTab,
    apps,
    measurementApps,
    activeMeasurement,
    launchRequest,
    stagedUpload,
    postEqVerifyNonce,
    refreshApps,
    openAppWithMeasurement,
    stageUploadForReview,
    clearStagedUpload,
    requestPostEqVerify,
    clearLaunch,
  };
});
