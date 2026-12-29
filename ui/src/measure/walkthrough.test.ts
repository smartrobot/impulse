import { flushPromises, type VueWrapper } from "@vue/test-utils";
import { mountApp } from "../test/mount";
import { h } from "vue";
import { handlers, calls, eventListeners, resetBackend } from "../test/tauri";
import Dialog from "../dialog/Dialog.vue";
import MeasureTab from "./MeasureTab.vue";
import type { PositionView, SessionView } from "../api";

const pos = (position: number, state: PositionView["state"] = "ok", extra: Partial<PositionView["report"]> = {}): PositionView => ({
  position,
  state,
  report: { position, channels: [{ id: "FL", measured: true, note: "S" }, { id: "C", measured: true, note: "S" }], warnings: [], failed: null, receiver_restored: null, peak_dbfs: null, ...extra },
});

const view = (over: Partial<SessionView> = {}): SessionView => ({
  kind: "audyssey", receiver: "AVR-X3800H", channels: ["FL", "C"], positions: [], next_position: 0,
  can_finish: false, restore_blocked: false, ended: null, level_ready: true, level_db: null, stimulus_gains: [], ...over,
});

async function tab(initial: SessionView) {
  handlers.session_view = () => initial;
  handlers.discover = () => [];
  const w = mountApp({ render: () => [h(Dialog), h(MeasureTab)] });
  await flushPromises();
  return w;
}

const ok = async (w: VueWrapper<any>) => {
  await w.get("[data-testid=dialog-ok]").trigger("click");
  await flushPromises();
};

beforeEach(() => resetBackend());
afterEach(() => (document.body.innerHTML = ""));

test("position 1 shows where to put the mic and measures without a pop-up", async () => {
  const w = await tab(view());
  handlers.measure = ({ position }) => view({ positions: [pos(position as number)], next_position: 1, can_finish: true });
  const card = w.get("[data-testid=guide]").text();
  expect(card).toContain("Position 1");
  expect(card).toContain("ear height");
  expect(card).toContain("pointing straight up");
  expect(card).toContain("centred between the left and right speakers");
  await w.get("[data-testid=measure-position]").trigger("click");
  await flushPromises();
  expect(w.find("[data-testid=dialog-ok]").exists()).toBe(false);
  expect(calls.find((c) => c.cmd === "measure")?.args).toEqual({ position: 0 });
  expect(w.get("[data-testid=guide]").text()).toContain("Position 1 done");
});

test("after a position, Add another position shows the next position's own steps", async () => {
  const w = await tab(view());
  handlers.measure = ({ position }) =>
    position === 0
      ? view({ positions: [pos(0)], next_position: 1, can_finish: true })
      : view({ positions: [pos(0), pos(1)], next_position: 2, can_finish: true });
  await w.get("[data-testid=measure-position]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=add-position]").trigger("click");
  await flushPromises();
  const card = w.get("[data-testid=guide]").text();
  expect(card).toContain("Position 2");
  expect(card).toContain("30–60 cm");
  await w.get("[data-testid=measure-position]").trigger("click");
  await flushPromises();
  expect(calls.filter((c) => c.cmd === "measure").map((c) => c.args)).toEqual([{ position: 0 }, { position: 1 }]);
});

test("Finish is disabled while a position has failed, and the failure is shown", async () => {
  const w = await tab(view({ kind: "usb", positions: [pos(0), pos(1, "failed", { failed: "analysis failed" })], next_position: 2 }));
  expect(w.get("[data-testid=finish]").attributes("disabled")).toBeDefined();
  await w.get("[data-testid=chip-1]").trigger("click");
  expect(w.get("[data-testid=guide]").text()).toContain("analysis failed");
  expect(w.find("[data-testid=add-position]").exists()).toBe(false);
  expect(w.get("[data-testid=remeasure-1]").text()).toContain("Re-measure position 2");
});

