use std::path::Path;

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::assistant::AssistantConfig;
use crate::error::CoreError;
use crate::monitor::MonitorPreference;
use crate::state::ActiveTab;
use crate::widgets::{
    default_widget_slot_configs, WidgetKind, WidgetSlotConfig, WIDGET_SLOT_COUNT,
};

/// Default openWakeWord trigger threshold for the voice assistant.
pub const DEFAULT_VOICE_WAKEWORD_THRESHOLD: f32 = 0.70;
/// Default CAM++ speaker verification threshold for the voice assistant.
pub const DEFAULT_VOICE_SPEAKER_THRESHOLD: f32 = 0.52;
/// Default OpenAI-compatible cloud STT base URL.
pub const DEFAULT_VOICE_STT_BASE_URL: &str = "https://api.groq.com/openai/v1";
/// Default cloud STT model identifier.
pub const DEFAULT_VOICE_STT_MODEL: &str = "whisper-large-v3-turbo";

fn default_voice_wakeword_threshold() -> f32 {
    DEFAULT_VOICE_WAKEWORD_THRESHOLD
}

fn default_voice_speaker_threshold() -> f32 {
    DEFAULT_VOICE_SPEAKER_THRESHOLD
}

fn default_voice_stt_base_url() -> String {
    DEFAULT_VOICE_STT_BASE_URL.to_owned()
}

fn default_voice_stt_model() -> String {
    DEFAULT_VOICE_STT_MODEL.to_owned()
}

/// Speech-to-Text (STT) credential and backend routing strategy for voice commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttMode {
    /// Automatically reuses the active Assistant's saved OpenAI or Groq API key when available;
    /// falls back to the dedicated cloud STT key if present.
    #[default]
    AutoFromAssistant,
    /// Uses a dedicated cloud STT provider (`Groq` or `OpenAI`) and its own saved key.
    DedicatedCloud,
    /// Reserved for upcoming Phase 3A offline on-device Whisper speech recognition.
    LocalWhisper,
}

impl SttMode {
    /// Converts this mode to a stable UI index (`0=AutoFromAssistant, 1=DedicatedCloud, 2=LocalWhisper`).
    pub const fn to_index(self) -> i32 {
        match self {
            Self::AutoFromAssistant => 0,
            Self::DedicatedCloud => 1,
            Self::LocalWhisper => 2,
        }
    }

    /// Converts a UI index back into [`SttMode`], defaulting to [`SttMode::AutoFromAssistant`].
    pub const fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::DedicatedCloud,
            2 => Self::LocalWhisper,
            _ => Self::AutoFromAssistant,
        }
    }
}

/// Cloud Whisper provider preset used under [`SttMode::DedicatedCloud`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DedicatedSttProvider {
    #[default]
    Groq,
    OpenAi,
}

impl DedicatedSttProvider {
    /// Default OpenAI-compatible transcription API base URL for this STT provider.
    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::Groq => "https://api.groq.com/openai/v1",
            Self::OpenAi => "https://api.openai.com/v1",
        }
    }

    /// Default Whisper model ID for this STT provider.
    pub const fn default_model(self) -> &'static str {
        match self {
            Self::Groq => "whisper-large-v3-turbo",
            Self::OpenAi => "whisper-1",
        }
    }

    /// Converts provider to UI pill index (`0 = Groq`, `1 = OpenAI`).
    pub const fn to_index(self) -> i32 {
        match self {
            Self::Groq => 0,
            Self::OpenAi => 1,
        }
    }

    /// Converts UI pill index back into [`DedicatedSttProvider`].
    pub const fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::OpenAi,
            _ => Self::Groq,
        }
    }

    /// Infers the closest dedicated STT provider from a legacy `stt_base_url`.
    pub fn infer_from_url(url: &str) -> Self {
        if url.trim().to_ascii_lowercase().contains("api.openai.com") {
            Self::OpenAi
        } else {
            Self::Groq
        }
    }
}

/// Default idle timeout (seconds) before shutting down the local `whisper-server.exe` process
/// to reclaim 100% of its RAM and CPU (5 minutes).
pub const DEFAULT_LOCAL_WHISPER_IDLE_TIMEOUT_SECS: u64 = 300;
/// Minimum allowed idle timeout (30 seconds).
pub const MIN_LOCAL_WHISPER_IDLE_TIMEOUT_SECS: u64 = 30;
/// Maximum allowed idle timeout (60 minutes).
pub const MAX_LOCAL_WHISPER_IDLE_TIMEOUT_SECS: u64 = 3_600;
/// Default transcription language passed to `whisper-server.exe`.
pub const DEFAULT_LOCAL_WHISPER_LANGUAGE: &str = "tr";

const fn default_local_whisper_idle_timeout_secs() -> u64 {
    DEFAULT_LOCAL_WHISPER_IDLE_TIMEOUT_SECS
}

fn default_local_whisper_language() -> String {
    DEFAULT_LOCAL_WHISPER_LANGUAGE.to_owned()
}

/// Quantized GGML Whisper model selectable for offline CPU-only speech-to-text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalWhisperModel {
    /// `ggml-small-q5_1.bin` (~190 MB) — fast, accurate, low RAM.
    #[default]
    SmallQ5,
    /// `ggml-large-v3-turbo-q5_0.bin` (~574 MB) — higher accuracy, larger download.
    LargeV3TurboQ5,
}

impl LocalWhisperModel {
    /// Exact GGML model filename stored under `%LOCALAPPDATA%\VeilX\models\stt\`.
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::SmallQ5 => "ggml-small-q5_1.bin",
            Self::LargeV3TurboQ5 => "ggml-large-v3-turbo-q5_0.bin",
        }
    }

    /// Official Hugging Face `ggerganov/whisper.cpp` direct download URL.
    pub const fn download_url(self) -> &'static str {
        match self {
            Self::SmallQ5 => {
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin"
            }
            Self::LargeV3TurboQ5 => {
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin"
            }
        }
    }

    /// Verified SHA-256 digest (lowercase hex) of the official GGML model file.
    pub const fn sha256(self) -> &'static str {
        match self {
            Self::SmallQ5 => "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
            Self::LargeV3TurboQ5 => {
                "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2"
            }
        }
    }

    /// Exact byte size of the official GGML model file.
    pub const fn expected_bytes(self) -> u64 {
        match self {
            Self::SmallQ5 => 190_085_487,
            Self::LargeV3TurboQ5 => 574_041_195,
        }
    }

    /// Approximate human-readable size in MB for UI labels.
    pub const fn approx_size_mb(self) -> u32 {
        match self {
            Self::SmallQ5 => 190,
            Self::LargeV3TurboQ5 => 574,
        }
    }

    /// Plain Turkish label shown in Settings UI.
    pub const fn label_tr(self) -> &'static str {
        match self {
            Self::SmallQ5 => "Hızlı (~190 MB)",
            Self::LargeV3TurboQ5 => "Yüksek Doğruluk (~574 MB)",
        }
    }

    /// Converts model selection to UI index (`0 = SmallQ5`, `1 = LargeV3TurboQ5`).
    pub const fn to_index(self) -> i32 {
        match self {
            Self::SmallQ5 => 0,
            Self::LargeV3TurboQ5 => 1,
        }
    }

    /// Converts UI index back to [`LocalWhisperModel`].
    pub const fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::LargeV3TurboQ5,
            _ => Self::SmallQ5,
        }
    }
}

/// Persistent settings for on-device offline CPU-only Whisper STT (`[voice.local_whisper]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalWhisperConfig {
    /// Selected GGML quantized model (default `SmallQ5` — `ggml-small-q5_1.bin`).
    #[serde(default)]
    pub model: LocalWhisperModel,
    /// Seconds of inactivity after which `whisper-server.exe` is shut down (default `300`).
    #[serde(default = "default_local_whisper_idle_timeout_secs")]
    pub idle_timeout_secs: u64,
    /// ISO-639-1 language code passed to `whisper-server.exe -l` (default `"tr"`).
    #[serde(default = "default_local_whisper_language")]
    pub language: String,
}

impl Default for LocalWhisperConfig {
    fn default() -> Self {
        Self {
            model: LocalWhisperModel::SmallQ5,
            idle_timeout_secs: DEFAULT_LOCAL_WHISPER_IDLE_TIMEOUT_SECS,
            language: default_local_whisper_language(),
        }
    }
}

impl LocalWhisperConfig {
    /// Clamps `idle_timeout_secs` and normalizes `language`.
    pub fn sanitize(&mut self) {
        self.idle_timeout_secs = self.idle_timeout_secs.clamp(
            MIN_LOCAL_WHISPER_IDLE_TIMEOUT_SECS,
            MAX_LOCAL_WHISPER_IDLE_TIMEOUT_SECS,
        );
        self.language = self.language.trim().to_ascii_lowercase();
        if self.language.is_empty() || self.language.len() > 12 {
            self.language = default_local_whisper_language();
        }
    }
}

/// Persistent settings for the optional local/cloud voice assistant (`[voice]` in `config.toml`).
///
/// The STT API key is intentionally NOT stored here — it lives exclusively in Windows Credential
/// Manager under `VeilX_Voice_SttApiKey`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceSettingsConfig {
    /// Master switch. When `false`, `VoiceEngine` is never started (0% idle CPU, mic closed).
    pub enabled: bool,
    /// openWakeWord detection probability threshold (`0.05..=0.99`, default `0.70`).
    #[serde(default = "default_voice_wakeword_threshold")]
    pub wakeword_threshold: f32,
    /// Optional 3D-Speaker CAM++ speaker verification lock ("Sadece Benim Sesim (Beta)").
    pub speaker_lock_enabled: bool,
    /// Cosine similarity threshold for speaker verification (`0.10..=0.95`, default `0.52`).
    #[serde(default = "default_voice_speaker_threshold")]
    pub speaker_threshold: f32,
    /// Speech-to-Text routing strategy (`auto_from_assistant`, `dedicated_cloud`, `local_whisper`).
    #[serde(default)]
    pub stt_mode: SttMode,
    /// Dedicated cloud STT provider (`groq` or `open_ai`) when not reusing the Assistant's key.
    #[serde(default)]
    pub stt_provider: DedicatedSttProvider,
    /// On-device offline CPU-only Whisper STT settings.
    #[serde(default)]
    pub local_whisper: LocalWhisperConfig,
    /// OpenAI/Groq-compatible cloud STT base URL.
    #[serde(default = "default_voice_stt_base_url")]
    pub stt_base_url: String,
    /// Cloud STT model identifier.
    #[serde(default = "default_voice_stt_model")]
    pub stt_model: String,
    /// Optional override URL for downloading `hey_veil.onnx` (empty = default release URL).
    #[serde(default)]
    pub hey_veil_model_url: String,
    /// Standard `RegisterHotKey` (`Alt+Shift+V`) shortcut to listen/cancel without wake word (default `true`).
    #[serde(default = "default_true")]
    pub voice_hotkey_enabled: bool,
    /// Enable Copilot key (`Win+Shift+F23`) as voice trigger (default `false`).
    #[serde(default)]
    pub copilot_key_enabled: bool,
    /// Allow `WH_KEYBOARD_LL` hook ONLY when Windows already holds `Win+Shift+F23` to suppress
    /// Windows Copilot (default `false`; physically unhooked in fullscreen/games).
    #[serde(default)]
    pub copilot_key_suppress_hook: bool,
}

impl Default for VoiceSettingsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            wakeword_threshold: DEFAULT_VOICE_WAKEWORD_THRESHOLD,
            speaker_lock_enabled: false,
            speaker_threshold: DEFAULT_VOICE_SPEAKER_THRESHOLD,
            stt_mode: SttMode::AutoFromAssistant,
            stt_provider: DedicatedSttProvider::Groq,
            local_whisper: LocalWhisperConfig::default(),
            stt_base_url: default_voice_stt_base_url(),
            stt_model: default_voice_stt_model(),
            hey_veil_model_url: String::new(),
            voice_hotkey_enabled: true,
            copilot_key_enabled: false,
            copilot_key_suppress_hook: false,
        }
    }
}

impl VoiceSettingsConfig {
    /// Clamps numeric thresholds and normalizes URL/model fields to safe defaults.
    pub fn sanitize(&mut self) {
        self.wakeword_threshold = if self.wakeword_threshold.is_finite() {
            self.wakeword_threshold.clamp(0.05, 0.99)
        } else {
            DEFAULT_VOICE_WAKEWORD_THRESHOLD
        };
        self.speaker_threshold = if self.speaker_threshold.is_finite() {
            self.speaker_threshold.clamp(0.10, 0.95)
        } else {
            DEFAULT_VOICE_SPEAKER_THRESHOLD
        };
        self.stt_base_url = self.stt_base_url.trim().to_owned();
        if self.stt_base_url.is_empty() {
            self.stt_base_url = default_voice_stt_base_url();
        }
        self.stt_model = self.stt_model.trim().to_owned();
        if self.stt_model.is_empty() {
            self.stt_model = default_voice_stt_model();
        }
        self.hey_veil_model_url = self.hey_veil_model_url.trim().to_owned();
        self.local_whisper.sanitize();
    }
}

