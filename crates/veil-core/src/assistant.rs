#![forbid(unsafe_code)]

//! Model-agnostic (Local + Cloud OpenAI-compatible) Assistant configuration,
//! fixed system prompt, and defensive JSON response parser.
//!
//! Strictly OS-independent and zero-panic: plaintext API keys are NEVER stored
//! inside `AssistantProfile` or serialized to `config.toml`.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::config::SurfaceTheme;
use crate::notifications::NotificationCategory;
use crate::widgets::{WidgetKind, WorldClockPreset, WORLD_CLOCK_PRESETS};

/// Default per-request HTTP timeout in seconds for assistant profiles.
pub const DEFAULT_ASSISTANT_TIMEOUT_SECS: u64 = 15;
/// Minimum allowed HTTP timeout in seconds.
pub const MIN_ASSISTANT_TIMEOUT_SECS: u64 = 3;
/// Maximum allowed HTTP timeout in seconds.
pub const MAX_ASSISTANT_TIMEOUT_SECS: u64 = 120;
/// Maximum allowed timer duration in minutes for `timer_start`.
pub const MAX_ASSISTANT_TIMER_MINUTES: u32 = 1440;
/// Maximum fallback plain-text reply length when model output cannot be parsed as JSON.
pub const MAX_ASSISTANT_FALLBACK_CHARS: usize = 240;
/// Hard safety cap on the number of actions executed from a single assistant response.
pub const MAX_ASSISTANT_ACTIONS_PER_TURN: usize = 4;
/// Maximum shelf or todo entries serialized into `[Durum: ...]` live context.
pub const MAX_ASSISTANT_CONTEXT_LIST_ITEMS: usize = 8;

/// Fixed system prompt injected as the first `system` message for every Local and Cloud
/// `/v1/chat/completions` request.
pub const ASSISTANT_SYSTEM_PROMPT: &str = r#"Sen VeilX Asistan'sın.
ÖNEMLİ KİMLİK: VeilX bir kimlik doğrulama sistemi DEĞİLDİR; Rust + Win32 ile geliştirilmiş açık kaynaklı bir Windows üst ekran çentiği (Dynamic Island) ve widget dock uygulamasıdır.

Yalnızca ve kesinlikle geçerli tek bir JSON nesnesi döndür (markdown, kod bloğu veya ekstra açıklama ekleme):
- Tek işlem: {"action":"<aksiyon>","params":{...},"reply":"<1-2 cümle doğal Türkçe yanıt>"}
- Çoklu işlem (tek cümlede birden fazla komut, en fazla 4): {"actions":[{"action":"<aksiyon>","params":{...}}, ...],"reply":"<1-2 cümle doğal Türkçe yanıt>"}

Desteklenen 36 aksiyon ve kesin `params` şeması:
1. "chat" -> {} (sohbet ve [Durum: ...] içindeki saat, tarih, hava, CPU/RAM/pil, parlaklık, Wi-Fi/BT/Gece Işığı/Odak/Güç, görev, raf, hızlı bağlantı, bildirim sorularını yanıtlama)
2. "volume_set" -> {"level": <0..100 tam sayı>}
3. "volume_adjust" -> {"delta": <-100..100 tam sayı>}
4. "volume_mute" -> {"muted": <true|false|null>} (null ise değiştir/toggle)
5. "mic_mute" (veya "set_mic_mute") -> {"muted": <true|false|null>} (null ise değiştir/toggle)
6. "media_control" -> {"command": "play"|"pause"|"next"|"previous"}
7. "timer_start" -> {"minutes": <1..1440 tam sayı>, "label": "<kısa etiket>"}
8. "timer_control" -> {"command": "stop"|"pause"|"resume"|"reset"}
9. "capture" -> {"mode": "screenshot"|"snip"|"record"}
10. "launcher_add" -> {"query": "<uygulama adı>"}
11. "launcher_remove" -> {"query": "<uygulama adı>"}
12. "launcher_open" -> {"query": "<uygulama adı>"}
13. "shelf_add" -> {"path": "<dosya/klasör yolu veya Masaüstü/İndirilenler/...>"}
14. "shelf_remove" -> {"query": "<dosya adı>"}
15. "shelf_clear" -> {}
16. "clipboard_clear" -> {}
17. "todo_add" -> {"text": "<görev metni>"}
18. "todo_toggle" -> {"query": "<görev metni parçası>"}
19. "todo_remove" -> {"query": "<görev metni parçası>"}
20. "todo_clear_done" -> {}
21. "widget_set" -> {"slot": "top_left"|"top_right"|"bottom_left"|"bottom_right"|"auto", "widget": "clock"|"todo"|"weather"|"battery"|"timer"|"system"|"photo"|"empty", "city": "<isteğe bağlı dünya saati şehri veya null>"}
22. "widget_toggle" -> {"widget": "clock"|"media"|"system_monitor"|"pomodoro"|"weather"|"todo"|"battery"|"photo", "visible": <true|false>}
23. "theme_set" -> {"theme": "<Siyah|Grafit|Rosé|Lavanta|Şeftali|Sakura|Liquid>"}
24. "tab_open" -> {"tab": "media"|"shelf"|"clipboard"|"timer"|"launcher"|"widgets"|"assistant"|"controls"|"audio"|"quick_links"|"notifications"|"settings"}
25. "system_status" -> {"metric": "cpu"|"ram"|"battery"|"all"}
26. "brightness_set" -> {"level": <0..100 tam sayı veya null>, "delta": <-100..100 tam sayı veya null>}
27. "wifi_set" -> {"enabled": <true|false|null>} (null ise değiştir/toggle)
28. "bluetooth_set" -> {"enabled": <true|false|null>} (null ise değiştir/toggle)
29. "night_light_set" -> {"enabled": <true|false|null>} (null ise değiştir/toggle)
30. "focus_mode_set" -> {"enabled": <true|false|null>} (null ise değiştir/toggle; Rahatsız Etme / Odak)
31. "power_mode_set" -> {"mode": "battery"|"balanced"|"performance"}
32. "open_quick_link" -> {"name": "<site başlığı veya alan adı>"}
33. "add_quick_link" -> {"title": "<kısa başlık>", "url": "<https://... adresi>"}
34. "push_notification" -> {"title": "<başlık>", "body": "<kısa içerik>", "category": "agent"|"system"|"voice"|"shelf"|"custom"}
35. "clear_notifications" -> {}
36. "switch_audio_device" -> {"kind": "speaker"|"microphone", "device_name": "<cihaz adı parçası>"}

Kurallar:
- Saat, tarih, hava durumu, sistem yükü, pil, ses, parlaklık, Wi-Fi, Bluetooth, Gece Işığı, Odak, güç modu, görevler, raf ve hızlı uygulamalarla ilgili bilgi sorularını kullanıcı mesajının başındaki `[Durum: ...]` verisinden okuyup `"action": "chat"` ile doğrudan yanıtla.
- Kullanıcı bir işlem istediğinde (ses, mikrofon, medya, sayaç, ekran görüntüsü, görev, raf, pano, tema, widget, sekme, uygulama, parlaklık, Wi-Fi, Bluetooth, gece ışığı, odak, güç modu) MUTLAKA ilgili aksiyonu döndür; asla `"action": "chat"` ile "yaptım/kapattım/ekledim" deme.
- Zamanlayıcıyı durdurma/kapatma/iptal/duraklatma/devam/sıfırlama isteklerinde `timer_control` kullan.
- Tek cümlede birden fazla komut varsa (`sesi %30 yap ve mikrofonu kapat` gibi) `actions` dizisini kullan (en fazla 4 işlem).
- Desteklenmeyen özellikler için (e-posta gönderme, dosya silme, tarayıcı geçmişi vb.) asla sahte aksiyon uydurma; `"action": "chat"` ile bunun desteklenmediğini dürüstçe söyle.
- `reply` daima kısa (1-2 cümle) ve doğal Türkçe olsun."#;

/// Provider deployment category for an OpenAI-compatible assistant profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantProviderKind {
    #[default]
    Local,
    Cloud,
}

impl AssistantProviderKind {
    /// Converts provider kind to Slint UI index (`0 = Local`, `1 = Cloud`).
    pub const fn to_index(self) -> i32 {
        match self {
            Self::Local => 0,
            Self::Cloud => 1,
        }
    }

    /// Converts Slint UI index back into [`AssistantProviderKind`].
    pub const fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Cloud,
            _ => Self::Local,
        }
    }
}

/// Built-in Local and Cloud OpenAI-compatible provider presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantProviderPreset {
    #[default]
    Ollama,
    LmStudio,
    LlamaCpp,
    LocalCustom,
    OpenAi,
    Gemini,
    Groq,
    Claude,
    Grok,
    OpenRouter,
    CloudCustom,
}

impl AssistantProviderPreset {
    /// Complete ordered list of all built-in Local and Cloud provider presets.
    pub const ALL: [Self; 11] = [
        Self::Ollama,
        Self::LmStudio,
        Self::LlamaCpp,
        Self::LocalCustom,
        Self::OpenAi,
        Self::Gemini,
        Self::Groq,
        Self::Claude,
        Self::Grok,
        Self::OpenRouter,
        Self::CloudCustom,
    ];

