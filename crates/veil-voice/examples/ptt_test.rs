//! Push-to-Talk (Bas-Konuş) CLI test utility for `veil-voice`.
//!
//! Environment variables:
//! - `SILERO_VAD_PATH`: Path to `silero_vad.onnx` (v5). Required.
//! - `STT_BASE_URL`: OpenAI/Groq-compatible base URL (default: `https://api.groq.com/openai/v1`).
//! - `STT_API_KEY`: API key for cloud STT (required when speech is detected; never logged).
//! - `STT_MODEL`: Model name (default: `whisper-large-v3-turbo`).
//!
//! Usage:
//! ```powershell
//! $env:SILERO_VAD_PATH = "C:\path\to\silero_vad.onnx"
//! $env:STT_API_KEY = "gsk_..."
//! cargo run -p veil-voice --example ptt_test
//! ```

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use veil_voice::capture::{AudioCapture, TARGET_SAMPLE_RATE};
use veil_voice::stt::{
    CloudSttConfig, CloudSttProvider, SttProvider, DEFAULT_GROQ_BASE_URL, DEFAULT_STT_MODEL,
};
use veil_voice::vad::{SileroVad, VAD_WINDOW_SAMPLES};

const SPEECH_PROB_THRESHOLD: f32 = 0.5;

#[tokio::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("Hata: {err}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let vad_path = std::env::var("SILERO_VAD_PATH").map_err(|_| {
        "SILERO_VAD_PATH ortam değişkeni ayarlı değil (silero_vad.onnx yolunu belirtin)"
    })?;
    let base_url = std::env::var("STT_BASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_GROQ_BASE_URL.to_owned());
    let model = std::env::var("STT_MODEL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_STT_MODEL.to_owned());
    let api_key = std::env::var("STT_API_KEY").unwrap_or_default();

    println!("VeilX Bas-Konuş (PTT) Test Aracı");
    println!("  VAD modeli : {vad_path}");
    println!("  STT adresi : {base_url}");
    println!("  STT modeli : {model}");
    if api_key.trim().is_empty() {
        println!("  Uyarı      : STT_API_KEY ayarlı değil (konuşma algılanırsa STT çağrısı hata döner).");
    }

    let mut vad = SileroVad::new(&vad_path)?;
    println!("Silero VAD v5 modeli doğrulandı ve yüklendi.");

    print!("\nKaydı başlatmak için Enter'a basın...");
    io::stdout().flush()?;
    wait_for_enter()?;

    let mut capture = AudioCapture::start_default()?;
    let info = capture.info().clone();
    println!(
        "Kayıt başladı ({} @ {} Hz, {} kanal -> 16000 Hz mono). Bitirmek için tekrar Enter'a basın...",
        info.device_name, info.native_sample_rate, info.native_channels
    );

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop_flag);
    let enter_thread = thread::spawn(move || {
        let mut line = String::new();
        let _ = io::stdin().read_line(&mut line);
        stop_clone.store(true, Ordering::SeqCst);
    });

    let mut recorded_16k: Vec<f32> = Vec::with_capacity(TARGET_SAMPLE_RATE as usize * 10);
    let mut vad_cursor = 0usize;
    let mut max_prob = 0.0f32;
    let mut total_vad_frames = 0usize;

    while !stop_flag.load(Ordering::Relaxed) {
        capture.drain_16k(&mut recorded_16k)?;
        process_available_vad_frames(
            &mut vad,
            &recorded_16k,
            &mut vad_cursor,
            &mut max_prob,
            &mut total_vad_frames,
        )?;
        thread::sleep(Duration::from_millis(10));
    }

    let _ = enter_thread.join();

    // Start measuring end-to-end latency from recording stop.
    let stop_instant = Instant::now();

    // Deterministically drop cpal::Stream and flush remaining audio.
    capture.stop_and_flush(&mut recorded_16k)?;
    process_available_vad_frames(
        &mut vad,
        &recorded_16k,
        &mut vad_cursor,
        &mut max_prob,
        &mut total_vad_frames,
    )?;

    // Also evaluate a trailing partial frame (zero-padded to 512 samples) if present.
    if vad_cursor < recorded_16k.len() {
        let mut tail = [0.0f32; VAD_WINDOW_SAMPLES];
        let rem = &recorded_16k[vad_cursor..];
        let copy_len = rem.len().min(VAD_WINDOW_SAMPLES);
        tail[..copy_len].copy_from_slice(&rem[..copy_len]);
        let prob = vad.process_chunk(&tail)?;
        max_prob = max_prob.max(prob);
        total_vad_frames += 1;
    }

    let duration_secs = recorded_16k.len() as f32 / TARGET_SAMPLE_RATE as f32;
    println!(
        "\nKayıt durduruldu (mikrofon kapatıldı). Süre: {duration_secs:.2} sn | VAD kareleri: {total_vad_frames} | Maksimum VAD olasılığı: {max_prob:.3}"
    );

    if max_prob < SPEECH_PROB_THRESHOLD {
        println!("Konuşma algılanmadı (STT isteği gönderilmedi).");
        return Ok(());
    }

    let stt_config = CloudSttConfig {
        base_url,
        api_key,
        model,
        ..CloudSttConfig::default()
    };
    let provider = CloudSttProvider::new(stt_config)?;

    println!("Konuşma algılandı -> WAV kodlanıyor ve STT'ye gönderiliyor...");
    let transcript = provider.transcribe(&recorded_16k).await?;
    let elapsed_ms = stop_instant.elapsed().as_millis();

    println!("\nTranskript : {transcript}");
    println!("Toplam gecikme: {elapsed_ms} ms");

    Ok(())
}

fn process_available_vad_frames(
    vad: &mut SileroVad,
    recorded_16k: &[f32],
    cursor: &mut usize,
    max_prob: &mut f32,
    frame_count: &mut usize,
) -> Result<(), veil_voice::VoiceError> {
    while recorded_16k.len().saturating_sub(*cursor) >= VAD_WINDOW_SAMPLES {
        let frame = &recorded_16k[*cursor..*cursor + VAD_WINDOW_SAMPLES];
        *cursor += VAD_WINDOW_SAMPLES;
        let prob = vad.process_chunk(frame)?;
        if prob > *max_prob {
            *max_prob = prob;
        }
        *frame_count += 1;
    }
    Ok(())
}

fn wait_for_enter() -> io::Result<()> {
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(())
}
