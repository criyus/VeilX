//! Interactive CLI tool to enroll a 4-sample speaker voiceprint (`voiceprint.json`)
//! using 3D-Speaker CAM++ with Silero VAD v5 silence trimming (100% parity with `VoiceEngine`).
//!
//! Environment variables (all optional if models live in `%LOCALAPPDATA%\VeilX\models\voice\`):
//! - `SPEAKER_MODEL_PATH`: Path to `camplus.onnx` (default: `%LOCALAPPDATA%\VeilX\models\voice\camplus.onnx`).
//! - `SILERO_VAD_PATH`: Path to `silero_vad.onnx` (default: `%LOCALAPPDATA%\VeilX\models\voice\silero_vad.onnx`).
//! - `VOICEPRINT_PATH`: Destination JSON file path (default: `%LOCALAPPDATA%\VeilX\models\voice\voiceprint.json`).
//! - `SPEAKER_THRESHOLD`: Optional acceptance threshold in `-1.0..=1.0` (default: `0.52`).
//!
//! Usage:
//! ```powershell
//! cargo run -p veil-voice --example enroll_voice
//! ```

use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use veil_voice::capture::{AudioCapture, TARGET_SAMPLE_RATE};
use veil_voice::speaker::{
    cosine_similarity, trim_speech_with_vad, SpeakerVerifier, DEFAULT_SPEAKER_THRESHOLD,
    MIN_SPEAKER_AUDIO_SAMPLES,
};
use veil_voice::vad::SileroVad;
use veil_voice::DEFAULT_VAD_THRESHOLD;

const ENROLL_PROMPTS: [&str; 4] = [
    "Hey Veil, ekran parlaklığını yüzde elli yap.",
    "Hey Veil, sesi biraz kıs ve odak modunu aç.",
    "Hey Veil, beş dakikalık zamanlayıcı başlat.",
    "Hey Veil, gece ışığını aç ve hava durumunu söyle.",
];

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
    let output_path = env_path_or("VOICEPRINT_PATH", models_dir.join("voiceprint.json"));
    let threshold = std::env::var("SPEAKER_THRESHOLD")
        .ok()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && (-1.0..=1.0).contains(v))
        .unwrap_or(DEFAULT_SPEAKER_THRESHOLD);

    println!("VeilX Konuşmacı Kayıt Aracı (3D-Speaker CAM++ + Silero VAD Kırpma)");
    println!("  CAM++ modeli : {}", model_path.display());
    println!("  VAD modeli   : {}", vad_path.display());
    println!("  Çıktı dosyası: {}", output_path.display());
    println!("  Eşik değeri  : {threshold:.2}");

    let mut verifier = SpeakerVerifier::new(&model_path)?;
    let mut vad = SileroVad::new(&vad_path)?;
    println!("CAM++ ve Silero VAD v5 modelleri doğrulandı ve yüklendi.");
    println!(
        "\nSırasıyla {} kısa Türkçe cümle kaydedilecek (VAD kırpması sonrası en az 1.0 saniye konuşma olmalıdır).",
        ENROLL_PROMPTS.len()
    );

    let mut trimmed_recordings: Vec<Vec<f32>> = Vec::with_capacity(ENROLL_PROMPTS.len());

    for (idx, prompt) in ENROLL_PROMPTS.iter().enumerate() {
        loop {
            println!(
                "\n[{}/{}] Örnek cümle: \"{prompt}\"",
                idx + 1,
                ENROLL_PROMPTS.len()
            );
            print!("Kaydı başlatmak için Enter'a basın...");
            io::stdout().flush()?;
            wait_for_enter()?;

            let pcm = record_until_enter()?;
            let raw_secs = pcm.len() as f32 / TARGET_SAMPLE_RATE as f32;
            let trimmed = trim_speech_with_vad(&mut vad, &pcm, DEFAULT_VAD_THRESHOLD)?;
            let trimmed_secs = trimmed.len() as f32 / TARGET_SAMPLE_RATE as f32;
            println!("Kayıt tamamlandı (ham={raw_secs:.2}s, kırpılmış={trimmed_secs:.2}s).");

            if trimmed.len() < MIN_SPEAKER_AUDIO_SAMPLES {
                println!(
                    "Uyarı: Kırpılmış konuşma 1.0 saniyeden kısa ({trimmed_secs:.2}s). Lütfen tekrar kaydedin."
                );
                continue;
            }

            trimmed_recordings.push(trimmed);
            break;
        }
    }

    println!("\nSes izi (voiceprint) hesaplanıyor...");
    let sample_refs: Vec<&[f32]> = trimmed_recordings.iter().map(Vec::as_slice).collect();
    let profile = verifier.enroll_with_threshold(&sample_refs, threshold)?;
    profile.save(&output_path)?;

    println!("\nKayıt tutarlılık skorları (ortalama vektöre Cosine Similarity):");
    for (idx, pcm) in trimmed_recordings.iter().enumerate() {
        let emb = verifier.extract_embedding(pcm)?;
        let score = cosine_similarity(&profile.vector, &emb)?;
        println!("  Kayıt #{}: {score:.4}", idx + 1);
    }

    println!(
        "\nVoiceprint başarıyla kaydedildi: {} (model_id={}, dim={}, örnek={}, eşik={:.2})",
        output_path.display(),
        profile.model_id,
        profile.embedding_dim,
        profile.sample_count,
        profile.threshold
    );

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

fn wait_for_enter() -> io::Result<()> {
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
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
