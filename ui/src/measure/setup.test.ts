import { flushPromises, mount } from "@vue/test-utils";
import PrimeVue from "primevue/config";
import { mountApp } from "../test/mount";
import { h } from "vue";
import { handlers, calls, resetBackend } from "../test/tauri";
import Dialog from "../dialog/Dialog.vue";
import ReceiverPanel from "./ReceiverPanel.vue";
import { useReceivers } from "../stores/receivers";
import MicChoice from "./MicChoice.vue";
import UsbSetup from "./UsbSetup.vue";
import CoreelecSetup from "./CoreelecSetup.vue";
import MiniDspWiringPanel from "./MiniDspWiringPanel.vue";
import MiniDspRawGoalPanel from "./MiniDspRawGoalPanel.vue";
import { useMiniDsp } from "../stores/minidsp";
import type { ReceiverInfo, SessionView } from "../api";

const rx: ReceiverInfo = { host: "192.168.1.87", name: "Living room", model: "AVR-X3800H", dirac_port: 36180, dirac_rest_port: 8080, audyssey_port: 1256 };
const view = (kind: string): SessionView => ({ kind, receiver: "AVR-X3800H", channels: [], positions: [], next_position: 0, can_finish: false, restore_blocked: false, ended: null, level_ready: kind !== "usb", level_db: null, stimulus_gains: [] });

function withDialog(component: object, props: object = {}) {
  return mountApp({ render: () => [h(Dialog), h(component, props)] });
}

beforeEach(() => {
  localStorage.clear();
  resetBackend();
});
afterEach(() => (document.body.innerHTML = ""));

test("ReceiverPanel lists discovered receivers and looks up a manual IP", async () => {
  handlers.discover = ({ host }) => (host ? [{ ...rx, host: host as string }] : [rx]);
  const w = mountApp(ReceiverPanel);
  await flushPromises();
  expect(w.text()).toContain("AVR-X3800H");
  expect(w.text()).toContain("192.168.1.87");
  await w.get("[data-testid=manual-ip]").setValue("10.0.0.5");
  await w.get("[data-testid=manual-find]").trigger("click");
  await flushPromises();
  expect(calls.at(-1)).toEqual({ cmd: "discover", args: { host: "10.0.0.5" } });
  await w.get(`[data-testid="receiver-10.0.0.5"]`).trigger("click");
  expect(w.emitted("select")?.at(-1)?.[0]).toMatchObject({ host: "10.0.0.5" });
});

test("ReceiverPanel shows the backend's error for a bad IP", async () => {
  handlers.discover = ({ host }) => {
    if (host) throw '"nope" is not an IP address';
    return [];
  };
  const w = mountApp(ReceiverPanel);
  await flushPromises();
  expect(w.text()).toContain("No receiver answered");
  await w.get("[data-testid=manual-ip]").setValue("nope");
  await w.get("[data-testid=manual-find]").trigger("click");
  await flushPromises();
  expect(w.text()).toContain('"nope" is not an IP address');
});

test("MicChoice selects Audyssey, Dirac, or CoreELEC without starting a session prematurely", async () => {
  const w = withDialog(MicChoice, { receiver: rx });
  await w.get("[data-testid=mic-audyssey]").trigger("click");
  await flushPromises();
  expect(w.findComponent(MicChoice).emitted("audyssey")).toHaveLength(1);
  expect(calls.some((c) => c.cmd === "start_audyssey")).toBe(false);
  await w.get("[data-testid=mic-usb]").trigger("click");
  expect(w.findComponent(MicChoice).emitted("usb")).toHaveLength(1);
  await w.get("[data-testid=mic-coreelec]").trigger("click");
  expect(w.findComponent(MicChoice).emitted("coreelec")).toHaveLength(1);
  w.unmount();
});

