<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from "vue";
import Button from "primevue/button";
import InputText from "primevue/inputtext";
import Message from "primevue/message";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  api,
  errorText,
  type AppEntry,
  type AppPermission,
  type AppUpdateInfo,
  type LibraryMeasurementEntry,
  type MeasurementRole,
} from "../api";
import { attachAppBridge, notifyMeasurementLoaded } from "./bridge";
import { useApps } from "../stores/apps";

const PERMISSION_OPTIONS: { key: AppPermission; label: string }[] = [
  { key: "measurements", label: "Measurements" },
  { key: "files", label: "Files" },
  { key: "avr:read", label: "AVR Read" },
  { key: "avr:write", label: "AVR Write" },
];

const ROLE_OPTIONS: { value: MeasurementRole; label: string }[] = [
  { value: "raw", label: "Raw (Pre-EQ)" },
  { value: "validation", label: "Validation (Post-EQ)" },
  { value: "reference", label: "Reference" },
  { value: "custom", label: "Custom" },
  { value: "unknown", label: "Unclassified" },
];

const appsStore = useApps();

const apps = ref<AppEntry[]>([]);
const updatesById = ref<Record<string, AppUpdateInfo>>({});
const checkingUpdates = ref(false);
const libraryMeasurements = ref<LibraryMeasurementEntry[]>([]);
const activeApp = ref<AppEntry | null>(null);
const frameRef = ref<HTMLIFrameElement | null>(null);
const iframeKey = ref(0);

const urlInput = ref("");
const nameInput = ref("");
const busy = ref(false);
const error = ref<string | null>(null);
const notice = ref<string | null>(null);
let detachBridge: (() => void) | null = null;

async function loadLibrary() {
  try {
    libraryMeasurements.value = await api.listLibraryMeasurements();
  } catch {
    libraryMeasurements.value = [];
  }
}

async function load() {
  error.value = null;
  try {
    apps.value = await api.listApps();
  } catch (e) {
    error.value = errorText(e);
  }
  await loadLibrary();
}

async function importMeasurementFolder() {
  error.value = null;
  notice.value = null;
  try {
    const chosen = await openDialog({ directory: true, multiple: false });
    if (!chosen || Array.isArray(chosen)) return;
    busy.value = true;
    const entry = await api.importMeasurementDir(chosen);
    await loadLibrary();
    notice.value = `Imported measurement "${entry.label}" into library.`;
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
    if (frameRef.value) {
      notifyMeasurementLoaded(frameRef.value, meta);
    }
    notice.value = `Loaded "${entry.label}" (${entry.role}) into workspace.`;
  } catch (e) {
    error.value = errorText(e);
  }
}

async function setMeasurementRole(entry: LibraryMeasurementEntry, role: MeasurementRole) {
  error.value = null;
  try {
    const updated = await api.updateMeasurementMeta(entry.id, { role });
    libraryMeasurements.value = libraryMeasurements.value.map((m) => (m.id === updated.id ? updated : m));
  } catch (e) {
    error.value = errorText(e);
  }
}

async function deleteLibraryMeasurement(entry: LibraryMeasurementEntry) {
  error.value = null;
  notice.value = null;
  try {
    await api.deleteLibraryMeasurement(entry.id);
    await loadLibrary();
    notice.value = `Removed measurement "${entry.label}".`;
  } catch (e) {
    error.value = errorText(e);
  }
}

function isRemoteInstallTarget(raw: string): boolean {
  if (/^(https?:\/\/|gh:|github:|gl:|gitlab:|cb:|codeberg:)/i.test(raw)) return true;
  // Plain `owner/repo` shorthand (not starting with `/`, `.`, `~`, or Windows drive letter)
  if (!raw.startsWith("/") && !raw.startsWith(".") && !raw.startsWith("~") && !/^[a-zA-Z]:[\\/]/.test(raw)) {
    const parts = raw.replace(/\/+$/, "").split("/");
    if (parts.length === 2 && !parts[0].includes(".") && !parts[0].includes(":")) return true;
  }
  return false;
}

