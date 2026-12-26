//! Full end-to-end live microphone CLI test for `veil-voice`:
//! Silero VAD v5 -> openWakeWord (`hey_veil.onnx`) -> VAD-trimmed 3D-Speaker CAM++ -> Cloud STT.
//!
//! Default model directory: `%LOCALAPPDATA%\VeilX\models\voice\` (override with `VEILX_VOICE_MODELS_DIR`
//! or individual env vars: `SILERO_VAD_PATH`, `OWW_MEL_PATH`, `OWW_EMBEDDING_PATH`, `OWW_WAKEWORD_PATH`,
//! `SPEAKER_MODEL_PATH`).
//!
//! Optional env vars:
//! - `VOICEPRINT_PATH`: Path to enrolled `voiceprint.json` (also checks default model dir & cwd).
//! - `STT_API_KEY`: Groq/OpenAI API key (never logged). If unset, STT step reports missing key.
//! - `STT_BASE_URL`: Default `https://api.groq.com/openai/v1`.
//! - `STT_MODEL`: Default `whisper-large-v3-turbo`.
//! - `WAKEWORD_THRESHOLD`: Default `0.70`.
//!
//! Usage:
//! ```powershell
//! $env:STT_API_KEY = "gsk_..."
//! $env:VOICEPRINT_PATH = "C:\path\to\voiceprint.json"
//! cargo run -p veil-voice --example live_voice_test
//! ```

use std::path::PathBuf;
use std::time::Instant;

use tokio::sync::mpsc;
use veil_voice::speaker::{
    VoiceProfile, CAMPLUS_EMBEDDING_DIM, DEFAULT_CAMPLUS_MODEL_ID,
};
use veil_voice::state::{VoiceFsmConfig, VoiceState};
use veil_voice::stt::{CloudSttConfig, DEFAULT_GROQ_BASE_URL, DEFAULT_STT_MODEL};
use veil_voice::wakeword::WakeWordConfig;
use veil_voice::{VoiceConfig, VoiceEngine, VoiceEvent};

