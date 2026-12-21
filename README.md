<p align="center">
  <img src="docs/assets/impulse-logo.svg" alt="IMPULSE logo" width="128" height="128" />
</p>

<h1 align="center">IMPULSE</h1>

<p align="center">
  <strong>Open-source room acoustics measurement, calibration app host, and direct AVR filter uploader for Denon &amp; Marantz receivers.</strong>
</p>

<p align="center">
  <img src="docs/screenshots/review-fr.png" alt="IMPULSE Acoustic Review — Frequency Response & Polarity" width="100%" />
</p>

---

IMPULSE is a cross-platform desktop application for **Windows**, **macOS**, and **Linux** that handles the entire home-theater calibration workflow in one place:

**Measure your room → Inspect frequency response & decay → Design or load filters → Upload directly to your AVR → Verify the result.**

---

## Features

### 1. Guided Multi-Position Room Measurement
- **Automatic Receiver Discovery:** Finds Denon and Marantz AVRs on your network and reads your active speaker layout automatically.
- **Three Measurement Modes:**
  - **Receiver's Audyssey Mic:** Multi-position capture (`1 / 3 / 6 / 8` points) with a live `75 dB` subwoofer level-matching gauge.
  - **USB / XLR Measurement Mic + AVR Sweeps:** Measure with a calibrated microphone (0°/90° calibration files supported) using the receiver's built-in sweep generator, with automatic level calibration and clock-drift correction.
  - **USB / XLR Measurement Mic + HDMI (Kodi / CoreELEC):** Play multi-channel LPCM (`2.0 / 5.1 / 7.1`) and bundled **Dolby TrueHD Atmos** sweeps through Kodi on CoreELEC, Android TV, Windows, or Linux — supports both **Raw Room Calibration** (automatic EQ/crossover bypass & restore) and untouched **Post-EQ Verification**. See the [Kodi & CoreELEC Setup Guide](docs/kodi-setup.md).
- **Flexible Exports:** Saves every session as `manifest.json` + 32-bit float WAV impulse responses, with optional **NumPy (`.npz`)**, **WAV**, **raw PCM**, **frequency-response `.txt`**, and **`.ady`** exports.

<p align="center">
  <img src="docs/screenshots/measure-setup.png" alt="Measurement Goal, Microphone Mode, and Point Pattern" width="100%" />
</p>

<p align="center">
  <img src="docs/screenshots/guided-capture.png" alt="Interactive Guided Capture Room Diagram" width="100%" />
</p>

---

### 2. Interactive Acoustic Review
Inspect every speaker and seating position right after measuring, or open any saved measurement folder from disk:

- **SPL / Frequency Response** with selectable smoothing (`Raw`, `1/24`, `1/12`, `1/6`, `1/3`, Psychoacoustic) and interactive hover readouts.
- **3D Waterfall (CSD) & 2D Spectrogram** to visualize low-frequency room modes and decay times.
- **Energy-Time Curve (ETC)** with a `-15 dB` early-reflection reference guide, plus **Phase & Group Delay** and **Impulse / Step Response**.
- **Arrival Timing & Polarity:** Automatic delay/distance comparison and multi-band LF acoustic polarity detection across every speaker and subwoofer.

<p align="center">
  <img src="docs/screenshots/review-waterfall.png" alt="3D Cumulative Spectral Decay Waterfall" width="100%" />
</p>

<p align="center">
  <img src="docs/screenshots/review-etc.png" alt="Energy-Time Curve — Early Reflections" width="100%" />
</p>

---

### 3. Direct AVR Filter Upload
Inspect, compare, and upload calibrations directly to your receiver over the network:

- **Supported Formats:**
  - **`.ady`** — Audyssey measurement files, compiled directly into XT32 Reference & Flat filters on upload (including natural speaker roll-off matching, L/R pairing, HF roll-off curves, and custom target curves).
  - **`.impcal.json`** — Open [IMPULSE Calibration Format](docs/impulse-calibration-format.md) supporting both **Audyssey XT32** and **Dirac Live** (including multi-channel MIMO bass routing). Custom formats can also be added as hosted IMPULSE Apps via `impulse.upload.stage(...)`.
- **Preview Before Flashing:**
  - Inspect `20 Hz–20 kHz` Magnitude & Phase curves (`Reference` / `Flat`) and compare File vs live AVR distances, trims, and crossovers side by side.
  - Choose **Audyssey Speaker Preset 1 or 2** (with Dynamic EQ, Dynamic Volume, and LFC options) or **Dirac Live Slots 1–3** with overwrite protection and read-back verification.
  - Jump straight into **Post-EQ Verification** after uploading.

<p align="center">
  <img src="docs/screenshots/upload-inspect.png" alt="Upload Filter Curve Preview and File vs AVR Settings Diff" width="100%" />
</p>

<p align="center">
  <img src="docs/screenshots/upload-target.png" alt="Audyssey Speaker Preset and Target Options" width="100%" />
</p>

---

### 4. Sandboxed Calibration Apps Toolkit
Run custom room-calibration and analysis web apps right inside IMPULSE:

- Install apps from **GitHub**, **GitLab**, **Forgejo / Gitea / Codeberg** (including self-hosted instances), static `impulse-release.json` feeds, local `.html` / `.zip` files, or live-linked developer folders — with SemVer update checks, SHA-256 verification, and `min_impulse_version` compatibility gates.
- Fine-grained, Rust-enforced per-app permissions (`dsp`, `measurements`, `files`, `avr:read`, `avr:write`) with interactive in-app prompts and isolated per-app storage.
- Apps can read and write Impulse's recoverable **Measurement Library** (`raw` / `validation` / `reference` sets with full EQ provenance) and **Calibration Library**, run Impulse's native Rust `f64` DSP engine (`window.impulse.dsp`), and hand off finished filters straight into the **Upload** tab (`impulse.upload.stage(...)`).

---

## Documentation
- [Kodi & CoreELEC Setup Guide](docs/kodi-setup.md) — Enable Kodi's web server and Dolby TrueHD / multi-channel HDMI passthrough on Android TV, CoreELEC, Windows, and Linux.
- [IMPULSE Calibration Format (`*.impcal.json`)](docs/impulse-calibration-format.md) — Open JSON schema for Audyssey XT32 and Dirac Live uploads.
- [App Authoring & Multi-Forge Publishing Guide](docs/app-authoring.md) — Manifest schema, live local development, and CI release templates for GitHub, Forgejo/Gitea/Codeberg, and GitLab.
- [IMPULSE App SDK TypeScript Definitions](docs/impulse-sdk.d.ts) — Full `window.impulse` type declarations for app authors.

---

## Building from Source

### Prerequisites
- **Rust** (stable)
- **Node.js 20+** and `npm`
- **Linux system packages** (for WebKitGTK & ALSA):
  ```bash
  sudo apt-get install -y libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libasound2-dev
  ```

### Run Tests
```bash
# Rust tests
cargo test --workspace

# Frontend tests, type check, and production build
cd ui && npm ci && npm test -- --run && npm run build
```

### Run Locally
```bash
# Build UI and launch desktop app (embedded assets)
cd ui && npm ci && npm run build
cd .. && cargo run -p avrcal-app --features custom-protocol

# Or run with Vite live reload
cd crates/app && cargo tauri dev
```

### Build Release Installers
All bundled Dolby TrueHD Atmos sweep clips (`crates/app/resources/atmos-clips/`) are packaged automatically into the installer:
```bash
npx @tauri-apps/cli build --config crates/app/tauri.conf.json
```

---

## License
Licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE).