test("failed Position 1 in a 1 Point pattern prompts to re-measure instead of moving to Position 2", async () => {
  const w = await tab(
    view({
      kind: "coreelec",
      positions: [pos(0, "failed", { failed: "correlation 0.0638 is below the required 0.8" })],
      next_position: 1,
    }),
  );
  const guide = w.get("[data-testid=guide]");
  expect(guide.text()).toContain("Position 1 failed");
  expect(guide.text()).not.toContain("Move mic to Position 2");
  expect(w.find("[data-testid=add-position]").exists()).toBe(false);
  expect(w.get("[data-testid=remeasure-0]").text()).toContain("Re-measure position 1");
});

test("position 1 has no Delete; later positions do", async () => {
  const w = await tab(view({ kind: "usb", positions: [pos(0), pos(1)], next_position: 2, can_finish: true }));
  await w.get("[data-testid=chip-0]").trigger("click");
  expect(w.find("[data-testid=delete-0]").exists()).toBe(false);
  await w.get("[data-testid=chip-1]").trigger("click");
  expect(w.find("[data-testid=delete-1]").exists()).toBe(true);
});

test("re-measuring position 1 on Audyssey confirms, restarts, then measures it", async () => {
  const w = await tab(view({ positions: [pos(0), pos(1)], next_position: 2, can_finish: true }));
  handlers.restart = () => view();
  handlers.measure = ({ position }) => view({ positions: [pos(position as number)], next_position: 1, can_finish: true });
  await w.get("[data-testid=chip-0]").trigger("click");
  await w.get("[data-testid=remeasure-0]").trigger("click");
  await flushPromises();
  expect(w.text()).toContain("discard");
  await ok(w); // discard later positions
  const cmds = calls.map((c) => c.cmd).filter((c) => c === "restart" || c === "measure");
  expect(cmds).toEqual(["restart", "measure"]);
  expect(calls.find((c) => c.cmd === "measure")?.args).toEqual({ position: 0 });
});

test("a failed restore blocks measuring until the user confirms", async () => {
  const w = await tab(view({ kind: "usb", channels: [] }));
  handlers.measure = () => view({ kind: "usb", positions: [pos(0, "ok", { receiver_restored: false })], next_position: 1, restore_blocked: true });
  handlers.ack_restore = () => view({ kind: "usb", positions: [pos(0)], next_position: 1, can_finish: true });
  await w.get("[data-testid=measure-position]").trigger("click");
  await flushPromises();
  expect(w.text()).toContain("not restored");
  expect(w.get("[data-testid=add-position]").attributes("disabled")).toBeDefined();
  await ok(w); // checked the receiver
  expect(calls.some((c) => c.cmd === "ack_restore")).toBe(true);
  expect(w.get("[data-testid=add-position]").attributes("disabled")).toBeUndefined();
});

test("saving into a non-empty folder asks before overwriting", async () => {
  const w = await tab(view({ positions: [pos(0)], next_position: 1, can_finish: true }));
  handlers.save = ({ overwrite }) => {
    if (!overwrite) throw "/home/me/umik-1.txt is not empty";
    return { dir: "/home/me/umik-1.txt", positions: 1, responses: 2, exports: ["/home/me/umik-1.txt/set.npz"], export_errors: [] };
  };
  handlers.end_session = () => null;
  await w.get("[data-testid=finish]").trigger("click");
  await flushPromises();
  expect(w.text()).toContain("not empty");
  await ok(w); // overwrite
  expect(calls.filter((c) => c.cmd === "save").map((c) => c.args.overwrite)).toEqual([false, true]);
  expect(calls.some((c) => c.cmd === "end_session")).toBe(true);
  expect(w.text()).toContain("set.npz");
});

test("progress events show the channel being measured", async () => {
  const w = await tab(view());
  let finish!: (v: SessionView) => void;
  handlers.measure = () => new Promise<SessionView>((r) => (finish = r));
  await w.get("[data-testid=measure-position]").trigger("click");
  await flushPromises();
  for (const l of eventListeners) l({ payload: { kind: "progress", channel: "C", step: 2 } });
  await flushPromises();
  expect(w.get("[data-testid=progress]").text()).toContain("C");
  expect(w.find("[data-testid=cancel]").exists()).toBe(true);
  finish(view({ positions: [pos(0)], next_position: 1, can_finish: true }));
  await flushPromises();
  expect(w.find("[data-testid=progress]").exists()).toBe(false);
});

