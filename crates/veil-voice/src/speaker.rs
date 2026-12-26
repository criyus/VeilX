//! 3D-Speaker CAM++ speaker verification (voiceprint) and pure-Rust Kaldi-compatible
//! 80-bin Fbank feature extractor.
//!
//! Model: `3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx`
//! - Input: `[1, T, 80]` `f32` Kaldi log-mel Fbank with utterance-level CMVN.
//! - Output: `[1, 192]` `f32` speaker embedding (L2-normalized).
//!
//! Threading invariant:
//! - ONNX Runtime session is locked to `intra_threads = 1` and `inter_threads = 1`.

use std::f32::consts::PI;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use ort::session::Session;
use ort::value::TensorRef;
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use serde::{Deserialize, Serialize};

use crate::vad::{build_low_mem_cpu_session, SileroVad, VAD_WINDOW_SAMPLES};
use crate::VoiceError;

/// Default model identifier stored in [`VoiceProfile`] to prevent cross-model mismatches.
pub const DEFAULT_CAMPLUS_MODEL_ID: &str = "3dspeaker_campplus_sv_zh_en_16k_common_advanced";

/// Sample rate required for Kaldi Fbank and CAM++ (16 kHz).
pub const SPEAKER_SAMPLE_RATE: u32 = 16_000;

/// Minimum audio duration required for reliable speaker verification (1.0 second = 16,000 samples).
pub const MIN_SPEAKER_AUDIO_SAMPLES: usize = 16_000;

/// Padding kept before and after each VAD speech region when trimming silence for CAM++ (100 ms).
pub const SPEAKER_VAD_PAD_SAMPLES: usize = 1_600;

/// Minimum number of enrollment utterances required by [`SpeakerVerifier::enroll`].
pub const MIN_ENROLL_SAMPLES: usize = 3;

/// Output embedding dimensionality of 3D-Speaker CAM++.
pub const CAMPLUS_EMBEDDING_DIM: usize = 192;

/// Default cosine-similarity acceptance threshold (calibrated for real mic vs foreign speaker gap).
pub const DEFAULT_SPEAKER_THRESHOLD: f32 = 0.52;

/// Minimum clip length (1.5 s at 16 kHz) above which [`SpeakerVerifier::verify`] evaluates
/// overlapping sliding windows to protect against overlapping background speech.
pub const SPEAKER_SLIDING_MIN_CLIP_SAMPLES: usize = 24_000;

/// Sliding window length for long-clip speaker verification (1.2 s at 16 kHz).
pub const SPEAKER_SLIDING_WINDOW_SAMPLES: usize = 19_200;

/// Sliding window stride/hop for long-clip speaker verification (0.4 s at 16 kHz).
pub const SPEAKER_SLIDING_HOP_SAMPLES: usize = 6_400;

/// Hard upper bound on the number of sliding windows evaluated per verification call.
pub const SPEAKER_SLIDING_MAX_WINDOWS: usize = 5;

/// Minimum RMS energy for a sliding window to be treated as active speech (skips silence).
pub const SPEAKER_SLIDING_MIN_RMS: f32 = 0.008;

/// Short 5 ms (80-sample) fade applied at splice joins between disjoint VAD speech segments
/// to prevent broadband click artifacts in Kaldi Fbank.
const SPLICE_FADE_SAMPLES: usize = 80;

/// Kaldi Fbank frame length: 25 ms at 16 kHz (`400` samples).
pub const FBANK_FRAME_LEN: usize = 400;

/// Kaldi Fbank frame shift (hop): 10 ms at 16 kHz (`160` samples).
pub const FBANK_FRAME_SHIFT: usize = 160;

/// Next power of two >= 400 for FFT (`512`).
pub const FBANK_FFT_SIZE: usize = 512;

/// Number of single-sided FFT frequency bins (`512 / 2 + 1 = 257`).
const FBANK_NUM_FFT_BINS: usize = FBANK_FFT_SIZE / 2 + 1;

/// Number of triangular mel filterbank channels.
pub const FBANK_NUM_MEL_BINS: usize = 80;

/// Pre-emphasis coefficient matching Kaldi Fbank.
const FBANK_PREEMPH_COEFF: f32 = 0.97;

/// Lower frequency cutoff of the mel filterbank (Hz).
const FBANK_LOW_FREQ_HZ: f32 = 20.0;

/// Upper frequency cutoff of the mel filterbank (Hz).
const FBANK_HIGH_FREQ_HZ: f32 = 7_600.0;

/// Energy floor applied before taking natural logarithm to avoid `-inf` / `NaN`.
const FBANK_ENERGY_FLOOR: f32 = f32::EPSILON;

/// Extracted Fbank feature matrix of shape `[num_frames, 80]` stored row-major.
#[derive(Debug, Clone)]
pub struct FbankFeatures {
    /// Number of time frames (`T`).
    pub num_frames: usize,
    /// Number of mel bins (`80`).
    pub num_bins: usize,
    /// Row-major `[T, 80]` values after log-energy and utterance-level CMVN.
    pub data: Vec<f32>,
}

/// Pure-Rust Kaldi-compatible 80-bin Fbank extractor (`rustfft`).
///
/// Settings: 16 kHz, 25 ms window (400), 10 ms shift (160), Povey window,
/// pre-emphasis `0.97`, 20..7600 Hz triangular mel filterbank, log energy,
/// and utterance-level CMVN (per-bin mean subtraction).
pub struct KaldiFbankExtractor {
    fft: Arc<dyn Fft<f32>>,
    povey_window: [f32; FBANK_FRAME_LEN],
    /// Precomputed sparse mel filterbank weights: for each bin, `(first_fft_k, weights)`.
    mel_filters: Vec<(usize, Vec<f32>)>,
}

