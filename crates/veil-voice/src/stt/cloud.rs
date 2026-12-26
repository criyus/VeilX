//! OpenAI / Groq compatible cloud transcription client (`POST {base_url}/audio/transcriptions`).

use std::fmt;
use std::time::Duration;

use reqwest::multipart::{Form, Part};
use serde::Deserialize;

use crate::stt::SttProvider;
use crate::wav::encode_pcm16_wav;
use crate::VoiceError;

/// Default Groq OpenAI-compatible API base URL.
pub const DEFAULT_GROQ_BASE_URL: &str = "https://api.groq.com/openai/v1";

/// Default Whisper model used by the cloud STT provider.
pub const DEFAULT_STT_MODEL: &str = "whisper-large-v3-turbo";

/// Default transcription language (`tr`).
pub const DEFAULT_STT_LANGUAGE: &str = "tr";

/// Default VeilX domain vocabulary prompt to improve recognition of Turkish/system commands.
pub const DEFAULT_VEILX_PROMPT: &str = "VeilX, parlaklık, ses, odak modu, gece ışığı, Bluetooth, Wi-Fi, pil modu, performans modu, zamanlayıcı";

/// Known wake-phrase prefixes that occasionally leak into the beginning of STT output
/// (ordered longest-first so compound phrases match before single tokens).
const LEADING_WAKE_PREFIXES: [&str; 6] = [
    "hey veil",
    "hey veyl",
    "veyil",
    "veil",
    "veyl",
    "vili",
];

/// Converts a single character to lowercase with Turkish-safe `'İ'` handling,
/// skipping combining dot above (`\u{0307}`).
fn push_turkish_lower_char(ch: char, out: &mut String) {
    if ch == 'İ' {
        out.push('i');
        return;
    }
    for lc in ch.to_lowercase() {
        if lc != '\u{0307}' {
            out.push(lc);
        }
    }
}

/// Strips a leading wake-word phrase (e.g. `"hey veil"`, `"hey veyl"`, `"veil"`, `"veyl"`,
/// `"vili"`, `"veyil"`) and any immediately following whitespace or punctuation from the
/// start of a transcript while enforcing a word boundary so normal words (e.g. `"Vilayet"`)
/// are never altered.
#[must_use]
pub fn strip_leading_wake_phrase(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    // Build a lowercase projection alongside exact byte end offsets into `trimmed`
    // so slicing preserves original casing and UTF-8 boundaries safely.
    let mut lower = String::with_capacity(trimmed.len());
    let mut byte_ends: Vec<usize> = Vec::with_capacity(trimmed.len());

    for (idx, ch) in trimmed.char_indices() {
        let end = idx + ch.len_utf8();
        let before_len = lower.len();
        push_turkish_lower_char(ch, &mut lower);
        let added = lower.len() - before_len;
        for _ in 0..added {
            byte_ends.push(end);
        }
    }

    for prefix in LEADING_WAKE_PREFIXES {
        if let Some(after_lower) = lower.strip_prefix(prefix) {
            // Word boundary check: next character (if any) must not be alphanumeric.
            if after_lower
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric)
            {
                continue;
            }
            let cut_byte = if prefix.is_empty() {
                0
            } else {
                byte_ends.get(prefix.len() - 1).copied().unwrap_or(0)
            };
            let rest = trimmed
                .get(cut_byte..)
                .unwrap_or("")
                .trim_start_matches(|c: char| {
                    c.is_whitespace() || matches!(c, ',' | '.' | ':' | ';' | '-' | '—' | '!' | '?')
                })
                .trim();
            return rest.to_owned();
        }
    }

    trimmed.to_owned()
}

/// Known Whisper silence hallucination phrases (YouTube / subtitle closings) filtered out
/// when the normalized transcript matches verbatim.
const WHISPER_SILENCE_HALLUCINATIONS: [&str; 6] = [
    "bir sonraki videoda görüşmek üzere",
    "izlediğiniz için teşekkürler",
    "abone olmayı unutmayın",
    "altyazı m.k.",
    "thank you for watching",
    "thanks for watching",
];

/// Normalizes text for exact hallucination matching: lowercase (Turkish-safe `İ`), strips
/// combining dot accents and punctuation, and collapses whitespace to single ASCII spaces.
fn normalize_for_hallucination_check(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;

    for ch in text.chars() {
        if ch == 'İ' {
            out.push('i');
            prev_space = false;
            continue;
        }
        for lc in ch.to_lowercase() {
            // Strip combining dot above (produced by Rust's lowercase of 'İ' if any)
            if lc == '\u{0307}' {
                continue;
            }
            if lc.is_alphanumeric() {
                out.push(lc);
                prev_space = false;
            } else if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        }
    }

    out.trim_end().to_owned()
}