/// Default global shortcut for toggling microphone mute.
pub const DEFAULT_MIC_MUTE_HOTKEY: &str = "Alt+Shift+M";
/// Default Liquid Glass transparency percentage (`0` = darkest smoked glass, `100` = clearest glass).
pub const DEFAULT_LIQUID_TRANSPARENCY: u8 = 60;
/// Maximum Liquid Glass transparency percentage.
pub const MAX_LIQUID_TRANSPARENCY: u8 = 100;

const fn default_liquid_transparency() -> u8 {
    DEFAULT_LIQUID_TRANSPARENCY
}

/// Modifier flags parsed from a `MOD+...+KEY` global shortcut string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HotkeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

impl HotkeyModifiers {
    /// Returns `true` when no modifier keys are enabled.
    pub const fn is_empty(&self) -> bool {
        !self.ctrl && !self.alt && !self.shift && !self.win
    }
}

/// OS-independent parsed representation of a global shortcut (e.g. `"Alt+Shift+M"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeySpec {
    pub modifiers: HotkeyModifiers,
    /// Normalized key token (`"A"`..=`"Z"`, `"0"`..=`"9"`, or `"F1"`..=`"F24"`).
    pub key: String,
}

impl HotkeySpec {
    /// Parses a `MOD+...+KEY` hotkey string such as `"Alt+Shift+M"`, `"Ctrl+Shift+M"`,
    /// `"Ctrl+Alt+M"`, or `"Win+Alt+M"`.
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CoreError::ConfigFormat("empty hotkey string".to_owned()));
        }

        let mut modifiers = HotkeyModifiers::default();
        let mut key: Option<String> = None;

        for segment in trimmed.split('+') {
            let token = segment.trim();
            if token.is_empty() {
                return Err(CoreError::ConfigFormat(format!(
                    "invalid empty segment in hotkey `{raw}`"
                )));
            }

            let upper = token.to_ascii_uppercase();
            match upper.as_str() {
                "CTRL" | "CONTROL" => {
                    if modifiers.ctrl {
                        return Err(CoreError::ConfigFormat(format!(
                            "duplicate Ctrl modifier in hotkey `{raw}`"
                        )));
                    }
                    modifiers.ctrl = true;
                }
                "ALT" => {
                    if modifiers.alt {
                        return Err(CoreError::ConfigFormat(format!(
                            "duplicate Alt modifier in hotkey `{raw}`"
                        )));
                    }
                    modifiers.alt = true;
                }
                "SHIFT" => {
                    if modifiers.shift {
                        return Err(CoreError::ConfigFormat(format!(
                            "duplicate Shift modifier in hotkey `{raw}`"
                        )));
                    }
                    modifiers.shift = true;
                }
                "WIN" | "SUPER" | "META" => {
                    if modifiers.win {
                        return Err(CoreError::ConfigFormat(format!(
                            "duplicate Win modifier in hotkey `{raw}`"
                        )));
                    }
                    modifiers.win = true;
                }
                _ => {
                    if key.is_some() {
                        return Err(CoreError::ConfigFormat(format!(
                            "multiple key tokens in hotkey `{raw}`"
                        )));
                    }
                    let normalized = normalize_key_token(&upper).ok_or_else(|| {
                        CoreError::ConfigFormat(format!(
                            "unsupported key token `{token}` in hotkey `{raw}`"
                        ))
                    })?;
                    key = Some(normalized);
                }
            }
        }

        if modifiers.is_empty() {
            return Err(CoreError::ConfigFormat(format!(
                "hotkey `{raw}` must include at least one modifier (Ctrl, Alt, Shift, Win)"
            )));
        }

        let Some(key) = key else {
            return Err(CoreError::ConfigFormat(format!(
                "hotkey `{raw}` is missing a trigger key"
            )));
        };

        Ok(Self { modifiers, key })
    }

    /// Formats the shortcut into a canonical human-readable label (e.g. `"Alt+Shift+M"`).
    pub fn label(&self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if self.modifiers.ctrl {
            parts.push("Ctrl");
        }
        if self.modifiers.win {
            parts.push("Win");
        }
        if self.modifiers.alt {
            parts.push("Alt");
        }
        if self.modifiers.shift {
            parts.push("Shift");
        }
        parts.push(&self.key);
        parts.join("+")
    }

    /// Maps the normalized key token to its standard virtual-key code (`A`–`Z`, `0`–`9`, `F1`–`F24`).
    pub fn virtual_key_code(&self) -> Option<u32> {
        let bytes = self.key.as_bytes();
        if bytes.len() == 1 && (bytes[0].is_ascii_uppercase() || bytes[0].is_ascii_digit()) {
            return Some(u32::from(bytes[0]));
        }
        if let Some(rest) = self.key.strip_prefix('F') {
            if let Ok(num) = rest.parse::<u32>() {
                if (1..=24).contains(&num) {
                    return Some(0x6F + num); // VK_F1 = 0x70 .. VK_F24 = 0x87
                }
            }
        }
        None
    }
}

fn normalize_key_token(upper: &str) -> Option<String> {
    let bytes = upper.as_bytes();
    if bytes.len() == 1 && (bytes[0].is_ascii_uppercase() || bytes[0].is_ascii_digit()) {
        return Some(upper.to_owned());
    }
    if let Some(rest) = upper.strip_prefix('F') {
        if let Ok(num) = rest.parse::<u32>() {
            if (1..=24).contains(&num) {
                return Some(format!("F{num}"));
            }
        }
    }
    None
}

const fn default_true() -> bool {
    true
}

/// Default background opacity for island surfaces (`100%` pure opaque AMOLED black).
pub const DEFAULT_BG_OPACITY: f32 = 1.00;
/// Minimum allowed background opacity (`70%`).
pub const MIN_BG_OPACITY: f32 = 0.70;
/// Maximum allowed background opacity (`100%`).
pub const MAX_BG_OPACITY: f32 = 1.00;
/// Default visual top margin in logical pixels below the monitor top edge (`3 px`).
pub const DEFAULT_TOP_MARGIN_PX: u8 = 3;
/// Maximum allowed visual top margin in logical pixels (`16 px`).
pub const MAX_TOP_MARGIN_PX: u8 = 16;
/// Safe fallback hex color used when a custom accent color string is invalid.
pub const DEFAULT_CUSTOM_ACCENT_HEX: &str = "#FFFFFF";
/// Minimum allowed custom accent opacity (`35%`).
pub const MIN_ACCENT_ALPHA: f32 = 0.35;
/// Maximum allowed custom accent opacity (`100%`).
pub const MAX_ACCENT_ALPHA: f32 = 1.00;
/// Default custom accent opacity (`100%`).
pub const DEFAULT_ACCENT_ALPHA: f32 = 1.00;
/// Default city name used for Open-Meteo weather lookups when `weather_city` is unset or empty.
pub const DEFAULT_WEATHER_CITY: &str = "Istanbul";

const fn default_bg_opacity() -> f32 {
    DEFAULT_BG_OPACITY
}

const fn default_top_margin_px() -> u8 {
    DEFAULT_TOP_MARGIN_PX
}

const fn default_accent_alpha() -> f32 {
    DEFAULT_ACCENT_ALPHA
}

fn default_weather_city() -> String {
    DEFAULT_WEATHER_CITY.to_owned()
}

/// Parses a `#RRGGBB` (or `RRGGBB`) ASCII hex color string into an `[R, G, B]` triple.
pub fn parse_hex_rgb(raw: &str) -> Option<[u8; 3]> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

/// Formats an `[R, G, B]` triple into canonical uppercase `#RRGGBB`.
pub fn format_hex_rgb(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// Validates and canonicalizes a `#RRGGBB` (or `RRGGBB`) hex string into uppercase `#RRGGBB`.
pub fn normalize_hex_color(raw: &str) -> Option<String> {
    let rgb = parse_hex_rgb(raw)?;
    Some(format_hex_rgb(rgb))
}

/// Converts HSV (`h_deg` in `0.0..360.0`, `s` and `v` in `0.0..=1.0`) to 8-bit `[R, G, B]`.
pub fn hsv_to_rgb(h_deg: f32, s: f32, v: f32) -> [u8; 3] {
    let s = if s.is_finite() { s.clamp(0.0, 1.0) } else { 0.0 };
    let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 1.0 };
    let h = if h_deg.is_finite() {
        h_deg.rem_euclid(360.0)
    } else {
        0.0
    };

    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;

    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };

    [
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

/// Converts 8-bit `[R, G, B]` to HSV `(h_deg in 0.0..360.0, s in 0.0..=1.0, v in 0.0..=1.0)`.
pub fn rgb_to_hsv(rgb: [u8; 3]) -> (f32, f32, f32) {
    let r = f32::from(rgb[0]) / 255.0;
    let g = f32::from(rgb[1]) / 255.0;
    let b = f32::from(rgb[2]) / 255.0;

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let h = if delta <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() <= 1e-6 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };

    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), max.clamp(0.0, 1.0))
}

/// Surface background palette preset applied across the island and external Settings window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceTheme {
    #[default]
    Black,
    Graphite,
    Rose,
    Lavender,
    Peach,
    Sakura,
    Liquid,
}

/// Deserializes [`SurfaceTheme`] safely, falling back to [`SurfaceTheme::Black`] for unknown
/// values instead of failing `config.toml` parsing.
fn deserialize_surface_theme<'de, D>(deserializer: D) -> Result<SurfaceTheme, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    Ok(match raw.trim().to_ascii_lowercase().as_str() {
        "graphite" => SurfaceTheme::Graphite,
        "rose" => SurfaceTheme::Rose,
        "lavender" => SurfaceTheme::Lavender,
        "peach" => SurfaceTheme::Peach,
        "sakura" => SurfaceTheme::Sakura,
        "liquid" => SurfaceTheme::Liquid,
        _ => SurfaceTheme::Black,
    })
}

/// Resolved RGB/RGBA palette derived from [`SurfaceTheme`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfacePalette {
    pub bg_rgb: [u8; 3],
    pub card_rgb: [u8; 3],
    pub border_rgba: [u8; 4],
    pub accent_rgb: [u8; 3],
}

impl SurfaceTheme {
    /// Returns `true` when this surface uses the dedicated DirectComposition Liquid Glass backdrop.
    pub const fn is_liquid(&self) -> bool {
        matches!(self, Self::Liquid)
    }

    /// Returns the pure RGB/RGBA surface, card, hairline border, and accent palette for this theme.
    pub const fn palette(&self) -> SurfacePalette {
        match self {
            Self::Black => SurfacePalette {
                bg_rgb: [0x00, 0x00, 0x00],
                card_rgb: [0x0E, 0x0E, 0x11],
                border_rgba: [0xFF, 0xFF, 0xFF, 0x12],
                accent_rgb: [0xFF, 0xFF, 0xFF],
            },
            Self::Graphite => SurfacePalette {
                bg_rgb: [0x1C, 0x1C, 0x1E],
                card_rgb: [0x26, 0x26, 0x29],
                border_rgba: [0xFF, 0xFF, 0xFF, 0x16],
                accent_rgb: [0xD4, 0xD4, 0xD8],
            },
            Self::Rose => SurfacePalette {
                bg_rgb: [0x3A, 0x17, 0x2B],
                card_rgb: [0x47, 0x1E, 0x35],
                border_rgba: [0xFF, 0xFF, 0xFF, 0x16],
                accent_rgb: [0xF9, 0xA8, 0xD4],
            },
            Self::Lavender => SurfacePalette {
                bg_rgb: [0x27, 0x1D, 0x40],
                card_rgb: [0x32, 0x26, 0x50],
                border_rgba: [0xFF, 0xFF, 0xFF, 0x16],
                accent_rgb: [0xC4, 0xB5, 0xFD],
            },
            Self::Peach => SurfacePalette {
                bg_rgb: [0x3A, 0x22, 0x1C],
                card_rgb: [0x47, 0x2B, 0x24],
                border_rgba: [0xFF, 0xFF, 0xFF, 0x16],
                accent_rgb: [0xFD, 0xBA, 0x74],
            },
            Self::Sakura => SurfacePalette {
                bg_rgb: [0x2C, 0x15, 0x22],
                card_rgb: [0x38, 0x1C, 0x2C],
                border_rgba: [0xFF, 0xFF, 0xFF, 0x16],
                accent_rgb: [0xFB, 0xCF, 0xE8],
            },
            Self::Liquid => SurfacePalette {
                bg_rgb: [0x11, 0x12, 0x16],
                card_rgb: [0x1C, 0x1E, 0x26],
                border_rgba: [0xFF, 0xFF, 0xFF, 0x28],
                accent_rgb: [0xFF, 0xFF, 0xFF],
            },
        }
    }
}

