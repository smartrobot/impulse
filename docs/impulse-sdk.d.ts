/**
 * TypeScript declarations for the Impulse App SDK (`window.impulse`, `sdk_api: 1`).
 * Copy this file into your app project (e.g. `src/impulse-sdk.d.ts`) for full autocomplete.
 */

export type ImpulsePermission = "dsp" | "measurements" | "files" | "avr:read" | "avr:write";
export type MeasurementRole = "unknown" | "raw" | "validation" | "reference" | "custom";

export interface ImpulseInfo {
  product: "impulse";
  version: string;
  sdk_api: number;
  capabilities: string[];
  ops: string[];
}

export interface EqState {
  active_eq?: string | null;
  slot_or_preset?: string | null;
  bass_management?: string | null;
  source?: string | null;
}

export interface ActiveMeasurementResponse {
  position: number;
  channel: string;
  reference_index: number;
  ir_id: string;
  length: number;
}

export interface ActiveMeasurementMeta {
  id?: string | null;
  title: string;
  prefix: string;
  sample_rate: number;
  channels: string[];
  positions: number[];
  responses: ActiveMeasurementResponse[];
  loaded_at_unix: number;
  created: string;
  role: MeasurementRole;
  label?: string | null;
  notes?: string | null;
  tags: string[];
  eq_state?: EqState | null;
  validates?: string | null;
  receiver: { model: string | null; host: string | null; firmware: string | null };
  mic: Record<string, unknown>;
  scale: { factor: number; basis: string };
  master_volume?: string | null;
  speaker_settings: Record<string, Record<string, string>>;
  extra: unknown;
}

export interface LibraryMeasurementEntry {
  id: string;
  dir: string;
  label: string;
  created: string;
  modified_unix: number;
  role: MeasurementRole;
  notes?: string | null;
  tags: string[];
  eq_state?: EqState | null;
  validates?: string | null;
  receiver: { model: string | null; host: string | null; firmware: string | null };
  mic: Record<string, unknown>;
  sample_rate: number;
  channels: string[];
  positions: number[];
  response_count: number;
  has_raw_captures: boolean;
  extra: unknown;
}

export interface LibraryCalibrationEntry {
  id: string;
  path: string;
  title: string;
  target: "audyssey" | "dirac";
  channels: string[];
  created: string;
  created_at_unix: number;
  source_app?: string | null;
  measurement_id?: string | null;
  slot_or_preset?: string | null;
  notes?: string | null;
  tags: string[];
}

export interface ImpulseSDK {
  info(): Promise<ImpulseInfo>;
  permissions(): Promise<{ id: string; requested: ImpulsePermission[]; granted: ImpulsePermission[] }>;
  requestPermission(
    permission: ImpulsePermission,
    reason?: string | null,
  ): Promise<{ permission: ImpulsePermission; granted: boolean }>;

  apps: {
    list(): Promise<unknown[]>;
  };

  /** Isolated per-app persistent key-value JSON storage (preserved across app updates). */
  storage: {
    get<T = unknown>(key: string): Promise<T | null>;
    set(key: string, value: unknown): Promise<{ ok: true }>;
    delete(key: string): Promise<{ removed: boolean }>;
    keys(): Promise<string[]>;
  };

  /** User-chosen scoped file access (requires `"files"` permission). */
  files: {
    pickFile(opts?: { title?: string; extensions?: string[] }): Promise<{ path: string } | null>;
    pickDirectory(opts?: { title?: string }): Promise<{ path: string } | null>;
    pickSaveFile(opts?: {
      title?: string;
      default_name?: string;
      extensions?: string[];
    }): Promise<{ path: string } | null>;
    readText(path: string): Promise<{ path: string; content: string }>;
    writeText(path: string, content: string): Promise<{ path: string; bytes: number }>;
    readBytes(path: string): Promise<{ path: string; base64: string; bytes: number }>;
    writeBytes(path: string, base64: string): Promise<{ path: string; bytes: number }>;
  };

