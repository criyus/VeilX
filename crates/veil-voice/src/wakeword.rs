//! openWakeWord 3-stage ONNX engine (`melspectrogram` -> `embedding_model` -> `wakeword`).
//!
//! Pipeline contract (16 kHz mono):
//! 1. Each step consumes `1280` samples (80 ms) of `f32` PCM in `[-1.0, 1.0]`.
//! 2. CRITICAL SCALING: `melspectrogram.onnx` expects **int16-scaled** `f32` (`sample * 32767.0`),
//!    NOT normalized `[-1.0, 1.0]`.
//! 3. Mel outputs are normalized with `val / 10.0 + 2.0`.
//! 4. Rolling mel window (`[1, 76, 32, 1]`) feeds `embedding_model.onnx` -> 96-dim embedding.
//! 5. Rolling embedding window (`[1, 16, 96]`) feeds `wakeword.onnx` -> probability in `[0.0, 1.0]`.
//!
//! Threading invariant:
//! - All three ONNX Runtime sessions are locked to `intra_threads = 1` and `inter_threads = 1`.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use ort::session::Session;
use ort::value::TensorRef;

use crate::vad::shared_ort_env;
use crate::VoiceError;

/// Number of new 16 kHz mono samples consumed per openWakeWord step (80 ms).
pub const WAKEWORD_STEP_SAMPLES: usize = 1280;

/// Rolling lookback prepended to dynamic-length `melspectrogram.onnx` calls (`3 * 160 = 480`)
/// so each 1280-sample step yields 8 contiguous 10 ms mel frames without dropping hop boundaries.
pub const MEL_LOOKBACK_SAMPLES: usize = 480;

/// Number of mel frequency bins produced by `melspectrogram.onnx`.
pub const MEL_BINS: usize = 32;

/// Number of mel frames required by `embedding_model.onnx` (`[1, 76, 32, 1]`).
pub const MEL_WINDOW_FRAMES: usize = 76;

/// Dimensionality of each embedding produced by `embedding_model.onnx`.
pub const EMBEDDING_DIM: usize = 96;

/// Number of consecutive embeddings required by `wakeword.onnx` (`[1, 16, 96]`).
pub const EMBEDDING_WINDOW_FRAMES: usize = 16;

/// Scale factor converting normalized `[-1.0, 1.0]` PCM to openWakeWord's int16-range `f32`.
pub const MEL_PCM_SCALE: f32 = 32_767.0;

/// Model paths for the 3-stage openWakeWord pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeWordConfig {
    /// Path to `melspectrogram.onnx`.
    pub mel_model_path: PathBuf,
    /// Path to `embedding_model.onnx`.
    pub embedding_model_path: PathBuf,
    /// Path to the target wake-word classifier (e.g. `hey_veil.onnx`).
    pub wakeword_model_path: PathBuf,
}

/// Converts normalized `[-1.0, 1.0]` `f32` PCM to int16-scaled `f32` (`sample * 32767.0`)
/// expected by openWakeWord's `melspectrogram.onnx`.
#[inline]
pub fn scale_pcm_sample_for_mel(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    sample.clamp(-1.0, 1.0) * MEL_PCM_SCALE
}

/// Scales a slice of normalized `f32` PCM into `dst` for `melspectrogram.onnx`.
pub fn scale_pcm_for_mel(src: &[f32], dst: &mut [f32]) {
    for (out, &inp) in dst.iter_mut().zip(src.iter()) {
        *out = scale_pcm_sample_for_mel(inp);
    }
}

/// Applies openWakeWord's mandatory post-mel spectrogram normalization (`val / 10.0 + 2.0`).
#[inline]
pub fn normalize_mel_value(raw: f32) -> f32 {
    if !raw.is_finite() {
        return 2.0;
    }
    raw / 10.0 + 2.0
}