/// Island shape preset (`notch` flush with top edge or floating `rounded` pill).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CornerStyle {
    #[default]
    #[serde(alias = "standard")]
    Notch,
    #[serde(alias = "sharp")]
    Rounded,
}

/// Island outer hairline border intensity (locked to `Subtle` in `sanitize`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BorderStyle {
    Off,
    #[default]
    Subtle,
    Strong,
}

/// Accent color source for island controls, equalizer, and indicators.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AccentMode {
    Monochrome,
    #[default]
    AlbumArt,
    Custom {
        hex: String,
        #[serde(default = "default_accent_alpha")]
        alpha: f32,
    },
}

/// Content displayed inside the compact `Collapsed` (idle) island pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleDisplayMode {
    #[default]
    Minimal,
    Clock,
    Weather,
    ClockAndWeather,
    Eyes,
}

impl IdleDisplayMode {
    /// Returns `true` when the idle pill displays live weather data.
    pub const fn shows_weather(self) -> bool {
        matches!(self, Self::Weather | Self::ClockAndWeather)
    }

    /// Returns `true` when the idle pill displays the local `HH:MM` clock.
    pub const fn shows_clock(self) -> bool {
        matches!(self, Self::Clock | Self::ClockAndWeather)
    }

    /// Returns `true` when the idle pill displays the VeilX Eyes expression.
    pub const fn shows_eyes(self) -> bool {
        matches!(self, Self::Eyes)
    }

    /// Returns `true` when the idle pill requires the wider `164px` layout.
    pub const fn uses_wide_collapsed(self) -> bool {
        matches!(self, Self::ClockAndWeather)
    }
}

/// Resting expression style rendered by the VeilX Eye System when idle (`IdleDisplayMode::Eyes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EyeStyle {
    /// Full rounded vertical oval eyes.
    #[default]
    Round,
    /// Gently inward-slanted focused upper lids.
    Focused,
    /// Upward-curved smiling crescent eyes.
    Happy,
}

impl EyeStyle {
    /// Maps this eye style to its stable UI index (`0=Round, 1=Focused, 2=Happy`).
    pub const fn to_index(self) -> i32 {
        match self {
            Self::Round => 0,
            Self::Focused => 1,
            Self::Happy => 2,
        }
    }

    /// Maps a UI index (`0..=2`) back into an [`EyeStyle`], defaulting to [`EyeStyle::Round`].
    pub const fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Focused,
            2 => Self::Happy,
            _ => Self::Round,
        }
    }
}

/// Live UI mood state for the VeilX Eye System across idle and active assistant states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EyeMood {
    /// Static white (`#FFFFFF`) eyes in the user's configured [`EyeStyle`] (0 FPS idle).
    #[default]
    Idle,
    /// Wake word detected / listening (`#A855F7` soft neon purple, alert breathing pulse).
    Listening,
    /// STT transcription or LLM processing (`#38BDF8` cool blue, focused horizontal gaze).
    Thinking,
    /// Command succeeded / answer ready (`#22C55E` green, happy smile -> blends to `Idle` after 2s).
    Success,
    /// Rejected or error (`#EF4444` red, brief squint/shake -> returns to `Idle`).
    Error,
}

impl EyeMood {
    /// Returns `true` when an active assistant/voice animation mood is running.
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::Idle)
    }

    /// Maps this mood to its stable UI index (`0=Idle, 1=Listening, 2=Thinking, 3=Success, 4=Error`).
    pub const fn to_index(self) -> i32 {
        match self {
            Self::Idle => 0,
            Self::Listening => 1,
            Self::Thinking => 2,
            Self::Success => 3,
            Self::Error => 4,
        }
    }

    /// Maps a UI index (`0..=4`) back into an [`EyeMood`], defaulting to [`EyeMood::Idle`].
    pub const fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Listening,
            2 => Self::Thinking,
            3 => Self::Success,
            4 => Self::Error,
            _ => Self::Idle,
        }
    }

    /// Returns the canonical RGB accent color for this mood.
    pub const fn rgb(self) -> [u8; 3] {
        match self {
            Self::Idle => [0xFF, 0xFF, 0xFF],
            Self::Listening => [0xA8, 0x55, 0xF7],
            Self::Thinking => [0x38, 0xBD, 0xF8],
            Self::Success => [0x22, 0xC5, 0x5E],
            Self::Error => [0xEF, 0x44, 0x44],
        }
    }
}

/// Font family preset applied to the `Collapsed` idle clock and temperature readout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleFontStyle {
    #[default]
    Modern,
    Mono,
    Geometric,
}

impl IdleFontStyle {
    /// Returns the Windows font family name for this preset.
    pub const fn font_family(self) -> &'static str {
        match self {
            Self::Modern => "Segoe UI Variable Display",
            Self::Mono => "Cascadia Mono",
            Self::Geometric => "Bahnschrift",
        }
    }
}

/// Simplified monochrome weather icon category mapped from WMO weather codes
/// (plus optional Open-Meteo `is_day` and `wind_speed_10m` context).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeatherKind {
    Clear,
    PartlyCloudy,
    Cloudy,
    Rain,
    Snow,
    Storm,
    ClearNight,
    Drizzle,
    Fog,
    Wind,
}

impl WeatherKind {
    /// Returns a concise Turkish condition label for the Weather widget.
    pub const fn label_tr(self) -> &'static str {
        match self {
            Self::Clear | Self::ClearNight => "Açık",
            Self::PartlyCloudy => "Az Bulutlu",
            Self::Cloudy => "Bulutlu",
            Self::Drizzle => "Çiseleme",
            Self::Rain => "Yağmurlu",
            Self::Snow => "Karlı",
            Self::Storm => "Fırtınalı",
            Self::Fog => "Sisli",
            Self::Wind => "Rüzgarlı",
        }
    }
}

/// Latest weather observation published to the UI for the `Collapsed` pill and Weather widget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeatherSnapshot {
    pub temp_c: i8,
    pub kind: WeatherKind,
    pub city: String,
    #[serde(default)]
    pub high_c: Option<i8>,
    #[serde(default)]
    pub low_c: Option<i8>,
}

/// A geocoded city/country candidate returned by global weather location search.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherLocationCandidate {
    pub name: String,
    #[serde(default)]
    pub admin1: Option<String>,
    pub country: String,
    pub country_code: String,
    pub lat: f64,
    pub lon: f64,
}

impl WeatherLocationCandidate {
    /// Formats a descriptive label such as `"Adana, TR"` or `"Paris, Ile-de-France, FR"`.
    pub fn display_label(&self) -> String {
        let code = self.country_code.trim();
        let region = self
            .admin1
            .as_deref()
            .map(str::trim)
            .filter(|adm| !adm.is_empty() && !adm.eq_ignore_ascii_case(self.name.trim()));
        match (region, code.is_empty()) {
            (Some(adm), false) => format!("{}, {adm}, {code}", self.name.trim()),
            (Some(adm), true) if !self.country.trim().is_empty() => {
                format!("{}, {adm}, {}", self.name.trim(), self.country.trim())
            }
            (Some(adm), true) => format!("{}, {adm}", self.name.trim()),
            (None, false) => format!("{}, {code}", self.name.trim()),
            (None, true) if !self.country.trim().is_empty() => {
                format!("{}, {}", self.name.trim(), self.country.trim())
            }
            (None, true) => self.name.trim().to_owned(),
        }
    }

    /// Formats a compact single-line label such as `"Adana · TR"` or `"Paris · Ile-de-France · FR"`.
    pub fn compact_label(&self) -> String {
        let code = self.country_code.trim();
        let region = self
            .admin1
            .as_deref()
            .map(str::trim)
            .filter(|adm| !adm.is_empty() && !adm.eq_ignore_ascii_case(self.name.trim()));
        match (region, code.is_empty()) {
            (Some(adm), false) => format!("{} · {adm} · {code}", self.name.trim()),
            (None, false) => format!("{} · {code}", self.name.trim()),
            (Some(adm), true) => format!("{} · {adm}", self.name.trim()),
            (None, true) if !self.country.trim().is_empty() => {
                format!("{} · {}", self.name.trim(), self.country.trim())
            }
            (None, true) => self.name.trim().to_owned(),
        }
    }
}

/// Maps a WMO weather interpretation code (`0..=99`, as returned by Open-Meteo) to [`WeatherKind`].
pub const fn map_wmo_code(code: u8) -> WeatherKind {
    match code {
        0 => WeatherKind::Clear,
        1 | 2 => WeatherKind::PartlyCloudy,
        3 => WeatherKind::Cloudy,
        45 | 48 => WeatherKind::Fog,
        51 | 53 | 55 | 56 | 57 => WeatherKind::Drizzle,
        61 | 63 | 65 | 66 | 67 | 80 | 81 | 82 => WeatherKind::Rain,
        71 | 73 | 75 | 77 | 85 | 86 => WeatherKind::Snow,
        95 | 96 | 99 => WeatherKind::Storm,
        _ => WeatherKind::Cloudy,
    }
}

/// Maps a WMO weather code together with optional Open-Meteo `is_day` and `wind_speed_10m` (km/h)
/// context to the most accurate [`WeatherKind`] icon variant.
pub fn map_wmo_code_with_context(
    code: u8,
    is_day: Option<bool>,
    wind_speed_kmh: Option<f64>,
) -> WeatherKind {
    if code == 0 && is_day == Some(false) {
        return WeatherKind::ClearNight;
    }
    let base = map_wmo_code(code);
    if matches!(
        base,
        WeatherKind::Clear | WeatherKind::PartlyCloudy | WeatherKind::Cloudy
    ) && wind_speed_kmh.is_some_and(|w| w.is_finite() && w >= 35.0)
    {
        return WeatherKind::Wind;
    }
    base
}

/// Maps master audio mute + percentage (`0..=100`) to Lucide volume icon level:
/// `0 = volume-x` (muted), `1 = volume-off` (`0%`), `2 = volume-1` (`1..=50%`), `3 = volume-2` (`51..=100%`).
pub const fn volume_icon_level(muted: bool, percent: u8) -> u8 {
    if muted {
        0
    } else if percent == 0 {
        1
    } else if percent <= 50 {
        2
    } else {
        3
    }
}

/// Maps screen brightness percentage (`0..=100`) to Lucide sun icon level:
/// `0 = sun-dim` (`0..=33%`), `1 = sun-medium` (`34..=66%`), `2 = sun` (`67..=100%`).
pub const fn brightness_icon_level(percent: u8) -> u8 {
    if percent <= 33 {
        0
    } else if percent <= 66 {
        1
    } else {
        2
    }
}

/// Maps Wi-Fi radio state + Windows `wlanSignalQuality` (`0..=100`) to Lucide Wi-Fi icon level:
/// `0 = wifi-off` (off/disconnected), `1 = wifi-zero` (`0..=20%`), `2 = wifi-low` (`21..=55%`),
/// `3 = wifi-high` (`56..=80%`), `4 = wifi` (`81..=100%`).
pub const fn wifi_signal_icon_level(wifi_enabled: bool, signal_quality: Option<u8>) -> u8 {
    if !wifi_enabled {
        return 0;
    }
    let Some(sig) = signal_quality else {
        return 0;
    };
    if sig <= 20 {
        1
    } else if sig <= 55 {
        2
    } else if sig <= 80 {
        3
    } else {
        4
    }
}

