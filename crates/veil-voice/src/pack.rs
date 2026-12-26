//! Voice Pack model discovery, streaming downloader (`.part` -> atomic rename with optional
//! SHA-256 verification), and 4-step speaker voiceprint enrollment helper.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::speaker::{
    trim_speech_with_vad, SpeakerVerifier, VoiceProfile, MIN_SPEAKER_AUDIO_SAMPLES,
};
use crate::vad::SileroVad;
use crate::{VoiceError, DEFAULT_VAD_THRESHOLD};

/// All 5 ONNX model files required for the full VeilX voice assistant pipeline.
pub const VOICE_MODEL_FILES: [&str; 5] = [
    "silero_vad.onnx",
    "melspectrogram.onnx",
    "embedding_model.onnx",
    "hey_veil.onnx",
    "camplus.onnx",
];

/// Default release URL for the VeilX-trained `hey_veil.onnx` wake word model.
pub const DEFAULT_HEY_VEIL_URL: &str =
    "https://github.com/Criyus/VeilX/releases/latest/download/hey_veil.onnx";

/// Pinned SHA-256 digests (lowercase hex) for the official Voice Pack ONNX models.
pub const SHA256_SILERO_VAD: &str =
    "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31";
pub const SHA256_MELSPECTROGRAM: &str =
    "ba2b0e0f8b7b875369a2c89cb13360ff53bac436f2895cced9f479fa65eb176f";
pub const SHA256_EMBEDDING_MODEL: &str =
    "70d164290c1d095d1d4ee149bc5e00543250a7316b59f31d056cff7bd3075c1f";
pub const SHA256_CAMPLUS: &str =
    "53cab20ba8f2eb2f6e2d89ecc18e88ef3222169b61b4419cbc13666744a4574b";
pub const SHA256_HEY_VEIL: &str =
    "f879e71ab1ca5ed3a992a11783e2d22f446233625feb5484da97c18a48ff3d64";

/// Four Turkish prompt sentences used in the optional speaker voiceprint enrollment wizard.
pub const ENROLLMENT_PROMPTS_TR: [&str; 4] = [
    "Hey Veil, ekran parlaklığını yüzde elli yap.",
    "Hey Veil, sesi biraz kıs ve odak modunu aç.",
    "Hey Veil, beş dakikalık zamanlayıcı başlat.",
    "Hey Veil, gece ışığını aç ve hava durumunu söyle.",
];

/// Status of the local Voice Pack directory (`%LOCALAPPDATA%\VeilX\models\voice\`).
#[derive(Debug, Clone, PartialEq)]
pub enum VoicePackStatus {
    /// One or more required `.onnx` model files are missing or empty.
    Missing(Vec<String>),
    /// A model file is actively downloading (`progress` in `0.0..=1.0`).
    Downloading { file: String, progress: f32 },
    /// All 5 required `.onnx` model files are present and non-empty.
    Ready,
}

/// Download specification for a single ONNX model file in the Voice Pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceModelSpec {
    pub file_name: &'static str,
    pub url: String,
    pub sha256: Option<String>,
}

/// Resolves the standard Voice Pack directory (`%LOCALAPPDATA%\VeilX\models\voice\`).
#[must_use]
pub fn default_voice_models_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("VEILX_VOICE_MODELS_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let trimmed = local_app_data.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join("VeilX")
                .join("models")
                .join("voice");
        }
    }
    PathBuf::from("models").join("voice")
}

/// Returns the canonical `voiceprint.json` path inside `models_dir`.
#[must_use]
pub fn voiceprint_path(models_dir: &Path) -> PathBuf {
    models_dir.join("voiceprint.json")
}

