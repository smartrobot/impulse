<script setup lang="ts">
// Extra formats written alongside the native measurement set (manifest.json + ir/).
import { open } from "@tauri-apps/plugin-dialog";
import Checkbox from "primevue/checkbox";
import Button from "primevue/button";
import type { Exports } from "../api";

const exports = defineModel<Exports>({ required: true });

async function pickTemplate() {
  const path = await open({
    multiple: false,
    directory: false,
    title: "Select .ady template",
    filters: [{ name: "Audyssey", extensions: ["ady"] }],
  });
  return typeof path === "string" ? path : null;
}

async function toggleAdy(on: boolean) {
  exports.value.ady_template = on ? await pickTemplate() : null;
}

function fileName(path: string): string {
  return path.split(/[\\/]/).pop() || path;
}
</script>

<template>
  <section class="export-box">
    <div class="export-head">
      <h3>Export Formats</h3>
      <span class="always-pill mono">Always writes manifest.json + ir/</span>
    </div>

    <div class="export-list">
      <label class="export-row" for="export-npz">
        <Checkbox v-model="exports.npz" binary input-id="export-npz" />
        <div class="export-info">
          <div class="export-title">
            <strong>NumPy Archive</strong>
            <code class="ext">.npz</code>
          </div>
          <small class="muted">All positions and channels in a single archive</small>
        </div>
      </label>

      <label class="export-row" for="export-ir-wav">
        <Checkbox v-model="exports.ir_wav" binary input-id="export-ir-wav" />
        <div class="export-info">
          <div class="export-title">
            <strong>Impulse Responses (WAV)</strong>
            <code class="ext">ir-wav/*.wav</code>
          </div>
          <small class="muted">32-bit float WAV per channel and position</small>
        </div>
      </label>

      <label class="export-row" for="export-ir-pcm">
        <Checkbox v-model="exports.ir_pcm" binary input-id="export-ir-pcm" />
        <div class="export-info">
          <div class="export-title">
            <strong>Impulse Responses (PCM)</strong>
            <code class="ext">ir-pcm/*.pcm</code>
          </div>
          <small class="muted">Headerless 32-bit float little-endian samples</small>
        </div>
      </label>

      <label class="export-row" for="export-fr-text">
        <Checkbox v-model="exports.fr_text" binary input-id="export-fr-text" />
        <div class="export-info">
          <div class="export-title">
            <strong>Frequency Response</strong>
            <code class="ext">fr/*.txt</code>
          </div>
          <small class="muted">Frequency (Hz), magnitude (dB), and phase (°)</small>
        </div>
      </label>

      <div class="export-row ady-row">
        <Checkbox
          :model-value="exports.ady_template !== null"
          binary
          input-id="export-ady"
          @update:model-value="toggleAdy"
        />
        <div class="export-info">
          <label class="export-title" for="export-ady">
            <strong>Audyssey File</strong>
            <code class="ext">.ady</code>
          </label>
          <div v-if="exports.ady_template" class="ady-template">
            <small class="muted mono truncate" :title="exports.ady_template">
              Template: {{ fileName(exports.ady_template) }}
            </small>
            <Button
              label="Change…"
              text
              size="small"
              class="change-btn"
              @click="pickTemplate().then((p) => p && (exports.ady_template = p))"
            />
          </div>
          <small v-else class="muted">Writes measured responses into an existing .ady template</small>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.export-box {
  display: grid;
  gap: 10px;
}
.export-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-wrap: wrap;
}
.always-pill {
  font-size: 0.72rem;
  color: var(--imp-muted);
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  padding: 2px 8px;
  border-radius: 999px;
}
.export-list {
  display: grid;
  gap: 4px;
}
.export-row {
  display: grid;
  grid-template-columns: auto 1fr;
  align-items: start;
  gap: 10px;
  padding: 8px 10px;
  border-radius: 8px;
  border: 1px solid transparent;
  background: var(--imp-surface-2);
  cursor: pointer;
  transition: border-color 0.14s ease, background 0.14s ease;
}
.export-row:hover {
  border-color: var(--imp-border-hi);
  background: var(--imp-surface-3);
}
.export-info {
  display: grid;
  gap: 2px;
  min-width: 0;
}
.export-title {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 0.85rem;
  cursor: pointer;
}
.ext {
  font-size: 0.73rem;
  color: var(--imp-gold-hi);
  background: rgba(242, 169, 44, 0.10);
  border: 1px solid rgba(242, 169, 44, 0.25);
  padding: 1px 6px;
  border-radius: 5px;
  font-family: ui-monospace, monospace;
}
.ady-template {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}
.truncate {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.change-btn {
  padding: 0 6px !important;
  font-size: 0.76rem !important;
}
</style>