/// Live-configurable visual appearance settings for the Dynamic Island overlay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    /// Background surface opacity (`0.70..=1.00`, default `0.95`).
    #[serde(default = "default_bg_opacity")]
    pub bg_opacity: f32,
    /// Visual vertical offset from the top screen edge in logical pixels (`0..=16`, default `3`).
    #[serde(default = "default_top_margin_px")]
    pub top_margin_px: u8,
    /// Corner radius profile (`notch`, `rounded`).
    #[serde(default)]
    pub corner_style: CornerStyle,
    /// Surface theme preset (`black`, `graphite`, `rose`, `lavender`, `peach`, `sakura`, `liquid`).
    #[serde(default, deserialize_with = "deserialize_surface_theme")]
    pub surface: SurfaceTheme,
    /// Liquid Glass clarity percentage (`0` = darkest smoked glass, `100` = clearest glass; default `60`).
    #[serde(default = "default_liquid_transparency")]
    pub liquid_transparency: u8,
    /// Hairline glass border visibility (locked to `Subtle`).
    #[serde(default)]
    pub border_style: BorderStyle,
    /// Accent color strategy (`monochrome`, `album_art`, or `custom`).
    #[serde(default)]
    pub accent_mode: AccentMode,
    /// Content displayed while the island is in the idle `Collapsed` state.
    #[serde(default)]
    pub idle_display: IdleDisplayMode,
    /// Resting eye expression shown when `idle_display` is `IdleDisplayMode::Eyes`.
    #[serde(default)]
    pub eye_style: EyeStyle,
    /// Font style used for the idle `Collapsed` clock and temperature.
    #[serde(default)]
    pub idle_font: IdleFontStyle,
    /// City name queried against Open-Meteo Geocoding when weather display is active.
    #[serde(default = "default_weather_city")]
    pub weather_city: String,
    /// Optional country name or ISO code associated with the selected weather location.
    #[serde(default)]
    pub weather_country: String,
    /// Cached latitude for direct Open-Meteo Forecast queries (skips geocoding when present).
    #[serde(default)]
    pub weather_lat: Option<f64>,
    /// Cached longitude for direct Open-Meteo Forecast queries (skips geocoding when present).
    #[serde(default)]
    pub weather_lon: Option<f64>,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            bg_opacity: DEFAULT_BG_OPACITY,
            top_margin_px: DEFAULT_TOP_MARGIN_PX,
            corner_style: CornerStyle::Notch,
            surface: SurfaceTheme::Black,
            liquid_transparency: DEFAULT_LIQUID_TRANSPARENCY,
            border_style: BorderStyle::Subtle,
            accent_mode: AccentMode::AlbumArt,
            idle_display: IdleDisplayMode::Minimal,
            eye_style: EyeStyle::Round,
            idle_font: IdleFontStyle::Modern,
            weather_city: DEFAULT_WEATHER_CITY.to_owned(),
            weather_country: String::new(),
            weather_lat: None,
            weather_lon: None,
        }
    }
}

impl AppearanceConfig {
    /// Returns the effective top screen-edge margin in logical pixels.
    ///
    /// In `CornerStyle::Notch` mode the island attaches flush to the top screen edge (`0 px`),
    /// while `Rounded` honors the configured `top_margin_px`.
    pub const fn effective_top_margin_px(&self) -> u8 {
        match self.corner_style {
            CornerStyle::Notch => 0,
            CornerStyle::Rounded => self.top_margin_px,
        }
    }

    /// Returns the effective accent mode for rendering.
    ///
    /// While `SurfaceTheme::Liquid` is active, accent rendering is locked to
    /// `AccentMode::Monochrome` without mutating the user's saved `accent_mode`, so switching
    /// back to any solid surface automatically restores their previous `AlbumArt` or `Custom` choice.
    pub fn effective_accent_mode(&self) -> AccentMode {
        if self.surface.is_liquid() {
            AccentMode::Monochrome
        } else {
            self.accent_mode.clone()
        }
    }

    /// Locks opacity to pure opaque AMOLED black (`1.0`), locks border style to `Subtle`,
    /// clamps numeric fields to safe bounds, and normalizes custom hex colors, coordinates,
    /// and city names.
    pub fn sanitize(&mut self) {
        self.bg_opacity = MAX_BG_OPACITY;
        self.border_style = BorderStyle::Subtle;

        if self.top_margin_px > MAX_TOP_MARGIN_PX {
            self.top_margin_px = MAX_TOP_MARGIN_PX;
        }
        if self.liquid_transparency > MAX_LIQUID_TRANSPARENCY {
            self.liquid_transparency = MAX_LIQUID_TRANSPARENCY;
        }

        if let AccentMode::Custom {
            ref mut hex,
            ref mut alpha,
        } = self.accent_mode
        {
            match normalize_hex_color(hex) {
                Some(valid) => *hex = valid,
                None => *hex = DEFAULT_CUSTOM_ACCENT_HEX.to_owned(),
            }
            if !alpha.is_finite() {
                *alpha = DEFAULT_ACCENT_ALPHA;
            } else {
                *alpha = alpha.clamp(MIN_ACCENT_ALPHA, MAX_ACCENT_ALPHA);
            }
        }

        let trimmed_city = self.weather_city.trim();
        if trimmed_city.is_empty() {
            self.weather_city = DEFAULT_WEATHER_CITY.to_owned();
        } else if trimmed_city.len() != self.weather_city.len() {
            self.weather_city = trimmed_city.to_owned();
        }

        let trimmed_country = self.weather_country.trim();
        if trimmed_country.len() != self.weather_country.len() {
            self.weather_country = trimmed_country.to_owned();
        }

        let valid_coords = match (self.weather_lat, self.weather_lon) {
            (Some(lat), Some(lon)) => {
                lat.is_finite()
                    && lon.is_finite()
                    && (-90.0..=90.0).contains(&lat)
                    && (-180.0..=180.0).contains(&lon)
            }
            _ => false,
        };
        if !valid_coords {
            self.weather_lat = None;
            self.weather_lon = None;
        }
    }
}

/// Per-metric visibility switches for the click-through `GameStrip` telemetry bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameStripMetricsConfig {
    #[serde(default = "default_true")]
    pub show_fps: bool,
    #[serde(default = "default_true")]
    pub show_cpu: bool,
    #[serde(default = "default_true")]
    pub show_gpu: bool,
    #[serde(default = "default_true")]
    pub show_ram: bool,
    #[serde(default = "default_true")]
    pub show_network: bool,
    #[serde(default = "default_true")]
    pub show_clock: bool,
}

impl Default for GameStripMetricsConfig {
    fn default() -> Self {
        Self {
            show_fps: true,
            show_cpu: true,
            show_gpu: true,
            show_ram: true,
            show_network: true,
            show_clock: true,
        }
    }
}

/// Fixed number of quick-launch application slots in the Launcher tab.
pub const LAUNCHER_SLOT_COUNT: usize = 6;
/// Hard cap on saved Quick Links cards.
pub const MAX_QUICK_LINKS: usize = 18;

/// Persistent Quick Link card displayed in the Hızlı Bağlantılar tab.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuickLink {
    pub id: String,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub accent_hex: String,
}

/// Default Quick Links shipped for new configurations (YT Music, YouTube, Spotify).
pub fn default_quick_links() -> Vec<QuickLink> {
    vec![
        QuickLink {
            id: "yt-music".to_owned(),
            title: "YT Music".to_owned(),
            url: "https://music.youtube.com".to_owned(),
            accent_hex: "#FF0033".to_owned(),
        },
        QuickLink {
            id: "youtube".to_owned(),
            title: "YouTube".to_owned(),
            url: "https://www.youtube.com".to_owned(),
            accent_hex: "#FF0000".to_owned(),
        },
        QuickLink {
            id: "spotify".to_owned(),
            title: "Spotify".to_owned(),
            url: "https://open.spotify.com".to_owned(),
            accent_hex: "#1DB954".to_owned(),
        },
    ]
}

/// Normalizes a user- or agent-supplied website URL to `http://` or `https://`.
/// Rejects empty strings, whitespace, unsafe schemes (`javascript:`, `file:`, etc.),
/// and missing hostnames.
pub fn normalize_quick_link_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let with_scheme = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("http://{rest}")
    } else if trimmed.contains("://") || trimmed.to_ascii_lowercase().starts_with("javascript:") {
        return None;
    } else if trimmed.contains(':') {
        let before_colon = trimmed.split(':').next().unwrap_or_default();
        if !before_colon.is_empty()
            && before_colon
                .chars()
                .all(|c| c.is_ascii_alphabetic() || c == '+' || c == '-' || c == '.')
        {
            // Non-http scheme like `file:`, `mailto:`, `data:`.
            return None;
        }
        format!("https://{trimmed}")
    } else {
        format!("https://{trimmed}")
    };

    let after_scheme = with_scheme
        .strip_prefix("https://")
        .or_else(|| with_scheme.strip_prefix("http://"))?;
    let host = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .trim();
    if host.is_empty() || !host.contains('.') && host != "localhost" {
        return None;
    }
    Some(with_scheme)
}

/// Derives a clean shortened display domain from a URL (e.g. `"https://www.youtube.com/watch"` -> `"youtube.com"`).
pub fn quick_link_short_domain(url: &str) -> String {
    let after = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let host = after
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after)
        .trim()
        .to_ascii_lowercase();
    host.strip_prefix("www.").unwrap_or(&host).to_owned()
}

/// Picks a tasteful brand accent hex color derived from a website URL/domain.
pub fn default_accent_for_domain(url: &str) -> String {
    let domain = quick_link_short_domain(url);
    if domain.contains("music.youtube") || domain.contains("youtube.com") || domain == "youtu.be" {
        return "#FF0033".to_owned();
    }
    if domain.contains("spotify.com") {
        return "#1DB954".to_owned();
    }
    if domain.contains("github.com") {
        return "#8B5CF6".to_owned();
    }
    if domain.contains("discord.com") || domain.contains("discord.gg") {
        return "#5865F2".to_owned();
    }
    if domain.contains("x.com") || domain.contains("twitter.com") {
        return "#38BDF8".to_owned();
    }
    if domain.contains("twitch.tv") {
        return "#9146FF".to_owned();
    }
    if domain.contains("reddit.com") {
        return "#FF4500".to_owned();
    }
    if domain.contains("netflix.com") {
        return "#E50914".to_owned();
    }
    if domain.contains("notion.so") {
        return "#A3A3A3".to_owned();
    }
    let palette = [
        "#3B82F6", "#10B981", "#F59E0B", "#EC4899", "#06B6D4", "#8B5CF6", "#F97316",
    ];
    let hash = domain
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(usize::from(b)));
    palette[hash % palette.len()].to_owned()
}

fn sanitize_quick_link_id(raw: &str, fallback_title: &str) -> String {
    let source = if raw.trim().is_empty() {
        fallback_title
    } else {
        raw
    };
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in source.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        "site".to_owned()
    } else {
        trimmed
    }
}

/// A single pinned application shortcut stored in one of VeilX's Launcher slots.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LauncherApp {
    pub name: String,
    pub path: String,
}

/// Returns the default 6 empty Launcher slots.
pub fn default_launcher_slots() -> Vec<Option<LauncherApp>> {
    vec![None; LAUNCHER_SLOT_COUNT]
}

/// Derives a clean application display name from a `.exe` or `.lnk` file path
/// (e.g. `"C:\\...\\Visual Studio Code.lnk"` -> `"Visual Studio Code"`, `"Discord.exe"` -> `"Discord"`).
pub fn launcher_app_name_from_path(raw_path: &str) -> String {
    let trimmed = raw_path.trim().trim_matches('"');
    if trimmed.is_empty() {
        return "Uygulama".to_owned();
    }
    let file_name = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    if file_name.is_empty() {
        return "Uygulama".to_owned();
    }

    let lower = file_name.to_ascii_lowercase();
    let stripped = if lower.ends_with(".exe") || lower.ends_with(".lnk") || lower.ends_with(".url")
    {
        let keep_len = file_name.len().saturating_sub(4);
        file_name[..keep_len].trim()
    } else if let Some(dot_idx) = file_name.rfind('.') {
        if dot_idx > 0 {
            file_name[..dot_idx].trim()
        } else {
            file_name
        }
    } else {
        file_name
    };

    if stripped.is_empty() {
        file_name.to_owned()
    } else {
        stripped.to_owned()
    }
}

/// TOML-safe serializer/deserializer for `Vec<Option<LauncherApp>>` (TOML does not support `null`,
/// so empty slots are persisted as `{ name = "", path = "" }`).
mod launcher_slots_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{LauncherApp, LAUNCHER_SLOT_COUNT};

    #[derive(Debug, Default, Serialize, Deserialize)]
    struct RawSlot {
        #[serde(default)]
        name: String,
        #[serde(default)]
        path: String,
    }

    pub fn serialize<S>(slots: &[Option<LauncherApp>], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut raw = Vec::with_capacity(LAUNCHER_SLOT_COUNT);
        for idx in 0..LAUNCHER_SLOT_COUNT {
            match slots.get(idx).and_then(Option::as_ref) {
                Some(app) if !app.path.trim().is_empty() => raw.push(RawSlot {
                    name: app.name.clone(),
                    path: app.path.clone(),
                }),
                _ => raw.push(RawSlot::default()),
            }
        }
        raw.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<Option<LauncherApp>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Vec::<RawSlot>::deserialize(deserializer)?;
        let mut out = Vec::with_capacity(LAUNCHER_SLOT_COUNT);
        for slot in raw.into_iter().take(LAUNCHER_SLOT_COUNT) {
            let trimmed_path = slot.path.trim();
            if trimmed_path.is_empty() {
                out.push(None);
            } else {
                out.push(Some(LauncherApp {
                    name: slot.name.trim().to_owned(),
                    path: trimmed_path.to_owned(),
                }));
            }
        }
        out.resize_with(LAUNCHER_SLOT_COUNT, || None);
        Ok(out)
    }
}