/// Rolling FIFO buffer holding the latest `MEL_WINDOW_FRAMES` (76) 32-bin mel frames.
#[derive(Debug, Clone)]
pub struct MelFrameBuffer {
    frames: VecDeque<[f32; MEL_BINS]>,
    total_pushed: usize,
}

impl Default for MelFrameBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl MelFrameBuffer {
    /// Creates a zero-initialized rolling mel buffer of capacity `76`.
    #[must_use]
    pub fn new() -> Self {
        let mut frames = VecDeque::with_capacity(MEL_WINDOW_FRAMES);
        for _ in 0..MEL_WINDOW_FRAMES {
            frames.push_back([0.0; MEL_BINS]);
        }
        Self {
            frames,
            total_pushed: 0,
        }
    }

    /// Pushes a single 32-bin mel frame, evicting the oldest frame.
    pub fn push_frame(&mut self, frame: [f32; MEL_BINS]) {
        if self.frames.len() >= MEL_WINDOW_FRAMES {
            let _ = self.frames.pop_front();
        }
        self.frames.push_back(frame);
        self.total_pushed = self.total_pushed.saturating_add(1);
    }

    /// Returns `true` once at least `76` real mel frames have been pushed since creation/reset.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.total_pushed >= MEL_WINDOW_FRAMES
    }

    /// Copies the `[1, 76, 32, 1]` window in chronological order into `out`.
    pub fn write_tensor_data(&self, out: &mut [f32; MEL_WINDOW_FRAMES * MEL_BINS]) {
        for (idx, frame) in self.frames.iter().enumerate() {
            let start = idx * MEL_BINS;
            out[start..start + MEL_BINS].copy_from_slice(frame);
        }
    }

    /// Clears all buffered frames back to zeros.
    pub fn reset(&mut self) {
        for frame in &mut self.frames {
            frame.fill(0.0);
        }
        self.total_pushed = 0;
    }
}

/// Rolling FIFO buffer holding the latest `EMBEDDING_WINDOW_FRAMES` (16) 96-dim embeddings.
#[derive(Debug, Clone)]
pub struct EmbeddingBuffer {
    embeddings: VecDeque<[f32; EMBEDDING_DIM]>,
    total_pushed: usize,
}

impl Default for EmbeddingBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl EmbeddingBuffer {
    /// Creates a zero-initialized rolling embedding buffer of capacity `16`.
    #[must_use]
    pub fn new() -> Self {
        let mut embeddings = VecDeque::with_capacity(EMBEDDING_WINDOW_FRAMES);
        for _ in 0..EMBEDDING_WINDOW_FRAMES {
            embeddings.push_back([0.0; EMBEDDING_DIM]);
        }
        Self {
            embeddings,
            total_pushed: 0,
        }
    }

    /// Pushes a 96-dim embedding vector, evicting the oldest vector.
    pub fn push_embedding(&mut self, emb: [f32; EMBEDDING_DIM]) {
        if self.embeddings.len() >= EMBEDDING_WINDOW_FRAMES {
            let _ = self.embeddings.pop_front();
        }
        self.embeddings.push_back(emb);
        self.total_pushed = self.total_pushed.saturating_add(1);
    }

    /// Returns `true` once at least `16` embeddings have been pushed since creation/reset.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.total_pushed >= EMBEDDING_WINDOW_FRAMES
    }

    /// Copies the `[1, 16, 96]` window in chronological order into `out`.
    pub fn write_tensor_data(&self, out: &mut [f32; EMBEDDING_WINDOW_FRAMES * EMBEDDING_DIM]) {
        for (idx, emb) in self.embeddings.iter().enumerate() {
            let start = idx * EMBEDDING_DIM;
            out[start..start + EMBEDDING_DIM].copy_from_slice(emb);
        }
    }

    /// Clears all buffered embeddings back to zeros.
    pub fn reset(&mut self) {
        for emb in &mut self.embeddings {
            emb.fill(0.0);
        }
        self.total_pushed = 0;
    }
}