/// Checks whether all 5 required `.onnx` model files exist and are non-empty in `models_dir`.
#[must_use]
pub fn check_voice_pack_status(models_dir: &Path) -> VoicePackStatus {
    let mut missing = Vec::new();
    for file_name in VOICE_MODEL_FILES {
        let path = models_dir.join(file_name);
        let ok = fs::metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() > 0);
        if !ok {
            missing.push(file_name.to_owned());
        }
    }
    if missing.is_empty() {
        VoicePackStatus::Ready
    } else {
        VoicePackStatus::Missing(missing)
    }
}

/// Builds the official commercial-clean Voice Pack download specifications.
///
/// The `hey_veil.onnx` URL resolves in order:
/// 1. `hey_veil_url_override` (if `Some` and non-empty),
/// 2. `VEILX_HEY_VEIL_URL` env var (if set and non-empty),
/// 3. [`DEFAULT_HEY_VEIL_URL`].
#[must_use]
pub fn default_voice_model_specs(hey_veil_url_override: Option<&str>) -> Vec<VoiceModelSpec> {
    let hey_veil_url = hey_veil_url_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            std::env::var("VEILX_HEY_VEIL_URL")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_HEY_VEIL_URL.to_owned());

    vec![
        VoiceModelSpec {
            file_name: "silero_vad.onnx",
            url: "https://github.com/snakers4/silero-vad/raw/master/src/silero_vad/data/silero_vad.onnx".to_owned(),
            sha256: Some(SHA256_SILERO_VAD.to_owned()),
        },
        VoiceModelSpec {
            file_name: "melspectrogram.onnx",
            url: "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/melspectrogram.onnx".to_owned(),
            sha256: Some(SHA256_MELSPECTROGRAM.to_owned()),
        },
        VoiceModelSpec {
            file_name: "embedding_model.onnx",
            url: "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/embedding_model.onnx".to_owned(),
            sha256: Some(SHA256_EMBEDDING_MODEL.to_owned()),
        },
        VoiceModelSpec {
            file_name: "camplus.onnx",
            url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx".to_owned(),
            sha256: Some(SHA256_CAMPLUS.to_owned()),
        },
        VoiceModelSpec {
            file_name: "hey_veil.onnx",
            url: hey_veil_url,
            sha256: Some(SHA256_HEY_VEIL.to_owned()),
        },
    ]
}

/// Verifies a raw SHA-256 digest against an expected hex string (case-insensitive).
#[must_use]
pub fn verify_sha256_hex(actual_digest: &[u8], expected_hex: &str) -> bool {
    let expected = expected_hex.trim();
    if expected.len() != actual_digest.len().saturating_mul(2) {
        return false;
    }
    let actual_hex = hex::encode(actual_digest);
    actual_hex
        .as_bytes()
        .iter()
        .zip(expected.as_bytes().iter())
        .fold(0u8, |diff, (&a, &b)| diff | (a.to_ascii_lowercase() ^ b.to_ascii_lowercase()))
        == 0
}

/// Streams any missing `.onnx` models into `models_dir` using atomic `.part` -> `.onnx`
/// replacement and optional SHA-256 verification. Existing non-empty local files are skipped.
pub async fn download_missing_voice_models<F>(
    models_dir: &Path,
    hey_veil_url_override: Option<&str>,
    mut on_progress: F,
) -> Result<(), VoiceError>
where
    F: FnMut(&str, f32),
{
    fs::create_dir_all(models_dir).map_err(|e| {
        VoiceError::ProfileIo(format!(
            "failed to create voice models directory '{}': {e}",
            models_dir.display()
        ))
    })?;

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(180))
        .build()
        .map_err(|e| VoiceError::Http(e.to_string()))?;

    let specs = default_voice_model_specs(hey_veil_url_override);
    for spec in specs {
        let dest_path = models_dir.join(spec.file_name);
        if fs::metadata(&dest_path).is_ok_and(|meta| meta.is_file() && meta.len() > 0) {
            continue;
        }

        let part_path = models_dir.join(format!("{}.part", spec.file_name));
        on_progress(spec.file_name, 0.0);

        let result = download_single_file(&client, &spec, &part_path, &dest_path, &mut on_progress).await;
        if result.is_err() {
            let _ = fs::remove_file(&part_path);
        }
        result?;
        on_progress(spec.file_name, 1.0);
    }

    Ok(())
}

