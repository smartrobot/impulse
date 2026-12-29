<script setup lang="ts">
// Step 2 inline panel inside the unified Measurement Goal card.
// Shown ONLY when Raw Room Calibration is selected AND at least one MiniDSP is active.
// In Post-EQ Verification mode this panel is never shown (MiniDSP is left untouched).
import { computed, ref, watch } from "vue";
import Button from "primevue/button";
import Checkbox from "primevue/checkbox";
import Dialog from "primevue/dialog";
import Message from "primevue/message";
import { useMiniDsp, type SignalChainUnit } from "../stores/minidsp";

const mdsp = useMiniDsp();

const activeUnits = computed(() =>
  mdsp.rig
    .map((unit, rigIndex) => ({ unit, rigIndex }))
    .filter((entry) => entry.unit.enabled),
);

const selectedIdx = ref(0);
watch(
  () => activeUnits.value.length,
  (len) => {
    if (selectedIdx.value >= len) selectedIdx.value = Math.max(0, len - 1);
  },
);

const current = computed(() => activeUnits.value[selectedIdx.value] ?? null);

// Preset confirmation modal state (includes preset slot selector directly in the modal).
const modalOpen = ref(false);
const modalRigIndex = ref(0);
const modalPreset = ref(0);
const modalUnit = computed<SignalChainUnit | null>(() => mdsp.rig[modalRigIndex.value] ?? null);

function defaultSparePreset(u: SignalChainUnit): number {
  const active = u.status?.master.preset;
  const last = Math.max(0, u.presetCount - 1);
  if (active === last && last > 0) return last - 1;
  return last;
}

function openPresetModal(rigIndex: number, initialPreset: number) {
  modalRigIndex.value = rigIndex;
  modalPreset.value = initialPreset;
  modalOpen.value = true;
}

function cancelPresetModal() {
  modalOpen.value = false;
}

function confirmPresetModal() {
  const rigIndex = modalRigIndex.value;
  const preset = modalPreset.value;
  modalOpen.value = false;
  mdsp.mutateUnit(rigIndex, (d) => {
    d.config.safety.target_preset = preset;
    d.config.safety.raw_prep_mode = "prepare_dedicated_preset";
    d.config.safety.confirm_overwrite_preset = true;
  });
}

function setRawMode(rigIndex: number, mode: "mute_solo_only" | "prepare_dedicated_preset") {
  const u = mdsp.rig[rigIndex];
  if (!u) return;

  if (mode === "mute_solo_only") {
    if (u.config.safety.raw_prep_mode === mode) return;
    mdsp.mutateUnit(rigIndex, (d) => {
      d.config.safety.raw_prep_mode = "mute_solo_only";
      d.config.safety.confirm_overwrite_preset = false;
    });
    return;
  }

  if (u.config.safety.raw_prep_mode === mode && u.config.safety.confirm_overwrite_preset) return;
  openPresetModal(rigIndex, u.config.safety.target_preset ?? defaultSparePreset(u));
}

function onChangePreset(rigIndex: number, event: Event) {
  const select = event.target as HTMLSelectElement;
  const nextPreset = Number(select.value);
  const u = mdsp.rig[rigIndex];
  if (!u) return;
  // Reset select to current confirmed value until the modal confirms the new slot.
  select.value = String(u.config.safety.target_preset ?? defaultSparePreset(u));
  openPresetModal(rigIndex, nextPreset);
}

function setBypass(
  rigIndex: number,
  key: "preserve_input_peq" | "preserve_crossovers" | "preserve_compressors",
  bypassDuringSweep: boolean,
) {
  mdsp.mutateUnit(rigIndex, (d) => {
    d.config.safety[key] = !bypassDuringSweep;
  });
}
</script>

