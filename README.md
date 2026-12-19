<div align="center">

<p><a href="README.md"><strong>English</strong></a> &middot; <a href="README.tr.md">Türkçe</a></p>

<img src="apps/veil-ui/assets/veilx-logo.png" alt="VeilX Logo" width="96" />

<h1>VeilX</h1>

<p><em>A lightweight, zero-idle-CPU Dynamic Island &amp; Control Center overlay for Windows 10/11, built with Rust and Slint.</em></p>

<p>
  <img src="https://img.shields.io/badge/Rust-Stable-111216?style=for-the-badge&logo=rust&logoColor=white" alt="Rust" />
  <img src="https://img.shields.io/badge/Slint-Skia-111216?style=for-the-badge&logoColor=white" alt="Slint" />
  <img src="https://img.shields.io/badge/Windows-10%20%2F%2011-111216?style=for-the-badge&logo=windows11&logoColor=white" alt="Windows 10/11" />
  <a href="https://github.com/criyus/VeilX/releases/tag/v0.4.0">
    <img src="https://img.shields.io/badge/Release-v0.4.0-111216?style=for-the-badge&labelColor=18181B" alt="Release v0.4.0" />
  </a>
  <a href="Cargo.toml">
    <img src="https://img.shields.io/badge/License-MIT-111216?style=for-the-badge&labelColor=18181B" alt="MIT License" />
  </a>
</p>

<p>
  <a href="#features">Features</a> &middot;
  <a href="#installation">Installation</a> &middot;
  <a href="#architecture">Architecture</a> &middot;
  <a href="#build-from-source">Build from Source</a>
</p>

<table>
  <tr>
    <td align="center" width="33%">
      <img src="docs/assets/hero-controls.png" alt="VeilX Windows 11 Control Center" /><br />
      <sub><strong>Control Center</strong></sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/assets/hero-assistant.png" alt="VeilX 31-Action AI Assistant" /><br />
      <sub><strong>AI Assistant</strong></sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/assets/hero-widgets.png" alt="VeilX 2x2 Modular Widgets" /><br />
      <sub><strong>2&times;2 Modular Widgets</strong></sub>
    </td>
  </tr>
</table>

</div>

---

## Features

### 31-Action AI Assistant (Local & Cloud)
- **Model-Agnostic Providers:** Connect local servers (**Ollama**, **LM Studio**, **llama.cpp**, or custom endpoints) or cloud APIs (**Groq**, **Gemini**, **OpenAI**, **Claude**, **Grok**, **OpenRouter**, or custom).
- **Per-Provider Isolation:** API keys are stored separately per provider in Windows Credential Manager (never written to plaintext config files or logs), and each provider remembers its own model and endpoint.
- **Searchable Model Picker:** Discover available models with one click and filter large model catalogs live.
- **Rust-Side Hallucination Lock:** Every system action (volume, brightness, media, timers, widgets, shelf, clipboard, launcher, power mode, themes) is strictly verified in Rust so the assistant never claims an action succeeded when it failed. Disabled by default until enabled in Settings.

### Windows 11 Control Center
- **Smooth Vertical Sliders:** Drag **Brightness** and **Volume** capsules with zero stutter and live percentage readouts.
- **Quick Hardware Cards:** Toggle **Wi-Fi**, **Bluetooth**, **Night Light**, and **Mute**, monitor live **Focus (Do Not Disturb)** status with one-click Windows notification settings access, and view live **Battery / AC** status.
- **3-Way Power Mode:** Switch instantly between **Battery**, **Balanced**, and **Performance** modes.
- **Live Two-Way Sync:** Reflects changes made in Windows automatically while the Controls tab is open, and pauses completely when closed (`0%` idle CPU/GPU).

### Dynamic Island & Notch + 0% Idle CPU/GPU
- **Island & Notch Shapes:** Choose a seamless top-edge **Notch** with concave ears or a floating **Island** with adjustable top margin, multi-monitor targeting, and per-monitor DPI scaling.
- **6 Solid Themes + GPU Liquid Glass:** Switch between **Black**, **Graphite**, **Rosé**, **Lavender**, **Peach**, **Sakura**, or real-time optical refraction **Liquid Glass** with live glass transparency control (`0%–100%`).
- **Lucide Icons (ISC) System:** Uniform, crisp, thin-stroke **Lucide Icons** across the entire dock and Settings UI with solid media transport controls.
- **GameStrip for Games:** Automatically collapses into a slim live telemetry bar (FPS, CPU, GPU, RAM, Network, Clock) in Borderless Windowed games with zero focus stealing and automatic Liquid capture pause.
- **SMTC Media Controls:** Album artwork, ambient horizontal glow, animated wave seek bar, track transport, volume, and global-hotkey microphone mute.
- **Card-Based Clipboard History:** Filterable cards for text, links, hex colors, screenshots, and copied files/folders with pinning and instant copy.
- **File Shelf & Send to Phone:** Temporary drag-and-drop file tray with one-click local Wi-Fi QR transfer directly to your phone.
- **2×2 Modular Widgets, Launcher & Timer:** Independently customizable 4-slot widget grid (Clock & World Clock, Weather, To-Do, Battery, Timer, CPU/RAM, Photo), 6-slot app launcher with quick capture tools, countdown timer with synthesized chime, optional LAN PC Deck, and built-in GitHub Releases updater with SHA-256 verification.

