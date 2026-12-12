# VeilX v0.2.0

Windows 10/11 (x64) için Rust, Slint (`renderer-skia`) ve yerel Win32/Direct3D 11 API'leri ile geliştirilmiş modüler masaüstü overlay aracı.

---

## Öne Çıkanlar (`v0.2.0`)

- **GPU Liquid Glass & Canlı Cam Saydamlığı:** Direct3D 11 + DXGI Desktop Duplication + 3 geçişli HLSL optik kırılma shader'ı (13-tap ayrılabilir Gaussian bulanıklık + dış kenar mercek kırılması), `Ada` ve `Çentik` SDF geometrisi uyumu, Ayarlar → Görünüm altında canlı `%0–%100` saydamlık kaydırıcısı ve `Liquid` seçiliyken otomatik **Monokrom** vurgu kilidi.
- **Sıfır Boşta Yük Optimizasyonu:** DXGI Dirty-Rect / Move-Rect kesişim filtresi ve DWM öz-besleme bastırması sayesinde `Liquid` açıkken dahi masaüstü sabit olduğunda boşta `%0` CPU / `%0` GPU tüketimi; tam ekran oyunlarda (`GameStrip`) otomatik GPU yakalama duraklatma; başka bir yüzeye geçildiğinde D3D11 cihazı, swapchain ve dokuların tam VRAM/RAM iadesi.
- **Hibrit GPU & Kurulum İyileştirmeleri:** Kurulum sırasında dahili iGPU (Güç Tasarrufu — `GpuPreference=1`) varsayılan tercihi, aktif monitörü süren fiziksel DXGI adaptörünün otomatik seçimi ve `DXGI_ERROR_DEVICE_REMOVED` / sürücü sıfırlaması durumlarında üstel geri çekilmeli otomatik toparlanma.
- **Görsel Yenileme:** Yumuşak kavisli yeni VeilX ikonu/logosu, `Cargo.toml` üzerinden dinamik sürümleme ve yenilenmiş `README.md`.

---

## Kurulum & Doğrulama

1. Aşağıdaki **Assets** bölümünden `VeilX-Setup-0.2.0.exe` kurulum paketini (ve isteğe bağlı olarak `SHA256SUMS.txt` dosyasını) indirin.
2. Kurulum dosyasının bütünlüğünü PowerShell üzerinden doğrulayın:

```powershell
Get-FileHash .\VeilX-Setup-0.2.0.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

3. `VeilX-Setup-0.2.0.exe` dosyasını çalıştırarak yönetici izni gerektirmeden kullanıcı dizinine (`%LOCALAPPDATA%\Programs\VeilX`) kurun.

---

## Bilinen Teknik Not

- `Liquid` yüzey teması aktifken Direct3D 11 arka plan yakalamasında sonsuz öz-yakalama döngüsünü önlemek için `WDA_EXCLUDEFROMCAPTURE` kullanılır. Bu nedenle `Win+Shift+S` ekran alıntısı sırasında VeilX adası yalnızca **`Liquid`** modunda gizlenir; diğer 6 yüzey temasında (`Siyah`, `Grafit`, `Rosé`, `Lavanta`, `Şeftali`, `Sakura`) ekran alıntılarında normal şekilde görünür.