/// Filters known Whisper silence hallucinations. Returns an empty string if the normalized
/// transcript matches a known YouTube/subtitle closing verbatim; otherwise returns trimmed text.
#[must_use]
pub fn filter_whisper_hallucination(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let normalized = normalize_for_hallucination_check(trimmed);
    for phrase in WHISPER_SILENCE_HALLUCINATIONS {
        if normalized == normalize_for_hallucination_check(phrase) {
            tracing::debug!("filtered Whisper silence hallucination: '{trimmed}'");
            return String::new();
        }
    }
    trimmed.to_owned()
}

/// Default HTTP request timeout for cloud STT calls.
const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

/// Configuration for [`CloudSttProvider`].
///
/// The `Debug` implementation always redacts `api_key` so secrets are never leaked into logs.
#[derive(Clone, PartialEq, Eq)]
pub struct CloudSttConfig {
    /// Base URL without trailing endpoint (e.g. `https://api.groq.com/openai/v1`).
    pub base_url: String,
    /// Bearer API key. Never logged or printed.
    pub api_key: String,
    /// Transcription model identifier (e.g. `whisper-large-v3-turbo`).
    pub model: String,
    /// ISO-639-1 language hint (default `"tr"`).
    pub language: String,
    /// Optional domain vocabulary prompt.
    pub prompt: Option<String>,
    /// HTTP timeout for transcription requests.
    pub timeout: Duration,
}

impl Default for CloudSttConfig {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_GROQ_BASE_URL.to_owned(),
            api_key: String::new(),
            model: DEFAULT_STT_MODEL.to_owned(),
            language: DEFAULT_STT_LANGUAGE.to_owned(),
            prompt: Some(DEFAULT_VEILX_PROMPT.to_owned()),
            timeout: DEFAULT_HTTP_TIMEOUT,
        }
    }
}

impl fmt::Debug for CloudSttConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudSttConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("model", &self.model)
            .field("language", &self.language)
            .field("prompt", &self.prompt)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// OpenAI / Groq compatible multipart STT client.
#[derive(Clone)]
pub struct CloudSttProvider {
    config: CloudSttConfig,
    endpoint_url: String,
    client: reqwest::Client,
}

impl fmt::Debug for CloudSttProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudSttProvider")
            .field("config", &self.config)
            .field("endpoint_url", &self.endpoint_url)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct TranscriptionResponse {
    text: String,
}

impl CloudSttProvider {
    /// Creates a new [`CloudSttProvider`] after validating API key, model, and base URL.
    pub fn new(config: CloudSttConfig) -> Result<Self, VoiceError> {
        if config.api_key.trim().is_empty() {
            return Err(VoiceError::MissingApiKey);
        }
        if config.model.trim().is_empty() {
            return Err(VoiceError::InvalidConfig(
                "STT model name must not be empty".to_owned(),
            ));
        }

        let endpoint_url = build_transcriptions_url(&config.base_url)?;

        let client = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(|e| VoiceError::Http(e.to_string()))?;

        Ok(Self {
            config,
            endpoint_url,
            client,
        })
    }

    /// Returns the resolved transcription endpoint URL.
    #[must_use]
    pub fn endpoint_url(&self) -> &str {
        &self.endpoint_url
    }
}

impl SttProvider for CloudSttProvider {
    async fn transcribe(&self, pcm_16k: &[f32]) -> Result<String, VoiceError> {
        if self.config.api_key.trim().is_empty() {
            return Err(VoiceError::MissingApiKey);
        }

        let wav_bytes = encode_pcm16_wav(pcm_16k)?;

        let file_part = Part::bytes(wav_bytes)
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|e| VoiceError::Http(e.to_string()))?;

        let mut form = Form::new()
            .part("file", file_part)
            .text("model", self.config.model.clone());

        if !self.config.language.trim().is_empty() {
            form = form.text("language", self.config.language.clone());
        }

        if let Some(prompt) = self.config.prompt.as_deref() {
            let trimmed = prompt.trim();
            if !trimmed.is_empty() {
                form = form.text("prompt", trimmed.to_owned());
            }
        }

        let response = self
            .client
            .post(&self.endpoint_url)
            .bearer_auth(self.config.api_key.trim())
            .multipart(form)
            .send()
            .await
            .map_err(|e| VoiceError::Http(e.without_url().to_string()))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| VoiceError::Http(e.to_string()))?;

        if !status.is_success() {
            let preview: String = body.trim().chars().take(240).collect();
            return Err(VoiceError::ApiError {
                status: status.as_u16(),
                message: preview,
            });
        }

        let parsed: TranscriptionResponse = serde_json::from_str(&body)
            .map_err(|e| VoiceError::Http(format!("invalid STT JSON response: {e}")))?;

        let cleaned = strip_leading_wake_phrase(&parsed.text);
        Ok(filter_whisper_hallucination(&cleaned))
    }
}