/// Stateful 3-stage openWakeWord ONNX detector.
pub struct WakeWordEngine {
    mel_session: Session,
    mel_input_name: String,
    mel_output_name: String,
    mel_fixed_1280: bool,

    emb_session: Session,
    emb_input_name: String,
    emb_output_name: String,

    ww_session: Session,
    ww_input_name: String,
    ww_output_name: String,

    raw_lookback: [f32; MEL_LOOKBACK_SAMPLES],
    mel_input_scratch: Vec<f32>,
    mel_buffer: MelFrameBuffer,
    mel_tensor_scratch: [f32; MEL_WINDOW_FRAMES * MEL_BINS],
    embedding_buffer: EmbeddingBuffer,
    embedding_tensor_scratch: [f32; EMBEDDING_WINDOW_FRAMES * EMBEDDING_DIM],
}

impl WakeWordEngine {
    /// Opens all three openWakeWord ONNX models with `intra_threads = 1` and `inter_threads = 1`,
    /// validating input/output tensor ranks and fixed dimensions up front.
    pub fn new(config: &WakeWordConfig) -> Result<Self, VoiceError> {
        let mel_session = build_single_thread_session(&config.mel_model_path)?;
        let emb_session = build_single_thread_session(&config.embedding_model_path)?;
        let ww_session = build_single_thread_session(&config.wakeword_model_path)?;

        let (mel_input_name, mel_output_name, mel_fixed_1280) =
            validate_mel_session(&mel_session)?;
        let (emb_input_name, emb_output_name) = validate_embedding_session(&emb_session)?;
        let (ww_input_name, ww_output_name) = validate_wakeword_session(&ww_session)?;

        let mel_input_len = if mel_fixed_1280 {
            WAKEWORD_STEP_SAMPLES
        } else {
            MEL_LOOKBACK_SAMPLES + WAKEWORD_STEP_SAMPLES
        };

        Ok(Self {
            mel_session,
            mel_input_name,
            mel_output_name,
            mel_fixed_1280,
            emb_session,
            emb_input_name,
            emb_output_name,
            ww_session,
            ww_input_name,
            ww_output_name,
            raw_lookback: [0.0; MEL_LOOKBACK_SAMPLES],
            mel_input_scratch: vec![0.0; mel_input_len],
            mel_buffer: MelFrameBuffer::new(),
            mel_tensor_scratch: [0.0; MEL_WINDOW_FRAMES * MEL_BINS],
            embedding_buffer: EmbeddingBuffer::new(),
            embedding_tensor_scratch: [0.0; EMBEDDING_WINDOW_FRAMES * EMBEDDING_DIM],
        })
    }

    /// Resets all rolling audio, mel-spectrogram, and embedding buffers.
    pub fn reset(&mut self) {
        self.raw_lookback.fill(0.0);
        self.mel_buffer.reset();
        self.embedding_buffer.reset();
    }

