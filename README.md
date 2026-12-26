<img src="docs/cover.png" width="100%" alt="Rust Replay">

<p align="center">
  <strong>Save the last play with Alt + F10</strong><br>
  Keep 15 seconds to 10 minutes of gameplay in memory or on disk. Capture one display or both.
</p>

<p align="center">
  <a href="https://github.com/Anerson-Auf/RustReplay/releases/latest"><img src="docs/download.en.svg" width="216" alt="Download Rust Replay"></a><br>
  <sub><a href="README.ru.md" lang="ru">Русский</a> &nbsp; · &nbsp; Windows 10/11 x64 &nbsp; · &nbsp; NVIDIA NVENC / AMD AMF &nbsp; · &nbsp; FFmpeg</sub>
</p>

<p align="center">
  <img src="docs/window.png" width="484" alt="Rust Replay panel set to capture both displays at 120 FPS with a ten-minute disk buffer">
</p>

## Your first replay

1. Install [FFmpeg](https://www.gyan.dev/ffmpeg/builds/) with `ddagrab` and either `h264_nvenc` or `h264_amf`. On Windows you can run `winget install --id Gyan.FFmpeg -e`.
2. Download the file ending in `-setup.exe` from the [latest release](https://github.com/Anerson-Auf/RustReplay/releases/latest). The other EXE runs without installation.
3. Launch Rust Replay. It starts in the system tray with capture off. Press <kbd>Alt</kbd> + <kbd>Z</kbd> or click the tray icon to open the panel in the top-right corner of the display under your pointer.
4. Click **Choose folder**, select a display, and turn on **Mic** if you want to record your voice. Click **Start replay** and press <kbd>Esc</kbd> to hide the panel.
5. Press <kbd>Alt</kbd> + <kbd>F10</kbd> after a moment worth keeping. A system chime confirms the save. Click **Open** to see your clips.

The language menu in the header offers **System default**, **English** and **Русский**. System default follows your Windows display language at startup and falls back to English for unsupported languages.

| Action | Shortcut |
| --- | --- |
| Show or hide settings | <kbd>Alt</kbd> + <kbd>Z</kbd> |
| Start or stop replay | <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>F10</kbd> |
| Save a clip | <kbd>Alt</kbd> + <kbd>F10</kbd> |
| Hide settings | <kbd>Esc</kbd> or click outside |
| Quit | Right-click the tray icon → **Quit** |

If another overlay owns Alt + Z, Rust Replay tries **Alt + Shift + Z**. The panel and tray menu show the available shortcut. The tray menu also lets you start, stop and save without hotkeys.

**Displays.** Capture includes the entire display, including notifications and other windows. **Both displays** saves two native-resolution MP4s with the same timestamp and separate `- 1` and `- 2` suffixes. The bitrate applies to each display. Both outputs must be available on the default graphics adapter, with two simultaneous encoding sessions supported.

**Audio.** Enable **System** and **Mic** independently. Rust Replay uses the default Windows devices at capture start. When both are on, it mixes them into one stereo AAC track at 48 kHz. Both clips share the same mix. The microphone is off by default. Toggle **Chime** to mute save confirmations.

## Where to keep the buffer

| Mode | During capture | When saving |
| --- | --- | --- |
| **RAM** | Keeps compressed video and audio in memory | Writes the MP4 to your folder |
| **Disk** | Reuses temporary files in your folder | Needs room for the buffer and the MP4 at the same time |

Start with RAM for short replays. If you need longer clips and memory is tight, switch to disk. Check the estimated hourly writes first. Disk mode writes continuously, even when you never save a clip.

The panel estimates buffer and file sizes. FFmpeg, the app and graphics drivers use additional memory. Windows may cache temporary files. Rust Replay checks free space on the selected drive. If that drive is unavailable, the app reports an error.

Save any moment you want to keep before stopping. Stopping clears unsaved footage. You can then change settings or click **Change** to pick another folder.

<details>
<summary><strong>Frame rates and graphics cards</strong></summary>

- Choose a target of 30, 60, 120 or 240 FPS. Capture can repeat frames when the display refresh rate, game frame rate or capture throughput falls below the target. Start with 30 FPS at 8 Mbps.
- **Auto** selects an encoder based on the primary Windows display adapter. On NVIDIA, [ddagrab](https://ffmpeg.org/ffmpeg-filters.html#ddagrab) sends D3D11 frames to NVENC. The [AMD AMF](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/wiki/Build-FFmpeg-with-AMF-Support) path converts BGRA to NV12 on the CPU for FFmpeg 7 compatibility. Radeon hardware testing is still pending.
- Select an encoder manually if detection fails. There is no software H.264 fallback.

</details>

<details>
<summary><strong>How capture works</strong></summary>

Rust manages a rolling buffer of compressed MPEG-TS packets. Each group starts with a keyframe. Once the buffer fills, the oldest group expires. Disk mode keeps the current group in memory and moves each completed group to a temporary file. Saving holds references to those groups until the clip is complete.

FFmpeg remuxes the streams into MP4 without re-encoding. Keyframe boundaries can change clip length by about one second. While the buffer fills, saving keeps the available portion. A background thread releases capture resources when you stop.

</details>

<details>
<summary><strong>Updates and settings</strong></summary>

This repository is private. Install [GitHub CLI](https://cli.github.com/) and run `gh auth login` with an account that can access RustReplay to enable updates. Recording works without GitHub CLI.

Release builds check GitHub Releases at startup. Click **Update to…** to install an available version. Rust Replay checks the file size and SHA-256 against the release metadata and replaces the executable. Quit from the tray and relaunch to finish. The executable directory must be writable.

Settings live in `%LOCALAPPDATA%\Rust Replay\settings.json`. Video and audio stay on your machine.

</details>

<details>
<summary><strong>Build and test</strong></summary>

Install stable Rust with MSVC, Visual Studio C++ Build Tools and the Windows SDK. Packaging requires Inno Setup 6.

```powershell
cargo test --locked -p rust-replay --bin rust-replay -j 2
cargo build --locked --release -p rust-replay --bin rust-replay -j 2
```

The optional NVENC test requires an NVIDIA GPU and both FFmpeg and FFprobe on PATH. It generates two temporary clips, checks their tracks and decodes each result.

```powershell
cargo test --locked -p rust-replay --bin rust-replay -j 2 nvenc_round_trip -- --ignored --nocapture
```

To release, update the version in Cargo.toml and Cargo.lock. Push a matching `vX.Y.Z` tag on `main` to build the installer and standalone EXE.

</details>
