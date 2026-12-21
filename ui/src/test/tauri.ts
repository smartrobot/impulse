// A fake backend for component tests: `invoke` is routed to per-command
// handlers the test sets, and every call is recorded.
import { vi } from "vitest";

export type Handler = (args: Record<string, unknown>) => unknown;
export const handlers: Record<string, Handler> = {};
export const calls: { cmd: string; args: Record<string, unknown> }[] = [];
export const eventListeners: ((e: { payload: unknown }) => void)[] = [];

export function resetBackend() {
  for (const k of Object.keys(handlers)) delete handlers[k];
  calls.length = 0;
  eventListeners.length = 0;
}

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (cmd: string, args: Record<string, unknown> = {}) => {
    calls.push({ cmd, args });
    const h = handlers[cmd];
    if (!h) throw `no handler for ${cmd}`;
    return h(args);
  }),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (_name: string, cb: (e: { payload: unknown }) => void) => {
    eventListeners.push(cb);
    return () => {};
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(async () => "/home/me/umik-1.txt"),
}));
