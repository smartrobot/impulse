/**
 * Impulse Toolkit SDK (`window.impulse`) — capability-gated native bridge.
 *
 * Automatically injected into apps hosted on `impulse://`.
 * Exposes `impulse.dsp.*`, `impulse.measurements.*`, `impulse.files.*`,
 * `impulse.hardware.*`, and `impulse.permissions()`.
 */
(function (global) {
  let nextReqId = 1;
  const pending = new Map();

  if (typeof global.addEventListener === "function") {
    global.addEventListener("message", function (event) {
      const msg = event && event.data;
      if (!msg || msg.__impulse_reply !== true) return;
      const entry = pending.get(msg.id);
      if (!entry) return;
      pending.delete(msg.id);
      if (msg.ok) entry.resolve(msg.value);
      else entry.reject(new Error(String(msg.error || "Impulse bridge error")));
    });
  }

  function callHost(namespace, op, payload) {
    if (!global.parent || global.parent === global) {
      return Promise.reject(new Error("Impulse SDK must run inside Impulse"));
    }
    const id = nextReqId++;
    return new Promise(function (resolve, reject) {
      pending.set(id, { resolve, reject });
      global.parent.postMessage(
        {
          __impulse_req: true,
          id: id,
          namespace: namespace,
          op: op,
          payload: payload ?? {},
        },
        "*"
      );
    });
  }

  const dsp = (op, payload) => callHost("dsp", op, payload);
  const files = (op, payload) => callHost("files", op, payload);
  const storage = (op, payload) => callHost("storage", op, payload);
  const measurements = (op, payload) => callHost("measurements", op, payload);
  const hardware = (op, payload) => callHost("hardware", op, payload);
  const upload = (op, payload) => callHost("upload", op, payload);

  const sdk = {
    info: () => dsp("info", {}),
    permissions: () => callHost("apps", "permissions", {}),
    requestPermission: (permission, reason) =>
      callHost("permissions", "request", { permission: permission, reason: reason ?? null }),
    apps: {
      list: () => callHost("apps", "list", {}),
    },
    storage: {
      get: (key) => storage("get", { key: key }).then((r) => (r ? r.value : null)),
      set: (key, value) => storage("set", { key: key, value: value }),
      delete: (key) => storage("delete", { key: key }),
      keys: () => storage("keys", {}).then((r) => (r ? r.keys : [])),
    },
    upload: {
      /** Stage an `.ady` or `.impcal.json` calibration object straight into the Upload tab for user review & flashing. */
      stage: (calibration) => upload("stage", calibration ?? {}),
    },
    files: {
      pickFile: (opts) => files("pick_file", opts ?? {}),
      pickDirectory: (opts) => files("pick_directory", opts ?? {}),
      pickSaveFile: (opts) => files("pick_save_file", opts ?? {}),
      readText: (path) => files("read_text", { path: path }),
      writeText: (path, content) => files("write_text", { path: path, content: content }),
      readBytes: (path) => files("read_bytes", { path: path }),
      writeBytes: (path, base64) => files("write_bytes", { path: path, base64: base64 }),
    },
    measurements: {
      current: () => measurements("current", {}),
      list: (filter) => measurements("list", filter ?? {}),
      get: (id) => measurements("get", { id: id }),
      load: (id, opts) =>
        measurements("load", {
          id: id,
          prefix: opts?.prefix ?? "",
          set_active: opts?.setActive ?? opts?.set_active ?? true,
        }),
      save: (payload) => measurements("save", payload ?? {}),
      updateMeta: (id, patch) => measurements("update_meta", { id: id, ...(patch ?? {}) }),
      delete: (id) => measurements("delete", { id: id }),
      review: (id) => measurements("review", { id: id ?? null }),
      fromSession: () => measurements("from_session", {}),
      loadSet: (path) => measurements("load_set", { path: path }),
    },
    measurement: {
      current: () => measurements("current", {}),
    },
    calibrations: {
      list: () => callHost("calibrations", "list", {}),
      get: (id) => callHost("calibrations", "get", { id: id }),
      save: (payload, meta) => callHost("calibrations", "save", { payload: payload, ...(meta ?? {}) }),
      delete: (id) => callHost("calibrations", "delete", { id: id }),
    },
    session: {
      status: () => callHost("session", "status", {}),
    },
    hardware: {
      discover: (host) => hardware("discover", { host: host ?? null }),
      avrUploadStatus: (host, opts) =>
        hardware("avr_upload_status", {
          host: host,
          audyssey_port: opts?.audysseyPort ?? opts?.audyssey_port ?? null,
          dirac_port: opts?.diracPort ?? opts?.dirac_port ?? null,
          dirac_rest_port: opts?.diracRestPort ?? opts?.dirac_rest_port ?? null,
        }),
      denon: {
        volume: (host) => hardware("denon.volume", { host: host }),
        setVolume: (host, db) => hardware("denon.set_volume", { host: host, db: db }),
      },
      audyssey: {
        avrInfo: (host, port) => hardware("audyssey.avr_info", { host: host, port: port ?? null }),
        avrStatus: (host, port) => hardware("audyssey.avr_status", { host: host, port: port ?? null }),
      },
      dirac: {
        deviceInfo: (address) => hardware("dirac.device_info", { address: address }),
        operationMode: (address) => hardware("dirac.operation_mode", { address: address }),
      },
    },
    dsp: {
      workspace: {
        list: () => dsp("workspace.list", {}),
        getIr: (id) => dsp("workspace.get_ir", { id: id }),
        putIr: (payload) => dsp("workspace.put_ir", payload),
        deleteIr: (id) => dsp("workspace.delete_ir", { id: id }),
      },
      logGrid: (payload) => dsp("log_grid", payload),
      pchipInterp: (payload) => dsp("pchip_interp", payload),
      fft: (payload) => dsp("fft", payload),
      irWindow: (payload) => dsp("ir_window", payload),
      offsetTimeZero: (payload) => dsp("offset_time_zero", payload),
      invertPolarity: (payload) => dsp("invert_polarity", payload),
      addSplOffset: (payload) => dsp("add_spl_offset", payload),
      fractionalDelay: (payload) => dsp("fractional_delay", payload),
      fdw: (payload) => dsp("fdw", payload),
      smooth: (payload) => dsp("smooth", payload),
      minPhase: (payload) => dsp("min_phase", payload),
      unwrapPhase: (payload) => dsp("unwrap_phase", payload),
      groupDelay: (payload) => dsp("group_delay", payload),
      excessGroupDelay: (payload) => dsp("excess_group_delay", payload),
      stepResponse: (payload) => dsp("step_response", payload),
      etc: (payload) => dsp("etc", payload),
      schroederEdc: (payload) => dsp("schroeder_edc", payload),
      bandDecay: (payload) => dsp("band_decay", payload),
      csdWaterfall: (payload) => dsp("csd_waterfall", payload),
      waveletSpectrogram: (payload) => dsp("wavelet_spectrogram", payload),
      crossCorrelate: (payload) => dsp("cross_correlate", payload),
      coherence: (payload) => dsp("coherence", payload),
      sweepHarmonics: (payload) => dsp("sweep_harmonics", payload),
      biquadResponse: (payload) => dsp("biquad_response", payload),
      crossover: (payload) => dsp("crossover", payload),
      filterSamples: (payload) => dsp("filter_samples", payload),
      filtfilt: (payload) => dsp("filtfilt", payload),
      optimizeBiquads: (payload) => dsp("optimize_biquads", payload),
      synthesizeFir: (payload) => dsp("synthesize_fir", payload),
      convolve: (payload) => dsp("convolve", payload),
      deconvolve: (payload) => dsp("deconvolve", payload),
      traceOp: (payload) => dsp("trace_op", payload),
      average: (payload) => dsp("average", payload),
      applyCalibration: (payload) => dsp("apply_calibration", payload),
      level: (payload) => dsp("level", payload),
      rolloff: (payload) => dsp("rolloff", payload),
      targetCurve: (payload) => dsp("target_curve", payload),
      softLimit: (payload) => dsp("soft_limit", payload),
      xoSum: (payload) => dsp("xo_sum", payload),
      alignSearch: (payload) => dsp("align_search", payload),
      resampleFir: (payload) => dsp("resample_fir", payload),
      xt32Decompose: (payload) => dsp("xt32_decompose", payload),
      xt32Reconstruct: (payload) => dsp("xt32_reconstruct", payload),
      diracDecompose: (payload) => dsp("dirac_decompose", payload),
      diracReconstruct: (payload) => dsp("dirac_reconstruct", payload),
    },
  };

  global.impulse = sdk;
  // Backwards-compatible alias while apps migrate from avrcal -> impulse.
  global.avrcal = sdk;
})(typeof window !== "undefined" ? window : globalThis);