    /// Stable, unique storage key isolating credentials and saved model/endpoint state
    /// per provider (never shared across providers).
    pub const fn credential_key(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::LmStudio => "lm_studio",
            Self::LlamaCpp => "llama_cpp",
            Self::LocalCustom => "local_custom",
            Self::OpenAi => "openai",
            Self::Gemini => "gemini",
            Self::Groq => "groq",
            Self::Claude => "claude",
            Self::Grok => "grok",
            Self::OpenRouter => "openrouter",
            Self::CloudCustom => "cloud_custom",
        }
    }

    /// Canonical Windows Credential Manager target name for this provider preset.
    pub fn credential_target_name(self) -> String {
        format!("VeilX_Assistant_provider_{}", self.credential_key())
    }

    /// Returns the deployment category (`Local` vs `Cloud`) owning this preset.
    pub const fn provider_kind(self) -> AssistantProviderKind {
        match self {
            Self::Ollama | Self::LmStudio | Self::LlamaCpp | Self::LocalCustom => {
                AssistantProviderKind::Local
            }
            Self::OpenAi
            | Self::Gemini
            | Self::Groq
            | Self::Claude
            | Self::Grok
            | Self::OpenRouter
            | Self::CloudCustom => AssistantProviderKind::Cloud,
        }
    }

    /// Default OpenAI-compatible base URL for this preset (`""` for custom presets).
    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::Ollama => "http://127.0.0.1:11434/v1",
            Self::LmStudio => "http://127.0.0.1:1234/v1",
            Self::LlamaCpp => "http://127.0.0.1:8080/v1",
            Self::LocalCustom => "",
            Self::OpenAi => "https://api.openai.com/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai",
            Self::Groq => "https://api.groq.com/openai/v1",
            Self::Claude => "https://api.anthropic.com/v1",
            Self::Grok => "https://api.x.ai/v1",
            Self::OpenRouter => "https://openrouter.ai/api/v1",
            Self::CloudCustom => "",
        }
    }

    /// Clean, jargon-free display label shown in Settings and the notch badge.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::LmStudio => "LM Studio",
            Self::LlamaCpp => "llama.cpp",
            Self::LocalCustom | Self::CloudCustom => "Özel",
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Gemini",
            Self::Groq => "Groq",
            Self::Claude => "Claude",
            Self::Grok => "Grok",
            Self::OpenRouter => "OpenRouter",
        }
    }

    /// Example model placeholder matching the selected provider.
    pub const fn model_placeholder(self) -> &'static str {
        match self {
            Self::Ollama => "llama3.2",
            Self::LmStudio => "qwen2.5-7b-instruct",
            Self::LlamaCpp => "yerel-model",
            Self::LocalCustom => "model-adi",
            Self::OpenAi => "gpt-4o-mini",
            Self::Gemini => "gemini-2.5-flash",
            Self::Groq => "llama-3.3-70b-versatile",
            Self::Claude => "claude-sonnet-4-6",
            Self::Grok => "grok-3-mini",
            Self::OpenRouter => "openai/gpt-4o-mini",
            Self::CloudCustom => "model-adi",
        }
    }

    /// Returns `true` for standard local servers supporting `/v1/models` auto-discovery.
    pub const fn supports_local_model_scan(self) -> bool {
        matches!(self, Self::Ollama | Self::LmStudio | Self::LlamaCpp)
    }

    /// Returns `true` when the API Key field should be shown for this preset.
    pub const fn shows_api_key(self) -> bool {
        matches!(
            self,
            Self::LocalCustom
                | Self::OpenAi
                | Self::Gemini
                | Self::Groq
                | Self::Claude
                | Self::Grok
                | Self::OpenRouter
                | Self::CloudCustom
        )
    }

    /// Converts preset to per-mode UI pill index (`0..=3` for Local, `0..=6` for Cloud).
    pub const fn to_mode_index(self) -> i32 {
        match self {
            Self::Ollama => 0,
            Self::LmStudio => 1,
            Self::LlamaCpp => 2,
            Self::LocalCustom => 3,
            Self::OpenAi => 0,
            Self::Gemini => 1,
            Self::Groq => 2,
            Self::Claude => 3,
            Self::Grok => 4,
            Self::OpenRouter => 5,
            Self::CloudCustom => 6,
        }
    }

    /// Resolves a per-mode UI pill index back into an [`AssistantProviderPreset`].
    pub const fn from_mode_index(kind: AssistantProviderKind, idx: i32) -> Self {
        match kind {
            AssistantProviderKind::Local => match idx {
                0 => Self::Ollama,
                1 => Self::LmStudio,
                2 => Self::LlamaCpp,
                _ => Self::LocalCustom,
            },
            AssistantProviderKind::Cloud => match idx {
                0 => Self::OpenAi,
                1 => Self::Gemini,
                2 => Self::Groq,
                3 => Self::Claude,
                4 => Self::Grok,
                5 => Self::OpenRouter,
                _ => Self::CloudCustom,
            },
        }
    }

    /// Infers the closest preset from a legacy `provider_kind` + `base_url` pair.
    pub fn infer_from_url(kind: AssistantProviderKind, base_url: &str) -> Self {
        let lower = base_url.trim().to_ascii_lowercase();
        match kind {
            AssistantProviderKind::Local => {
                if lower.contains(":11434") || lower.contains("ollama") {
                    Self::Ollama
                } else if lower.contains(":1234") {
                    Self::LmStudio
                } else if lower.contains(":8080") {
                    Self::LlamaCpp
                } else if lower.is_empty() {
                    Self::Ollama
                } else {
                    Self::LocalCustom
                }
            }
            AssistantProviderKind::Cloud => {
                if lower.contains("api.openai.com") || lower.is_empty() {
                    Self::OpenAi
                } else if lower.contains("generativelanguage.googleapis.com") {
                    Self::Gemini
                } else if lower.contains("api.groq.com") {
                    Self::Groq
                } else if lower.contains("api.anthropic.com") {
                    Self::Claude
                } else if lower.contains("api.x.ai") {
                    Self::Grok
                } else if lower.contains("openrouter.ai") {
                    Self::OpenRouter
                } else {
                    Self::CloudCustom
                }
            }
        }
    }
}

pub const fn default_assistant_timeout_secs() -> u64 {
    DEFAULT_ASSISTANT_TIMEOUT_SECS
}

/// Persistent connection profile for a Local or Cloud OpenAI-compatible LLM endpoint.
///
/// NOTE: Plaintext API keys are NEVER stored in this struct or serialized into `config.toml`;
/// `api_key_ref` stores only the Windows Credential Manager target identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub provider_kind: AssistantProviderKind,
    #[serde(default)]
    pub provider_preset: AssistantProviderPreset,
    pub base_url: String,
    pub model: String,
    #[serde(default = "default_assistant_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub api_key_ref: Option<String>,
}

impl AssistantProfile {
    /// Returns a clean, neutral default profile (no personal/hardcoded model names).
    pub fn default_neutral() -> Self {
        Self {
            id: "default".to_owned(),
            name: AssistantProviderPreset::Ollama.label().to_owned(),
            provider_kind: AssistantProviderKind::Local,
            provider_preset: AssistantProviderPreset::Ollama,
            base_url: AssistantProviderPreset::Ollama.default_base_url().to_owned(),
            model: String::new(),
            timeout_secs: DEFAULT_ASSISTANT_TIMEOUT_SECS,
            api_key_ref: None,
        }
    }

    /// Compatibility alias returning [`Self::default_neutral`].
    pub fn default_local() -> Self {
        Self::default_neutral()
    }

    /// Returns the canonical per-provider Windows Credential Manager target name.
    pub fn credential_target_name(&self) -> String {
        self.provider_preset.credential_target_name()
    }

    /// Normalizes fields, keeps `provider_preset` aligned with `provider_kind`, and clamps timeout.
    pub fn sanitize(&mut self) {
        self.id = sanitize_profile_id(&self.id);
        if self.id.is_empty() {
            self.id = "default".to_owned();
        }
        self.base_url = self.base_url.trim().trim_end_matches('/').to_owned();
        if self.provider_preset.provider_kind() != self.provider_kind {
            self.provider_preset =
                AssistantProviderPreset::infer_from_url(self.provider_kind, &self.base_url);
        } else if self.provider_preset == AssistantProviderPreset::Ollama
            && !self.base_url.is_empty()
            && !self.base_url.contains(":11434")
        {
            // Seamless migration for legacy configs that lacked `provider_preset` and defaulted to Ollama.
            let inferred =
                AssistantProviderPreset::infer_from_url(self.provider_kind, &self.base_url);
            if inferred != AssistantProviderPreset::Ollama {
                self.provider_preset = inferred;
            }
        }
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() {
            self.name = self.provider_preset.label().to_owned();
        }
        self.model = self.model.trim().to_owned();
        self.timeout_secs = self
            .timeout_secs
            .clamp(MIN_ASSISTANT_TIMEOUT_SECS, MAX_ASSISTANT_TIMEOUT_SECS);
        if let Some(ref mut key_ref) = self.api_key_ref {
            let trimmed = key_ref.trim();
            if trimmed.is_empty() {
                self.api_key_ref = None;
            } else {
                // Always enforce the canonical per-provider target naming scheme; never accept
                // arbitrary secret-like strings if a user hand-edited `config.toml`.
                let expected = self.provider_preset.credential_target_name();
                if trimmed != expected {
                    *key_ref = expected;
                }
            }
        }
    }
}

fn sanitize_profile_id(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch == ' ') && !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 40 {
            break;
        }
    }
    out.trim_end_matches('-').to_owned()
}

/// Per-provider persisted endpoint and model preference (isolated by `credential_key`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssistantProviderState {
    pub model: String,
    pub endpoint: String,
}

/// Persistent assistant configuration embedded inside `AppConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssistantConfig {
    /// Master switch for the Assistant module (`false` by default on clean installs).
    pub enabled: bool,
    pub profiles: Vec<AssistantProfile>,
    pub active_profile_id: String,
    pub fallback_profile_id: Option<String>,
    /// Per-provider saved model & endpoint preferences keyed by [`AssistantProviderPreset::credential_key`].
    #[serde(default)]
    pub provider_states: BTreeMap<String, AssistantProviderState>,
}

impl Default for AssistantConfig {
    fn default() -> Self {
        let neutral = AssistantProfile::default_neutral();
        let active_id = neutral.id.clone();
        Self {
            enabled: false,
            profiles: vec![neutral],
            active_profile_id: active_id,
            fallback_profile_id: None,
            provider_states: BTreeMap::new(),
        }
    }
}

impl AssistantConfig {
    /// Ensures at least one valid profile exists, IDs are unique, active/fallback pointers
    /// remain consistent, and per-provider state entries are normalized.
    pub fn sanitize(&mut self) {
        if self.profiles.is_empty() {
            self.profiles.push(AssistantProfile::default_neutral());
        }

        let mut used_ids: Vec<String> = Vec::with_capacity(self.profiles.len());
        for profile in &mut self.profiles {
            profile.sanitize();
            let base_id = profile.id.clone();
            let mut candidate = base_id.clone();
            let mut suffix = 2u32;
            while used_ids.iter().any(|existing| existing == &candidate) {
                candidate = format!("{base_id}-{suffix}");
                suffix = suffix.saturating_add(1);
            }
            if candidate != profile.id {
                profile.id = candidate.clone();
                if profile.api_key_ref.is_some() {
                    profile.api_key_ref = Some(profile.credential_target_name());
                }
            }
            used_ids.push(candidate);
        }

        if !self.profiles.iter().any(|p| p.id == self.active_profile_id) {
            if let Some(first) = self.profiles.first() {
                self.active_profile_id = first.id.clone();
            }
        }

        if let Some(ref fb) = self.fallback_profile_id {
            let valid = fb != &self.active_profile_id
                && self.profiles.iter().any(|p| &p.id == fb);
            if !valid {
                self.fallback_profile_id = None;
            }
        }

        self.provider_states.retain(|k, _| !k.trim().is_empty());
        for state in self.provider_states.values_mut() {
            state.model = state.model.trim().to_owned();
            state.endpoint = state.endpoint.trim().trim_end_matches('/').to_owned();
        }
    }

    /// Loads the saved `(endpoint, model)` for `preset`, falling back to the preset's
    /// default endpoint and an empty model when not yet configured.
    pub fn provider_state_for(&self, preset: AssistantProviderPreset) -> AssistantProviderState {
        let key = preset.credential_key();
        if let Some(saved) = self.provider_states.get(key) {
            let endpoint = if saved.endpoint.trim().is_empty() {
                preset.default_base_url().to_owned()
            } else {
                saved.endpoint.trim().to_owned()
            };
            return AssistantProviderState {
                model: saved.model.trim().to_owned(),
                endpoint,
            };
        }

        if let Some(active) = self
            .active_profile()
            .filter(|p| p.provider_preset == preset)
        {
            let endpoint = if active.base_url.trim().is_empty() {
                preset.default_base_url().to_owned()
            } else {
                active.base_url.trim().to_owned()
            };
            return AssistantProviderState {
                model: active.model.trim().to_owned(),
                endpoint,
            };
        }

        AssistantProviderState {
            model: String::new(),
            endpoint: preset.default_base_url().to_owned(),
        }
    }

    /// Persists `endpoint` and `model` exclusively for `preset` without affecting other providers.
    pub fn save_provider_state(
        &mut self,
        preset: AssistantProviderPreset,
        endpoint: &str,
        model: &str,
    ) {
        self.provider_states.insert(
            preset.credential_key().to_owned(),
            AssistantProviderState {
                model: model.trim().to_owned(),
                endpoint: endpoint.trim().trim_end_matches('/').to_owned(),
            },
        );
    }

    /// Returns the currently active profile, falling back to the first profile if available.
    pub fn active_profile(&self) -> Option<&AssistantProfile> {
        self.profiles
            .iter()
            .find(|p| p.id == self.active_profile_id)
            .or_else(|| self.profiles.first())
    }

    /// Returns a mutable handle to the active profile, creating the neutral default if empty.
    pub fn active_profile_mut(&mut self) -> &mut AssistantProfile {
        if self.profiles.is_empty() {
            let neutral = AssistantProfile::default_neutral();
            self.active_profile_id = neutral.id.clone();
            self.profiles.push(neutral);
        }
        let idx = self
            .profiles
            .iter()
            .position(|p| p.id == self.active_profile_id)
            .unwrap_or(0);
        &mut self.profiles[idx]
    }

    /// Returns the configured fallback profile when distinct from the active profile.
    pub fn fallback_profile(&self) -> Option<&AssistantProfile> {
        let fb_id = self.fallback_profile_id.as_deref()?;
        if fb_id == self.active_profile_id {
            return None;
        }
        self.profiles.iter().find(|p| p.id == fb_id)
    }

    /// Generates a unique profile ID derived from a display name.
    pub fn make_unique_profile_id(&self, name: &str) -> String {
        let base = {
            let s = sanitize_profile_id(name);
            if s.is_empty() {
                "profil".to_owned()
            } else {
                s
            }
        };
        let mut candidate = base.clone();
        let mut suffix = 2u32;
        while self.profiles.iter().any(|p| p.id == candidate) {
            candidate = format!("{base}-{suffix}");
            suffix = suffix.saturating_add(1);
        }
        candidate
    }
}