test("UsbSetup marks direct devices, runs a mic check, and starts the session quiet for the level check", async () => {
  handlers.capture_devices = () => [
    { name: "UMIK-1", id: "hw:CARD=U18dB,DEV=0" },
    { name: "UMIK-1", id: "pipewire" },
  ];
  handlers.mic_check = () => ({
    stream: { device: "UMIK-1", rate: 48000, device_channels: 1, channel: 1, sample_format: "i32", exclusive: true },
    frames: 144000, seconds: 3, peak_dbfs: -48.2, clipped: 0, integrity_ok: true, errors: [],
  });
  handlers.start_usb = () => view("usb");
  const w = withDialog(UsbSetup, { receiver: rx });
  await flushPromises();
  const options = w.findAll("[data-testid=device] [role=option]").map((o) => o.text());
  expect(options[0]).toContain("direct");
  expect(options[1]).not.toContain("direct");

  expect(w.find("[data-testid=volume]").exists()).toBe(false); // the level check sets the volume

  await w.get("[data-testid=mic-check]").trigger("click");
  await flushPromises();
  expect(w.text()).toContain("integrity ok");
  expect(w.text()).toContain("-48.2 dBFS");

  await w.get("[data-testid=start-usb]").trigger("click");
  await flushPromises();
  const start = calls.filter((c) => c.cmd === "start_usb").at(-1)!;
  expect(start.args.cfg).toEqual({ host: "192.168.1.87", device: "hw:CARD=U18dB,DEV=0", channel: 1, exclusive: true, level_db: -35, calibration: null });
  expect(w.findComponent(UsbSetup).emitted("started")?.[0]?.[0]).toMatchObject({ kind: "usb" });
  w.unmount();
});

test("ReceiverPanel shows only receivers, not other network devices", async () => {
  handlers.discover = () => [
    rx,
    { host: "192.168.1.128", name: "Ceiling", model: null, dirac_port: null, dirac_rest_port: null, audyssey_port: null },
  ];
  const w = mountApp(ReceiverPanel);
  await flushPromises();
  expect(w.findAll("[data-testid^=receiver-]").map((b) => b.text())).toEqual([expect.stringContaining("AVR-X3800H")]);
  expect(w.text()).not.toContain("Ceiling");
  expect(w.text()).not.toContain("other network");
});

test("ReceiverPanel selects the receiver box that is clicked", async () => {
  handlers.discover = () => [rx, { ...rx, host: "192.168.1.88", model: "SR8015" }];
  const w = mountApp(ReceiverPanel);
  await flushPromises();
  await w.get(`[data-testid="receiver-192.168.1.88"]`).trigger("click");
  expect(useReceivers().selected?.host).toBe("192.168.1.88");
  expect(w.get(`[data-testid="receiver-192.168.1.88"]`).attributes("aria-pressed")).toBe("true");
  expect(w.get(`[data-testid="receiver-192.168.1.87"]`).attributes("aria-pressed")).toBe("false");
  expect(w.emitted("select")?.at(-1)?.[0]).toMatchObject({ host: "192.168.1.88" });
});

test("ReceiverPanel picks the receiver when exactly one answers the first search", async () => {
  handlers.discover = () => [rx, { host: "192.168.1.128", name: "HEOS Link", model: null, dirac_port: null, dirac_rest_port: null, audyssey_port: null }];
  const w = mountApp(ReceiverPanel);
  await flushPromises();
  expect(w.emitted("select")?.[0]?.[0]).toMatchObject({ host: "192.168.1.87" });
});

test("ReceiverPanel does not pick when several receivers answer, or after coming back to it", async () => {
  handlers.discover = () => [rx, { ...rx, host: "192.168.1.88", model: "SR8015" }];
  const w = mountApp(ReceiverPanel);
  await flushPromises();
  expect(w.emitted("select")).toBeUndefined();

  // One receiver, but the user came back to change it: stay on the list.
  handlers.discover = () => [rx];
  const first = mountApp(ReceiverPanel);
  await flushPromises();
  expect(first.emitted("select")).toHaveLength(1);
  first.unmount();
  const again = mount(ReceiverPanel, { attachTo: document.body, global: { plugins: [[PrimeVue, { unstyled: true }]] } });
  await flushPromises();
  expect(again.emitted("select")).toBeUndefined();
});

