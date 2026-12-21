import { flushPromises } from "@vue/test-utils";
import { mountApp } from "./test/mount";
import { handlers, resetBackend } from "./test/tauri";
import App from "./App.vue";

beforeEach(() => {
  resetBackend();
  handlers.session_view = () => ({ kind: null, receiver: null, channels: [], positions: [], next_position: null, can_finish: false, restore_blocked: false, ended: null });
  handlers.discover = () => [];
  handlers.toolkit_info = () => ({ protocol: "impulse://localhost", transport: "tauri-ipc" });
  handlers.list_apps = () => [];
});

test("the app opens on the Measure tab and shows Library, Upload, and Apps tabs", async () => {
  const w = mountApp(App);
  await flushPromises();
  expect(w.findAll("[role=tab]").map((t) => t.text())).toEqual(["Measure", "Library", "Upload", "Apps"]);
  expect(w.text()).not.toContain("Design");
});
