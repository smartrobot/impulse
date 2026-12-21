<script setup lang="ts">
withDefaults(defineProps<{ calibration90?: boolean }>(), { calibration90: true });
</script>

<template>
  <div class="orient">
    <svg viewBox="0 0 180 96" class="orient-svg" role="img" aria-label="Microphone at ear height pointing 90 degrees straight up">
      <!-- Floor -->
      <line x1="10" y1="86" x2="170" y2="86" stroke="#2A2A35" stroke-width="1.5" />
      <!-- Ear height reference line -->
      <line x1="16" y1="36" x2="164" y2="36" stroke="rgba(242,169,44,0.45)" stroke-dasharray="4 4" stroke-width="1.2" />
      <text x="162" y="31" text-anchor="end" class="lbl-gold">Ear height</text>

      <!-- Tripod legs & stand -->
      <line x1="68" y1="62" x2="48" y2="86" stroke="#585866" stroke-width="2" stroke-linecap="round" />
      <line x1="68" y1="62" x2="88" y2="86" stroke="#585866" stroke-width="2" stroke-linecap="round" />
      <line x1="68" y1="36" x2="68" y2="82" stroke="#8C8C9A" stroke-width="2.4" stroke-linecap="round" />

      <!-- Mic body pointing straight up (90°) -->
      <rect x="64.5" y="16" width="7" height="22" rx="3" fill="#23232E" stroke="#F2A92C" stroke-width="1.5" />
      <circle cx="68" cy="14" r="3.4" fill="#FFE27A" />

      <!-- 90° indicator arc -->
      <path d="M 68 8 L 68 2" stroke="#FFE27A" stroke-width="1.4" stroke-linecap="round" />
      <path d="M 76 26 A 10 10 0 0 0 68 18" fill="none" stroke="#80C8FF" stroke-width="1.2" />
      <text x="82" y="23" class="lbl-blue">90° up</text>

      <!-- Acoustic reception waves -->
      <path d="M 59 12 A 10 10 0 0 1 77 12" fill="none" stroke="rgba(255,226,122,0.5)" stroke-width="1.2" />
      <path d="M 54 8 A 16 16 0 0 1 82 8" fill="none" stroke="rgba(128,200,255,0.35)" stroke-width="1.1" />
    </svg>
    <div class="orient-text">
      <strong>{{ calibration90 ? "Point 90° straight up" : "Place at ear height" }}</strong>
      <small class="muted">
        {{ calibration90 ? "Keep the measurement mic vertical at ear height and load its 90° calibration file." : "Keep the tripod stable and the room quiet during sweeps." }}
      </small>
    </div>
  </div>
</template>

<style scoped>
.orient {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 10px 12px;
  border-radius: 10px;
  background: var(--imp-surface-2);
  border: 1px solid var(--imp-border);
}
.orient-svg {
  width: 112px;
  height: 60px;
  flex: none;
}
.orient-text {
  display: grid;
  gap: 2px;
  font-size: 0.84rem;
}
.lbl-gold { font-size: 9px; fill: #f2a92c; font-weight: 600; }
.lbl-blue { font-size: 9.5px; fill: #80c8ff; font-weight: 600; }
</style>
