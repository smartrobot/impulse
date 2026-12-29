<script setup lang="ts">
import { computed } from "vue";
import type { PositionView } from "../api";
import type { PatternPoint } from "./patterns";

const props = defineProps<{
  points: PatternPoint[];
  positions: PositionView[];
  /** Currently targeted position (0-based) to place/move mic to or inspect */
  activePosition: number;
  /** Last completed position (0-based) to draw move-mic arrow from */
  previousPosition: number | null;
  /** Channel currently playing during a sweep ("FL", "C", "FR", "SW1", ...) */
  activeChannel: string | null;
  /** Channels configured in the session */
  channels: string[];
  measuring: boolean;
}>();

const emit = defineEmits<{ select: [number] }>();

interface SpeakerPos {
  id: string;
  label: string;
  x: number;
  y: number;
  angle: number;
  kind: "bed" | "sub" | "height";
}

const ALL_SPEAKERS: SpeakerPos[] = [
  // Bed layer
  { id: "FL", label: "FL", x: 102, y: 76, angle: 34, kind: "bed" },
  { id: "C", label: "C", x: 320, y: 64, angle: 0, kind: "bed" },
  { id: "FR", label: "FR", x: 538, y: 76, angle: -34, kind: "bed" },
  { id: "FWL", label: "FWL", x: 64, y: 162, angle: 64, kind: "bed" },
  { id: "FWR", label: "FWR", x: 576, y: 162, angle: -64, kind: "bed" },
  { id: "SLA", label: "SLA", x: 62, y: 274, angle: 90, kind: "bed" },
  { id: "SRA", label: "SRA", x: 578, y: 274, angle: -90, kind: "bed" },
  { id: "SBL", label: "SBL", x: 204, y: 386, angle: 160, kind: "bed" },
  { id: "SB", label: "SB", x: 320, y: 388, angle: 180, kind: "bed" },
  { id: "SBR", label: "SBR", x: 436, y: 386, angle: -160, kind: "bed" },

  // Subwoofers (SW1..SW4)
  { id: "SW1", label: "SW1", x: 204, y: 74, angle: 0, kind: "sub" },
  { id: "SW2", label: "SW2", x: 436, y: 74, angle: 0, kind: "sub" },
  { id: "SW3", label: "SW3", x: 112, y: 378, angle: 0, kind: "sub" },
  { id: "SW4", label: "SW4", x: 528, y: 378, angle: 0, kind: "sub" },

  // Overhead / Height Atmos channels
  { id: "FHL", label: "FHL", x: 152, y: 120, angle: 0, kind: "height" },
  { id: "FHR", label: "FHR", x: 488, y: 120, angle: 0, kind: "height" },
  { id: "TFL", label: "TFL", x: 182, y: 168, angle: 0, kind: "height" },
  { id: "TFR", label: "TFR", x: 458, y: 168, angle: 0, kind: "height" },
  { id: "TML", label: "TML", x: 142, y: 254, angle: 0, kind: "height" },
  { id: "TMR", label: "TMR", x: 498, y: 254, angle: 0, kind: "height" },
  { id: "TRL", label: "TRL", x: 182, y: 344, angle: 0, kind: "height" },
  { id: "TRR", label: "TRR", x: 458, y: 344, angle: 0, kind: "height" },
  { id: "RHL", label: "RHL", x: 148, y: 372, angle: 0, kind: "height" },
  { id: "RHR", label: "RHR", x: 492, y: 372, angle: 0, kind: "height" },
];

const speakers = computed(() => {
  if (!props.channels.length) {
    const def = new Set(["FL", "C", "FR", "SLA", "SRA", "SW1"]);
    return ALL_SPEAKERS.filter((s) => def.has(s.id));
  }
  const set = new Set(props.channels);
  return ALL_SPEAKERS.filter((s) => set.has(s.id));
});

const statusOf = (idx: number): "ok" | "warnings" | "failed" | "pending" => {
  const found = props.positions.find((p) => p.position === idx);
  return found ? found.state : "pending";
};

const activePoint = computed(
  () => props.points.find((p) => p.index === props.activePosition) ?? props.points[0],
);

const prevPoint = computed(() => {
  if (props.previousPosition === null || props.previousPosition === props.activePosition) return null;
  return props.points.find((p) => p.index === props.previousPosition) ?? null;
});