impl Default for KaldiFbankExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl KaldiFbankExtractor {
    /// Precomputes FFT plan, Povey window, and 80 triangular mel filters (20 Hz..7600 Hz).
    #[must_use]
    pub fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FBANK_FFT_SIZE);

        let mut povey_window = [0.0f32; FBANK_FRAME_LEN];
        let denom = (FBANK_FRAME_LEN - 1) as f32;
        for (n, w) in povey_window.iter_mut().enumerate() {
            let hann = 0.5 - 0.5 * (2.0 * PI * (n as f32) / denom).cos();
            *w = hann.max(0.0).powf(0.85);
        }

        let mel_filters = build_kaldi_mel_filterbank(
            SPEAKER_SAMPLE_RATE as f32,
            FBANK_FFT_SIZE,
            FBANK_NUM_MEL_BINS,
            FBANK_LOW_FREQ_HZ,
            FBANK_HIGH_FREQ_HZ,
        );

        Self {
            fft,
            povey_window,
            mel_filters,
        }
    }

    /// Computes `[T, 80]` Kaldi log-mel Fbank features with utterance-level CMVN.
    pub fn extract(&self, pcm_16k: &[f32]) -> Result<FbankFeatures, VoiceError> {
        if pcm_16k.len() < FBANK_FRAME_LEN {
            return Err(VoiceError::AudioTooShort {
                got_samples: pcm_16k.len(),
                min_samples: FBANK_FRAME_LEN,
            });
        }

        let num_frames = 1 + (pcm_16k.len() - FBANK_FRAME_LEN) / FBANK_FRAME_SHIFT;
        let mut features = vec![0.0f32; num_frames * FBANK_NUM_MEL_BINS];
        let mut fft_buf = vec![Complex::new(0.0f32, 0.0f32); FBANK_FFT_SIZE];
        let mut scratch = vec![Complex::new(0.0f32, 0.0f32); self.fft.get_inplace_scratch_len()];
        let mut power = [0.0f32; FBANK_NUM_FFT_BINS];
        let mut frame_buf = [0.0f32; FBANK_FRAME_LEN];
        let mut bin_sums = [0.0f64; FBANK_NUM_MEL_BINS];

        for frame_idx in 0..num_frames {
            let start = frame_idx * FBANK_FRAME_SHIFT;
            let raw_frame = &pcm_16k[start..start + FBANK_FRAME_LEN];

            // 1. Copy finite samples & remove per-frame DC offset (Kaldi default).
            let mut mean = 0.0f64;
            for (dst, &s) in frame_buf.iter_mut().zip(raw_frame.iter()) {
                let clean = if s.is_finite() { s } else { 0.0 };
                *dst = clean;
                mean += f64::from(clean);
            }
            let mean_f32 = (mean / (FBANK_FRAME_LEN as f64)) as f32;
            for s in &mut frame_buf {
                *s -= mean_f32;
            }

            // 2. Pre-emphasis (0.97) in reverse order so each sample reads the un-emphasized predecessor.
            for i in (1..FBANK_FRAME_LEN).rev() {
                frame_buf[i] -= FBANK_PREEMPH_COEFF * frame_buf[i - 1];
            }
            frame_buf[0] -= FBANK_PREEMPH_COEFF * frame_buf[0];

            // 3. Apply Povey window and zero-pad into 512-point FFT buffer.
            for i in 0..FBANK_FRAME_LEN {
                fft_buf[i] = Complex::new(frame_buf[i] * self.povey_window[i], 0.0);
            }
            for item in fft_buf.iter_mut().skip(FBANK_FRAME_LEN) {
                *item = Complex::new(0.0, 0.0);
            }

            // 4. Forward FFT and power spectrum.
            self.fft.process_with_scratch(&mut fft_buf, &mut scratch);
            for (p, c) in power.iter_mut().zip(fft_buf.iter().take(FBANK_NUM_FFT_BINS)) {
                *p = c.re * c.re + c.im * c.im;
            }

            // 5. Triangular mel filterbank + log energy.
            let row_offset = frame_idx * FBANK_NUM_MEL_BINS;
            for (m, (first_k, weights)) in self.mel_filters.iter().enumerate() {
                let mut energy = 0.0f32;
                for (offset_k, &w) in weights.iter().enumerate() {
                    energy += power[first_k + offset_k] * w;
                }
                let log_e = energy.max(FBANK_ENERGY_FLOOR).ln();
                features[row_offset + m] = log_e;
                bin_sums[m] += f64::from(log_e);
            }
        }

        // 6. Utterance-level CMVN: subtract per-bin mean across all T frames.
        let mut bin_means = [0.0f32; FBANK_NUM_MEL_BINS];
        for (mean_dst, &sum) in bin_means.iter_mut().zip(bin_sums.iter()) {
            *mean_dst = (sum / (num_frames as f64)) as f32;
        }
        for frame_idx in 0..num_frames {
            let row_offset = frame_idx * FBANK_NUM_MEL_BINS;
            for m in 0..FBANK_NUM_MEL_BINS {
                features[row_offset + m] -= bin_means[m];
            }
        }

        Ok(FbankFeatures {
            num_frames,
            num_bins: FBANK_NUM_MEL_BINS,
            data: features,
        })
    }
}

#[inline]
fn hz_to_kaldi_mel(freq_hz: f32) -> f32 {
    1127.0 * (1.0 + freq_hz / 700.0).ln()
}

fn build_kaldi_mel_filterbank(
    sample_rate: f32,
    fft_size: usize,
    num_bins: usize,
    low_freq_hz: f32,
    high_freq_hz: f32,
) -> Vec<(usize, Vec<f32>)> {
    let mel_low = hz_to_kaldi_mel(low_freq_hz);
    let mel_high = hz_to_kaldi_mel(high_freq_hz);
    let mel_delta = (mel_high - mel_low) / ((num_bins + 1) as f32);
    let fft_bin_width = sample_rate / (fft_size as f32);

    let mut filters = Vec::with_capacity(num_bins);
    for m in 0..num_bins {
        let left_mel = mel_low + (m as f32) * mel_delta;
        let center_mel = mel_low + ((m + 1) as f32) * mel_delta;
        let right_mel = mel_low + ((m + 2) as f32) * mel_delta;

        let mut first_k = None;
        let mut weights = Vec::new();

        for k in 0..FBANK_NUM_FFT_BINS {
            let freq = (k as f32) * fft_bin_width;
            let mel = hz_to_kaldi_mel(freq);
            let up = (mel - left_mel) / (center_mel - left_mel);
            let down = (right_mel - mel) / (right_mel - center_mel);
            let weight = up.min(down).max(0.0);

            if weight > 0.0 {
                if first_k.is_none() {
                    first_k = Some(k);
                }
                weights.push(weight);
            } else if first_k.is_some() {
                break;
            }
        }

        filters.push((first_k.unwrap_or(0), weights));
    }

    filters
}

