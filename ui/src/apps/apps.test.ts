import { flushPromises } from "@vue/test-utils";
import { mountApp } from "../test/mount";
import { calls, handlers, resetBackend } from "../test/tauri";
import AppsTab from "./AppsTab.vue";

const sampleApp = {
  id: "author.room-eq",
  name: "Room EQ",
  description: "Multi-position PEQ & crossover optimizer.",
  version: "1.0.0",
  kind: "zip-bundle",
  entry: "index.html",
  source_url: "https://codeberg.org/author/room-eq",
  source: {
    forge: "forgejo",
    host: "https://codeberg.org",
    repo: "author/room-eq",
    url: "https://codeberg.org/author/room-eq",
  },
  sha256: "abcdef0123456789abcdef",
  installed_at_unix: 100,
  url: "impulse://localhost/apps/author.room-eq/",
};

beforeEach(() => {
  resetBackend();
  handlers.toolkit_info = () => ({
    protocol: "impulse://localhost",
    transport: "tauri-ipc",
  });
  handlers.list_apps = () => [sampleApp];
});

test("lists installed apps, installs a forge repo, checks updates, and bridges DSP calls", async () => {
  const downloaded = {
    id: "alice.cal-tool",
    name: "Cal Tool",
    description: null,
    version: "1.0.0",
    kind: "zip-bundle",
    entry: "index.html",
    source_url: "https://github.com/alice/cal-tool",
    source: { forge: "github", repo: "alice/cal-tool", url: "https://github.com/alice/cal-tool" },
    sha256: "abcdef0123456789abcdef",
    installed_at_unix: 200,
    url: "impulse://localhost/apps/alice.cal-tool/",
  };

  handlers.install_app_url = () => {
    handlers.list_apps = () => [sampleApp, downloaded];
    return downloaded;
  };
  handlers.check_app_updates = () => [
    {
      id: sampleApp.id,
      current_version: "1.0.0",
      latest_version: "1.2.0",
      update_available: true,
      compatible: true,
      forge: "forgejo",
      release_url: "https://codeberg.org/author/room-eq/releases/tag/v1.2.0",
    },
  ];
  handlers.app_bridge_call = (args) => ({
    appId: args.appId,
    namespace: args.namespace,
    op: args.op,
    payload: args.payload,
  });

  const w = mountApp(AppsTab);
  await flushPromises();

  expect(w.text()).toContain("Room EQ");
  expect(w.text()).toContain("v1.0.0");

  // Check for updates via multi-forge endpoint
  const checkBtn = w.findAll("button").find((b) => b.text().includes("Check for Updates"))!;
  await checkBtn.trigger("click");
  await flushPromises();
  expect(calls.some((c) => c.cmd === "check_app_updates")).toBe(true);
  expect(w.text()).toContain("Update to v1.2.0");

  const inputs = w.findAll("input");
  await inputs[0].setValue("alice/cal-tool");
  await inputs[1].setValue("Cal Tool");
  await w.find("form").trigger("submit.prevent");
  await flushPromises();

  expect(calls.some((c) => c.cmd === "install_app_url" && c.args.url === "alice/cal-tool")).toBe(true);
  const frame = w.find("iframe");
  expect(frame.exists()).toBe(true);
  expect(frame.attributes("src")).toBe(downloaded.url);

  // Verify the iframe postMessage -> Rust app_bridge_call bridge works end-to-end.
  const replies: unknown[] = [];
  const fakeChildWindow = {
    postMessage: (data: unknown) => replies.push(data),
  } as unknown as Window;
  Object.defineProperty(frame.element, "contentWindow", { value: fakeChildWindow, configurable: true });

  window.dispatchEvent(
    new MessageEvent("message", {
      source: fakeChildWindow,
      data: {
        __impulse_req: true,
        id: 42,
        namespace: "dsp",
        op: "log_grid",
        payload: { start_hz: 20, end_hz: 20000, ppo: 24 },
      },
    })
  );
  await flushPromises();

  expect(
    calls.some(
      (c) =>
        c.cmd === "app_bridge_call" &&
        c.args.appId === downloaded.id &&
        c.args.namespace === "dsp" &&
        c.args.op === "log_grid",
    ),
  ).toBe(true);
  expect(replies).toEqual([
    {
      __impulse_reply: true,
      id: 42,
      ok: true,
      value: {
        appId: downloaded.id,
        namespace: "dsp",
        op: "log_grid",
        payload: { start_hz: 20, end_hz: 20000, ppo: 24 },
      },
    },
  ]);
});