    /// Processes a single 1280-sample (80 ms at 16 kHz) normalized `f32` PCM frame through
    /// `melspectrogram` -> `embedding_model` -> `wakeword` and returns the detection score
    /// in `[0.0, 1.0]`.
    pub fn process_chunk(&mut self, pcm_1280: &[f32]) -> Result<f32, VoiceError> {
        if pcm_1280.len() != WAKEWORD_STEP_SAMPLES {
            return Err(VoiceError::WakeWordInference(format!(
                "expected {WAKEWORD_STEP_SAMPLES} samples per wakeword chunk, got {}",
                pcm_1280.len()
            )));
        }

        // Stage 1: Scale normalized [-1, 1] audio to int16-range f32 (* 32767.0) and run mel model.
        if self.mel_fixed_1280 {
            scale_pcm_for_mel(pcm_1280, &mut self.mel_input_scratch);
        } else {
            self.mel_input_scratch[..MEL_LOOKBACK_SAMPLES].copy_from_slice(&self.raw_lookback);
            scale_pcm_for_mel(pcm_1280, &mut self.mel_input_scratch[MEL_LOOKBACK_SAMPLES..]);
            let tail_start = self.mel_input_scratch.len() - MEL_LOOKBACK_SAMPLES;
            self.raw_lookback
                .copy_from_slice(&self.mel_input_scratch[tail_start..]);
        }

        let mel_len = self.mel_input_scratch.len();
        let mel_in_tensor = TensorRef::from_array_view(([1usize, mel_len], &self.mel_input_scratch[..]))
            .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?;

        let mel_outputs = self
            .mel_session
            .run(ort::inputs![self.mel_input_name.as_str() => mel_in_tensor])
            .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?;

        let mel_val = mel_outputs.get(self.mel_output_name.as_str()).ok_or_else(|| {
            VoiceError::InvalidWakeWordModel(format!(
                "missing mel output tensor '{}'",
                self.mel_output_name
            ))
        })?;
        let (_, mel_slice) = mel_val
            .try_extract_tensor::<f32>()
            .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?;

        if mel_slice.is_empty() || !mel_slice.len().is_multiple_of(MEL_BINS) {
            return Err(VoiceError::InvalidWakeWordModel(format!(
                "melspectrogram output length {} is not a positive multiple of {MEL_BINS}",
                mel_slice.len()
            )));
        }

        for raw_frame in mel_slice.as_chunks::<MEL_BINS>().0 {
            let mut norm_frame = [0.0f32; MEL_BINS];
            for (dst, &raw) in norm_frame.iter_mut().zip(raw_frame.iter()) {
                *dst = normalize_mel_value(raw);
            }
            self.mel_buffer.push_frame(norm_frame);
        }

        // Wait until the 76-frame mel buffer has warmed up before emitting embeddings.
        if !self.mel_buffer.is_ready() {
            return Ok(0.0);
        }

        // Stage 2: Run embedding_model.onnx on [1, 76, 32, 1] -> 96-dim embedding.
        self.mel_buffer
            .write_tensor_data(&mut self.mel_tensor_scratch);
        let emb_in_tensor = TensorRef::from_array_view((
            [1usize, MEL_WINDOW_FRAMES, MEL_BINS, 1],
            &self.mel_tensor_scratch[..],
        ))
        .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?;

        let emb_outputs = self
            .emb_session
            .run(ort::inputs![self.emb_input_name.as_str() => emb_in_tensor])
            .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?;

        let emb_val = emb_outputs.get(self.emb_output_name.as_str()).ok_or_else(|| {
            VoiceError::InvalidWakeWordModel(format!(
                "missing embedding output tensor '{}'",
                self.emb_output_name
            ))
        })?;
        let (_, emb_slice) = emb_val
            .try_extract_tensor::<f32>()
            .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?;

        if emb_slice.len() != EMBEDDING_DIM {
            return Err(VoiceError::InvalidWakeWordModel(format!(
                "expected {EMBEDDING_DIM}-dim embedding, got {}",
                emb_slice.len()
            )));
        }

        let mut emb_arr = [0.0f32; EMBEDDING_DIM];
        for (dst, &val) in emb_arr.iter_mut().zip(emb_slice.iter()) {
            *dst = if val.is_finite() { val } else { 0.0 };
        }
        self.embedding_buffer.push_embedding(emb_arr);

        if !self.embedding_buffer.is_ready() {
            return Ok(0.0);
        }

        // Stage 3: Run wakeword.onnx on [1, 16, 96] -> probability score in [0.0, 1.0].
        self.embedding_buffer
            .write_tensor_data(&mut self.embedding_tensor_scratch);
        let ww_in_tensor = TensorRef::from_array_view((
            [1usize, EMBEDDING_WINDOW_FRAMES, EMBEDDING_DIM],
            &self.embedding_tensor_scratch[..],
        ))
        .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?;

        let ww_outputs = self
            .ww_session
            .run(ort::inputs![self.ww_input_name.as_str() => ww_in_tensor])
            .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?;

        let ww_val = ww_outputs.get(self.ww_output_name.as_str()).ok_or_else(|| {
            VoiceError::InvalidWakeWordModel(format!(
                "missing wakeword output tensor '{}'",
                self.ww_output_name
            ))
        })?;
        let (_, score_slice) = ww_val
            .try_extract_tensor::<f32>()
            .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?;

        let raw_score = score_slice.first().copied().ok_or_else(|| {
            VoiceError::WakeWordInference("empty wakeword output tensor".to_owned())
        })?;

        Ok(if raw_score.is_finite() {
            raw_score.clamp(0.0, 1.0)
        } else {
            0.0
        })
    }
}

