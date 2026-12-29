import { flushPromises } from "@vue/test-utils";
import { mountApp } from "./test/mount";
import { calls, handlers, resetBackend } from "./test/tauri";
import App from "./App.vue";

beforeEach(() => {
  resetBackend();
  localStorage.clear();
  handlers.session_view = () => ({ kind: null, receiver: null, channels: [], positions: [], next_position: null, can_finish: false, restore_blocked: false, ended: null });
  handlers.discover = () => [];
  handlers.toolkit_info = () => ({ protocol: "impulse://localhost", transport: "tauri-ipc" });
  handlers.list_apps = () => [];
  handlers.check_impulse_update = () => ({
    current_version: "0.1.3",
    latest_version: "0.1.3",
    update_available: false,
  });
  handlers.open_external_url = () => null;
});

test("the app opens on the Measure tab and shows Library, Upload, and Apps tabs", async () => {
  const w = mountApp(App);
  await flushPromises();
  expect(w.findAll("[role=tab]").map((t) => t.text())).toEqual(["Measure", "Library", "Upload", "Apps"]);
  expect(w.text()).not.toContain("Design");
  w.unmount();
});

test("shows update modal on startup when a newer Impulse release exists and respects Skip This Version", async () => {
  handlers.check_impulse_update = () => ({
    current_version: "0.1.3",
    latest_version: "0.2.0",
    update_available: true,
    release_url: "https://github.com/example/impulse/releases/tag/v0.2.0",
    download_url: "https://github.com/example/impulse/releases/download/v0.2.0/Impulse_0.2.0_x64-setup.exe",
    asset_name: "Impulse_0.2.0_x64-setup.exe",
    release_notes: "Faster calibration and smoother charts.",
  });

  const w = mountApp(App);
  await flushPromises();

  expect(w.text()).toContain("Update Available");
  expect(w.text()).toContain("v0.2.0");
  expect(w.text()).toContain("Faster calibration and smoother charts.");

  // Clicking Download opens the matched installer URL
  await w.get("[data-testid=update-download]").trigger("click");
  await flushPromises();
  expect(
    calls.some(
      (c) =>
        c.cmd === "open_external_url" &&
        c.args.url === "https://github.com/example/impulse/releases/download/v0.2.0/Impulse_0.2.0_x64-setup.exe",
    ),
  ).toBe(true);

  // Re-open via header pill and click Skip This Version
  await w.get("[data-testid=version-pill]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=update-skip]").trigger("click");
  await flushPromises();
  expect(localStorage.getItem("impulse.skippedUpdateVersion")).toBe("0.2.0");
  w.unmount();

  // Subsequent startup does not re-open modal for the skipped version
  const w2 = mountApp(App);
  await flushPromises();
  expect(w2.find("[data-testid=update-download]").exists()).toBe(false);
  expect(w2.get("[data-testid=version-pill]").text()).toContain("Update v0.2.0");
  w2.unmount();
});
