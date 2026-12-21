import { flushPromises } from "@vue/test-utils";
import { mountApp } from "../test/mount";
import { calls, handlers, resetBackend } from "../test/tauri";
import LibraryTab from "./LibraryTab.vue";

beforeEach(() => {
  resetBackend();
  handlers.list_library_measurements = () => [];
  handlers.list_library_calibrations = () => [];
  handlers.list_apps = () => [];
});

test("lists saved measurements, updates role, and loads into workspace", async () => {
  const entry = {
    id: "dirac-1319",
    dir: "/tmp/sessions/dirac-1319",
    label: "AVR-X3800H (raw)",
    created: "2026-12-20T13:19:00Z",
    modified_unix: 1797797859,
    role: "raw",
    tags: ["5.1"],
    receiver: { model: "AVR-X3800H", host: "192.168.1.87", firmware: null },
    mic: { kind: "umik", correction_applied: true },
    sample_rate: 48000,
    channels: ["FL", "C", "FR", "SLA", "SRA", "SW1"],
    positions: [0],
    response_count: 6,
    has_raw_captures: true,
  };
  handlers.list_library_measurements = () => [entry];
  handlers.update_measurement_meta = (args) => ({
    ...entry,
    role: (args.patch as { role?: string }).role ?? entry.role,
  });
  handlers.load_library_measurement = () => ({
    id: entry.id,
    title: entry.label,
    role: "validation",
    sample_rate: 48000,
    channels: entry.channels,
    positions: [0],
    responses: [{ position: 0, channel: "FL", reference_index: 4800, ir_id: "pos0/FL", length: 28800 }],
    loaded_at_unix: 1000,
  });

  const w = mountApp(LibraryTab);
  await flushPromises();

  expect(w.text()).toContain("AVR-X3800H (raw)");
  const select = w.get("select.role-select");
  await select.setValue("validation");
  await flushPromises();
  expect(
    calls.some(
      (c) =>
        c.cmd === "update_measurement_meta" &&
        c.args.id === "dirac-1319" &&
        (c.args.patch as { role?: string }).role === "validation",
    ),
  ).toBe(true);

  const loadBtn = w.findAll("button").find((b) => b.text().includes("Load to Workspace"))!;
  await loadBtn.trigger("click");
  await flushPromises();
  expect(calls.some((c) => c.cmd === "load_library_measurement" && c.args.id === "dirac-1319")).toBe(true);

  w.unmount();
});

test("lists saved calibrations and stages into Upload tab", async () => {
  const cal = {
    id: "living-room-xt32",
    path: "/tmp/calibrations/living-room-xt32/calibration.json",
    title: "Living Room XT32",
    target: "audyssey",
    channels: ["FL", "C", "FR", "SW1"],
    created: "2026-12-20T15:00:00Z",
    created_at_unix: 1797800000,
    tags: [],
  };
  handlers.list_library_calibrations = () => [cal];
  handlers.inspect_upload_file = () => ({
    path: cal.path,
    target: "audyssey",
    title: cal.title,
    channels: [],
    warnings: [],
    has_flat: false,
    suggested_preset: 1,
    suggested_slot: 0,
  });

  const { useApps } = await import("../stores/apps");
  const w = mountApp(LibraryTab);
  await flushPromises();

  expect(w.text()).toContain("Living Room XT32");
  const openBtn = w.findAll("button").find((b) => b.text().includes("Open in Upload"))!;
  await openBtn.trigger("click");
  await flushPromises();

  expect(calls.some((c) => c.cmd === "inspect_upload_file" && c.args.path === cal.path)).toBe(true);
  const store = useApps();
  expect(store.activeTab).toBe("upload");
  expect(store.stagedUpload?.preview.title).toBe("Living Room XT32");

  w.unmount();
});