<template>
  <div v-if="current" class="raw-mdsp" data-testid="minidsp-raw-goal">
    <div class="raw-head">
      <div class="raw-title">
        <h3>MiniDSP</h3>
        <div v-if="activeUnits.length > 1" class="unit-pills">
          <button
            v-for="(entry, i) in activeUnits"
            :key="entry.unit.config.id"
            type="button"
            :class="['unit-pill mono', { active: selectedIdx === i }]"
            @click="selectedIdx = i"
          >
            {{ entry.unit.config.name }}
          </button>
        </div>
        <span v-else class="unit-badge mono">{{ current.unit.config.name }}</span>
      </div>

      <div class="mode-toggle">
        <button
          type="button"
          data-testid="minidsp-mode-safe"
          :class="['seg-btn', { active: current.unit.config.safety.raw_prep_mode === 'mute_solo_only' }]"
          @click="setRawMode(current.rigIndex, 'mute_solo_only')"
        >
          Keep MiniDSP filters
        </button>
        <button
          type="button"
          data-testid="minidsp-mode-raw"
          :class="['seg-btn', { active: current.unit.config.safety.raw_prep_mode === 'prepare_dedicated_preset' }]"
          @click="setRawMode(current.rigIndex, 'prepare_dedicated_preset')"
        >
          <span v-if="current.unit.config.safety.raw_prep_mode === 'prepare_dedicated_preset'" class="seg-dot" />
          Bypass MiniDSP filters
        </button>
      </div>
    </div>

    <!-- Shown when bypassing MiniDSP filters on a spare preset -->
    <template v-if="current.unit.config.safety.raw_prep_mode === 'prepare_dedicated_preset'">
      <div class="preset-bar">
        <div class="preset-pick">
          <label class="small" :for="`spare-preset-${current.rigIndex}`">Spare preset</label>
          <select
            :id="`spare-preset-${current.rigIndex}`"
            :value="current.unit.config.safety.target_preset ?? defaultSparePreset(current.unit)"
            :data-testid="`minidsp-preset-${current.rigIndex}`"
            class="preset-select mono"
            @change="(e) => onChangePreset(current!.rigIndex, e)"
          >
            <option v-for="p in current.unit.presetCount" :key="p - 1" :value="p - 1">
              Preset {{ p }}{{ current.unit.status?.master.preset === p - 1 ? " (Active)" : "" }}
            </option>
          </select>
        </div>
        <span class="muted small">
          <template v-if="current.unit.status?.master.preset != null">
            Restores Preset {{ current.unit.status.master.preset + 1 }} when finished.
          </template>
          <template v-else>
            Restores the previous preset when finished.
          </template>
        </span>
      </div>

      <div class="bypass-grid">
        <label class="bypass-card">
          <Checkbox
            :model-value="!current.unit.config.safety.preserve_input_peq"
            :data-testid="`minidsp-bypass-inpeq-${current.rigIndex}`"
            binary
            @update:model-value="(v) => setBypass(current!.rigIndex, 'preserve_input_peq', !!v)"
          />
          <div>
            <strong>Bypass Input EQ</strong>
            <small class="muted">Clear input PEQ bands during sweeps.</small>
          </div>
        </label>

        <label class="bypass-card">
          <Checkbox
            :model-value="!current.unit.config.safety.preserve_crossovers"
            :data-testid="`minidsp-bypass-xover-${current.rigIndex}`"
            binary
            @update:model-value="(v) => setBypass(current!.rigIndex, 'preserve_crossovers', !!v)"
          />
          <div>
            <strong>Bypass Crossovers</strong>
            <small class="muted">Measure full range. Leave unchecked for active tweeters or ported subs.</small>
          </div>
        </label>

        <label class="bypass-card">
          <Checkbox
            :model-value="!current.unit.config.safety.preserve_compressors"
            :data-testid="`minidsp-bypass-comp-${current.rigIndex}`"
            binary
            @update:model-value="(v) => setBypass(current!.rigIndex, 'preserve_compressors', !!v)"
          />
          <div>
            <strong>Bypass Compressors &amp; Limiters</strong>
            <small class="muted">Disable output limiters during sweeps.</small>
          </div>
        </label>
      </div>
    </template>

    <Dialog
      v-model:visible="modalOpen"
      modal
      :draggable="false"
      :header="modalUnit ? `Bypass filters on ${modalUnit.config.name}` : 'Bypass MiniDSP filters'"
      style="width: min(460px, 92vw)"
      data-testid="minidsp-preset-modal"
    >
      <div v-if="modalUnit" class="modal-body">
        <p class="modal-text">
          MiniDSP hardware cannot read back or back up presets. The selected slot will be overwritten with your routing and bypassed filters during sweeps.
        </p>
        <label class="modal-field">
          <span>Preset slot to use</span>
          <select
            v-model.number="modalPreset"
            data-testid="minidsp-modal-preset"
            class="preset-select mono"
          >
            <option v-for="p in modalUnit.presetCount" :key="p - 1" :value="p - 1">
              Preset {{ p }}{{ modalUnit.status?.master.preset === p - 1 ? " (Active)" : "" }}
            </option>
          </select>
        </label>
        <Message
          v-if="modalUnit.status?.master.preset === modalPreset"
          severity="warn"
          :closable="false"
        >
          Preset {{ modalPreset + 1 }} is currently active. Choose an unused slot to keep it untouched.
        </Message>
        <p v-else class="muted small modal-note">
          <template v-if="modalUnit.status?.master.preset != null">
            Preset {{ modalUnit.status.master.preset + 1 }} will be restored when finished.
          </template>
          <template v-else>
            Your previous preset will be restored when finished.
          </template>
        </p>
      </div>
      <template #footer>
        <Button label="Cancel" severity="secondary" text data-testid="dialog-cancel" @click="cancelPresetModal" />
        <Button :label="`Use Preset ${modalPreset + 1}`" data-testid="dialog-ok" @click="confirmPresetModal" />
      </template>
    </Dialog>
  </div>
