// Receivers found on the network and the one chosen. Shared across tabs.
import { defineStore } from "pinia";
import { computed, ref } from "vue";
import { api, errorText, type ReceiverInfo } from "../api";

// Discovery answers for every UPnP/eISCP/IP device; keep any supported AVR
// (DiracIO, Audyssey, native control protocol, or identified AVR brand).
export const isReceiver = (r: ReceiverInfo) =>
  r.dirac_port !== null ||
  r.audyssey_port !== null ||
  (r.control_port !== null && r.control_port !== undefined) ||
  (!!r.brand && r.brand !== "unknown");

export const useReceivers = defineStore("receivers", () => {
  const found = ref<ReceiverInfo[]>([]);
  const searching = ref(false);
  const error = ref<string | null>(null);
  const selected = ref<ReceiverInfo | null>(null);
  const speakers = ref<string[]>([]);
  // The automatic pick happens once per app run, after the first search.
  const autoPickUsed = ref(false);

  const receivers = computed(() => found.value);

  /** Format a speaker list as "5.1", "7.2.4", etc. */
  const layoutTag = computed(() => {
    if (!speakers.value.length) return null;
    const subs = speakers.value.filter((c) => c.startsWith("SW")).length;
    const heights = speakers.value.filter((c) => /^(FHL|FHR|TFL|TFR|TML|TMR|TRL|TRR|RHL|RHR)$/.test(c)).length;
    const beds = speakers.value.length - subs - heights;
    return heights > 0 ? `${beds}.${subs}.${heights}` : `${beds}.${subs}`;
  });

  /** Search the network, or one IP (merged into what is already known). */
  async function discover(host?: string) {
    searching.value = true;
    error.value = null;
    try {
      const result = (await api.discover(host)).filter(isReceiver);
      if (host) {
        found.value = [...found.value.filter((r) => r.host !== host), ...result];
        if (!result.length) error.value = `No receiver answered at ${host}`;
      } else {
        found.value = result;
      }
    } catch (e) {
      error.value = errorText(e);
    } finally {
      searching.value = false;
    }
  }

  async function refreshSpeakers(r: ReceiverInfo | null) {
    if (!r || !r.host) {
      speakers.value = [];
      return;
    }
    try {
      const list = await api.receiverSpeakers(r.host, r.audyssey_port, r.dirac_port);
      if (selected.value?.host === r.host && Array.isArray(list)) {
        speakers.value = list;
      }
    } catch {
      // Best-effort: older AVRs or mocked unit tests may not answer receiver_speakers.
    }
  }

  function select(r: ReceiverInfo | null) {
    selected.value = r;
    void refreshSpeakers(r);
  }

  /** After the first search: if exactly one receiver answered, select it.
   *  Only once, so coming back to change the receiver stays on the list. */
  function autoPick(): ReceiverInfo | null {
    if (autoPickUsed.value) return null;
    autoPickUsed.value = true;
    if (receivers.value.length !== 1) return null;
    select(receivers.value[0]);
    return receivers.value[0];
  }

  return { found, searching, error, selected, speakers, layoutTag, receivers, discover, select, refreshSpeakers, autoPick };
});
