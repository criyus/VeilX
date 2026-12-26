//! Full voice pipeline finite state machine (FSM).
//!
//! States:
//! `Disabled` -> `Listening` -> `RecordingCommand` -> `VerifyingSpeaker` -> `Transcribing` -> `Cooldown` -> `Listening`.
//!
//! Key invariants:
//! - While `Listening`, `wakeword` inference is strictly gated behind Silero VAD (plus a short
//!   hang-over window), and the latest `1.2 s` (`19,200` samples) of 16 kHz audio + VAD flags
//!   are retained in a wake-word pre-roll ring buffer.
//! - Once a wake word fires (`RecordingCommand`), a two-phase timeout applies:
//!   1. Initial speech wait (`initial_speech_timeout_ms`, default `2_500 ms`): the end-of-speech
//!      silence timer does NOT run until the user starts speaking. If no speech starts in time,
//!      `VoiceEvent::CommandTimeout` is emitted and the FSM transitions `Cooldown` -> `Listening`
//!      without invoking CAM++ or STT.
//!   2. End-of-speech silence (`command_end_silence_ms`, default `850 ms`) or `max_command_ms`
//!      (`8_000 ms`) finalizes recording.
//! - When a [`VoiceProfile`] is configured, CAM++ verifies `[pre-roll (VAD trimmed) + command
//!   (VAD trimmed)]` while STT receives ONLY `[command]` (never `"Hey Veil"`).

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::Instant;

use crate::capture::TARGET_SAMPLE_RATE;
use crate::speaker::{
    extract_vad_speech_segments, SpeakerVerifier, VerificationResult, VoiceProfile,
    MIN_SPEAKER_AUDIO_SAMPLES, SPEAKER_VAD_PAD_SAMPLES,
};
use crate::stt::SttProvider;
use crate::vad::{SileroVad, VAD_WINDOW_SAMPLES};
use crate::wakeword::{WakeWordEngine, WAKEWORD_STEP_SAMPLES};
use crate::wav::encode_pcm16_wav;
use crate::{VoiceError, VoiceEvent};

static SPEAKER_WAV_DUMP_SEQ: AtomicU64 = AtomicU64::new(1);
static STT_WAV_DUMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Duration of one 512-sample VAD frame at 16 kHz (32 ms).
const VAD_FRAME_MS: u32 = 32;

/// Target wake-word pre-roll duration in samples (`1.2 s` at 16 kHz = `19,200` samples).
pub const WAKEWORD_PREROLL_SAMPLES: usize = 19_200;

/// Number of 512-sample VAD frames needed to hold `WAKEWORD_PREROLL_SAMPLES` (`38 * 512 = 19,456`).
const WAKEWORD_PREROLL_FRAMES: usize = WAKEWORD_PREROLL_SAMPLES.div_ceil(VAD_WINDOW_SAMPLES);

/// Default VAD speech probability threshold.
pub const FSM_DEFAULT_VAD_THRESHOLD: f32 = 0.5;

/// Default short hang-over window (ms) keeping wakeword active across brief inter-syllable dips.
pub const FSM_DEFAULT_VAD_HANGOVER_MS: u32 = 320;

/// Default openWakeWord trigger threshold (calibrated to 0.70 for 0.00 FA/hr).
pub const FSM_DEFAULT_WAKEWORD_THRESHOLD: f32 = 0.70;

/// Default post-wakeword tail guard (ms) keeping the trailing edge of `"Hey Veil"`
/// (~1 openWakeWord step) out of `command_pcm` and out of Phase-1 speech onset detection
/// while preserving it in the unified CAM++ pre-roll timeline and never eating the first command word.
pub const FSM_DEFAULT_WAKE_TAIL_GUARD_MS: u32 = 80;

/// Default continuous VAD speech duration (ms) required *after* the tail guard before
/// transitioning from Phase-1 wait into active command recording.
pub const FSM_DEFAULT_MIN_SPEECH_ONSET_MS: u32 = 220;

/// Default minimum total VAD-confirmed speech inside `command_pcm` (ms) required to
/// proceed to CAM++ / STT; shorter utterances are discarded as `CommandTimeout`.
pub const FSM_DEFAULT_MIN_COMMAND_SPEECH_MS: u32 = 350;

/// Default maximum wait (ms) after wake word for the user to start speaking a command (2.5 s).
pub const FSM_DEFAULT_INITIAL_SPEECH_TIMEOUT_MS: u32 = 2_500;

/// Default maximum wait (ms) during follow-up listening after an assistant question (7.0 s).
pub const FSM_DEFAULT_FOLLOW_UP_TIMEOUT_MS: u32 = 7_000;

/// Default maximum wait (ms) during manual hotkey / Copilot-key triggered listening (6.0 s).
pub const FSM_DEFAULT_MANUAL_TIMEOUT_MS: u32 = 6_000;

/// Default trailing silence duration required after command speech starts (850 ms).
pub const FSM_DEFAULT_COMMAND_END_SILENCE_MS: u32 = 850;

/// Default maximum duration of a single voice command (8 seconds).
pub const FSM_DEFAULT_MAX_COMMAND_MS: u32 = 8_000;

/// Default post-command cooldown before re-arming wakeword listening (1000 ms).
pub const FSM_DEFAULT_COOLDOWN_MS: u32 = 1_000;

/// Operating states of the voice assistant FSM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceState {
    Disabled,
    Listening,
    RecordingCommand,
    VerifyingSpeaker,
    Transcribing,
    Cooldown,
}

/// Tuning parameters for [`VoiceFsm`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceFsmConfig {
    /// Silero VAD speech probability threshold (`0.0..=1.0`).
    pub vad_threshold: f32,
    /// Short hang-over duration (ms) after VAD speech drops before pausing wakeword inference.
    pub vad_hangover_ms: u32,
    /// openWakeWord detection probability threshold (`0.0..=1.0`).
    pub wakeword_threshold: f32,
    /// Post-wakeword tail guard window (ms) excluded from `command_pcm` and onset detection (default `280 ms`).
    pub wake_tail_guard_ms: u32,
    /// Minimum VAD speech duration (ms) after the tail guard to confirm command onset (default `300 ms`).
    pub min_speech_onset_ms: u32,
    /// Minimum total VAD-confirmed command speech (ms) required before invoking CAM++/STT (default `450 ms`).
    pub min_command_speech_ms: u32,
    /// Phase-1 wait timeout (ms) for command speech to begin after wake word (default `2_500 ms`).
    pub initial_speech_timeout_ms: u32,
    /// Phase-2 trailing silence (ms) after speech starts to close `RecordingCommand` (default `850 ms`).
    pub command_end_silence_ms: u32,
    /// Maximum command recording duration (ms) (default `8_000 ms`).
    pub max_command_ms: u32,
    /// Cooldown duration (ms) after timeout, verification rejection, or transcription (default `1_000 ms`).
    pub cooldown_ms: u32,
}

impl Default for VoiceFsmConfig {
    fn default() -> Self {
        Self {
            vad_threshold: FSM_DEFAULT_VAD_THRESHOLD,
            vad_hangover_ms: FSM_DEFAULT_VAD_HANGOVER_MS,
            wakeword_threshold: FSM_DEFAULT_WAKEWORD_THRESHOLD,
            wake_tail_guard_ms: FSM_DEFAULT_WAKE_TAIL_GUARD_MS,
            min_speech_onset_ms: FSM_DEFAULT_MIN_SPEECH_ONSET_MS,
            min_command_speech_ms: FSM_DEFAULT_MIN_COMMAND_SPEECH_MS,
            initial_speech_timeout_ms: FSM_DEFAULT_INITIAL_SPEECH_TIMEOUT_MS,
            command_end_silence_ms: FSM_DEFAULT_COMMAND_END_SILENCE_MS,
            max_command_ms: FSM_DEFAULT_MAX_COMMAND_MS,
            cooldown_ms: FSM_DEFAULT_COOLDOWN_MS,
        }
    }
}

/// Trait abstracting 512-sample VAD inference (implemented for [`SileroVad`] and test mocks).
pub trait VadDetector: Send {
    fn process_chunk(&mut self, chunk_512: &[f32]) -> Result<f32, VoiceError>;
    fn reset(&mut self);
}

