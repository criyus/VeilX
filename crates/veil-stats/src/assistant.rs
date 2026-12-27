#![forbid(unsafe_code)]

//! On-demand OpenAI-compatible (`/v1/chat/completions`) assistant HTTP client
//! with provider-wide URL normalization, automatic `response_format` 400/422 retry,
//! targeted primary -> fallback failover, and single-shot connection testing.
//!
//! Zero background load: runs strictly when invoked by user interaction on a worker thread.

use std::collections::HashSet;
use std::fmt;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use veil_core::{
    normalize_chat_completions_url, normalize_models_endpoint_urls, parse_assistant_response,
    AssistantCommand, AssistantProfile, ASSISTANT_COMPACT_SYSTEM_PROMPT, ASSISTANT_SYSTEM_PROMPT,
};

const MAX_PROVIDER_ERROR_CHARS: usize = 140;

static NO_RESPONSE_FORMAT_URLS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn no_response_format_cache() -> &'static Mutex<HashSet<String>> {
    NO_RESPONSE_FORMAT_URLS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn should_send_response_format(normalized_url: &str) -> bool {
    let key = normalized_url.trim().to_ascii_lowercase();
    if key.contains("generativelanguage.googleapis.com") {
        return false;
    }
    match no_response_format_cache().lock() {
        Ok(guard) => !guard.contains(&key),
        Err(poisoned) => !poisoned.into_inner().contains(&key),
    }
}

fn remember_no_response_format_url(normalized_url: &str) {
    let key = normalized_url.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    match no_response_format_cache().lock() {
        Ok(mut guard) => {
            guard.insert(key);
        }
        Err(poisoned) => {
            poisoned.into_inner().insert(key);
        }
    }
}

/// Resolved runtime request target combining a profile and its optional decrypted API key.
///
/// Custom `Debug` implementation permanently redacts `api_key` so secrets cannot leak into logs.
#[derive(Clone)]
pub struct AssistantRequestTarget {
    pub profile: AssistantProfile,
    pub api_key: Option<String>,
}

impl fmt::Debug for AssistantRequestTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AssistantRequestTarget")
            .field("profile_id", &self.profile.id)
            .field("profile_name", &self.profile.name)
            .field("provider_kind", &self.profile.provider_kind)
            .field("base_url", &self.profile.base_url)
            .field("model", &self.profile.model)
            .field("timeout_secs", &self.profile.timeout_secs)
            .field(
                "has_api_key",
                &self.api_key.as_ref().is_some_and(|k| !k.is_empty()),
            )
            .finish()
    }
}

/// Successful assistant invocation containing the parsed action/reply and routing metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantCallSuccess {
    pub command: AssistantCommand,
    pub used_profile_name: String,
    pub used_fallback: bool,
    pub latency_ms: u64,
}

/// Result of a one-shot Settings "Bağlantıyı Test Et" probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CallFailure {
    message: String,
    /// `true` strictly for transient/connectivity failures (network, timeout, 429, 5xx)
    /// where falling over to the configured fallback profile is appropriate.
    allow_fallback: bool,
}

/// Normalizes a profile `base_url` into the full `/chat/completions` endpoint URL.
pub fn build_chat_completions_url(base_url: &str) -> Result<String, String> {
    normalize_chat_completions_url(base_url)
}