const activeSpeaker = computed(() => {
  if (!props.measuring || !props.activeChannel) return null;
  const norm = props.activeChannel
    .replace(/^Custom:/i, "")
    .replace(/ repeat$/i, "")
    .trim()
    .toUpperCase();
  if (!norm) return null;
  return speakers.value.find((s) => s.id.toUpperCase() === norm) ?? null;
});

// Compute curved movement arrow from previous position to active target.
const moveArrow = computed(() => {
  if (!prevPoint.value || !activePoint.value || props.measuring) return null;
  const x1 = prevPoint.value.x;
  const y1 = prevPoint.value.y;
  const x2 = activePoint.value.x;
  const y2 = activePoint.value.y;
  const dx = x2 - x1;
  const dy = y2 - y1;
  const dist = Math.hypot(dx, dy);
  if (dist < 10) return null;
  // Pull endpoints slightly inward so the arrow starts/ends cleanly outside the node circles.
  const padStart = 20;
  const padEnd = 24;
  const sx = x1 + (dx / dist) * padStart;
  const sy = y1 + (dy / dist) * padStart;
  const ex = x2 - (dx / dist) * padEnd;
  const ey = y2 - (dy / dist) * padEnd;
  // Gentle perpendicular arc
  const mx = (sx + ex) / 2 - (dy / dist) * 18;
  const my = (sy + ey) / 2 + (dx / dist) * 18;
  return { d: `M ${sx.toFixed(1)} ${sy.toFixed(1)} Q ${mx.toFixed(1)} ${my.toFixed(1)} ${ex.toFixed(1)} ${ey.toFixed(1)}` };
});
</script>