test("apps store filters measurement_set apps and hands off active session to AppsTab", async () => {
  const registered = { ...sampleApp, accepts: ["measurement_set"], roles: ["analysis"] };
  const other = { ...sampleApp, id: "misc-tool", name: "Misc", accepts: [], roles: [] };
  handlers.list_apps = () => [registered, other];
  handlers.load_session_to_workspace = () => ({
    title: "AVR-X3800H",
    sample_rate: 48000,
    channels: ["FL", "SW1"],
    positions: [0],
    responses: [
      { position: 0, channel: "FL", reference_index: 64, ir_id: "pos0/FL", length: 1024 },
      { position: 0, channel: "SW1", reference_index: 64, ir_id: "pos0/SW1", length: 1024 },
    ],
    loaded_at_unix: 1000,
  });

  const { useApps } = await import("../stores/apps");
  const w = mountApp(AppsTab);
  await flushPromises();

  const store = useApps();
  await store.refreshApps();
  expect(store.measurementApps.map((a) => a.id)).toEqual(["author.room-eq"]);

  await store.openAppWithMeasurement("author.room-eq", null);
  await flushPromises();
  expect(store.activeTab).toBe("apps");
  expect(w.find("iframe").exists()).toBe(true);
  expect(w.text()).toContain("Loaded: AVR-X3800H");
});

test("in-app requestPermission prompts user and updates granted_permissions on Allow", async () => {
  const Dialog = (await import("../dialog/Dialog.vue")).default;
  const appWithNoFiles = {
    ...sampleApp,
    id: "custom-app",
    name: "Custom App",
    kind: "linked-dir",
    linked_path: "/tmp/custom-app",
    requested_permissions: ["dsp", "files"],
    granted_permissions: ["dsp"],
    url: "impulse://localhost/apps/custom-app/",
  };
  handlers.list_apps = () => [appWithNoFiles];
  handlers.set_app_permissions = (args) => ({
    ...appWithNoFiles,
    granted_permissions: args.permissions,
  });

  const dialogWrapper = mountApp(Dialog);
  const w = mountApp(AppsTab);
  await flushPromises();

  // Launch the app so the iframe & bridge are active.
  await w.findAll("button").find((b) => b.text().includes("Open"))!.trigger("click");
  await flushPromises();
  const frame = w.find("iframe");
  const replies: unknown[] = [];
  const fakeChildWindow = {
    postMessage: (data: unknown) => replies.push(data),
  } as unknown as Window;
  Object.defineProperty(frame.element, "contentWindow", { value: fakeChildWindow, configurable: true });

  // 1) Request "files" and click Allow
  window.dispatchEvent(
    new MessageEvent("message", {
      source: fakeChildWindow,
      data: {
        __impulse_req: true,
        id: 101,
        namespace: "permissions",
        op: "request",
        payload: { permission: "files", reason: "Export calibration bundle" },
      },
    }),
  );
  await flushPromises();
  expect(dialogWrapper.text()).toContain("Custom App");
  expect(dialogWrapper.text()).toContain("Export calibration bundle");
  await dialogWrapper.get("[data-testid=dialog-ok]").trigger("click");
  await flushPromises();

  expect(
    calls.some(
      (c) =>
        c.cmd === "set_app_permissions" &&
        c.args.id === "custom-app" &&
        Array.isArray(c.args.permissions) &&
        c.args.permissions.includes("files"),
    ),
  ).toBe(true);
  expect(replies[0]).toEqual({
    __impulse_reply: true,
    id: 101,
    ok: true,
    value: { permission: "files", granted: true },
  });

  // 2) Request "avr:read" and click Cancel
  window.dispatchEvent(
    new MessageEvent("message", {
      source: fakeChildWindow,
      data: {
        __impulse_req: true,
        id: 102,
        namespace: "permissions",
        op: "request",
        payload: { permission: "avr:read" },
      },
    }),
  );
  await flushPromises();
  await dialogWrapper.get("[data-testid=dialog-cancel]").trigger("click");
  await flushPromises();

  expect(replies[1]).toEqual({
    __impulse_reply: true,
    id: 102,
    ok: true,
    value: { permission: "avr:read", granted: false },
  });

  w.unmount();
  dialogWrapper.unmount();
});

test("measurement library lists entries, updates role, and loads into workspace", async () => {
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

  const w = mountApp(AppsTab);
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
