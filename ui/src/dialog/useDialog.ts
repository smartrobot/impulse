// One modal dialog for the whole app: confirmations and alerts as promises.
// <Dialog> (mounted once in App.vue) renders this state.
import { reactive } from "vue";

export interface DialogState {
  open: boolean;
  kind: "confirm" | "alert";
  title: string;
  body: string;
  detail: string | null;
  okLabel: string;
  resolve: ((ok: boolean) => void) | null;
}

export const dialogState = reactive<DialogState>({
  open: false,
  kind: "alert",
  title: "",
  body: "",
  detail: null,
  okLabel: "OK",
  resolve: null,
});

function show(kind: DialogState["kind"], title: string, body: string, okLabel: string, detail: string | null) {
  return new Promise<boolean>((resolve) => {
    Object.assign(dialogState, { open: true, kind, title, body, okLabel, detail, resolve });
  });
}

export function answer(ok: boolean) {
  const r = dialogState.resolve;
  Object.assign(dialogState, { open: false, resolve: null, detail: null });
  r?.(ok);
}

export function useDialog() {
  return {
    confirm: (title: string, body: string, okLabel = "OK") => show("confirm", title, body, okLabel, null),
    alert: async (title: string, body: string, detail?: string) => {
      await show("alert", title, body, "OK", detail ?? null);
    },
  };
}