  /** Read & write Impulse's measurement library (requires `"measurements"` permission). */
  measurements: {
    current(): Promise<ActiveMeasurementMeta | null>;
    list(filter?: { role?: MeasurementRole; tag?: string }): Promise<LibraryMeasurementEntry[]>;
    get(id: string): Promise<LibraryMeasurementEntry>;
    load(
      id: string,
      opts?: { prefix?: string; setActive?: boolean },
    ): Promise<ActiveMeasurementMeta>;
    save(payload: {
      id?: string;
      label?: string;
      role?: MeasurementRole;
      notes?: string;
      tags?: string[];
      eq_state?: EqState;
      validates?: string;
      sample_rate?: number;
      overwrite?: boolean;
      responses: Array<{
        position?: number;
        channel: string;
        reference_index?: number;
        ir_id?: string;
        samples?: number[];
      }>;
    }): Promise<LibraryMeasurementEntry>;
    updateMeta(
      id: string,
      patch: {
        label?: string;
        role?: MeasurementRole;
        notes?: string | null;
        tags?: string[];
        eq_state?: EqState | null;
        validates?: string | null;
      },
    ): Promise<LibraryMeasurementEntry>;
    delete(id: string): Promise<{ deleted: true }>;
    review(id?: string | null): Promise<Record<string, unknown>>;
    fromSession(): Promise<ActiveMeasurementMeta>;
    loadSet(path: string): Promise<ActiveMeasurementMeta>;
  };

  /** Read & write Impulse's calibration library (requires `"measurements"` permission). */
  calibrations: {
    list(): Promise<LibraryCalibrationEntry[]>;
    get(id: string): Promise<{ entry: LibraryCalibrationEntry; payload: Record<string, unknown> }>;
    save(
      payload: Record<string, unknown>,
      meta?: {
        id?: string;
        title?: string;
        measurement_id?: string;
        slot_or_preset?: string;
        notes?: string;
        tags?: string[];
        overwrite?: boolean;
        /** Also send straight to the Upload tab for user review & flashing. */
        stage?: boolean;
      },
    ): Promise<LibraryCalibrationEntry>;
    delete(id: string): Promise<{ deleted: true }>;
  };

  /** Stage an `.impcal.json` / `.ady` payload or `{ calibration_id }` for the Upload tab. */
  upload: {
    stage(
      calibrationOrRef: Record<string, unknown> | { calibration_id: string },
    ): Promise<{ staged: true; path: string; target: string; title: string; channels: number }>;
  };

  session: {
    status(): Promise<Record<string, unknown>>;
  };

  /** Hardware discovery & control (requires `"avr:read"` / `"avr:write"`). */
  hardware: {
    discover(host?: string | null): Promise<unknown[]>;
    avrUploadStatus(
      host: string,
      opts?: { audysseyPort?: number; diracPort?: number; diracRestPort?: number },
    ): Promise<Record<string, unknown>>;
    denon: {
      volume(host: string): Promise<{ host: string; db: number }>;
      setVolume(host: string, db: number): Promise<{ host: string; db: number }>;
    };
    audyssey: {
      avrInfo(host: string, port?: number | null): Promise<Record<string, unknown>>;
      avrStatus(host: string, port?: number | null): Promise<Record<string, unknown>>;
    };
    dirac: {
      deviceInfo(address: string): Promise<Record<string, unknown>>;
      operationMode(address: string): Promise<Record<string, unknown>>;
    };
  };

  /** Pure Rust f64 DSP toolkit & in-memory IR workspace (always granted). */
  dsp: {
    workspace: {
      list(): Promise<Array<{ id: string; label?: string | null; sample_rate: number; length: number }>>;
      getIr(id: string): Promise<{ id: string; sample_rate: number; samples: number[] }>;
      putIr(payload: { id?: string; label?: string; sample_rate: number; samples: number[] }): Promise<{
        id: string;
        sample_rate: number;
        length: number;
      }>;
      deleteIr(id: string): Promise<{ removed: boolean }>;
    };
    [op: string]: ((payload?: Record<string, unknown>) => Promise<any>) | Record<string, unknown>;
  };
}

declare global {
  interface Window {
    impulse: ImpulseSDK;
  }
}