/// Backward-compatible serializer/deserializer for `[WidgetSlotConfig; 4]`.
/// Accepts both legacy `widget_slots = ["clock_world", "todo", ...]` string arrays and
/// per-slot `[[widget_slots]]` table arrays, padding/truncating cleanly to 4 slots.
mod widget_slots_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::widgets::{
        default_widget_slot_configs, WidgetKind, WidgetSlotConfig, WIDGET_SLOT_COUNT,
    };

    #[derive(Debug, Deserialize)]
    #[serde(untagged)]
    enum RawWidgetSlot {
        LegacyKind(WidgetKind),
        Full(WidgetSlotConfig),
    }

    pub fn serialize<S>(
        slots: &[WidgetSlotConfig; WIDGET_SLOT_COUNT],
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        slots.as_slice().serialize(serializer)
    }

    pub fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<[WidgetSlotConfig; WIDGET_SLOT_COUNT], D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Vec::<RawWidgetSlot>::deserialize(deserializer)?;
        let mut defaults = default_widget_slot_configs();
        for (idx, item) in raw.into_iter().take(WIDGET_SLOT_COUNT).enumerate() {
            defaults[idx] = match item {
                RawWidgetSlot::LegacyKind(kind) => WidgetSlotConfig::new(kind),
                RawWidgetSlot::Full(cfg) => cfg,
            };
        }
        Ok(defaults)
    }
}

/// Persistent user configuration loaded from `config.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Launch OpenNotch automatically when signing in to Windows.
    pub autostart: bool,
    /// Hide the island automatically while a fullscreen app or game is active
    /// (when `game_strip_in_fullscreen` is `false`).
    pub hide_in_fullscreen: bool,
    /// Show the compact click-through `GameStrip` telemetry bar during fullscreen apps/games.
    #[serde(default = "default_true")]
    pub game_strip_in_fullscreen: bool,
    /// Anchor relative to the full primary monitor bounds (`rcMonitor`) vs work area (`rcWork`).
    pub use_full_monitor_top: bool,
    /// Dwell delay (in milliseconds) before top-edge hover expands the island.
    pub hover_delay_ms: u64,
    /// Tab selected by default when the island starts.
    pub default_tab: ActiveTab,
    /// Preferred global shortcut for toggling microphone mute (e.g. `"Alt+Shift+M"`).
    pub mic_mute_hotkey: String,
    /// Optional user-defined game executable names (e.g. `["eldenring.exe"]`) that
    /// should trigger `GameStrip` when running fullscreen.
    #[serde(default)]
    pub game_processes: Vec<String>,
    /// Target monitor selection mode (`primary`, `active_window`, or `fixed`).
    #[serde(default)]
    pub monitor_preference: MonitorPreference,
    /// Visual appearance customization for the island surfaces, corners, border, and accent.
    #[serde(default)]
    pub appearance: AppearanceConfig,
    /// Metric visibility switches for `GameStrip`.
    #[serde(default)]
    pub game_strip_metrics: GameStripMetricsConfig,
    /// Fixed 6-slot pinned application shortcuts for the Launcher tab.
    #[serde(default = "default_launcher_slots", with = "launcher_slots_serde")]
    pub launcher_slots: Vec<Option<LauncherApp>>,
    /// 4 independently configurable widget slots displayed in the 2x2 Widgets tab grid.
    #[serde(default = "default_widget_slot_configs", with = "widget_slots_serde")]
    pub widget_slots: [WidgetSlotConfig; WIDGET_SLOT_COUNT],
    /// Model-agnostic (Local + Cloud OpenAI-compatible) Assistant profile configuration.
    #[serde(default)]
    pub assistant: AssistantConfig,
    /// Optional voice assistant settings (disabled by default for 0% idle CPU).
    #[serde(default)]
    pub voice: VoiceSettingsConfig,
    /// Persistent Quick Links cards shown in the Hızlı Bağlantılar tab.
    #[serde(default = "default_quick_links")]
    pub quick_links: Vec<QuickLink>,
    // Legacy global widget fields retained strictly for seamless one-time config.toml migration.
    #[serde(default, skip_serializing, rename = "world_clock_label")]
    pub(crate) legacy_world_clock_label: Option<String>,
    #[serde(default, skip_serializing, rename = "world_clock_offset_minutes")]
    pub(crate) legacy_world_clock_offset_minutes: Option<i32>,
    #[serde(default, skip_serializing, rename = "timer_default_seconds")]
    pub(crate) legacy_timer_default_seconds: Option<u32>,
    #[serde(default, skip_serializing, rename = "photo_widget_path")]
    pub(crate) legacy_photo_widget_path: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            autostart: false,
            hide_in_fullscreen: true,
            game_strip_in_fullscreen: true,
            use_full_monitor_top: true,
            hover_delay_ms: 80,
            default_tab: ActiveTab::Media,
            mic_mute_hotkey: DEFAULT_MIC_MUTE_HOTKEY.to_owned(),
            game_processes: Vec::new(),
            monitor_preference: MonitorPreference::Primary,
            appearance: AppearanceConfig::default(),
            game_strip_metrics: GameStripMetricsConfig::default(),
            launcher_slots: default_launcher_slots(),
            widget_slots: default_widget_slot_configs(),
            assistant: AssistantConfig::default(),
            voice: VoiceSettingsConfig::default(),
            quick_links: default_quick_links(),
            legacy_world_clock_label: None,
            legacy_world_clock_offset_minutes: None,
            legacy_timer_default_seconds: None,
            legacy_photo_widget_path: None,
        }
    }
}

