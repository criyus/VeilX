use std::f64::consts::TAU;

use serde::{Deserialize, Serialize};

/// Maximum countdown duration supported by the timer (`180` minutes = `10_800` seconds).
pub const MAX_TIMER_SECS: u32 = 180 * 60;

/// Lifecycle phase of the built-in countdown / Pomodoro timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerPhase {
    #[default]
    Idle,
    Running,
    Paused,
    Finished,
}

/// Snapshot of the countdown timer state managed by [`crate::StateMachine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TimerState {
    pub phase: TimerPhase,
    pub total_secs: u32,
    pub remaining_secs: u32,
}

impl TimerState {
    /// Sets a custom or preset duration (`1..=10800` seconds) in `Idle` state without
    /// auto-starting the countdown.
    pub fn set_duration_secs(&mut self, total_secs: u64) {
        let clamped = total_secs.clamp(1, u64::from(MAX_TIMER_SECS)) as u32;
        self.phase = TimerPhase::Idle;
        self.total_secs = clamped;
        self.remaining_secs = clamped;
    }

    /// Returns elapsed progress ratio in `[0.0, 1.0]`.
    pub fn progress_ratio(&self) -> f32 {
        match self.phase {
            TimerPhase::Idle => 0.0,
            TimerPhase::Finished => 1.0,
            TimerPhase::Running | TimerPhase::Paused => {
                if self.total_secs == 0 {
                    return 0.0;
                }
                let elapsed = self.total_secs.saturating_sub(self.remaining_secs);
                (elapsed as f32 / self.total_secs as f32).clamp(0.0, 1.0)
            }
        }
    }
}

/// Formats seconds into fixed-width `MM:SS` text (e.g. `1499` -> `"24:59"`, `0` -> `"00:00"`).
pub fn format_mm_ss(secs: u32) -> String {
    let mins = secs / 60;
    let rem_secs = secs % 60;
    format!("{mins:02}:{rem_secs:02}")
}

