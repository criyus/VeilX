Aşağıdaki `docs/ARCHITECTURE.md` dosyasını reponun kök dizinine koy; Antigravity'deki hem **Gemini 4 Neon** hem de **Orchestrator (Neon)** oturumlarında ilk kural olarak bu dosyayı referans göster. Ajanın bu dosyayı kendi kendine değiştirmesini yasaklamak kritik — aksi halde derleme hatası aldığında mimariyi bozup dokümanı da uydurur.

---

## 1. `docs/ARCHITECTURE.md`

```markdown
# Dynamic Island for Windows — Sistem Mimarisi ve Ajan Kuralları

Bu doküman projenin tek doğruluk kaynağıdır (Single Source of Truth). Kod üreten hiçbir ajan, kullanıcıdan açık onay almadan bu dosyadaki crate sınırlarını, yasakları veya sözleşmeleri değiştiremez.

## 1. Cargo Workspace Yapısı

```text
island-workspace/
├── Cargo.toml                  # Workspace tanımı ve ortak bağımlılık sürümleri
├── docs/
│   └── ARCHITECTURE.md         # Bu dosya (salt okunur mimari sözleşme)
├── crates/
│   ├── veil-core/            # Merkezi FSM, Event Bus, Trait sözleşmeleri, Config
│   ├── veil-win32/           # HWND, focus engelleme, DPI, fullscreen, SendInput
│   ├── veil-smtc/            # WinRT SMTC medya oturumu dinleyici ve kontrolcü
│   ├── veil-shelf/           # Win32 OLE IDropTarget & DoDragDrop (CF_HDROP)
│   └── veil-deck/            # İsteğe bağlı Axum HTTP/WS sunucusu + QR + token
└── apps/
    └── veil-ui/              # İnce arayüz kabuğu (yalnızca FSM state'ini çizer)

```

## 2. Katı Bağımlılık Kuralları (Dependency Graph)

1. **`veil-core` tamamen OS-bağımsızdır.** `windows` veya `windows-core` crate'lerini doğrudan veya dolaylı olarak ekleyemez.
2. **OS/Ağ modülleri birbirine doğrudan bağımlı olamaz.** `veil-smtc`, `veil-shelf` ve `veil-deck` yalnızca `veil-core`'a bağımlıdır. Modüller arası iletişim sadece `veil-core` içindeki Event Bus ve Trait'ler (örn. `InputInjector`) üzerinden yapılır.
3. **`apps/veil-ui` yalnızca ince bir görselleştirme ve birleştirme (composition root) katmanıdır.** Arayüz kodunun içinde ham Win32/COM/WinRT çağrısı yapılamaz.

## 3. Merkezi Durum Makinesi (FSM) ve Veri Akışı

Tüm durum geçişleri yalnızca `veil-core` içindeki tekil FSM tarafından yönetilir.

```rust
pub enum IslandState {
    Hidden,                   // Tam ekran özel mod veya kullanıcı gizledi
    Collapsed,                // Üst kenarda ince/pasif hap
    Pill(PillKind),           // Aktif müzik, çağrı veya kısa bildirim özeti
    Expanded(ActiveTab),      // Hover/tıklama ile açılmış tam kart
    DropZone,                 // Sol tık basılı dosya sürüklenirken otomatik açılan raf
    GameStrip,                // Borderless/Windowed fullscreen oyunda ince şerit
}

pub enum ActiveTab {
    Media,
    Shelf,
    Deck,
    Settings,
}

```

* **State yayını:** `tokio::sync::watch<IslandState>` (UI yalnızca son geçerli durumu okur).
* **Olay ve komut aktarımı:** `tokio::sync::broadcast<IslandEvent>` ve `tokio::sync::mpsc::Sender<IslandCommand>`.

## 4. Kesin Yasaklar ve Güvenlik Sınırları (Hard Guardrails)

* **YASAK — Global Mouse Hook:** `WH_MOUSE_LL` veya `WH_KEYBOARD_LL` kurulamaz. Ada kapalıyken üst kenar hover algılaması için düşük öncelikli ayrı bir thread'de 60 Hz `GetCursorPos` yoklaması kullanılır.
* **YASAK — Focus Çalma:** Overlay penceresi `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED` bayraklarıyla açılır. Normal etkileşimlerde aktif pencerenin (oyun/IDE) odağını çalamaz.
* **YASAK — Kontrolsüz `unsafe`:** `unsafe` bloklar yalnızca `veil-win32` ve `veil-shelf` içinde bulunabilir. Her `unsafe` bloğun üstünde `// SAFETY:` açıklaması zorunludur.
* **YASAK — Panik:** Üretim kodunda `.unwrap()` ve `.expect()` kullanılamaz. Hatalar `thiserror` ile modellenip `tracing` ile loglanır.
* **YASAK — Varsayılan Açık Port:** `veil-deck` uygulama açılışında başlatılamaz. Yalnızca kullanıcı Deck sekmesini açtığında rastgele boş porta (`0.0.0.0:0`) bağlanır, 32-byte kriptografik oturum token'ı üretir ve yalnızca RFC1918 yerel ağ IP'lerinden gelen istekleri kabul eder.

## 5. Faz Planı ve Doğrulama Kapıları (Verification Gates)

Bir fazın tüm doğrulama kapıları geçmeden sonraki faza kod yazılamaz:

* **Faz 1 (Çekirdek İskelet & Overlay):** `veil-core` (FSM + kanallar) + `veil-win32` (odak çalmayan pencere, `WM_NCHITTEST`, 60 Hz hover, `WM_DPICHANGED`, fullscreen tespiti) + test amaçlı minimal siyah pencere çalıştırıcısı.
* **Faz 2 (SMTC):** `veil-smtc` (WinRT medya olayları + SHA-256 kapak önbelleği).
* **Faz 3 (OLE Dosya Rafı):** `veil-shelf` (`IDropTarget` + `DoDragDrop` + `DropZone` tetikleyici).
* **Faz 4 (PC Deck & UI):** `veil-deck` (Axum + WS + `SendInput`) ve `apps/veil-ui`.

### Zorunlu Derleme Kapısı (Her Değişiklik Sonrası)

```bash
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

```