impl AppConfig {
    /// Assigns an application shortcut to `slot_index` (`0..6`), deriving a clean display name.
    /// Returns `true` when `slot_index` is in bounds and `path` is non-empty.
    pub fn set_launcher_slot(&mut self, slot_index: usize, path: String) -> bool {
        self.sanitize_launcher_slots();
        if slot_index >= LAUNCHER_SLOT_COUNT {
            return false;
        }
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return false;
        }
        let name = launcher_app_name_from_path(trimmed);
        self.launcher_slots[slot_index] = Some(LauncherApp {
            name,
            path: trimmed.to_owned(),
        });
        true
    }

    /// Clears the pinned application in `slot_index` (`0..6`). Returns `true` if a slot changed.
    pub fn clear_launcher_slot(&mut self, slot_index: usize) -> bool {
        self.sanitize_launcher_slots();
        if slot_index >= LAUNCHER_SLOT_COUNT {
            return false;
        }
        self.launcher_slots[slot_index].take().is_some()
    }

    fn sanitize_launcher_slots(&mut self) {
        self.launcher_slots.truncate(LAUNCHER_SLOT_COUNT);
        self.launcher_slots
            .resize_with(LAUNCHER_SLOT_COUNT, || None);
        for slot in &mut self.launcher_slots {
            if let Some(app) = slot {
                let trimmed_path = app.path.trim().to_owned();
                if trimmed_path.is_empty() {
                    *slot = None;
                    continue;
                }
                let trimmed_name = app.name.trim().to_owned();
                app.path = trimmed_path;
                app.name = if trimmed_name.is_empty() {
                    launcher_app_name_from_path(&app.path)
                } else {
                    trimmed_name
                };
            }
        }
    }

    /// Returns `true` when at least one of the 4 Widgets slots is configured as [`WidgetKind::Weather`].
    pub fn has_weather_widget(&self) -> bool {
        self.widget_slots
            .iter()
            .any(|slot| slot.kind == WidgetKind::Weather)
    }

    /// Returns `true` when at least one of the 4 Widgets slots is configured as [`WidgetKind::SystemStats`].
    pub fn has_system_stats_widget(&self) -> bool {
        self.widget_slots
            .iter()
            .any(|slot| slot.kind == WidgetKind::SystemStats)
    }

    /// Clamps out-of-range appearance values, normalizes custom accent colors, enforces
    /// exactly 6 sanitized Launcher slots, migrates legacy global widget fields, and
    /// sanitizes all 4 per-slot widget configurations.
    pub fn sanitize(&mut self) {
        self.appearance.sanitize();
        self.sanitize_launcher_slots();

        // One-time migration of legacy top-level widget settings into per-slot configs.
        if let Some(legacy_label) = self.legacy_world_clock_label.take() {
            for slot in &mut self.widget_slots {
                slot.world_clock_label = legacy_label.clone();
            }
        }
        if let Some(legacy_offset) = self.legacy_world_clock_offset_minutes.take() {
            for slot in &mut self.widget_slots {
                slot.world_clock_offset_minutes = legacy_offset;
            }
        }
        if let Some(legacy_timer) = self.legacy_timer_default_seconds.take() {
            for slot in &mut self.widget_slots {
                slot.timer_default_seconds = legacy_timer;
            }
        }
        if let Some(legacy_photo) = self.legacy_photo_widget_path.take() {
            for slot in &mut self.widget_slots {
                if slot.photo_path.is_none() {
                    slot.photo_path = Some(legacy_photo.clone());
                }
            }
        }

        for slot in &mut self.widget_slots {
            slot.sanitize();
        }
        self.sanitize_quick_links();
        self.assistant.sanitize();
        self.voice.sanitize();
    }

    fn sanitize_quick_links(&mut self) {
        let mut cleaned: Vec<QuickLink> = Vec::with_capacity(self.quick_links.len().min(MAX_QUICK_LINKS));
        let mut used_ids: Vec<String> = Vec::new();
        for item in self.quick_links.drain(..) {
            if cleaned.len() >= MAX_QUICK_LINKS {
                break;
            }
            let Some(url) = normalize_quick_link_url(&item.url) else {
                continue;
            };
            let title = {
                let t = item.title.trim();
                if t.is_empty() {
                    quick_link_short_domain(&url)
                } else {
                    t.chars().take(28).collect()
                }
            };
            let base_id = sanitize_quick_link_id(&item.id, &title);
            let mut id = base_id.clone();
            let mut suffix = 2u32;
            while used_ids.iter().any(|existing| existing == &id) {
                id = format!("{base_id}-{suffix}");
                suffix = suffix.saturating_add(1);
            }
            used_ids.push(id.clone());
            let accent_hex = normalize_hex_color(&item.accent_hex)
                .unwrap_or_else(|| default_accent_for_domain(&url));
            cleaned.push(QuickLink {
                id,
                title,
                url,
                accent_hex,
            });
        }
        self.quick_links = cleaned;
    }

    /// Adds a sanitized Quick Link card and returns its stored copy if valid and under cap.
    pub fn add_quick_link(&mut self, title: &str, raw_url: &str) -> Option<QuickLink> {
        if self.quick_links.len() >= MAX_QUICK_LINKS {
            return None;
        }
        let url = normalize_quick_link_url(raw_url)?;
        let clean_title = {
            let t = title.trim();
            if t.is_empty() {
                quick_link_short_domain(&url)
            } else {
                t.chars().take(28).collect()
            }
        };
        let accent_hex = default_accent_for_domain(&url);
        let id = sanitize_quick_link_id("", &clean_title);
        self.quick_links.push(QuickLink {
            id,
            title: clean_title,
            url,
            accent_hex,
        });
        self.sanitize_quick_links();
        self.quick_links.last().cloned()
    }

    /// Removes a Quick Link by ID. Returns `true` if removed.
    pub fn remove_quick_link(&mut self, id: &str) -> bool {
        let before = self.quick_links.len();
        self.quick_links.retain(|item| item.id != id);
        self.quick_links.len() != before
    }

    /// Loads configuration from `path`, creating a default TOML file if it does not exist.
    ///
    /// Never panics: I/O or TOML parse failures are logged and fall back to [`AppConfig::default`].
    pub fn load_or_default(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        if !path.exists() {
            let defaults = Self::default();
            if let Err(err) = defaults.save(path) {
                warn!(path = %path.display(), error = %err, "failed to create default config.toml");
            } else {
                debug!(path = %path.display(), "created default config.toml");
            }
            return defaults;
        }

        let raw = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(err) => {
                warn!(path = %path.display(), error = %err, "failed to read config.toml; using defaults");
                return Self::default();
            }
        };

        match toml::from_str::<Self>(&raw) {
            Ok(mut cfg) => {
                cfg.sanitize();
                debug!(path = %path.display(), "loaded config.toml");
                cfg
            }
            Err(err) => {
                warn!(path = %path.display(), error = %err, "corrupt config.toml; falling back to defaults");
                Self::default()
            }
        }
    }

    /// Serializes and writes the configuration to `path`, creating parent directories as needed.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), CoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|err| CoreError::ConfigIo(err.to_string()))?;
            }
        }

        let serialized =
            toml::to_string_pretty(self).map_err(|err| CoreError::ConfigFormat(err.to_string()))?;

        std::fs::write(path, serialized).map_err(|err| CoreError::ConfigIo(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(label: &str) -> PathBuf {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "opennotch_core_cfg_{label}_{}_{}",
            std::process::id(),
            seq
        ))
    }

    #[test]
    fn load_or_default_creates_missing_file_with_defaults() {
        let dir = unique_temp_dir("create");
        let path = dir.join("config.toml");

        let loaded = AppConfig::load_or_default(&path);
        assert_eq!(loaded, AppConfig::default());
        assert_eq!(loaded.mic_mute_hotkey, DEFAULT_MIC_MUTE_HOTKEY);
        assert!(path.exists());

        let reparsed = AppConfig::load_or_default(&path);
        assert_eq!(reparsed, AppConfig::default());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_and_load_roundtrip_preserves_all_fields() -> Result<(), CoreError> {
        let dir = unique_temp_dir("roundtrip");
        let path = dir.join("nested").join("config.toml");

        let custom = AppConfig {
            autostart: true,
            hide_in_fullscreen: false,
            game_strip_in_fullscreen: false,
            use_full_monitor_top: false,
            hover_delay_ms: 150,
            default_tab: ActiveTab::Deck,
            mic_mute_hotkey: "Ctrl+Shift+M".to_owned(),
            game_processes: vec!["valorant.exe".to_owned(), "customgame.exe".to_owned()],
            monitor_preference: MonitorPreference::Fixed {
                device_name: r"\\.\DISPLAY2".to_owned(),
            },
            appearance: AppearanceConfig {
                bg_opacity: 1.0,
                top_margin_px: 10,
                corner_style: CornerStyle::Rounded,
                surface: SurfaceTheme::Lavender,
                liquid_transparency: 75,
                border_style: BorderStyle::Subtle,
                accent_mode: AccentMode::Custom {
                    hex: "#38BDF8".to_owned(),
                    alpha: 0.75,
                },
                idle_display: IdleDisplayMode::ClockAndWeather,
                eye_style: EyeStyle::Focused,
                idle_font: IdleFontStyle::Mono,
                weather_city: "Mersin".to_owned(),
                weather_country: "TR".to_owned(),
                weather_lat: Some(36.8121),
                weather_lon: Some(34.6415),
            },
            game_strip_metrics: GameStripMetricsConfig {
                show_fps: true,
                show_cpu: false,
                show_gpu: true,
                show_ram: false,
                show_network: true,
                show_clock: false,
            },
            launcher_slots: default_launcher_slots(),
            widget_slots: default_widget_slot_configs(),
            ..AppConfig::default()
        };
        custom.save(&path)?;

        let loaded = AppConfig::load_or_default(&path);
        assert_eq!(loaded, custom);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn corrupt_toml_falls_back_to_default_without_panicking() -> Result<(), std::io::Error> {
        let dir = unique_temp_dir("corrupt");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("config.toml");
        std::fs::write(&path, "not valid = [ toml :::")?;

        let loaded = AppConfig::load_or_default(&path);
        assert_eq!(loaded, AppConfig::default());

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn partial_toml_uses_defaults_for_missing_fields() -> Result<(), std::io::Error> {
        let dir = unique_temp_dir("partial");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("config.toml");
        std::fs::write(&path, "autostart = true\nhover_delay_ms = 220\n")?;

        let loaded = AppConfig::load_or_default(&path);
        assert_eq!(
            loaded,
            AppConfig {
                autostart: true,
                hide_in_fullscreen: true,
                game_strip_in_fullscreen: true,
                use_full_monitor_top: true,
                hover_delay_ms: 220,
                default_tab: ActiveTab::Media,
                mic_mute_hotkey: DEFAULT_MIC_MUTE_HOTKEY.to_owned(),
                game_processes: Vec::new(),
                monitor_preference: MonitorPreference::Primary,
                appearance: AppearanceConfig::default(),
                game_strip_metrics: GameStripMetricsConfig::default(),
                launcher_slots: default_launcher_slots(),
                widget_slots: default_widget_slot_configs(),
                ..AppConfig::default()
            }
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn sanitize_clamps_appearance_ranges_and_normalizes_custom_hex() {
        let mut low_and_bad_hex = AppConfig {
            appearance: AppearanceConfig {
                bg_opacity: 0.25,
                top_margin_px: 42,
                corner_style: CornerStyle::Rounded,
                border_style: BorderStyle::Off,
                accent_mode: AccentMode::Custom {
                    hex: "not-a-color".to_owned(),
                    alpha: 0.10,
                },
                weather_city: "   ".to_owned(),
                weather_country: "  TR  ".to_owned(),
                weather_lat: Some(120.0),
                weather_lon: Some(30.0),
                ..AppearanceConfig::default()
            },
            ..AppConfig::default()
        };
        low_and_bad_hex.sanitize();
        assert_eq!(low_and_bad_hex.appearance.bg_opacity, MAX_BG_OPACITY);
        assert_eq!(low_and_bad_hex.appearance.border_style, BorderStyle::Subtle);
        assert_eq!(low_and_bad_hex.appearance.top_margin_px, MAX_TOP_MARGIN_PX);
        assert_eq!(
            low_and_bad_hex.appearance.accent_mode,
            AccentMode::Custom {
                hex: DEFAULT_CUSTOM_ACCENT_HEX.to_owned(),
                alpha: MIN_ACCENT_ALPHA,
            }
        );
        assert_eq!(
            low_and_bad_hex.appearance.weather_city,
            DEFAULT_WEATHER_CITY
        );
        assert_eq!(low_and_bad_hex.appearance.weather_country, "TR");
        assert_eq!(low_and_bad_hex.appearance.weather_lat, None);
        assert_eq!(low_and_bad_hex.appearance.weather_lon, None);

        let mut nan_and_lower_hex = AppConfig {
            appearance: AppearanceConfig {
                bg_opacity: f32::NAN,
                top_margin_px: 0,
                corner_style: CornerStyle::Notch,
                border_style: BorderStyle::Strong,
                accent_mode: AccentMode::Custom {
                    hex: "  #a1b2c3 ".to_owned(),
                    alpha: f32::NAN,
                },
                weather_city: "  Adana  ".to_owned(),
                ..AppearanceConfig::default()
            },
            ..AppConfig::default()
        };
        nan_and_lower_hex.sanitize();
        assert_eq!(nan_and_lower_hex.appearance.bg_opacity, DEFAULT_BG_OPACITY);
        assert_eq!(nan_and_lower_hex.appearance.border_style, BorderStyle::Subtle);
        assert_eq!(nan_and_lower_hex.appearance.top_margin_px, 0);
        assert_eq!(
            nan_and_lower_hex.appearance.accent_mode,
            AccentMode::Custom {
                hex: "#A1B2C3".to_owned(),
                alpha: DEFAULT_ACCENT_ALPHA,
            }
        );
        assert_eq!(nan_and_lower_hex.appearance.weather_city, "Adana");

        let mut high_and_bare_hex = AppConfig {
            appearance: AppearanceConfig {
                bg_opacity: 1.85,
                top_margin_px: 16,
                accent_mode: AccentMode::Custom {
                    hex: "38bdf8".to_owned(),
                    alpha: 2.0,
                },
                ..AppearanceConfig::default()
            },
            ..AppConfig::default()
        };
        high_and_bare_hex.sanitize();
        assert_eq!(high_and_bare_hex.appearance.bg_opacity, MAX_BG_OPACITY);
        assert_eq!(high_and_bare_hex.appearance.top_margin_px, 16);
        assert_eq!(
            high_and_bare_hex.appearance.accent_mode,
            AccentMode::Custom {
                hex: "#38BDF8".to_owned(),
                alpha: MAX_ACCENT_ALPHA,
            }
        );

        assert_eq!(parse_hex_rgb("#38bdf8"), Some([0x38, 0xBD, 0xF8]));
        assert_eq!(parse_hex_rgb("#12345"), None);
        assert_eq!(parse_hex_rgb("#GGGGGG"), None);
        assert_eq!(normalize_hex_color("ff00aa"), Some("#FF00AA".to_owned()));
        assert_eq!(format_hex_rgb([0x38, 0xBD, 0xF8]), "#38BDF8");
    }

    #[test]
    fn hsv_rgb_conversions_and_location_labels_are_consistent() {
        assert_eq!(hsv_to_rgb(0.0, 1.0, 1.0), [255, 0, 0]);
        assert_eq!(hsv_to_rgb(120.0, 1.0, 1.0), [0, 255, 0]);
        assert_eq!(hsv_to_rgb(240.0, 1.0, 1.0), [0, 0, 255]);
        assert_eq!(hsv_to_rgb(0.0, 0.0, 1.0), [255, 255, 255]);

        let rgb = [0x38, 0xBD, 0xF8];
        let (h, s, v) = rgb_to_hsv(rgb);
        let roundtrip = hsv_to_rgb(h, s, v);
        assert!(roundtrip[0].abs_diff(rgb[0]) <= 1);
        assert!(roundtrip[1].abs_diff(rgb[1]) <= 1);
        assert!(roundtrip[2].abs_diff(rgb[2]) <= 1);

        let adana = WeatherLocationCandidate {
            name: "Adana".to_owned(),
            admin1: Some("Adana".to_owned()),
            country: "Turkey".to_owned(),
            country_code: "TR".to_owned(),
            lat: 37.0,
            lon: 35.32,
        };
        assert_eq!(adana.display_label(), "Adana, TR");
        assert_eq!(adana.compact_label(), "Adana · TR");

        let paris = WeatherLocationCandidate {
            name: "Paris".to_owned(),
            admin1: Some("Ile-de-France".to_owned()),
            country: "France".to_owned(),
            country_code: "FR".to_owned(),
            lat: 48.85,
            lon: 2.35,
        };
        assert_eq!(paris.display_label(), "Paris, Ile-de-France, FR");
        assert_eq!(paris.compact_label(), "Paris · Ile-de-France · FR");
    }

    #[test]
    fn maps_wmo_weather_codes_and_idle_display_helpers() {
        assert_eq!(map_wmo_code(0), WeatherKind::Clear);
        assert_eq!(map_wmo_code(1), WeatherKind::PartlyCloudy);
        assert_eq!(map_wmo_code(2), WeatherKind::PartlyCloudy);
        assert_eq!(map_wmo_code(3), WeatherKind::Cloudy);
        assert_eq!(map_wmo_code(45), WeatherKind::Fog);
        assert_eq!(map_wmo_code(48), WeatherKind::Fog);
        assert_eq!(map_wmo_code(51), WeatherKind::Drizzle);
        assert_eq!(map_wmo_code(57), WeatherKind::Drizzle);
        assert_eq!(map_wmo_code(63), WeatherKind::Rain);
        assert_eq!(map_wmo_code(82), WeatherKind::Rain);
        assert_eq!(map_wmo_code(71), WeatherKind::Snow);
        assert_eq!(map_wmo_code(86), WeatherKind::Snow);
        assert_eq!(map_wmo_code(95), WeatherKind::Storm);
        assert_eq!(map_wmo_code(99), WeatherKind::Storm);
        assert_eq!(map_wmo_code(200), WeatherKind::Cloudy);

        assert_eq!(map_wmo_code_with_context(0, Some(false), None), WeatherKind::ClearNight);
        assert_eq!(map_wmo_code_with_context(0, Some(true), Some(40.0)), WeatherKind::Wind);
        assert_eq!(map_wmo_code_with_context(3, Some(true), Some(35.0)), WeatherKind::Wind);
        assert_eq!(map_wmo_code_with_context(63, Some(true), Some(50.0)), WeatherKind::Rain);
        assert_eq!(map_wmo_code_with_context(0, Some(true), Some(12.0)), WeatherKind::Clear);

        assert_eq!(volume_icon_level(true, 80), 0);
        assert_eq!(volume_icon_level(false, 0), 1);
        assert_eq!(volume_icon_level(false, 1), 2);
        assert_eq!(volume_icon_level(false, 50), 2);
        assert_eq!(volume_icon_level(false, 51), 3);
        assert_eq!(volume_icon_level(false, 100), 3);

        assert_eq!(brightness_icon_level(0), 0);
        assert_eq!(brightness_icon_level(33), 0);
        assert_eq!(brightness_icon_level(34), 1);
        assert_eq!(brightness_icon_level(66), 1);
        assert_eq!(brightness_icon_level(67), 2);
        assert_eq!(brightness_icon_level(100), 2);

        assert_eq!(wifi_signal_icon_level(false, Some(90)), 0);
        assert_eq!(wifi_signal_icon_level(true, None), 0);
        assert_eq!(wifi_signal_icon_level(true, Some(0)), 1);
        assert_eq!(wifi_signal_icon_level(true, Some(20)), 1);
        assert_eq!(wifi_signal_icon_level(true, Some(21)), 2);
        assert_eq!(wifi_signal_icon_level(true, Some(55)), 2);
        assert_eq!(wifi_signal_icon_level(true, Some(56)), 3);
        assert_eq!(wifi_signal_icon_level(true, Some(80)), 3);
        assert_eq!(wifi_signal_icon_level(true, Some(81)), 4);
        assert_eq!(wifi_signal_icon_level(true, Some(100)), 4);

        assert!(!IdleDisplayMode::Minimal.shows_clock());
        assert!(!IdleDisplayMode::Minimal.shows_weather());
        assert!(IdleDisplayMode::Clock.shows_clock());
        assert!(!IdleDisplayMode::Clock.shows_weather());
        assert!(!IdleDisplayMode::Weather.shows_clock());
        assert!(IdleDisplayMode::Weather.shows_weather());
        assert!(IdleDisplayMode::ClockAndWeather.shows_clock());
        assert!(IdleDisplayMode::ClockAndWeather.shows_weather());
        assert!(IdleDisplayMode::ClockAndWeather.uses_wide_collapsed());
        assert!(!IdleDisplayMode::Weather.uses_wide_collapsed());
        assert!(IdleDisplayMode::Eyes.shows_eyes());
        assert!(!IdleDisplayMode::Eyes.shows_clock());
        assert!(!IdleDisplayMode::Eyes.shows_weather());
        assert!(!IdleDisplayMode::Eyes.uses_wide_collapsed());
        assert!(!IdleDisplayMode::Minimal.shows_eyes());

        assert_eq!(EyeStyle::default(), EyeStyle::Round);
        assert_eq!(EyeStyle::from_index(EyeStyle::Round.to_index()), EyeStyle::Round);
        assert_eq!(EyeStyle::from_index(EyeStyle::Focused.to_index()), EyeStyle::Focused);
        assert_eq!(EyeStyle::from_index(EyeStyle::Happy.to_index()), EyeStyle::Happy);
        assert_eq!(EyeStyle::from_index(99), EyeStyle::Round);

        assert_eq!(EyeMood::default(), EyeMood::Idle);
        assert!(!EyeMood::Idle.is_active());
        assert!(EyeMood::Listening.is_active());
        assert!(EyeMood::Thinking.is_active());
        assert!(EyeMood::Success.is_active());
        assert!(EyeMood::Error.is_active());
        assert_eq!(EyeMood::from_index(EyeMood::Listening.to_index()), EyeMood::Listening);
        assert_eq!(EyeMood::from_index(EyeMood::Thinking.to_index()), EyeMood::Thinking);
        assert_eq!(EyeMood::from_index(EyeMood::Success.to_index()), EyeMood::Success);
        assert_eq!(EyeMood::from_index(EyeMood::Error.to_index()), EyeMood::Error);
        assert_eq!(EyeMood::Idle.rgb(), [0xFF, 0xFF, 0xFF]);
        assert_eq!(EyeMood::Listening.rgb(), [0xA8, 0x55, 0xF7]);
        assert_eq!(EyeMood::Thinking.rgb(), [0x38, 0xBD, 0xF8]);
        assert_eq!(EyeMood::Success.rgb(), [0x22, 0xC5, 0x5E]);
        assert_eq!(EyeMood::Error.rgb(), [0xEF, 0x44, 0x44]);

        // Verify `idle_display = "eyes"` and `eye_style` roundtrip in TOML cleanly.
        let mut eye_cfg = AppConfig::default();
        eye_cfg.appearance.idle_display = IdleDisplayMode::Eyes;
        eye_cfg.appearance.eye_style = EyeStyle::Happy;
        let serialized = toml::to_string(&eye_cfg).unwrap_or_default();
        assert!(serialized.contains("idle_display = \"eyes\""));
        assert!(serialized.contains("eye_style = \"happy\""));
        let decoded: AppConfig = toml::from_str(&serialized).unwrap_or_default();
        assert_eq!(decoded.appearance.idle_display, IdleDisplayMode::Eyes);
        assert_eq!(decoded.appearance.eye_style, EyeStyle::Happy);

        // Verify voice trigger defaults and backwards-compatible TOML deserialization.
        let default_voice = VoiceSettingsConfig::default();
        assert_eq!(default_voice.stt_mode, SttMode::AutoFromAssistant);
        assert_eq!(default_voice.stt_provider, DedicatedSttProvider::Groq);
        assert!(default_voice.voice_hotkey_enabled);
        assert!(!default_voice.copilot_key_enabled);
        assert!(!default_voice.copilot_key_suppress_hook);
        let legacy_toml = "[voice]\nenabled = true\n";
        let legacy_cfg: AppConfig = toml::from_str(legacy_toml).unwrap_or_default();
        assert!(legacy_cfg.voice.enabled);
        assert_eq!(legacy_cfg.voice.stt_mode, SttMode::AutoFromAssistant);
        assert_eq!(legacy_cfg.voice.stt_provider, DedicatedSttProvider::Groq);
        assert!(legacy_cfg.voice.voice_hotkey_enabled);
        assert!(!legacy_cfg.voice.copilot_key_enabled);
        assert!(!legacy_cfg.voice.copilot_key_suppress_hook);
        assert_eq!(
            DedicatedSttProvider::infer_from_url("https://api.openai.com/v1"),
            DedicatedSttProvider::OpenAi
        );
        assert_eq!(
            DedicatedSttProvider::infer_from_url("https://api.groq.com/openai/v1"),
            DedicatedSttProvider::Groq
        );

        assert_eq!(IdleFontStyle::Modern.font_family(), "Segoe UI Variable Display");
        assert_eq!(IdleFontStyle::Mono.font_family(), "Cascadia Mono");
        assert_eq!(IdleFontStyle::Geometric.font_family(), "Bahnschrift");
    }

    #[test]
    fn hotkey_spec_parses_valid_shortcuts_and_formats_canonically() -> Result<(), CoreError> {
        let alt_shift = HotkeySpec::parse("alt + shift + m")?;
        assert!(alt_shift.modifiers.alt && alt_shift.modifiers.shift);
        assert!(!alt_shift.modifiers.ctrl && !alt_shift.modifiers.win);
        assert_eq!(alt_shift.key, "M");
        assert_eq!(alt_shift.label(), "Alt+Shift+M");
        assert_eq!(alt_shift.virtual_key_code(), Some(u32::from(b'M')));

        let ctrl_shift = HotkeySpec::parse("Ctrl+Shift+M")?;
        assert!(ctrl_shift.modifiers.ctrl && ctrl_shift.modifiers.shift);
        assert_eq!(ctrl_shift.label(), "Ctrl+Shift+M");

        let win_alt = HotkeySpec::parse("Win+Alt+M")?;
        assert!(win_alt.modifiers.win && win_alt.modifiers.alt);
        assert_eq!(win_alt.label(), "Win+Alt+M");

        let fn_key = HotkeySpec::parse("Control+Alt+F9")?;
        assert!(fn_key.modifiers.ctrl && fn_key.modifiers.alt);
        assert_eq!(fn_key.label(), "Ctrl+Alt+F9");
        assert_eq!(fn_key.virtual_key_code(), Some(0x78));
        Ok(())
    }

    #[test]
    fn hotkey_spec_rejects_invalid_or_modifierless_inputs() {
        assert!(HotkeySpec::parse("").is_err());
        assert!(HotkeySpec::parse("M").is_err());
        assert!(HotkeySpec::parse("Ctrl+Alt").is_err());
        assert!(HotkeySpec::parse("Ctrl+Ctrl+M").is_err());
        assert!(HotkeySpec::parse("Ctrl+Alt+Space").is_err());
        assert!(HotkeySpec::parse("Ctrl+A+B").is_err());
        assert!(HotkeySpec::parse("Ctrl++M").is_err());
    }

    #[test]
    fn notch_corner_style_forces_zero_effective_top_margin_and_aliases_legacy_values() {
        let notch = AppearanceConfig {
            corner_style: CornerStyle::Notch,
            top_margin_px: 12,
            ..AppearanceConfig::default()
        };
        assert_eq!(notch.effective_top_margin_px(), 0);

        let rounded = AppearanceConfig {
            corner_style: CornerStyle::Rounded,
            top_margin_px: 5,
            ..AppearanceConfig::default()
        };
        assert_eq!(rounded.effective_top_margin_px(), 5);

        let legacy_std: Result<AppearanceConfig, _> = toml::from_str("corner_style = \"standard\"\n");
        assert!(matches!(
            legacy_std,
            Ok(cfg) if cfg.corner_style == CornerStyle::Notch
        ));

        let legacy_sharp: Result<AppearanceConfig, _> = toml::from_str("corner_style = \"sharp\"\n");
        assert!(matches!(
            legacy_sharp,
            Ok(cfg) if cfg.corner_style == CornerStyle::Rounded
        ));
    }

    #[test]
    fn surface_theme_palettes_and_serde_roundtrip() {
        let all = [
            (
                SurfaceTheme::Black,
                "surface = \"black\"\n",
                [0x00, 0x00, 0x00],
                [0xFF, 0xFF, 0xFF, 0x12],
                [0xFF, 0xFF, 0xFF],
            ),
            (
                SurfaceTheme::Graphite,
                "surface = \"graphite\"\n",
                [0x1C, 0x1C, 0x1E],
                [0xFF, 0xFF, 0xFF, 0x16],
                [0xD4, 0xD4, 0xD8],
            ),
            (
                SurfaceTheme::Rose,
                "surface = \"rose\"\n",
                [0x3A, 0x17, 0x2B],
                [0xFF, 0xFF, 0xFF, 0x16],
                [0xF9, 0xA8, 0xD4],
            ),
            (
                SurfaceTheme::Lavender,
                "surface = \"lavender\"\n",
                [0x27, 0x1D, 0x40],
                [0xFF, 0xFF, 0xFF, 0x16],
                [0xC4, 0xB5, 0xFD],
            ),
            (
                SurfaceTheme::Peach,
                "surface = \"peach\"\n",
                [0x3A, 0x22, 0x1C],
                [0xFF, 0xFF, 0xFF, 0x16],
                [0xFD, 0xBA, 0x74],
            ),
            (
                SurfaceTheme::Sakura,
                "surface = \"sakura\"\n",
                [0x2C, 0x15, 0x22],
                [0xFF, 0xFF, 0xFF, 0x16],
                [0xFB, 0xCF, 0xE8],
            ),
            (
                SurfaceTheme::Liquid,
                "surface = \"liquid\"\n",
                [0x11, 0x12, 0x16],
                [0xFF, 0xFF, 0xFF, 0x28],
                [0xFF, 0xFF, 0xFF],
            ),
        ];

        assert!(SurfaceTheme::Liquid.is_liquid());
        assert!(!SurfaceTheme::Black.is_liquid());
        assert_eq!(SurfaceTheme::Liquid.palette().card_rgb, [0x1C, 0x1E, 0x26]);

        // Unknown surface values safely fall back to Black.
        let unknown_surface: Result<AppearanceConfig, _> = toml::from_str("surface = \"neon\"\n");
        assert!(matches!(unknown_surface, Ok(c) if c.surface == SurfaceTheme::Black));

        for (theme, expected_toml, bg, border, accent) in all {
            let pal = theme.palette();
            assert_eq!(pal.bg_rgb, bg);
            assert_eq!(pal.border_rgba, border);
            assert_eq!(pal.accent_rgb, accent);

            let cfg = AppearanceConfig {
                surface: theme,
                ..AppearanceConfig::default()
            };
            let parsed: Result<AppearanceConfig, _> = toml::from_str(expected_toml);
            assert!(matches!(parsed, Ok(c) if c.surface == theme));
            let serialized = toml::to_string(&cfg);
            assert!(serialized.is_ok());
            if let Ok(text) = serialized {
                let roundtrip: Result<AppearanceConfig, _> = toml::from_str(&text);
                assert!(matches!(roundtrip, Ok(c) if c.surface == theme));
            }
        }

        // Legacy config without `surface` defaults cleanly to Black.
        let legacy: Result<AppearanceConfig, _> = toml::from_str("top_margin_px = 4\n");
        assert!(matches!(legacy, Ok(c) if c.surface == SurfaceTheme::Black));
    }

    #[test]
    fn liquid_surface_locks_effective_accent_to_monochrome_preserving_saved_mode() {
        let saved_custom = AccentMode::Custom {
            hex: "#FB923C".to_owned(),
            alpha: 0.85,
        };
        let mut cfg = AppearanceConfig {
            surface: SurfaceTheme::Liquid,
            accent_mode: saved_custom.clone(),
            ..AppearanceConfig::default()
        };

        // Liquid locks effective rendering accent to Monochrome without erasing saved choice.
        assert_eq!(cfg.effective_accent_mode(), AccentMode::Monochrome);
        assert_eq!(cfg.accent_mode, saved_custom);

        cfg.accent_mode = AccentMode::AlbumArt;
        assert_eq!(cfg.effective_accent_mode(), AccentMode::Monochrome);
        assert_eq!(cfg.accent_mode, AccentMode::AlbumArt);

        // Switching back to a solid surface immediately restores the saved preference.
        cfg.surface = SurfaceTheme::Black;
        assert_eq!(cfg.effective_accent_mode(), AccentMode::AlbumArt);
        cfg.accent_mode = saved_custom.clone();
        cfg.surface = SurfaceTheme::Graphite;
        assert_eq!(cfg.effective_accent_mode(), saved_custom);
    }

    #[test]
    fn liquid_transparency_defaults_roundtrips_and_sanitizes_bounds() {
        // Legacy config without `liquid_transparency` defaults cleanly to 60.
        let legacy: Result<AppearanceConfig, _> = toml::from_str("surface = \"liquid\"\n");
        assert!(matches!(
            legacy,
            Ok(c) if c.surface == SurfaceTheme::Liquid
                && c.liquid_transparency == DEFAULT_LIQUID_TRANSPARENCY
        ));

        // Explicit valid values (0, 60, 100) roundtrip cleanly.
        for val in [0u8, 60u8, 100u8] {
            let mut cfg = AppearanceConfig {
                liquid_transparency: val,
                ..AppearanceConfig::default()
            };
            cfg.sanitize();
            assert_eq!(cfg.liquid_transparency, val);
            let encoded = toml::to_string(&cfg);
            assert!(encoded.is_ok());
            if let Ok(text) = encoded {
                let parsed: Result<AppearanceConfig, _> = toml::from_str(&text);
                assert!(matches!(parsed, Ok(c) if c.liquid_transparency == val));
            }
        }

        // Out-of-range values (> 100) clamp safely down to 100 in `sanitize()`.
        let mut over = AppearanceConfig {
            liquid_transparency: 240,
            ..AppearanceConfig::default()
        };
        over.sanitize();
        assert_eq!(over.liquid_transparency, MAX_LIQUID_TRANSPARENCY);
    }

    #[test]
    fn launcher_slots_name_extraction_sanitize_and_toml_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            launcher_app_name_from_path(r"C:\Users\User\Desktop\Visual Studio Code.lnk"),
            "Visual Studio Code"
        );
        assert_eq!(
            launcher_app_name_from_path(r"C:\Program Files\Discord\Discord.exe"),
            "Discord"
        );
        assert_eq!(launcher_app_name_from_path("   "), "Uygulama");

        let mut cfg = AppConfig::default();
        assert_eq!(cfg.launcher_slots.len(), LAUNCHER_SLOT_COUNT);
        assert!(cfg.launcher_slots.iter().all(Option::is_none));

        assert!(cfg.set_launcher_slot(0, r"C:\Apps\Discord.exe".to_owned()));
        assert!(cfg.set_launcher_slot(
            2,
            r"C:\Users\User\Desktop\Visual Studio Code.lnk".to_owned()
        ));
        assert!(!cfg.set_launcher_slot(6, r"C:\Apps\Out.exe".to_owned()));
        assert!(!cfg.set_launcher_slot(1, "   ".to_owned()));

        assert_eq!(
            cfg.launcher_slots[0],
            Some(LauncherApp {
                name: "Discord".to_owned(),
                path: r"C:\Apps\Discord.exe".to_owned(),
            })
        );
        assert_eq!(
            cfg.launcher_slots[2],
            Some(LauncherApp {
                name: "Visual Studio Code".to_owned(),
                path: r"C:\Users\User\Desktop\Visual Studio Code.lnk".to_owned(),
            })
        );

        let encoded = toml::to_string_pretty(&cfg)?;
        let mut decoded: AppConfig = toml::from_str(&encoded)?;
        decoded.sanitize();
        assert_eq!(decoded.launcher_slots, cfg.launcher_slots);

        // Sanitize truncates >6, pads <6, drops empty paths, and derives missing names.
        decoded.launcher_slots = vec![
            Some(LauncherApp {
                name: "  ".to_owned(),
                path: r"  C:\Tools\Spotify.exe  ".to_owned(),
            }),
            Some(LauncherApp {
                name: "Empty".to_owned(),
                path: "   ".to_owned(),
            }),
        ];
        decoded.sanitize();
        assert_eq!(decoded.launcher_slots.len(), LAUNCHER_SLOT_COUNT);
        assert_eq!(
            decoded.launcher_slots[0],
            Some(LauncherApp {
                name: "Spotify".to_owned(),
                path: r"C:\Tools\Spotify.exe".to_owned(),
            })
        );
        assert_eq!(decoded.launcher_slots[1], None);

        assert!(decoded.clear_launcher_slot(0));
        assert!(!decoded.clear_launcher_slot(0));
        assert!(!decoded.clear_launcher_slot(9));

        // Legacy config without `launcher_slots` or `widget_slots` loads defaults cleanly.
        let mut legacy: AppConfig = toml::from_str("autostart = true\n")?;
        legacy.sanitize();
        assert_eq!(legacy.launcher_slots.len(), LAUNCHER_SLOT_COUNT);
        assert!(legacy.launcher_slots.iter().all(Option::is_none));
        assert_eq!(legacy.widget_slots, default_widget_slot_configs());
        assert!(legacy.has_weather_widget());
        Ok(())
    }

    #[test]
    fn widget_slots_and_world_clock_roundtrip_and_sanitize() -> Result<(), Box<dyn std::error::Error>> {
        let mut slot0 = WidgetSlotConfig::new(WidgetKind::ClockWorld);
        slot0.world_clock_label = "  ".to_owned();
        slot0.world_clock_offset_minutes = 9999;

        let mut slot1 = WidgetSlotConfig::new(WidgetKind::Timer);
        slot1.timer_default_seconds = 1;

        let mut slot2 = WidgetSlotConfig::new(WidgetKind::Photo);
        slot2.photo_path = Some("   ".to_owned());

        let slot3 = WidgetSlotConfig::new(WidgetKind::SystemStats);

        let mut cfg = AppConfig {
            widget_slots: [slot0, slot1, slot2, slot3],
            ..AppConfig::default()
        };
        cfg.sanitize();
        assert_eq!(cfg.widget_slots[0].world_clock_label, "Tokyo");
        assert_eq!(cfg.widget_slots[0].world_clock_offset_minutes, 840);
        assert_eq!(cfg.widget_slots[1].timer_default_seconds, 10);
        assert_eq!(cfg.widget_slots[2].photo_path, None);
        assert!(!cfg.has_weather_widget());
        assert!(cfg.has_system_stats_widget());

        // Distinct per-slot settings survive TOML roundtrip independently.
        cfg.widget_slots[0].world_clock_label = "New York".to_owned();
        cfg.widget_slots[0].world_clock_offset_minutes = -300;
        cfg.widget_slots[1].timer_default_seconds = 600;
        cfg.widget_slots[2].photo_path = Some(r"C:\Users\Demo\Pictures\wall.png".to_owned());
        let toml_str = toml::to_string_pretty(&cfg)?;
        let decoded: AppConfig = toml::from_str(&toml_str)?;
        assert_eq!(decoded.widget_slots, cfg.widget_slots);

        // Legacy `widget_slots = ["clock_world", ...]` + top-level fields migrate losslessly.
        let legacy_toml = r#"
widget_slots = ["clock_world", "timer", "photo", "battery"]
world_clock_label = "Paris"
world_clock_offset_minutes = 60
timer_default_seconds = 900
photo_widget_path = "C:\\Pics\\hero.png"
"#;
        let mut migrated: AppConfig = toml::from_str(legacy_toml)?;
        migrated.sanitize();
        assert_eq!(migrated.widget_slots[0].kind, WidgetKind::ClockWorld);
        assert_eq!(migrated.widget_slots[0].world_clock_label, "Paris");
        assert_eq!(migrated.widget_slots[0].world_clock_offset_minutes, 60);
        assert_eq!(migrated.widget_slots[1].kind, WidgetKind::Timer);
        assert_eq!(migrated.widget_slots[1].timer_default_seconds, 900);
        assert_eq!(migrated.widget_slots[2].kind, WidgetKind::Photo);
        assert_eq!(
            migrated.widget_slots[2].photo_path.as_deref(),
            Some(r"C:\Pics\hero.png")
        );
        assert_eq!(migrated.widget_slots[3].kind, WidgetKind::Battery);
        Ok(())
    }

    #[test]
    fn voice_settings_defaults_backward_compat_and_sanitize() -> Result<(), Box<dyn std::error::Error>> {
        // Legacy config without `[voice]` loads with voice disabled by default.
        let mut legacy: AppConfig = toml::from_str("autostart = false\n")?;
        legacy.sanitize();
        assert!(!legacy.voice.enabled);
        assert!(!legacy.voice.speaker_lock_enabled);
        assert!((legacy.voice.wakeword_threshold - DEFAULT_VOICE_WAKEWORD_THRESHOLD).abs() < 1e-6);
        assert!((legacy.voice.speaker_threshold - DEFAULT_VOICE_SPEAKER_THRESHOLD).abs() < 1e-6);
        assert_eq!(legacy.voice.stt_base_url, DEFAULT_VOICE_STT_BASE_URL);
        assert_eq!(legacy.voice.stt_model, DEFAULT_VOICE_STT_MODEL);
        assert_eq!(legacy.voice.local_whisper.model, LocalWhisperModel::SmallQ5);
        assert_eq!(
            legacy.voice.local_whisper.idle_timeout_secs,
            DEFAULT_LOCAL_WHISPER_IDLE_TIMEOUT_SECS
        );
        assert_eq!(
            legacy.voice.local_whisper.language,
            DEFAULT_LOCAL_WHISPER_LANGUAGE
        );

        // Extreme values clamp cleanly and blank strings restore defaults.
        legacy.voice.wakeword_threshold = 9.9;
        legacy.voice.speaker_threshold = f32::NAN;
        legacy.voice.stt_base_url = "   ".to_owned();
        legacy.voice.stt_model = "".to_owned();
        legacy.voice.hey_veil_model_url = "  https://example.com/hey_veil.onnx  ".to_owned();
        legacy.voice.local_whisper.idle_timeout_secs = 5;
        legacy.voice.local_whisper.language = "   ".to_owned();
        legacy.sanitize();
        assert!((legacy.voice.wakeword_threshold - 0.99).abs() < 1e-6);
        assert!((legacy.voice.speaker_threshold - DEFAULT_VOICE_SPEAKER_THRESHOLD).abs() < 1e-6);
        assert_eq!(legacy.voice.stt_base_url, DEFAULT_VOICE_STT_BASE_URL);
        assert_eq!(legacy.voice.stt_model, DEFAULT_VOICE_STT_MODEL);
        assert_eq!(
            legacy.voice.hey_veil_model_url,
            "https://example.com/hey_veil.onnx"
        );
        assert_eq!(
            legacy.voice.local_whisper.idle_timeout_secs,
            MIN_LOCAL_WHISPER_IDLE_TIMEOUT_SECS
        );
        assert_eq!(
            legacy.voice.local_whisper.language,
            DEFAULT_LOCAL_WHISPER_LANGUAGE
        );
        assert_eq!(
            LocalWhisperModel::SmallQ5.file_name(),
            "ggml-small-q5_1.bin"
        );
        assert_eq!(
            LocalWhisperModel::LargeV3TurboQ5.file_name(),
            "ggml-large-v3-turbo-q5_0.bin"
        );
        assert_eq!(LocalWhisperModel::SmallQ5.sha256().len(), 64);
        assert_eq!(LocalWhisperModel::LargeV3TurboQ5.sha256().len(), 64);
        Ok(())
    }

    #[test]
    fn quick_links_defaults_validation_and_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        // Legacy config without `quick_links` populates YT Music, YouTube, Spotify.
        let mut legacy: AppConfig = toml::from_str("autostart = false\n")?;
        legacy.sanitize();
        assert_eq!(legacy.quick_links.len(), 3);
        assert_eq!(legacy.quick_links[0].title, "YT Music");
        assert_eq!(legacy.quick_links[1].title, "YouTube");
        assert_eq!(legacy.quick_links[2].title, "Spotify");

        // Unsafe URL schemes are rejected; schemeless domains receive `https://`.
        assert_eq!(normalize_quick_link_url("javascript:alert(1)"), None);
        assert_eq!(normalize_quick_link_url("file:///C:/Windows"), None);
        assert_eq!(
            normalize_quick_link_url("github.com/explore"),
            Some("https://github.com/explore".to_owned())
        );

        let added = legacy.add_quick_link("GitHub", "github.com");
        assert!(added.is_some());
        assert_eq!(legacy.quick_links.len(), 4);
        assert_eq!(legacy.quick_links[3].accent_hex, "#8B5CF6");

        let serialized = toml::to_string(&legacy)?;
        let mut reloaded: AppConfig = toml::from_str(&serialized)?;
        reloaded.sanitize();
        assert_eq!(reloaded.quick_links, legacy.quick_links);

        assert!(reloaded.remove_quick_link("github"));
        assert_eq!(reloaded.quick_links.len(), 3);
        Ok(())
    }
}
