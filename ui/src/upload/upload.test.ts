import { flushPromises } from "@vue/test-utils";
import { h } from "vue";
import { mountApp } from "../test/mount";
import { calls, handlers, resetBackend } from "../test/tauri";
import Dialog from "../dialog/Dialog.vue";
import UploadTab from "./UploadTab.vue";
import { useReceivers } from "../stores/receivers";
import { useApps } from "../stores/apps";

const rx = {
  host: "192.168.1.87",
  name: "Living room",
  model: "AVR-X3800H",
  dirac_port: 36180,
  dirac_rest_port: 8090,
  audyssey_port: 1256,
};

const avrStatus = {
  host: "192.168.1.87",
  model: "AVR-X3800H",
  speaker_preset: 1,
  active_eq: "Audyssey Reference",
  channels: ["FL", "C", "FR", "SW1"],
  channel_settings: [
    { channel: "FL", distance_m: 4.1, level_db: -2.0, crossover_hz: 80 },
    { channel: "C", distance_m: 4.3, level_db: -3.0, crossover_hz: 80 },
  ],
  audyssey_available: true,
  audyssey_eq_type: "MultEQXT32",
  audyssey_dtype: "Float",
  audyssey_amp_assign: "Zone2",
  dirac_available: true,
  dirac_engine_rate_hz: 48000,
  dirac_active_slot: -1,
  dirac_filtering_enabled: false,
  dirac_slots: [
    { index: 0, name: "Existing Slot 1", occupied: true, active: false, inputs: 4, outputs: 4 },
    { index: 1, name: "", occupied: false, active: false, inputs: 4, outputs: 4 },
    { index: 2, name: "", occupied: false, active: false, inputs: 4, outputs: 4 },
  ],
  notes: [],
};

beforeEach(() => {
  resetBackend();
  handlers.discover = () => [rx];
  handlers.receiver_speakers = () => ["FL", "C", "FR", "SW1"];
  handlers.inspect_avr_upload_status = () => avrStatus;
});

afterEach(() => {
  document.body.innerHTML = "";
});

test("loads an .impcal.json file, previews filter curves, and uploads to Audyssey Preset 2", async () => {
  handlers.inspect_upload_file = () => ({
    path: "/home/me/calibration.impcal.json",
    target: "audyssey",
    format_label: "IMPULSE Calibration v1",
    title: "Living Room",
    model: "AVR-X3800H",
    created_by: "IMPULSE",
    notes: null,
    channels: [
      { channel: "FL", speaker_type: "S", distance_m: 4.1, trim_db: -2.0, crossover_hz: 80, gain_db: null, delay_ms: null, filter_taps: 1024, has_flat_curve: true },
      { channel: "SW1", speaker_type: "E", distance_m: 5.5, trim_db: -5.0, crossover_hz: null, gain_db: null, delay_ms: null, filter_taps: 704, has_flat_curve: true },
    ],
    preset: 2,
    dynamic_eq: false,
    dynamic_volume: false,
    dynamic_volume_setting: "M",
    lfc: false,
    lfc_level: 4,
    subwoofer_output: "LFE",
    lpf_for_lfe: 120,
    dirac_slot: null,
    dirac_description: null,
    dirac_filter_type: null,
    dirac_cell_count: 0,
    dirac_is_mimo: false,
    freqs_hz: [20, 100, 1000, 10000],
    traces: [
      { channel: "FL", mag_db: [0, -2, 0, -1], phase_deg: [0, 5, 0, -5], flat_mag_db: [0, -2, 0, 0] },
      { channel: "SW1", mag_db: [3, -1, -18, -24], phase_deg: [10, 0, -10, -20], flat_mag_db: [3, -1, -18, -24] },
    ],
    warnings: [],
  });
  handlers.upload_audyssey = () => ({
    target: "audyssey",
    summary: "Uploaded Room Evo to Audyssey (Preset 2)",
    filters_sent: 12,
    verified: true,
    details: ["Transferred 12 filters", "Stored in Speaker Preset 2"],
  });

  const w = mountApp({ render: () => [h(Dialog), h(UploadTab)] });
  useReceivers().select(rx);
  await flushPromises();

  await w.get("[data-testid=pick-upload-file]").trigger("click");
  await flushPromises();
  expect(w.get("[data-testid=upload-pkg-summary]").text()).toContain("Living Room");
  expect(w.find("[data-testid=filter-preview-chart]").exists()).toBe(true);

  await w.get("[data-testid=goto-target]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=preset-2]").trigger("click");
  await w.get("[data-testid=start-upload]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=dialog-ok]").trigger("click");
  await flushPromises();

  const up = calls.find((c) => c.cmd === "upload_audyssey");
  expect(up?.args.req).toMatchObject({ host: "192.168.1.87", preset: 2 });
  expect(w.get("[data-testid=upload-success]").text()).toContain("Preset 2");

  // Handoff to Post-EQ Verification switches tab to measure
  await w.get("[data-testid=verify-post-eq]").trigger("click");
  expect(useApps().activeTab).toBe("measure");
  expect(useApps().postEqVerifyNonce).toBeGreaterThan(0);
});

