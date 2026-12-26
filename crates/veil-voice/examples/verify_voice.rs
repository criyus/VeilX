//! Interactive CLI tool to test live speaker verification against a saved `voiceprint.json`
//! using 3D-Speaker CAM++ with Silero VAD v5 silence trimming (100% parity with `VoiceEngine`).
//!
//! Environment variables (all optional if models live in `%LOCALAPPDATA%\VeilX\models\voice\`):
//! - `SPEAKER_MODEL_PATH`: Path to `camplus.onnx`.
//! - `SILERO_VAD_PATH`: Path to `silero_vad.onnx`.
//! - `VOICEPRINT_PATH`: Saved voiceprint JSON file path.
//!
//! Usage:
//! ```powershell
//! cargo run -p veil-voice --example verify_voice
//! ```

use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use veil_voice::capture::{AudioCapture, TARGET_SAMPLE_RATE};
use veil_voice::speaker::{
    trim_speech_with_vad, SpeakerVerifier, VoiceProfile, CAMPLUS_EMBEDDING_DIM,
    MIN_SPEAKER_AUDIO_SAMPLES,
};
use veil_voice::vad::SileroVad;
use veil_voice::DEFAULT_VAD_THRESHOLD;

fn main() {
    if let Err(err) = run() {
        eprintln!("Hata: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let models_dir = resolve_models_dir();
    let model_path = env_path_or("SPEAKER_MODEL_PATH", models_dir.join("camplus.onnx"));
    let vad_path = env_path_or("SILERO_VAD_PATH", models_dir.join("silero_vad.onnx"));
    let profile_path = env_path_or("VOICEPRINT_PATH", models_dir.join("voiceprint.json"));

    println!("VeilX Konuşmacı Doğrulama Test Aracı (3D-Speaker CAM++ + Silero VAD Kırpma)");
    println!("  CAM++ modeli : {}", model_path.display());
    println!("  VAD modeli   : {}", vad_path.display());
    println!("  Voiceprint   : {}", profile_path.display());

    let mut verifier = SpeakerVerifier::new(&model_path)?;
    let mut vad = SileroVad::new(&vad_path)?;
    let profile = VoiceProfile::load(
        &profile_path,
        verifier.model_id(),
        CAMPLUS_EMBEDDING_DIM,
    )?;

    println!(
        "Profil yüklendi (örnek sayısı={}, eşik={:.2}).",
        profile.sample_count, profile.threshold
    );
    println!("Kendi sesinizi veya başka bir sesi test edin (çıkmak için 'q' + Enter).");

    loop {
        print!("\nTest kaydını başlatmak için Enter'a basın (çıkış: q): ");
        io::stdout().flush()?;

        let mut cmd = String::new();
        io::stdin().read_line(&mut cmd)?;
        if cmd.trim().eq_ignore_ascii_case("q") {
            println!("Çıkılıyor.");
            break;
        }

        let pcm = record_until_enter()?;
        let raw_secs = pcm.len() as f32 / TARGET_SAMPLE_RATE as f32;
        let trimmed = trim_speech_with_vad(&mut vad, &pcm, DEFAULT_VAD_THRESHOLD)?;
        let trimmed_secs = trimmed.len() as f32 / TARGET_SAMPLE_RATE as f32;

        if trimmed.len() < MIN_SPEAKER_AUDIO_SAMPLES {
            println!(
                "Uyarı: Ses 1.0 saniyeden kısa (ham={raw_secs:.2}s, kırpılmış={trimmed_secs:.2}s) — doğrulama için en az 1.0 sn konuşun."
            );
            continue;
        }

        let start = Instant::now();
        let result = verifier.verify(&profile, &trimmed)?;
        let elapsed_ms = start.elapsed().as_millis();
        let verdict = if result.accepted { "KABUL" } else { "RET" };

        println!(
            "Süre: ham={raw_secs:.2}s, kırpılmış={trimmed_secs:.2}s | Cosine Similarity: {:.4} | Eşik: {:.2} | Sonuç: [{verdict}] ({elapsed_ms} ms)",
            result.score, result.threshold
        );
    }

    Ok(())
}

fn record_until_enter() -> Result<Vec<f32>, Box<dyn std::error::Error>> {
    let mut capture = AudioCapture::start_default()?;
    let info = capture.info().clone();
    println!(
        "Kayıt başladı ({} @ {} Hz, {} kanal). Bitirmek için tekrar Enter'a basın...",
        info.device_name, info.native_sample_rate, info.native_channels
    );

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop_flag);
    let enter_thread = thread::spawn(move || {
        let mut line = String::new();
        let _ = io::stdin().read_line(&mut line);
        stop_clone.store(true, Ordering::SeqCst);
    });

    let mut pcm_16k = Vec::with_capacity(TARGET_SAMPLE_RATE as usize * 5);
    while !stop_flag.load(Ordering::Relaxed) {
        capture.drain_16k(&mut pcm_16k)?;
        thread::sleep(Duration::from_millis(10));
    }

    let _ = enter_thread.join();
    capture.stop_and_flush(&mut pcm_16k)?;
    Ok(pcm_16k)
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