fn build_single_thread_session(path: &Path) -> Result<Session, VoiceError> {
    if !path.is_file() {
        return Err(VoiceError::ModelNotFound(path.to_path_buf()));
    }

    let env = shared_ort_env()?;
    let mut builder = Session::builder(env)
        .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?
        .with_intra_threads(1)
        .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?
        .with_inter_threads(1)
        .map_err(|e| VoiceError::WakeWordInference(e.to_string()))?;

    builder
        .commit_from_file(path)
        .map_err(|e| VoiceError::WakeWordInference(e.to_string()))
}

fn dim_matches(actual: i64, expected: i64) -> bool {
    actual <= 0 || actual == expected
}

fn validate_mel_session(session: &Session) -> Result<(String, String, bool), VoiceError> {
    let input = session.inputs().first().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("melspectrogram model has no inputs".to_owned())
    })?;
    let output = session.outputs().first().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("melspectrogram model has no outputs".to_owned())
    })?;

    let in_shape = input.dtype().tensor_shape().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("melspectrogram input is not a tensor".to_owned())
    })?;
    let out_shape = output.dtype().tensor_shape().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("melspectrogram output is not a tensor".to_owned())
    })?;

    let fixed_1280 = validate_mel_shapes(in_shape, out_shape)?;
    Ok((
        input.name().to_owned(),
        output.name().to_owned(),
        fixed_1280,
    ))
}

fn validate_mel_shapes(in_shape: &[i64], out_shape: &[i64]) -> Result<bool, VoiceError> {
    if in_shape.len() != 2 || !dim_matches(in_shape[0], 1) {
        return Err(VoiceError::InvalidWakeWordModel(format!(
            "melspectrogram input must have rank 2 [batch, samples], got {in_shape:?}"
        )));
    }
    if out_shape.len() < 2 || !dim_matches(*out_shape.last().unwrap_or(&0), MEL_BINS as i64) {
        return Err(VoiceError::InvalidWakeWordModel(format!(
            "melspectrogram output last dimension must be {MEL_BINS}, got {out_shape:?}"
        )));
    }
    Ok(in_shape[1] == WAKEWORD_STEP_SAMPLES as i64)
}

fn validate_embedding_session(session: &Session) -> Result<(String, String), VoiceError> {
    let input = session.inputs().first().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("embedding_model has no inputs".to_owned())
    })?;
    let output = session.outputs().first().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("embedding_model has no outputs".to_owned())
    })?;

    let in_shape = input.dtype().tensor_shape().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("embedding_model input is not a tensor".to_owned())
    })?;
    let out_shape = output.dtype().tensor_shape().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("embedding_model output is not a tensor".to_owned())
    })?;

    validate_embedding_shapes(in_shape, out_shape)?;
    Ok((input.name().to_owned(), output.name().to_owned()))
}

