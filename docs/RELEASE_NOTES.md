# VeilX v0.3.0

Windows 10/11 (x64) için Rust, Slint (`renderer-skia`) ve yerel Win32/Direct3D 11 API'leri ile geliştirilmiş modüler masaüstü overlay aracı — **v0.3.0 özellik sürümü**.

---

## Bu Sürümdeki Yenilikler (`v0.3.0`)

- **2×2 Modüler ve Slot Bazlı Widget Sistemi:** Üst sekme çubuğuna eklenen **Widget'lar** sekmesinde her 4 kutu (`Sol Üst`, `Sağ Üst`, `Sol Alt`, `Sağ Alt`) birbirinden bağımsız olarak yapılandırılabilir:
  - **Saat & Dünya Saati** (slot başına bağımsız şehir/ofset seçimi),
  - **Hava Durumu** (mevcut konum ve canlı veri paylaşımı),
  - **Görevler (To-Do)** (yerel kalıcı yapılacaklar listesi),
  - **Pil Durumu** (`WM_POWERBROADCAST` olay güdümlü, sıfır polling),
  - **Geri Sayım Sayacı** (slot başına bağımsız süre ve sentezlenmiş alarm tonu; duraklatıldığında `%0` CPU),
  - **Sistem İstatistikleri** (yalnızca görünürken 1 Hz çalışan hafif Win32 `GetSystemTimes` + `GlobalMemoryStatusEx` CPU/RAM okuyucu),
  - **Fotoğraf Kartı** (slot başına bağımsız görsel seçimi ve slot değişiminde anında RAM tahliyesi).
- **1:1 Canlı Ada Önizlemesi & Yenilenmiş Ayarlar Arayüzü:** Ayarlar penceresinde `Görünüm`, `GameStrip` ve `Widget'lar` sekmelerinin üstüne, gerçek masaüstü adasıyla birebir aynı Slint bileşenlerini paylaşan canlı **`IslandPreviewBanner`** eklendi; `Widget'lar` sekmesi 4 bağımsız kartlı 50/50 2×2 ızgaraya, pencere boyutu ve tipografisi modern Windows 11 tasarımına cilalandı.
- **Uygulama İçi Güncelleme Denetleyici (`Güncellemeler`):** Sol menünün altına eklenen isteğe bağlı (sıfır arka plan yüklü) **Güncellemeler** sekmesi ile GitHub Releases üzerinden yeni sürüm ve sürüm notları denetlenebilir, `SHA256SUMS.txt` bütünlük doğrulamasıyla güvenli sessiz kurulum başlatılabilir.
- **GPU TDR Otomatik Kurtarma & DWM Çerçeve Koruması:** GPU sürücü sıfırlaması (`Win+Ctrl+Shift+B` / TDR) algılandığında VeilX şeffaf GPU bağlamını temiz şekilde kurtarır (`--recovered-tdr`); `WM_NCCALCSIZE` / `WM_NCACTIVATE` ve `DWMWA_BORDER_COLOR = NONE` sertleştirmesiyle DWM sıfırlamaları sonrası gri pencere çerçevesi veya sahte kapatma butonu geri gelmez.

---

## Kurulum & Doğrulama

1. Aşağıdaki **Assets** bölümünden `VeilX-Setup-0.3.0.exe` kurulum paketini (ve isteğe bağlı olarak `SHA256SUMS.txt` dosyasını) indirin.
2. Kurulum dosyasının bütünlüğünü PowerShell üzerinden doğrulayın:

```powershell
Get-FileHash .\VeilX-Setup-0.3.0.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

3. `VeilX-Setup-0.3.0.exe` dosyasını çalıştırarak yönetici izni gerektirmeden kullanıcı dizinine (`%LOCALAPPDATA%\Programs\VeilX`) kurun.

---

## Bilinen Teknik Not

- `Liquid` yüzey teması aktifken Direct3D 11 arka plan yakalamasında sonsuz öz-yakalama döngüsünü önlemek için `WDA_EXCLUDEFROMCAPTURE` kullanılır. Bu nedenle `Win+Shift+S` ekran alıntısı sırasında VeilX adası yalnızca **`Liquid`** modunda gizlenir; diğer 6 yüzey temasında (`Siyah`, `Grafit`, `Rosé`, `Lavanta`, `Şeftali`, `Sakura`) ekran alıntılarında normal şekilde görünür.