test("CoreelecSetup discovers CoreELEC via mDNS, tests Kodi connectivity, and starts a post-EQ session", async () => {
  handlers.capture_devices = () => [{ name: "UMIK-1", id: "hw:CARD=U18dB,DEV=0" }];
  handlers.discover_coreelec = () => [
    { name: "CoreELEC", host: "192.168.1.50", port: 8080, hostname: "CoreELEC.local", http_advertised: true },
  ];
  handlers.test_coreelec = () => "Kodi 21.1 (pong)";
  handlers.start_coreelec = () => view("coreelec");
  const w = withDialog(CoreelecSetup, { receiver: rx });
  await flushPromises();

  expect(w.get(`[data-testid="coreelec-device-192.168.1.50"]`).attributes("aria-pressed")).toBe("true");
  expect(w.find("[data-testid=kodi-auth]").exists()).toBe(false);
  expect(w.get("[data-testid=kodi-status]").text()).toContain("Kodi 21.1 (pong)");
  await w.get("[data-testid=test-coreelec]").trigger("click");
  await flushPromises();
  expect(calls.find((c) => c.cmd === "test_coreelec")?.args).toEqual({
    host: "192.168.1.50",
    port: 8080,
    user: null,
    password: null,
  });
  expect(w.find("[data-testid=kodi-auth]").exists()).toBe(false);

  await w.get("[data-testid=start-coreelec]").trigger("click");
  await flushPromises();
  const start = calls.filter((c) => c.cmd === "start_coreelec").at(-1)!;
  expect(start.args.cfg).toEqual({
    mode: "post_eq",
    kodi_host: "192.168.1.50",
    kodi_port: 8080,
    kodi_user: null,
    kodi_password: null,
    layout: "5.1",
    sweep_level_dbfs: -12,
    lfe_offset_db: -10,
    receiver_host: "192.168.1.87",
    device: "hw:CARD=U18dB,DEV=0",
    channel: 1,
    exclusive: true,
    calibration: null,
  });
  expect(w.findComponent(CoreelecSetup).emitted("started")?.[0]?.[0]).toMatchObject({ kind: "coreelec" });
  w.unmount();
});

test("CoreelecSetup seamlessly uses AVR Atmos layout without exposing format or clip-bank controls", async () => {
  handlers.capture_devices = () => [{ name: "UMIK-1", id: "hw:CARD=U18dB,DEV=0" }];
  handlers.discover_coreelec = () => [
    { name: "CoreELEC", host: "192.168.1.50", port: 8080, hostname: "CoreELEC.local", http_advertised: true },
  ];
  handlers.start_coreelec = () => view("coreelec");
  const w = withDialog(CoreelecSetup, {
    receiver: rx,
    avrSpeakers: ["FL", "C", "FR", "SRA", "SBR", "SBL", "SLA", "TFL", "TFR", "TRL", "TRR", "SW1", "SW2"],
  });
  await flushPromises();

  expect(w.find("[data-testid=transport-atmos]").exists()).toBe(false);
  expect(w.find("[data-testid=coreelec-layout]").exists()).toBe(false);
  expect(w.get("[data-testid=detected-layout]").text()).toContain("TFL, TFR, TRL, TRR, SW1");

  await w.get("[data-testid=start-coreelec]").trigger("click");
  await flushPromises();
  expect(calls.find((c) => c.cmd === "start_coreelec")?.args?.cfg).toMatchObject({
    layout: "7.1",
    atmos_speakers: ["FL", "C", "FR", "SRA", "SBR", "SBL", "SLA", "TFL", "TFR", "TRL", "TRR", "SW1"],
  });
  w.unmount();
});

test("MicChoice disables Audyssey and Dirac options during Post-EQ verification while keeping them visible", async () => {
  const w = withDialog(MicChoice, { receiver: rx, goal: "post_eq", selected: "coreelec" });
  expect(w.get("[data-testid=mic-audyssey]").attributes("disabled")).toBeDefined();
  expect(w.get("[data-testid=mic-usb]").attributes("disabled")).toBeDefined();
  expect(w.get("[data-testid=mic-coreelec]").attributes("disabled")).toBeUndefined();
  w.unmount();
});

