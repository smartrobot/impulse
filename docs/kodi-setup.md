# Kodi & CoreELEC Setup Guide

IMPULSE can play multi-channel LPCM (`2.0` / `5.1` / `7.1`) and **Dolby TrueHD Atmos** measurement sweeps over HDMI through **Kodi** running on **CoreELEC**, **Android TV** (Nvidia Shield TV, Google TV, Fire TV, Sony/TCL TVs), Windows, or Linux.

Follow these steps once on your Kodi device so IMPULSE can trigger sweeps automatically and pass bit-perfect audio straight to your AVR.

---

## 1. Enable Kodi's Web Server (HTTP Remote Control)

IMPULSE starts and stops sweep playback over Kodi's JSON-RPC HTTP interface (default port `8080`).

1. Open **Kodi** and go to **Settings** (gear icon).
2. Open **Services → Control**.
3. Turn **ON**:
   - **Allow remote control via HTTP**
   - **Allow remote control from applications on other systems**
4. Note the **Port** (`8080` by default).
5. **Username / Password:** Leave blank (recommended on a private home network) or enter the same username and password in IMPULSE when connecting.
6. *(Optional)* Under **Services → General**, turn **ON** **Announce services to other systems** (mDNS/Zeroconf) so IMPULSE discovers your Kodi box automatically.

> **Network check:** Your computer running IMPULSE and your Kodi device must be on the same local network, and your computer's firewall must allow incoming connections on the local LAN so Kodi can fetch the sweep audio stream served by IMPULSE.

---

## 2. Switch Kodi Settings to Expert Mode

Many audio passthrough options are hidden until Expert mode is enabled:

1. Go to **Settings → System → Audio**.
2. Click the gear icon in the **bottom-left corner** until it reads **Expert**.

---

## 3. Configure Multi-Channel & Bitstream Passthrough

Still inside **Settings → System → Audio**:

### General Audio Settings (All Platforms)
- **Number of channels:** Set to **`7.1`** (or `5.1` for 5.1-only setups). This ensures multi-channel PCM sweeps are never downmixed to stereo.
- **Output configuration:** **`Best match`** (or **`Fixed`** at **`48.0 kHz`**).
- **Keep audio device alive:** **`1 minute`** or **`Always`** (prevents HDMI handshake dropouts right at the start of a sweep).
- **Send low volume noise:** **`Off`**.
- **Play GUI sounds:** **`Off`** (prevents menu clicks from contaminating room measurements).
- **Allow passthrough:** **`On`**.
- **Dolby TrueHD capable receiver:** **`On`** *(required if your system has Dolby Atmos height or front-wide speakers)*.
- **Enable Dolby Digital (AC3) transcoding:** **`Off`**.

### Kodi Master Volume
- Make sure Kodi's internal volume is set to **`100%` (`0.0 dB`)** and not muted. Control playback volume on your AVR only.

---

## 4. Platform-Specific Notes

### Android TV / Nvidia Shield TV / Fire TV
1. **In Kodi (`Settings → System → Audio`):**
   - **Audio output device:** **`AudioTrack (IEC)`** *(recommended on Nvidia Shield TV and Android TV 11+ for reliable Dolby TrueHD Atmos passthrough; if TrueHD drops out on an older Android device, switch to **`AudioTrack (RAW)`**)*.
   - **Passthrough output device:** Match the same **`AudioTrack (IEC)`** (or **`AudioTrack (RAW)`**) selection.
   - Turn **ON** **Allow passthrough** and **Dolby TrueHD capable receiver**.
2. **In Android TV System Settings (`Device Preferences → Display & Sound → Advanced sound settings`):**
   - **Select formats:** Set to **`Auto`** (or **`Manual`** with **Dolby TrueHD** enabled).
   - **Dolby Audio Processing:** Turn **`Off`** *(on Nvidia Shield TV, leaving this on can re-encode or alter Atmos/PCM streams)*.
   - **Stereo Upmix:** Turn **`Off`**.
   - **Match content audio resolution:** Turn **`On`** (when available).
3. **Physical connection:** Connect the Android TV / Shield directly to an **HDMI input on your AVR** (not through a TV's optical/ARC port — ARC cannot carry lossless Dolby TrueHD Atmos or uncompressed 7.1 PCM).

### CoreELEC (Amlogic Boxes)
1. **In Kodi (`Settings → System → Audio`):**
   - **Audio output device:** **`ALSA: default (AML-AUGESOUND, HDMI)`** (or your device's HDMI ALSA output).
   - **Number of channels:** **`7.1`**.
   - **Allow passthrough:** **`On`** with **Dolby TrueHD capable receiver** turned **`On`**.
   - **Play GUI sounds:** **`Off`**.
2. Connect directly to an **HDMI input on your AVR**.

### Windows / Linux Desktop Kodi
- **Windows:** Select **`WASAPI: HDMI - <Your AVR>`** for both **Audio output device** and **Passthrough output device** so Windows Mixer cannot resample or downmix the sweeps.
- **Linux:** Select your direct **`ALSA: HDMI`** device (or PipeWire passthrough) with **Allow passthrough** and **Dolby TrueHD capable receiver** enabled.

---

## 5. AVR Input Check

- Switch your AVR to the HDMI input connected to your Kodi box before starting a measurement.
- Make sure the AVR's sound mode is set to **Auto / Direct / Multi Ch In** (for LPCM) or **Dolby Atmos** (it switches automatically when a TrueHD Atmos sweep starts) — avoid upmixers like Dolby Surround or DTS Neural:X during **Post-EQ Verification**.
- For **Raw Room Calibration**, IMPULSE temporarily disables AVR EQ, Dynamic EQ, and bass management automatically during sweeps and restores your exact settings afterward.

---

## Troubleshooting

| Symptom | Fix |
|---|---|
| **IMPULSE cannot connect to Kodi** | Verify **Allow remote control via HTTP** is on, confirm Kodi's IP and port (`8080`), and ensure both devices are on the same LAN/VLAN. |
| **Kodi starts playing but stays silent / times out** | Check your computer's firewall — Kodi fetches the sweep over HTTP from IMPULSE on a local ephemeral port. Allow IMPULSE through Windows Defender Firewall / Linux `ufw` on your private network. |
| **Atmos height speakers play out of bed speakers or fall back to PCM** | Enable **Expert** mode in Kodi Audio settings, turn on **Allow passthrough** and **Dolby TrueHD capable receiver**, disable Android's **Dolby Audio Processing**, and make sure Kodi is plugged directly into the AVR (not TV ARC). |
| **Sweeps are very quiet even with AVR turned up** | Press `+` in Kodi (or check the Kodi volume bar) to verify Kodi's internal volume is at `100%` (`0.0 dB`). |
