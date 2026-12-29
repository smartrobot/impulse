<script setup lang="ts">
import PDialog from "primevue/dialog";
import Button from "primevue/button";
import { api, type SelfUpdateInfo } from "../api";

const props = defineProps<{
  visible: boolean;
  info: SelfUpdateInfo | null;
}>();

const emit = defineEmits<{
  close: [];
  skip: [version: string];
}>();

async function openUrl(url: string | null | undefined) {
  if (!url) return;
  try {
    await api.openExternalUrl(url);
  } catch {
    window.open(url, "_blank", "noopener,noreferrer");
  }
}

function downloadUpdate() {
  const url = props.info?.download_url ?? props.info?.release_url;
  void openUrl(url);
  emit("close");
}

function openReleasePage() {
  void openUrl(props.info?.release_url);
}

function skipVersion() {
  if (props.info?.latest_version) {
    emit("skip", props.info.latest_version);
  } else {
    emit("close");
  }
}
</script>

<template>
  <PDialog
    :visible="visible && !!info"
    modal
    :closable="true"
    header="Update Available"
    append-to="self"
    :style="{ width: '34rem', maxWidth: '94vw' }"
    @update:visible="(v) => { if (!v) emit('close'); }"
  >
    <div v-if="info" class="update-body">
      <div class="version-row">
        <span class="ver-badge mono">v{{ info.current_version }}</span>
        <span class="arrow">→</span>
        <span class="ver-badge ver-new mono">v{{ info.latest_version }}</span>
        <span v-if="info.asset_name" class="asset-name mono">{{ info.asset_name }}</span>
      </div>

      <p class="lead">A newer version of Impulse is ready to download.</p>

      <pre v-if="info.release_notes" class="notes">{{ info.release_notes }}</pre>
    </div>

    <template #footer>
      <div class="footer-row">
        <Button
          label="Skip This Version"
          severity="secondary"
          text
          size="small"
          data-testid="update-skip"
          @click="skipVersion"
        />
        <div class="footer-actions">
          <Button
            v-if="info?.release_url && info?.download_url && info.release_url !== info.download_url"
            label="Release Notes"
            severity="secondary"
            text
            size="small"
            data-testid="update-notes"
            @click="openReleasePage"
          />
          <Button
            label="Later"
            severity="secondary"
            size="small"
            data-testid="update-later"
            @click="emit('close')"
          />
          <Button
            :label="info?.asset_name ? 'Download' : 'View Release'"
            size="small"
            data-testid="update-download"
            @click="downloadUpdate"
          />
        </div>
      </div>
    </template>
  </PDialog>
</template>

<style scoped>
.update-body {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.version-row {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.ver-badge {
  font-size: 0.8rem;
  padding: 2px 8px;
  border-radius: 999px;
  border: 1px solid var(--imp-border);
  background: var(--imp-surface-2);
  color: var(--imp-muted);
}
.ver-new {
  border-color: rgba(242, 169, 44, 0.55);
  background: rgba(242, 169, 44, 0.14);
  color: var(--imp-gold-hi);
  font-weight: 600;
}
.arrow {
  color: var(--imp-muted);
}
.asset-name {
  font-size: 0.74rem;
  color: var(--imp-muted);
}
.lead {
  margin: 0;
  font-size: 0.9rem;
}
.notes {
  margin: 0;
  padding: 10px 12px;
  max-height: 200px;
  overflow: auto;
  white-space: pre-wrap;
  font-family: inherit;
  font-size: 0.82rem;
  line-height: 1.45;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  border-radius: 8px;
  color: var(--imp-text);
}
.footer-row {
  width: 100%;
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.footer-actions {
  display: flex;
  align-items: center;
  gap: 6px;
}
</style>