test("a save that worked is reported even when leaving the session fails", async () => {
  const w = await tab(view({ positions: [pos(0)], next_position: 1, can_finish: true }));
  handlers.save = () => ({ dir: "/home/me/set", positions: 1, responses: 2, exports: ["/home/me/set/set.npz"], export_errors: [] });
  handlers.end_session = () => {
    throw "audyssey: connection closed";
  };
  await w.get("[data-testid=finish]").trigger("click");
  await flushPromises();
  expect(w.text()).not.toContain("Saving failed");
  expect(w.text()).toContain("may still be in measurement mode");
  expect(w.get("pre").text()).toBe("audyssey: connection closed");
  await ok(w);
  expect(w.text()).toContain("set.npz");
});

test("with one receiver on the network Step 1 selects it, keeps external DSP optional, and continues to Method & Pattern in one click", async () => {
  handlers.session_view = () => view({ kind: null, next_position: null });
  handlers.discover = () => [{ host: "192.168.1.87", name: null, model: "AVR-X3800H", dirac_port: 1, dirac_rest_port: 2, audyssey_port: 1256 }];
  const w = mountApp({ render: () => [h(Dialog), h(MeasureTab)] });
  await flushPromises();
  expect(w.get(`[data-testid="receiver-192.168.1.87"]`).attributes("aria-pressed")).toBe("true");
  expect(w.find("[data-testid=minidsp-prompt]").exists()).toBe(true);
  expect(w.find("[data-testid=minidsp-host]").exists()).toBe(false);
  await w.get("[data-testid=system-continue]").trigger("click");
  await flushPromises();
  expect(w.text()).toContain("Microphone");
});

test("with several receivers Step 1 waits for a click on one before showing Continue", async () => {
  handlers.session_view = () => view({ kind: null, next_position: null });
  handlers.discover = () => [
    { host: "192.168.1.87", name: null, model: "AVR-X3800H", dirac_port: 1, dirac_rest_port: 2, audyssey_port: 1256 },
    { host: "192.168.1.88", name: null, model: "SR8015", dirac_port: 1, dirac_rest_port: 2, audyssey_port: 1256 },
  ];
  const w = mountApp({ render: () => [h(Dialog), h(MeasureTab)] });
  await flushPromises();
  expect(w.find("[data-testid=system-continue]").exists()).toBe(false);
  await w.get(`[data-testid="receiver-192.168.1.88"]`).trigger("click");
  await flushPromises();
  expect(w.find("[data-testid=system-continue]").exists()).toBe(true);
});

const saveOk = (exports: string[] = [], export_errors: string[] = []) => () => ({ dir: "/home/me/set", positions: 1, responses: 2, exports, export_errors });

test("the chosen export formats are sent with the save (numpy on by default)", async () => {
  const w = await tab(view({ positions: [pos(0)], next_position: 1, can_finish: true }));
  handlers.save = saveOk(["/home/me/set/set.npz", "/home/me/set/ir-wav", "/home/me/set/fr"]);
  handlers.end_session = () => null;
  await w.get("#export-ir-wav").setValue(true);
  await w.get("#export-fr-text").setValue(true);
  await w.get("[data-testid=finish]").trigger("click");
  await flushPromises();
  expect(calls.find((c) => c.cmd === "save")?.args.exports).toEqual({ npz: true, ir_wav: true, ir_pcm: false, fr_text: true, ady_template: null });
  expect(w.text()).toContain("/home/me/set/fr");
});

test("ticking .ady asks for the MultEQ template and sends its path", async () => {
  const w = await tab(view({ positions: [pos(0)], next_position: 1, can_finish: true }));
  handlers.save = saveOk();
  handlers.end_session = () => null;
  await w.get("#export-ady").setValue(true);
  await flushPromises();
  expect(w.text()).toContain("umik-1.txt"); // the mocked file picker's answer, shown as the template
  await w.get("[data-testid=finish]").trigger("click");
  await flushPromises();
  expect((calls.find((c) => c.cmd === "save")?.args.exports as { ady_template: string }).ady_template).toBe("/home/me/umik-1.txt");
});

