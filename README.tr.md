<div align="center">

<p><a href="README.md">English</a> &middot; <a href="README.tr.md"><strong>Türkçe</strong></a></p>

<img src="apps/veil-ui/assets/veilx-logo.png" alt="VeilX Logo" width="96" />

<h1>VeilX</h1>

<p><em>Rust ve Slint ile geliştirilmiş, Windows 10/11 için hafif ve boşta %0 CPU tüketen Dinamik Ada &amp; Kontrol Merkezi.</em></p>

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
  <a href="#özellikler">Özellikler</a> &middot;
  <a href="#kurulum">Kurulum</a> &middot;
  <a href="#mimari">Mimari</a> &middot;
  <a href="#kaynaktan-derleme">Kaynaktan Derleme</a>
</p>

<table>
  <tr>
    <td align="center" width="33%">
      <img src="docs/assets/hero-controls.png" alt="VeilX Windows 11 Kontrol Merkezi" /><br />
      <sub><strong>Kontrol Merkezi</strong></sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/assets/hero-assistant.png" alt="VeilX 31 Aksiyonlu Yapay Zekâ Asistanı" /><br />
      <sub><strong>Yapay Zekâ Asistanı</strong></sub>
    </td>
    <td align="center" width="33%">
      <img src="docs/assets/hero-widgets.png" alt="VeilX 2x2 Modüler Widget'lar" /><br />
      <sub><strong>2&times;2 Modüler Widget'lar</strong></sub>
    </td>
  </tr>
</table>

</div>

---

## Özellikler

### 31 Aksiyonlu Yapay Zekâ Asistanı (Local & Bulut)
- **Model-Agnostik Sağlayıcılar:** Yerel sunucular (**Ollama**, **LM Studio**, **llama.cpp** veya özel uç noktalar) ya da bulut sağlayıcılar (**Groq**, **Gemini**, **OpenAI**, **Claude**, **Grok**, **OpenRouter** veya özel) ile anında çalışır.
- **Sağlayıcı Bazlı Güvenli İzolasyon:** API anahtarları her sağlayıcı için Windows Credential Manager'da ayrı ayrı saklanır (asla düz metin yapılandırma dosyasına veya loglara yazılmaz); her sağlayıcı kendi model ve uç nokta tercihini hatırlar.
- **Aramalı Model Seçici:** Tek tıkla mevcut modelleri tarayın ve kalabalık listelerde canlı filtreleme yapın.
- **Rust Taraflı Halüsinasyon Kilidi:** Ses, parlaklık, medya, zamanlayıcı, widget, raf, pano, başlatıcı, güç modu ve tema komutları Rust tarafında doğrulanır; başarısız olan bir sistem işlemi asla "yapıldı" diye raporlanmaz. Ayarlar'dan açılana kadar varsayılan olarak kapalıdır.

### Windows 11 Kontrol Merkezi
- **Akıcı Dikey Kaydırıcılar:** **Parlaklık** ve **Ses** kapsüllerini takılmadan sürükleyin ve canlı yüzde değerini görün.
- **Hızlı Donanım Kartları:** **Wi-Fi**, **Bluetooth**, **Gece Işığı** ve **Sesi Kapat** kontrollerini tek tıkla yönetin; canlı **Odak (Rahatsız Etme)** durumunu takip edip tek tıkla Windows bildirim ayarlarını açın ve anlık **Pil / AC Güç** bilgisini izleyin.
- **3'lü Güç Modu:** **Pil**, **Dengeli** ve **Performans** modları arasında anında geçiş yapın.
- **Canlı Çift Yönlü Senkron:** Kontroller sekmesi açıkken Windows'ta yapılan değişiklikleri anlık yansıtır; kapandığında tamamen durur (`%0` boşta CPU/GPU).

### Dinamik Ada & Çentik + %0 Boşta CPU/GPU
- **Ada & Çentik Formları:** Üst kenara içbükey kulakçıklarla oturan **Çentik** veya üst boşluğu ayarlanabilir yüzen **Ada** görünümü; çoklu monitör seçimi ve ekran başına DPI ölçekleme.
- **6 Katı Tema + GPU Liquid Glass:** **Siyah**, **Grafit**, **Rosé**, **Lavanta**, **Şeftali**, **Sakura** yüzeyleri veya canlı **Cam Saydamlığı** (`%0–%100`) ayarlı gerçek zamanlı optik kırılmalı **Liquid Glass** teması.
- **Lucide Icons (ISC) Sistemi:** Tüm dock ve Ayarlar arayüzünde tek tip, ince çizgili ve keskin **Lucide Icons** seti (dolgun medya oynatma tuşlarıyla).
- **Oyun Dostu GameStrip:** Çerçevesiz Tam Ekran (Borderless Windowed) oyunlarda odak çalmadan ince telemetri çubuğuna (FPS, CPU, GPU, RAM, Ağ, Saat) geçer ve oyun sırasında Liquid yakalamasını otomatik duraklatır.
- **SMTC Medya Kontrolü:** Albüm kapağı, yatay ortam ışıltısı, animasyonlu dalga ilerleme çubuğu, parça geçişleri, ses ayarı ve global kısayol destekli mikrofon susturma.
- **Kartlı Pano Geçmişi:** Metin, bağlantı, renk kodu, ekran görüntüsü ve kopyalanan dosya/klasörler için filtreli, sabitlenebilir yatay kartlar.
- **Dosya Rafı & Telefona Gönder:** Sürükle-bırak geçici dosya rafı ve aynı Wi-Fi üzerinden QR kod ile tek tıkla telefona aktarım.
- **2×2 Modüler Widget'lar, Başlatıcı & Zamanlayıcı:** Slot bazlı özelleştirilebilir 4'lü widget ızgarası (Saat & Dünya Saati, Hava, Görevler, Pil, Sayaç, CPU/RAM, Fotoğraf), ekran yakalama araçlı 6'lı uygulama başlatıcı, özel çanlı geri sayım zamanlayıcısı, isteğe bağlı yerel ağ PC Deck ve SHA-256 doğrulamalı dahili güncelleme denetleyici.