/// L2-normalizes `vector` in place. Fails if the vector is empty, non-finite, or zero-norm.
pub fn l2_normalize(vector: &mut [f32]) -> Result<(), VoiceError> {
    if vector.is_empty() {
        return Err(VoiceError::SpeakerVerification(
            "cannot L2-normalize an empty embedding vector".to_owned(),
        ));
    }

    let mut norm_sq = 0.0f64;
    for &v in vector.iter() {
        if !v.is_finite() {
            return Err(VoiceError::SpeakerVerification(
                "embedding vector contains non-finite values".to_owned(),
            ));
        }
        norm_sq += f64::from(v) * f64::from(v);
    }

    let norm = norm_sq.sqrt();
    if !norm.is_finite() || norm <= 1e-12 {
        return Err(VoiceError::SpeakerVerification(
            "embedding vector has zero L2 norm".to_owned(),
        ));
    }

    let inv_norm = (1.0 / norm) as f32;
    for v in vector.iter_mut() {
        *v *= inv_norm;
    }

    Ok(())
}

/// Computes cosine similarity in `[-1.0, 1.0]` between two equal-length non-zero vectors.
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> Result<f32, VoiceError> {
    if a.is_empty() || a.len() != b.len() {
        return Err(VoiceError::SpeakerVerification(format!(
            "cosine similarity dimension mismatch: {} vs {}",
            a.len(),
            b.len()
        )));
    }

    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;

    for (&x, &y) in a.iter().zip(b.iter()) {
        if !x.is_finite() || !y.is_finite() {
            return Err(VoiceError::SpeakerVerification(
                "cosine similarity input contains non-finite values".to_owned(),
            ));
        }
        let xf = f64::from(x);
        let yf = f64::from(y);
        dot += xf * yf;
        norm_a += xf * xf;
        norm_b += yf * yf;
    }

    let denom = norm_a.sqrt() * norm_b.sqrt();
    if !denom.is_finite() || denom <= 1e-12 {
        return Err(VoiceError::SpeakerVerification(
            "cosine similarity encountered zero-norm vector".to_owned(),
        ));
    }

    Ok((dot / denom).clamp(-1.0, 1.0) as f32)
}

/// Persisted enrolled speaker voiceprint profile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VoiceProfile {
    /// Identifier of the speaker encoder model used to create this profile.
    pub model_id: String,
    /// Embedding dimensionality (192 for 3D-Speaker CAM++).
    pub embedding_dim: usize,
    /// Number of enrollment utterances averaged into [`Self::vector`].
    pub sample_count: u8,
    /// L2-normalized centroid speaker embedding.
    pub vector: Vec<f32>,
    /// Cosine similarity threshold required for speaker acceptance (default `0.58`).
    pub threshold: f32,
}

impl VoiceProfile {
    /// Validates internal invariants against expected model metadata.
    pub fn validate(&self, expected_model_id: &str, expected_dim: usize) -> Result<(), VoiceError> {
        if self.model_id != expected_model_id {
            return Err(VoiceError::ProfileMismatch(format!(
                "voice profile model_id '{}' does not match active model '{expected_model_id}'",
                self.model_id
            )));
        }
        if self.embedding_dim != expected_dim || self.vector.len() != expected_dim {
            return Err(VoiceError::ProfileMismatch(format!(
                "voice profile embedding_dim {} (len {}) does not match expected {expected_dim}",
                self.embedding_dim,
                self.vector.len()
            )));
        }
        if !self.threshold.is_finite() || !(-1.0..=1.0).contains(&self.threshold) {
            return Err(VoiceError::InvalidConfig(format!(
                "invalid voice profile threshold: {}",
                self.threshold
            )));
        }
        if self.vector.iter().any(|v| !v.is_finite()) {
            return Err(VoiceError::ProfileMismatch(
                "voice profile vector contains non-finite values".to_owned(),
            ));
        }
        Ok(())
    }

    /// Saves the voice profile as pretty-formatted JSON to `path`.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), VoiceError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    VoiceError::ProfileIo(format!(
                        "failed to create directory '{}': {e}",
                        parent.display()
                    ))
                })?;
            }
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| VoiceError::ProfileIo(format!("failed to serialize profile: {e}")))?;
        fs::write(path, json).map_err(|e| {
            VoiceError::ProfileIo(format!("failed to write profile '{}': {e}", path.display()))
        })?;
        Ok(())
    }

    /// Loads a voice profile from JSON and validates both `model_id` and `embedding_dim`.
    pub fn load(
        path: impl AsRef<Path>,
        expected_model_id: &str,
        expected_dim: usize,
    ) -> Result<Self, VoiceError> {
        let path = path.as_ref();
        let content = fs::read_to_string(path).map_err(|e| {
            VoiceError::ProfileIo(format!("failed to read profile '{}': {e}", path.display()))
        })?;
        let profile: Self = serde_json::from_str(&content).map_err(|e| {
            VoiceError::ProfileIo(format!("failed to parse profile '{}': {e}", path.display()))
        })?;
        profile.validate(expected_model_id, expected_dim)?;
        Ok(profile)
    }
}