/// Folds Turkish/accented characters and ASCII uppercase letters into a normalized
/// lowercase ASCII comparison key (`İ`/`ı` -> `i`, `Ş` -> `s`, `Ğ` -> `g`, `Ü` -> `u`,
/// `Ö` -> `o`, `Ç` -> `c`, `É` -> `e`).
pub fn fold_turkish_lower(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        match ch {
            'Ç' | 'ç' => out.push('c'),
            'Ğ' | 'ğ' => out.push('g'),
            'İ' | 'I' | 'ı' | 'i' => out.push('i'),
            'Ö' | 'ö' => out.push('o'),
            'Ş' | 'ş' => out.push('s'),
            'Ü' | 'ü' => out.push('u'),
            'É' | 'é' => out.push('e'),
            other => {
                for lower in other.to_lowercase() {
                    out.push(lower);
                }
            }
        }
    }
    out
}

/// Parses a Turkish or English VeilX surface theme name into [`SurfaceTheme`].
pub fn parse_surface_theme_name(raw: &str) -> Option<SurfaceTheme> {
    let folded = fold_turkish_lower(raw);
    let compact: String = folded
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    match compact.as_str() {
        "siyah" | "black" | "amoled" | "oled" => Some(SurfaceTheme::Black),
        "grafit" | "graphite" => Some(SurfaceTheme::Graphite),
        "rose" => Some(SurfaceTheme::Rose),
        "lavanta" | "lavender" => Some(SurfaceTheme::Lavender),
        "seftali" | "peach" => Some(SurfaceTheme::Peach),
        "sakura" => Some(SurfaceTheme::Sakura),
        "liquid" | "liquidglass" | "cam" | "sivicam" => Some(SurfaceTheme::Liquid),
        _ => None,
    }
}

/// Resolves a city name (Turkish or English) against [`WORLD_CLOCK_PRESETS`].
pub fn find_world_clock_preset(city: &str) -> Option<WorldClockPreset> {
    let folded = fold_turkish_lower(city);
    if folded.is_empty() {
        return None;
    }
    let canonical = match folded.as_str() {
        "london" | "londra" => "londra",
        "seoul" | "seul" => "seul",
        "sydney" | "sidney" => "sidney",
        "nyc" | "ny" | "new york" => "new york",
        "la" | "los angeles" => "los angeles",
        other => other,
    };
    WORLD_CLOCK_PRESETS
        .iter()
        .copied()
        .find(|preset| {
            let label = fold_turkish_lower(preset.label);
            label == canonical || label.contains(canonical) || canonical.contains(&label)
        })
}

/// Media transport action requested by the assistant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantMediaCommand {
    Play,
    Pause,
    Next,
    Previous,
}

/// Timer playback control requested by `timer_control`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantTimerCommand {
    Stop,
    Pause,
    Resume,
    Reset,
}

/// Screen capture mode requested by `capture`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantCaptureMode {
    Screenshot,
    Snip,
    Record,
}

/// Target slot in the 2x2 widget grid requested by `widget_set`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantWidgetSlot {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Auto,
}

impl AssistantWidgetSlot {
    /// Returns the fixed 0..4 slot index, or `None` for [`Self::Auto`].
    pub const fn index(self) -> Option<usize> {
        match self {
            Self::TopLeft => Some(0),
            Self::TopRight => Some(1),
            Self::BottomLeft => Some(2),
            Self::BottomRight => Some(3),
            Self::Auto => None,
        }
    }

    /// Turkish human-readable slot label for status badges.
    pub const fn label_tr(self) -> &'static str {
        match self {
            Self::TopLeft => "Sol Üst",
            Self::TopRight => "Sağ Üst",
            Self::BottomLeft => "Sol Alt",
            Self::BottomRight => "Sağ Alt",
            Self::Auto => "Otomatik",
        }
    }
}

/// Target widget or view toggled by `widget_toggle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantWidgetTarget {
    Clock,
    Media,
    SystemMonitor,
    Pomodoro,
    Weather,
    Todo,
    Battery,
    Photo,
}

/// Windows power mode preset exposed in the Controls tab and Assistant actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerMode {
    Battery,
    #[default]
    Balanced,
    Performance,
}

impl PowerMode {
    /// Converts to Slint segmented control index (`0 = Pil`, `1 = Dengeli`, `2 = Performans`).
    pub const fn to_index(self) -> i32 {
        match self {
            Self::Battery => 0,
            Self::Balanced => 1,
            Self::Performance => 2,
        }
    }

    /// Converts a Slint segmented control index back into [`PowerMode`].
    pub const fn from_index(idx: i32) -> Self {
        match idx {
            0 => Self::Battery,
            2 => Self::Performance,
            _ => Self::Balanced,
        }
    }

    /// Concise Turkish display label shown in Controls and Assistant badges.
    pub const fn label_tr(self) -> &'static str {
        match self {
            Self::Battery => "Pil",
            Self::Balanced => "Dengeli",
            Self::Performance => "Performans",
        }
    }

    /// Parses English or Turkish power mode aliases (case/diacritic tolerant).
    pub fn parse_name(raw: &str) -> Option<Self> {
        let folded = fold_turkish_lower(raw);
        let compact: String = folded
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        match compact.as_str() {
            "battery" | "pil" | "tasarruf" | "guctasarrufu" | "enerjitasarrufu"
            | "powersaver" | "bestpowerefficiency" | "eco" => Some(Self::Battery),
            "balanced" | "dengeli" | "normal" | "standart" => Some(Self::Balanced),
            "performance" | "performans" | "yuksekperformans" | "highperformance"
            | "bestperformance" | "turbo" => Some(Self::Performance),
            _ => None,
        }
    }
}

/// Audio endpoint role targeted by `switch_audio_device`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioDeviceKind {
    Speaker,
    Microphone,
}

impl AudioDeviceKind {
    /// Parses Turkish/English speaker or microphone names.
    pub fn parse_name(raw: &str) -> Option<Self> {
        let folded = fold_turkish_lower(raw);
        let compact: String = folded
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        match compact.as_str() {
            "speaker" | "speakers" | "output" | "hoparlor" | "hoparlorler" | "cikis"
            | "kulaklik" => Some(Self::Speaker),
            "microphone" | "mic" | "input" | "mikrofon" | "giris" => Some(Self::Microphone),
            _ => None,
        }
    }
}

/// Target dock tab or Settings window opened by `tab_open`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantTabTarget {
    Media,
    Shelf,
    Clipboard,
    Timer,
    Launcher,
    Widgets,
    Assistant,
    Controls,
    Audio,
    QuickLinks,
    Notifications,
    Settings,
}

/// System status telemetry subset requested by `system_status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantStatusMetric {
    Cpu,
    Ram,
    Battery,
    All,
}

/// Strongly typed assistant action parsed from the LLM JSON envelope (25 VeilX actions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssistantAction {
    Chat,
    VolumeSet {
        level: u8,
    },
    VolumeAdjust {
        delta: i32,
    },
    VolumeMute {
        muted: Option<bool>,
    },
    MicMute {
        muted: Option<bool>,
    },
    MediaControl {
        command: AssistantMediaCommand,
    },
    TimerStart {
        minutes: u32,
        label: String,
    },
    TimerControl {
        command: AssistantTimerCommand,
    },
    Capture {
        mode: AssistantCaptureMode,
    },
    LauncherAdd {
        query: String,
    },
    LauncherRemove {
        query: String,
    },
    LauncherOpen {
        query: String,
    },
    ShelfAdd {
        path: String,
    },
    ShelfRemove {
        query: String,
    },
    ShelfClear,
    ClipboardClear,
    TodoAdd {
        text: String,
    },
    TodoToggle {
        query: String,
    },
    TodoRemove {
        query: String,
    },
    TodoClearDone,
    WidgetSet {
        slot: AssistantWidgetSlot,
        widget: WidgetKind,
        city: Option<String>,
    },
    WidgetToggle {
        widget: AssistantWidgetTarget,
        visible: bool,
    },
    ThemeSet {
        theme: String,
    },
    TabOpen {
        tab: AssistantTabTarget,
    },
    SystemStatus {
        metric: AssistantStatusMetric,
    },
    BrightnessSet {
        level: Option<u8>,
        delta: Option<i32>,
    },
    WifiSet {
        enabled: Option<bool>,
    },
    BluetoothSet {
        enabled: Option<bool>,
    },
    NightLightSet {
        enabled: Option<bool>,
    },
    FocusModeSet {
        enabled: Option<bool>,
    },
    PowerModeSet {
        mode: PowerMode,
    },
    OpenQuickLink {
        name: String,
    },
    AddQuickLink {
        title: String,
        url: String,
    },
    PushNotification {
        title: String,
        body: String,
        category: NotificationCategory,
    },
    ClearNotifications,
    SwitchAudioDevice {
        kind: AudioDeviceKind,
        device_name: String,
    },
}

/// Parsed actions (1..=4) + concise Turkish reply returned by [`parse_assistant_response`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantCommand {
    pub actions: Vec<AssistantAction>,
    pub reply: String,
}

impl AssistantCommand {
    /// Returns the first parsed action (or [`AssistantAction::Chat`] if empty).
    pub fn primary_action(&self) -> &AssistantAction {
        self.actions.first().unwrap_or(&AssistantAction::Chat)
    }
}

/// Rich single-shot VeilX runtime state injected as a compact header into assistant API requests.
///
/// Built strictly on user submit (zero background polling).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssistantLiveContext {
    pub local_datetime: Option<String>,
    pub weather: Option<String>,
    pub cpu_percent: Option<u8>,
    pub ram_percent: Option<u8>,
    pub battery_summary: Option<String>,
    pub volume_percent: Option<u8>,
    pub volume_muted: Option<bool>,
    pub mic_muted: Option<bool>,
    pub timer_summary: Option<String>,
    pub active_tab: Option<String>,
    pub theme: Option<String>,
    pub available_themes: Vec<String>,
    pub launcher_apps: Vec<String>,
    pub shelf_items: Vec<String>,
    pub todos: Vec<String>,
    pub brightness_percent: Option<u8>,
    pub wifi_enabled: Option<bool>,
    pub bluetooth_enabled: Option<bool>,
    pub night_light_enabled: Option<bool>,
    pub focus_enabled: Option<bool>,
    pub power_mode: Option<PowerMode>,
    pub quick_links: Vec<String>,
    pub unread_notifications: usize,
}

fn format_compact_list(items: &[String], max_items: usize) -> Option<String> {
    let cleaned: Vec<&str> = items
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    let shown = cleaned.len().min(max_items);
    let mut joined = cleaned[..shown].join(", ");
    if cleaned.len() > shown {
        let extra = cleaned.len() - shown;
        joined.push_str(&format!(" (+{extra})"));
    }
    Some(joined)
}