async fn download_single_file<F>(
    client: &reqwest::Client,
    spec: &VoiceModelSpec,
    part_path: &Path,
    dest_path: &Path,
    on_progress: &mut F,
) -> Result<(), VoiceError>
where
    F: FnMut(&str, f32),
{
    let mut response = client
        .get(&spec.url)
        .send()
        .await
        .map_err(|e| VoiceError::Http(format!("{} download failed: {}", spec.file_name, e.without_url())))?;

    let status = response.status();
    if !status.is_success() {
        return Err(VoiceError::ApiError {
            status: status.as_u16(),
            message: format!("{} indirilemedi (HTTP {})", spec.file_name, status.as_u16()),
        });
    }

    let total_bytes = response.content_length().unwrap_or(0);
    let mut file = fs::File::create(part_path).map_err(|e| {
        VoiceError::ProfileIo(format!(
            "failed to create temp file '{}': {e}",
            part_path.display()
        ))
    })?;

    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;

    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| VoiceError::Http(format!("{} stream error: {}", spec.file_name, e.without_url())))?
    {
        file.write_all(&chunk).map_err(|e| {
            VoiceError::ProfileIo(format!("failed to write '{}': {e}", part_path.display()))
        })?;
        hasher.update(&chunk);
        downloaded = downloaded.saturating_add(chunk.len() as u64);

        if total_bytes > 0 {
            let pct = (downloaded as f32 / total_bytes as f32).clamp(0.0, 0.99);
            on_progress(spec.file_name, pct);
        }
    }

    file.flush().map_err(|e| {
        VoiceError::ProfileIo(format!("failed to flush '{}': {e}", part_path.display()))
    })?;
    drop(file);

    if downloaded == 0 {
        return Err(VoiceError::Http(format!(
            "{} downloaded empty file",
            spec.file_name
        )));
    }

    if let Some(expected_sha256) = spec.sha256.as_deref() {
        let digest = hasher.finalize();
        if !verify_sha256_hex(&digest, expected_sha256) {
            return Err(VoiceError::InvalidConfig(format!(
                "{} SHA-256 doğrulaması başarısız",
                spec.file_name
            )));
        }
    }

    if dest_path.exists() {
        let _ = fs::remove_file(dest_path);
    }
    fs::rename(part_path, dest_path).map_err(|e| {
        VoiceError::ProfileIo(format!(
            "failed to move '{}' to '{}': {e}",
            part_path.display(),
            dest_path.display()
        ))
    })?;

    Ok(())
}

