//! Silero VAD v5 ONNX wrapper (`ort`).
//!
//! Model contract (16 kHz):
//! - Input `"input"`: `[1, 576]` `f32` = 64 rolling context samples + 512 new samples.
//! - Input `"state"`: `[2, 1, 128]` `f32` recurrent hidden state.
//! - Input `"sr"`: `16_000_i64` scalar (rank 0) or `[1]` (detected automatically from session metadata).
//! - Output `"output"`: `[1, 1]` `f32` speech probability in `[0.0, 1.0]`.
//! - Output `"stateN"`: `[2, 1, 128]` `f32` updated recurrent hidden state.
//!
//! Threading invariant:
//! - ONNX Runtime session is locked to `intra_threads = 1` and `inter_threads = 1`.

use std::path::Path;
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::value::TensorRef;

use crate::VoiceError;

/// Sample rate required by Silero VAD v5 in this pipeline.
pub const VAD_SAMPLE_RATE: i64 = 16_000;

/// Number of new 16 kHz samples per VAD inference step (32 ms).
pub const VAD_WINDOW_SAMPLES: usize = 512;

/// Number of rolling context samples prepended from the previous step at 16 kHz.
pub const VAD_CONTEXT_SAMPLES: usize = 64;

/// Total input length per step (`64 + 512 = 576`).
pub const VAD_EFFECTIVE_INPUT_SAMPLES: usize = VAD_CONTEXT_SAMPLES + VAD_WINDOW_SAMPLES;

/// Flat length of the `[2, 1, 128]` recurrent state tensor (`256` elements).
pub const VAD_STATE_LEN: usize = 2 * 128;

const EXPECTED_INPUT_NAMES: [&str; 3] = ["input", "state", "sr"];
const EXPECTED_OUTPUT_NAMES: [&str; 2] = ["output", "stateN"];

/// Process-wide ONNX Runtime environment (`ort` 2.0 allows only one environment per process).
static ORT_ENV: OnceLock<Result<Environment, String>> = OnceLock::new();

pub(crate) fn shared_ort_env() -> Result<&'static Environment, VoiceError> {
    let result = ORT_ENV.get_or_init(|| {
        ort::init()
            .with_name("veil-voice")
            .build()
            .map_err(|e| e.to_string())
    });

    match result {
        Ok(env) => Ok(env),
        Err(msg) => Err(VoiceError::VadInference(format!(
            "failed to initialize ONNX Runtime environment: {msg}"
        ))),
    }
}

/// Builds a minimal-footprint single-threaded CPU ONNX Runtime session shared across all
/// real-time voice models (`silero_vad`, `openWakeWord`, `camplus`):
/// - `intra_threads = 1`, `inter_threads = 1`, `parallel_execution = false`
/// - `memory_pattern = false` and CPU arena allocator disabled (`with_arena_allocator(false)`)
///   so small audio models never bloat process RSS and return freed memory promptly on drop.
pub(crate) fn build_low_mem_cpu_session(
    path: &Path,
    map_err: impl Fn(String) -> VoiceError,
) -> Result<Session, VoiceError> {
    let env = shared_ort_env()?;
    let mut builder = Session::builder(env)
        .map_err(|e| map_err(e.to_string()))?
        .with_intra_threads(1)
        .map_err(|e| map_err(e.to_string()))?
        .with_inter_threads(1)
        .map_err(|e| map_err(e.to_string()))?
        .with_parallel_execution(false)
        .map_err(|e| map_err(e.to_string()))?
        .with_memory_pattern(false)
        .map_err(|e| map_err(e.to_string()))?
        .with_execution_providers([ort::ep::CPU::default()
            .with_arena_allocator(false)
            .build()])
        .map_err(|e| map_err(e.to_string()))?;

    builder
        .commit_from_file(path)
        .map_err(|e| map_err(e.to_string()))
}

/// Stateful Silero VAD v5 inference wrapper operating on 16 kHz 512-sample windows.
pub struct SileroVad {
    session: Session,
    sr_is_1d: bool,
    context: [f32; VAD_CONTEXT_SAMPLES],
    state: [f32; VAD_STATE_LEN],
    input_scratch: [f32; VAD_EFFECTIVE_INPUT_SAMPLES],
}