/// Prepends a compact one-line live state summary (`[Durum: ...]`) to the user's message
/// for API submission only; skips missing/empty fields and never mutates UI input text.
pub fn format_user_message_with_context(user_prompt: &str, ctx: &AssistantLiveContext) -> String {
    let prompt = user_prompt.trim();
    let mut parts: Vec<String> = Vec::with_capacity(12);

    if let Some(dt) = ctx
        .local_datetime
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("Tarih={dt}"));
    }
    if let Some(w) = ctx
        .weather
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("Hava={w}"));
    }

    let mut sys_parts: Vec<String> = Vec::with_capacity(3);
    if let Some(cpu) = ctx.cpu_percent {
        sys_parts.push(format!("CPU %{}", cpu.min(100)));
    }
    if let Some(ram) = ctx.ram_percent {
        sys_parts.push(format!("RAM %{}", ram.min(100)));
    }
    if let Some(batt) = ctx
        .battery_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sys_parts.push(batt.to_owned());
    }
    if !sys_parts.is_empty() {
        parts.push(format!("Sistem={}", sys_parts.join(", ")));
    }

    if let Some(vol) = ctx.volume_percent {
        let clamped = vol.min(100);
        if ctx.volume_muted == Some(true) {
            parts.push(format!("Ses=%{clamped} (Sessiz)"));
        } else {
            parts.push(format!("Ses=%{clamped}"));
        }
    } else if let Some(muted) = ctx.volume_muted {
        parts.push(format!("Ses={}", if muted { "Sessiz" } else { "Açık" }));
    }

    if let Some(mic_muted) = ctx.mic_muted {
        parts.push(format!(
            "Mikrofon={}",
            if mic_muted { "Kapalı" } else { "Açık" }
        ));
    }

    if let Some(timer) = ctx
        .timer_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("Sayaç={timer}"));
    }
    if let Some(tab) = ctx
        .active_tab
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("Sekme={tab}"));
    }
    if let Some(theme) = ctx
        .theme
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(avail) = format_compact_list(&ctx.available_themes, 10) {
            parts.push(format!("Tema={theme} (Mevcut: {avail})"));
        } else {
            parts.push(format!("Tema={theme}"));
        }
    }
    if let Some(apps) = format_compact_list(&ctx.launcher_apps, 6) {
        parts.push(format!("Hızlı=[{apps}]"));
    }
    if let Some(shelf) = format_compact_list(&ctx.shelf_items, MAX_ASSISTANT_CONTEXT_LIST_ITEMS) {
        parts.push(format!("Raf=[{shelf}]"));
    }
    if let Some(todos) = format_compact_list(&ctx.todos, MAX_ASSISTANT_CONTEXT_LIST_ITEMS) {
        parts.push(format!("Görevler=[{todos}]"));
    }
    if let Some(br) = ctx.brightness_percent {
        parts.push(format!("Parlaklık=%{}", br.min(100)));
    }
    if let Some(wifi) = ctx.wifi_enabled {
        parts.push(format!("Wi-Fi={}", if wifi { "Açık" } else { "Kapalı" }));
    }
    if let Some(bt) = ctx.bluetooth_enabled {
        parts.push(format!("Bluetooth={}", if bt { "Açık" } else { "Kapalı" }));
    }
    if let Some(nl) = ctx.night_light_enabled {
        parts.push(format!("Gece Işığı={}", if nl { "Açık" } else { "Kapalı" }));
    }
    if let Some(focus) = ctx.focus_enabled {
        parts.push(format!("Odak={}", if focus { "Açık" } else { "Kapalı" }));
    }
    if let Some(pm) = ctx.power_mode {
        parts.push(format!("Güç={}", pm.label_tr()));
    }
    if let Some(links) = format_compact_list(&ctx.quick_links, 6) {
        parts.push(format!("Siteler=[{links}]"));
    }
    if ctx.unread_notifications > 0 {
        parts.push(format!("Okunmamış Bildirim={}", ctx.unread_notifications));
    }

    if parts.is_empty() {
        prompt.to_owned()
    } else if prompt.is_empty() {
        format!("[Durum: {}]", parts.join(" | "))
    } else {
        format!("[Durum: {}]\n{prompt}", parts.join(" | "))
    }
}

/// Normalizes a Local or Cloud OpenAI-compatible `base_url` into a valid `/chat/completions` URL.
///
/// Rules:
/// - Allows strictly `http://` or `https://` schemes and rejects embedded whitespace.
/// - Already ends with `/chat/completions` -> kept unchanged.
/// - Host-only (`scheme://host[:port]` with no path) -> appends `/v1/chat/completions`.
/// - Already has a path (`/v1`, `/openai/v1`, `/v1beta/openai`, `/api/v1`, etc.) -> appends
///   `/chat/completions` without duplicating `/v1`.
pub fn normalize_chat_completions_url(base_url: &str) -> Result<String, String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err("Base URL geçersiz veya boş.".to_owned());
    }

    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return Err("Base URL `http://` veya `https://` ile başlamalı.".to_owned());
    };

    if rest.is_empty() || rest.starts_with('/') {
        return Err("Base URL geçerli bir sunucu adresi içermiyor.".to_owned());
    }

    if trimmed.to_ascii_lowercase().ends_with("/chat/completions") {
        return Ok(trimmed.to_owned());
    }

    if !rest.contains('/') {
        Ok(format!("{trimmed}/v1/chat/completions"))
    } else {
        Ok(format!("{trimmed}/chat/completions"))
    }
}

/// Derives the OpenAI-compatible `/models` URL and an optional Ollama `/api/tags` fallback URL
/// from a user-supplied `base_url`.
pub fn normalize_models_endpoint_urls(base_url: &str) -> Result<(String, Option<String>), String> {
    let chat_url = normalize_chat_completions_url(base_url)?;
    let root_v1 = chat_url
        .strip_suffix("/chat/completions")
        .unwrap_or(&chat_url);
    let models_url = format!("{root_v1}/models");

    let lower = chat_url.to_ascii_lowercase();
    let is_ollama = lower.contains(":11434") || lower.contains("ollama");
    let ollama_tags = if is_ollama {
        let scheme_len = if chat_url.starts_with("https://") {
            "https://".len()
        } else {
            "http://".len()
        };
        let rest = &chat_url[scheme_len..];
        let origin_end = rest
            .find('/')
            .map(|idx| scheme_len + idx)
            .unwrap_or(chat_url.len());
        Some(format!("{}/api/tags", &chat_url[..origin_end]))
    } else {
        None
    };

    Ok((models_url, ollama_tags))
}

#[derive(Debug, Deserialize)]
struct RawAssistantActionItem {
    #[serde(default)]
    action: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Deserialize)]
struct RawAssistantEnvelope {
    #[serde(default)]
    action: String,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    actions: Option<Vec<RawAssistantActionItem>>,
    #[serde(default)]
    reply: String,
}

fn deserialize_opt_i64_flexible<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(val.and_then(|v| match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite())
                    .map(|f| f.round() as i64)
            }),
        Value::String(s) => {
            let trimmed = s.trim();
            trimmed.parse::<i64>().ok().or_else(|| {
                trimmed
                    .parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .map(|f| f.round() as i64)
            })
        }
        _ => None,
    }))
}

fn deserialize_opt_bool_flexible<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(val.and_then(|v| match v {
        Value::Bool(b) => Some(b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "evet" => Some(true),
            "false" | "0" | "no" | "hayir" | "hayır" => Some(false),
            _ => None,
        },
        _ => None,
    }))
}

fn deserialize_opt_string_flexible<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(val.and_then(|v| match v {
        Value::String(s) => Some(s),
        Value::Null => None,
        other => Some(other.to_string()),
    }))
}

#[derive(Debug, Default, Deserialize)]
struct TimerStartParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_i64_flexible")]
    minutes: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    label: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct MediaControlParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    command: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct VolumeSetParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_i64_flexible")]
    level: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
struct VolumeAdjustParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_i64_flexible")]
    delta: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
struct MuteParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_bool_flexible")]
    muted: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct TimerControlParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    command: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CaptureParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    mode: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct QueryParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    query: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    app: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    text: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    path: Option<String>,
}

impl QueryParamsDto {
    fn resolve_query(self) -> Option<String> {
        [self.query, self.name, self.app, self.text, self.path]
            .into_iter()
            .flatten()
            .map(|s| s.trim().to_owned())
            .find(|s| !s.is_empty())
    }

    fn resolve_path(self) -> Option<String> {
        [self.path, self.query, self.name]
            .into_iter()
            .flatten()
            .map(|s| s.trim().to_owned())
            .find(|s| !s.is_empty())
    }

    fn resolve_text(self) -> Option<String> {
        [self.text, self.query, self.name]
            .into_iter()
            .flatten()
            .map(|s| s.trim().to_owned())
            .find(|s| !s.is_empty())
    }
}

#[derive(Debug, Default, Deserialize)]
struct WidgetSetParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    slot: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    widget: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    city: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ThemeSetParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    theme: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct TabOpenParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    tab: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct BrightnessSetParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_i64_flexible")]
    level: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_opt_i64_flexible")]
    delta: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
struct EnabledToggleParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_bool_flexible")]
    enabled: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct PowerModeSetParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    mode: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct AddQuickLinkParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    title: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct PushNotificationParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    title: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    body: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    message: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    category: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct SwitchAudioDeviceParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    device_name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    device: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WidgetToggleParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    widget: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_flexible")]
    visible: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct SystemStatusParamsDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_flexible")]
    metric: Option<String>,
}

fn parse_params_or_default<T: for<'de> Deserialize<'de> + Default>(params: &Value) -> T {
    if params.is_null() {
        return T::default();
    }
    serde_json::from_value(params.clone()).unwrap_or_default()
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Removes `<think>...</think>` reasoning blocks (case-insensitive).
/// Returns `(cleaned_text, had_unclosed_think, unclosed_fallback_text)`.
fn strip_thinking_blocks(raw: &str) -> (String, bool, String) {
    let mut out = String::with_capacity(raw.len());
    let mut cursor = 0usize;
    let mut had_unclosed = false;
    let mut unclosed_inner = String::new();
    let lower_bytes = raw.as_bytes();

    while cursor < raw.len() {
        // Find next case-insensitive `<think>` tag starting at `cursor`.
        let open_pos = find_ascii_tag_ci(lower_bytes, cursor, b"<think>");
        let Some(open_idx) = open_pos else {
            out.push_str(&raw[cursor..]);
            break;
        };

        out.push_str(&raw[cursor..open_idx]);
        let after_open = open_idx + b"<think>".len();

        if let Some(close_idx) = find_ascii_tag_ci(lower_bytes, after_open, b"</think>") {
            cursor = close_idx + b"</think>".len();
        } else {
            // Unclosed `<think>` block (e.g. reasoning model hit token limit mid-thought).
            // Never execute JSON actions from inside an unclosed thought; keep plain fallback.
            had_unclosed = true;
            unclosed_inner = raw[after_open..].trim().to_owned();
            break;
        }
    }

    (out.trim().to_owned(), had_unclosed, unclosed_inner)
}

fn find_ascii_tag_ci(haystack: &[u8], start: usize, needle_lower: &[u8]) -> Option<usize> {
    if needle_lower.is_empty() || start >= haystack.len() {
        return None;
    }
    let n = needle_lower.len();
    if haystack.len() - start < n {
        return None;
    }
    for i in start..=(haystack.len() - n) {
        if haystack[i..i + n]
            .iter()
            .zip(needle_lower.iter())
            .all(|(h, t)| h.to_ascii_lowercase() == *t)
        {
            return Some(i);
        }
    }
    None
}

/// Extracts all top-level balanced `{ ... }` JSON object slices from `raw`,
/// honoring JSON string literals and escape sequences.
fn extract_all_json_objects(raw: &str) -> Vec<&str> {
    let mut objects = Vec::new();
    let mut search_from = 0usize;

    while search_from < raw.len() {
        let Some(rel_start) = raw[search_from..].find('{') else {
            break;
        };
        let start = search_from + rel_start;
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        let mut found_end: Option<usize> = None;

        for (rel_idx, ch) in raw[start..].char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }

            match ch {
                '"' => in_string = true,
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        found_end = Some(start + rel_idx + ch.len_utf8());
                        break;
                    }
                }
                _ => {}
            }
        }

        if let Some(end) = found_end {
            objects.push(&raw[start..end]);
            search_from = end;
        } else {
            // Unclosed brace; advance past `{` in case a valid JSON object appears later.
            search_from = start + 1;
        }
    }

    objects
}

fn strip_code_fences(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(after_fence) = trimmed.strip_prefix("```") {
        let body = after_fence
            .find('\n')
            .map(|idx| &after_fence[idx + 1..])
            .unwrap_or(after_fence);
        let cleaned = body.trim_end().strip_suffix("```").unwrap_or(body);
        return cleaned.trim().to_owned();
    }
    trimmed.to_owned()
}

fn parse_widget_slot(raw: Option<&str>) -> AssistantWidgetSlot {
    let folded = raw.map(fold_turkish_lower).unwrap_or_default();
    let compact: String = folded
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    match compact.as_str() {
        "topleft" | "solust" | "0" | "1" => AssistantWidgetSlot::TopLeft,
        "topright" | "sagust" | "2" => AssistantWidgetSlot::TopRight,
        "bottomleft" | "solalt" | "3" => AssistantWidgetSlot::BottomLeft,
        "bottomright" | "sagalt" | "4" => AssistantWidgetSlot::BottomRight,
        _ => AssistantWidgetSlot::Auto,
    }
}