/// Extracts speech-only segments from `pcm_16k` using per-frame VAD flags, keeping `pad_samples`
/// before and after each speech segment and merging overlapping padded intervals so no sample
/// is duplicated. Does NOT apply minimum-duration fallback; callers combining multiple buffers
/// (e.g., wakeword pre-roll + command) can check total duration afterwards.
#[must_use]
pub fn extract_vad_speech_segments(
    pcm_16k: &[f32],
    frame_is_speech: &[bool],
    frame_samples: usize,
    pad_samples: usize,
) -> Vec<f32> {
    if pcm_16k.is_empty() || frame_is_speech.is_empty() || frame_samples == 0 {
        return Vec::new();
    }

    let total_len = pcm_16k.len();
    let mut intervals: Vec<(usize, usize)> = Vec::new();

    for (idx, &is_speech) in frame_is_speech.iter().enumerate() {
        if !is_speech {
            continue;
        }
        let raw_start = idx.saturating_mul(frame_samples);
        if raw_start >= total_len {
            break;
        }
        let raw_end = raw_start.saturating_add(frame_samples).min(total_len);
        let padded_start = raw_start.saturating_sub(pad_samples);
        let padded_end = raw_end.saturating_add(pad_samples).min(total_len);

        if let Some(last) = intervals.last_mut() {
            if padded_start <= last.1 {
                last.1 = last.1.max(padded_end);
                continue;
            }
        }
        intervals.push((padded_start, padded_end));
    }

    let trimmed_len: usize = intervals.iter().map(|(s, e)| e - s).sum();
    let mut out = Vec::with_capacity(trimmed_len);
    let num_intervals = intervals.len();

    for (seg_idx, (s, e)) in intervals.into_iter().enumerate() {
        let seg_start = out.len();
        out.extend_from_slice(&pcm_16k[s..e]);
        let seg_len = out.len() - seg_start;

        // Smooth disjoint splice boundaries with a 5 ms ramp so cutting out long pauses
        // never injects a step-discontinuity click across all 80 mel filterbank bins.
        if num_intervals > 1 && seg_len > 0 {
            let fade = SPLICE_FADE_SAMPLES.min(seg_len / 2);
            if fade > 0 {
                if seg_idx > 0 {
                    for (k, sample) in out[seg_start..seg_start + fade].iter_mut().enumerate() {
                        *sample *= k as f32 / fade as f32;
                    }
                }
                if seg_idx + 1 < num_intervals {
                    let tail_start = out.len() - fade;
                    for (k, sample) in out[tail_start..].iter_mut().enumerate() {
                        *sample *= (fade - 1 - k) as f32 / fade as f32;
                    }
                }
            }
        }
    }
    out
}

/// Runs Silero VAD v5 over a complete 16 kHz mono buffer and trims non-speech silence using
/// the exact same `+100 ms` padded segment extractor used by [`crate::state::VoiceFsm`].
///
/// Using this helper in enrollment (`enroll_voice`) and offline verification (`verify_voice`)
/// guarantees identical CMVN feature statistics between enrollment and live streaming runtime.
pub fn trim_speech_with_vad(
    vad: &mut SileroVad,
    pcm_16k: &[f32],
    vad_threshold: f32,
) -> Result<Vec<f32>, VoiceError> {
    if pcm_16k.len() < VAD_WINDOW_SAMPLES {
        return Ok(pcm_16k.to_vec());
    }

    vad.reset();
    let threshold = if vad_threshold.is_finite() {
        vad_threshold.clamp(0.05, 0.99)
    } else {
        0.5
    };

    let num_frames = pcm_16k.len() / VAD_WINDOW_SAMPLES;
    let mut flags = Vec::with_capacity(num_frames);
    for frame in pcm_16k.as_chunks::<VAD_WINDOW_SAMPLES>().0 {
        let prob = vad.process_chunk(frame)?;
        flags.push(prob >= threshold);
    }
    vad.reset();

    Ok(extract_vad_trimmed_speech(
        pcm_16k,
        &flags,
        VAD_WINDOW_SAMPLES,
        SPEAKER_VAD_PAD_SAMPLES,
    ))
}

/// Extracts speech-only segments from `pcm_16k` using per-frame VAD flags, keeping `pad_samples`
/// (typically `SPEAKER_VAD_PAD_SAMPLES` = 100 ms) before and after each speech segment and
/// merging overlapping padded intervals so no sample is duplicated.
///
/// If the resulting trimmed speech buffer is shorter than [`MIN_SPEAKER_AUDIO_SAMPLES`] (1.0 s),
/// falls back safely to the full `pcm_16k` slice so CAM++ can still evaluate (or report
/// [`VoiceError::AudioTooShort`] when the full buffer itself is under 1.0 s).
#[must_use]
pub fn extract_vad_trimmed_speech(
    pcm_16k: &[f32],
    frame_is_speech: &[bool],
    frame_samples: usize,
    pad_samples: usize,
) -> Vec<f32> {
    let trimmed = extract_vad_speech_segments(pcm_16k, frame_is_speech, frame_samples, pad_samples);
    if trimmed.len() < MIN_SPEAKER_AUDIO_SAMPLES {
        return pcm_16k.to_vec();
    }
    trimmed
}

/// Result of verifying an audio sample against a [`VoiceProfile`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VerificationResult {
    /// Cosine similarity score in `[-1.0, 1.0]`.
    pub score: f32,
    /// Acceptance threshold from the profile.
    pub threshold: f32,
    /// `true` if `score >= threshold`.
    pub accepted: bool,
}

/// 3D-Speaker CAM++ ONNX speaker encoder & verifier.
pub struct SpeakerVerifier {
    session: Session,
    input_name: String,
    output_name: String,
    model_id: String,
    fbank: KaldiFbankExtractor,
}

impl SpeakerVerifier {
    /// Loads the 3D-Speaker CAM++ ONNX model with `intra_threads = 1` and `inter_threads = 1`.
    pub fn new(model_path: impl AsRef<Path>) -> Result<Self, VoiceError> {
        Self::with_model_id(model_path, DEFAULT_CAMPLUS_MODEL_ID)
    }