<template>
  <div class="room-wrap" data-testid="room-diagram">
    <svg viewBox="0 0 640 430" class="room-svg" role="img" aria-label="Room and microphone placement map">
      <defs>
        <pattern id="room-grid" width="32" height="32" patternUnits="userSpaceOnUse">
          <path d="M 32 0 L 0 0 0 32" fill="none" stroke="rgba(255,255,255,0.032)" stroke-width="1" />
        </pattern>
        <radialGradient id="sweet-spot-glow" cx="50%" cy="50%" r="50%">
          <stop offset="0%" stop-color="#F2A92C" stop-opacity="0.20" />
          <stop offset="100%" stop-color="#F2A92C" stop-opacity="0" />
        </radialGradient>
        <radialGradient id="wave-glow" cx="50%" cy="50%" r="50%">
          <stop offset="0%" stop-color="#3B8CE6" stop-opacity="0.35" />
          <stop offset="100%" stop-color="#3B8CE6" stop-opacity="0" />
        </radialGradient>
        <linearGradient id="screen-bar" x1="0%" y1="0%" x2="100%" y2="0%">
          <stop offset="0%" stop-color="#3B8CE6" stop-opacity="0.15" />
          <stop offset="50%" stop-color="#80C8FF" stop-opacity="0.7" />
          <stop offset="100%" stop-color="#3B8CE6" stop-opacity="0.15" />
        </linearGradient>
        <marker id="move-head" markerWidth="8" markerHeight="8" refX="6" refY="4" orient="auto">
          <path d="M 0 1 L 7 4 L 0 7 Z" fill="#FFE27A" />
        </marker>
      </defs>

      <!-- Room enclosure & subtle studio grid -->
      <rect x="20" y="16" width="600" height="398" rx="16" fill="#0D0D11" stroke="#262630" stroke-width="1.5" />
      <rect x="20" y="16" width="600" height="398" rx="16" fill="url(#room-grid)" />

      <!-- Projection / TV screen at top wall -->
      <rect x="190" y="26" width="260" height="8" rx="4" fill="url(#screen-bar)" />
      <text x="320" y="48" text-anchor="middle" class="wall-label">FRONT STAGE · SCREEN</text>

      <!-- Acoustic symmetry axis & FL/FR equilateral guidelines to MLP -->
      <line x1="320" y1="68" x2="320" y2="375" stroke="rgba(255,255,255,0.06)" stroke-dasharray="4 6" />
      <line x1="108" y1="78" x2="320" y2="274" stroke="rgba(242,169,44,0.08)" stroke-dasharray="3 6" />
      <line x1="532" y1="78" x2="320" y2="274" stroke="rgba(242,169,44,0.08)" stroke-dasharray="3 6" />

      <!-- Listening zone halo -->
      <ellipse cx="320" cy="274" rx="155" ry="86" fill="url(#sweet-spot-glow)" />

      <!-- Home Theater 3-seat Sofa silhouette -->
      <g class="sofa">
        <!-- Backrest -->
        <rect x="176" y="294" width="288" height="24" rx="10" fill="#181820" stroke="#2F2F3D" stroke-width="1.4" />
        <!-- Seat cushions -->
        <rect x="184" y="246" width="88" height="52" rx="8" fill="#14141B" stroke="#2B2B37" stroke-width="1.2" />
        <rect x="276" y="246" width="88" height="52" rx="8" fill="#171720" stroke="#343444" stroke-width="1.3" />
        <rect x="368" y="246" width="88" height="52" rx="8" fill="#14141B" stroke="#2B2B37" stroke-width="1.2" />
        <!-- Armrests -->
        <rect x="166" y="248" width="18" height="68" rx="7" fill="#1A1A23" stroke="#2F2F3D" stroke-width="1.3" />
        <rect x="456" y="248" width="18" height="68" rx="7" fill="#1A1A23" stroke="#2F2F3D" stroke-width="1.3" />
      </g>

      <!-- Active sweep acoustic beam from currently playing speaker to active mic -->
      <g v-if="measuring && activeSpeaker && activePoint">
        <line
          :x1="activeSpeaker.x"
          :y1="activeSpeaker.y"
          :x2="activePoint.x"
          :y2="activePoint.y"
          stroke="#3B8CE6"
          stroke-width="2"
          stroke-dasharray="6 6"
          class="beam-line"
        />
        <circle :cx="activeSpeaker.x" :cy="activeSpeaker.y" r="38" fill="url(#wave-glow)" class="spk-pulse" />
        <circle :cx="activeSpeaker.x" :cy="activeSpeaker.y" r="24" fill="none" stroke="#80C8FF" stroke-width="1.5" class="spk-ring" />
      </g>

      <!-- Speakers (bed, subwoofers, and overhead Atmos heights) -->
      <g v-for="s in speakers" :key="s.id" :transform="`translate(${s.x}, ${s.y})`">
        <g v-if="s.kind === 'height'">
          <!-- Overhead / ceiling Atmos speaker icon -->
          <circle
            r="14"
            :fill="activeSpeaker?.id === s.id ? 'rgba(59,140,230,0.32)' : 'rgba(59,140,230,0.09)'"
            :stroke="activeSpeaker?.id === s.id ? '#FFE27A' : '#4E7AA8'"
            stroke-width="1.5"
            stroke-dasharray="3 2.5"
          />
          <circle
            r="6"
            fill="none"
            :stroke="activeSpeaker?.id === s.id ? '#80C8FF' : '#6F98C4'"
            stroke-width="1.3"
          />
          <circle r="2" :fill="activeSpeaker?.id === s.id ? '#FFE27A' : '#80C8FF'" />
        </g>
        <g v-else :transform="`rotate(${s.angle})`">
          <rect
            v-if="s.kind === 'bed'"
            x="-16"
            y="-11"
            width="32"
            height="22"
            rx="4"
            :fill="activeSpeaker?.id === s.id ? 'rgba(59,140,230,0.28)' : '#17171F'"
            :stroke="activeSpeaker?.id === s.id ? '#80C8FF' : '#3A3A48'"
            stroke-width="1.6"
          />
          <rect
            v-else
            x="-17"
            y="-15"
            width="34"
            height="30"
            rx="5"
            :fill="activeSpeaker?.id === s.id ? 'rgba(224,90,56,0.32)' : '#1A161A'"
            :stroke="activeSpeaker?.id === s.id ? '#FF9A76' : '#574145'"
            stroke-width="1.6"
          />
          <circle
            v-if="s.kind === 'sub'"
            cx="0"
            cy="0"
            r="9"
            fill="none"
            :stroke="activeSpeaker?.id === s.id ? '#FF9A76' : '#6E4C48'"
            stroke-width="1.4"
          />
          <line v-else x1="-10" y1="8" x2="10" y2="8" :stroke="activeSpeaker?.id === s.id ? '#FFE27A' : '#585866'" stroke-width="2" />
        </g>
        <text
          :y="s.kind === 'sub' ? 28 : 25"
          text-anchor="middle"
          :class="['spk-label', { active: activeSpeaker?.id === s.id, height: s.kind === 'height' }]"
        >
          {{ s.label }}
        </text>
      </g>

      <!-- Move-mic directional curved arrow -->
      <path
        v-if="moveArrow"
        :d="moveArrow.d"
        fill="none"
        stroke="#FFE27A"
        stroke-width="2.2"
        stroke-dasharray="5 5"
        marker-end="url(#move-head)"
        class="move-arrow"
      />

      <!-- Measurement positions (1..N) -->
      <g
        v-for="pt in points"
        :key="pt.index"
        :transform="`translate(${pt.x}, ${pt.y})`"
        class="pt-node"
        :data-testid="`room-pt-${pt.index}`"
        @click="emit('select', pt.index)"
      >
        <!-- Pulsing target rings on active position -->
        <template v-if="pt.index === activePosition">
          <circle r="24" fill="none" stroke="#F2A92C" stroke-width="1.4" opacity="0.55" class="target-ring" />
          <circle r="18" fill="rgba(242,169,44,0.14)" stroke="#FFE27A" stroke-width="2" />
        </template>

        <!-- Base node circle -->
        <circle
          :r="pt.index === activePosition ? 13 : 12"
          :fill="
            statusOf(pt.index) === 'ok'
              ? '#183626'
              : statusOf(pt.index) === 'warnings'
                ? '#3B2C12'
                : statusOf(pt.index) === 'failed'
                  ? '#3D1917'
                  : pt.index === activePosition
                    ? '#F2A92C'
                    : '#181820'
          "
          :stroke="
            statusOf(pt.index) === 'ok'
              ? '#4ADE80'
              : statusOf(pt.index) === 'warnings'
                ? '#F2A92C'
                : statusOf(pt.index) === 'failed'
                  ? '#E05A38'
                  : pt.index === activePosition
                    ? '#FFE27A'
                    : '#464656'
          "
          stroke-width="1.8"
        />

        <!-- Number or check -->
        <text
          y="4.5"
          text-anchor="middle"
          :class="[
            'pt-num',
            {
              'pt-dark': pt.index === activePosition && statusOf(pt.index) === 'pending',
              'pt-done': statusOf(pt.index) === 'ok',
            },
          ]"
        >
          {{ statusOf(pt.index) === 'ok' && pt.index !== activePosition ? '✓' : pt.index + 1 }}
        </text>

        <!-- Position short label below -->
        <text y="26" text-anchor="middle" :class="['pt-caption', { active: pt.index === activePosition }]">
          {{ pt.shortLabel }}
        </text>
      </g>

      <!-- Bottom status legend inside diagram -->
      <g transform="translate(36, 402)" class="legend">
        <circle cx="0" cy="-3" r="4.5" fill="#F2A92C" />
        <text x="10" y="0">Active target</text>
        <circle cx="96" cy="-3" r="4.5" fill="#4ADE80" />
        <text x="106" y="0">Captured</text>
        <circle cx="172" cy="-3" r="4.5" fill="#181820" stroke="#464656" stroke-width="1.4" />
        <text x="182" y="0">Remaining</text>
      </g>
    </svg>
  </div>