fn validate_embedding_shapes(in_shape: &[i64], out_shape: &[i64]) -> Result<(), VoiceError> {
    if in_shape.len() != 4
        || !dim_matches(in_shape[0], 1)
        || !dim_matches(in_shape[1], MEL_WINDOW_FRAMES as i64)
        || !dim_matches(in_shape[2], MEL_BINS as i64)
        || !dim_matches(in_shape[3], 1)
    {
        return Err(VoiceError::InvalidWakeWordModel(format!(
            "embedding_model input must match [1, {MEL_WINDOW_FRAMES}, {MEL_BINS}, 1], got {in_shape:?}"
        )));
    }
    if out_shape.is_empty() || !dim_matches(*out_shape.last().unwrap_or(&0), EMBEDDING_DIM as i64) {
        return Err(VoiceError::InvalidWakeWordModel(format!(
            "embedding_model output last dimension must be {EMBEDDING_DIM}, got {out_shape:?}"
        )));
    }
    Ok(())
}

fn validate_wakeword_session(session: &Session) -> Result<(String, String), VoiceError> {
    let input = session.inputs().first().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("wakeword model has no inputs".to_owned())
    })?;
    let output = session.outputs().first().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("wakeword model has no outputs".to_owned())
    })?;

    let in_shape = input.dtype().tensor_shape().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("wakeword input is not a tensor".to_owned())
    })?;
    let out_shape = output.dtype().tensor_shape().ok_or_else(|| {
        VoiceError::InvalidWakeWordModel("wakeword output is not a tensor".to_owned())
    })?;

    validate_wakeword_shapes(in_shape, out_shape)?;
    Ok((input.name().to_owned(), output.name().to_owned()))
}