/// Enrolls and saves `voiceprint.json` inside `models_dir` from 16 kHz mono recordings using
/// Silero VAD v5 trimming (`trim_speech_with_vad`) + 3D-Speaker CAM++.
pub fn enroll_voiceprint_from_recordings(
    models_dir: &Path,
    recordings_16k: &[Vec<f32>],
    threshold: f32,
) -> Result<VoiceProfile, VoiceError> {
    if recordings_16k.is_empty() {
        return Err(VoiceError::EmptyAudio);
    }

    let vad_path = models_dir.join("silero_vad.onnx");
    let speaker_path = models_dir.join("camplus.onnx");
    let mut vad = SileroVad::new(&vad_path)?;
    let mut verifier = SpeakerVerifier::new(&speaker_path)?;

    let mut processed: Vec<Vec<f32>> = Vec::with_capacity(recordings_16k.len());
    for raw in recordings_16k {
        let trimmed = trim_speech_with_vad(&mut vad, raw, DEFAULT_VAD_THRESHOLD)?;
        let candidate = if trimmed.len() >= MIN_SPEAKER_AUDIO_SAMPLES {
            trimmed
        } else {
            raw.clone()
        };
        if candidate.len() < MIN_SPEAKER_AUDIO_SAMPLES {
            return Err(VoiceError::AudioTooShort {
                got_samples: candidate.len(),
                min_samples: MIN_SPEAKER_AUDIO_SAMPLES,
            });
        }
        processed.push(candidate);
    }

    let refs: Vec<&[f32]> = processed.iter().map(Vec::as_slice).collect();
    let profile = verifier.enroll_with_threshold(&refs, threshold)?;
    let out_path = voiceprint_path(models_dir);
    profile.save(&out_path)?;
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_voice_pack_status_reports_missing_and_ready() -> Result<(), Box<dyn std::error::Error>> {
        let unique = format!(
            "veilx_voice_pack_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir)?;

        match check_voice_pack_status(&dir) {
            VoicePackStatus::Missing(missing) => assert_eq!(missing.len(), 5),
            other => return Err(format!("expected Missing(5), got {other:?}").into()),
        }

        // Empty file still counts as missing.
        fs::write(dir.join("silero_vad.onnx"), b"")?;
        match check_voice_pack_status(&dir) {
            VoicePackStatus::Missing(missing) => {
                assert!(missing.iter().any(|m| m == "silero_vad.onnx"));
            }
            other => return Err(format!("expected Missing with silero_vad, got {other:?}").into()),
        }

        for name in VOICE_MODEL_FILES {
            fs::write(dir.join(name), b"onnx-stub")?;
        }
        assert_eq!(check_voice_pack_status(&dir), VoicePackStatus::Ready);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn verify_sha256_hex_validates_case_insensitively() {
        let digest = Sha256::digest(b"veilx");
        let lower = hex::encode(digest);
        let upper = lower.to_ascii_uppercase();
        assert!(verify_sha256_hex(&digest, &lower));
        assert!(verify_sha256_hex(&digest, &upper));
        assert!(!verify_sha256_hex(&digest, "deadbeef"));
        let mut wrong = lower.clone();
        wrong.replace_range(0..1, if lower.starts_with('0') { "1" } else { "0" });
        assert!(!verify_sha256_hex(&digest, &wrong));
    }

    #[test]
    fn default_voice_model_specs_respects_hey_veil_override() {
        let specs = default_voice_model_specs(Some("https://example.com/custom_hey_veil.onnx"));
        assert_eq!(specs.len(), 5);
        assert!(specs
            .iter()
            .any(|s| s.file_name == "hey_veil.onnx"
                && s.url == "https://example.com/custom_hey_veil.onnx"
                && s.sha256.as_deref() == Some(SHA256_HEY_VEIL)));
        assert!(specs
            .iter()
            .any(|s| s.file_name == "silero_vad.onnx"
                && s.sha256.as_deref() == Some(SHA256_SILERO_VAD)));
        assert!(specs
            .iter()
            .any(|s| s.file_name == "melspectrogram.onnx"
                && s.sha256.as_deref() == Some(SHA256_MELSPECTROGRAM)));
        assert!(specs
            .iter()
            .any(|s| s.file_name == "embedding_model.onnx"
                && s.sha256.as_deref() == Some(SHA256_EMBEDDING_MODEL)));
        assert!(specs
            .iter()
            .any(|s| s.file_name == "camplus.onnx"
                && s.sha256.as_deref() == Some(SHA256_CAMPLUS)));

        for spec in &specs {
            assert!(
                spec.sha256.is_some(),
                "missing sha256 for {}",
                spec.file_name
            );
            if let Some(hash) = spec.sha256.as_deref() {
                assert_eq!(hash.len(), 64, "invalid sha256 length for {}", spec.file_name);
                assert!(
                    hash.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                    "sha256 must be lowercase hex for {}",
                    spec.file_name
                );
            }
        }
    }
}
