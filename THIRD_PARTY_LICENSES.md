# Third-Party Licenses & Model Attributions

VeilX itself is licensed under the **MIT License**. This file documents third-party runtime
libraries, optional Voice Pack ONNX models, and the commercial-clean training data used to
produce `hey_veil.onnx`.

---

## 1. Runtime Rust Dependencies (0 GPL / LGPL / AGPL)

All runtime Rust crates linked into `VeilX.exe` (including `veil-voice`) use permissive open-source
licenses (**MIT**, **Apache-2.0**, **BSD-2-Clause**, **BSD-3-Clause**, **ISC**, **Zlib**,
**Unicode-3.0**, or **MPL-2.0** where applicable). No GPL, LGPL, or AGPL dependencies are included.

Key runtime components:

| Crate | Purpose | License |
| --- | --- | --- |
| `slint`, `i-slint-backend-winit` | UI rendering (Skia backend) | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 *(note: dual-licensed; verify commercial/Royalty-free terms before distribution)* |
| `tokio` | Async runtime | MIT |
| `cpal` | Lock-free audio capture (WASAPI) | Apache-2.0 |
| `ringbuf` | Lock-free SPSC audio ring buffer | MIT OR Apache-2.0 |
| `rubato` | FFT sample-rate conversion | MIT |
| `rustfft` | FFT for Kaldi Fbank extraction | MIT OR Apache-2.0 |
| `ort` | ONNX Runtime Rust bindings | MIT OR Apache-2.0 |
| `hound` | WAV PCM encoding | Apache-2.0 |
| `reqwest` | Cloud STT & Voice Pack streaming HTTP client | MIT OR Apache-2.0 |
| `sha2` | SHA-256 verification | MIT OR Apache-2.0 |
| `hex` | Hex digest encoding | MIT OR Apache-2.0 |
| `serde`, `serde_json`, `toml` | Serialization & config | MIT OR Apache-2.0 |
| `thiserror` | Error modeling | MIT OR Apache-2.0 |
| `tracing`, `tracing-subscriber` | Structured diagnostics | MIT |
| `windows`, `windows-core` | Win32 / WinRT bindings | MIT OR Apache-2.0 |
| `rusqlite` | Clipboard SQLite persistence | MIT |
| `axum`, `tower-http` | On-demand local PC Deck server | MIT |
| `image` | Thumbnail & ambient art decoding | MIT OR Apache-2.0 |
| `qrcode` | LAN share / Deck QR generation | MIT OR Apache-2.0 |

Run `cargo tree --format "{p} | {l}"` from the workspace root to inspect the full transitive
dependency license graph.

---

## 2. UI Icons & Visual Assets

| Asset | Upstream Project | Location | License |
| --- | --- | --- | --- |
| **Lucide Icons** | [lucide-icons/lucide](https://github.com/lucide-icons/lucide) | `apps/veil-ui/assets/icons/*.svg` | **ISC License** |

---

## 3. Optional Voice Pack ONNX Models

The optional Voice Pack is downloaded on demand into `%LOCALAPPDATA%\VeilX\models\voice\` only
when the user chooses to enable and download it.

| Model File | Upstream Project | License |
| --- | --- | --- |
| `silero_vad.onnx` | [Silero VAD v5](https://github.com/snakers4/silero-vad) | **MIT** |
| `melspectrogram.onnx` | [openWakeWord](https://github.com/dscripka/openWakeWord) | **Apache-2.0** |
| `embedding_model.onnx` | [openWakeWord](https://github.com/dscripka/openWakeWord) | **Apache-2.0** |
| `camplus.onnx` | [3D-Speaker CAM++](https://github.com/alibaba-damo-academy/3D-Speaker) (via sherpa-onnx export) | **Apache-2.0** |
| `hey_veil.onnx` | VeilX custom wake word model (v2) | **MIT** (VeilX) |

---

## 4. `hey_veil.onnx` Clean Training Data Attributions

`hey_veil.onnx` (v2) is trained exclusively on commercially permissive / attribution-licensed sources
(no ACAV100M, ESC-50, MUSAN, or DEMAND datasets):

| Resource | Role | License |
| --- | --- | --- |
| [ResembleAI/chatterbox](https://github.com/resemble-ai/chatterbox) | Multilingual / Turkish synthetic & voice-cloned speech generation (`hey_veil.onnx` v2) | **MIT** |
| [Kokoro-82M](https://huggingface.co/hexgrad/Kokoro-82M) | Synthetic positive & adversarial speech generation | **Apache-2.0** |
| [pyroomacoustics](https://github.com/LCAV/pyroomacoustics) | Synthetic room impulse response (RIR) room acoustics augmentation | **MIT** |
| Google FLEURS (`tr_tr`) | Turkish speech training/validation corpus & reference speakers | **CC-BY 4.0** |
| OpenSLR LibriSpeech (`train-clean-100`) | English speech training/validation corpus | **CC-BY 4.0** |
| Project author recordings | Positive & hard-negative `"Hey Veil"` voice samples | First-party / MIT |

Attribution notice for CC-BY 4.0 datasets:
- **FLEURS:** Conneau et al., *FLEURS: Few-shot Learning Evaluation of Universal Representations of Speech*, Google Research, licensed under CC-BY 4.0.
- **LibriSpeech:** Panayotov et al., *LibriSpeech: An ASR Corpus Based on Public Domain Audio Books*, OpenSLR SLR12, licensed under CC-BY 4.0.
