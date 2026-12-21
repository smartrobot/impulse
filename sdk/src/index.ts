import type { ImpulseSDK } from "./types";

export type * from "./types";

/**
 * Returns `true` when running inside the IMPULSE desktop app webview with the
 * injected `window.impulse` native bridge available.
 */
export function isRunningInImpulse(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.impulse === "object" &&
    window.impulse !== null
  );
}

/**
 * Returns the live `window.impulse` SDK instance, throwing a descriptive error
 * if called outside the IMPULSE desktop app.
 */
export function getImpulse(): ImpulseSDK {
  if (!isRunningInImpulse()) {
    throw new Error(
      "IMPULSE SDK is only available when running inside the IMPULSE desktop app.",
    );
  }
  return window.impulse;
}

/**
 * Typed proxy to `window.impulse` for bundled TypeScript / Vite / React / Vue apps.
 *
 * Usage:
 * ```ts
 * import { impulse } from "impulse-sdk";
 *
 * const meta = await impulse.measurements.current();
 * const fr = await impulse.dsp.fft({ ir_id: "pos0/FL", log_grid: [20, 20000, 24] });
 * ```
 */
export const impulse: ImpulseSDK = new Proxy({} as ImpulseSDK, {
  get(_target, prop, receiver) {
    return Reflect.get(getImpulse(), prop, receiver);
  },
  has(_target, prop) {
    return isRunningInImpulse() && prop in window.impulse;
  },
  ownKeys() {
    return isRunningInImpulse() ? Reflect.ownKeys(window.impulse) : [];
  },
  getOwnPropertyDescriptor(_target, prop) {
    if (!isRunningInImpulse()) return undefined;
    return Reflect.getOwnPropertyDescriptor(window.impulse, prop);
  },
});