fn build_transcriptions_url(base_url: &str) -> Result<String, VoiceError> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(VoiceError::InvalidConfig(
            "STT base_url must not be empty".to_owned(),
        ));
    }
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err(VoiceError::InvalidConfig(
            "STT base_url must start with http:// or https://".to_owned(),
        ));
    }
    if trimmed.ends_with("/audio/transcriptions") {
        return Ok(trimmed.to_owned());
    }
    Ok(format!("{trimmed}/audio/transcriptions"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_api_key_returns_missing_api_key_error() {
        let cfg = CloudSttConfig {
            api_key: "   ".to_owned(),
            ..CloudSttConfig::default()
        };
        let err = CloudSttProvider::new(cfg);
        assert!(matches!(err, Err(VoiceError::MissingApiKey)));
    }

    #[test]
    fn debug_formatting_redacts_api_key() {
        let secret = "gsk_super_secret_test_key_12345";
        let cfg = CloudSttConfig {
            api_key: secret.to_owned(),
            ..CloudSttConfig::default()
        };
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains(secret));
        assert!(rendered.contains("[REDACTED]"));
    }

    #[test]
    fn builds_transcriptions_endpoint_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            build_transcriptions_url("https://api.groq.com/openai/v1/")?,
            "https://api.groq.com/openai/v1/audio/transcriptions"
        );
        assert_eq!(
            build_transcriptions_url("https://api.openai.com/v1/audio/transcriptions")?,
            "https://api.openai.com/v1/audio/transcriptions"
        );
        assert!(matches!(
            build_transcriptions_url("ftp://example.com"),
            Err(VoiceError::InvalidConfig(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn empty_audio_fails_before_network_call() -> Result<(), Box<dyn std::error::Error>> {
        let provider = CloudSttProvider::new(CloudSttConfig {
            api_key: "mock-key-for-unit-test".to_owned(),
            base_url: "http://127.0.0.1:9".to_owned(),
            ..CloudSttConfig::default()
        })?;
        let err = provider.transcribe(&[]).await;
        assert!(matches!(err, Err(VoiceError::EmptyAudio)));
        Ok(())
    }

    #[test]
    fn whisper_hallucination_filter_blocks_known_closings_and_preserves_real_commands() {
        assert_eq!(
            filter_whisper_hallucination("Bir sonraki videoda görüşmek üzere."),
            ""
        );
        assert_eq!(
            filter_whisper_hallucination("  İzlediğiniz için teşekkürler! "),
            ""
        );
        assert_eq!(
            filter_whisper_hallucination("Abone olmayı unutmayın..."),
            ""
        );
        assert_eq!(filter_whisper_hallucination("Altyazı M.K."), "");
        assert_eq!(filter_whisper_hallucination("Thank you for watching!"), "");
        assert_eq!(filter_whisper_hallucination("Thanks for watching."), "");

        // Genuine commands must NOT be stripped.
        assert_eq!(
            filter_whisper_hallucination("Saat kaç?"),
            "Saat kaç?"
        );
        assert_eq!(
            filter_whisper_hallucination("Parlaklığı yüzde elli yap."),
            "Parlaklığı yüzde elli yap."
        );
    }

    #[test]
    fn strip_leading_wake_phrase_removes_prefixes_and_preserves_real_words() {
        assert_eq!(strip_leading_wake_phrase("Hey Veil, saat kaç?"), "saat kaç?");
        assert_eq!(strip_leading_wake_phrase("Hey Veyl saat kaç"), "saat kaç");
        assert_eq!(strip_leading_wake_phrase("Veil, sesi kıs"), "sesi kıs");
        assert_eq!(
            strip_leading_wake_phrase("Veyl: odak modunu aç"),
            "odak modunu aç"
        );
        assert_eq!(strip_leading_wake_phrase("Vili, Saat Kaç"), "Saat Kaç");
        assert_eq!(
            strip_leading_wake_phrase("Veyil, hava durumu"),
            "hava durumu"
        );
        assert_eq!(strip_leading_wake_phrase("VİLİ, saat kaç"), "saat kaç");
        assert_eq!(strip_leading_wake_phrase("Hey Veil."), "");
        // Combined with hallucination filter: prefix stripped, then closing filtered.
        assert_eq!(
            filter_whisper_hallucination(&strip_leading_wake_phrase(
                "Vili, bir sonraki videoda görüşmek üzere."
            )),
            ""
        );
        // Word boundaries and non-wake words must be preserved untouched.
        assert_eq!(
            strip_leading_wake_phrase("Vilayet binası nerede?"),
            "Vilayet binası nerede?"
        );
        assert_eq!(strip_leading_wake_phrase("Saat kaç?"), "Saat kaç?");
    }
}
