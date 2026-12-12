# VeilX v0.2.1

Windows 10/11 (x64) için Rust, Slint (`renderer-skia`) ve yerel Win32/Direct3D 11 API'leri ile geliştirilmiş modüler masaüstü overlay aracı — **v0.2.1 yama sürümü**.

---

## Bu Sürümdeki Düzeltmeler (`v0.2.1`)

- **Hibrit GPU & Harici Monitör `Liquid` Düzeltmesi:** Hibrit laptoplarda (iGPU + dGPU'ya bağlı harici monitör) harici ekranda DXGI `DuplicateOutput` (`Liquid Glass`) yakalamasını engelleyen kurulum zamanı `GpuPreference=1` (iGPU zorlama) kayıt defteri kaydı kaldırıldı. VeilX artık her monitörde o ekranı fiziksel olarak süren DXGI adaptörünü Windows engeli olmadan doğrudan seçer.
- **Bağımlılık Güvenlik Yamaları (`cargo-audit`):** Dolaylı bağımlılıklarda tespit edilen 3 güvenlik açığı (`serde_json` `1.0.154` → `1.0.157`; `RUSTSEC-2026-0649`, `RUSTSEC-2026-0650`, `RUSTSEC-2026-0659`) kapatıldı.

---

## Kurulum & Doğrulama

1. Aşağıdaki **Assets** bölümünden `VeilX-Setup-0.2.1.exe` kurulum paketini (ve isteğe bağlı olarak `SHA256SUMS.txt` dosyasını) indirin.
2. Kurulum dosyasının bütünlüğünü PowerShell üzerinden doğrulayın:

```powershell
Get-FileHash .\VeilX-Setup-0.2.1.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

3. `VeilX-Setup-0.2.1.exe` dosyasını çalıştırarak yönetici izni gerektirmeden kullanıcı dizinine (`%LOCALAPPDATA%\Programs\VeilX`) kurun.

---

## Bilinen Teknik Not

- `Liquid` yüzey teması aktifken Direct3D 11 arka plan yakalamasında sonsuz öz-yakalama döngüsünü önlemek için `WDA_EXCLUDEFROMCAPTURE` kullanılır. Bu nedenle `Win+Shift+S` ekran alıntısı sırasında VeilX adası yalnızca **`Liquid`** modunda gizlenir; diğer 6 yüzey temasında (`Siyah`, `Grafit`, `Rosé`, `Lavanta`, `Şeftali`, `Sakura`) ekran alıntılarında normal şekilde görünür.