    /// Loads the CAM++ ONNX model with an explicit `model_id` tag for [`VoiceProfile`] binding.
    pub fn with_model_id(
        model_path: impl AsRef<Path>,
        model_id: impl Into<String>,
    ) -> Result<Self, VoiceError> {
        let path = model_path.as_ref();
        if !path.is_file() {
            return Err(VoiceError::ModelNotFound(path.to_path_buf()));
        }

        let session = build_low_mem_cpu_session(path, VoiceError::SpeakerVerification)?;

        let (input_name, output_name) = validate_camplus_session(&session)?;

        Ok(Self {
            session,
            input_name,
            output_name,
            model_id: model_id.into(),
            fbank: KaldiFbankExtractor::new(),
        })
    }

    /// Returns the model identifier used for [`VoiceProfile`] compatibility checks.
    #[must_use]
    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    /// Extracts an L2-normalized 192-dim speaker embedding from a 16 kHz mono recording.
    /// Rejects recordings shorter than 1.0 second (`16,000` samples).
    pub fn extract_embedding(&mut self, pcm_16k: &[f32]) -> Result<Vec<f32>, VoiceError> {
        if pcm_16k.len() < MIN_SPEAKER_AUDIO_SAMPLES {
            return Err(VoiceError::AudioTooShort {
                got_samples: pcm_16k.len(),
                min_samples: MIN_SPEAKER_AUDIO_SAMPLES,
            });
        }

        let feats = self.fbank.extract(pcm_16k)?;
        let input_tensor = TensorRef::from_array_view((
            [1usize, feats.num_frames, feats.num_bins],
            &feats.data[..],
        ))
        .map_err(|e| VoiceError::SpeakerVerification(e.to_string()))?;

        let outputs = self
            .session
            .run(ort::inputs![self.input_name.as_str() => input_tensor])
            .map_err(|e| VoiceError::SpeakerVerification(e.to_string()))?;

        let emb_val = outputs.get(self.output_name.as_str()).ok_or_else(|| {
            VoiceError::InvalidSpeakerModel(format!(
                "missing speaker embedding output '{}'",
                self.output_name
            ))
        })?;
        let (_, emb_slice) = emb_val
            .try_extract_tensor::<f32>()
            .map_err(|e| VoiceError::SpeakerVerification(e.to_string()))?;

        if emb_slice.len() != CAMPLUS_EMBEDDING_DIM {
            return Err(VoiceError::InvalidSpeakerModel(format!(
                "expected {CAMPLUS_EMBEDDING_DIM}-dim CAM++ embedding, got {}",
                emb_slice.len()
            )));
        }

        let mut embedding = emb_slice.to_vec();
        l2_normalize(&mut embedding)?;
        Ok(embedding)
    }

    /// Enrolls a speaker from at least 3 recordings (`>= 1.0 s` each), averaging their
    /// L2-normalized embeddings and L2-normalizing the resulting centroid vector.
    pub fn enroll(&mut self, samples: &[&[f32]]) -> Result<VoiceProfile, VoiceError> {
        self.enroll_with_threshold(samples, DEFAULT_SPEAKER_THRESHOLD)
    }

    /// Enrolls a speaker with a custom cosine-similarity acceptance threshold.
    pub fn enroll_with_threshold(
        &mut self,
        samples: &[&[f32]],
        threshold: f32,
    ) -> Result<VoiceProfile, VoiceError> {
        if samples.len() < MIN_ENROLL_SAMPLES {
            return Err(VoiceError::InvalidConfig(format!(
                "speaker enrollment requires at least {MIN_ENROLL_SAMPLES} samples, got {}",
                samples.len()
            )));
        }
        if !threshold.is_finite() || !(-1.0..=1.0).contains(&threshold) {
            return Err(VoiceError::InvalidConfig(format!(
                "invalid speaker threshold: {threshold}"
            )));
        }

        let mut embeddings = Vec::with_capacity(samples.len());
        for sample in samples {
            embeddings.push(self.extract_embedding(sample)?);
        }

        let centroid = average_and_normalize_embeddings(&embeddings)?;
        let sample_count = u8::try_from(samples.len()).unwrap_or(u8::MAX);

        Ok(VoiceProfile {
            model_id: self.model_id.clone(),
            embedding_dim: CAMPLUS_EMBEDDING_DIM,
            sample_count,
            vector: centroid,
            threshold,
        })
    }

    /// Verifies a 16 kHz mono recording (`>= 1.0 s`) against an enrolled [`VoiceProfile`].
    ///
    /// For clips longer than 1.5 s, evaluates up to 5 active 1.2 s sliding windows (0.4 s stride,
    /// skipping silent low-energy windows) and takes the **maximum** cosine similarity so brief
    /// background speech or noise does not cause false rejections.
    pub fn verify(
        &mut self,
        profile: &VoiceProfile,
        pcm_16k: &[f32],
    ) -> Result<VerificationResult, VoiceError> {
        profile.validate(&self.model_id, CAMPLUS_EMBEDDING_DIM)?;
        if pcm_16k.len() < MIN_SPEAKER_AUDIO_SAMPLES {
            return Err(VoiceError::AudioTooShort {
                got_samples: pcm_16k.len(),
                min_samples: MIN_SPEAKER_AUDIO_SAMPLES,
            });
        }

        let windows = select_verification_windows(pcm_16k);
        let mut best_score = f32::NEG_INFINITY;
        for (start, end) in windows {
            let emb = self.extract_embedding(&pcm_16k[start..end])?;
            let score = cosine_similarity(&profile.vector, &emb)?;
            if score > best_score {
                best_score = score;
            }
        }

        if !best_score.is_finite() {
            best_score = -1.0;
        }

        Ok(VerificationResult {
            score: best_score,
            threshold: profile.threshold,
            accepted: best_score >= profile.threshold,
        })
    }
}

