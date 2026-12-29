<img src="docs/cover.png" width="100%" alt="Rust Replay">

<p align="center">
  <strong>Save the last play with Alt + F10</strong><br>
  Keep 15 seconds to 10 minutes of gameplay in memory or on disk. Capture one display or both.
</p>

<p align="center">
  <a href="https://github.com/Anerson-Auf/RustReplay/releases/latest"><img src="docs/download.en.svg" width="216" alt="Download Rust Replay"></a><br>
  <sub><a href="README.ru.md" lang="ru">Русский</a> &nbsp; · &nbsp; Windows 10/11 x64 &nbsp; · &nbsp; NVENC / AMF / Quick Sync &nbsp; · &nbsp; FFmpeg</sub>
</p>

<p align="center">
  <img src="docs/window.png" width="484" alt="Rust Replay panel set to capture both displays at 120 FPS with a ten-minute disk buffer">
</p>

## First capture

1. Download the **setup.exe** from [Releases](https://github.com/Anerson-Auf/RustReplay/releases/latest). Open Rust Replay from the tray or press **Alt + Z**.
2. Click **Choose folder**. Select a display on **Replay**, or pick a running game in **Video → Capture target**.
3. Choose your audio sources. The microphone stays off until you enable it.
4. Click **Start replay** and hide the panel with **Esc**. Press **Alt + F10** to keep a clip. A double tap and a notification confirm a successful save. **Library** opens the preview and trim controls.

Rust Replay uses an existing FFmpeg when possible. Native display capture works with FFmpeg 7.1.1 and `ddagrab`. Window capture and resizing use `gfxcapture` with HWND support. If FFmpeg is missing or lacks this filter, the panel offers to download [Gyan FFmpeg 9.1](https://github.com/GyanD/codexffmpeg/releases/tag/9.1) once. The app verifies the 264 MB archive against a pinned SHA-256 and installs two executables under `%LOCALAPPDATA%\Rust Replay\tools`. This leaves the system PATH unchanged. Start recording again after installation.

### Default controls

| Action | Shortcut |
| --- | --- |
| Open or hide the panel | **Alt + Z** |
| Start or stop capture | **Alt + Shift + F10** |
| Save the whole buffer | **Alt + F10** |
| Save up to 15 seconds, 1 minute or 5 minutes | **Alt + F7**, **Alt + F8**, **Alt + F9** |
| Push-to-talk when enabled | Hold **V** |
| Hide settings | **Esc** or click outside |

Open **Controls** to rebind a shortcut. Press Backspace to clear it. If Alt + Z is taken, the app tries Alt + Shift + Z. The screenshot shows custom bindings. You can also choose which corner shows the panel and notifications. The language menu follows Windows by default, with English and Russian overrides.

Check **Replay → Start with Windows** to open Rust Replay in the tray when you sign in. This setting is optional. Recording a game automatically has its own switch under **Video → Auto record games**.

### Video and games

- **Instant replay** keeps a rolling 15-second to 10-minute window. All save shortcuts use the same buffer. A clip starts at the preceding keyframe and can only include footage still buffered. Stop clears unsaved footage.
- **Continuous** writes fragmented MP4 directly to the chosen folder until you stop. Both displays produce separate files. The bitrate applies to each display.
- **Game capture** targets a window belonging to the selected executable. Close other windows of the same executable first. Capture stops when the game closes. Rust Replay requests capture exclusion for its own panel and save overlay. Test protected or exclusive fullscreen games in borderless mode.
- Set codec, frame rate, bitrate, sound and resolution, then choose **Save for this game**. Enable **Auto record games** to start a saved profile when its game enters the foreground. Stopping manually suppresses automatic restart for that process. The profile includes the recording mode and microphone state.
- Enter **1–240 FPS** and **1–150 Mbps** with the keyboard, then press Enter. Choose native resolution or 720p, 1080p, 1440p or 2160p with aspect-preserving scaling. Adaptive FPS uses variable timestamps to avoid filling gaps with repeated frames. Actual rates depend on the source, display and GPU.

| Encoder | Video path |
| --- | --- |
| NVIDIA NVENC | D3D11 capture and GPU scaling feed the encoder without a raw-frame download |
| AMD AMF | CPU conversion from BGRA to NV12 for compatibility |
| Intel Quick Sync | NV12 input to the QSV hardware encoder |

Auto uses the primary adapter. H.264, HEVC and AV1 need encoding support in the selected GPU, driver and FFmpeg build. There is no software encoding fallback. Synthetic video tests cover H.264 on AMF and NVENC, HEVC on NVENC and software-encoded AV1 for the container. Live capture on Radeon, QSV and hardware AV1 still need device testing.

### Sound

Under **Controls → Sound alerts**, choose all sounds, saves only, replay start and stop only, or off. **Chime** on the Replay tab mutes and restores your selection. A rising tone means the first clip is ready to save. Each display needs at least half a second of video. With two displays, only complete fragments within the shared interval count. A falling tone means replay has stopped. A double tap confirms a successful save, including a trim or a finished continuous recording.

**Audio** lets you set playback, Discord and microphone gain from 0 to 200%. Choose the system mix, exclude one running app, or isolate game audio. App isolation uses Windows process loopback on Windows 11. When Discord is separate, it is removed from system playback. Choose game-only audio to isolate Discord alongside other applications.

Enable <strong>Mix + separate</strong> with multiple sources to keep the default stereo mix and individual AAC tracks for editing. Noise reduction and push-to-talk apply to the microphone. The panel shows the largest audio offset across all tracks and displays when it exceeds 120 ms.

### Storage and recovery

For two displays, Rust Replay uses the earlier of the two video endpoints and the same requested time range for both clips. Each clip contains only complete fragments. If keyframes fall on opposite sides of the requested start, Rust Replay can choose the next keyframe on one display to keep the starts closer together. If the second save fails, the first MP4 stays in the folder.

| Mode | Cost |
| --- | --- |
| RAM | Compressed fragments stay in memory until a save |
| Disk | Temporary files in the chosen folder are reused as the buffer rolls |
| Continuous | Writes one file per display without a replay buffer |

The panel estimates storage and hourly writes. Drivers, FFmpeg and Windows file caching can use additional RAM. Replay saves and trims copy encoded streams.

**Library limit** counts `Replay *.mp4` in the selected folder regardless of filename case. Both displays and clip exports share the remaining space. This includes complete fragments in a recording still in progress. Zero disables the quota. Rust Replay checks available space and stops writing at the limit. It never deletes old clips to make room. After a display change or sleep it starts a fresh buffer when the selected outputs return. An interrupted recording keeps complete fragments where possible. Failed replay encoders get up to three restart attempts after startup.

### Trim a clip

1. Open **Library** and pick a clip. Drag the orange handles to set the start and end. The dimmed sections are outside the selection.
2. Click the filmstrip to seek. **Space** plays or pauses the selection. **Home** jumps to its start. **Reset** restores the full clip.
3. **Save a copy** creates a new MP4 in the same folder. **Replace original** asks for confirmation, checks the output and replaces the source under the same name.

Use **← / →** for 50 ms steps. Hold **Shift** to adjust the left edge or **Ctrl** to adjust the right edge. **I** and **O** set the edges at the playhead.

Preview runs at up to 24 FPS with the first audio track. Export keeps the original encoded streams and all audio tracks. MP4 edit lists align playback between keyframes. A player that ignores them may show earlier frames, and the file can contain hidden pre-roll. Avoid using lossless trimming to remove sensitive footage.

<details>
<summary><strong>Updates and settings</strong></summary>

Install [GitHub CLI](https://cli.github.com/) and run `gh auth login` for in-app updates. You can also download the latest setup file from Releases. Recording works without GitHub CLI.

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

The optional tests below use synthetic signals and temporary files. They require FFmpeg, FFprobe and the corresponding GPU. The NVENC codec test also requires libaom. Each pair test starts two encoders and compares the mix and three separate AAC tracks in RAM and disk modes.

```powershell
cargo test --locked -p rust-replay --bin rust-replay -j 2 nvenc_round_trip -- --ignored --nocapture
cargo test --locked -p rust-replay --bin rust-replay -j 2 capture::roundtrip::nvenc_pair -- --ignored
cargo test --locked -p rust-replay --bin rust-replay -j 2 capture::roundtrip::amf_ -- --ignored --test-threads=1
```

To release, update the version in Cargo.toml and Cargo.lock. Push a matching `vX.Y.Z` tag on `main` to build the installer and standalone EXE.

</details>