test("MicChoice disables AVR Dirac sweep when the receiver has no Dirac port", async () => {
  const noDirac: ReceiverInfo = { ...rx, model: "AVR-X2800H", dirac_port: null, dirac_rest_port: null };
  const w = withDialog(MicChoice, { receiver: noDirac });
  expect(w.get("[data-testid=mic-usb]").attributes("disabled")).toBeDefined();
  expect(w.get("[data-testid=mic-usb]").text()).toContain("does not support Dirac sweeps");
  expect(w.get("[data-testid=mic-coreelec]").attributes("disabled")).toBeUndefined();
  w.unmount();
});

test("CoreelecSetup only shows username and password when Kodi returns HTTP 401", async () => {
  handlers.capture_devices = () => [{ name: "UMIK-1", id: "hw:CARD=U18dB,DEV=0" }];
  handlers.discover_coreelec = () => [
    { name: "CoreELEC", host: "192.168.1.50", port: 8080, hostname: "CoreELEC.local", http_advertised: true },
  ];
  handlers.test_coreelec = ({ user, password }) => {
    if (user === "kodi" && password === "secret") return "Kodi 21.2 (pong)";
    throw "HTTP 401 from Kodi: authentication required (check Kodi web-server username/password)";
  };
  handlers.start_coreelec = () => view("coreelec");
  const w = withDialog(CoreelecSetup, { receiver: rx });
  await flushPromises();

  // Auto-probe detected HTTP 401 -> credentials prompt revealed automatically, Start disabled until entered
  expect(w.find("[data-testid=kodi-auth]").exists()).toBe(true);
  expect(w.get("[data-testid=kodi-status]").text()).toContain("Authentication required");
  expect(w.get("[data-testid=start-coreelec]").attributes("disabled")).toBeDefined();

  await w.get("[data-testid=kodi-user]").setValue("kodi");
  await w.get("[data-testid=kodi-password]").setValue("secret");
  await w.get("[data-testid=test-coreelec]").trigger("click");
  await flushPromises();
  expect(w.get("[data-testid=kodi-status]").text()).toContain("Connected: Kodi 21.2 (pong)");
  expect(w.get("[data-testid=start-coreelec]").attributes("disabled")).toBeUndefined();

  await w.get("[data-testid=start-coreelec]").trigger("click");
  await flushPromises();
  expect(calls.find((c) => c.cmd === "start_coreelec")?.args?.cfg).toMatchObject({
    kodi_user: "kodi",
    kodi_password: "secret",
  });
  w.unmount();
});

test("ReceiverPanel shows discovered non-Denon AVRs (Yamaha, Onkyo, Anthem, etc.) in the same receiver list", async () => {
  handlers.discover = () => [
    {
      host: "192.168.1.90",
      name: "Theater",
      model: "RX-A6A",
      manufacturer: "Yamaha",
      brand: "yamaha",
      dirac_port: null,
      dirac_rest_port: null,
      audyssey_port: null,
      control_protocol: "yamaha_yxc",
      control_port: 80,
    },
    {
      host: "192.168.1.91",
      name: "Media Room",
      model: "TX-RZ50",
      manufacturer: "Onkyo",
      brand: "onkyo",
      dirac_port: 36180,
      dirac_rest_port: 8090,
      audyssey_port: null,
      control_protocol: "eiscp",
      control_port: 60128,
    },
  ];
  const w = mountApp(ReceiverPanel);
  await flushPromises();

  expect(w.get(`[data-testid="receiver-192.168.1.90"]`).text()).toContain("RX-A6A");
  expect(w.get(`[data-testid="receiver-192.168.1.90"]`).text()).toContain("YXC");
  expect(w.get(`[data-testid="receiver-192.168.1.91"]`).text()).toContain("TX-RZ50");
  expect(w.get(`[data-testid="receiver-192.168.1.91"]`).text()).toContain("Dirac");
  expect(w.get(`[data-testid="receiver-192.168.1.91"]`).text()).toContain("eISCP");

  await w.get(`[data-testid="receiver-192.168.1.90"]`).trigger("click");
  expect(w.emitted("select")?.at(-1)?.[0]).toMatchObject({ host: "192.168.1.90", brand: "yamaha" });
});