/// Strips a leading `models/` prefix (e.g. Google Gemini `/v1beta/openai/models`) and trims whitespace.
pub fn normalize_model_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("models/") {
        trimmed[7..].trim().to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Returns `true` when the models endpoint belongs to Anthropic and needs `x-api-key` +
/// `anthropic-version` headers in addition to `Authorization: Bearer`.
pub fn uses_anthropic_headers(models_url: &str) -> bool {
    models_url.to_ascii_lowercase().contains("api.anthropic.com")
}

fn dedup_and_sort_models(models: &mut Vec<String>) {
    models.sort_by(|a, b| {
        a.to_ascii_lowercase()
            .cmp(&b.to_ascii_lowercase())
            .then_with(|| a.cmp(b))
    });
    models.dedup();
}

/// Extracts `data[].id` model names from an OpenAI-compatible `/v1/models` JSON response,
/// strips any `models/` prefix, deduplicates, and sorts alphabetically.
/// Returns `None` if the payload is not a valid OpenAI models envelope (`data` array missing).
pub fn parse_openai_models_json(json_body: &str) -> Option<Vec<String>> {
    let root: Value = serde_json::from_str(json_body).ok()?;
    let data = root.get("data")?.as_array()?;
    let mut models = Vec::new();
    for item in data {
        if let Some(raw_id) = item.get("id").and_then(Value::as_str) {
            let id = normalize_model_id(raw_id);
            if !id.is_empty() {
                models.push(id);
            }
        }
    }
    dedup_and_sort_models(&mut models);
    Some(models)
}

/// Extracts `models[].name` model names from an Ollama `/api/tags` JSON response,
/// strips any `models/` prefix, deduplicates, and sorts alphabetically.
pub fn parse_ollama_tags_json(json_body: &str) -> Option<Vec<String>> {
    let root: Value = serde_json::from_str(json_body).ok()?;
    let arr = root.get("models")?.as_array()?;
    let mut models = Vec::new();
    for item in arr {
        if let Some(raw_name) = item.get("name").and_then(Value::as_str) {
            let name = normalize_model_id(raw_name);
            if !name.is_empty() {
                models.push(name);
            }
        }
    }
    dedup_and_sort_models(&mut models);
    Some(models)
}

fn is_loopback_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("://127.0.0.1")
        || lower.contains("://localhost")
        || lower.contains("://[::1]")
}

/// Performs a single on-demand query against any Local or Cloud OpenAI-compatible provider
/// (`GET <v1_root>/models`, with Ollama `/api/tags` fallback for local Ollama) to list models.
///
/// Never logs or includes the API key in error messages.
pub fn list_provider_models(
    base_url: &str,
    api_key: Option<&str>,
    timeout_secs: u64,
) -> Result<Vec<String>, String> {
    let (models_url, ollama_tags_url) = normalize_models_endpoint_urls(base_url)?;
    let timeout = Duration::from_secs(timeout_secs.clamp(1, 10));
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(timeout)
        .timeout_read(timeout)
        .timeout_write(timeout)
        .build();

    let mut req = agent
        .get(&models_url)
        .set("Accept", "application/json")
        .set("User-Agent", concat!("VeilX/", env!("CARGO_PKG_VERSION")));

    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.set("Authorization", &format!("Bearer {key}"));
        if uses_anthropic_headers(&models_url) {
            req = req
                .set("x-api-key", key)
                .set("anthropic-version", "2023-06-01");
        }
    }

    let mut valid_empty_openai = false;
    let mut primary_error: Option<String> = None;

    match req.call() {
        Ok(resp) => {
            if let Ok(body) = resp.into_string() {
                if let Some(models) = parse_openai_models_json(&body) {
                    if !models.is_empty() {
                        return Ok(models);
                    }
                    valid_empty_openai = true;
                }
            }
        }
        Err(ureq::Error::Status(401 | 403, _)) => {
            return Err("API anahtarı geçersiz".to_owned());
        }
        Err(ureq::Error::Status(code, resp)) => {
            let detail = extract_http_error_detail(code, &resp.into_string().unwrap_or_default());
            primary_error = Some(classify_http_status(code, detail.as_deref()).message);
        }
        Err(ureq::Error::Transport(_)) => {}
    }

    if let Some(tags_url) = ollama_tags_url {
        if let Ok(resp) = agent
            .get(&tags_url)
            .set("Accept", "application/json")
            .set("User-Agent", concat!("VeilX/", env!("CARGO_PKG_VERSION")))
            .call()
        {
            if let Ok(body) = resp.into_string() {
                if let Some(models) = parse_ollama_tags_json(&body) {
                    return Ok(models);
                }
            }
        }
    }

    if valid_empty_openai {
        Ok(Vec::new())
    } else if let Some(err_msg) = primary_error {
        Err(err_msg)
    } else if is_loopback_url(&models_url) {
        Err("Yerel sunucu bulunamadı".to_owned())
    } else {
        Err("Model listesi alınamadı".to_owned())
    }
}

