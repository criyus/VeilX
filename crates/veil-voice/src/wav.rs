//! In-memory 16 kHz mono 16-bit PCM WAV encoder built on `hound`.

use std::io::Cursor;

use hound::{SampleFormat, WavSpec, WavWriter};

use crate::VoiceError;

/// Target sample rate for VAD and STT pipelines (16 kHz).
pub const WAV_SAMPLE_RATE: u32 = 16_000;

/// Encodes a 16 kHz mono `f32` PCM buffer (`-1.0..=1.0`) into an in-memory
/// 16-bit signed integer PCM WAV byte vector.
pub fn encode_pcm16_wav(pcm_16k: &[f32]) -> Result<Vec<u8>, VoiceError> {
    if pcm_16k.is_empty() {
        return Err(VoiceError::EmptyAudio);
    }

    let spec = WavSpec {
        channels: 1,
        sample_rate: WAV_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };

    // 44-byte canonical RIFF/WAVE header + 2 bytes per 16-bit PCM sample.
    let estimated_bytes = 44usize.saturating_add(pcm_16k.len().saturating_mul(2));
    let mut cursor = Cursor::new(Vec::with_capacity(estimated_bytes));

    {
        let mut writer = WavWriter::new(&mut cursor, spec)
            .map_err(|e| VoiceError::WavEncoding(e.to_string()))?;

        for &sample in pcm_16k {
            let quantized = f32_to_pcm16(sample);
            writer
                .write_sample(quantized)
                .map_err(|e| VoiceError::WavEncoding(e.to_string()))?;
        }

        writer
            .finalize()
            .map_err(|e| VoiceError::WavEncoding(e.to_string()))?;
    }

    Ok(cursor.into_inner())
}

#[inline]
fn f32_to_pcm16(sample: f32) -> i16 {
    if !sample.is_finite() {
        return 0;
    }
    let clamped = sample.clamp(-1.0, 1.0);
    // Map [-1.0, 1.0] safely into i16 range without overflow.
    let scaled = (clamped * f32::from(i16::MAX)).round();
    scaled.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_riff_wave_header_and_pcm16_payload() -> Result<(), Box<dyn std::error::Error>>
    {
        let sample_count = 1600usize; // 100 ms at 16 kHz
        let pcm: Vec<f32> = (0..sample_count)
            .map(|i| {
                let t = i as f32 / WAV_SAMPLE_RATE as f32;
                (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.5
            })
            .collect();

        let wav = encode_pcm16_wav(&pcm)?;

        // Standard PCM WAV header is 44 bytes; payload is 2 bytes per sample.
        assert_eq!(wav.len(), 44 + sample_count * 2);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");

        // Verify declared RIFF chunk size (total - 8) and data chunk size (sample_count * 2).
        let riff_size = u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]]) as usize;
        assert_eq!(riff_size, wav.len() - 8);

        let audio_format = u16::from_le_bytes([wav[20], wav[21]]);
        let channels = u16::from_le_bytes([wav[22], wav[23]]);
        let sample_rate = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]);
        let bits_per_sample = u16::from_le_bytes([wav[34], wav[35]]);
        let data_size = u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]) as usize;

        assert_eq!(audio_format, 1); // PCM
        assert_eq!(channels, 1);
        assert_eq!(sample_rate, WAV_SAMPLE_RATE);
        assert_eq!(bits_per_sample, 16);
        assert_eq!(data_size, sample_count * 2);

        // Verify hound can read back the exact number of samples cleanly.
        let mut reader = hound::WavReader::new(Cursor::new(wav))?;
        assert_eq!(reader.spec().channels, 1);
        assert_eq!(reader.spec().sample_rate, WAV_SAMPLE_RATE);
        assert_eq!(reader.spec().bits_per_sample, 16);
        let decoded_count = reader.samples::<i16>().count();
        assert_eq!(decoded_count, sample_count);

        Ok(())
    }

    #[test]
    fn empty_pcm_returns_error() {
        let err = encode_pcm16_wav(&[]);
        assert!(matches!(err, Err(VoiceError::EmptyAudio)));
    }

    #[test]
    fn clamps_out_of_range_and_non_finite_samples() -> Result<(), Box<dyn std::error::Error>> {
        let wav = encode_pcm16_wav(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 2.5, -2.5])?;
        let mut reader = hound::WavReader::new(Cursor::new(wav))?;
        let samples: Vec<i16> = reader
            .samples::<i16>()
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(samples, vec![0, 0, 0, i16::MAX, -i16::MAX]);
        Ok(())
    }
}