test("CoreelecSetup supports Atmos layout presets for discovered non-Denon AVRs", async () => {
  handlers.capture_devices = () => [{ name: "UMIK-1", id: "hw:CARD=U18dB,DEV=0" }];
  handlers.discover_coreelec = () => [
    { name: "CoreELEC", host: "192.168.1.50", port: 8080, hostname: "CoreELEC.local", http_advertised: true },
  ];
  handlers.test_coreelec = () => "Kodi 21.1 (pong)";
  handlers.start_coreelec = () => view("coreelec");

  const discoveredYamaha: ReceiverInfo = {
    host: "192.168.1.90",
    name: "Theater",
    model: "RX-A6A",
    manufacturer: "Yamaha",
    brand: "yamaha",
    dirac_port: null,
    dirac_rest_port: null,
    audyssey_port: null,
    control_protocol: "yamaha_yxc",
    control_port: 80,
  };
  const w = withDialog(CoreelecSetup, { receiver: discoveredYamaha, mode: "raw" });
  await flushPromises();

  await w.get("[data-testid=coreelec-layout]").setValue("7.1.4");
  await w.get("[data-testid=start-coreelec]").trigger("click");
  await flushPromises();

  expect(calls.find((c) => c.cmd === "start_coreelec")?.args?.cfg).toMatchObject({
    mode: "raw",
    receiver_host: "192.168.1.90",
    avr_brand: "yamaha",
    layout: "7.1",
    atmos_speakers: ["FL", "C", "FR", "SRA", "SBR", "SBL", "SLA", "TFL", "TFR", "TRL", "TRR", "SW1"],
  });
  w.unmount();
});

test("MicChoice disables Audyssey and Dirac sweeps when a discovered receiver has neither", async () => {
  const discoveredAnthem: ReceiverInfo = {
    host: "192.168.1.92",
    name: "Anthem",
    model: "MRX 740",
    manufacturer: "Anthem",
    brand: "anthem",
    dirac_port: null,
    dirac_rest_port: null,
    audyssey_port: null,
    control_protocol: "anthem_ip",
    control_port: 14999,
  };
  const w = withDialog(MicChoice, { receiver: discoveredAnthem, goal: "raw", selected: "coreelec" });
  expect(w.get("[data-testid=mic-audyssey]").attributes("disabled")).toBeDefined();
  expect(w.get("[data-testid=mic-usb]").attributes("disabled")).toBeDefined();
  expect(w.get("[data-testid=mic-coreelec]").attributes("disabled")).toBeUndefined();
  w.unmount();
});