/// Convenience wrapper for local servers without authentication.
pub fn list_local_models(base_url: &str, timeout_secs: u64) -> Result<Vec<String>, String> {
    list_provider_models(base_url, None, timeout_secs.clamp(1, 3))
}

/// Extracts `choices[0].message.content` from an OpenAI-compatible JSON response payload.
pub fn extract_openai_message_content(json_body: &str) -> Option<String> {
    let root: Value = serde_json::from_str(json_body).ok()?;
    let content = root
        .get("choices")?
        .as_array()?
        .first()?
        .get("message")?
        .get("content")?;

    if let Some(text) = content.as_str() {
        return Some(text.to_owned());
    }
    if let Some(parts) = content.as_array() {
        let mut combined = String::new();
        for part in parts {
            if let Some(t) = part.get("text").and_then(Value::as_str) {
                combined.push_str(t);
            }
        }
        if !combined.is_empty() {
            return Some(combined);
        }
    }
    None
}

#[derive(Debug, Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Debug, Serialize)]
struct ResponseFormat<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
}

#[derive(Debug, Serialize)]
struct ChatCompletionsRequest<'a> {
    model: &'a str,
    messages: [ChatMessage<'a>; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<ResponseFormat<'a>>,
}

/// Builds the serialized JSON body for `/chat/completions`, guaranteeing zero `null` fields
/// (`skip_serializing_if = "Option::is_none"`) and unconditionally omitting `response_format`
/// for `generativelanguage.googleapis.com` endpoints.
pub fn build_chat_request_body(
    normalized_url: &str,
    model: &str,
    user_prompt: &str,
    allow_response_format: bool,
) -> Result<String, String> {
    build_chat_request_body_with_max_tokens(
        normalized_url,
        model,
        user_prompt,
        allow_response_format,
        None,
    )
}

/// Builds the serialized JSON body for `/chat/completions` with an optional `max_tokens` cap
/// (for general providers using full [`ASSISTANT_SYSTEM_PROMPT`] while keeping zero `null` fields).
pub fn build_chat_request_body_with_max_tokens(
    normalized_url: &str,
    model: &str,
    user_prompt: &str,
    allow_response_format: bool,
    max_tokens: Option<u32>,
) -> Result<String, String> {
    let include_rf = allow_response_format && should_send_response_format(normalized_url);
    let request = ChatCompletionsRequest {
        model,
        messages: [
            ChatMessage {
                role: "system",
                content: ASSISTANT_SYSTEM_PROMPT,
            },
            ChatMessage {
                role: "user",
                content: user_prompt,
            },
        ],
        temperature: Some(0.2),
        max_tokens,
        response_format: include_rf.then_some(ResponseFormat {
            kind: "json_object",
        }),
    };
    serde_json::to_string(&request).map_err(|_| "İstek JSON gövdesi oluşturulamadı.".to_owned())
}

/// Builds the deterministic, hallucination-locked `/v1/chat/completions` request body strictly
/// for `AssistantProviderPreset::VeilXBuiltin` (`VeilX-Assistant-9B-v4.1` via `llama-server.exe`):
/// - Compact Turkish system prompt ([`ASSISTANT_COMPACT_SYSTEM_PROMPT`], ~212 tokens)
/// - `temperature: 0.0` (greedy deterministic decoding)
/// - `response_format: { "type": "json_object" }` (enforces valid JSON grammar)
/// - `max_tokens` cap (typically `256`) and zero `null` fields.
pub fn build_builtin_chat_request_body(
    model: &str,
    user_prompt: &str,
    max_tokens: u32,
) -> Result<String, String> {
    let request = ChatCompletionsRequest {
        model,
        messages: [
            ChatMessage {
                role: "system",
                content: ASSISTANT_COMPACT_SYSTEM_PROMPT,
            },
            ChatMessage {
                role: "user",
                content: user_prompt,
            },
        ],
        temperature: Some(0.0),
        max_tokens: Some(max_tokens),
        response_format: Some(ResponseFormat {
            kind: "json_object",
        }),
    };
    serde_json::to_string(&request).map_err(|_| "İstek JSON gövdesi oluşturulamadı.".to_owned())
}

fn truncate_error_chars(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut out: String = collapsed
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect();
    out.push('…');
    out
}