> [!NOTE]
> **`Liquid` Teması ve Ekran Görüntüsü (`Win+Shift+S`):** **Liquid Glass** aktifken sonsuz öz-yakalama döngüsünü önlemek için ada ekran yakalamadan hariç tutulur; bu nedenle `Win+Shift+S` alıntısında yalnızca Liquid modunda gizlenir (diğer 6 katı temada normal görünür). Oyun içi **GameStrip** için oyunların **Borderless Windowed (Çerçevesiz Pencere)** modunda çalışması gerekir.

---

## Kurulum

1. [GitHub Releases](https://github.com/criyus/VeilX/releases/tag/v0.4.0) sayfasından **`VeilX-Setup-0.4.0.exe`** (ve isteğe bağlı olarak **`SHA256SUMS.txt`**) dosyasını indirin.
2. Kurulum paketinin bütünlüğünü PowerShell ile doğrulayın:

```powershell
Get-FileHash .\VeilX-Setup-0.4.0.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

3. **`VeilX-Setup-0.4.0.exe`** dosyasını çalıştırın — yönetici izni (UAC) gerektirmeden `%LOCALAPPDATA%\Programs\VeilX` dizinine kurulur.

---

## Mimari

VeilX, işletim sisteminden tamamen bağımsız merkezi bir sonlu durum makinesi (`veil-core`) etrafında katı sınırlarla ayrılmış 9 crate'lik bir Rust Cargo workspace'idir ve **220 birim testi** ile doğrulanır:

| Crate | Sorumluluk | Güvenlik / Bağımlılık Sınırı | Test |
| :--- | :--- | :--- | :---: |
| `crates/veil-core` | Merkezi FSM (`IslandState`), olay/komut kanalları, `config.toml`, 31 aksiyonlu `assistant.rs` ayrıştırıcı/şeması, pano/raf/zamanlayıcı/widget/güncelleyici saf mantığı | `#![forbid(unsafe_code)]`, sıfır `windows` / OS bağımlılığı | 94 |
| `crates/veil-win32` | Odak çalmayan overlay penceresi, hit-test, DPI, tam ekran & ETW FPS, `controls.rs` (LCD parlaklık, Radio, Gece Işığı, WNF Odak, Güç Modu), Credential Manager, GPU Liquid Glass, tekil çalışma kilidi | Her `unsafe` bloğunda `// SAFETY:` zorunlu | 51 |
| `apps/veil-ui` | Slint (`renderer-skia`) masaüstü kabuğu, 1:1 canlı önizlemeli `SettingsWindow`, `PhoneShareWindow`, Lucide Icons (ISC), sistem tepsisi | `#![deny(unsafe_code)]`, ham Win32/COM çağrısı yok | 21 |
| `crates/veil-stats` | CPU, GPU (NVML), RAM, ağ telemetrisi, Open-Meteo hava durumu, OpenAI-uyumlu `assistant.rs` istemcisi, GitHub Releases güncelleyici | Yalnızca `veil-core`'a bağımlı, sıfır `unsafe` | 19 |
| `crates/veil-shelf` | OLE sürükle-bırak dosya rafı ve isteğe bağlı yerel Wi-Fi QR HTTP dosya aktarım sunucusu | Yalnızca `veil-core`'a bağımlı | 12 |
| `crates/veil-clipboard` | SQLite pano geçmişi, görsel ve dosya panosu çözümleme, disk küçük resim önbelleği | Yalnızca `veil-core`'a bağımlı | 10 |
| `crates/veil-smtc` | Windows SMTC medya oturumu izleyicisi, zaman çizelgesi ve kapak önbelleği | Yalnızca `veil-core`'a bağımlı | 6 |
| `crates/veil-deck` | İsteğe bağlı açılan yerel ağ Axum HTTP/WebSocket PC Deck sunucusu | Yalnızca `veil-core`'a bağımlı, sıfır `unsafe` | 5 |
| `crates/veil-audio` | Core Audio ana ses ve mikrofon susturma denetleyicisi | Yalnızca `veil-core`'a bağımlı | 2 |

---

## Kaynaktan Derleme

### Gereksinimler
- **Windows 10 / 11 (x64)**
- **Rust (`stable` toolchain)** + `clippy` bileşeni
- *(İsteğe bağlı)* Kurulum paketi üretmek için **Inno Setup 6 (`ISCC.exe`)**

### Derleme ve Doğrulama Komutları

```powershell
# Derleme, Clippy (uyarılar hata sayılır) ve 220 birim testi
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# veil-core OS bağımsızlığı doğrulaması
cargo tree -p veil-core

# Optimize edilmiş tekil release ikilisi (target\release\VeilX.exe)
cargo build --release -p veil-ui

# İsteğe bağlı: Windows kurulum paketi (Output\VeilX-Setup-0.4.0.exe)
& "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" /DMyAppVersion=0.4.0 installer\VeilX.iss
```
