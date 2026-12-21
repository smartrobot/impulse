import { defineConfig } from "vitest/config";
import vue from "@vitejs/plugin-vue";

// Tauri serves the dev page from a fixed port and expects its own messages
// on the terminal.
export default defineConfig({
  plugins: [vue()],
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  // A desktop app loads its bundle from disk; PrimeVue + theme is ~600 kB.
  build: { chunkSizeWarningLimit: 1500 },
  test: { environment: "jsdom", globals: true },
});