impl VadDetector for SileroVad {
    fn process_chunk(&mut self, chunk_512: &[f32]) -> Result<f32, VoiceError> {
        SileroVad::process_chunk(self, chunk_512)
    }

    fn reset(&mut self) {
        SileroVad::reset(self);
    }
}

/// Trait abstracting 1280-sample wakeword detection (implemented for [`WakeWordEngine`] and mocks).
pub trait WakeWordDetector: Send {
    fn process_chunk(&mut self, chunk_1280: &[f32]) -> Result<f32, VoiceError>;
    fn reset(&mut self);
}

impl WakeWordDetector for WakeWordEngine {
    fn process_chunk(&mut self, chunk_1280: &[f32]) -> Result<f32, VoiceError> {
        WakeWordEngine::process_chunk(self, chunk_1280)
    }

    fn reset(&mut self) {
        WakeWordEngine::reset(self);
    }
}

/// Trait abstracting speaker verification (implemented for [`SpeakerVerifier`] and mocks).
pub trait SpeakerMatcher: Send {
    fn verify(
        &mut self,
        profile: &VoiceProfile,
        pcm_16k: &[f32],
    ) -> Result<VerificationResult, VoiceError>;
}

impl SpeakerMatcher for SpeakerVerifier {
    fn verify(
        &mut self,
        profile: &VoiceProfile,
        pcm_16k: &[f32],
    ) -> Result<VerificationResult, VoiceError> {
        SpeakerVerifier::verify(self, profile, pcm_16k)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordingStepOutcome {
    Continue,
    InitialTimeout,
    FinalizeSpeech,
}

/// Full end-to-end voice pipeline state machine.
pub struct VoiceFsm<V, W, S, T>
where
    V: VadDetector,
    W: WakeWordDetector,
    S: SpeakerMatcher,
    T: SttProvider,
{
    state: VoiceState,
    config: VoiceFsmConfig,
    vad: V,
    wakeword: W,
    speaker: Option<(S, VoiceProfile)>,
    stt: T,

    vad_pending: Vec<f32>,
    ww_pending: Vec<f32>,

    /// Rolling 1.2 s wake-word pre-roll ring buffer populated during `Listening`.
    listening_preroll: VecDeque<([f32; VAD_WINDOW_SAMPLES], bool)>,
    /// Pre-roll audio & VAD flags captured at the moment `WakeWordDetected` fired.
    captured_preroll_pcm: Vec<f32>,
    captured_preroll_flags: Vec<bool>,

    /// Post-wakeword command audio & per-frame VAD flags.
    command_pcm: Vec<f32>,
    command_speech_flags: Vec<bool>,

    hangover_remaining_frames: usize,
    wake_tail_guard_remaining_frames: usize,
    onset_speech_frames: usize,
    onset_silence_frames: usize,
    command_speech_started: bool,
    waiting_speech_frames: usize,
    trailing_silence_frames: usize,
    cooldown_remaining_samples: usize,
    active_initial_timeout_ms: Option<u32>,
    /// One-shot bypass of CAM++ speaker verification when explicitly triggered by a physical key.
    skip_speaker_for_turn: bool,
}

impl<V, W, S, T> VoiceFsm<V, W, S, T>
where
    V: VadDetector,
    W: WakeWordDetector,
    S: SpeakerMatcher,
    T: SttProvider,
{
    /// Creates a new FSM initialized in [`VoiceState::Disabled`].
    pub fn new(
        config: VoiceFsmConfig,
        vad: V,
        wakeword: W,
        speaker: Option<(S, VoiceProfile)>,
        stt: T,
    ) -> Self {
        Self {
            state: VoiceState::Disabled,
            config,
            vad,
            wakeword,
            speaker,
            stt,
            vad_pending: Vec::with_capacity(VAD_WINDOW_SAMPLES * 4),
            ww_pending: Vec::with_capacity(WAKEWORD_STEP_SAMPLES * 2),
            listening_preroll: VecDeque::with_capacity(WAKEWORD_PREROLL_FRAMES + 1),
            captured_preroll_pcm: Vec::new(),
            captured_preroll_flags: Vec::new(),
            command_pcm: Vec::new(),
            command_speech_flags: Vec::new(),
            hangover_remaining_frames: 0,
            wake_tail_guard_remaining_frames: 0,
            onset_speech_frames: 0,
            onset_silence_frames: 0,
            command_speech_started: false,
            waiting_speech_frames: 0,
            trailing_silence_frames: 0,
            cooldown_remaining_samples: 0,
            active_initial_timeout_ms: None,
            skip_speaker_for_turn: false,
        }
    }

    /// Returns the current FSM state.
    #[must_use]
    pub fn state(&self) -> VoiceState {
        self.state
    }

    /// Transitions from `Disabled` into `Listening` and resets all detector buffers.
    pub fn enable(&mut self) -> Vec<VoiceEvent> {
        let mut events = Vec::new();
        if self.state == VoiceState::Disabled {
            self.reset_buffers();
            self.transition(VoiceState::Listening, &mut |ev| events.push(ev));
        }
        events
    }

    /// Transitions into `Disabled` and clears all buffers and detector states.
    pub fn disable(&mut self) -> Vec<VoiceEvent> {
        let mut events = Vec::new();
        self.reset_buffers();
        if self.state != VoiceState::Disabled {
            self.transition(VoiceState::Disabled, &mut |ev| events.push(ev));
        }
        events
    }

    /// Skips wake-word detection for a single follow-up turn and enters `RecordingCommand`
    /// directly (VAD + optional CAM++ + STT) with `initial_timeout_ms` wait for speech onset.
    ///
    /// Returns `true` when follow-up capture was armed, or `false` if the FSM is `Disabled`.
    pub fn trigger_follow_up_listen<F>(
        &mut self,
        initial_timeout_ms: u32,
        mut emit: F,
    ) -> bool
    where
        F: FnMut(VoiceEvent),
    {
        if self.state == VoiceState::Disabled {
            return false;
        }
        self.reset_buffers();
        self.active_initial_timeout_ms = Some(initial_timeout_ms.max(1_000));
        self.wake_tail_guard_remaining_frames = 0;
        self.skip_speaker_for_turn = false;
        self.transition(VoiceState::RecordingCommand, &mut emit);
        true
    }

    /// Skips wake-word detection AND bypasses CAM++ speaker verification for a single turn
    /// triggered explicitly by a physical shortcut (`Alt+Shift+V` or Copilot key), going
    /// directly into VAD + STT command recording.
    ///
    /// Returns `true` when manual capture was armed, or `false` if the FSM is `Disabled`.
    pub fn trigger_manual_listen<F>(&mut self, initial_timeout_ms: u32, mut emit: F) -> bool
    where
        F: FnMut(VoiceEvent),
    {
        if self.state == VoiceState::Disabled {
            return false;
        }
        self.reset_buffers();
        self.active_initial_timeout_ms = Some(initial_timeout_ms.max(1_000));
        self.wake_tail_guard_remaining_frames = 0;
        self.skip_speaker_for_turn = true;
        self.transition(VoiceState::RecordingCommand, &mut emit);
        true
    }

    /// Immediately aborts any active command recording, follow-up listen, or cooldown and
    /// returns cleanly to passive wake-word `Listening` without invoking CAM++ or STT.
    pub fn cancel_to_listening<F>(&mut self, mut emit: F)
    where
        F: FnMut(VoiceEvent),
    {
        self.reset_buffers();
        if self.state != VoiceState::Disabled && self.state != VoiceState::Listening {
            self.transition(VoiceState::Listening, &mut emit);
        }
    }

    /// Feeds 16 kHz mono `f32` audio into the state machine and returns emitted [`VoiceEvent`]s.
    pub async fn feed_audio(&mut self, pcm_16k: &[f32]) -> Vec<VoiceEvent> {
        let mut events = Vec::new();
        self.feed_audio_into(pcm_16k, |ev| events.push(ev)).await;
        events
    }

    /// Feeds 16 kHz mono `f32` audio and invokes `emit` immediately as each [`VoiceEvent`] occurs.
    pub async fn feed_audio_into<F>(&mut self, pcm_16k: &[f32], mut emit: F)
    where
        F: FnMut(VoiceEvent),
    {
        if self.state == VoiceState::Disabled || pcm_16k.is_empty() {
            return;
        }

        let mut cursor = 0usize;
        while cursor < pcm_16k.len() {
            match self.state {
                VoiceState::Disabled => break,
                VoiceState::Cooldown => {
                    let remaining_input = pcm_16k.len() - cursor;
                    let consume = remaining_input.min(self.cooldown_remaining_samples);
                    cursor += consume;
                    self.cooldown_remaining_samples =
                        self.cooldown_remaining_samples.saturating_sub(consume);

                    if self.cooldown_remaining_samples == 0 {
                        self.reset_buffers();
                        self.transition(VoiceState::Listening, &mut emit);
                    }
                }
                VoiceState::Listening => {
                    let needed = VAD_WINDOW_SAMPLES.saturating_sub(self.vad_pending.len());
                    let take = (pcm_16k.len() - cursor).min(needed);
                    self.vad_pending
                        .extend_from_slice(&pcm_16k[cursor..cursor + take]);
                    cursor += take;

                    if self.vad_pending.len() == VAD_WINDOW_SAMPLES {
                        let frame: [f32; VAD_WINDOW_SAMPLES] =
                            match self.vad_pending.as_slice().try_into() {
                                Ok(arr) => arr,
                                Err(_) => {
                                    self.vad_pending.clear();
                                    continue;
                                }
                            };
                        self.vad_pending.clear();
                        self.step_listening_frame(&frame, &mut emit);
                    }
                }
                VoiceState::RecordingCommand => {
                    let needed = VAD_WINDOW_SAMPLES.saturating_sub(self.vad_pending.len());
                    let take = (pcm_16k.len() - cursor).min(needed);
                    self.vad_pending
                        .extend_from_slice(&pcm_16k[cursor..cursor + take]);
                    cursor += take;

                    if self.vad_pending.len() == VAD_WINDOW_SAMPLES {
                        let frame: [f32; VAD_WINDOW_SAMPLES] =
                            match self.vad_pending.as_slice().try_into() {
                                Ok(arr) => arr,
                                Err(_) => {
                                    self.vad_pending.clear();
                                    continue;
                                }
                            };
                        self.vad_pending.clear();
                        match self.step_recording_frame(&frame, &mut emit) {
                            RecordingStepOutcome::Continue => {}
                            RecordingStepOutcome::InitialTimeout => {
                                self.handle_initial_timeout(&mut emit);
                            }
                            RecordingStepOutcome::FinalizeSpeech => {
                                self.finalize_command(&mut emit).await;
                            }
                        }
                    }
                }
                VoiceState::VerifyingSpeaker | VoiceState::Transcribing => {
                    break;
                }
            }
        }
    }

    fn step_listening_frame<F>(&mut self, frame: &[f32; VAD_WINDOW_SAMPLES], emit: &mut F)
    where
        F: FnMut(VoiceEvent),
    {
        let vad_prob = match self.vad.process_chunk(frame) {
            Ok(p) => p,
            Err(err) => {
                emit(VoiceEvent::Error(err.to_string()));
                return;
            }
        };

        let vad_threshold = self.sanitized_vad_threshold();
        let is_speech = vad_prob >= vad_threshold;

        // Always keep rolling 1.2 s pre-roll buffer with exact per-frame VAD flags.
        if self.listening_preroll.len() >= WAKEWORD_PREROLL_FRAMES {
            let _ = self.listening_preroll.pop_front();
        }
        self.listening_preroll.push_back((*frame, is_speech));

        let hangover_frames = self.config.vad_hangover_ms.div_ceil(VAD_FRAME_MS) as usize;

        let active_speech = if is_speech {
            self.hangover_remaining_frames = hangover_frames;
            true
        } else if self.hangover_remaining_frames > 0 {
            self.hangover_remaining_frames -= 1;
            true
        } else {
            false
        };

        // Strictly gate wakeword behind VAD + short hangover window.
        if !active_speech {
            if !self.ww_pending.is_empty() {
                self.ww_pending.clear();
            }
            return;
        }

        self.ww_pending.extend_from_slice(frame);
        let ww_threshold = self.sanitized_wakeword_threshold();

        let mut offset = 0usize;
        while self.ww_pending.len().saturating_sub(offset) >= WAKEWORD_STEP_SAMPLES {
            let chunk = &self.ww_pending[offset..offset + WAKEWORD_STEP_SAMPLES];
            offset += WAKEWORD_STEP_SAMPLES;

            match self.wakeword.process_chunk(chunk) {
                Ok(score) if score >= ww_threshold => {
                    emit(VoiceEvent::WakeWordDetected { score });
                    self.snapshot_preroll();
                    self.ww_pending.clear();
                    self.command_pcm.clear();
                    self.command_speech_flags.clear();
                    self.wake_tail_guard_remaining_frames = if self.config.wake_tail_guard_ms == 0 {
                        0
                    } else {
                        self.config.wake_tail_guard_ms.div_ceil(VAD_FRAME_MS) as usize
                    };
                    self.onset_speech_frames = 0;
                    self.onset_silence_frames = 0;
                    self.command_speech_started = false;
                    self.waiting_speech_frames = 0;
                    self.trailing_silence_frames = 0;
                    self.hangover_remaining_frames = 0;
                    self.wakeword.reset();
                    self.transition(VoiceState::RecordingCommand, emit);
                    emit(VoiceEvent::SpeechStarted);
                    return;
                }
                Ok(_) => {}
                Err(err) => {
                    emit(VoiceEvent::Error(err.to_string()));
                }
            }
        }

        if offset > 0 {
            self.ww_pending.drain(..offset);
        }
    }

    fn snapshot_preroll(&mut self) {
        self.captured_preroll_pcm.clear();
        self.captured_preroll_flags.clear();
        self.captured_preroll_pcm
            .reserve(self.listening_preroll.len() * VAD_WINDOW_SAMPLES);
        self.captured_preroll_flags
            .reserve(self.listening_preroll.len());

        for (frame, is_speech) in self.listening_preroll.drain(..) {
            self.captured_preroll_pcm.extend_from_slice(&frame);
            self.captured_preroll_flags.push(is_speech);
        }

        // Cap captured pre-roll cleanly to the latest ~1.2 s while keeping frame alignment.
        if self.captured_preroll_pcm.len() > WAKEWORD_PREROLL_SAMPLES {
            let excess = self.captured_preroll_pcm.len() - WAKEWORD_PREROLL_SAMPLES;
            let drop_frames = excess / VAD_WINDOW_SAMPLES;
            if drop_frames > 0 && drop_frames < self.captured_preroll_flags.len() {
                self.captured_preroll_pcm
                    .drain(..drop_frames * VAD_WINDOW_SAMPLES);
                self.captured_preroll_flags.drain(..drop_frames);
            }
        }
    }

    fn step_recording_frame<F>(
        &mut self,
        frame: &[f32; VAD_WINDOW_SAMPLES],
        emit: &mut F,
    ) -> RecordingStepOutcome
    where
        F: FnMut(VoiceEvent),
    {
        let vad_prob = match self.vad.process_chunk(frame) {
            Ok(p) => p,
            Err(err) => {
                emit(VoiceEvent::Error(err.to_string()));
                0.0
            }
        };

        let is_speech = vad_prob >= self.sanitized_vad_threshold();

        // Wake-word tail guard: keep residual trailing syllable of `"Hey Veil"` inside the
        // unified CAM++ pre-roll timeline ONLY — never append it to `command_pcm` (STT) and
        // never allow it to trigger Phase-1 command speech onset.
        if self.wake_tail_guard_remaining_frames > 0 {
            self.captured_preroll_pcm.extend_from_slice(frame);
            self.captured_preroll_flags.push(is_speech);
            self.wake_tail_guard_remaining_frames -= 1;
            return RecordingStepOutcome::Continue;
        }

        self.command_pcm.extend_from_slice(frame);
        self.command_speech_flags.push(is_speech);

        let effective_max_ms = match self.active_initial_timeout_ms {
            Some(follow_ms) => self
                .config
                .max_command_ms
                .max(1_000)
                .saturating_add(follow_ms),
            None => self.config.max_command_ms.max(1_000),
        };
        let max_command_samples = (u64::from(effective_max_ms)
            * u64::from(TARGET_SAMPLE_RATE)
            / 1_000) as usize;

        if !self.command_speech_started {
            // Phase 1: wait for genuine command speech (>= min_speech_onset_ms) after the guard;
            // DO NOT run the end-of-speech silence timer yet.
            let onset_required_frames = if self.config.min_speech_onset_ms == 0 {
                1
            } else {
                self.config.min_speech_onset_ms.div_ceil(VAD_FRAME_MS) as usize
            };

            if is_speech {
                self.onset_speech_frames += 1;
                self.onset_silence_frames = 0;
                if self.onset_speech_frames >= onset_required_frames {
                    self.command_speech_started = true;
                    self.waiting_speech_frames = 0;
                    self.trailing_silence_frames = 0;
                    self.onset_speech_frames = 0;
                    self.onset_silence_frames = 0;
                }
            } else {
                self.onset_silence_frames += 1;
                if self.onset_silence_frames >= 5 {
                    self.onset_speech_frames = 0;
                }
                self.waiting_speech_frames += 1;
                let effective_initial_timeout_ms = self
                    .active_initial_timeout_ms
                    .unwrap_or(self.config.initial_speech_timeout_ms);
                let initial_timeout_frames = effective_initial_timeout_ms
                    .max(VAD_FRAME_MS)
                    .div_ceil(VAD_FRAME_MS) as usize;
                if self.waiting_speech_frames >= initial_timeout_frames {
                    return RecordingStepOutcome::InitialTimeout;
                }
            }
            if self.command_pcm.len() >= max_command_samples {
                return if self.command_speech_started {
                    RecordingStepOutcome::FinalizeSpeech
                } else {
                    RecordingStepOutcome::InitialTimeout
                };
            }
            return RecordingStepOutcome::Continue;
        }

        // Phase 2: speech has started; finish after `command_end_silence_ms` (850 ms) or `max_command_ms`.
        if is_speech {
            self.trailing_silence_frames = 0;
        } else {
            self.trailing_silence_frames += 1;
        }

        let end_silence_frames = self
            .config
            .command_end_silence_ms
            .max(VAD_FRAME_MS)
            .div_ceil(VAD_FRAME_MS) as usize;

        if self.trailing_silence_frames >= end_silence_frames
            || self.command_pcm.len() >= max_command_samples
        {
            RecordingStepOutcome::FinalizeSpeech
        } else {
            RecordingStepOutcome::Continue
        }
    }

    fn handle_initial_timeout<F>(&mut self, emit: &mut F)
    where
        F: FnMut(VoiceEvent),
    {
        self.command_pcm.clear();
        self.command_speech_flags.clear();
        self.captured_preroll_pcm.clear();
        self.captured_preroll_flags.clear();
        self.wake_tail_guard_remaining_frames = 0;
        self.onset_speech_frames = 0;
        self.onset_silence_frames = 0;
        self.command_speech_started = false;
        self.waiting_speech_frames = 0;
        self.trailing_silence_frames = 0;
        self.active_initial_timeout_ms = None;
        self.skip_speaker_for_turn = false;
        self.vad.reset();

        // No command speech started within initial_speech_timeout_ms: skip CAM++ and STT.
        emit(VoiceEvent::CommandTimeout);
        self.enter_cooldown(emit);
    }

    async fn finalize_command<F>(&mut self, emit: &mut F)
    where
        F: FnMut(VoiceEvent),
    {
        let recorded = std::mem::take(&mut self.command_pcm);
        let speech_flags = std::mem::take(&mut self.command_speech_flags);
        let preroll_pcm = std::mem::take(&mut self.captured_preroll_pcm);
        let preroll_flags = std::mem::take(&mut self.captured_preroll_flags);
        let skip_speaker = self.skip_speaker_for_turn;
        self.wake_tail_guard_remaining_frames = 0;
        self.onset_speech_frames = 0;
        self.onset_silence_frames = 0;
        self.command_speech_started = false;
        self.waiting_speech_frames = 0;
        self.trailing_silence_frames = 0;
        self.active_initial_timeout_ms = None;
        self.skip_speaker_for_turn = false;
        self.vad.reset();

        // Minimum command speech check: if the command buffer contains less than
        // `min_command_speech_ms` (default 350 ms) of VAD-confirmed speech, abort cleanly
        // without calling CAM++ or STT (prevents Whisper silence hallucinations).
        let command_speech_ms =
            (speech_flags.iter().filter(|&&b| b).count() as u32).saturating_mul(VAD_FRAME_MS);
        if command_speech_ms < self.config.min_command_speech_ms {
            emit(VoiceEvent::CommandTimeout);
            self.enter_cooldown(emit);
            return;
        }

        emit(VoiceEvent::SpeechEnded);

        if self.speaker.is_some() && !skip_speaker {
            self.transition(VoiceState::VerifyingSpeaker, emit);

            // Merge [pre-roll + command] and their per-frame VAD flags into ONE continuous
            // timeline BEFORE VAD trimming so speech spanning or sitting near the wakeword ->
            // command boundary is never severed or spliced awkwardly.
            let raw_samples = preroll_pcm.len().saturating_add(recorded.len());
            let mut combined_raw = Vec::with_capacity(raw_samples);
            combined_raw.extend_from_slice(&preroll_pcm);
            combined_raw.extend_from_slice(&recorded);

            let mut combined_flags =
                Vec::with_capacity(preroll_flags.len().saturating_add(speech_flags.len()));
            combined_flags.extend_from_slice(&preroll_flags);
            combined_flags.extend_from_slice(&speech_flags);

            let mut speaker_pcm = extract_vad_speech_segments(
                &combined_raw,
                &combined_flags,
                VAD_WINDOW_SAMPLES,
                SPEAKER_VAD_PAD_SAMPLES,
            );

            if speaker_pcm.len() < MIN_SPEAKER_AUDIO_SAMPLES {
                speaker_pcm = combined_raw;
            }

            maybe_dump_wav(
                "DUMP_SPEAKER_WAV",
                "speaker",
                &SPEAKER_WAV_DUMP_SEQ,
                &speaker_pcm,
            );

            let raw_secs = raw_samples as f32 / TARGET_SAMPLE_RATE as f32;
            let trimmed_secs = speaker_pcm.len() as f32 / TARGET_SAMPLE_RATE as f32;

            let verify_started = Instant::now();
            let verify_outcome = if let Some((verifier, profile)) = self.speaker.as_mut() {
                Some(verifier.verify(profile, &speaker_pcm))
            } else {
                None
            };
            let verify_ms =
                u64::try_from(verify_started.elapsed().as_millis()).unwrap_or(u64::MAX);

            if let Some(outcome) = verify_outcome {
                match outcome {
                    Ok(result) if result.accepted => {
                        emit(VoiceEvent::SpeakerAccepted {
                            score: result.score,
                            threshold: result.threshold,
                            verify_ms,
                            raw_secs,
                            trimmed_secs,
                        });
                    }
                    Ok(result) => {
                        // Reject speaker: NEVER send a single byte to STT.
                        emit(VoiceEvent::SpeakerRejected {
                            score: result.score,
                            threshold: result.threshold,
                            verify_ms,
                            raw_secs,
                            trimmed_secs,
                        });
                        self.enter_cooldown(emit);
                        return;
                    }
                    Err(err) => {
                        emit(VoiceEvent::Error(err.to_string()));
                        self.enter_cooldown(emit);
                        return;
                    }
                }
            }
        }

        // Send ONLY the command buffer (without wake-word pre-roll) to STT.
        maybe_dump_wav("DUMP_STT_WAV", "stt", &STT_WAV_DUMP_SEQ, &recorded);
        self.transition(VoiceState::Transcribing, emit);
        match self.stt.transcribe(&recorded).await {
            Ok(text) => emit(VoiceEvent::TranscriptReady(text)),
            Err(err) => emit(VoiceEvent::Error(err.to_string())),
        }

        self.enter_cooldown(emit);
    }

    fn enter_cooldown<F>(&mut self, emit: &mut F)
    where
        F: FnMut(VoiceEvent),
    {
        self.vad_pending.clear();
        self.ww_pending.clear();
        self.listening_preroll.clear();
        self.captured_preroll_pcm.clear();
        self.captured_preroll_flags.clear();
        self.hangover_remaining_frames = 0;
        self.wake_tail_guard_remaining_frames = 0;
        self.onset_speech_frames = 0;
        self.onset_silence_frames = 0;
        self.command_speech_started = false;
        self.waiting_speech_frames = 0;
        self.trailing_silence_frames = 0;
        self.cooldown_remaining_samples = (u64::from(self.config.cooldown_ms)
            * u64::from(TARGET_SAMPLE_RATE)
            / 1_000) as usize;

        if self.cooldown_remaining_samples == 0 {
            self.reset_buffers();
            self.transition(VoiceState::Listening, emit);
        } else {
            self.transition(VoiceState::Cooldown, emit);
        }
    }

    fn reset_buffers(&mut self) {
        self.vad_pending.clear();
        self.ww_pending.clear();
        self.listening_preroll.clear();
        self.captured_preroll_pcm.clear();
        self.captured_preroll_flags.clear();
        self.command_pcm.clear();
        self.command_speech_flags.clear();
        self.hangover_remaining_frames = 0;
        self.wake_tail_guard_remaining_frames = 0;
        self.onset_speech_frames = 0;
        self.onset_silence_frames = 0;
        self.command_speech_started = false;
        self.waiting_speech_frames = 0;
        self.trailing_silence_frames = 0;
        self.active_initial_timeout_ms = None;
        self.skip_speaker_for_turn = false;
        self.cooldown_remaining_samples = 0;
        self.vad.reset();
        self.wakeword.reset();
    }

    fn transition<F>(&mut self, next: VoiceState, emit: &mut F)
    where
        F: FnMut(VoiceEvent),
    {
        if self.state != next {
            self.state = next;
            emit(VoiceEvent::StateChanged(next));
        }
    }

    fn sanitized_vad_threshold(&self) -> f32 {
        if self.config.vad_threshold.is_finite() {
            self.config.vad_threshold.clamp(0.05, 0.99)
        } else {
            FSM_DEFAULT_VAD_THRESHOLD
        }
    }

    fn sanitized_wakeword_threshold(&self) -> f32 {
        if self.config.wakeword_threshold.is_finite() {
            self.config.wakeword_threshold.clamp(0.05, 0.99)
        } else {
            FSM_DEFAULT_WAKEWORD_THRESHOLD
        }
    }
}

/// Optional debug helper: if `env_var` is set, writes the exact 16 kHz mono buffer as a
/// 16-bit PCM WAV file for listening/inspection.
fn maybe_dump_wav(env_var: &str, file_prefix: &str, seq_counter: &AtomicU64, pcm_16k: &[f32]) {
    let Ok(raw_target) = std::env::var(env_var) else {
        return;
    };
    let trimmed = raw_target.trim();
    if trimmed.is_empty() || pcm_16k.is_empty() {
        return;
    }

    let base = PathBuf::from(trimmed);
    let seq = seq_counter.fetch_add(1, AtomicOrdering::Relaxed);
    let out_path = if base.is_dir()
        || base
            .extension()
            .and_then(|e| e.to_str())
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("wav"))
    {
        if let Err(err) = fs::create_dir_all(&base) {
            tracing::warn!("{env_var} failed to create dir '{}': {err}", base.display());
            return;
        }
        base.join(format!("{file_prefix}_{seq:03}.wav"))
    } else {
        if let Some(parent) = base.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        base
    };

    match encode_pcm16_wav(pcm_16k) {
        Ok(wav_bytes) => {
            if let Err(err) = fs::write(&out_path, wav_bytes) {
                tracing::warn!("{env_var} failed to write '{}': {err}", out_path.display());
            } else {
                tracing::info!(
                    "{env_var} wrote {:.2}s ({} samples) to '{}'",
                    pcm_16k.len() as f32 / TARGET_SAMPLE_RATE as f32,
                    pcm_16k.len(),
                    out_path.display()
                );
            }
        }
        Err(err) => {
            tracing::warn!("{env_var} failed to encode WAV: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use crate::speaker::{
        CAMPLUS_EMBEDDING_DIM, DEFAULT_CAMPLUS_MODEL_ID, DEFAULT_SPEAKER_THRESHOLD,
    };

    use super::*;

    /// Mock VAD: returns 0.9 when frame peak amplitude >= 0.1, else 0.05.
    struct EnergyMockVad;

    impl VadDetector for EnergyMockVad {
        fn process_chunk(&mut self, chunk_512: &[f32]) -> Result<f32, VoiceError> {
            let peak = chunk_512.iter().fold(0.0f32, |acc, &v| acc.max(v.abs()));
            Ok(if peak >= 0.1 { 0.9 } else { 0.05 })
        }

        fn reset(&mut self) {}
    }

    /// Mock WakeWord: counts invocations and triggers if chunk contains amplitude >= 0.8.
    struct MockWakeWord {
        calls: Arc<AtomicUsize>,
    }

    impl WakeWordDetector for MockWakeWord {
        fn process_chunk(&mut self, chunk_1280: &[f32]) -> Result<f32, VoiceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let peak = chunk_1280.iter().fold(0.0f32, |acc, &v| acc.max(v.abs()));
            Ok(if peak >= 0.8 { 0.95 } else { 0.02 })
        }

        fn reset(&mut self) {}
    }

    struct FixedMockSpeaker {
        score: f32,
        calls: Arc<AtomicUsize>,
    }

    impl SpeakerMatcher for FixedMockSpeaker {
        fn verify(
            &mut self,
            profile: &VoiceProfile,
            _pcm_16k: &[f32],
        ) -> Result<VerificationResult, VoiceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(VerificationResult {
                score: self.score,
                threshold: profile.threshold,
                accepted: self.score >= profile.threshold,
            })
        }
    }

    struct CountingMockStt {
        calls: Arc<AtomicUsize>,
        response: String,
    }

    impl SttProvider for CountingMockStt {
        async fn transcribe(&self, _pcm_16k: &[f32]) -> Result<String, VoiceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.response.clone())
        }
    }

    fn dummy_profile() -> VoiceProfile {
        let mut v = vec![0.0f32; CAMPLUS_EMBEDDING_DIM];
        v[0] = 1.0;
        VoiceProfile {
            model_id: DEFAULT_CAMPLUS_MODEL_ID.to_owned(),
            embedding_dim: CAMPLUS_EMBEDDING_DIM,
            sample_count: 4,
            vector: v,
            threshold: DEFAULT_SPEAKER_THRESHOLD,
        }
    }

    #[tokio::test]
    async fn silence_in_listening_never_runs_wakeword() {
        let ww_calls = Arc::new(AtomicUsize::new(0));
        let stt_calls = Arc::new(AtomicUsize::new(0));

        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig::default(),
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            None::<(FixedMockSpeaker, VoiceProfile)>,
            CountingMockStt {
                calls: Arc::clone(&stt_calls),
                response: "test".to_owned(),
            },
        );

        let _ = fsm.enable();
        assert_eq!(fsm.state(), VoiceState::Listening);

        let silence = vec![0.0f32; 32_000];
        let events = fsm.feed_audio(&silence).await;
        assert!(events.is_empty());
        assert_eq!(ww_calls.load(Ordering::SeqCst), 0);
        assert_eq!(stt_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn speaker_rejected_skips_stt_completely_and_returns_via_cooldown() {
        let ww_calls = Arc::new(AtomicUsize::new(0));
        let speaker_calls = Arc::new(AtomicUsize::new(0));
        let stt_calls = Arc::new(AtomicUsize::new(0));

        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig {
                cooldown_ms: 500,
                ..VoiceFsmConfig::default()
            },
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            Some((
                FixedMockSpeaker {
                    score: 0.31,
                    calls: Arc::clone(&speaker_calls),
                },
                dummy_profile(),
            )),
            CountingMockStt {
                calls: Arc::clone(&stt_calls),
                response: "ASLA CAGIRILMAMALI".to_owned(),
            },
        );

        let _ = fsm.enable();

        let wake_audio = vec![0.9f32; VAD_WINDOW_SAMPLES * 3];
        let events_wake = fsm.feed_audio(&wake_audio).await;
        assert!(events_wake
            .iter()
            .any(|e| matches!(e, VoiceEvent::WakeWordDetected { .. })));
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);

        let mut cmd_audio = vec![0.4f32; 19_200];
        cmd_audio.extend(std::iter::repeat_n(0.0f32, 16_000));
        let events_cmd = fsm.feed_audio(&cmd_audio).await;

        assert_eq!(speaker_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            stt_calls.load(Ordering::SeqCst),
            0,
            "STT must NEVER be called when speaker verification rejects"
        );
        assert!(events_cmd.iter().any(|e| matches!(
            e,
            VoiceEvent::SpeakerRejected {
                score,
                threshold,
                raw_secs,
                trimmed_secs,
                ..
            } if (*score - 0.31).abs() < 1e-6
                && (*threshold - DEFAULT_SPEAKER_THRESHOLD).abs() < 1e-6
                && *raw_secs > 1.0
                && *trimmed_secs >= 1.0
        )));
        assert!(events_cmd
            .iter()
            .any(|e| matches!(e, VoiceEvent::StateChanged(VoiceState::VerifyingSpeaker))));
        assert!(events_cmd
            .iter()
            .any(|e| matches!(e, VoiceEvent::StateChanged(VoiceState::Cooldown))));

        let cooldown_audio = vec![0.0f32; 9_600];
        let _ = fsm.feed_audio(&cooldown_audio).await;
        assert_eq!(fsm.state(), VoiceState::Listening);
    }

    #[tokio::test]
    async fn speaker_accepted_invokes_stt_and_emits_transcript() {
        let ww_calls = Arc::new(AtomicUsize::new(0));
        let speaker_calls = Arc::new(AtomicUsize::new(0));
        let stt_calls = Arc::new(AtomicUsize::new(0));

        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig {
                cooldown_ms: 200,
                ..VoiceFsmConfig::default()
            },
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            Some((
                FixedMockSpeaker {
                    score: 0.84,
                    calls: Arc::clone(&speaker_calls),
                },
                dummy_profile(),
            )),
            CountingMockStt {
                calls: Arc::clone(&stt_calls),
                response: "VeilX sesi yüzde kırk yap".to_owned(),
            },
        );

        let _ = fsm.enable();

        let wake_audio = vec![0.9f32; VAD_WINDOW_SAMPLES * 3];
        let _ = fsm.feed_audio(&wake_audio).await;
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);

        let mut cmd_audio = vec![0.35f32; 16_000];
        cmd_audio.extend(std::iter::repeat_n(0.0f32, 16_000));
        let events = fsm.feed_audio(&cmd_audio).await;

        assert_eq!(speaker_calls.load(Ordering::SeqCst), 1);
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);
        assert!(events
            .iter()
            .any(|e| matches!(e, VoiceEvent::SpeakerAccepted { .. })));
        assert!(events.iter().any(|e| matches!(
            e,
            VoiceEvent::TranscriptReady(text) if text == "VeilX sesi yüzde kırk yap"
        )));
    }

    #[tokio::test]
    async fn two_phase_timeout_waits_for_initial_speech_and_emits_command_timeout_on_silence() {
        let ww_calls = Arc::new(AtomicUsize::new(0));
        let speaker_calls = Arc::new(AtomicUsize::new(0));
        let stt_calls = Arc::new(AtomicUsize::new(0));

        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig {
                initial_speech_timeout_ms: 2_500,
                command_end_silence_ms: 850,
                cooldown_ms: 200,
                ..VoiceFsmConfig::default()
            },
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            Some((
                FixedMockSpeaker {
                    score: 0.90,
                    calls: Arc::clone(&speaker_calls),
                },
                dummy_profile(),
            )),
            CountingMockStt {
                calls: Arc::clone(&stt_calls),
                response: "test".to_owned(),
            },
        );

        let _ = fsm.enable();

        // Trigger wakeword.
        let wake_audio = vec![0.9f32; VAD_WINDOW_SAMPLES * 3];
        let _ = fsm.feed_audio(&wake_audio).await;
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);

        // 1.5 s of initial pause (> 850 ms, < 2500 ms) MUST NOT terminate recording prematurely!
        let pause_1_5s = vec![0.0f32; 24_000];
        let events_mid = fsm.feed_audio(&pause_1_5s).await;
        assert!(events_mid.is_empty());
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);
        assert_eq!(speaker_calls.load(Ordering::SeqCst), 0);
        assert_eq!(stt_calls.load(Ordering::SeqCst), 0);

        // Another 1.2 s of silence crosses 80 ms tail guard + 2.5 s initial timeout -> CommandTimeout, NO CAM++/STT!
        let pause_more = vec![0.0f32; 19_200];
        let events_timeout = fsm.feed_audio(&pause_more).await;
        assert!(events_timeout
            .iter()
            .any(|e| matches!(e, VoiceEvent::CommandTimeout)));
        assert_eq!(speaker_calls.load(Ordering::SeqCst), 0);
        assert_eq!(stt_calls.load(Ordering::SeqCst), 0);
        assert_eq!(fsm.state(), VoiceState::Cooldown);

        // Cooldown completes -> back to Listening.
        let _ = fsm.feed_audio(&vec![0.0f32; 4_000]).await;
        assert_eq!(fsm.state(), VoiceState::Listening);
    }

    #[tokio::test]
    async fn preroll_combines_with_trimmed_command_for_speaker_while_stt_gets_command_only() {
        struct RecordingMockSpeaker {
            seen_len: Arc<AtomicUsize>,
        }

        impl SpeakerMatcher for RecordingMockSpeaker {
            fn verify(
                &mut self,
                profile: &VoiceProfile,
                pcm_16k: &[f32],
            ) -> Result<VerificationResult, VoiceError> {
                self.seen_len.store(pcm_16k.len(), Ordering::SeqCst);
                Ok(VerificationResult {
                    score: 0.88,
                    threshold: profile.threshold,
                    accepted: true,
                })
            }
        }

        struct RecordingMockStt {
            seen_len: Arc<AtomicUsize>,
        }

        impl SttProvider for RecordingMockStt {
            async fn transcribe(&self, pcm_16k: &[f32]) -> Result<String, VoiceError> {
                self.seen_len.store(pcm_16k.len(), Ordering::SeqCst);
                Ok("parlaklığı aç".to_owned())
            }
        }

        let ww_calls = Arc::new(AtomicUsize::new(0));
        let speaker_len = Arc::new(AtomicUsize::new(0));
        let stt_len = Arc::new(AtomicUsize::new(0));

        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig::default(),
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            Some((
                RecordingMockSpeaker {
                    seen_len: Arc::clone(&speaker_len),
                },
                dummy_profile(),
            )),
            RecordingMockStt {
                seen_len: Arc::clone(&stt_len),
            },
        );

        let _ = fsm.enable();

        // 1. Pre-wake speech (20 frames = 0.64 s of user voice at amp 0.4, below wakeword trigger 0.8)
        //    followed by 3 wakeword trigger frames (amp 0.9) -> all captured in 1.2 s pre-roll!
        let mut wake_sequence = vec![0.4f32; VAD_WINDOW_SAMPLES * 20];
        wake_sequence.extend(std::iter::repeat_n(0.9f32, VAD_WINDOW_SAMPLES * 3));
        let _ = fsm.feed_audio(&wake_sequence).await;
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);

        // 2. Short 0.64 s pause (10 frames) + short 0.96 s command (30 frames) + 1.0 s trailing silence.
        let mut cmd_audio = vec![0.0f32; VAD_WINDOW_SAMPLES * 10];
        cmd_audio.extend(std::iter::repeat_n(0.35f32, VAD_WINDOW_SAMPLES * 30));
        cmd_audio.extend(std::iter::repeat_n(0.0f32, VAD_WINDOW_SAMPLES * 32));
        let events = fsm.feed_audio(&cmd_audio).await;

        let got_speaker_len = speaker_len.load(Ordering::SeqCst);
        let got_stt_len = stt_len.load(Ordering::SeqCst);

        // Unified timeline: 23 speech frames in pre-roll (0..11,776) + 10 pause frames (5,120)
        // + 30 command speech frames (15,360) + 100 ms trailing pad (1,600).
        // Because the pause between pre-roll end (frame 22) and command start (frame 33) is
        // 10 * 512 = 5,120 > 2 * 1,600 = 3,200, two intervals form:
        //   interval 0: [0 .. 23*512 + 1600] = 13,376 samples (keeps 100 ms tail after "Hey Veil"!)
        //   interval 1: [33*512 - 1600 .. 63*512 + 1600] = 18,560 samples
        // Total = 31,936 samples (~2.00 s).
        assert_eq!(
            got_speaker_len,
            (23 * VAD_WINDOW_SAMPLES + SPEAKER_VAD_PAD_SAMPLES)
                + (30 * VAD_WINDOW_SAMPLES + 2 * SPEAKER_VAD_PAD_SAMPLES)
        );
        // STT receives ONLY the post-guard command buffer (remaining pause frames + 30 speech + 27 silence);
        // the wake-tail guard frames (80 ms -> 3 frames = 96 ms) and the 23-frame wakeword pre-roll are excluded from STT.
        let guard_frames = FSM_DEFAULT_WAKE_TAIL_GUARD_MS.div_ceil(VAD_FRAME_MS) as usize;
        assert_eq!(
            got_stt_len,
            (10 - guard_frames + 30 + 27) * VAD_WINDOW_SAMPLES
        );

        assert!(events.iter().any(|e| matches!(
            e,
            VoiceEvent::SpeakerAccepted {
                raw_secs,
                trimmed_secs,
                ..
            } if *raw_secs > *trimmed_secs && *trimmed_secs > 1.8
        )));
    }

    #[tokio::test]
    async fn unified_preroll_and_command_preserves_continuous_boundary_without_cut() {
        use std::sync::Mutex;

        struct CaptureSpeaker {
            captured: Arc<Mutex<Vec<f32>>>,
        }

        impl SpeakerMatcher for CaptureSpeaker {
            fn verify(
                &mut self,
                profile: &VoiceProfile,
                pcm_16k: &[f32],
            ) -> Result<VerificationResult, VoiceError> {
                if let Ok(mut guard) = self.captured.lock() {
                    *guard = pcm_16k.to_vec();
                }
                Ok(VerificationResult {
                    score: 0.85,
                    threshold: profile.threshold,
                    accepted: true,
                })
            }
        }

        let ww_calls = Arc::new(AtomicUsize::new(0));
        let stt_calls = Arc::new(AtomicUsize::new(0));
        let captured = Arc::new(Mutex::new(Vec::<f32>::new()));

        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig::default(),
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            Some((
                CaptureSpeaker {
                    captured: Arc::clone(&captured),
                },
                dummy_profile(),
            )),
            CountingMockStt {
                calls: Arc::clone(&stt_calls),
                response: "komut".to_owned(),
            },
        );

        let _ = fsm.enable();

        // Build a continuous ramp signal spanning wakeword pre-roll -> 128 ms (4 frames < 200 ms)
        // brief pause -> command speech -> trailing silence.
        // Because the brief 128 ms pause is smaller than 2 * 100 ms padding, unified timeline
        // trimming MUST keep all 4 pause frames intact with zero cut or discontinuity!
        let mut wake_audio = vec![0.4f32; VAD_WINDOW_SAMPLES * 10];
        wake_audio.extend(std::iter::repeat_n(0.9f32, VAD_WINDOW_SAMPLES * 3));
        let _ = fsm.feed_audio(&wake_audio).await;
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);

        // 4 silent frames (128 ms) with distinct sentinel 0.05 (below VAD 0.1) + 25 speech frames + 30 silence frames.
        let mut cmd_audio = vec![0.05f32; VAD_WINDOW_SAMPLES * 4];
        cmd_audio.extend(std::iter::repeat_n(0.35f32, VAD_WINDOW_SAMPLES * 25));
        cmd_audio.extend(std::iter::repeat_n(0.0f32, VAD_WINDOW_SAMPLES * 30));
        let _ = fsm.feed_audio(&cmd_audio).await;

        let got = captured.lock().map(|g| g.clone()).unwrap_or_default();
        // Unified single interval: 13 preroll frames + 4 pause frames + 25 command frames + 100 ms trailing pad.
        let expected_len = (13 + 4 + 25) * VAD_WINDOW_SAMPLES + SPEAKER_VAD_PAD_SAMPLES;
        assert_eq!(
            got.len(),
            expected_len,
            "short 128 ms pause across preroll->command boundary must remain continuous"
        );
        // Verify all 4 boundary pause frames (sentinel 0.05) were preserved untouched (not cut!).
        let pause_slice = &got[13 * VAD_WINDOW_SAMPLES..17 * VAD_WINDOW_SAMPLES];
        assert!(
            pause_slice.iter().all(|&v| (v - 0.05).abs() < 1e-6),
            "boundary pause frames were unexpectedly clipped or corrupted"
        );
    }

    #[tokio::test]
    async fn wake_tail_guard_blocks_trailing_syllable_and_times_out_when_user_stays_silent() {
        let ww_calls = Arc::new(AtomicUsize::new(0));
        let speaker_calls = Arc::new(AtomicUsize::new(0));
        let stt_calls = Arc::new(AtomicUsize::new(0));

        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig {
                cooldown_ms: 200,
                ..VoiceFsmConfig::default()
            },
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            Some((
                FixedMockSpeaker {
                    score: 0.42,
                    calls: Arc::clone(&speaker_calls),
                },
                dummy_profile(),
            )),
            CountingMockStt {
                calls: Arc::clone(&stt_calls),
                response: "ASLA CAGIRILMAMALI".to_owned(),
            },
        );

        let _ = fsm.enable();

        // Trigger wakeword ("Hey Veil").
        let wake_audio = vec![0.9f32; VAD_WINDOW_SAMPLES * 3];
        let _ = fsm.feed_audio(&wake_audio).await;
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);

        // Residual trailing syllable lasts 3 frames (96 ms, matching 80 ms guard), followed by
        // 2.7 s of pure silence. It MUST NOT set command_speech_started and MUST emit CommandTimeout
        // with zero CAM++ and zero STT calls.
        let guard_frames = FSM_DEFAULT_WAKE_TAIL_GUARD_MS.div_ceil(VAD_FRAME_MS) as usize;
        let mut tail_then_silence = vec![0.4f32; VAD_WINDOW_SAMPLES * guard_frames];
        tail_then_silence.extend(std::iter::repeat_n(0.0f32, VAD_WINDOW_SAMPLES * 85));
        let events = fsm.feed_audio(&tail_then_silence).await;

        assert!(
            events.iter().any(|e| matches!(e, VoiceEvent::CommandTimeout)),
            "expected CommandTimeout when only wake-word tail spoke inside the 80 ms guard"
        );
        assert_eq!(
            speaker_calls.load(Ordering::SeqCst),
            0,
            "CAM++ must NOT run when only wake-word tail occurred"
        );
        assert_eq!(
            stt_calls.load(Ordering::SeqCst),
            0,
            "STT must NOT run when only wake-word tail occurred"
        );
        assert_eq!(fsm.state(), VoiceState::Cooldown);
    }

    #[tokio::test]
    async fn sub_350ms_command_speech_skips_speaker_and_stt_with_command_timeout() {
        let ww_calls = Arc::new(AtomicUsize::new(0));
        let speaker_calls = Arc::new(AtomicUsize::new(0));
        let stt_calls = Arc::new(AtomicUsize::new(0));

        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig {
                cooldown_ms: 200,
                ..VoiceFsmConfig::default()
            },
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            Some((
                FixedMockSpeaker {
                    score: 0.90,
                    calls: Arc::clone(&speaker_calls),
                },
                dummy_profile(),
            )),
            CountingMockStt {
                calls: Arc::clone(&stt_calls),
                response: "Bir sonraki videoda görüşmek üzere.".to_owned(),
            },
        );

        let _ = fsm.enable();

        let wake_audio = vec![0.9f32; VAD_WINDOW_SAMPLES * 3];
        let _ = fsm.feed_audio(&wake_audio).await;
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);

        // 3 guard frames (96 ms) + 9 speech frames (288 ms: crosses 220 ms onset, < 350 ms minimum)
        // + 30 trailing silence frames (960 ms > 850 ms end silence).
        let guard_frames = FSM_DEFAULT_WAKE_TAIL_GUARD_MS.div_ceil(VAD_FRAME_MS) as usize;
        let mut short_cmd = vec![0.4f32; VAD_WINDOW_SAMPLES * guard_frames];
        short_cmd.extend(std::iter::repeat_n(0.35f32, VAD_WINDOW_SAMPLES * 9));
        short_cmd.extend(std::iter::repeat_n(0.0f32, VAD_WINDOW_SAMPLES * 30));
        let events = fsm.feed_audio(&short_cmd).await;

        assert!(
            events.iter().any(|e| matches!(e, VoiceEvent::CommandTimeout)),
            "expected CommandTimeout for < 350 ms command speech"
        );
        assert_eq!(speaker_calls.load(Ordering::SeqCst), 0);
        assert_eq!(stt_calls.load(Ordering::SeqCst), 0);
        assert_eq!(fsm.state(), VoiceState::Cooldown);
    }

    #[tokio::test]
    async fn wake_tail_guard_keeps_tail_out_of_stt_buffer() {
        use std::sync::Mutex;

        struct CaptureStt {
            captured: Arc<Mutex<Vec<f32>>>,
        }

        impl SttProvider for CaptureStt {
            async fn transcribe(&self, pcm_16k: &[f32]) -> Result<String, VoiceError> {
                if let Ok(mut guard) = self.captured.lock() {
                    *guard = pcm_16k.to_vec();
                }
                Ok("saat kaç".to_owned())
            }
        }

        let ww_calls = Arc::new(AtomicUsize::new(0));
        let captured_stt = Arc::new(Mutex::new(Vec::<f32>::new()));

        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig::default(),
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            None::<(FixedMockSpeaker, VoiceProfile)>,
            CaptureStt {
                captured: Arc::clone(&captured_stt),
            },
        );

        let _ = fsm.enable();

        let wake_audio = vec![0.9f32; VAD_WINDOW_SAMPLES * 3];
        let _ = fsm.feed_audio(&wake_audio).await;

        // Guard tail frames marked with distinct sentinel 0.65 (should NEVER reach STT),
        // followed by 20 real command frames (640 ms, sentinel 0.25) + 30 silence frames.
        let guard_frames = FSM_DEFAULT_WAKE_TAIL_GUARD_MS.div_ceil(VAD_FRAME_MS) as usize;
        let mut audio = vec![0.65f32; VAD_WINDOW_SAMPLES * guard_frames];
        audio.extend(std::iter::repeat_n(0.25f32, VAD_WINDOW_SAMPLES * 20));
        audio.extend(std::iter::repeat_n(0.0f32, VAD_WINDOW_SAMPLES * 30));
        let events = fsm.feed_audio(&audio).await;

        assert!(events
            .iter()
            .any(|e| matches!(e, VoiceEvent::TranscriptReady(t) if t == "saat kaç")));

        let stt_buf = captured_stt.lock().map(|g| g.clone()).unwrap_or_default();
        assert!(!stt_buf.is_empty());
        assert!(
            stt_buf.iter().all(|&v| (v - 0.65).abs() > 1e-4),
            "wake-word tail sentinel leaked into STT audio buffer"
        );
    }

    #[tokio::test]
    async fn follow_up_listen_skips_wakeword_and_times_out_on_silence() {
        let ww_calls = Arc::new(AtomicUsize::new(0));
        let stt_calls = Arc::new(AtomicUsize::new(0));
        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig::default(),
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            None::<(FixedMockSpeaker, VoiceProfile)>,
            CountingMockStt {
                calls: Arc::clone(&stt_calls),
                response: "Ankara".to_owned(),
            },
        );
        let _ = fsm.enable();

        let mut armed_events = Vec::new();
        assert!(fsm.trigger_follow_up_listen(1_000, |ev| armed_events.push(ev)));
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);

        // User speaks directly without saying "Hey Veil" (wakeword must NOT be called).
        let mut reply_audio = vec![0.3f32; VAD_WINDOW_SAMPLES * 20];
        reply_audio.extend(std::iter::repeat_n(0.0f32, VAD_WINDOW_SAMPLES * 30));
        let events = fsm.feed_audio(&reply_audio).await;
        assert_eq!(ww_calls.load(Ordering::SeqCst), 0);
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);
        assert!(events
            .iter()
            .any(|e| matches!(e, VoiceEvent::TranscriptReady(t) if t == "Ankara")));

        // Follow-up armed from Cooldown works and emits CommandTimeout when user stays silent.
        assert_eq!(fsm.state(), VoiceState::Cooldown);
        assert!(fsm.trigger_follow_up_listen(1_000, |_| {}));
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);

        let silent = vec![0.0f32; VAD_WINDOW_SAMPLES * 40];
        let timeout_events = fsm.feed_audio(&silent).await;
        assert!(timeout_events
            .iter()
            .any(|e| matches!(e, VoiceEvent::CommandTimeout)));
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn cancel_to_listening_aborts_recording_without_calling_stt() {
        let ww_calls = Arc::new(AtomicUsize::new(0));
        let stt_calls = Arc::new(AtomicUsize::new(0));
        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig::default(),
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            None::<(FixedMockSpeaker, VoiceProfile)>,
            CountingMockStt {
                calls: Arc::clone(&stt_calls),
                response: "should-not-run".to_owned(),
            },
        );
        let _ = fsm.enable();
        assert!(fsm.trigger_follow_up_listen(7_000, |_| {}));
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);

        let partial = vec![0.3f32; VAD_WINDOW_SAMPLES * 10];
        let _ = fsm.feed_audio(&partial).await;

        let mut cancel_events = Vec::new();
        fsm.cancel_to_listening(|ev| cancel_events.push(ev));
        assert_eq!(fsm.state(), VoiceState::Listening);
        assert!(cancel_events
            .iter()
            .any(|e| matches!(e, VoiceEvent::StateChanged(VoiceState::Listening))));
        assert_eq!(stt_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn manual_listen_skips_wakeword_and_bypasses_speaker_lock_for_one_turn() {
        let ww_calls = Arc::new(AtomicUsize::new(0));
        let speaker_calls = Arc::new(AtomicUsize::new(0));
        let stt_calls = Arc::new(AtomicUsize::new(0));

        let mut fsm = VoiceFsm::new(
            VoiceFsmConfig {
                cooldown_ms: 0,
                ..VoiceFsmConfig::default()
            },
            EnergyMockVad,
            MockWakeWord {
                calls: Arc::clone(&ww_calls),
            },
            Some((
                FixedMockSpeaker {
                    score: 0.10, // Would normally reject!
                    calls: Arc::clone(&speaker_calls),
                },
                dummy_profile(),
            )),
            CountingMockStt {
                calls: Arc::clone(&stt_calls),
                response: "saat kaç".to_owned(),
            },
        );
        let _ = fsm.enable();

        assert!(fsm.trigger_manual_listen(2_000, |_| {}));
        assert_eq!(fsm.state(), VoiceState::RecordingCommand);

        let mut cmd_audio = vec![0.3f32; VAD_WINDOW_SAMPLES * 20];
        cmd_audio.extend(std::iter::repeat_n(0.0f32, VAD_WINDOW_SAMPLES * 30));
        let events = fsm.feed_audio(&cmd_audio).await;
        assert_eq!(ww_calls.load(Ordering::SeqCst), 0);
        assert_eq!(speaker_calls.load(Ordering::SeqCst), 0);
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);
        assert!(events
            .iter()
            .any(|e| matches!(e, VoiceEvent::TranscriptReady(t) if t == "saat kaç")));

        // Subsequent normal wake-word turn MUST enforce CAM++ speaker verification again.
        assert_eq!(fsm.state(), VoiceState::Listening);
        let wake_audio = vec![0.9f32; VAD_WINDOW_SAMPLES * 3];
        let _ = fsm.feed_audio(&wake_audio).await;
        let guard_frames = FSM_DEFAULT_WAKE_TAIL_GUARD_MS.div_ceil(VAD_FRAME_MS) as usize;
        let mut next_cmd = vec![0.3f32; VAD_WINDOW_SAMPLES * (guard_frames + 20)];
        next_cmd.extend(std::iter::repeat_n(0.0f32, VAD_WINDOW_SAMPLES * 30));
        let next_events = fsm.feed_audio(&next_cmd).await;
        assert_eq!(speaker_calls.load(Ordering::SeqCst), 1);
        assert!(next_events
            .iter()
            .any(|e| matches!(e, VoiceEvent::SpeakerRejected { .. })));
        assert_eq!(stt_calls.load(Ordering::SeqCst), 1);
    }
}
