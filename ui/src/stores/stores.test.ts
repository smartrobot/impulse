import { createPinia, setActivePinia } from "pinia";
import { flushPromises } from "@vue/test-utils";
import { handlers, eventListeners, resetBackend } from "../test/tauri";
import { useSession } from "./session";
import { useReceivers } from "./receivers";
import type { SessionView } from "../api";

const view = (over: Partial<SessionView> = {}): SessionView => ({
  kind: "usb", receiver: "AVR", channels: [], positions: [], next_position: 0,
  can_finish: false, restore_blocked: false, ended: null, level_ready: true, level_db: null, stimulus_gains: [], ...over,
});

beforeEach(() => {
  resetBackend();
  setActivePinia(createPinia());
});

test("session store mirrors measure events into progress", async () => {
  handlers.session_view = () => view({ kind: null });
  const s = useSession();
  await s.init();
  for (const l of eventListeners) l({ payload: { kind: "progress", channel: "FL", step: 3 } });
  for (const l of eventListeners) l({ payload: { kind: "level", peak_dbfs: -42 } });
  for (const l of eventListeners) l({ payload: { kind: "log", line: "receiver AVR" } });
  expect(s.progress).toEqual({ channel: "FL", step: 3, level: -42, log: ["receiver AVR"] });
});

test("session store marks the position being measured and clears it after", async () => {
  const s = useSession();
  s.view = view();
  let finish!: (v: SessionView) => void;
  handlers.measure = () => new Promise<SessionView>((r) => (finish = r));
  const done = s.measure(0);
  await flushPromises();
  expect(s.measuring).toBe(0);
  expect(s.canMeasureNext).toBe(false);
  finish(view({ next_position: 1 }));
  await done;
  expect(s.measuring).toBeNull();
  expect(s.view?.next_position).toBe(1);
});

test("a failed measurement refreshes the view and rethrows the backend's text", async () => {
  const s = useSession();
  s.view = view({ kind: "audyssey" });
  handlers.measure = () => {
    throw "audyssey: connection closed";
  };
  handlers.session_view = () => view({ kind: "audyssey", ended: "audyssey: connection closed" });
  await expect(s.measure(1)).rejects.toBe("audyssey: connection closed");
  expect(s.view?.ended).toBe("audyssey: connection closed");
  expect(s.measuring).toBeNull();
});

test("receivers store keeps only receivers and selects one", async () => {
  handlers.discover = () => [
    { host: "192.168.1.87", name: null, model: "AVR-X3800H", dirac_port: 1, dirac_rest_port: 2, audyssey_port: 1256 },
    { host: "192.168.1.128", name: "HEOS Link", model: null, dirac_port: null, dirac_rest_port: null, audyssey_port: null },
  ];
  const r = useReceivers();
  await r.discover();
  expect(r.receivers.map((x) => x.host)).toEqual(["192.168.1.87"]);
  expect(r.found.map((x) => x.host)).toEqual(["192.168.1.87"]);
  r.select(r.receivers[0]);
  expect(r.selected?.model).toBe("AVR-X3800H");
});
