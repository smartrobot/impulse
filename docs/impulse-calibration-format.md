# IMPULSE Calibration File Format (`*.impcal.json`, v1)

IMPULSE's **Upload** tab accepts:
1. **`.ady` files** — Audyssey measurement files, compiled directly into XT32 filters on upload.
2. **`.impcal.json` files** — an open, versioned JSON format supporting both **Audyssey XT32** and **Dirac Live** (including multi-channel MIMO routing).

Custom or third-party formats can be supported via hosted IMPULSE Apps using `impulse.upload.stage(...)`.

---

## 1. Audyssey XT32 Target (`target: "audyssey"`)

```json
{
  "format": "impulse-calibration",
  "version": 1,
  "target": "audyssey",
  "title": "Living Room Reference",
  "model": "Denon AVR-X3800H",
  "created_by": "My Python DSP Notebook",
  "notes": "48 kHz minimum-phase room correction + +4 dB bass shelf",
  "options": {
    "preset": 2,
    "dynamic_eq": false,
    "dynamic_eq_ref_level": 0,
    "dynamic_volume": false,
    "dynamic_volume_setting": "M",
    "lfc": false,
    "lfc_level": 4,
    "subwoofer_output": "LFE",
    "lpf_for_lfe": 120
  },
  "channels": [
    {
      "channel": "FL",
      "speaker_type": "S",
      "distance_m": 4.09,
      "trim_db": -2.0,
      "crossover_hz": 80,
      "fir_48k": [1.0, 0.0, 0.0, 0.0],
      "fir_flat_48k": [1.0, 0.0, 0.0, 0.0]
    },
    {
      "channel": "SW1",
      "speaker_type": "E",
      "distance_m": 5.45,
      "trim_db": -5.0,
      "fir_48k": [1.0, 0.0, 0.0, 0.0]
    }
  ]
}
```

### Filter Supply Modes (per channel)
Provide **either**:
- **Single-rate FIR (`fir_48k`, plus optional `fir_flat_48k`):** IMPULSE automatically resamples to `32 / 44.1 / 48 kHz`, decomposes each into Audyssey XT32's 4-band multirate bank (`[256, 256, 256, 235]` satellites → 1024 wire taps; `[96, 96, 256, 239]` subs → 704 wire taps), applies the `10^-0.45` wire scaling, and computes `SET_DISFIL` display curves.
- **Pre-decomposed XT32 wire banks (`xt32_banks`):** Exact wire-scaled taps (`1024` for satellites, `704` for subwoofers) keyed by rate and curve:
  ```json
  "xt32_banks": {
    "32000": { "audyssey": [...], "flat": [...] },
    "44100": { "audyssey": [...], "flat": [...] },
    "48000": { "audyssey": [...], "flat": [...] }
  }
  ```

---

## 2. Dirac Live Target (`target: "dirac"`)

```json
{
  "format": "impulse-calibration",
  "version": 1,
  "target": "dirac",
  "name": "Living Room MIMO +6dB",
  "description": "Custom 4-layer multirate correction with bass routing",
  "filter_type": "Dirac Live",
  "slot": 2,
  "created_by": "avrcal Python SDK",
  "notes": "Verified on AVR-X3800H 48 kHz engine",
  "channels": ["FL", "C", "FR", "SLA", "SRA", "SW1"],
  "inputs": [
    { "channel": "FL", "gain_db": 0.0, "delay_ms": 0.0 },
    { "channel": "SW1", "gain_db": -2.0, "delay_ms": 1.45 }
  ],
  "cells": [
    {
      "input": 0,
      "output": 0,
      "fir_48k": [1.0, 0.0, 0.0, 0.0]
    },
    {
      "input": 0,
      "output": 5,
      "rates": {
        "32000": { "layers": [{ "taps": [] }, { "taps": [] }, { "taps": [] }, { "taps": [0.25], "bulk_delay": 0 }] },
        "44100": { "layers": [{ "taps": [] }, { "taps": [] }, { "taps": [] }, { "taps": [0.25], "bulk_delay": 0 }] },
        "48000": { "layers": [{ "taps": [] }, { "taps": [] }, { "taps": [] }, { "taps": [0.25], "bulk_delay": 0 }] }
      }
    }
  ]
}
```

### Cell Supply Modes (per `(input, output)` cell)
Provide **either**:
- **Single-rate FIR shorthand (`fir_48k`):** IMPULSE resamples to `32 / 44.1 / 48 kHz` and decomposes into Dirac's 4 multirate layers (`fs`, `fs/4`, `fs/16`, `fs/64`, max 256 taps/layer; cross cells use layer 3 only).
- **Explicit 4-layer multirate `rates` (`32000`, `44100`, `48000`):** Exact per-layer `taps` and `bulk_delay` values matching the receiver's `GetFilterInfo` limits, enabling full custom MIMO / ART-style cross-channel designs.