</template>

<style scoped>
.room-wrap {
  background: var(--imp-surface);
  border: 1px solid var(--imp-border);
  border-radius: 12px;
  padding: 10px;
}
.room-svg {
  width: 100%;
  height: auto;
  display: block;
}
.wall-label {
  font-size: 9.5px;
  letter-spacing: 0.14em;
  fill: #707082;
  font-weight: 600;
}
.spk-label {
  font-size: 10.5px;
  font-weight: 600;
  fill: #9898a8;
}
.spk-label.height {
  fill: #80c8ff;
}
.spk-label.active {
  fill: #ffe27a;
}
.pt-node { cursor: pointer; }
.pt-num {
  font-size: 11px;
  font-weight: 700;
  fill: #e8e8f0;
  pointer-events: none;
}
.pt-num.pt-dark { fill: #0a0a0b; }
.pt-num.pt-done { fill: #4ade80; }
.pt-caption {
  font-size: 9.5px;
  fill: #7e7e90;
  pointer-events: none;
}
.pt-caption.active {
  fill: #ffe27a;
  font-weight: 600;
}
.legend text {
  font-size: 10px;
  fill: #848496;
}
.target-ring {
  transform-box: fill-box;
  transform-origin: center;
  animation: pulseRing 2s ease-out infinite;
}
.move-arrow {
  animation: dashFlow 1.2s linear infinite;
}
.beam-line {
  animation: dashFlow 0.7s linear infinite;
}
.spk-ring {
  transform-box: fill-box;
  transform-origin: center;
  animation: pulseRing 1.1s ease-out infinite;
}
@keyframes pulseRing {
  0% { transform: scale(0.88); opacity: 0.85; }
  100% { transform: scale(1.38); opacity: 0; }
}
@keyframes dashFlow {
  to { stroke-dashoffset: -20; }
}
</style>