test("a format that could not be written is shown after saving", async () => {
  const w = await tab(view({ positions: [pos(0)], next_position: 1, can_finish: true }));
  handlers.save = saveOk(["/home/me/set/set.npz"], [".ady: no response for SW1 at position 0"]);
  handlers.end_session = () => null;
  await w.get("[data-testid=finish]").trigger("click");
  await flushPromises();
  expect(w.text()).toContain(".ady: no response for SW1 at position 0");
});

test("with the USB mic, position 1's result judges the measurement volume", async () => {
  const w = await tab(view({ kind: "usb", channels: [] }));
  handlers.measure = () => view({ kind: "usb", positions: [pos(0, "ok", { peak_dbfs: -47.3 })], next_position: 1, can_finish: true });
  await w.get("[data-testid=measure-position]").trigger("click");
  await flushPromises();
  const card = w.get("[data-testid=guide]").text();
  expect(card).toContain("-47.3 dBFS");
  expect(card).toContain("quiet");
  expect(card).toContain("Re-measure");
});

test("a good measurement volume is confirmed", async () => {
  const w = await tab(view({ kind: "usb", channels: [] }));
  handlers.measure = () => view({ kind: "usb", positions: [pos(0, "ok", { peak_dbfs: -18.4 })], next_position: 1, can_finish: true });
  await w.get("[data-testid=measure-position]").trigger("click");
  await flushPromises();
  expect(w.get("[data-testid=guide]").text()).toContain("good level");
});

const step = (level: number, peaks: number[], plan: { level_db: number; stimulus_gains: [number, number][]; done: boolean; reason: string } | null, failed: string | null = null) => ({
  level_db: level, stimulus_gains: [], slot_names: ["Front Left", "Center", "Subwoofer 1", "Front Left repeat"],
  slot_peaks: peaks, plan, receiver_restored: true, failed, capture: "/x",
});

test("a USB session sets its level from a measured sweep, then measures at that level", async () => {
  const w = await tab(view({ kind: "usb", channels: [], level_ready: false }));
  expect(w.find("[data-testid=measure-position]").exists()).toBe(false);
  expect(w.get("[data-testid=guide]").text()).toContain("Level check");
  const plans = [
    step(-35, [-43, -44, -20, -43], { level_db: -39, stimulus_gains: [[2, -12]], done: false, reason: "speaker 2 test signal 0 -> -12 dB" }),
    step(-39, [-31, -32, -33, -31], { level_db: -39, stimulus_gains: [[2, -12]], done: true, reason: "loudest slot -31.0 dBFS" }),
  ];
  handlers.level_step = () => plans.shift();
  handlers.use_level = ({ levelDb, gains }) => view({ kind: "usb", channels: [], level_ready: true, level_db: levelDb as number, stimulus_gains: gains as [number, number][] });
  await w.get("[data-testid=level-check]").trigger("click");
  await flushPromises();
  const runs = calls.filter((c) => c.cmd === "level_step").map((c) => c.args);
  expect(runs).toEqual([{ levelDb: -35, gains: [] }, { levelDb: -39, gains: [[2, -12]] }]);
  expect(calls.find((c) => c.cmd === "use_level")?.args).toEqual({ levelDb: -39, gains: [[2, -12]] });
  expect(w.get("[data-testid=level-set]").text()).toContain("-39 dB"); // what the check settled on
  expect(w.get("[data-testid=level-set]").text()).toContain("speaker 3: -12 dB");
  expect(w.find("[data-testid=measure-position]").exists()).toBe(true);
});

test("a level-check run that fails stops the check and says why", async () => {
  const w = await tab(view({ kind: "usb", channels: [], level_ready: false }));
  handlers.level_step = () => step(-45, [], null, "dirac: StartStimuli: Unknown");
  await w.get("[data-testid=level-check]").trigger("click");
  await flushPromises();
  expect(calls.filter((c) => c.cmd === "level_step")).toHaveLength(1);
  expect(w.text()).toContain("dirac: StartStimuli: Unknown");
  expect(calls.some((c) => c.cmd === "use_level")).toBe(false);
});

