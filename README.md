<div align="center">

<img src="apps/veil-ui/assets/veilx-logo.png" alt="VeilX Logo" width="96" />

<h1>VeilX</h1>

<p><em>Lightweight, zero-idle-CPU Dynamic Island desktop overlay for Windows built with Rust and Slint.</em></p>

<p>
  <img src="https://img.shields.io/badge/Rust-Stable-111216?style=for-the-badge&logo=rust&logoColor=white" alt="Rust" />
  <img src="https://img.shields.io/badge/Slint-Skia-111216?style=for-the-badge&logoColor=white" alt="Slint Skia" />
  <img src="https://img.shields.io/badge/Direct3D_11-HLSL-111216?style=for-the-badge&logoColor=white" alt="Direct3D 11 HLSL" />
  <img src="https://img.shields.io/badge/Windows-10%20%2F%2011-111216?style=for-the-badge&logo=windows11&logoColor=white" alt="Windows 10/11" />
</p>

<p>
  <a href="https://github.com/criyus/VeilX/releases/tag/v0.3.0">
    <img src="https://img.shields.io/github/v/release/criyus/VeilX?style=for-the-badge&color=111216&labelColor=18181B&label=Release" alt="GitHub Release" />
  </a>
  <a href="https://github.com/criyus/VeilX/actions/workflows/ci.yml">
    <img src="https://img.shields.io/github/actions/workflow/status/criyus/VeilX/ci.yml?branch=main&style=for-the-badge&color=111216&labelColor=18181B&label=CI" alt="CI Status" />
  </a>
  <a href="Cargo.toml">
    <img src="https://img.shields.io/badge/License-MIT-111216?style=for-the-badge&labelColor=18181B" alt="MIT License" />
  </a>
</p>

<p>
  <a href="#özellikler">Özellikler</a> &middot;
  <a href="#kurulum">Kurulum</a> &middot;
  <a href="#mimari">Mimari</a> &middot;
  <a href="#kaynaktan-derleme">Kaynaktan Derleme</a>
</p>

</div>

---

## Özellikler

- **Ada & Çentik (`Notch`) Modları:** Üst kenara yaslı içbükey kulakçıklı `Çentik` veya ayarlanabilir üst boşluklu yüzen `Ada` formu; çoklu monitör ve per-monitor DPI v2 desteği.
- **6 Yüzey Teması + GPU Liquid Glass:** `Siyah`, `Grafit`, `Rosé`, `Lavanta`, `Şeftali` ve `Sakura` katı yüzeylerinin yanında, **Direct3D 11 + DXGI Desktop Duplication + DirectComposition SwapChain + 3 geçişli HLSL Pixel Shader** ile çalışan gerçek optik kırılmalı **Liquid Glass** teması.
  - Canlı **`Cam Saydamlığı`** (`%0–%100`) ayarı ve `Liquid` aktifken otomatik **Monokrom** vurgu kilidi.
  - Hibrit GPU (Optimus / çoklu adaptör) desteği, `DEVICE_REMOVED` toparlanması ve bölgesel VRAM yakalama (`CopySubresourceRegion`).
- **Sıfır Boşta CPU & Oyun Dostu `GameStrip`:** Global klavye/fare kancası (`WH_MOUSE_LL` / `WH_KEYBOARD_LL`) veya odak çalma yok; hareketsiz durumda GPU/CPU beklemede kalır. Borderless Windowed tam ekran oyunlarda canlı FPS (ETW), CPU, GPU, RAM, Ağ ve Saat gösteren ince `GameStrip` şeridine geçerken GPU Liquid yakalaması otomatik duraklatılır.
- **Medya Kontrolü (SMTC):** Albüm kapağı, animasyonlu dalga ilerleme çubuğu, parça geçişi, Core Audio ses düzeyi ve global kısayol destekli mikrofon susturma.
- **Kartlı Pano Geçmişi:** Metin, bağlantı, hex renk, disk önbellekli ekran görüntüsü (`CF_DIB`/`CF_DIBV5`) ve Windows Explorer dosya/klasör (`CF_HDROP`) desteği, filtreleme ve sabitleme.
- **Dosya Rafı & Telefona Gönder:** OLE sürükle-bırak (`IDropTarget` / `DoDragDrop`) geçici dosya alanı ve aynı Wi-Fi ağı üzerinden tek kullanımlık oturum token'lı QR kod ile telefona dosya aktarımı.
- **Zamanlayıcı, PC Deck, 3×2 Başlatıcı & 2×2 Modüler Widget'lar:** Saniye hassasiyetli zamanlayıcı + sentezlenmiş PCM alarm tonu, varsayılan kapalı yerel ağ PC Deck uzaktan kontrolü, tek tıkla ekran yakalama (`Ekran Görüntüsü`, `Kırp`, `Kayıt`), 6 uygulama kısayol yuvası ve slot bazlı özelleştirilebilir 2×2 **Widget'lar** (Saat/Dünya Saati, Hava, Görevler, Pil, Sayaç, Win32 CPU/RAM, Fotoğraf).
- **1:1 Canlı Ayarlar Önizlemesi & Uygulama İçi Güncelleme:** Ayarlar penceresinde `Görünüm`, `GameStrip` ve `Widget'lar` sekmeleri için birebir canlı ada önizlemesi; sıfır arka plan yüklü, isteğe bağlı GitHub Releases güncelleme denetleyici ve SHA-256 doğrulamalı sessiz kurulum desteği.