> [!NOTE]
> **Liquid Theme & Screenshots (`Win+Shift+S`):** While **Liquid Glass** is active, VeilX excludes itself from desktop capture to prevent recursive feedback, so the island is hidden in `Win+Shift+S` snips only in Liquid mode (all 6 solid themes appear normally). For in-game **GameStrip**, run games in **Borderless Windowed** mode.

---

## Installation

1. Download **`VeilX-Setup-0.4.0.exe`** (and optionally **`SHA256SUMS.txt`**) from [GitHub Releases](https://github.com/criyus/VeilX/releases/tag/v0.4.0).
2. Verify the installer integrity in PowerShell:

```powershell
Get-FileHash .\VeilX-Setup-0.4.0.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

3. Run **`VeilX-Setup-0.4.0.exe`** — installs cleanly to `%LOCALAPPDATA%\Programs\VeilX` with no administrator privileges (UAC) required.

---

## Architecture

VeilX is structured as a 9-crate Rust Cargo workspace centered around a pure, OS-independent finite state machine (`veil-core`), verified by **220 unit tests**:

| Crate | Responsibility | Safety & Dependency Boundary | Tests |
| :--- | :--- | :--- | :---: |
| `crates/veil-core` | Central FSM (`IslandState`), event/command channels, `config.toml`, 31-action `assistant.rs` parser/schema, clipboard/shelf/timer/widget/updater pure logic | `#![forbid(unsafe_code)]`, zero `windows` / OS dependencies | 94 |
| `crates/veil-win32` | Non-activating overlay window, hit-testing, DPI, fullscreen & ETW FPS, `controls.rs` (LCD brightness, Radio, Night Light, WNF Focus, Power Mode), Credential Manager, GPU Liquid Glass, single-instance lock | Every `unsafe` block documented with `// SAFETY:` | 51 |
| `apps/veil-ui` | Slint (`renderer-skia`) desktop shell, 1:1 live preview `SettingsWindow`, `PhoneShareWindow`, Lucide Icons (ISC), system tray | `#![deny(unsafe_code)]`, zero raw Win32/COM calls | 21 |
| `crates/veil-stats` | CPU, GPU (NVML), RAM, network telemetry, Open-Meteo weather, OpenAI-compatible `assistant.rs` client, GitHub Releases updater | Depends only on `veil-core`, zero `unsafe` | 19 |
| `crates/veil-shelf` | OLE drag-and-drop file shelf and on-demand local Wi-Fi QR HTTP transfer server | Depends only on `veil-core` | 12 |
| `crates/veil-clipboard` | SQLite clipboard history, image & file clipboard decoding, disk thumbnail cache | Depends only on `veil-core` | 10 |
| `crates/veil-smtc` | Windows SMTC media session watcher, timeline tracking, and cover artwork cache | Depends only on `veil-core` | 6 |
| `crates/veil-deck` | Opt-in local network Axum HTTP/WebSocket PC Deck server | Depends only on `veil-core`, zero `unsafe` | 5 |
| `crates/veil-audio` | Core Audio master volume and microphone mute controller | Depends only on `veil-core` | 2 |

---

## Build from Source

### Prerequisites
- **Windows 10 / 11 (x64)**
- **Rust (`stable` toolchain)** with `clippy`
- *(Optional)* **Inno Setup 6 (`ISCC.exe`)** to build the installer package

### Build & Verification Commands

```powershell
# Type-check, lint (warnings denied), and run all 220 unit tests
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Verify veil-core stays 100% free of Windows/OS dependencies
cargo tree -p veil-core

# Build optimized standalone release binary (target\release\VeilX.exe)
cargo build --release -p veil-ui

# Optional: build Windows installer (Output\VeilX-Setup-0.4.0.exe)
& "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" /DMyAppVersion=0.4.0 installer\VeilX.iss
```
