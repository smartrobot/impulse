// Host-side postMessage <-> Tauri capability-gated bridge for hosted HTML apps/bundles.
// Every call is sent to Rust `app_bridge_call` with the active `appId` so permissions
// are enforced in Rust (never trusting the iframe).
import { api, errorText, type ActiveMeasurementMeta, type AppEntry, type AppPermission } from "../api";
import { useDialog } from "../dialog/useDialog";

const PERMISSION_LABELS: Record<AppPermission, string> = {
  dsp: "DSP",
  measurements: "Measurements (read & write measurement and calibration libraries)",
  files: "Files (native file picker & user-chosen files)",
  "avr:read": "AVR Read (discover receivers & read status/volume)",
  "avr:write": "AVR Write (modify receiver volume & settings)",
};

const VALID_PERMS = new Set<AppPermission>(["dsp", "measurements", "files", "avr:read", "avr:write"]);

function frameTargetOrigin(frame: HTMLIFrameElement | null): string {
  const src = frame?.getAttribute("src") ?? frame?.src ?? "";
  try {
    const origin = new URL(src).origin;
    if (origin && origin !== "null") return origin;
  } catch {
    // Non-standard or relative URL in tests
  }
  return "*";
}

/** Notify a hosted app iframe that a measurement set is ready in the workspace. */
export function notifyMeasurementLoaded(frame: HTMLIFrameElement | null, meta: ActiveMeasurementMeta): void {
  const target = frame?.contentWindow;
  if (!target) return;
  const origin = frameTargetOrigin(frame);
  target.postMessage({ __impulse_event: "measurement-loaded", payload: meta }, origin);
  target.postMessage({ __avrcal_event: "measurement-loaded", payload: meta }, origin);
}

interface ImpulseRequest {
  __impulse_req?: true;
  __avrcal_req?: true;
  id: number;
  namespace?: string;
  kind?: string;
  op: string;
  payload?: Record<string, unknown>;
}

export interface BridgeOptions {
  onPermissionsChanged?: (updated: AppEntry) => void;
}

/**
 * Attach a window message listener forwarding `window.impulse` calls from the
 * hosted iframe to Rust's capability-gated `app_bridge_call`.
 */
export function attachAppBridge(
  getFrame: () => HTMLIFrameElement | null,
  getAppId: () => string | null,
  options: BridgeOptions = {},
): () => void {
  const dialog = useDialog();

  const onMessage = async (event: MessageEvent) => {
    const frame = getFrame();
    if (!frame || event.source !== frame.contentWindow) return;
    const msg = event.data as Partial<ImpulseRequest> | null;
    const isImpulse = msg?.__impulse_req === true;
    const isLegacy = msg?.__avrcal_req === true;
    if (!msg || (!isImpulse && !isLegacy) || typeof msg.id !== "number") return;

    const replyKey = isImpulse ? "__impulse_reply" : "__avrcal_reply";
    const targetOrigin = frameTargetOrigin(frame);
    const reply = (ok: boolean, valueOrError: unknown) => {
      const target = frame.contentWindow;
      if (!target) return;
      target.postMessage(
        ok
          ? { [replyKey]: true, id: msg.id, ok: true, value: valueOrError }
          : { [replyKey]: true, id: msg.id, ok: false, error: errorText(valueOrError) },
        targetOrigin,
      );
    };

    const appId = getAppId();
    if (!appId) {
      reply(false, "no active app session");
      return;
    }

    const namespace = msg.namespace ?? msg.kind ?? "";

    // In-app interactive permission prompt (`impulse.requestPermission("measurements")`)
    if (namespace === "permissions" && msg.op === "request") {
      try {
        const perm = String(msg.payload?.permission ?? "") as AppPermission;
        if (!VALID_PERMS.has(perm)) {
          reply(false, `unknown permission: ${perm}`);
          return;
        }
        if (perm === "dsp") {
          reply(true, { permission: perm, granted: true });
          return;
        }
        const apps = await api.listApps();
        const meta = apps.find((a) => a.id === appId);
        if (!meta) {
          reply(false, "app not found");
          return;
        }
        const existing = new Set<AppPermission>(meta.granted_permissions ?? ["dsp"]);
        if (existing.has(perm)) {
          reply(true, { permission: perm, granted: true });
          return;
        }
        const reason = typeof msg.payload?.reason === "string" && msg.payload.reason.trim()
          ? `\n\nReason: ${msg.payload.reason.trim()}`
          : "";
        const ok = await dialog.confirm(
          `Allow ${meta.name}?`,
          `"${meta.name}" is requesting access to:\n${PERMISSION_LABELS[perm]}${reason}`,
          "Allow",
        );
        if (!ok) {
          reply(true, { permission: perm, granted: false });
          return;
        }
        existing.add(perm);
        const updated = await api.setAppPermissions(appId, Array.from(existing));
        options.onPermissionsChanged?.(updated);
        reply(true, { permission: perm, granted: true });
      } catch (e) {
        reply(false, e);
      }
      return;
    }

    try {
      const res = await api.appBridgeCall(appId, namespace, msg.op ?? "", msg.payload ?? {});
      reply(true, res);
    } catch (e) {
      reply(false, e);
    }
  };

  window.addEventListener("message", onMessage);
  return () => window.removeEventListener("message", onMessage);
}