test("edits .ady HF roll-off, midrange compensation, curtain, and Dynamic EQ ref offset", async () => {
  handlers.inspect_upload_file = (args) => {
    const opts = args.options as { hf_rolloff_type?: number; channels?: Record<string, { midrange_compensation?: boolean; rolloff_hz?: number }> } | null;
    return {
      path: "/home/me/room.ady",
      target: "audyssey",
      is_ady: true,
      hf_rolloff_type: opts?.hf_rolloff_type ?? 1,
      pair_lr_hpf: true,
      format_label: "Audyssey (.ady)",
      title: "Living Room ADY",
      model: "AVR-X3800H",
      created_by: "IMPULSE",
      notes: null,
      channels: [
        {
          channel: "FL",
          speaker_type: "S",
          distance_m: 4.0,
          trim_db: -2.0,
          crossover_hz: 80,
          midrange_compensation: opts?.channels?.FL?.midrange_compensation ?? false,
          rolloff_hz: opts?.channels?.FL?.rolloff_hz ?? 20000,
          gain_db: null,
          delay_ms: null,
          filter_taps: 1024,
          has_flat_curve: true,
        },
        {
          channel: "FR",
          speaker_type: "S",
          distance_m: 4.0,
          trim_db: -2.0,
          crossover_hz: 80,
          midrange_compensation: opts?.channels?.FR?.midrange_compensation ?? false,
          rolloff_hz: opts?.channels?.FR?.rolloff_hz ?? 20000,
          gain_db: null,
          delay_ms: null,
          filter_taps: 1024,
          has_flat_curve: true,
        },
      ],
      preset: 1,
      dynamic_eq: true,
      dynamic_eq_ref_level: 0,
      dynamic_volume: false,
      dynamic_volume_setting: "M",
      lfc: true,
      lfc_level: 4,
      subwoofer_output: "LFE",
      lpf_for_lfe: 120,
      dirac_slot: null,
      dirac_description: null,
      dirac_filter_type: null,
      dirac_cell_count: 0,
      dirac_is_mimo: false,
      freqs_hz: [20, 1000, 10000],
      traces: [{ channel: "FL", mag_db: [0, 0, -2], phase_deg: [0, 0, 0], flat_mag_db: [0, 0, 0] }],
      warnings: [],
    };
  };
  handlers.upload_audyssey = () => ({
    target: "audyssey",
    summary: "Uploaded Living Room ADY",
    filters_sent: 6,
    verified: true,
    details: [],
  });

  const w = mountApp({ render: () => [h(Dialog), h(UploadTab)] });
  useReceivers().select(rx);
  await flushPromises();

  await w.get("[data-testid=pick-upload-file]").trigger("click");
  await flushPromises();

  expect(w.find("[data-testid=ady-filter-options]").exists()).toBe(true);
  await w.get("[data-testid=ady-hf-rolloff]").setValue("2");
  await w.get("[data-testid=mrc-FL]").setValue(true);
  // Stereo pair sync: changing FL crossover to 100 Hz also updates FR; out-of-range trim clamps to -12..+12 in 0.5 dB steps.
  await w.get('select[aria-label="FL crossover"]').setValue("100");
  const flTrim = w.get('input[aria-label="FL trim"]');
  await flTrim.setValue("-2.3");
  await flTrim.trigger("blur");
  await flushPromises();

  expect(
    calls.some(
      (c) =>
        c.cmd === "inspect_upload_file" &&
        (c.args.options as { hf_rolloff_type?: number })?.hf_rolloff_type === 2,
    ),
  ).toBe(true);

  await w.get("[data-testid=goto-target]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=audy-dyneq-ref]").setValue("10");
  await w.get("[data-testid=audy-lfc-level]").setValue("6");
  await w.get("[data-testid=start-upload]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=dialog-ok]").trigger("click");
  await flushPromises();

  const up = calls.find((c) => c.cmd === "upload_audyssey");
  expect(up?.args.req).toMatchObject({
    dynamic_eq: true,
    dynamic_eq_ref_level: 10,
    lfc: true,
    lfc_level: 6,
    options: {
      hf_rolloff_type: 2,
      channels: {
        FL: { midrange_compensation: true, crossover_hz: 100, trim_db: -2.5 },
        FR: { crossover_hz: 100 },
      },
    },
  });
});