/// Safely extracts a concise single-line provider error message from OpenAI (`{"error":{"message":...}}`)
/// or Gemini array (`[{"error":{"message":...}}]`) JSON payloads. Returns `None` for empty/HTML bodies.
pub fn extract_provider_error_message(body: &str) -> Option<String> {
    let root: Value = serde_json::from_str(body).ok()?;
    let raw_msg = root
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| {
            root.as_array()
                .and_then(|arr| arr.first())
                .and_then(|item| item.get("error"))
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
        })
        .or_else(|| root.get("message").and_then(Value::as_str))?;

    let cleaned = truncate_error_chars(raw_msg, MAX_PROVIDER_ERROR_CHARS);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn classify_http_status(code: u16, detail: Option<&str>) -> CallFailure {
    let detail_clean = detail.map(str::trim).filter(|s| !s.is_empty());
    match code {
        401 | 403 => CallFailure {
            message: match detail_clean {
                Some(msg) => format!("API anahtarı geçersiz veya yetkisiz ({code}): {msg}"),
                None => "API anahtarı geçersiz veya yetkisiz.".to_owned(),
            },
            allow_fallback: false,
        },
        404 => CallFailure {
            message: match detail_clean {
                Some(msg) => format!("Model adı veya Base URL bulunamadı (404): {msg}"),
                None => "Model adı veya Base URL bulunamadı (404).".to_owned(),
            },
            allow_fallback: false,
        },
        429 => CallFailure {
            message: match detail_clean {
                Some(msg) => format!("Hız limiti aşıldı (429): {msg}"),
                None => "Hız limiti aşıldı, biraz sonra tekrar deneyin (429).".to_owned(),
            },
            allow_fallback: true,
        },
        503 => CallFailure {
            message: match detail_clean {
                Some(msg) => format!("Sağlayıcı yoğun (503): {msg}"),
                None => "Sağlayıcı yoğun, biraz sonra tekrar deneyin (503).".to_owned(),
            },
            allow_fallback: true,
        },
        500..=599 => CallFailure {
            message: match detail_clean {
                Some(msg) => format!("Sunucu hatası ({code}): {msg}"),
                None => "Sağlayıcı sunucu hatası (5xx).".to_owned(),
            },
            allow_fallback: true,
        },
        _ => CallFailure {
            message: match detail_clean {
                Some(msg) => format!("İstek reddedildi (HTTP {code}): {msg}"),
                None => format!("İstek reddedildi (HTTP {code})."),
            },
            allow_fallback: false,
        },
    }
}

fn extract_http_error_detail(code: u16, body: &str) -> Option<String> {
    if let Some(parsed) = extract_provider_error_message(body) {
        return Some(parsed);
    }
    if (500..=599).contains(&code) {
        let raw_snippet = truncate_error_chars(body, MAX_PROVIDER_ERROR_CHARS);
        if !raw_snippet.is_empty() {
            return Some(raw_snippet);
        }
    }
    None
}

fn classify_http_error_response(code: u16, response: ureq::Response) -> CallFailure {
    let body = response.into_string().unwrap_or_default();
    let detail = extract_http_error_detail(code, &body);
    classify_http_status(code, detail.as_deref())
}

fn classify_transport_error(err: &ureq::Transport) -> CallFailure {
    let kind_str = format!("{:?}", err.kind());
    let lower_msg = err.to_string().to_ascii_lowercase();
    if kind_str.contains("Timeout") || lower_msg.contains("timed out") {
        CallFailure {
            message: "İstek zaman aşımına uğradı.".to_owned(),
            allow_fallback: true,
        }
    } else {
        CallFailure {
            message: "Sunucuya bağlanılamadı (yerel sunucu kapalı olabilir).".to_owned(),
            allow_fallback: true,
        }
    }
}

fn execute_post(
    agent: &ureq::Agent,
    url: &str,
    api_key: Option<&str>,
    json_body: &str,
) -> Result<ureq::Response, Box<ureq::Error>> {
    let mut req = agent
        .post(url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .set("User-Agent", concat!("VeilX/", env!("CARGO_PKG_VERSION")));

    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        req = req.set("Authorization", &format!("Bearer {key}"));
    }

    req.send_string(json_body).map_err(Box::new)
}