fn validate_wakeword_shapes(in_shape: &[i64], out_shape: &[i64]) -> Result<(), VoiceError> {
    if in_shape.len() != 3
        || !dim_matches(in_shape[0], 1)
        || !dim_matches(in_shape[1], EMBEDDING_WINDOW_FRAMES as i64)
        || !dim_matches(in_shape[2], EMBEDDING_DIM as i64)
    {
        return Err(VoiceError::InvalidWakeWordModel(format!(
            "wakeword input must match [1, {EMBEDDING_WINDOW_FRAMES}, {EMBEDDING_DIM}], got {in_shape:?}"
        )));
    }
    if out_shape.is_empty() || !dim_matches(*out_shape.last().unwrap_or(&0), 1) {
        return Err(VoiceError::InvalidWakeWordModel(format!(
            "wakeword output last dimension must be 1, got {out_shape:?}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mel_scaling_and_output_normalization_follow_openwakeword_contract() {
        let mut scaled = [0.0f32; 5];
        scale_pcm_for_mel(&[-1.5, -1.0, 0.0, 0.5, f32::NAN], &mut scaled);
        assert_eq!(scaled[0], -32_767.0);
        assert_eq!(scaled[1], -32_767.0);
        assert_eq!(scaled[2], 0.0);
        assert!((scaled[3] - 16_383.5).abs() < 1e-3);
        assert_eq!(scaled[4], 0.0);

        assert!((normalize_mel_value(0.0) - 2.0).abs() < 1e-6);
        assert!((normalize_mel_value(-20.0) - 0.0).abs() < 1e-6);
        assert!((normalize_mel_value(15.0) - 3.5).abs() < 1e-6);
        assert!((normalize_mel_value(f32::NAN) - 2.0).abs() < 1e-6);
    }

    #[test]
    fn mel_and_embedding_ring_buffers_slide_chronologically_and_reset() {
        let mut mel_buf = MelFrameBuffer::new();
        assert!(!mel_buf.is_ready());

        // Push 80 distinct frames; frames 4..80 (76 frames) must remain in order.
        for i in 0..80usize {
            mel_buf.push_frame([i as f32; MEL_BINS]);
        }
        assert!(mel_buf.is_ready());

        let mut flat_mel = [0.0f32; MEL_WINDOW_FRAMES * MEL_BINS];
        mel_buf.write_tensor_data(&mut flat_mel);
        assert_eq!(flat_mel[0], 4.0);
        assert_eq!(flat_mel[MEL_BINS - 1], 4.0);
        assert_eq!(flat_mel[(MEL_WINDOW_FRAMES - 1) * MEL_BINS], 79.0);

        mel_buf.reset();
        assert!(!mel_buf.is_ready());
        mel_buf.write_tensor_data(&mut flat_mel);
        assert!(flat_mel.iter().all(|&v| v == 0.0));

        let mut emb_buf = EmbeddingBuffer::new();
        assert!(!emb_buf.is_ready());
        for i in 0..20usize {
            emb_buf.push_embedding([i as f32; EMBEDDING_DIM]);
        }
        assert!(emb_buf.is_ready());

        let mut flat_emb = [0.0f32; EMBEDDING_WINDOW_FRAMES * EMBEDDING_DIM];
        emb_buf.write_tensor_data(&mut flat_emb);
        assert_eq!(flat_emb[0], 4.0);
        assert_eq!(flat_emb[(EMBEDDING_WINDOW_FRAMES - 1) * EMBEDDING_DIM], 19.0);

        emb_buf.reset();
        assert!(!emb_buf.is_ready());
        emb_buf.write_tensor_data(&mut flat_emb);
        assert!(flat_emb.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn shape_validators_accept_valid_openwakeword_shapes_and_reject_mismatches() {
        assert!(validate_mel_shapes(&[-1, -1], &[-1, 1, -1, 32]).is_ok());
        assert_eq!(
            validate_mel_shapes(&[1, 1280], &[1, 1, 5, 32]).ok(),
            Some(true)
        );
        assert!(validate_mel_shapes(&[1, 1280], &[1, 1, 5, 80]).is_err());

        assert!(validate_embedding_shapes(&[-1, 76, 32, 1], &[-1, 1, 1, 96]).is_ok());
        assert!(validate_embedding_shapes(&[1, 76, 80, 1], &[1, 96]).is_err());

        assert!(validate_wakeword_shapes(&[-1, 16, 96], &[-1, 1]).is_ok());
        assert!(validate_wakeword_shapes(&[1, 16, 192], &[1, 1]).is_err());
    }

    #[test]
    fn missing_wakeword_model_returns_model_not_found() {
        let cfg = WakeWordConfig {
            mel_model_path: PathBuf::from("missing_melspectrogram.onnx"),
            embedding_model_path: PathBuf::from("missing_embedding_model.onnx"),
            wakeword_model_path: PathBuf::from("missing_hey_veil.onnx"),
        };
        assert!(matches!(
            WakeWordEngine::new(&cfg),
            Err(VoiceError::ModelNotFound(_))
        ));
    }

    #[test]
    #[ignore = "Requires OWW_MEL_PATH, OWW_EMBEDDING_PATH, and OWW_WAKEWORD_PATH pointing to local .onnx files"]
    fn openwakeword_silence_scores_below_threshold() -> Result<(), Box<dyn std::error::Error>> {
        let cfg = WakeWordConfig {
            mel_model_path: PathBuf::from(std::env::var("OWW_MEL_PATH")?),
            embedding_model_path: PathBuf::from(std::env::var("OWW_EMBEDDING_PATH")?),
            wakeword_model_path: PathBuf::from(std::env::var("OWW_WAKEWORD_PATH")?),
        };
        let mut engine = WakeWordEngine::new(&cfg)?;
        let silence = [0.0f32; WAKEWORD_STEP_SAMPLES];
        let mut max_score = 0.0f32;
        for _ in 0..30 {
            let score = engine.process_chunk(&silence)?;
            assert!(score.is_finite() && (0.0..=1.0).contains(&score));
            max_score = max_score.max(score);
        }
        assert!(
            max_score < 0.5,
            "expected low wakeword score on silence, got {max_score}"
        );
        engine.reset();
        Ok(())
    }
}