#[tokio::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("Hata: {err}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let models_dir = resolve_models_dir();
    let vad_path = env_path_or("SILERO_VAD_PATH", models_dir.join("silero_vad.onnx"));
    let mel_path = env_path_or("OWW_MEL_PATH", models_dir.join("melspectrogram.onnx"));
    let emb_path = env_path_or("OWW_EMBEDDING_PATH", models_dir.join("embedding_model.onnx"));
    let ww_path = env_path_or("OWW_WAKEWORD_PATH", models_dir.join("hey_veil.onnx"));
    let speaker_model_path = env_path_or("SPEAKER_MODEL_PATH", models_dir.join("camplus.onnx"));

    let wakeword_threshold = std::env::var("WAKEWORD_THRESHOLD")
        .ok()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && (0.05..=0.99).contains(v))
        .unwrap_or(VoiceFsmConfig::default().wakeword_threshold);

    let voiceprint_path = resolve_optional_voiceprint_path(&models_dir);
    let (speaker_model_opt, voice_profile_opt) = match voiceprint_path {
        Some(vp_path) => {
            let profile =
                VoiceProfile::load(&vp_path, DEFAULT_CAMPLUS_MODEL_ID, CAMPLUS_EMBEDDING_DIM)?;
            println!(
                "  Voiceprint : {} (eşik={:.3}, örnek={})",
                vp_path.display(),
                profile.threshold,
                profile.sample_count
            );
            (Some(speaker_model_path), Some(profile))
        }
        None => {
            println!("  Voiceprint : DEVRE DIŞI (VOICEPRINT_PATH ayarlı değil)");
            (None, None)
        }
    };

    let base_url = std::env::var("STT_BASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_GROQ_BASE_URL.to_owned());
    let model = std::env::var("STT_MODEL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_STT_MODEL.to_owned());
    let api_key = std::env::var("STT_API_KEY").unwrap_or_default();
    let stt_enabled = !api_key.trim().is_empty();

    println!("VeilX Canlı Ses Hattı Test Aracı (Live Voice Test)");
    println!("  Modeller   : {}", models_dir.display());
    println!("  Wake Eşiği : {wakeword_threshold:.3}");
    println!("  STT Modeli : {model} ({base_url})");
    if !stt_enabled {
        println!("  STT Durumu : STT_API_KEY ayarlı değil (yalnızca Wake + Speaker test edilecek)");
    }
    if let Ok(dump_path) = std::env::var("DUMP_SPEAKER_WAV") {
        if !dump_path.trim().is_empty() {
            println!("  WAV Dökümü : {} (CAM++ tamponu diske yazılacak)", dump_path.trim());
        }
    }
    if let Ok(dump_path) = std::env::var("DUMP_STT_WAV") {
        if !dump_path.trim().is_empty() {
            println!("  STT Dökümü : {} (STT komut tamponu diske yazılacak)", dump_path.trim());
        }
    }

    let fsm = VoiceFsmConfig {
        wakeword_threshold,
        ..VoiceFsmConfig::default()
    };

    let config = VoiceConfig {
        vad_model_path: vad_path,
        wakeword: Some(WakeWordConfig {
            mel_model_path: mel_path,
            embedding_model_path: emb_path,
            wakeword_model_path: ww_path,
        }),
        speaker_model_path: speaker_model_opt,
        voice_profile: voice_profile_opt,
        fsm,
        stt: CloudSttConfig {
            base_url,
            api_key,
            model,
            ..CloudSttConfig::default()
        },
        ..VoiceConfig::default()
    };

    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut engine = VoiceEngine::new(config);
    engine.start(tx)?;

    if let Some(info) = engine.capture_info() {
        println!(
            "  Mikrofon   : {} @ {} Hz, {} kanal -> 16000 Hz mono",
            info.device_name, info.native_sample_rate, info.native_channels
        );
    }

    println!("\n[READY] Dinleniyor... 'Hey Veil' deyin (çıkmak için Ctrl+C).\n");

    let mut transcribe_started: Option<Instant> = None;

    loop {
        tokio::select! {
            ctrl = tokio::signal::ctrl_c() => {
                if let Err(err) = ctrl {
                    eprintln!("[HATA] Ctrl+C dinleyici hatası: {err}");
                }
                println!("\n[STOP] Kapatılıyor, mikrofon serbest bırakılıyor...");
                break;
            }
            maybe_event = rx.recv() => {
                let Some(event) = maybe_event else {
                    break;
                };
                match event {
                    VoiceEvent::WakeWordDetected { score } => {
                        println!("[WAKE] Hey Veil algılandı (skor={score:.3})");
                    }
                    VoiceEvent::SpeechStarted => {
                        println!("[REC] Komut bekleniyor / kaydediliyor...");
                    }
                    VoiceEvent::CommandTimeout => {
                        let _ = transcribe_started.take();
                        println!("[TIMEOUT] Komut konuşması başlamadı — dinlemeye dönülüyor.");
                    }
                    VoiceEvent::SpeechEnded => {}
                    VoiceEvent::StateChanged(VoiceState::Transcribing) => {
                        transcribe_started = Some(Instant::now());
                    }
                    VoiceEvent::SpeakerAccepted {
                        score,
                        threshold,
                        verify_ms,
                        raw_secs,
                        trimmed_secs,
                    } => {
                        println!(
                            "[SPEAKER] KABUL (skor={score:.3} / eşik={threshold:.3}, ham={raw_secs:.2}s, kırpılmış={trimmed_secs:.2}s, {verify_ms} ms)"
                        );
                    }
                    VoiceEvent::SpeakerRejected {
                        score,
                        threshold,
                        verify_ms,
                        raw_secs,
                        trimmed_secs,
                    } => {
                        println!(
                            "[SPEAKER] RET (skor={score:.3} / eşik={threshold:.3}, ham={raw_secs:.2}s, kırpılmış={trimmed_secs:.2}s, {verify_ms} ms)"
                        );
                    }
                    VoiceEvent::TranscriptReady(text) => {
                        let ms = transcribe_started.take().map_or(0, |t| t.elapsed().as_millis());
                        if text.trim().is_empty() {
                            println!("[STT] (Boş / halüsinasyon filtrelendi, {ms} ms)");
                        } else {
                            println!("[STT] Transkript: \"{text}\" ({ms} ms)");
                        }
                    }
                    VoiceEvent::Error(msg) => {
                        let _ = transcribe_started.take();
                        if !stt_enabled && msg.contains("STT API key is missing") {
                            println!("[STT] Atlandı (STT_API_KEY ayarlı değil)");
                        } else {
                            println!("[HATA] {msg}");
                        }
                    }
                    VoiceEvent::StateChanged(VoiceState::Listening)
                    | VoiceEvent::StateChanged(VoiceState::RecordingCommand)
                    | VoiceEvent::StateChanged(VoiceState::VerifyingSpeaker)
                    | VoiceEvent::StateChanged(VoiceState::Cooldown)
                    | VoiceEvent::StateChanged(VoiceState::Disabled) => {}
                }
            }
        }
    }

    // Deterministically drop cpal::Stream before exiting.
    engine.stop();
    println!("[STOP] Mikrofon kapatıldı (0% CPU).");
    Ok(())
}

fn resolve_models_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("VEILX_VOICE_MODELS_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local_app_data)
            .join("VeilX")
            .join("models")
            .join("voice");
    }
    PathBuf::from("models").join("voice")
}

fn env_path_or(key: &str, default_path: PathBuf) -> PathBuf {
    std::env::var(key)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or(default_path)
}

fn resolve_optional_voiceprint_path(models_dir: &std::path::Path) -> Option<PathBuf> {
    if let Ok(p) = std::env::var("VOICEPRINT_PATH") {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let in_models = models_dir.join("voiceprint.json");
    if in_models.is_file() {
        return Some(in_models);
    }
    let in_cwd = PathBuf::from("voiceprint.json");
    if in_cwd.is_file() {
        return Some(in_cwd);
    }
    None
}