test("Dirac upload requires explicit overwrite confirmation on an occupied slot and uploads to empty Slot 2", async () => {
  handlers.inspect_upload_file = () => ({
    path: "/home/me/dirac.impcal.json",
    target: "dirac",
    format_label: "IMPULSE Dirac v1",
    title: "Dirac MIMO",
    model: null,
    created_by: "Python",
    notes: null,
    channels: [
      { channel: "FL", speaker_type: null, distance_m: null, trim_db: null, crossover_hz: null, gain_db: 0, delay_ms: 0, filter_taps: 256, has_flat_curve: false },
    ],
    preset: null,
    dynamic_eq: false,
    dynamic_volume: false,
    dynamic_volume_setting: "M",
    lfc: false,
    lfc_level: 4,
    subwoofer_output: null,
    lpf_for_lfe: null,
    dirac_slot: 0,
    dirac_description: "MIMO",
    dirac_filter_type: "Dirac Live",
    dirac_cell_count: 12,
    dirac_is_mimo: true,
    freqs_hz: [20, 100, 1000, 10000],
    traces: [{ channel: "FL", mag_db: [0, 0, 0, 0], phase_deg: [0, 0, 0, 0], flat_mag_db: null }],
    warnings: [],
  });
  handlers.upload_dirac = () => ({
    target: "dirac",
    summary: 'Uploaded "Dirac MIMO" to Dirac Slot 2',
    filters_sent: 12,
    verified: true,
    details: ["Slot 2 committed"],
  });

  const w = mountApp({ render: () => [h(Dialog), h(UploadTab)] });
  useReceivers().select(rx);
  await flushPromises();

  await w.get("[data-testid=pick-upload-file]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=goto-target]").trigger("click");
  await flushPromises();

  // Slot 0 is occupied -> Upload disabled until overwrite is checked OR empty Slot 1 is chosen
  expect(w.get("[data-testid=start-upload]").attributes("disabled")).toBeDefined();
  await w.get("[data-testid=dirac-slot-1]").trigger("click");
  await flushPromises();
  expect(w.get("[data-testid=start-upload]").attributes("disabled")).toBeUndefined();

  await w.get("[data-testid=start-upload]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=dialog-ok]").trigger("click");
  await flushPromises();

  const up = calls.find((c) => c.cmd === "upload_dirac");
  expect(up?.args.req).toMatchObject({ host: "192.168.1.87", dirac_port: 36180, slot: 1, name: "Dirac MIMO" });
  expect(w.get("[data-testid=upload-success]").text()).toContain("Slot 2");
});

test("adopts a calibration staged from a hosted app into Load & Inspect", async () => {
  const w = mountApp({ render: () => [h(Dialog), h(UploadTab)] });
  useReceivers().select(rx);
  await flushPromises();

  useApps().stageUploadForReview({
    path: "/tmp/staged-app.impcal.json",
    target: "audyssey",
    format_label: "IMPULSE Audyssey v1",
    title: "Staged From App",
    model: "AVR-X3800H",
    created_by: "DSP Sandbox",
    notes: null,
    channels: [
      { channel: "FL", speaker_type: "S", distance_m: 4.0, trim_db: -1.5, crossover_hz: 80, gain_db: null, delay_ms: null, filter_taps: 1024, has_flat_curve: false },
    ],
    preset: 2,
    dynamic_eq: false,
    dynamic_volume: false,
    dynamic_volume_setting: "M",
    lfc: false,
    lfc_level: 4,
    subwoofer_output: "LFE",
    lpf_for_lfe: 120,
    dirac_slot: null,
    dirac_description: null,
    dirac_filter_type: null,
    dirac_cell_count: 0,
    dirac_is_mimo: false,
    freqs_hz: [20, 100, 1000, 10000],
    traces: [{ channel: "FL", mag_db: [0, 0, 0, 0], phase_deg: [0, 0, 0, 0], flat_mag_db: null }],
    warnings: [],
  });
  await flushPromises();

  expect(useApps().activeTab).toBe("upload");
  expect(w.get("[data-testid=upload-pkg-summary]").text()).toContain("Staged From App");
  expect(w.find("[data-testid=filter-preview-chart]").exists()).toBe(true);
});