/// Computes root-mean-square energy of a PCM slice, ignoring any non-finite samples.
fn window_rms(slice: &[f32]) -> f32 {
    if slice.is_empty() {
        return 0.0;
    }
    let mut sum_sq = 0.0f64;
    for &s in slice {
        if s.is_finite() {
            let v = f64::from(s);
            sum_sq += v * v;
        }
    }
    (sum_sq / (slice.len() as f64)).sqrt() as f32
}

/// Selects candidate `(start, end)` sample slices for CAM++ verification:
/// - Clips `<= 1.5 s` (`24,000` samples) return a single full-clip slice `[(0, pcm.len())]`.
/// - Clips `> 1.5 s` are segmented into `1.2 s` (`19,200`-sample) windows with `0.4 s`
///   (`6,400`-sample) stride, filtering out silent windows (`rms < SPEAKER_SLIDING_MIN_RMS`)
///   and capping the result to at most `SPEAKER_SLIDING_MAX_WINDOWS` (5) evenly distributed
///   active windows.
/// - If every candidate window is below the silence floor, falls back safely to the full clip.
#[must_use]
pub fn select_verification_windows(pcm_16k: &[f32]) -> Vec<(usize, usize)> {
    let len = pcm_16k.len();
    if len == 0 {
        return Vec::new();
    }
    if len <= SPEAKER_SLIDING_MIN_CLIP_SAMPLES || len < SPEAKER_SLIDING_WINDOW_SAMPLES {
        return vec![(0, len)];
    }

    let mut active: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    while start + SPEAKER_SLIDING_WINDOW_SAMPLES <= len {
        let end = start + SPEAKER_SLIDING_WINDOW_SAMPLES;
        if window_rms(&pcm_16k[start..end]) >= SPEAKER_SLIDING_MIN_RMS {
            active.push((start, end));
        }
        start = start.saturating_add(SPEAKER_SLIDING_HOP_SAMPLES);
    }

    // Ensure the trailing 1.2 s tail is also represented if the stride didn't land on `len`.
    let tail_start = len - SPEAKER_SLIDING_WINDOW_SAMPLES;
    let already_has_tail = active.last().is_some_and(|&(s, _)| s == tail_start);
    if !already_has_tail && window_rms(&pcm_16k[tail_start..len]) >= SPEAKER_SLIDING_MIN_RMS {
        active.push((tail_start, len));
    }

    if active.is_empty() {
        return vec![(0, len)];
    }

    if active.len() <= SPEAKER_SLIDING_MAX_WINDOWS {
        return active;
    }

    // Spread the 5 selected windows evenly across the active speech span (including first & last).
    let last_idx = active.len() - 1;
    let mut picked = Vec::with_capacity(SPEAKER_SLIDING_MAX_WINDOWS);
    for slot in 0..SPEAKER_SLIDING_MAX_WINDOWS {
        let idx = (slot * last_idx) / (SPEAKER_SLIDING_MAX_WINDOWS - 1);
        let win = active[idx];
        if picked.last().copied() != Some(win) {
            picked.push(win);
        }
    }
    picked
}

/// Averages equal-length embedding vectors and L2-normalizes the centroid.
pub fn average_and_normalize_embeddings(embeddings: &[Vec<f32>]) -> Result<Vec<f32>, VoiceError> {
    let first = embeddings.first().ok_or_else(|| {
        VoiceError::SpeakerVerification("cannot average empty embedding list".to_owned())
    })?;
    let dim = first.len();
    if dim == 0 {
        return Err(VoiceError::SpeakerVerification(
            "embedding dimension must be greater than zero".to_owned(),
        ));
    }

    let mut acc = vec![0.0f64; dim];
    for emb in embeddings {
        if emb.len() != dim {
            return Err(VoiceError::SpeakerVerification(format!(
                "inconsistent embedding dimensions: expected {dim}, got {}",
                emb.len()
            )));
        }
        for (dst, &val) in acc.iter_mut().zip(emb.iter()) {
            if !val.is_finite() {
                return Err(VoiceError::SpeakerVerification(
                    "embedding contains non-finite value".to_owned(),
                ));
            }
            *dst += f64::from(val);
        }
    }

    let inv_count = 1.0 / (embeddings.len() as f64);
    let mut centroid: Vec<f32> = acc.into_iter().map(|s| (s * inv_count) as f32).collect();
    l2_normalize(&mut centroid)?;
    Ok(centroid)
}

fn dim_matches(actual: i64, expected: i64) -> bool {
    actual <= 0 || actual == expected
}

