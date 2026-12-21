<script setup lang="ts">
withDefaults(defineProps<{ size?: number; animated?: boolean }>(), {
  size: 34,
  animated: true,
});
</script>

<template>
  <svg
    xmlns="http://www.w3.org/2000/svg"
    viewBox="110 62 292 292"
    :width="size"
    :height="size"
    role="img"
    aria-label="Impulse Logo"
    :class="['impulse-logo', { animated }]"
  >
    <defs>
      <linearGradient id="imp-diamond" x1="120" y1="72" x2="392" y2="344" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="#FFFFFF" />
        <stop offset="48%" stop-color="#BCBCC4" />
        <stop offset="100%" stop-color="#585860" />
      </linearGradient>
      <linearGradient id="imp-w1" x1="120" y1="208" x2="392" y2="208" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="#FFE27A" />
        <stop offset="38%" stop-color="#F2A92C" />
        <stop offset="74%" stop-color="#9E8058" />
        <stop offset="100%" stop-color="#5E574E" />
      </linearGradient>
      <linearGradient id="imp-w2" x1="120" y1="208" x2="392" y2="208" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="#80C8FF" />
        <stop offset="38%" stop-color="#3B8CE6" />
        <stop offset="74%" stop-color="#527191" />
        <stop offset="100%" stop-color="#464E58" />
      </linearGradient>
      <linearGradient id="imp-w3" x1="120" y1="208" x2="392" y2="208" gradientUnits="userSpaceOnUse">
        <stop offset="0%" stop-color="#FF9A76" />
        <stop offset="38%" stop-color="#E05A38" />
        <stop offset="74%" stop-color="#8C5D52" />
        <stop offset="100%" stop-color="#574A48" />
      </linearGradient>
      <clipPath id="imp-clip">
        <polygon points="256,72 392,208 256,344 120,208" />
      </clipPath>
    </defs>
    <g fill="none" stroke-linecap="round" stroke-linejoin="round" clip-path="url(#imp-clip)">
      <path
        class="w3"
        d="M 120 208 C 145 208, 165 204, 185 199 C 202 195, 210 234, 222 235 C 234 235, 244 170, 256 170 C 268 170, 278 235, 290 235 C 302 234, 310 195, 327 199 C 347 204, 367 208, 392 208"
        stroke="url(#imp-w3)"
        stroke-width="6.5"
        opacity="0.92"
      />
      <path
        class="w2"
        d="M 120 208 C 150 208, 175 218, 196 186 C 210 168, 218 255, 228 255 C 238 255, 246 147, 256 147 C 266 147, 274 255, 284 255 C 294 255, 302 168, 316 186 C 337 218, 362 208, 392 208"
        stroke="url(#imp-w2)"
        stroke-width="7.5"
        opacity="0.96"
      />
      <path
        class="w1"
        d="M 120 208 C 155 208, 175 222, 198 184 C 212 162, 222 278, 232 278 C 242 278, 248 120, 256 120 C 264 120, 270 278, 280 278 C 290 278, 300 162, 314 184 C 337 222, 357 208, 392 208"
        stroke="url(#imp-w1)"
        stroke-width="8.8"
      />
    </g>
    <polygon
      points="256,72 392,208 256,344 120,208"
      fill="none"
      stroke="url(#imp-diamond)"
      stroke-width="9.5"
      stroke-linejoin="round"
    />
  </svg>
</template>

<style scoped>
.impulse-logo.animated .w1,
.impulse-logo.animated .w2,
.impulse-logo.animated .w3 {
  transform-box: view-box;
  transform-origin: 256px 208px;
}
.impulse-logo.animated .w1 { animation: impBreathe 3.6s ease-in-out infinite; }
.impulse-logo.animated .w2 { animation: impBreathe 3.6s ease-in-out 0.18s infinite; }
.impulse-logo.animated .w3 { animation: impBreathe 3.6s ease-in-out 0.36s infinite; }

@keyframes impBreathe {
  0%, 100% { transform: scaleY(0.94); }
  40% { transform: scaleY(1.08); }
  68% { transform: scaleY(0.90); }
}

@media (prefers-reduced-motion: reduce) {
  .impulse-logo.animated .w1,
  .impulse-logo.animated .w2,
  .impulse-logo.animated .w3 { animation: none; }
}
</style>