async function installUrl() {
  const raw = urlInput.value.trim();
  if (!raw) return;
  busy.value = true;
  error.value = null;
  notice.value = null;
  try {
    const customName = nameInput.value.trim() || null;
    let installed: AppEntry;
    let verb = "Installed";
    if (isRemoteInstallTarget(raw)) {
      installed = await api.installAppUrl(raw, customName);
    } else {
      const localPath = raw.replace(/^file:\/\//i, "");
      if (/\.(html?|zip)$/i.test(localPath)) {
        installed = await api.installAppPath(localPath, customName);
      } else {
        installed = await api.linkAppDir(localPath, customName);
        verb = "Linked";
      }
    }
    urlInput.value = "";
    nameInput.value = "";
    apps.value = await api.listApps();
    activeApp.value = installed;
    iframeKey.value += 1;
    notice.value = `${verb} "${installed.name}"${installed.version ? ` v${installed.version}` : ""}.`;
  } catch (e) {
    error.value = errorText(e);
  } finally {
    busy.value = false;
  }
}

async function installLocalFile() {
  error.value = null;
  notice.value = null;
  try {
    const chosen = await openDialog({
      multiple: false,
      filters: [{ name: "HTML App or Zip Bundle", extensions: ["html", "htm", "zip"] }],
    });
    if (!chosen || Array.isArray(chosen)) return;
    busy.value = true;
    const installed = await api.installAppPath(chosen, nameInput.value.trim() || null);
    nameInput.value = "";
    apps.value = await api.listApps();
    activeApp.value = installed;
    iframeKey.value += 1;
    notice.value = `Installed "${installed.name}" from local file.`;
  } catch (e) {
    error.value = errorText(e);
  } finally {
    busy.value = false;
  }
}

async function linkLocalFolder() {
  error.value = null;
  notice.value = null;
  try {
    const chosen = await openDialog({ directory: true, multiple: false });
    if (!chosen || Array.isArray(chosen)) return;
    busy.value = true;
    const linked = await api.linkAppDir(chosen, nameInput.value.trim() || null);
    nameInput.value = "";
    apps.value = await api.listApps();
    activeApp.value = linked;
    iframeKey.value += 1;
    notice.value = `Linked "${linked.name}" (edits are live on Reload).`;
  } catch (e) {
    error.value = errorText(e);
  } finally {
    busy.value = false;
  }
}

async function checkUpdates() {
  checkingUpdates.value = true;
  error.value = null;
  notice.value = null;
  try {
    const infos = await api.checkAppUpdates();
    const map: Record<string, AppUpdateInfo> = {};
    let avail = 0;
    for (const info of infos) {
      map[info.id] = info;
      if (info.update_available) avail += 1;
    }
    updatesById.value = map;
    notice.value =
      avail > 0
        ? `${avail} app update${avail === 1 ? "" : "s"} available.`
        : infos.length > 0
          ? "All remote apps are up to date."
          : "No remote apps to check.";
  } catch (e) {
    error.value = errorText(e);
  } finally {
    checkingUpdates.value = false;
  }
}

async function refreshApp(app: AppEntry) {
  busy.value = true;
  error.value = null;
  notice.value = null;
  try {
    const updated = await api.refreshApp(app.id);
    apps.value = await api.listApps();
    const nextMap = { ...updatesById.value };
    delete nextMap[app.id];
    updatesById.value = nextMap;
    if (activeApp.value?.id === updated.id) {
      activeApp.value = updated;
      iframeKey.value += 1;
    }
    const newlyRequested = (updated.requested_permissions ?? []).filter(
      (p) => p !== "dsp" && !(updated.granted_permissions ?? []).includes(p),
    );
    notice.value = newlyRequested.length
      ? `Updated "${updated.name}"${updated.version ? ` to v${updated.version}` : ""}. New requested permissions (${newlyRequested.join(", ")}) require your approval.`
      : `Updated "${updated.name}"${updated.version ? ` to v${updated.version}` : ""}.`;
  } catch (e) {
    error.value = errorText(e);
  } finally {
    busy.value = false;
  }
}

async function removeApp(app: AppEntry) {
  busy.value = true;
  error.value = null;
  notice.value = null;
  try {
    await api.removeApp(app.id);
    if (activeApp.value?.id === app.id) activeApp.value = null;
    apps.value = await api.listApps();
    notice.value = `Removed "${app.name}".`;
  } catch (e) {
    error.value = errorText(e);
  } finally {
    busy.value = false;
  }
}

function openInline(app: AppEntry) {
  activeApp.value = app;
  iframeKey.value += 1;
}

async function popOut(app: AppEntry) {
  error.value = null;
  try {
    await api.openAppWindow(app.id);
  } catch (e) {
    error.value = errorText(e);
  }
}

function onFrameLoad() {
  if (appsStore.activeMeasurement) {
    notifyMeasurementLoaded(frameRef.value, appsStore.activeMeasurement);
  }
}

async function consumeLaunchRequest() {
  const req = appsStore.launchRequest;
  if (!req) return;
  if (!apps.value.length) await load();
  const target = apps.value.find((a) => a.id === req.appId);
  if (target) {
    openInline(target);
  }
  appsStore.clearLaunch();
}

watch(() => appsStore.launchRequest, () => {
  consumeLaunchRequest();
});

async function togglePermission(app: AppEntry, perm: AppPermission) {
  const current = new Set<AppPermission>(app.granted_permissions ?? ["dsp"]);
  if (current.has(perm)) current.delete(perm);
  else current.add(perm);
  error.value = null;
  try {
    const updated = await api.setAppPermissions(app.id, Array.from(current));
    apps.value = apps.value.map((a) => (a.id === updated.id ? updated : a));
  } catch (e) {
    error.value = errorText(e);
  }
}

onMounted(async () => {
  detachBridge = attachAppBridge(
    () => frameRef.value,
    () => activeApp.value?.id ?? null,
    {
      onPermissionsChanged(updated) {
        apps.value = apps.value.map((a) => (a.id === updated.id ? updated : a));
        if (activeApp.value?.id === updated.id) activeApp.value = updated;
      },
    },
  );
  await load();
  await consumeLaunchRequest();
});

onBeforeUnmount(() => {
  detachBridge?.();
  detachBridge = null;
});
</script>

<template>
  <div class="apps-page">
    <div v-if="activeApp" class="runner-bar">
      <div class="runner-title">
        <Button label="Back to Apps" severity="secondary" size="small" @click="activeApp = null" />
        <strong>{{ activeApp.name }}</strong>
        <span v-if="appsStore.activeMeasurement" class="measurement-pill mono">
          Loaded: {{ appsStore.activeMeasurement.title }}
          <template v-if="appsStore.activeMeasurement.role && appsStore.activeMeasurement.role !== 'unknown'">
            · {{ appsStore.activeMeasurement.role }}
          </template>
          ({{ appsStore.activeMeasurement.positions.length }} pts · {{ appsStore.activeMeasurement.channels.length }} ch)
        </span>
      </div>
      <div class="runner-actions">
        <Button label="Reload" severity="secondary" size="small" @click="iframeKey += 1" />
        <Button label="Pop Out Window" severity="secondary" size="small" @click="popOut(activeApp)" />
      </div>
    </div>

    <iframe
      v-if="activeApp"
      ref="frameRef"
      :key="iframeKey"
      class="app-frame"
      sandbox="allow-scripts allow-same-origin allow-downloads allow-forms allow-modals"
      :src="activeApp.url"
      :title="activeApp.name"
      @load="onFrameLoad"
    />

    <div v-else class="apps-manager">
      <section class="card section">
        <div class="header-row">
          <div>
            <h2>Apps</h2>
            <p class="muted subtitle">
              Install from GitHub, GitLab, Forgejo / Gitea / Codeberg, a release URL, or a local file or folder.
            </p>
          </div>
        </div>

        <form class="install-form" @submit.prevent="installUrl">
          <InputText
            v-model="urlInput"
            placeholder="Repo (owner/repo, GitHub/GitLab/Forgejo URL), release URL, or local path"
            class="url-input"
            :disabled="busy"
          />
          <InputText
            v-model="nameInput"
            placeholder="Optional name"
            class="name-input"
            :disabled="busy"
          />
          <Button type="submit" label="Install" :loading="busy" :disabled="!urlInput.trim()" />
          <Button
            type="button"
            label="Import File"
            severity="secondary"
            :disabled="busy"
            @click="installLocalFile"
          />
          <Button
            type="button"
            label="Link Folder"
            severity="secondary"
            :disabled="busy"
            @click="linkLocalFolder"
          />
        </form>

        <Message v-if="error" severity="error" :closable="false">{{ error }}</Message>
        <Message v-if="notice" severity="success" :closable="false">{{ notice }}</Message>
      </section>

      <section class="card section">
        <div class="header-row">
          <h3>Installed Apps</h3>
          <Button
            v-if="apps.some((a) => a.source || a.source_url)"
            label="Check for Updates"
            severity="secondary"
            size="small"
            :loading="checkingUpdates"
            :disabled="busy"
            @click="checkUpdates"
          />
        </div>
        <p v-if="!apps.length" class="muted app-desc">
          No apps installed yet. Paste a repository URL, import a bundle, or link a local folder above.
        </p>
        <div v-else class="app-grid">
          <div v-for="app in apps" :key="app.id" class="app-card">
            <div class="app-card-head">
              <strong>{{ app.name }}</strong>
              <div class="tag-group">
                <span v-if="app.version" class="kind-tag mono">v{{ app.version.replace(/^v/i, "") }}</span>
                <span class="kind-tag mono">{{ app.source?.forge ?? app.kind }}</span>
              </div>
            </div>
            <p v-if="app.description" class="muted app-desc">{{ app.description }}</p>
            <div v-if="app.source?.repo" class="muted mono app-meta" :title="app.source.url">
              {{ app.source.repo }}
            </div>
            <div v-else-if="app.source_url" class="muted mono app-meta" :title="app.source_url">
              {{ app.source_url }}
            </div>
            <div v-if="app.linked_path" class="muted mono app-meta" :title="app.linked_path">
              linked: {{ app.linked_path }}
            </div>
            <div
              v-if="updatesById[app.id]?.update_available && !updatesById[app.id]?.compatible"
              class="muted app-desc"
            >
              Update v{{ updatesById[app.id]?.latest_version }} incompatible:
              {{ updatesById[app.id]?.incompatibility_reason }}
            </div>
            <div class="perm-row">
              <button
                v-for="opt in PERMISSION_OPTIONS"
                :key="opt.key"
                type="button"
                class="perm-chip"
                :class="{
                  granted: (app.granted_permissions ?? []).includes(opt.key),
                  requested: (app.requested_permissions ?? []).includes(opt.key),
                }"
                :title="(app.requested_permissions ?? []).includes(opt.key) ? 'Requested by app manifest' : 'Click to toggle permission'"
                @click="togglePermission(app, opt.key)"
              >
                {{ opt.label }}
              </button>
            </div>
            <div class="app-actions">
              <Button label="Open" size="small" @click="openInline(app)" />
              <Button label="Pop Out" severity="secondary" size="small" @click="popOut(app)" />
              <Button
                v-if="updatesById[app.id]?.update_available && updatesById[app.id]?.compatible"
                :label="`Update to v${updatesById[app.id]?.latest_version}`"
                size="small"
                :disabled="busy"
                @click="refreshApp(app)"
              />
              <Button
                v-else-if="app.source || app.source_url"
                label="Update"
                severity="secondary"
                size="small"
                :disabled="busy"
                @click="refreshApp(app)"
              />
              <Button
                label="Remove"
                severity="danger"
                text
                size="small"
                :disabled="busy"
                @click="removeApp(app)"
              />
            </div>
          </div>
        </div>
      </section>

      <section class="card section">
        <div class="header-row">
          <div>
            <h3>Measurement Library</h3>
            <p class="muted subtitle">
              Captures are automatically saved here and available to apps with the Measurements permission.
            </p>
          </div>
          <div class="app-actions">
            <Button label="Import Folder" severity="secondary" size="small" :disabled="busy" @click="importMeasurementFolder" />
            <Button label="Refresh" severity="secondary" size="small" :disabled="busy" @click="loadLibrary" />
          </div>
        </div>

        <p v-if="!libraryMeasurements.length" class="muted app-desc">
          No saved measurements in the library yet. Run a capture or click Import Folder.
        </p>
        <div v-else class="app-grid">
          <div v-for="m in libraryMeasurements" :key="m.id" class="app-card">
            <div class="app-card-head">
              <strong>{{ m.label }}</strong>
              <span class="kind-tag mono">{{ m.role }}</span>
            </div>
            <div class="muted mono app-meta">
              {{ m.positions.length }} pos · {{ m.channels.join(", ") }} · {{ (m.sample_rate / 1000).toFixed(0) }} kHz
            </div>
            <div v-if="m.created" class="muted mono app-meta">{{ m.created }}</div>
            <div class="library-controls">
              <select
                class="role-select"
                :value="m.role"
                aria-label="Measurement role"
                @change="setMeasurementRole(m, ($event.target as HTMLSelectElement).value as MeasurementRole)"
              >
                <option v-for="opt in ROLE_OPTIONS" :key="opt.value" :value="opt.value">{{ opt.label }}</option>
              </select>
            </div>
            <div class="app-actions">
              <Button label="Load to Workspace" size="small" @click="loadMeasurementToWorkspace(m)" />
              <Button label="Remove" severity="danger" text size="small" @click="deleteLibraryMeasurement(m)" />
            </div>
          </div>
        </div>
      </section>
    </div>
  </div>