/// Synthesizes a warm, non-harsh ~2.2s rising marimba/chime PCM WAV (`44.1 kHz`, 16-bit mono)
/// playing a two-phrase `C5 -> E5 -> G5 -> C6` arpeggio with 10 ms attack, exponential decay,
/// subtle 2nd harmonic warmth, and peak amplitude capped near `0.42`.
pub fn build_timer_chime_wav() -> Vec<u8> {
    const SAMPLE_RATE: u32 = 44_100;
    const DURATION_SECS: f64 = 2.2;
    const TOTAL_SAMPLES: usize = (SAMPLE_RATE as f64 * DURATION_SECS) as usize;
    const PEAK_GAIN: f64 = 0.42;
    const ATTACK_SECS: f64 = 0.010;
    const DECAY_TAU_SECS: f64 = 0.24;

    // Two gentle repeats of ascending C major arpeggio: C5, E5, G5, C6 (130 ms spacing, 350 ms gap).
    const NOTES: [(f64, f64); 8] = [
        (0.00, 523.25),
        (0.13, 659.25),
        (0.26, 783.99),
        (0.39, 1046.50),
        (0.95, 523.25),
        (1.08, 659.25),
        (1.21, 783.99),
        (1.34, 1046.50),
    ];

    let mut mix = vec![0.0_f64; TOTAL_SAMPLES];
    let sample_rate_f = f64::from(SAMPLE_RATE);

    for (start_sec, freq) in NOTES {
        let start_idx = (start_sec * sample_rate_f).round() as usize;
        if start_idx >= TOTAL_SAMPLES {
            continue;
        }
        // Render each chime voice until effectively decayed (~1.05s or end of buffer).
        let note_samples = ((1.05 * sample_rate_f) as usize).min(TOTAL_SAMPLES - start_idx);
        for offset in 0..note_samples {
            let local_t = (offset as f64) / sample_rate_f;
            let attack = if local_t < ATTACK_SECS {
                local_t / ATTACK_SECS
            } else {
                1.0
            };
            let env = attack * (-local_t / DECAY_TAU_SECS).exp();
            let fundamental = (TAU * freq * local_t).sin();
            let harmonic2 = 0.22 * (TAU * (freq * 2.0) * local_t).sin();
            mix[start_idx + offset] += env * (fundamental + harmonic2);
        }
    }

    let max_abs = mix.iter().copied().fold(0.0_f64, |acc, v| acc.max(v.abs()));
    let norm = if max_abs > 1e-6 {
        PEAK_GAIN / max_abs
    } else {
        0.0
    };

    let data_bytes = (TOTAL_SAMPLES * 2) as u32;
    let riff_chunk_size = 36_u32.saturating_add(data_bytes);
    let byte_rate = SAMPLE_RATE * 2;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);

    // Standard 44-byte RIFF/WAVE PCM header
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_chunk_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes()); // Subchunk1Size (PCM)
    wav.extend_from_slice(&1_u16.to_le_bytes()); // AudioFormat = 1 (PCM)
    wav.extend_from_slice(&1_u16.to_le_bytes()); // NumChannels = 1 (mono)
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes()); // BlockAlign = 2 bytes
    wav.extend_from_slice(&16_u16.to_le_bytes()); // BitsPerSample = 16
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());

    for sample_f in mix {
        let scaled = (sample_f * norm).clamp(-1.0, 1.0);
        let pcm = (scaled * f64::from(i16::MAX)).round() as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }

    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_seconds_as_mm_ss() {
        assert_eq!(format_mm_ss(0), "00:00");
        assert_eq!(format_mm_ss(9), "00:09");
        assert_eq!(format_mm_ss(300), "05:00");
        assert_eq!(format_mm_ss(323), "05:23");
        assert_eq!(format_mm_ss(1499), "24:59");
        assert_eq!(format_mm_ss(1500), "25:00");
    }

    #[test]
    fn set_duration_secs_clamps_range_and_stays_idle() {
        let mut timer = TimerState {
            phase: TimerPhase::Running,
            total_secs: 60,
            remaining_secs: 12,
        };

        timer.set_duration_secs(5 * 60 + 23);
        assert_eq!(timer.phase, TimerPhase::Idle);
        assert_eq!(timer.total_secs, 323);
        assert_eq!(timer.remaining_secs, 323);
        assert_eq!(format_mm_ss(timer.remaining_secs), "05:23");

        timer.set_duration_secs(0);
        assert_eq!(timer.total_secs, 1);
        assert_eq!(timer.phase, TimerPhase::Idle);

        timer.set_duration_secs(999_999);
        assert_eq!(timer.total_secs, MAX_TIMER_SECS);
        assert_eq!(timer.phase, TimerPhase::Idle);
    }

    #[test]
    fn builds_valid_44_1khz_pcm_wav_chime() {
        let wav = build_timer_chime_wav();
        assert!(wav.len() > 44);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");

        let riff_size = u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]]);
        let data_size = u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]);
        assert_eq!(riff_size + 8, wav.len() as u32);
        assert_eq!(44 + data_size as usize, wav.len());
        assert_eq!(data_size, (44_100 * 22 / 10) * 2);

        // Verify non-zero audio energy and safe peak amplitude (<= 0.45 * i16::MAX).
        let mut peak: i32 = 0;
        for &[b0, b1] in wav[44..].as_chunks::<2>().0 {
            let s = i32::from(i16::from_le_bytes([b0, b1]));
            peak = peak.max(s.abs());
        }
        assert!(peak > 1_000, "chime audio amplitude should be audible");
        assert!(peak <= 15_000, "chime peak amplitude should stay gentle");
    }

    #[test]
    fn computes_clamped_progress_ratio_by_phase() {
        assert!((TimerState::default().progress_ratio() - 0.0).abs() < f32::EPSILON);

        let running_half = TimerState {
            phase: TimerPhase::Running,
            total_secs: 600,
            remaining_secs: 300,
        };
        assert!((running_half.progress_ratio() - 0.5).abs() < 1e-6);

        let paused_quarter = TimerState {
            phase: TimerPhase::Paused,
            total_secs: 100,
            remaining_secs: 75,
        };
        assert!((paused_quarter.progress_ratio() - 0.25).abs() < 1e-6);

        let finished = TimerState {
            phase: TimerPhase::Finished,
            total_secs: 300,
            remaining_secs: 0,
        };
        assert!((finished.progress_ratio() - 1.0).abs() < f32::EPSILON);

        let zero_total = TimerState {
            phase: TimerPhase::Running,
            total_secs: 0,
            remaining_secs: 0,
        };
        assert!((zero_total.progress_ratio() - 0.0).abs() < f32::EPSILON);
    }
}