</template>

<style scoped>
.raw-mdsp {
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
  border-radius: 10px;
  padding: 14px 16px;
  display: grid;
  gap: 12px;
}
.raw-head {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
}
.raw-title { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
.raw-title h3 { font-size: 0.9rem; margin: 0; }
.unit-badge {
  font-size: 0.74rem;
  color: var(--imp-muted);
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  padding: 2px 8px;
  border-radius: 5px;
}
.unit-pills { display: flex; gap: 6px; flex-wrap: wrap; }
.unit-pill {
  font-size: 0.74rem;
  color: var(--imp-muted);
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  padding: 3px 9px;
  border-radius: 5px;
  cursor: pointer;
}
.unit-pill.active { border-color: var(--imp-gold); color: var(--imp-text); }

.mode-toggle { display: flex; gap: 8px; flex-wrap: wrap; }
.seg-btn {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  padding: 6px 12px;
  border-radius: 7px;
  border: 1px solid var(--imp-border);
  background: var(--imp-surface);
  color: var(--imp-muted);
  font-size: 0.78rem;
  font-weight: 500;
  cursor: pointer;
}
.seg-btn:hover { color: var(--imp-text); border-color: var(--imp-border-hi); }
.seg-btn.active {
  border-color: var(--imp-gold);
  background: var(--imp-surface-3);
  color: var(--imp-text);
}
.seg-dot {
  width: 7px;
  height: 7px;
  border-radius: 999px;
  background: var(--imp-gold);
}

.preset-bar {
  display: flex;
  justify-content: space-between;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
  padding: 9px 12px;
  border-radius: 8px;
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
}
.preset-pick { display: inline-flex; align-items: center; gap: 10px; }
.preset-select {
  padding: 5px 10px;
  border-radius: 6px;
  border: 1px solid var(--imp-border-hi);
  background: var(--imp-surface-2);
  color: var(--imp-text);
  font-size: 0.8rem;
}

.bypass-grid {
  display: grid;
  grid-template-columns: repeat(3, 1fr);
  gap: 10px;
}
@media (max-width: 820px) { .bypass-grid { grid-template-columns: 1fr; } }
.bypass-card {
  display: flex;
  align-items: flex-start;
  gap: 10px;
  padding: 11px 12px;
  border-radius: 8px;
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  cursor: pointer;
}
.bypass-card:hover { border-color: var(--imp-border-hi); }
.bypass-card strong { display: block; font-size: 0.84rem; margin-bottom: 2px; }
.bypass-card small { display: block; font-size: 0.76rem; line-height: 1.4; }

.small { font-size: 0.82rem; }
.modal-body { display: grid; gap: 12px; }
.modal-text { margin: 0; font-size: 0.9rem; line-height: 1.45; }
.modal-field { display: grid; gap: 6px; font-size: 0.82rem; color: var(--imp-muted); }
.modal-note { margin: 0; }
</style>