</template>

<style scoped>
.apps-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  min-height: calc(100vh - 96px);
}
.apps-manager {
  display: grid;
  gap: 14px;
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
.endpoint-pill {
  font-size: 0.8rem;
  padding: 5px 10px;
  border-radius: 999px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  color: var(--imp-blue-hi);
}
.install-form {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
}
.url-input {
  flex: 2 1 300px;
}
.name-input {
  flex: 1 1 140px;
}
.app-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(290px, 1fr));
  gap: 12px;
}
.app-card {
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  border-radius: 10px;
  padding: 14px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.app-card-head {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
}
.tag-group {
  display: flex;
  align-items: center;
  gap: 5px;
  flex-shrink: 0;
}
.kind-tag {
  font-size: 0.72rem;
  padding: 2px 7px;
  border-radius: 999px;
  border: 1px solid var(--imp-border-hi);
  color: var(--imp-gold-hi);
}
.app-desc {
  margin: 0;
  font-size: 0.84rem;
  line-height: 1.4;
}
.app-meta {
  font-size: 0.75rem;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.app-actions {
  margin-top: auto;
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
}
.perm-row {
  display: flex;
  gap: 5px;
  flex-wrap: wrap;
}
.perm-chip {
  font-size: 0.72rem;
  padding: 2px 8px;
  border-radius: 999px;
  border: 1px solid var(--imp-border);
  background: transparent;
  color: var(--imp-muted);
  cursor: pointer;
}
.perm-chip.requested {
  border-style: dashed;
  border-color: var(--imp-gold);
}
.perm-chip.granted {
  background: rgba(59, 140, 230, 0.16);
  border-style: solid;
  border-color: var(--imp-blue);
  color: var(--imp-blue-hi);
}
.runner-bar {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 10px;
  padding: 8px 12px;
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  border-radius: 10px;
  flex-wrap: wrap;
}
.runner-title,
.runner-actions {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}
.measurement-pill {
  font-size: 0.74rem;
  color: var(--imp-gold-hi);
  background: rgba(242, 169, 44, 0.12);
  border: 1px solid rgba(242, 169, 44, 0.35);
  padding: 2px 8px;
  border-radius: 999px;
}
.runner-url {
  font-size: 0.78rem;
}
.app-frame {
  width: 100%;
  flex: 1 1 auto;
  min-height: 620px;
  border: 1px solid var(--imp-border);
  border-radius: 10px;
  background: #0f131a;
}
.library-controls {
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
</style>