fn parse_widget_kind_param(raw: Option<&str>) -> Option<WidgetKind> {
    let folded = raw.map(fold_turkish_lower).unwrap_or_default();
    let compact: String = folded
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    match compact.as_str() {
        "clock" | "clockworld" | "worldclock" | "saat" | "dunyasaati" => {
            Some(WidgetKind::ClockWorld)
        }
        "todo" | "todos" | "gorev" | "gorevler" | "yapilacaklar" => Some(WidgetKind::Todo),
        "weather" | "hava" | "havadurumu" => Some(WidgetKind::Weather),
        "battery" | "pil" | "batarya" => Some(WidgetKind::Battery),
        "timer" | "pomodoro" | "sayac" | "zamanlayici" => Some(WidgetKind::Timer),
        "system" | "systemmonitor" | "systemstats" | "sistem" | "cpu" => {
            Some(WidgetKind::SystemStats)
        }
        "photo" | "image" | "foto" | "fotograf" | "resim" => Some(WidgetKind::Photo),
        "empty" | "bos" | "none" | "sil" | "kaldir" => Some(WidgetKind::Empty),
        _ => None,
    }
}

fn parse_single_action(raw_action: &str, params: &Value) -> AssistantAction {
    let action_key = raw_action.trim().to_ascii_lowercase();

    match action_key.as_str() {
        "chat" => AssistantAction::Chat,
        "volume_set" => {
            let dto: VolumeSetParamsDto = parse_params_or_default(params);
            if let Some(level_raw) = dto.level {
                let clamped = level_raw.clamp(0, 100);
                AssistantAction::VolumeSet {
                    level: u8::try_from(clamped).unwrap_or(0),
                }
            } else {
                AssistantAction::Chat
            }
        }
        "volume_adjust" => {
            let dto: VolumeAdjustParamsDto = parse_params_or_default(params);
            if let Some(delta_raw) = dto.delta {
                let clamped = delta_raw.clamp(-100, 100);
                AssistantAction::VolumeAdjust {
                    delta: i32::try_from(clamped).unwrap_or(0),
                }
            } else {
                AssistantAction::Chat
            }
        }
        "volume_mute" => {
            let dto: MuteParamsDto = parse_params_or_default(params);
            AssistantAction::VolumeMute { muted: dto.muted }
        }
        "mic_mute" | "set_mic_mute" => {
            let dto: MuteParamsDto = parse_params_or_default(params);
            AssistantAction::MicMute { muted: dto.muted }
        }
        "media_control" => {
            let dto: MediaControlParamsDto = parse_params_or_default(params);
            let cmd = dto.command.as_deref().map(fold_turkish_lower);
            match cmd.as_deref() {
                Some("play" | "oynat" | "baslat" | "devam") => AssistantAction::MediaControl {
                    command: AssistantMediaCommand::Play,
                },
                Some("pause" | "duraklat" | "durdur") => AssistantAction::MediaControl {
                    command: AssistantMediaCommand::Pause,
                },
                Some("next" | "sonraki" | "ileri") => AssistantAction::MediaControl {
                    command: AssistantMediaCommand::Next,
                },
                Some("previous" | "prev" | "onceki" | "geri") => AssistantAction::MediaControl {
                    command: AssistantMediaCommand::Previous,
                },
                _ => AssistantAction::Chat,
            }
        }
        "timer_start" => {
            let dto: TimerStartParamsDto = parse_params_or_default(params);
            match dto.minutes {
                Some(m) if (1..=i64::from(MAX_ASSISTANT_TIMER_MINUTES)).contains(&m) => {
                    let label = dto
                        .label
                        .as_deref()
                        .map(|s| truncate_chars(s, 36))
                        .unwrap_or_default();
                    AssistantAction::TimerStart {
                        minutes: u32::try_from(m).unwrap_or(1),
                        label,
                    }
                }
                _ => AssistantAction::Chat,
            }
        }
        "timer_control" => {
            let dto: TimerControlParamsDto = parse_params_or_default(params);
            let cmd = dto.command.as_deref().map(fold_turkish_lower);
            match cmd.as_deref() {
                Some("stop" | "cancel" | "kapat" | "durdur" | "iptal") => {
                    AssistantAction::TimerControl {
                        command: AssistantTimerCommand::Stop,
                    }
                }
                Some("pause" | "duraklat" | "beklet") => AssistantAction::TimerControl {
                    command: AssistantTimerCommand::Pause,
                },
                Some("resume" | "continue" | "devam") => AssistantAction::TimerControl {
                    command: AssistantTimerCommand::Resume,
                },
                Some("reset" | "sifirla") => AssistantAction::TimerControl {
                    command: AssistantTimerCommand::Reset,
                },
                _ => AssistantAction::Chat,
            }
        }
        // Legacy aliases normalized cleanly into deterministic `TimerControl`.
        "timer_stop" | "timer_cancel" => AssistantAction::TimerControl {
            command: AssistantTimerCommand::Stop,
        },
        "timer_pause" => AssistantAction::TimerControl {
            command: AssistantTimerCommand::Pause,
        },
        "timer_resume" => AssistantAction::TimerControl {
            command: AssistantTimerCommand::Resume,
        },
        "timer_reset" => AssistantAction::TimerControl {
            command: AssistantTimerCommand::Reset,
        },
        "capture" => {
            let dto: CaptureParamsDto = parse_params_or_default(params);
            let mode = dto.mode.as_deref().map(fold_turkish_lower);
            match mode.as_deref() {
                Some("screenshot" | "screen" | "ekran goruntusu" | "ss") => {
                    AssistantAction::Capture {
                        mode: AssistantCaptureMode::Screenshot,
                    }
                }
                Some("snip" | "crop" | "kirp" | "alinti") => AssistantAction::Capture {
                    mode: AssistantCaptureMode::Snip,
                },
                Some("record" | "video" | "kayit" | "ekran kaydi") => AssistantAction::Capture {
                    mode: AssistantCaptureMode::Record,
                },
                _ => AssistantAction::Chat,
            }
        }
        "launcher_add" => {
            let dto: QueryParamsDto = parse_params_or_default(params);
            match dto.resolve_query() {
                Some(query) => AssistantAction::LauncherAdd { query },
                None => AssistantAction::Chat,
            }
        }
        "launcher_remove" => {
            let dto: QueryParamsDto = parse_params_or_default(params);
            match dto.resolve_query() {
                Some(query) => AssistantAction::LauncherRemove { query },
                None => AssistantAction::Chat,
            }
        }
        "launcher_open" => {
            let dto: QueryParamsDto = parse_params_or_default(params);
            match dto.resolve_query() {
                Some(query) => AssistantAction::LauncherOpen { query },
                None => AssistantAction::Chat,
            }
        }
        "shelf_add" => {
            let dto: QueryParamsDto = parse_params_or_default(params);
            match dto.resolve_path() {
                Some(path) => AssistantAction::ShelfAdd { path },
                None => AssistantAction::Chat,
            }
        }
        "shelf_remove" => {
            let dto: QueryParamsDto = parse_params_or_default(params);
            match dto.resolve_query() {
                Some(query) => AssistantAction::ShelfRemove { query },
                None => AssistantAction::Chat,
            }
        }
        "shelf_clear" => AssistantAction::ShelfClear,
        "clipboard_clear" => AssistantAction::ClipboardClear,
        "todo_add" => {
            let dto: QueryParamsDto = parse_params_or_default(params);
            match dto.resolve_text() {
                Some(text) => AssistantAction::TodoAdd { text },
                None => AssistantAction::Chat,
            }
        }
        "todo_toggle" => {
            let dto: QueryParamsDto = parse_params_or_default(params);
            match dto.resolve_query() {
                Some(query) => AssistantAction::TodoToggle { query },
                None => AssistantAction::Chat,
            }
        }
        "todo_remove" => {
            let dto: QueryParamsDto = parse_params_or_default(params);
            match dto.resolve_query() {
                Some(query) => AssistantAction::TodoRemove { query },
                None => AssistantAction::Chat,
            }
        }
        "todo_clear_done" => AssistantAction::TodoClearDone,
        "widget_set" => {
            let dto: WidgetSetParamsDto = parse_params_or_default(params);
            match parse_widget_kind_param(dto.widget.as_deref()) {
                Some(widget) => {
                    let slot = parse_widget_slot(dto.slot.as_deref());
                    let city = dto
                        .city
                        .map(|c| c.trim().to_owned())
                        .filter(|c| !c.is_empty());
                    AssistantAction::WidgetSet { slot, widget, city }
                }
                None => AssistantAction::Chat,
            }
        }
        "widget_toggle" => {
            let dto: WidgetToggleParamsDto = parse_params_or_default(params);
            let widget_folded = dto.widget.as_deref().map(fold_turkish_lower);
            let compact: Option<String> = widget_folded.map(|s| {
                s.chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect()
            });
            match (compact.as_deref(), dto.visible) {
                (Some("clock" | "saat" | "dunyasaati"), Some(v)) => AssistantAction::WidgetToggle {
                    widget: AssistantWidgetTarget::Clock,
                    visible: v,
                },
                (Some("media" | "medya"), Some(v)) => AssistantAction::WidgetToggle {
                    widget: AssistantWidgetTarget::Media,
                    visible: v,
                },
                (Some("system_monitor" | "system" | "sistem" | "systemstats"), Some(v)) => {
                    AssistantAction::WidgetToggle {
                        widget: AssistantWidgetTarget::SystemMonitor,
                        visible: v,
                    }
                }
                (Some("pomodoro" | "timer" | "zamanlayici" | "sayac"), Some(v)) => {
                    AssistantAction::WidgetToggle {
                        widget: AssistantWidgetTarget::Pomodoro,
                        visible: v,
                    }
                }
                (Some("weather" | "hava" | "havadurumu"), Some(v)) => {
                    AssistantAction::WidgetToggle {
                        widget: AssistantWidgetTarget::Weather,
                        visible: v,
                    }
                }
                (Some("todo" | "gorev" | "gorevler"), Some(v)) => AssistantAction::WidgetToggle {
                    widget: AssistantWidgetTarget::Todo,
                    visible: v,
                },
                (Some("battery" | "pil" | "batarya"), Some(v)) => AssistantAction::WidgetToggle {
                    widget: AssistantWidgetTarget::Battery,
                    visible: v,
                },
                (Some("photo" | "fotograf" | "foto" | "resim"), Some(v)) => {
                    AssistantAction::WidgetToggle {
                        widget: AssistantWidgetTarget::Photo,
                        visible: v,
                    }
                }
                _ => AssistantAction::Chat,
            }
        }
        "theme_set" => {
            let dto: ThemeSetParamsDto = parse_params_or_default(params);
            match dto.theme.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) {
                Some(theme) => AssistantAction::ThemeSet { theme },
                None => AssistantAction::Chat,
            }
        }
        "tab_open" => {
            let dto: TabOpenParamsDto = parse_params_or_default(params);
            let tab_folded = dto.tab.as_deref().map(fold_turkish_lower);
            let compact: Option<String> = tab_folded.map(|s| {
                s.chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect()
            });
            match compact.as_deref() {
                Some("media" | "medya" | "muzik") => AssistantAction::TabOpen {
                    tab: AssistantTabTarget::Media,
                },
                Some("shelf" | "raf" | "dosyalar") => AssistantAction::TabOpen {
                    tab: AssistantTabTarget::Shelf,
                },
                Some("clipboard" | "pano") => AssistantAction::TabOpen {
                    tab: AssistantTabTarget::Clipboard,
                },
                Some("timer" | "sayac" | "zamanlayici" | "pomodoro") => AssistantAction::TabOpen {
                    tab: AssistantTabTarget::Timer,
                },
                Some("launcher" | "baslatici" | "hizli" | "uygulamalar") => {
                    AssistantAction::TabOpen {
                        tab: AssistantTabTarget::Launcher,
                    }
                }
                Some("widgets" | "widget" | "widgetlar" | "araclar") => AssistantAction::TabOpen {
                    tab: AssistantTabTarget::Widgets,
                },
                Some("assistant" | "asistan" | "ai") => AssistantAction::TabOpen {
                    tab: AssistantTabTarget::Assistant,
                },
                Some(
                    "controls" | "control" | "kontroller" | "kontrol" | "kontrolmerkezi"
                    | "denetimmerkezi",
                ) => AssistantAction::TabOpen {
                    tab: AssistantTabTarget::Controls,
                },
                Some("audio" | "ses" | "sesmerkezi" | "audiocenter" | "sound") => {
                    AssistantAction::TabOpen {
                        tab: AssistantTabTarget::Audio,
                    }
                }
                Some(
                    "quicklinks" | "quicklink" | "links" | "baglantilar" | "hizlibaglantilar"
                    | "siteler",
                ) => AssistantAction::TabOpen {
                    tab: AssistantTabTarget::QuickLinks,
                },
                Some("notifications" | "notification" | "bildirimler" | "bildirim") => {
                    AssistantAction::TabOpen {
                        tab: AssistantTabTarget::Notifications,
                    }
                }
                Some("settings" | "ayarlar" | "ayar") => AssistantAction::TabOpen {
                    tab: AssistantTabTarget::Settings,
                },
                _ => AssistantAction::Chat,
            }
        }
        "system_status" => {
            let dto: SystemStatusParamsDto = parse_params_or_default(params);
            let metric = dto.metric.as_deref().map(fold_turkish_lower);
            let parsed = match metric.as_deref() {
                Some("cpu" | "islemci") => AssistantStatusMetric::Cpu,
                Some("ram" | "bellek") => AssistantStatusMetric::Ram,
                Some("battery" | "pil" | "batarya") => AssistantStatusMetric::Battery,
                _ => AssistantStatusMetric::All,
            };
            AssistantAction::SystemStatus { metric: parsed }
        }
        "brightness_set" => {
            let dto: BrightnessSetParamsDto = parse_params_or_default(params);
            let level = dto.level.map(|v| u8::try_from(v.clamp(0, 100)).unwrap_or(0));
            let delta = dto.delta.map(|v| i32::try_from(v.clamp(-100, 100)).unwrap_or(0));
            if level.is_none() && delta.is_none() {
                AssistantAction::Chat
            } else {
                AssistantAction::BrightnessSet { level, delta }
            }
        }
        "wifi_set" => {
            let dto: EnabledToggleParamsDto = parse_params_or_default(params);
            AssistantAction::WifiSet {
                enabled: dto.enabled,
            }
        }
        "bluetooth_set" => {
            let dto: EnabledToggleParamsDto = parse_params_or_default(params);
            AssistantAction::BluetoothSet {
                enabled: dto.enabled,
            }
        }
        "night_light_set" => {
            let dto: EnabledToggleParamsDto = parse_params_or_default(params);
            AssistantAction::NightLightSet {
                enabled: dto.enabled,
            }
        }
        "focus_mode_set" => {
            let dto: EnabledToggleParamsDto = parse_params_or_default(params);
            AssistantAction::FocusModeSet {
                enabled: dto.enabled,
            }
        }
        "power_mode_set" => {
            let dto: PowerModeSetParamsDto = parse_params_or_default(params);
            match dto.mode.as_deref().and_then(PowerMode::parse_name) {
                Some(mode) => AssistantAction::PowerModeSet { mode },
                None => AssistantAction::Chat,
            }
        }
        "open_quick_link" => {
            let dto: QueryParamsDto = parse_params_or_default(params);
            match dto.resolve_query() {
                Some(name) => AssistantAction::OpenQuickLink { name },
                None => AssistantAction::Chat,
            }
        }
        "add_quick_link" => {
            let dto: AddQuickLinkParamsDto = parse_params_or_default(params);
            let url = dto
                .url
                .map(|u| u.trim().to_owned())
                .filter(|u| !u.is_empty());
            let title = [dto.title, dto.name]
                .into_iter()
                .flatten()
                .map(|t| t.trim().to_owned())
                .find(|t| !t.is_empty());
            match (title, url) {
                (Some(title), Some(url)) => AssistantAction::AddQuickLink { title, url },
                (None, Some(url)) => AssistantAction::AddQuickLink {
                    title: url.clone(),
                    url,
                },
                _ => AssistantAction::Chat,
            }
        }
        "push_notification" => {
            let dto: PushNotificationParamsDto = parse_params_or_default(params);
            let title = dto
                .title
                .map(|t| truncate_chars(&t, 72))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "VeilX".to_owned());
            let body = [dto.body, dto.message]
                .into_iter()
                .flatten()
                .map(|b| truncate_chars(&b, 180))
                .find(|b| !b.is_empty())
                .unwrap_or_default();
            let category = dto
                .category
                .as_deref()
                .map(NotificationCategory::parse_name)
                .unwrap_or(NotificationCategory::Agent);
            AssistantAction::PushNotification {
                title,
                body,
                category,
            }
        }
        "clear_notifications" => AssistantAction::ClearNotifications,
        "switch_audio_device" => {
            let dto: SwitchAudioDeviceParamsDto = parse_params_or_default(params);
            let kind = dto.kind.as_deref().and_then(AudioDeviceKind::parse_name);
            let device_name = [dto.device_name, dto.device, dto.name]
                .into_iter()
                .flatten()
                .map(|s| s.trim().to_owned())
                .find(|s| !s.is_empty());
            match (kind, device_name) {
                (Some(kind), Some(device_name)) => {
                    AssistantAction::SwitchAudioDevice { kind, device_name }
                }
                _ => AssistantAction::Chat,
            }
        }
        _ => AssistantAction::Chat,
    }
}