> [!NOTE]
> **`Liquid` Modu ve Ekran Görüntüsü (`Win+Shift+S`):** `Liquid` yüzeyi aktifken DXGI Desktop Duplication'ın kendi kendini yakalayıp sonsuz döngüye girmesini önlemek için ada penceresinde `WDA_EXCLUDEFROMCAPTURE` uygulanır. Bu nedenle `Win+Shift+S` ekran alıntısında ada yalnızca `Liquid` modunda gizlenir; diğer 6 yüzey temasında normal şekilde yakalanır. Oyun içi `GameStrip` görünürlüğü için oyunların **Borderless Windowed (Çerçevesiz Pencere)** modunda çalışması gerekir.

---

## Kurulum

1. [GitHub Releases](https://github.com/criyus/VeilX/releases/tag/v0.3.0) sayfasından **`VeilX-Setup-0.3.0.exe`** (ve isteğe bağlı **`SHA256SUMS.txt`**) dosyasını indirin.
2. Kurulum yönetici izni (UAC) gerektirmez ve kullanıcı dizinine (`%LOCALAPPDATA%\Programs\VeilX`) kurulur.

İndirilen kurulum dosyasının bütünlüğünü PowerShell ile doğrulamak için:

```powershell
Get-FileHash .\VeilX-Setup-0.3.0.exe -Algorithm SHA256
```

Çıktıdaki SHA-256 özeti `SHA256SUMS.txt` içeriğiyle birebir eşleşmelidir.

---

## Mimari

VeilX, tekil sonlu durum makinesi (`veil-core`) etrafında katı bağımlılık sınırlarıyla ayrılmış bir Rust Cargo workspace'idir:

| Crate | Sorumluluk | Güvenlik / Bağımlılık Sınırı |
| :--- | :--- | :--- |
| `crates/veil-core` | Merkezi FSM (`IslandState`), olay/komut kanalları, `config.toml`, pano/raf/zamanlayıcı saf mantığı | `#![forbid(unsafe_code)]`, sıfır `windows` / OS bağımlılığı |
| `crates/veil-win32` | Odak çalmayan overlay HWND, `WM_NCHITTEST`, DPI, tam ekran/ETW FPS tespiti, GPU Liquid Glass (D3D11/DXGI/HLSL), tekil çalışma kilidi | Tüm `unsafe` bloklarında `// SAFETY:` zorunlu |
| `apps/veil-ui` | Slint (`renderer-skia`) arayüz kabuğu, harici `SettingsWindow` / `PhoneShareWindow`, sistem tepsisi | El yazımı `unsafe` yok, ham Win32/COM çağrısı yok |
| `crates/veil-smtc` | WinRT SMTC medya oturumu dinleyici ve kapak önbelleği | Yalnızca `veil-core`'a bağımlı |
| `crates/veil-audio` | Windows Core Audio ana ses ve mikrofon durumu kontrolü | Yalnızca `veil-core`'a bağımlı |
| `crates/veil-clipboard` | SQLite tabanlı pano geçmişi, `CF_DIB`/`CF_HDROP` okuma ve görsel önbelleği | Yalnızca `veil-core`'a bağımlı |
| `crates/veil-shelf` | OLE `IDropTarget` / `DoDragDrop` dosya rafı ve yerel LAN QR dosya sunucusu | Yalnızca `veil-core`'a bağımlı |
| `crates/veil-stats` | CPU, GPU (NVML), RAM, ağ telemetrisi ve Open-Meteo hava durumu | Yalnızca `veil-core`'a bağımlı, sıfır `unsafe` |
| `crates/veil-deck` | İsteğe bağlı açılan Axum HTTP/WebSocket yerel ağ PC Deck sunucusu | Yalnızca `veil-core`'a bağımlı, sıfır `unsafe` |

---

## Kaynaktan Derleme

### Gereksinimler

- **Windows 10 / 11 (x64)**
- **Rust (`stable` toolchain)** + `clippy` bileşeni
- *(İsteğe bağlı)* Kurulum paketi üretmek için **Inno Setup 6 (`ISCC.exe`)**

### Derleme ve Doğrulama Komutları

```powershell
# Derleme, Clippy ve birim testleri
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# veil-core OS bağımsızlığı doğrulaması
cargo tree -p veil-core

# Optimize edilmiş tekil ikili (target\release\VeilX.exe)
cargo build --release -p veil-ui

# İsteğe bağlı: Inno Setup kurulum paketi (Output\VeilX-Setup-0.3.0.exe)
& "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" /DMyAppVersion=0.3.0 installer\VeilX.iss
```
