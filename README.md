# VeilX

Windows 10/11 için Rust, Slint (`renderer-skia`) ve yerel Win32 API ile geliştirilmiş, sıfır boşta CPU odaklı, saf AMOLED siyah (`#000000`) modüler masaüstü overlay aracı (**v0.1.0**).

## Özellikler

- **Medya Kontrolü:** Windows SMTC entegrasyonu, albüm kapağı ve dinamik vurgu rengi, oynat/duraklat durumuna göre yumuşakça düzleşen animasyonlu dalga ilerleme çubuğu ve sistem ses kontrolü.
- **Dosya Rafı (Shelf) ve Telefona Gönder:** Kopyalama yapmadan dosyaları sürükle-bırak ile geçici olarak tutabileceğiniz, başka uygulamalara tekrar sürükleyebileceğiniz yerel OLE alanı ve aynı Wi-Fi üzerinden QR kodla dosya indirten yerleşik yerel LAN paylaşım penceresi.
- **Kartlı Pano (Clipboard):** Metin, bağlantı, `#RRGGBB` renk kodu, disk önbellekli `CF_DIB`/`CF_DIBV5` ekran görüntüsü ve Windows Explorer `CF_HDROP` dosya/klasör kopyalama geçmişi; kategori filtreleme (`Tümü`, `Metin`, `Link`, `Görsel`, `Dosya`), sabitleme ve yatay kart gezintisi.
- **Hızlı Eylemler (Deck) ve Mikrofon Susturma:** Yerel ağ üzerinden telefon kontrolü (PC Deck) ve Windows Core Audio tabanlı global mikrofon susturma kısayolu.
- **Minimalist Zamanlayıcı / Pomodoro:** 5 / 15 / 25 dk önayarlar, klavye destekli `DD : SS` özel süre girişi ve sentezlenmiş tonlamalı alarm çanı.
- **Başlatıcı (Launcher):** Tek tıkla `Ekran Görüntüsü`, `Kırp` (Windows Ekran Alıntısı), `Kayıt` (`Win+Alt+R`) ve gerçek ikonlu 6 adet kalıcı uygulama yuvası.
- **Boşta Görünüm (Idle Display):** `Sade`, `Saat`, `Hava Durumu` (global ülke/şehir aramalı, API anahtarsız Open-Meteo) ve `İkisi Birlikte` modları ile 3 farklı yazı tipi seçeneği (`Modern`, `Mono`, `Geometrik`).
- **GameStrip:** Borderless Windowed oyunlarda canlı `FPS`, `CPU`, `GPU`, `RAM`, `Ağ` ve `Saat` şeridi (her metrik ayarlardan canlı açılıp kapatılabilir).
- **Çoklu Monitör ve Görünüm:** Monitör bazlı `PerMonitorV2` DPI ölçekleme (`Birincil`, `Aktif Pencere` veya sabit monitör), `Ada` / `Çentik (Notch)` şekil seçenekleri, 6 yüzey teması (`Siyah`, `Grafit`, `Rosé`, `Lavanta`, `Şeftali`, `Sakura`) ve yalnızca açıldığında oluşturulan harici `Ayarlar` penceresi.

## Kurulum

1. [GitHub Releases](../../releases) sayfasından `VeilX-Setup-0.1.0.exe` kurulum dosyasını indirin.
2. Kurulumu çalıştırın — yönetici/UAC izni gerektirmez (`PrivilegesRequired=lowest`) ve kullanıcı profiliniz altında `%LOCALAPPDATA%\Programs\VeilX` dizinine kurulur.
3. Kaldırma işlemi Windows Ayarlar > Uygulamalar veya Denetim Masası üzerinden `VeilX` girdisiyle yapılabilir; varsa otomatik başlatma kayıt defteri girdisi de temizlenir.

## Önemli Notlar

- Oyun içi **GameStrip** katmanının görünmesi için oyunların **Borderless Windowed (Çerçevesiz Pencere)** modunda çalışması gerekir.
- ETW (`Microsoft-Windows-DXGI` / `D3D`) tabanlı canlı FPS ölçümü için Windows kullanıcınızın `Performance Log Users` grubunda olması veya uygulamanın bir kez uygun izinle çalıştırılması gerekebilir.

## Kaynak Koddan Derleme

Gereksinimler: Windows 10/11 (x64), Rust toolchain (MSVC) ve kurulum paketi için [Inno Setup 6](https://jrsoftware.org/isinfo.php).

```powershell
# Workspace testlerini çalıştır
cargo test --workspace

# Optimize edilmiş release ikilisini üret (target\release\VeilX.exe)
cargo build --release -p veil-ui

# Windows kurulum paketini üret (Output\VeilX-Setup-0.1.0.exe)
iscc installer\VeilX.iss
```

## Mimari

Proje, donanım ve işletim sistemi bağımlılıklarını merkezi durum makinesinden izole eden modüler bir Cargo workspace yapısına sahiptir:

- `crates/veil-core`: Saf durum makinesi (FSM), olay/komut akışı, yapılandırma ve veri modelleri (`#![forbid(unsafe_code)]`, sıfır Windows bağımlılığı).
- `crates/veil-win32`: Yerel Win32 pencereleme, `PerMonitorV2` DPI, çoklu monitör, `WM_NCHITTEST` çerçevesiz sürükleme, global kısayollar, tekil çalışma kilidi ve ETW FPS izleme.
- `crates/veil-smtc`: Windows System Media Transport Controls (SMTC) dinleyicisi ve medya komutları.
- `crates/veil-audio`: Windows Core Audio (WASAPI) ana ses düzeyi ve mikrofon susturma servisi.
- `crates/veil-clipboard`: SQLite kalıcı pano geçmişi, `CF_DIB`/`CF_DIBV5` görsel yakalama ve disk önbelleği.
- `crates/veil-shelf`: OLE sürükle-bırak (drag-in / drag-out) geçici dosya rafı.
- `crates/veil-deck`: Yerel ağ tabanlı PC Deck WebSocket/HTTP denetleyicisi.
- `crates/veil-stats`: CPU/GPU/RAM/Ağ sistem telemetrisi ve Open-Meteo hava durumu istemcisi.
- `apps/veil-ui`: Slint (`renderer-skia`) ince arayüz kabuğu, sistem tepsisi ve harici `Ayarlar` penceresi.

---

By Criyus