impl SileroVad {
    /// Opens a Silero VAD v5 ONNX model from `model_path`, enforces single-threaded execution
    /// (`intra_threads = 1`, `inter_threads = 1`), and asserts expected v5 input/output names.
    pub fn new(model_path: impl AsRef<Path>) -> Result<Self, VoiceError> {
        let path = model_path.as_ref();
        if !path.is_file() {
            return Err(VoiceError::ModelNotFound(path.to_path_buf()));
        }

        let session = build_low_mem_cpu_session(path, VoiceError::VadInference)?;

        let sr_is_1d = assert_silero_v5_io_signature(&session)?;

        Ok(Self {
            session,
            sr_is_1d,
            context: [0.0; VAD_CONTEXT_SAMPLES],
            state: [0.0; VAD_STATE_LEN],
            input_scratch: [0.0; VAD_EFFECTIVE_INPUT_SAMPLES],
        })
    }

    /// Resets the rolling 64-sample context and `[2, 1, 128]` recurrent state to zeros.
    pub fn reset(&mut self) {
        self.context.fill(0.0);
        self.state.fill(0.0);
    }

    /// Runs Silero VAD v5 on a single 512-sample (32 ms) 16 kHz mono frame and returns
    /// the speech probability in `[0.0, 1.0]`.
    pub fn process_chunk(&mut self, chunk_512: &[f32]) -> Result<f32, VoiceError> {
        if chunk_512.len() != VAD_WINDOW_SAMPLES {
            return Err(VoiceError::VadInference(format!(
                "expected {VAD_WINDOW_SAMPLES} samples per VAD chunk, got {}",
                chunk_512.len()
            )));
        }

        // Concatenate 64-sample rolling context + 512 new samples into [1, 576].
        self.input_scratch[..VAD_CONTEXT_SAMPLES].copy_from_slice(&self.context);
        for (dst, &src) in self.input_scratch[VAD_CONTEXT_SAMPLES..]
            .iter_mut()
            .zip(chunk_512.iter())
        {
            *dst = if src.is_finite() { src } else { 0.0 };
        }

        let sr_data = [VAD_SAMPLE_RATE];

        let input_tensor = TensorRef::from_array_view((
            [1usize, VAD_EFFECTIVE_INPUT_SAMPLES],
            &self.input_scratch[..],
        ))
        .map_err(|e| VoiceError::VadInference(e.to_string()))?;

        let state_tensor = TensorRef::from_array_view(([2usize, 1, 128], &self.state[..]))
            .map_err(|e| VoiceError::VadInference(e.to_string()))?;

        let sr_tensor = if self.sr_is_1d {
            TensorRef::from_array_view(([1usize], &sr_data[..]))
        } else {
            TensorRef::from_array_view((&[] as &[usize], &sr_data[..]))
        }
        .map_err(|e| VoiceError::VadInference(e.to_string()))?;

        let outputs = self
            .session
            .run(ort::inputs![
                "input" => input_tensor,
                "state" => state_tensor,
                "sr" => sr_tensor,
            ])
            .map_err(|e| VoiceError::VadInference(e.to_string()))?;

        let output_val = outputs.get("output").ok_or_else(|| {
            VoiceError::InvalidVadModel("missing 'output' tensor in VAD inference result".to_owned())
        })?;
        let (_, prob_slice) = output_val
            .try_extract_tensor::<f32>()
            .map_err(|e| VoiceError::VadInference(e.to_string()))?;
        let raw_prob = prob_slice.first().copied().ok_or_else(|| {
            VoiceError::VadInference("empty 'output' tensor from Silero VAD".to_owned())
        })?;
        let prob = if raw_prob.is_finite() {
            raw_prob.clamp(0.0, 1.0)
        } else {
            0.0
        };

        let state_n_val = outputs.get("stateN").ok_or_else(|| {
            VoiceError::InvalidVadModel("missing 'stateN' tensor in VAD inference result".to_owned())
        })?;
        let (_, next_state) = state_n_val
            .try_extract_tensor::<f32>()
            .map_err(|e| VoiceError::VadInference(e.to_string()))?;
        if next_state.len() != VAD_STATE_LEN {
            return Err(VoiceError::InvalidVadModel(format!(
                "expected 'stateN' with {VAD_STATE_LEN} elements, got {}",
                next_state.len()
            )));
        }

        self.state.copy_from_slice(next_state);
        self.context
            .copy_from_slice(&self.input_scratch[VAD_EFFECTIVE_INPUT_SAMPLES - VAD_CONTEXT_SAMPLES..]);

        Ok(prob)
    }
}