test("a CoreELEC post-EQ session skips the level check and measures directly", async () => {
  const w = await tab(view({ kind: "coreelec", channels: ["FL", "C", "FR", "SRA", "SLA", "SW1"], level_ready: true }));
  expect(w.find("[data-testid=level-check]").exists()).toBe(false);
  expect(w.get("[data-testid=guide]").text()).toContain("calibration you want to verify");
  handlers.measure = () =>
    view({
      kind: "coreelec",
      channels: ["FL", "C", "FR", "SRA", "SLA", "SW1"],
      positions: [pos(0, "ok", { peak_dbfs: -16.5 })],
      next_position: 1,
      can_finish: true,
      level_ready: true,
    });
  await w.get("[data-testid=measure-position]").trigger("click");
  await flushPromises();
  expect(calls.find((c) => c.cmd === "measure")?.args).toEqual({ position: 0 });
  expect(w.get("[data-testid=guide]").text()).toContain("good level");
});

test("CoreELEC level check starts at -35 dB and settles in one pass", async () => {
  const w = await tab(view({ kind: "coreelec", channels: ["FL", "C", "FR", "SRA", "SLA", "SW1"], level_ready: false }));
  handlers.level_step = () => ({
    level_db: -35,
    stimulus_gains: [],
    slot_names: ["Center", "Subwoofer 1"],
    slot_peaks: [-41.0, -33.0],
    plan: { level_db: -27, stimulus_gains: [[5, -5]], done: true, reason: "ready: subwoofer trim 0 -> -5 dB, measuring at -27 dB" },
    receiver_restored: true,
    failed: null,
    capture: "/x",
  });
  handlers.use_level = ({ levelDb, gains }) =>
    view({ kind: "coreelec", channels: ["FL", "C", "FR", "SRA", "SLA", "SW1"], level_ready: true, level_db: levelDb as number, stimulus_gains: gains as [number, number][] });
  await w.get("[data-testid=level-check]").trigger("click");
  await flushPromises();
  expect(calls.filter((c) => c.cmd === "level_step").map((c) => c.args)).toEqual([{ levelDb: -35, gains: [] }]);
  expect(calls.find((c) => c.cmd === "use_level")?.args).toEqual({ levelDb: -27, gains: [[5, -5]] });
  expect(w.get("[data-testid=level-set]").text()).toContain("-27 dB");
  expect(w.get("[data-testid=level-set]").text()).toContain("SW1: -5 dB");
  expect(w.find("[data-testid=measure-position]").exists()).toBe(true);
});

test("saving directly from capture loads and displays the review graphs with a saved banner", async () => {
  const w = await tab(view({ kind: "coreelec", channels: ["FL", "C", "SW1"], positions: [pos(0)], next_position: 1, can_finish: true }));
  handlers.save = saveOk(["/home/me/set/set.npz"]);
  handlers.session_review = () => ({
    title: "CoreELEC (192.168.1.206:8080)",
    sample_rate: 48000,
    positions: [0],
    channels: ["FL", "C", "SW1"],
    freqs_hz: [20, 100, 1000, 10000],
    ir_times_ms: [-1, 0, 1, 2],
    etc_times_ms: [0, 5, 10, 20],
    waterfall_freqs_hz: [20, 50, 100, 200],
    waterfall_times_ms: [0, 100],
    traces: [
      {
        channel: "FL",
        position: 0,
        mag_db: [75, 78, 77, 76],
        phase_deg: [0, -10, -20, -30],
        group_delay_ms: [1, 0.5, 0.2, 0.1],
        ir: [0, 1, -0.2, 0.05],
        step: [0, 1, 0.8, 0.85],
        etc_db: [0, -15, -25, -40],
        waterfall_db: [[75, 78, 77, 76], [55, 58, 52, 50]],
        rel_delay_ms: 0,
        rel_distance_m: 0,
        polarity: 1,
        rel_level_db: 0,
      },
    ],
  });
  handlers.list_apps = () => [];
  handlers.end_session = () => null;
  await w.get("[data-testid=finish]").trigger("click");
  await flushPromises();
  expect(w.find("[data-testid=saved-banner]").exists()).toBe(true);
  expect(w.find("[data-testid=review-panel]").exists()).toBe(true);
  expect(w.text()).toContain("Measurement Set Saved");
  expect(w.text()).toContain("/home/me/set/set.npz");
});