test("MiniDspWiringPanel & MiniDspRawGoalPanel keep wiring in Step 1 and raw preset bypasses in Step 2 with write-only confirmation", async () => {
  handlers.capture_devices = () => [{ name: "UMIK-1", id: "hw:CARD=U18dB,DEV=0" }];
  handlers.discover_coreelec = () => [
    { name: "CoreELEC", host: "192.168.1.50", port: 8080, hostname: "CoreELEC.local", http_advertised: true },
  ];
  handlers.test_coreelec = () => "Kodi 21.1 (pong)";
  // Single MiniDSP host with TWO attached USB MiniDSPs: a 2x4HD (#0) and an 8-ch Flex HT (#1)
  handlers.probe_minidsp = ({ host }) => [
    {
      host: host as string,
      port: 5380,
      device_index: 0,
      summary: {
        url: "usb:0",
        version: { hw_id: 10, fw_major: 1, fw_minor: 85, dsp_version: 100, serial: 100001 },
        product_name: "2x4HD",
      },
      status: {
        master: { preset: 0, source: "Analog", volume: 0, mute: false, dirac: null },
        input_levels: [-99, -99],
        output_levels: [-99, -99, -99, -99],
      },
      profile: {
        model: "2x4HD",
        inputs: 2,
        outputs: 4,
        dsp_rate_hz: 96000,
        preset_count: 4,
        output_peq_bands: 10,
        output_crossover_groups: 2,
        max_delay_ms: 80,
        total_fir_taps: 4096,
        max_fir_taps_per_output: 2048,
        has_dirac: false,
        supports_config_readback: false,
      },
    },
    {
      host: host as string,
      port: 5380,
      device_index: 1,
      summary: {
        url: "usb:1",
        version: { hw_id: 10, fw_major: 1, fw_minor: 85, dsp_version: 100, serial: 100002 },
        product_name: "Flex HT",
      },
      status: {
        master: { preset: 1, source: "Usb", volume: 0, mute: false, dirac: false },
        input_levels: [-90, -90, -90, -90, -90, -90, -90, -90],
        output_levels: [-90, -90, -90, -90, -90, -90, -90, -90],
      },
      profile: {
        model: "Flex HT",
        inputs: 8,
        outputs: 8,
        dsp_rate_hz: 48000,
        preset_count: 4,
        output_peq_bands: 10,
        output_crossover_groups: 2,
        max_delay_ms: 80,
        total_fir_taps: 0,
        max_fir_taps_per_output: 0,
        has_dirac: true,
        supports_config_readback: false,
      },
    },
  ];
  handlers.start_coreelec = () => view("coreelec");

  const avrSpeakers = ["FL", "C", "FR", "SRA", "SLA", "SW1"];
  const w = mountApp({
    render: () => [
      h(MiniDspWiringPanel, { avrChannels: avrSpeakers, expanded: true }),
      h(MiniDspRawGoalPanel),
      h(CoreelecSetup, { receiver: rx, mode: "raw", avrSpeakers }),
      h(Dialog),
    ],
  });
  await flushPromises();

  // Connect single MiniDSP host -> loads BOTH attached MiniDSPs unassigned (no assumed subwoofer defaults, no fake signal badge)
  await w.get("[data-testid=minidsp-host]").setValue("192.168.1.100");
  await w.get("[data-testid=minidsp-connect]").trigger("click");
  await flushPromises();
  expect(w.find("[data-testid=minidsp-tab-0]").exists()).toBe(true);
  expect(w.find("[data-testid=minidsp-tab-1]").exists()).toBe(true);
  expect(w.text()).not.toContain("Signal active");
  expect(useMiniDsp().rig[0].config.input_channels).toEqual([null, null]);
  expect(useMiniDsp().buildProgram(avrSpeakers).warnings).toHaveLength(0);

  // On unit 0 (2x4HD), map In 1 = FL, In 2 = FR and sum BOTH into Out 3
  await w.get("[data-testid=minidsp-in-0-0]").setValue("FL");
  await w.get("[data-testid=minidsp-in-0-1]").setValue("FR");
  await flushPromises();
  await w.get("[data-testid=minidsp-cell-0-0-2]").trigger("click");
  await w.get("[data-testid=minidsp-cell-0-1-2]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=minidsp-master-vol-0]").setValue("-16");
  await w.get("[data-testid=minidsp-out-gain-0-2]").setValue("-2");
  await flushPromises();
  expect(w.get("[data-testid=minidsp-cell-0-0-2]").classes()).toContain("on");
  expect(w.get("[data-testid=minidsp-cell-0-1-2]").classes()).toContain("on");

  // Unplugging an input cleans up crosspoints & unused outputs without warnings
  await w.get("[data-testid=minidsp-in-0-1]").setValue("");
  await flushPromises();
  expect(useMiniDsp().buildProgram(avrSpeakers).warnings).toHaveLength(0);
  await w.get("[data-testid=minidsp-in-0-1]").setValue("FR");
  await flushPromises();
  await w.get("[data-testid=minidsp-cell-0-1-2]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=minidsp-out-gain-0-2]").setValue("-2");
  await flushPromises();

  // Switch to tab 1 (Flex HT) and disable it in the signal chain
  await w.get("[data-testid=minidsp-tab-1]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=minidsp-enable-1] input").setValue(false);
  await w.get("[data-testid=minidsp-tab-0]").trigger("click");
  await flushPromises();

  // In Step 2's MiniDspRawGoalPanel: bypass checkboxes hidden until user chooses Bypass MiniDSP filters
  expect(w.find("[data-testid=minidsp-bypass-inpeq-0]").exists()).toBe(false);

  // Selecting Bypass MiniDSP filters opens the modal with preset picker; Cancel reverts safely
  await w.get("[data-testid=minidsp-mode-raw]").trigger("click");
  await flushPromises();
  expect(document.body.textContent).toContain("cannot read back");
  const modalCancel = document.body.querySelector("[data-testid=dialog-cancel]") as HTMLElement;
  modalCancel.click();
  await flushPromises();
  expect(useMiniDsp().rig[0].config.safety.raw_prep_mode).toBe("mute_solo_only");

  // Re-open modal, pick Preset 3 (index 2) directly inside the modal, and confirm
  await w.get("[data-testid=minidsp-mode-raw]").trigger("click");
  await flushPromises();
  const modalSelect = document.body.querySelector("[data-testid=minidsp-modal-preset]") as HTMLSelectElement;
  expect(modalSelect).toBeTruthy();
  modalSelect.value = "2";
  modalSelect.dispatchEvent(new Event("change"));
  await flushPromises();
  const modalOk = document.body.querySelector("[data-testid=dialog-ok]") as HTMLElement;
  expect(modalOk.textContent).toContain("Use Preset 3");
  modalOk.click();
  await flushPromises();
  expect(useMiniDsp().rig[0].config.safety.confirm_overwrite_preset).toBe(true);
  expect(w.find("[data-testid=minidsp-bypass-inpeq-0]").exists()).toBe(true);

  await w.get("[data-testid=start-coreelec]").trigger("click");
  await flushPromises();
  const cfg = calls.find((c) => c.cmd === "start_coreelec")?.args?.cfg as { minidsp_units?: any[] };
  expect(cfg.minidsp_units).toHaveLength(1);
  expect(cfg.minidsp_units?.[0].routing).toEqual(
    expect.arrayContaining([
      expect.objectContaining({ input_index: 0, output_index: 2, enabled: true }),
      expect.objectContaining({ input_index: 1, output_index: 2, enabled: true }),
    ]),
  );
  expect(cfg.minidsp_units?.[0].master_volume_db).toBe(-16);
  expect(cfg.minidsp_units?.[0].outputs[2]).toMatchObject({
    output_index: 2,
    gain_db: -2,
  });
  expect(cfg.minidsp_units?.[0].safety).toMatchObject({
    preserve_compressors: true,
    preserve_crossovers: true,
    preserve_input_peq: true,
    raw_prep_mode: "prepare_dedicated_preset",
    target_preset: 2,
    confirm_overwrite_preset: true,
  });
  useMiniDsp().reset();
  w.unmount();
});

test("MicChoice allows Audyssey and Dirac mics with MiniDSP when keeping MiniDSP filters active", async () => {
  const w = withDialog(MicChoice, {
    receiver: rx,
    goal: "raw",
    hasMiniDsp: true,
    requiresCoreelecForMiniDsp: false,
    selected: "audyssey",
  });
  expect(w.get("[data-testid=mic-audyssey]").attributes("disabled")).toBeUndefined();
  expect(w.get("[data-testid=mic-usb]").attributes("disabled")).toBeUndefined();
  expect(w.get("[data-testid=mic-coreelec]").attributes("disabled")).toBeUndefined();
  w.unmount();

  const wBypass = withDialog(MicChoice, {
    receiver: rx,
    goal: "raw",
    hasMiniDsp: true,
    requiresCoreelecForMiniDsp: true,
    selected: "coreelec",
  });
  expect(wBypass.get("[data-testid=mic-audyssey]").attributes("disabled")).toBeDefined();
  expect(wBypass.get("[data-testid=mic-usb]").attributes("disabled")).toBeDefined();
  expect(wBypass.get("[data-testid=mic-coreelec]").attributes("disabled")).toBeUndefined();
  wBypass.unmount();
});