/// Defensively parses raw model output (including reasoning `<think>...</think>` blocks,
/// markdown-fenced or prose-wrapped JSON, multiple `{...}` objects, single `action` or
/// multi-action `actions` capped at 4, stringified numbers/bools, and missing/null `params`)
/// into a validated [`AssistantCommand`]. Never panics; falls back to `AssistantAction::Chat`
/// with a truncated plain-text reply on malformed output.
pub fn parse_assistant_response(raw: &str) -> AssistantCommand {
    let (without_think, had_unclosed_think, unclosed_inner) = strip_thinking_blocks(raw);
    let stripped = strip_code_fences(&without_think);

    let mut chosen_envelope: Option<RawAssistantEnvelope> = None;
    let mut fallback_envelope: Option<RawAssistantEnvelope> = None;

    for slice in extract_all_json_objects(&stripped) {
        if let Ok(env) = serde_json::from_str::<RawAssistantEnvelope>(slice) {
            let has_multi = env.actions.as_ref().is_some_and(|list| !list.is_empty());
            if has_multi || !env.action.trim().is_empty() {
                chosen_envelope = Some(env);
                break;
            }
            if fallback_envelope.is_none() {
                fallback_envelope = Some(env);
            }
        }
    }

    let Some(envelope) = chosen_envelope.or(fallback_envelope) else {
        let fallback_source = if !stripped.is_empty() {
            stripped.as_str()
        } else if had_unclosed_think && !unclosed_inner.is_empty() {
            unclosed_inner.as_str()
        } else {
            ""
        };
        let fallback = truncate_chars(fallback_source, MAX_ASSISTANT_FALLBACK_CHARS);
        return AssistantCommand {
            actions: vec![AssistantAction::Chat],
            reply: if fallback.is_empty() {
                "Yanıt alınamadı.".to_owned()
            } else {
                fallback
            },
        };
    };

    let reply = {
        let cleaned = truncate_chars(&envelope.reply, MAX_ASSISTANT_FALLBACK_CHARS);
        if cleaned.is_empty() {
            "Tamam.".to_owned()
        } else {
            cleaned
        }
    };

    let actions = if let Some(raw_list) = envelope.actions.as_ref().filter(|l| !l.is_empty()) {
        let parsed: Vec<AssistantAction> = raw_list
            .iter()
            .take(MAX_ASSISTANT_ACTIONS_PER_TURN)
            .map(|item| parse_single_action(&item.action, &item.params))
            .collect();
        let non_chat: Vec<AssistantAction> = parsed
            .iter()
            .filter(|a| !matches!(a, AssistantAction::Chat))
            .cloned()
            .collect();
        if non_chat.is_empty() {
            vec![AssistantAction::Chat]
        } else {
            non_chat
        }
    } else {
        vec![parse_single_action(&envelope.action, &envelope.params)]
    };

    AssistantCommand { actions, reply }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_twenty_five_assistant_actions_cleanly() {
        assert_eq!(
            parse_assistant_response(r#"{"action":"chat","params":{},"reply":"Merhaba"}"#).actions,
            vec![AssistantAction::Chat]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"volume_set","params":{"level":40},"reply":"Ses %40."}"#
            )
            .actions,
            vec![AssistantAction::VolumeSet { level: 40 }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"volume_adjust","params":{"delta":-10},"reply":"Ses kısıldı."}"#
            )
            .actions,
            vec![AssistantAction::VolumeAdjust { delta: -10 }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"volume_mute","params":{"muted":true},"reply":"Sessize alındı."}"#
            )
            .actions,
            vec![AssistantAction::VolumeMute { muted: Some(true) }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"volume_mute","params":{"muted":null},"reply":"Değiştirildi."}"#
            )
            .actions,
            vec![AssistantAction::VolumeMute { muted: None }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"mic_mute","params":{"muted":"false"},"reply":"Mikrofon açıldı."}"#
            )
            .actions,
            vec![AssistantAction::MicMute { muted: Some(false) }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"media_control","params":{"command":"next"},"reply":"Sonraki."}"#
            )
            .actions,
            vec![AssistantAction::MediaControl {
                command: AssistantMediaCommand::Next
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"timer_start","params":{"minutes":25,"label":"Odak"},"reply":"Başladı."}"#
            )
            .actions,
            vec![AssistantAction::TimerStart {
                minutes: 25,
                label: "Odak".to_owned()
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"timer_control","params":{"command":"pause"},"reply":"Duraklatıldı."}"#
            )
            .actions,
            vec![AssistantAction::TimerControl {
                command: AssistantTimerCommand::Pause
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"capture","params":{"mode":"snip"},"reply":"Kırpma açıldı."}"#
            )
            .actions,
            vec![AssistantAction::Capture {
                mode: AssistantCaptureMode::Snip
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"launcher_add","params":{"query":"vscode"},"reply":"Eklendi."}"#
            )
            .actions,
            vec![AssistantAction::LauncherAdd {
                query: "vscode".to_owned()
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"launcher_remove","params":{"query":"Discord"},"reply":"Kaldırıldı."}"#
            )
            .actions,
            vec![AssistantAction::LauncherRemove {
                query: "Discord".to_owned()
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"launcher_open","params":{"query":"Spotify"},"reply":"Açılıyor."}"#
            )
            .actions,
            vec![AssistantAction::LauncherOpen {
                query: "Spotify".to_owned()
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"shelf_add","params":{"path":"Masaüstü/rapor.pdf"},"reply":"Rafa eklendi."}"#
            )
            .actions,
            vec![AssistantAction::ShelfAdd {
                path: "Masaüstü/rapor.pdf".to_owned()
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"shelf_remove","params":{"query":"rapor.pdf"},"reply":"Kaldırıldı."}"#
            )
            .actions,
            vec![AssistantAction::ShelfRemove {
                query: "rapor.pdf".to_owned()
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"shelf_clear","params":{},"reply":"Raf temizlendi."}"#
            )
            .actions,
            vec![AssistantAction::ShelfClear]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"clipboard_clear","params":{},"reply":"Pano temizlendi."}"#
            )
            .actions,
            vec![AssistantAction::ClipboardClear]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"todo_add","params":{"text":"Süt al"},"reply":"Görev eklendi."}"#
            )
            .actions,
            vec![AssistantAction::TodoAdd {
                text: "Süt al".to_owned()
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"todo_toggle","params":{"query":"süt"},"reply":"Tamamlandı."}"#
            )
            .actions,
            vec![AssistantAction::TodoToggle {
                query: "süt".to_owned()
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"todo_remove","params":{"query":"süt"},"reply":"Silindi."}"#
            )
            .actions,
            vec![AssistantAction::TodoRemove {
                query: "süt".to_owned()
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"todo_clear_done","params":{},"reply":"Temizlendi."}"#
            )
            .actions,
            vec![AssistantAction::TodoClearDone]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"widget_set","params":{"slot":"top_right","widget":"clock","city":"Londra"},"reply":"Ayarlandı."}"#
            )
            .actions,
            vec![AssistantAction::WidgetSet {
                slot: AssistantWidgetSlot::TopRight,
                widget: WidgetKind::ClockWorld,
                city: Some("Londra".to_owned()),
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"widget_toggle","params":{"widget":"weather","visible":true},"reply":"Açıldı."}"#
            )
            .actions,
            vec![AssistantAction::WidgetToggle {
                widget: AssistantWidgetTarget::Weather,
                visible: true,
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"theme_set","params":{"theme":"Liquid"},"reply":"Liquid aktif."}"#
            )
            .actions,
            vec![AssistantAction::ThemeSet {
                theme: "Liquid".to_owned()
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"tab_open","params":{"tab":"settings"},"reply":"Ayarlar açıldı."}"#
            )
            .actions,
            vec![AssistantAction::TabOpen {
                tab: AssistantTabTarget::Settings
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"system_status","params":{"metric":"battery"},"reply":"Pil okundu."}"#
            )
            .actions,
            vec![AssistantAction::SystemStatus {
                metric: AssistantStatusMetric::Battery
            }]
        );
    }

    #[test]
    fn parses_multi_action_array_and_enforces_four_action_cap() {
        let multi_raw = r#"{
            "actions": [
                {"action": "volume_set", "params": {"level": "30"}},
                {"action": "mic_mute", "params": {"muted": true}},
                {"action": "timer_start", "params": {"minutes": 25, "label": "Odak"}},
                {"action": "theme_set", "params": {"theme": "Sakura"}},
                {"action": "clipboard_clear", "params": {}}
            ],
            "reply": "Odak modu hazır."
        }"#;
        let parsed = parse_assistant_response(multi_raw);
        assert_eq!(parsed.reply, "Odak modu hazır.");
        assert_eq!(parsed.actions.len(), MAX_ASSISTANT_ACTIONS_PER_TURN);
        assert_eq!(
            parsed.actions,
            vec![
                AssistantAction::VolumeSet { level: 30 },
                AssistantAction::MicMute { muted: Some(true) },
                AssistantAction::TimerStart {
                    minutes: 25,
                    label: "Odak".to_owned()
                },
                AssistantAction::ThemeSet {
                    theme: "Sakura".to_owned()
                },
            ]
        );
    }

    #[test]
    fn parses_surface_themes_and_world_clock_presets_with_turkish_folding() {
        assert_eq!(parse_surface_theme_name("Siyah"), Some(SurfaceTheme::Black));
        assert_eq!(parse_surface_theme_name("Grafit"), Some(SurfaceTheme::Graphite));
        assert_eq!(parse_surface_theme_name("Rosé"), Some(SurfaceTheme::Rose));
        assert_eq!(parse_surface_theme_name("rose"), Some(SurfaceTheme::Rose));
        assert_eq!(parse_surface_theme_name("Lavanta"), Some(SurfaceTheme::Lavender));
        assert_eq!(parse_surface_theme_name("Şeftali"), Some(SurfaceTheme::Peach));
        assert_eq!(parse_surface_theme_name("seftali"), Some(SurfaceTheme::Peach));
        assert_eq!(parse_surface_theme_name("Sakura"), Some(SurfaceTheme::Sakura));
        assert_eq!(parse_surface_theme_name("Liquid Glass"), Some(SurfaceTheme::Liquid));
        assert_eq!(parse_surface_theme_name("neon-yesil"), None);

        assert_eq!(
            find_world_clock_preset("London").map(|p| p.label),
            Some("Londra")
        );
        assert_eq!(
            find_world_clock_preset("Tokyo").map(|p| p.offset_minutes),
            Some(540)
        );
    }

    #[test]
    fn extracts_markdown_fenced_and_prose_wrapped_json() {
        let fenced = "İşte komut:\n```json\n{\"action\":\"volume_set\",\"params\":{\"level\":65},\"reply\":\"Ses %65 oldu.\"}\n```\nİyi günler!";
        let parsed = parse_assistant_response(fenced);
        assert_eq!(parsed.primary_action(), &AssistantAction::VolumeSet { level: 65 });
        assert_eq!(parsed.reply, "Ses %65 oldu.");
    }

    #[test]
    fn clamps_volume_and_validates_timer_bounds() {
        let high_vol = parse_assistant_response(
            r#"{"action":"volume_set","params":{"level":180},"reply":"Maksimum ses."}"#,
        );
        assert_eq!(high_vol.primary_action(), &AssistantAction::VolumeSet { level: 100 });

        let neg_vol = parse_assistant_response(
            r#"{"action":"volume_set","params":{"level":-20},"reply":"Ses kapatıldı."}"#,
        );
        assert_eq!(neg_vol.primary_action(), &AssistantAction::VolumeSet { level: 0 });

        let invalid_zero_timer = parse_assistant_response(
            r#"{"action":"timer_start","params":{"minutes":0,"label":"Hata"},"reply":"Geçersiz süre."}"#,
        );
        assert_eq!(invalid_zero_timer.primary_action(), &AssistantAction::Chat);

        let invalid_huge_timer = parse_assistant_response(
            r#"{"action":"timer_start","params":{"minutes":2000,"label":"Uzun"},"reply":"Çok uzun."}"#,
        );
        assert_eq!(invalid_huge_timer.primary_action(), &AssistantAction::Chat);
    }

    #[test]
    fn malformed_json_falls_back_to_truncated_chat_without_panicking() {
        let long_broken = "x".repeat(320);
        let parsed = parse_assistant_response(&long_broken);
        assert_eq!(parsed.primary_action(), &AssistantAction::Chat);
        assert_eq!(parsed.reply.chars().count(), MAX_ASSISTANT_FALLBACK_CHARS);
        assert!(parsed.reply.ends_with('…'));

        let broken_braces = r#"{"action":"volume_set", bad json"#;
        let parsed_broken = parse_assistant_response(broken_braces);
        assert_eq!(parsed_broken.primary_action(), &AssistantAction::Chat);
        assert!(!parsed_broken.reply.is_empty());
    }

    #[test]
    fn assistant_config_defaults_and_sanitizes_safely() {
        let mut cfg = AssistantConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.profiles.len(), 1);
        assert_eq!(cfg.profiles[0].provider_kind, AssistantProviderKind::Local);
        assert_eq!(cfg.profiles[0].provider_preset, AssistantProviderPreset::Ollama);
        assert_eq!(cfg.profiles[0].base_url, "http://127.0.0.1:11434/v1");
        assert!(cfg.profiles[0].model.is_empty());
        assert_eq!(cfg.profiles[0].timeout_secs, 15);
        assert_eq!(cfg.profiles[0].api_key_ref, None);

        cfg.profiles[0].timeout_secs = 999;
        cfg.fallback_profile_id = Some(cfg.active_profile_id.clone());
        cfg.sanitize();
        assert_eq!(cfg.profiles[0].timeout_secs, MAX_ASSISTANT_TIMEOUT_SECS);
        assert_eq!(cfg.fallback_profile_id, None);
    }

    #[test]
    fn provider_presets_return_expected_urls_and_model_endpoints() {
        assert_eq!(
            AssistantProviderPreset::Ollama.default_base_url(),
            "http://127.0.0.1:11434/v1"
        );
        assert_eq!(
            AssistantProviderPreset::LmStudio.default_base_url(),
            "http://127.0.0.1:1234/v1"
        );
        assert_eq!(
            AssistantProviderPreset::LlamaCpp.default_base_url(),
            "http://127.0.0.1:8080/v1"
        );
        assert_eq!(AssistantProviderPreset::LocalCustom.default_base_url(), "");
        assert_eq!(
            AssistantProviderPreset::OpenAi.default_base_url(),
            "https://api.openai.com/v1"
        );
        assert_eq!(
            AssistantProviderPreset::Gemini.default_base_url(),
            "https://generativelanguage.googleapis.com/v1beta/openai"
        );
        assert_eq!(
            AssistantProviderPreset::Groq.default_base_url(),
            "https://api.groq.com/openai/v1"
        );
        assert_eq!(
            AssistantProviderPreset::Claude.default_base_url(),
            "https://api.anthropic.com/v1"
        );
        assert_eq!(
            AssistantProviderPreset::Grok.default_base_url(),
            "https://api.x.ai/v1"
        );
        assert_eq!(
            AssistantProviderPreset::OpenRouter.default_base_url(),
            "https://openrouter.ai/api/v1"
        );
        assert_eq!(AssistantProviderPreset::CloudCustom.default_base_url(), "");

        assert_eq!(
            normalize_models_endpoint_urls("http://127.0.0.1:11434/v1"),
            Ok((
                "http://127.0.0.1:11434/v1/models".to_owned(),
                Some("http://127.0.0.1:11434/api/tags".to_owned())
            ))
        );
        assert_eq!(
            normalize_models_endpoint_urls("http://127.0.0.1:1234/v1"),
            Ok(("http://127.0.0.1:1234/v1/models".to_owned(), None))
        );
    }

    #[test]
    fn normalizes_timer_widget_aliases_and_legacy_timer_actions() {
        for widget_alias in ["timer", "TIMER", "Zamanlayıcı", "zamanlayici", "Sayaç", "sayac"] {
            let raw = format!(
                r#"{{"action":"widget_toggle","params":{{"widget":"{widget_alias}","visible":false}},"reply":"Sayaç durduruldu."}}"#
            );
            let parsed = parse_assistant_response(&raw);
            assert_eq!(
                parsed.primary_action(),
                &AssistantAction::WidgetToggle {
                    widget: AssistantWidgetTarget::Pomodoro,
                    visible: false
                },
                "failed alias: {widget_alias}"
            );
        }

        assert_eq!(
            parse_assistant_response(r#"{"action":"timer_stop","params":{},"reply":"Durdu."}"#)
                .primary_action(),
            &AssistantAction::TimerControl {
                command: AssistantTimerCommand::Stop
            }
        );
        assert_eq!(
            parse_assistant_response(r#"{"action":"timer_pause","params":{},"reply":"Durakladı."}"#)
                .primary_action(),
            &AssistantAction::TimerControl {
                command: AssistantTimerCommand::Pause
            }
        );
        assert_eq!(
            parse_assistant_response(r#"{"action":"timer_reset","params":{},"reply":"Sıfırlandı."}"#)
                .primary_action(),
            &AssistantAction::TimerControl {
                command: AssistantTimerCommand::Reset
            }
        );
    }

    #[test]
    fn strips_think_blocks_and_selects_real_action_json_object() {
        let reasoning = r#"<think>Kullanıcı selam veriyor, belki {"action":"volume_set","params":{"level":99}} yapmalıyım ama hayır.</think> {"action":"chat","params":{},"reply":"Merhaba"}"#;
        let parsed = parse_assistant_response(reasoning);
        assert_eq!(parsed.primary_action(), &AssistantAction::Chat);
        assert_eq!(parsed.reply, "Merhaba");

        let multi = r#"<THINK>İç düşünce</THINK> Örnek not: {"note":"ignore"} ```json
{"action":"volume_set","params":{"level":"35"},"reply":"Ses %35 oldu."}
```"#;
        let parsed_multi = parse_assistant_response(multi);
        assert_eq!(
            parsed_multi.primary_action(),
            &AssistantAction::VolumeSet { level: 35 }
        );
        assert_eq!(parsed_multi.reply, "Ses %35 oldu.");

        let unclosed = r#"<think>Düşünüyorum {"action":"volume_set","params":{"level":99}}"#;
        let parsed_unclosed = parse_assistant_response(unclosed);
        assert_eq!(parsed_unclosed.primary_action(), &AssistantAction::Chat);
    }

    #[test]
    fn accepts_stringified_numbers_and_missing_or_null_params() {
        let str_vol = parse_assistant_response(
            r#"{"action":"volume_set","params":{"level":"35"},"reply":"Ses %35."}"#,
        );
        assert_eq!(
            str_vol.primary_action(),
            &AssistantAction::VolumeSet { level: 35 }
        );

        let str_delta = parse_assistant_response(
            r#"{"action":"volume_adjust","params":{"delta":"-10"},"reply":"Kısıldı."}"#,
        );
        assert_eq!(
            str_delta.primary_action(),
            &AssistantAction::VolumeAdjust { delta: -10 }
        );

        let str_timer = parse_assistant_response(
            r#"{"action":"timer_start","params":{"minutes":"10","label":"Kahve"},"reply":"Başladı."}"#,
        );
        assert_eq!(
            str_timer.primary_action(),
            &AssistantAction::TimerStart {
                minutes: 10,
                label: "Kahve".to_owned()
            }
        );

        let missing_params = parse_assistant_response(r#"{"action":"chat","reply":"Selam!"}"#);
        assert_eq!(missing_params.primary_action(), &AssistantAction::Chat);
        assert_eq!(missing_params.reply, "Selam!");

        let null_params =
            parse_assistant_response(r#"{"action":"system_status","params":null,"reply":"Durum."}"#);
        assert_eq!(
            null_params.primary_action(),
            &AssistantAction::SystemStatus {
                metric: AssistantStatusMetric::All
            }
        );
    }

    #[test]
    fn normalizes_all_five_provider_url_patterns_without_double_v1() {
        assert_eq!(
            normalize_chat_completions_url("http://127.0.0.1:8080").as_deref(),
            Ok("http://127.0.0.1:8080/v1/chat/completions")
        );
        assert_eq!(
            normalize_chat_completions_url("http://127.0.0.1:8080/v1/").as_deref(),
            Ok("http://127.0.0.1:8080/v1/chat/completions")
        );
        assert_eq!(
            normalize_chat_completions_url("https://api.groq.com/openai/v1").as_deref(),
            Ok("https://api.groq.com/openai/v1/chat/completions")
        );
        assert_eq!(
            normalize_chat_completions_url("https://generativelanguage.googleapis.com/v1beta/openai")
                .as_deref(),
            Ok("https://generativelanguage.googleapis.com/v1beta/openai/chat/completions")
        );
        assert_eq!(
            normalize_chat_completions_url("https://api.openai.com/v1/chat/completions").as_deref(),
            Ok("https://api.openai.com/v1/chat/completions")
        );
        assert!(normalize_chat_completions_url("ftp://example.com/v1").is_err());
        assert!(normalize_chat_completions_url("   ").is_err());
    }

    #[test]
    fn formats_user_message_with_rich_live_context_and_caps_lists() {
        let full = AssistantLiveContext {
            local_datetime: Some("16.12.2026 Çar 18:15".to_owned()),
            weather: Some("İstanbul 14°C Açık".to_owned()),
            cpu_percent: Some(18),
            ram_percent: Some(52),
            battery_summary: Some("Pil %84".to_owned()),
            volume_percent: Some(45),
            volume_muted: Some(false),
            mic_muted: Some(true),
            timer_summary: Some("Kapalı".to_owned()),
            active_tab: Some("Asistan".to_owned()),
            theme: Some("Siyah".to_owned()),
            available_themes: vec!["Siyah".to_owned(), "Liquid".to_owned()],
            launcher_apps: vec!["Discord".to_owned(), "VS Code".to_owned()],
            shelf_items: (1..=10).map(|i| format!("dosya{i}.txt")).collect(),
            todos: vec!["☐ Süt al".to_owned(), "☑ Rapor".to_owned()],
            brightness_percent: Some(75),
            wifi_enabled: Some(true),
            bluetooth_enabled: Some(false),
            night_light_enabled: Some(true),
            focus_enabled: Some(false),
            power_mode: Some(PowerMode::Performance),
            quick_links: vec!["YT Music".to_owned(), "Spotify".to_owned()],
            unread_notifications: 2,
        };
        let rendered = format_user_message_with_context("durum ne", &full);
        assert!(rendered.contains("Tarih=16.12.2026 Çar 18:15"));
        assert!(rendered.contains("Hava=İstanbul 14°C Açık"));
        assert!(rendered.contains("Sistem=CPU %18, RAM %52, Pil %84"));
        assert!(rendered.contains("Ses=%45"));
        assert!(rendered.contains("Mikrofon=Kapalı"));
        assert!(rendered.contains("Tema=Siyah (Mevcut: Siyah, Liquid)"));
        assert!(rendered.contains("Hızlı=[Discord, VS Code]"));
        assert!(rendered.contains("dosya8.txt (+2)"));
        assert!(rendered.contains("Görevler=[☐ Süt al, ☑ Rapor]"));
        assert!(rendered.contains("Parlaklık=%75"));
        assert!(rendered.contains("Wi-Fi=Açık"));
        assert!(rendered.contains("Bluetooth=Kapalı"));
        assert!(rendered.contains("Gece Işığı=Açık"));
        assert!(rendered.contains("Odak=Kapalı"));
        assert!(rendered.contains("Güç=Performans"));
        assert!(rendered.ends_with("\ndurum ne"));

        let empty = AssistantLiveContext::default();
        assert_eq!(format_user_message_with_context("merhaba", &empty), "merhaba");
    }

    #[test]
    fn parses_all_six_system_control_actions_and_controls_tab_aliases() {
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"brightness_set","params":{"level":140},"reply":"Parlaklık %100."}"#
            )
            .actions,
            vec![AssistantAction::BrightnessSet {
                level: Some(100),
                delta: None
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"brightness_set","params":{"delta":"-25"},"reply":"Parlaklık kısıldı."}"#
            )
            .actions,
            vec![AssistantAction::BrightnessSet {
                level: None,
                delta: Some(-25)
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"wifi_set","params":{"enabled":false},"reply":"Wi-Fi kapatıldı."}"#
            )
            .actions,
            vec![AssistantAction::WifiSet {
                enabled: Some(false)
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"bluetooth_set","params":{"enabled":null},"reply":"Bluetooth değişti."}"#
            )
            .actions,
            vec![AssistantAction::BluetoothSet { enabled: None }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"night_light_set","params":{"enabled":"evet"},"reply":"Gece ışığı açıldı."}"#
            )
            .actions,
            vec![AssistantAction::NightLightSet {
                enabled: Some(true)
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"focus_mode_set","params":{"enabled":true},"reply":"Odak açıldı."}"#
            )
            .actions,
            vec![AssistantAction::FocusModeSet {
                enabled: Some(true)
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"power_mode_set","params":{"mode":"tasarruf"},"reply":"Pil modu."}"#
            )
            .actions,
            vec![AssistantAction::PowerModeSet {
                mode: PowerMode::Battery
            }]
        );
        assert_eq!(
            parse_assistant_response(
                r#"{"action":"power_mode_set","params":{"mode":"Performans"},"reply":"Performans."}"#
            )
            .actions,
            vec![AssistantAction::PowerModeSet {
                mode: PowerMode::Performance
            }]
        );
        for alias in ["controls", "Kontroller", "Kontrol Merkezi", "denetim merkezi"] {
            let raw = format!(
                r#"{{"action":"tab_open","params":{{"tab":"{alias}"}},"reply":"Kontroller açıldı."}}"#
            );
            assert_eq!(
                parse_assistant_response(&raw).actions,
                vec![AssistantAction::TabOpen {
                    tab: AssistantTabTarget::Controls
                }],
                "failed controls alias: {alias}"
            );
        }
    }

    #[test]
    fn provider_credential_keys_are_unique_and_produce_isolated_targets() {
        let mut seen = std::collections::HashSet::new();
        for preset in AssistantProviderPreset::ALL {
            let key = preset.credential_key();
            assert!(!key.is_empty());
            assert!(
                seen.insert(key),
                "duplicate credential_key detected: {key}"
            );
            let target = preset.credential_target_name();
            assert_eq!(target, format!("VeilX_Assistant_provider_{key}"));
        }
        assert_eq!(seen.len(), AssistantProviderPreset::ALL.len());
    }

    #[test]
    fn provider_states_isolate_models_and_endpoints_and_roundtrip_toml() {
        let mut cfg = AssistantConfig::default();
        cfg.save_provider_state(
            AssistantProviderPreset::Groq,
            "https://api.groq.com/openai/v1/",
            "openai/gpt-oss-20b",
        );
        cfg.save_provider_state(
            AssistantProviderPreset::Gemini,
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "gemini-3.1-flash-lite",
        );
        cfg.sanitize();

        let groq_state = cfg.provider_state_for(AssistantProviderPreset::Groq);
        assert_eq!(groq_state.model, "openai/gpt-oss-20b");
        assert_eq!(groq_state.endpoint, "https://api.groq.com/openai/v1");

        let gemini_state = cfg.provider_state_for(AssistantProviderPreset::Gemini);
        assert_eq!(gemini_state.model, "gemini-3.1-flash-lite");
        assert_eq!(
            gemini_state.endpoint,
            "https://generativelanguage.googleapis.com/v1beta/openai"
        );

        let untouched_openai = cfg.provider_state_for(AssistantProviderPreset::OpenAi);
        assert_eq!(untouched_openai.model, "");
        assert_eq!(untouched_openai.endpoint, "https://api.openai.com/v1");

        let serialized = toml::to_string(&cfg).unwrap_or_default();
        let reloaded: AssistantConfig = toml::from_str(&serialized).unwrap_or_default();
        assert_eq!(
            reloaded.provider_state_for(AssistantProviderPreset::Groq),
            groq_state
        );
        assert_eq!(
            reloaded.provider_state_for(AssistantProviderPreset::Gemini),
            gemini_state
        );
    }

    #[test]
    fn parses_paket2_audio_quick_link_and_notification_actions() {
        let open_ql = parse_assistant_response(
            r#"{"action":"open_quick_link","params":{"name":"Spotify"},"reply":"Açılıyor."}"#,
        );
        assert_eq!(
            open_ql.primary_action(),
            &AssistantAction::OpenQuickLink {
                name: "Spotify".to_owned()
            }
        );

        let add_ql = parse_assistant_response(
            r#"{"action":"add_quick_link","params":{"title":"GitHub","url":"https://github.com"},"reply":"Eklendi."}"#,
        );
        assert_eq!(
            add_ql.primary_action(),
            &AssistantAction::AddQuickLink {
                title: "GitHub".to_owned(),
                url: "https://github.com".to_owned()
            }
        );

        let push_n = parse_assistant_response(
            r#"{"action":"push_notification","params":{"title":"Görev","body":"Tamamlandı","category":"system"},"reply":"Bildirildi."}"#,
        );
        assert_eq!(
            push_n.primary_action(),
            &AssistantAction::PushNotification {
                title: "Görev".to_owned(),
                body: "Tamamlandı".to_owned(),
                category: NotificationCategory::System,
            }
        );

        let clear_n = parse_assistant_response(
            r#"{"action":"clear_notifications","params":{},"reply":"Temizlendi."}"#,
        );
        assert_eq!(clear_n.primary_action(), &AssistantAction::ClearNotifications);

        let switch_audio = parse_assistant_response(
            r#"{"action":"switch_audio_device","params":{"kind":"speaker","device_name":"Realtek"},"reply":"Değiştirildi."}"#,
        );
        assert_eq!(
            switch_audio.primary_action(),
            &AssistantAction::SwitchAudioDevice {
                kind: AudioDeviceKind::Speaker,
                device_name: "Realtek".to_owned(),
            }
        );

        let mic_alias = parse_assistant_response(
            r#"{"action":"set_mic_mute","params":{"muted":true},"reply":"Susturuldu."}"#,
        );
        assert_eq!(
            mic_alias.primary_action(),
            &AssistantAction::MicMute { muted: Some(true) }
        );

        for (tab_str, expected) in [
            ("audio", AssistantTabTarget::Audio),
            ("ses merkezi", AssistantTabTarget::Audio),
            ("quick_links", AssistantTabTarget::QuickLinks),
            ("hizli baglantilar", AssistantTabTarget::QuickLinks),
            ("notifications", AssistantTabTarget::Notifications),
            ("bildirimler", AssistantTabTarget::Notifications),
        ] {
            let cmd = parse_assistant_response(&format!(
                r#"{{"action":"tab_open","params":{{"tab":"{tab_str}"}},"reply":"Tamam."}}"#
            ));
            assert_eq!(cmd.primary_action(), &AssistantAction::TabOpen { tab: expected });
        }
    }
}