/// Validates actual ONNX session input/output names against Silero VAD v5's contract.
/// Returns `Ok(sr_is_1d)` where `true` means `sr` expects shape `[1]` and `false` means scalar `[]`.
fn assert_silero_v5_io_signature(session: &Session) -> Result<bool, VoiceError> {
    let actual_inputs: Vec<&str> = session.inputs().iter().map(|i| i.name()).collect();
    let actual_outputs: Vec<&str> = session.outputs().iter().map(|o| o.name()).collect();

    validate_io_names(&actual_inputs, &actual_outputs)?;

    // Determine whether the model defines `sr` as rank-0 scalar `[]` (standard Silero v5)
    // or rank-1 `[1]`.
    let sr_is_1d = session
        .inputs()
        .iter()
        .find(|i| i.name() == "sr")
        .and_then(|i| i.dtype().tensor_shape())
        .is_some_and(|shape| shape.len() == 1);

    Ok(sr_is_1d)
}

fn validate_io_names(actual_inputs: &[&str], actual_outputs: &[&str]) -> Result<(), VoiceError> {
    for expected in EXPECTED_INPUT_NAMES {
        if !actual_inputs.contains(&expected) {
            return Err(VoiceError::InvalidVadModel(format!(
                "Silero VAD v5 model missing required input '{expected}' (found inputs: {actual_inputs:?})"
            )));
        }
    }
    for expected in EXPECTED_OUTPUT_NAMES {
        if !actual_outputs.contains(&expected) {
            return Err(VoiceError::InvalidVadModel(format!(
                "Silero VAD v5 model missing required output '{expected}' (found outputs: {actual_outputs:?})"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn missing_model_path_returns_graceful_error() {
        let missing = PathBuf::from("non_existent_silero_vad_v5_model.onnx");
        let err = SileroVad::new(&missing);
        assert!(matches!(err, Err(VoiceError::ModelNotFound(_))));
    }

    #[test]
    fn rejects_non_v5_io_names() {
        // Silero VAD v4 used h/c/hn/cn instead of state/stateN.
        let v4_err = validate_io_names(&["input", "sr", "h", "c"], &["output", "hn", "cn"]);
        assert!(matches!(v4_err, Err(VoiceError::InvalidVadModel(_))));

        let v5_ok = validate_io_names(&["input", "state", "sr"], &["output", "stateN"]);
        assert!(v5_ok.is_ok());
    }

    #[test]
    #[ignore = "Requires SILERO_VAD_PATH pointing to a local silero_vad.onnx (v5) model"]
    fn silence_produces_low_speech_probability() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::var("SILERO_VAD_PATH")
            .map_err(|_| "SILERO_VAD_PATH environment variable is not set")?;
        let mut vad = SileroVad::new(path)?;
        let silence = [0.0f32; VAD_WINDOW_SAMPLES];

        let mut max_prob = 0.0f32;
        for _ in 0..10 {
            let p = vad.process_chunk(&silence)?;
            assert!(p.is_finite() && (0.0..=1.0).contains(&p));
            max_prob = max_prob.max(p);
        }

        assert!(
            max_prob < 0.5,
            "expected low speech probability on silence, got {max_prob}"
        );

        vad.reset();
        let after_reset = vad.process_chunk(&silence)?;
        assert!(after_reset < 0.5);

        Ok(())
    }
}