fn validate_camplus_session(session: &Session) -> Result<(String, String), VoiceError> {
    let input = session.inputs().first().ok_or_else(|| {
        VoiceError::InvalidSpeakerModel("CAM++ model has no inputs".to_owned())
    })?;
    let output = session.outputs().first().ok_or_else(|| {
        VoiceError::InvalidSpeakerModel("CAM++ model has no outputs".to_owned())
    })?;

    let in_shape = input.dtype().tensor_shape().ok_or_else(|| {
        VoiceError::InvalidSpeakerModel("CAM++ input is not a tensor".to_owned())
    })?;
    let out_shape = output.dtype().tensor_shape().ok_or_else(|| {
        VoiceError::InvalidSpeakerModel("CAM++ output is not a tensor".to_owned())
    })?;

    if in_shape.len() != 3
        || !dim_matches(in_shape[0], 1)
        || !dim_matches(in_shape[2], FBANK_NUM_MEL_BINS as i64)
    {
        return Err(VoiceError::InvalidSpeakerModel(format!(
            "CAM++ input must match [batch, T, {FBANK_NUM_MEL_BINS}], got {in_shape:?}"
        )));
    }
    if out_shape.is_empty()
        || !dim_matches(*out_shape.last().unwrap_or(&0), CAMPLUS_EMBEDDING_DIM as i64)
    {
        return Err(VoiceError::InvalidSpeakerModel(format!(
            "CAM++ output last dimension must be {CAMPLUS_EMBEDDING_DIM}, got {out_shape:?}"
        )));
    }

    Ok((input.name().to_owned(), output.name().to_owned()))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn kaldi_fbank_2s_sine_has_expected_shape_finite_values_and_zero_cmvn_mean()
    -> Result<(), Box<dyn std::error::Error>> {
        let num_samples = SPEAKER_SAMPLE_RATE as usize * 2; // 2.0 seconds = 32,000 samples
        let pcm: Vec<f32> = (0..num_samples)
            .map(|i| {
                let t = i as f32 / SPEAKER_SAMPLE_RATE as f32;
                (2.0 * PI * 440.0 * t).sin() * 0.5 + (2.0 * PI * 1200.0 * t).sin() * 0.25
            })
            .collect();

        let extractor = KaldiFbankExtractor::new();
        let feats = extractor.extract(&pcm)?;

        let expected_frames = 1 + (num_samples - FBANK_FRAME_LEN) / FBANK_FRAME_SHIFT;
        assert_eq!(feats.num_frames, expected_frames);
        assert_eq!(feats.num_frames, 198);
        assert_eq!(feats.num_bins, 80);
        assert_eq!(feats.data.len(), expected_frames * 80);
        assert!(
            feats.data.iter().all(|v| v.is_finite()),
            "Fbank output contained NaN or Inf"
        );

        // Verify CMVN: per-bin mean across all T frames must be ~0.0.
        for bin in 0..80 {
            let mut sum = 0.0f64;
            for t in 0..feats.num_frames {
                sum += f64::from(feats.data[t * 80 + bin]);
            }
            let mean = sum / (feats.num_frames as f64);
            assert!(
                mean.abs() < 1e-4,
                "expected CMVN mean ~0.0 for mel bin {bin}, got {mean}"
            );
        }

        Ok(())
    }

    #[test]
    fn cosine_similarity_handles_identical_opposite_and_orthogonal_vectors()
    -> Result<(), Box<dyn std::error::Error>> {
        let a = vec![1.0f32, 2.0, 3.0];
        let neg_a = vec![-1.0f32, -2.0, -3.0];
        let ortho_x = vec![1.0f32, 0.0, 0.0];
        let ortho_y = vec![0.0f32, 1.0, 0.0];

        assert!((cosine_similarity(&a, &a)? - 1.0).abs() < 1e-6);
        assert!((cosine_similarity(&a, &neg_a)? + 1.0).abs() < 1e-6);
        assert!(cosine_similarity(&ortho_x, &ortho_y)?.abs() < 1e-6);
        assert!(cosine_similarity(&a, &ortho_x[..2]).is_err());
        Ok(())
    }

    #[test]
    fn voice_profile_save_load_and_model_mismatch_validation()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut vec = vec![0.0f32; CAMPLUS_EMBEDDING_DIM];
        vec[0] = 1.0;

        let profile = VoiceProfile {
            model_id: DEFAULT_CAMPLUS_MODEL_ID.to_owned(),
            embedding_dim: CAMPLUS_EMBEDDING_DIM,
            sample_count: 4,
            vector: vec,
            threshold: DEFAULT_SPEAKER_THRESHOLD,
        };

        let tmp_path = std::env::temp_dir().join(format!(
            "veil_voice_profile_test_{}.json",
            std::process::id()
        ));
        profile.save(&tmp_path)?;

        let loaded = VoiceProfile::load(
            &tmp_path,
            DEFAULT_CAMPLUS_MODEL_ID,
            CAMPLUS_EMBEDDING_DIM,
        )?;
        assert_eq!(loaded, profile);

        // Wrong model_id must return ProfileMismatch.
        let model_mismatch = VoiceProfile::load(&tmp_path, "different_model_v2", CAMPLUS_EMBEDDING_DIM);
        assert!(matches!(model_mismatch, Err(VoiceError::ProfileMismatch(_))));

        // Wrong embedding_dim must return ProfileMismatch.
        let dim_mismatch = VoiceProfile::load(&tmp_path, DEFAULT_CAMPLUS_MODEL_ID, 256);
        assert!(matches!(dim_mismatch, Err(VoiceError::ProfileMismatch(_))));

        let _ = fs::remove_file(&tmp_path);
        Ok(())
    }

    #[test]
    fn vad_trimming_keeps_speech_plus_100ms_padding_and_falls_back_when_short() {
        let frame_len = 512usize;
        // 80 frames = 40,960 samples (~2.56 s):
        //   frames 0..10  : leading silence (5,120 samples)
        //   frames 10..45 : active speech   (35 * 512 = 17,920 samples = 1.12 s)
        //   frames 45..80 : trailing silence (17,920 samples)
        let total_frames = 80usize;
        let mut pcm = vec![0.0f32; total_frames * frame_len];
        let mut flags = vec![false; total_frames];

        for (frame_idx, flag) in flags.iter_mut().enumerate().take(45).skip(10) {
            *flag = true;
            let start = frame_idx * frame_len;
            for s in &mut pcm[start..start + frame_len] {
                *s = 0.5;
            }
        }

        let trimmed = extract_vad_trimmed_speech(&pcm, &flags, frame_len, SPEAKER_VAD_PAD_SAMPLES);
        let expected_start = 10 * frame_len - SPEAKER_VAD_PAD_SAMPLES;
        let expected_end = 45 * frame_len + SPEAKER_VAD_PAD_SAMPLES;
        assert_eq!(trimmed.len(), expected_end - expected_start);
        assert!(trimmed.len() < pcm.len());
        // First 100 ms is leading pad (zeros), middle is speech (0.5), last 100 ms is trailing pad.
        assert!(trimmed[..SPEAKER_VAD_PAD_SAMPLES].iter().all(|&v| v == 0.0));
        assert!(
            trimmed[SPEAKER_VAD_PAD_SAMPLES..trimmed.len() - SPEAKER_VAD_PAD_SAMPLES]
                .iter()
                .all(|&v| (v - 0.5).abs() < 1e-6)
        );
        assert!(
            trimmed[trimmed.len() - SPEAKER_VAD_PAD_SAMPLES..]
                .iter()
                .all(|&v| v == 0.0)
        );

        // When VAD speech + padding is shorter than 1.0 s, safely fall back to full buffer.
        let mut short_flags = vec![false; total_frames];
        short_flags[20] = true;
        short_flags[21] = true;
        let fallback =
            extract_vad_trimmed_speech(&pcm, &short_flags, frame_len, SPEAKER_VAD_PAD_SAMPLES);
        assert_eq!(fallback.len(), pcm.len());
    }

    #[test]
    fn default_speaker_threshold_is_0_52_and_disjoint_splices_are_click_free() {
        assert!((DEFAULT_SPEAKER_THRESHOLD - 0.52).abs() < 1e-6);

        let frame_len = 512usize;
        // Two separated speech islands with non-zero DC/amplitude across a long silence gap.
        let mut pcm = vec![0.0f32; 80 * frame_len];
        let mut flags = vec![false; 80];
        for (i, flag) in flags.iter_mut().enumerate().take(20).skip(5) {
            *flag = true;
            for s in &mut pcm[i * frame_len..(i + 1) * frame_len] {
                *s = 0.6;
            }
        }
        for (i, flag) in flags.iter_mut().enumerate().take(65).skip(50) {
            *flag = true;
            for s in &mut pcm[i * frame_len..(i + 1) * frame_len] {
                *s = -0.6;
            }
        }

        let trimmed = extract_vad_speech_segments(&pcm, &flags, frame_len, 0);
        assert_eq!(trimmed.len(), 30 * frame_len);
        // At the exact join boundary between +0.6 and -0.6, the 5 ms fade eliminates any hard step.
        let join_idx = 15 * frame_len;
        let step_jump = (trimmed[join_idx] - trimmed[join_idx - 1]).abs();
        assert!(
            step_jump < 0.05,
            "expected smooth splice without click, got step jump {step_jump}"
        );
    }

    #[test]
    fn missing_camplus_model_returns_model_not_found() {
        let err = SpeakerVerifier::new(PathBuf::from("missing_camplus_model.onnx"));
        assert!(matches!(err, Err(VoiceError::ModelNotFound(_))));
    }

    #[test]
    fn sliding_windows_keeps_short_clip_whole_and_segments_long_clips_with_silence_skip() {
        // 1. Short clip (1.2 s <= 1.5 s) -> single full-clip window.
        let short_clip = vec![0.1f32; 19_200];
        assert_eq!(select_verification_windows(&short_clip), vec![(0, 19_200)]);

        // 2. Boundary clip (exactly 1.5 s) -> still single full-clip window.
        let boundary_clip = vec![0.1f32; SPEAKER_SLIDING_MIN_CLIP_SAMPLES];
        assert_eq!(
            select_verification_windows(&boundary_clip),
            vec![(0, SPEAKER_SLIDING_MIN_CLIP_SAMPLES)]
        );

        // 3. Long active clip (4.0 s = 64,000 samples) -> 1.2 s windows, capped at <= 5.
        let long_active = vec![0.15f32; 64_000];
        let windows = select_verification_windows(&long_active);
        assert_eq!(windows.len(), SPEAKER_SLIDING_MAX_WINDOWS);
        assert_eq!(windows[0], (0, SPEAKER_SLIDING_WINDOW_SAMPLES));
        assert_eq!(
            windows[windows.len() - 1],
            (64_000 - SPEAKER_SLIDING_WINDOW_SAMPLES, 64_000)
        );
        for &(s, e) in &windows {
            assert_eq!(e - s, SPEAKER_SLIDING_WINDOW_SAMPLES);
        }

        // 4. Long clip with 2.0 s silence followed by 1.5 s active speech -> skips silent windows.
        let mut mixed = vec![0.0f32; 32_000];
        mixed.extend(std::iter::repeat_n(0.2f32, 24_000));
        let mixed_windows = select_verification_windows(&mixed);
        assert!(!mixed_windows.is_empty());
        assert!(mixed_windows.len() <= SPEAKER_SLIDING_MAX_WINDOWS);
        for &(s, e) in &mixed_windows {
            assert!(
                window_rms(&mixed[s..e]) >= SPEAKER_SLIDING_MIN_RMS,
                "silent window ({s}..{e}) should have been skipped"
            );
        }

        // 5. Long all-silent clip -> safely falls back to full clip instead of returning empty.
        let all_silent = vec![0.0f32; 48_000];
        assert_eq!(select_verification_windows(&all_silent), vec![(0, 48_000)]);
    }

    #[test]
    #[ignore = "Requires SPEAKER_MODEL_PATH pointing to local CAM++ .onnx model"]
    fn camplus_extracts_normalized_192_dim_embedding_and_enforces_min_duration()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::var("SPEAKER_MODEL_PATH")?;
        let mut verifier = SpeakerVerifier::new(path)?;

        // Audio shorter than 1.0s must be rejected.
        let short = vec![0.0f32; MIN_SPEAKER_AUDIO_SAMPLES - 1];
        assert!(matches!(
            verifier.extract_embedding(&short),
            Err(VoiceError::AudioTooShort { .. })
        ));

        // 1.5s synthetic tone should yield a valid unit-norm 192-dim embedding.
        let tone: Vec<f32> = (0..24_000)
            .map(|i| (2.0 * PI * 220.0 * (i as f32) / 16_000.0).sin() * 0.3)
            .collect();
        let emb = verifier.extract_embedding(&tone)?;
        assert_eq!(emb.len(), CAMPLUS_EMBEDDING_DIM);
        let norm: f32 = emb.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-3, "expected unit norm, got {norm}");

        let profile = verifier.enroll(&[&tone, &tone, &tone])?;
        let res = verifier.verify(&profile, &tone)?;
        assert!(res.accepted);
        assert!(res.score > 0.99);
        Ok(())
    }
}
