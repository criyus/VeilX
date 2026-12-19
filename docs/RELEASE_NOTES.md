# VeilX v0.4.0

Windows 10/11 (x64) için Rust, Slint (`renderer-skia`) ve yerel Win32/Direct3D 11 API'leri ile geliştirilmiş modüler masaüstü overlay aracı — **v0.4.0 özellik sürümü**.

---

## Bu Sürümdeki Yenilikler (`v0.4.0`)

- **31 Aksiyonlu Yapay Zekâ Asistanı (Local & Bulut):**
  - **Yerel sağlayıcılar:** Ollama, LM Studio, llama.cpp ve Özel OpenAI-uyumlu uç noktalar.
  - **Bulut sağlayıcılar:** OpenAI, Gemini, Groq, Claude, Grok, OpenRouter ve Özel sağlayıcılar.
  - **Sağlayıcı Bazlı İzolasyon:** Her sağlayıcının API anahtarı Windows Credential Manager'da ayrı hedefte saklanır; model ve endpoint tercihleri sağlayıcı bazında korunur.
  - **Aramalı Model Seçici & Rust Taraflı Halüsinasyon Kilidi:** Canlı model tarama + filtreleme ve modelin yalnızca gerçekten yürütülen sistem aksiyonlarını raporlamasını sağlayan doğrulama katmanı.
- **Windows 11 Kontrol Merkezi (`Kontroller` Sekmesi):**
  - Tek-worker coalescing destekli dikey **Parlaklık** ve **Ses** kaydırıcıları (sıfır takılma).
  - **Wi-Fi**, **Bluetooth**, **Gece Işığı**, canlı **Odak (Rahatsız Etme)** durumu + tek tıkla bildirim ayarları, **Sesi Kapat**, **Pil** ve 3'lü **Güç Modu** (`Pil | Dengeli | Performans`).
  - Sekme açıkken 750 ms canlı Windows ↔ Dock senkronu; kapandığında `%0` boşta CPU/GPU.
- **Resmi Lucide İkon Sistemi & Optik Denge:**
  - Tüm elle çizilmiş SVG yolları kaldırılarak uygulama genelinde tek tip, ince çizgili ve keskin ISC lisanslı **Lucide Icons** setine geçildi.
- **Sıfır Takılmalı Hover & Soğuk-Başlangıç Optimizasyonu:**
  - GPU Liquid Glass sabit tuval swapchain'e geçirildi (`Collapsed ↔ Expanded` geçişlerinde sıfır `SetWindowPos` / `ResizeBuffers`); UI thread'indeki tüm I/O ve küçük resim çözme işlemleri arka plana alındı ve başlangıç sonrası tek seferlik ön ısıtma eklendi.

---

## Kurulum & Doğrulama

1. Aşağıdaki **Assets** bölümünden `VeilX-Setup-0.4.0.exe` kurulum paketini (ve isteğe bağlı olarak `SHA256SUMS.txt` dosyasını) indirin.
2. Kurulum dosyasının bütünlüğünü PowerShell üzerinden doğrulayın:

```powershell
Get-FileHash .\VeilX-Setup-0.4.0.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

3. `VeilX-Setup-0.4.0.exe` dosyasını çalıştırarak yönetici izni gerektirmeden kullanıcı dizinine (`%LOCALAPPDATA%\Programs\VeilX`) kurun.

---

## Bilinen Teknik Not

- `Liquid` yüzey teması aktifken Direct3D 11 arka plan yakalamasında sonsuz öz-yakalama döngüsünü önlemek için `WDA_EXCLUDEFROMCAPTURE` kullanılır. Bu nedenle `Win+Shift+S` ekran alıntısı sırasında VeilX adası yalnızca **`Liquid`** modunda gizlenir; diğer 6 yüzey temasında (`Siyah`, `Grafit`, `Rosé`, `Lavanta`, `Şeftali`, `Sakura`) ekran alıntılarında normal şekilde görünür.