fn call_single_target(
    target: &AssistantRequestTarget,
    user_prompt: &str,
) -> Result<(String, u64), CallFailure> {
    let url = normalize_chat_completions_url(&target.profile.base_url).map_err(|msg| {
        CallFailure {
            message: msg,
            allow_fallback: false,
        }
    })?;

    let timeout = Duration::from_secs(target.profile.timeout_secs.clamp(3, 120));
    let connect_timeout = timeout.min(Duration::from_secs(8));
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(connect_timeout)
        .timeout_read(timeout)
        .timeout_write(connect_timeout)
        .build();

    let started = Instant::now();
    let use_response_format = should_send_response_format(&url);
    let first_body = build_chat_request_body(&url, &target.profile.model, user_prompt, use_response_format)
        .map_err(|message| CallFailure {
            message,
            allow_fallback: false,
        })?;
    let first_attempt = execute_post(&agent, &url, target.api_key.as_deref(), &first_body);

    let response = match first_attempt {
        Ok(resp) => resp,
        // Smart `response_format` fallback: when a non-cached endpoint rejects `json_object`
        // with 400 or 422, cache the URL for the rest of the session and retry ONCE without it.
        Err(err) if use_response_format && matches!(*err, ureq::Error::Status(400 | 422, _)) => {
            remember_no_response_format_url(&url);
            let retry_body = build_chat_request_body(&url, &target.profile.model, user_prompt, false)
                .map_err(|message| CallFailure {
                    message,
                    allow_fallback: false,
                })?;
            match execute_post(&agent, &url, target.api_key.as_deref(), &retry_body) {
                Ok(resp) => resp,
                Err(retry_err) => match *retry_err {
                    ureq::Error::Status(code, resp) => {
                        return Err(classify_http_error_response(code, resp));
                    }
                    ureq::Error::Transport(t_err) => return Err(classify_transport_error(&t_err)),
                },
            }
        }
        Err(err) => match *err {
            ureq::Error::Status(code, resp) => {
                return Err(classify_http_error_response(code, resp));
            }
            ureq::Error::Transport(t_err) => return Err(classify_transport_error(&t_err)),
        },
    };

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let body_text = response.into_string().map_err(|_| CallFailure {
        message: "Sunucu yanıtı okunamadı.".to_owned(),
        allow_fallback: true,
    })?;

    let content = extract_openai_message_content(&body_text).ok_or_else(|| CallFailure {
        message: "Geçersiz OpenAI yanıtı — uç noktayı kontrol edin.".to_owned(),
        allow_fallback: false,
    })?;

    Ok((content, elapsed_ms))
}

/// Sends a user command to the active profile, automatically falling back to the optional
/// fallback profile strictly on network, timeout, rate-limit (429), or 5xx errors.
pub fn send_assistant_prompt(
    primary: &AssistantRequestTarget,
    fallback: Option<&AssistantRequestTarget>,
    user_prompt: &str,
) -> Result<AssistantCallSuccess, String> {
    let trimmed = user_prompt.trim();
    if trimmed.is_empty() {
        return Err("Boş komut gönderilemez.".to_owned());
    }

    match call_single_target(primary, trimmed) {
        Ok((raw_content, latency_ms)) => Ok(AssistantCallSuccess {
            command: parse_assistant_response(&raw_content),
            used_profile_name: primary.profile.name.clone(),
            used_fallback: false,
            latency_ms,
        }),
        Err(primary_err) => {
            if primary_err.allow_fallback {
                if let Some(fb) = fallback {
                    return match call_single_target(fb, trimmed) {
                        Ok((raw_content, latency_ms)) => Ok(AssistantCallSuccess {
                            command: parse_assistant_response(&raw_content),
                            used_profile_name: fb.profile.name.clone(),
                            used_fallback: true,
                            latency_ms,
                        }),
                        Err(fb_err) => Err(format!(
                            "{}: {} (Yedek {}: {})",
                            primary.profile.name, primary_err.message, fb.profile.name, fb_err.message
                        )),
                    };
                }
            }
            Err(format!("{} — {}", primary.profile.name, primary_err.message))
        }
    }
}

/// Fast connection-test timeout cap in seconds (keeps Settings tests snappy and bounded).
const TEST_CONNECTION_TIMEOUT_SECS: u64 = 4;