test("Audyssey with a subwoofer starts on subwoofer level check, streams SPL, and continues to position 1", async () => {
  const w = await tab(view({ kind: "audyssey", channels: ["FL", "C", "FR", "SW1"], level_ready: false, sub_channels: [1] }));
  expect(w.find("[data-testid=audyssey-sub-level]").exists()).toBe(true);
  expect(w.find("[data-testid=measure-position]").exists()).toBe(false);

  let stopTone!: () => void;
  handlers.audyssey_sub_level = () => new Promise<null>((r) => (stopTone = () => r(null)));
  handlers.cancel = () => {
    stopTone?.();
    return null;
  };
  handlers.skip_level = () => view({ kind: "audyssey", channels: ["FL", "C", "FR", "SW1"], level_ready: true, sub_channels: [1] });

  await w.get("[data-testid=sub-level-start]").trigger("click");
  await flushPromises();
  for (const l of eventListeners) l({ payload: { kind: "level", peak_dbfs: 75.2 } });
  await flushPromises();
  expect(w.get("[data-testid=sub-spl-value]").text()).toContain("75.2 dB");

  await w.get("[data-testid=sub-level-continue]").trigger("click");
  await flushPromises();
  expect(calls.some((c) => c.cmd === "cancel")).toBe(true);
  expect(calls.some((c) => c.cmd === "skip_level")).toBe(true);
  expect(w.find("[data-testid=measure-position]").exists()).toBe(true);
});

test("Audyssey setup confirms with Start Guided Capture, shows readiness errors, and works after returning to Method & Pattern", async () => {
  handlers.session_view = () => view({ kind: null, next_position: null });
  handlers.discover = () => [{ host: "192.168.1.87", name: null, model: "AVR-X3800H", dirac_port: 36180, dirac_rest_port: 8080, audyssey_port: 1256 }];
  let tries = 0;
  handlers.start_audyssey = () => {
    tries++;
    if (tries === 1) throw "not ready: the Audyssey mic is not plugged in";
    return view({ kind: "audyssey", channels: ["FL", "C", "FR"], level_ready: true });
  };
  handlers.end_session = () => null;

  const w = mountApp({ render: () => [h(Dialog), h(MeasureTab)] });
  await flushPromises();

  // Continue from Step 1 (System) -> Step 2 (Method & Pattern)
  await w.get("[data-testid=system-continue]").trigger("click");
  await flushPromises();

  // Select Audyssey mic + 3-point pattern -> still on setup until confirmed!
  await w.get("[data-testid=mic-audyssey]").trigger("click");
  await w.get("[data-testid=pattern-multi3]").trigger("click");
  await flushPromises();
  expect(calls.some((c) => c.cmd === "start_audyssey")).toBe(false);

  // First confirm fails with readiness error, second succeeds
  await w.get("[data-testid=start-audyssey]").trigger("click");
  await flushPromises();
  expect(w.get("pre").text()).toBe("not ready: the Audyssey mic is not plugged in");
  await ok(w);
  await w.get("[data-testid=start-audyssey]").trigger("click");
  await flushPromises();
  expect(w.find("[data-testid=measure-position]").exists()).toBe(true);

  // Return to Method & Pattern, change to 6-point, confirm again -> cleanly re-enters Guided Capture
  await w.get("[data-testid=back-to-setup]").trigger("click");
  await flushPromises();
  await w.get("[data-testid=pattern-multi6]").trigger("click");
  await w.get("[data-testid=start-audyssey]").trigger("click");
  await flushPromises();
  expect(w.find("[data-testid=measure-position]").exists()).toBe(true);
  expect(calls.filter((c) => c.cmd === "start_audyssey")).toHaveLength(3);
});