fn simplify_test_error_message(raw: &str, is_local: bool) -> String {
    let lower = raw.to_ascii_lowercase();
    if is_local {
        return "Yerel sunucu kapalı".to_owned();
    }
    if lower.contains("401")
        || lower.contains("403")
        || lower.contains("geçersiz")
        || lower.contains("yetkisiz")
        || lower.contains("unauthorized")
        || lower.contains("invalid api key")
    {
        "Anahtar geçersiz".to_owned()
    } else if lower.contains("429") || lower.contains("limit") || lower.contains("kota") {
        "İstek limiti aşıldı".to_owned()
    } else {
        "Sunucuya ulaşılamadı".to_owned()
    }
}

/// Sends a fast diagnostic connectivity check (capped at 4 seconds) for a Local or Cloud profile
/// and returns plain Turkish status text (`"Yerel sunucu hazır"`, `"Yerel sunucu kapalı"`,
/// `"Bağlandı"`, `"Anahtar geçersiz"`, or `"Sunucuya ulaşılamadı"`).
pub fn test_assistant_profile(target: &AssistantRequestTarget) -> AssistantTestResult {
    let is_local = target.profile.provider_kind == veil_core::AssistantProviderKind::Local;
    let base_url = target.profile.base_url.trim();
    if base_url.is_empty() {
        return AssistantTestResult {
            ok: false,
            latency_ms: 0,
            message: if is_local {
                "Yerel sunucu kapalı".to_owned()
            } else {
                "Sunucu adresi boş".to_owned()
            },
        };
    }

    let started = Instant::now();

    // Local servers NEVER require an API key; probe `/models` (or Ollama `/api/tags`) directly.
    if is_local {
        return match list_provider_models(base_url, None, TEST_CONNECTION_TIMEOUT_SECS) {
            Ok(_) => AssistantTestResult {
                ok: true,
                latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
                message: "Yerel sunucu hazır".to_owned(),
            },
            Err(_) => AssistantTestResult {
                ok: false,
                latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
                message: "Yerel sunucu kapalı".to_owned(),
            },
        };
    }

    // Cloud providers require a non-empty API key.
    let has_key = target
        .api_key
        .as_deref()
        .is_some_and(|k| !k.trim().is_empty());
    if !has_key {
        return AssistantTestResult {
            ok: false,
            latency_ms: 0,
            message: "Anahtar geçersiz".to_owned(),
        };
    }

    // Fast path: lightweight `/models` auth & reachability check (<= 4s, zero token spend).
    match list_provider_models(base_url, target.api_key.as_deref(), TEST_CONNECTION_TIMEOUT_SECS) {
        Ok(_) => {
            return AssistantTestResult {
                ok: true,
                latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
                message: "Bağlandı".to_owned(),
            };
        }
        Err(err) if err.to_ascii_lowercase().contains("geçersiz") => {
            return AssistantTestResult {
                ok: false,
                latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
                message: "Anahtar geçersiz".to_owned(),
            };
        }
        Err(_) => {
            // Fall through to a short 4-second chat completion check for custom proxies without `/models`.
        }
    }

    let mut fast_target = target.clone();
    fast_target.profile.timeout_secs = TEST_CONNECTION_TIMEOUT_SECS;
    if fast_target.profile.model.trim().is_empty() {
        fast_target.profile.model = fast_target.profile.provider_preset.model_placeholder().to_owned();
    }

    match call_single_target(
        &fast_target,
        "Bağlantı testi: Kısa bir selamlama ile chat aksiyonu döndür.",
    ) {
        Ok((raw_content, latency_ms)) => {
            let _ = parse_assistant_response(&raw_content);
            AssistantTestResult {
                ok: true,
                latency_ms,
                message: "Bağlandı".to_owned(),
            }
        }
        Err(err) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
            AssistantTestResult {
                ok: false,
                latency_ms: elapsed_ms,
                message: simplify_test_error_message(&err.message, false),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_chat_completions_urls_cleanly() {
        assert_eq!(
            build_chat_completions_url("http://127.0.0.1:8080").as_deref(),
            Ok("http://127.0.0.1:8080/v1/chat/completions")
        );
        assert_eq!(
            build_chat_completions_url("http://127.0.0.1:8080/v1").as_deref(),
            Ok("http://127.0.0.1:8080/v1/chat/completions")
        );
        assert_eq!(
            build_chat_completions_url("https://api.groq.com/openai/v1").as_deref(),
            Ok("https://api.groq.com/openai/v1/chat/completions")
        );
        assert_eq!(
            build_chat_completions_url("https://generativelanguage.googleapis.com/v1beta/openai")
                .as_deref(),
            Ok("https://generativelanguage.googleapis.com/v1beta/openai/chat/completions")
        );
        assert_eq!(
            build_chat_completions_url("http://localhost:11434/v1/chat/completions").as_deref(),
            Ok("http://localhost:11434/v1/chat/completions")
        );
    }

    #[test]
    fn classifies_http_errors_and_fallback_policy_safely() {
        let e401 = classify_http_status(401, None);
        assert!(!e401.allow_fallback);
        assert_eq!(e401.message, "API anahtarı geçersiz veya yetkisiz.");

        let e404 = classify_http_status(404, None);
        assert!(!e404.allow_fallback);
        assert_eq!(e404.message, "Model adı veya Base URL bulunamadı (404).");

        let e429 = classify_http_status(429, None);
        assert!(e429.allow_fallback);
        assert_eq!(
            e429.message,
            "Hız limiti aşıldı, biraz sonra tekrar deneyin (429)."
        );

        let e503 = classify_http_status(503, Some("The model is overloaded"));
        assert!(e503.allow_fallback);
        assert_eq!(e503.message, "Sağlayıcı yoğun (503): The model is overloaded");

        let e500 = classify_http_status(500, Some("Internal upstream failure"));
        assert!(e500.allow_fallback);
        assert_eq!(e500.message, "Sunucu hatası (500): Internal upstream failure");

        let e502_plain = classify_http_status(502, None);
        assert!(e502_plain.allow_fallback);
        assert_eq!(e502_plain.message, "Sağlayıcı sunucu hatası (5xx).");
    }

    #[test]
    fn gemini_url_skips_response_format_and_cache_prevents_double_requests() {
        let gemini_url =
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions";
        assert!(!should_send_response_format(gemini_url));
        assert!(!should_send_response_format(
            "HTTPS://GENERATIVELANGUAGE.GOOGLEAPIS.COM/v1beta/openai/chat/completions"
        ));

        let custom_url = "http://127.0.0.1:19999/v1/chat/completions";
        assert!(should_send_response_format(custom_url));
        remember_no_response_format_url(custom_url);
        assert!(!should_send_response_format(custom_url));
    }

    #[test]
    fn extracts_provider_error_messages_from_object_array_and_ignores_html() {
        let openai_err = r#"{"error":{"message":"  Incorrect API key\nprovided.  ","type":"invalid_request_error"}}"#;
        assert_eq!(
            extract_provider_error_message(openai_err).as_deref(),
            Some("Incorrect API key provided.")
        );

        let gemini_arr_err = r#"[{"error":{"code":503,"message":"The model is overloaded","status":"UNAVAILABLE"}}]"#;
        assert_eq!(
            extract_provider_error_message(gemini_arr_err).as_deref(),
            Some("The model is overloaded")
        );

        let long_msg = format!(r#"{{"error":{{"message":"{}"}}}}"#, "A".repeat(220));
        let extracted = extract_provider_error_message(&long_msg).unwrap_or_default();
        assert_eq!(extracted.chars().count(), MAX_PROVIDER_ERROR_CHARS);
        assert!(extracted.ends_with('…'));

        assert_eq!(
            extract_provider_error_message("<html><body>502 Bad Gateway</body></html>"),
            None
        );
        assert_eq!(extract_provider_error_message(""), None);
    }

    #[test]
    fn extracts_string_and_multipart_openai_choices() {
        let single = r#"{"choices":[{"message":{"content":"{\"action\":\"chat\",\"params\":{},\"reply\":\"Selam\"}"}}]}"#;
        assert_eq!(
            extract_openai_message_content(single).as_deref(),
            Some(r#"{"action":"chat","params":{},"reply":"Selam"}"#)
        );

        let multipart = r#"{"choices":[{"message":{"content":[{"type":"text","text":"Merhaba "},{"type":"text","text":"dünya"}]}}]}"#;
        assert_eq!(
            extract_openai_message_content(multipart).as_deref(),
            Some("Merhaba dünya")
        );
    }

    #[test]
    fn debug_formatting_redacts_api_key() {
        let target = AssistantRequestTarget {
            profile: AssistantProfile::default_local(),
            api_key: Some("sk-super-secret-value-123".to_owned()),
        };
        let rendered = format!("{target:?}");
        assert!(!rendered.contains("sk-super-secret-value-123"));
        assert!(rendered.contains("has_api_key: true"));
    }

    #[test]
    fn parses_openai_models_and_ollama_tags_and_rejects_unrelated_html() {
        let openai = r#"{"object":"list","data":[{"id":"qwen2.5:7b"},{"id":"models/gemini-2.5-flash"},{"id":"llama3.2"},{"id":"gemini-2.5-flash"}]}"#;
        assert_eq!(
            parse_openai_models_json(openai),
            Some(vec![
                "gemini-2.5-flash".to_owned(),
                "llama3.2".to_owned(),
                "qwen2.5:7b".to_owned(),
            ])
        );

        let ollama = r#"{"models":[{"name":"mistral:latest"},{"name":"gemma3:4b"}]}"#;
        assert_eq!(
            parse_ollama_tags_json(ollama),
            Some(vec!["gemma3:4b".to_owned(), "mistral:latest".to_owned()])
        );

        assert_eq!(normalize_model_id("models/gemini-3.1-flash-lite"), "gemini-3.1-flash-lite");
        assert_eq!(normalize_model_id("MODELS/gpt-4o-mini"), "gpt-4o-mini");
        assert_eq!(normalize_model_id("  llama3.2  "), "llama3.2");

        assert!(uses_anthropic_headers("https://api.anthropic.com/v1/models"));
        assert!(uses_anthropic_headers("HTTPS://API.ANTHROPIC.COM/v1/models"));
        assert!(!uses_anthropic_headers("https://api.openai.com/v1/models"));
        assert!(!uses_anthropic_headers(
            "https://generativelanguage.googleapis.com/v1beta/openai/models"
        ));

        assert_eq!(parse_openai_models_json("<html><body>OK</body></html>"), None);
        assert_eq!(extract_openai_message_content("<html><body>OK</body></html>"), None);
    }

    #[test]
    fn gemini_request_body_omits_response_format_and_contains_no_null_fields() {
        let gemini_url =
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions";
        let raw_json =
            build_chat_request_body(gemini_url, "gemini-3.1-flash-lite", "merhaba", true)
                .unwrap_or_default();
        assert!(!raw_json.is_empty());
        assert!(!raw_json.contains("\"response_format\""));
        assert!(!raw_json.contains("\"max_tokens\""));
        assert!(!raw_json.contains(":null"));
        assert!(!raw_json.contains(": null"));
        assert!(raw_json.contains("\"model\":\"gemini-3.1-flash-lite\""));

        let openai_url = "https://api.openai.com/v1/chat/completions";
        let openai_json = build_chat_request_body(openai_url, "gpt-4o-mini", "merhaba", true)
            .unwrap_or_default();
        assert!(openai_json.contains("\"response_format\":{\"type\":\"json_object\"}"));
        assert!(!openai_json.contains(":null"));
    }

    #[test]
    fn five_xx_error_detail_falls_back_to_raw_body_snippet_when_error_message_missing() {
        let raw_500 = "  Upstream proxy error:\n  unexpected EOF from backend  ";
        assert_eq!(
            extract_http_error_detail(500, raw_500).as_deref(),
            Some("Upstream proxy error: unexpected EOF from backend")
        );

        let long_502 = "X".repeat(200);
        let snippet = extract_http_error_detail(502, &long_502).unwrap_or_default();
        assert_eq!(snippet.chars().count(), MAX_PROVIDER_ERROR_CHARS);
        assert!(snippet.ends_with('…'));

        assert_eq!(
            extract_http_error_detail(404, "<html><body>Not Found</body></html>"),
            None
        );
    }
}
