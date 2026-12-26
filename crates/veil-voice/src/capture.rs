//! Lock-free microphone capture (`cpal` + `ringbuf`) and 16 kHz mono resampling (`rubato`).
//!
//! Real-time safety contract:
//! - The `cpal` audio callback thread NEVER allocates, NEVER locks a mutex,
//!   NEVER performs file I/O, and NEVER logs.
//! - It converts incoming samples on a fixed stack scratch buffer, downmixes to mono,
//!   and pushes directly into a lock-free SPSC `ringbuf`.
//! - `AudioCapture::stop()` (and `Drop`) deterministically drops the underlying `cpal::Stream`,
//!   closing the microphone and bringing idle CPU usage to 0%.

use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};

use crate::VoiceError;

/// Target sample rate for downstream VAD and STT modules.
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Default mono ring-buffer horizon in seconds (absorbs short CPU/UI bursts without dropping audio
/// or hurting wake-word latency).
const RINGBUF_SECONDS: usize = 8;

/// Stack scratch buffer length used inside the real-time audio callback (zero heap allocation).
const CALLBACK_STACK_FRAMES: usize = 512;

/// Capacity of the lock-free error queue carrying exact `cpal::Error` values out of `err_fn`.
const ERROR_QUEUE_CAPACITY: usize = 16;

/// Target FFT input chunk hint (frames) for synchronous resampling.
const DEFAULT_RESAMPLER_CHUNK_HINT: usize = 1024;

/// Drain scratch capacity per `drain_16k` pop iteration (reduces loop overhead under bursts).
const DRAIN_SCRATCH_LEN: usize = 8192;

/// Metadata describing the active audio capture stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureInfo {
    /// Human-readable input device description.
    pub device_name: String,
    /// Native device sample rate in Hz (e.g. 44100 or 48000).
    pub native_sample_rate: u32,
    /// Native device channel count (e.g. 1 or 2).
    pub native_channels: u16,
}

/// Stateful mono downmixer + `rubato` synchronous FFT resampler targeting 16 kHz mono `f32`.
pub struct MonoResampler {
    input_sample_rate: u32,
    input_channels: usize,
    resampler: Option<Fft<f32>>,
    pending_mono: Vec<f32>,
    output_scratch: Vec<f32>,
    /// Startup filter delay (in output frames) remaining to trim once at stream start.
    delay_to_trim: usize,
}

impl MonoResampler {
    /// Creates a new resampler converting `(input_sample_rate, input_channels)` to 16 kHz mono.
    pub fn new(input_sample_rate: u32, input_channels: u16) -> Result<Self, VoiceError> {
        if input_sample_rate == 0 {
            return Err(VoiceError::Resampler(
                "input sample rate must be greater than zero".to_owned(),
            ));
        }
        if input_channels == 0 {
            return Err(VoiceError::Resampler(
                "input channel count must be greater than zero".to_owned(),
            ));
        }

        if input_sample_rate == TARGET_SAMPLE_RATE {
            return Ok(Self {
                input_sample_rate,
                input_channels: usize::from(input_channels),
                resampler: None,
                pending_mono: Vec::new(),
                output_scratch: Vec::new(),
                delay_to_trim: 0,
            });
        }

        let resampler = Fft::<f32>::new(
            input_sample_rate as usize,
            TARGET_SAMPLE_RATE as usize,
            DEFAULT_RESAMPLER_CHUNK_HINT,
            1,
            FixedSync::Input,
        )
        .map_err(|e| VoiceError::Resampler(e.to_string()))?;

        let max_out = resampler.output_frames_max().max(1);
        let delay = resampler.output_delay();

        Ok(Self {
            input_sample_rate,
            input_channels: usize::from(input_channels),
            resampler: Some(resampler),
            pending_mono: Vec::with_capacity(DEFAULT_RESAMPLER_CHUNK_HINT * 2),
            output_scratch: vec![0.0; max_out],
            delay_to_trim: delay,
        })
    }

    /// Returns the configured native input sample rate.
    #[must_use]
    pub fn input_sample_rate(&self) -> u32 {
        self.input_sample_rate
    }

    /// Returns the configured native input channel count.
    #[must_use]
    pub fn input_channels(&self) -> usize {
        self.input_channels
    }

    /// Downmixes interleaved multi-channel `f32` frames to mono and resamples to 16 kHz.
    /// Returns the number of 16 kHz mono samples appended to `out`.
    pub fn push_interleaved(
        &mut self,
        interleaved: &[f32],
        out: &mut Vec<f32>,
    ) -> Result<usize, VoiceError> {
        if interleaved.is_empty() {
            return Ok(0);
        }

        if self.input_channels == 1 {
            return self.push_mono(interleaved, out);
        }

        let inv_ch = 1.0 / (self.input_channels as f32);
        let frame_count = interleaved.len() / self.input_channels;
        self.pending_mono.reserve(frame_count);

        for frame in interleaved.chunks_exact(self.input_channels) {
            let mut sum = 0.0f32;
            for &s in frame {
                sum += if s.is_finite() { s } else { 0.0 };
            }
            self.pending_mono.push(sum * inv_ch);
        }

        self.process_pending(out)
    }

    /// Accepts already-downmixed mono `f32` samples at `input_sample_rate` and appends
    /// 16 kHz mono samples to `out`.
    pub fn push_mono(&mut self, mono: &[f32], out: &mut Vec<f32>) -> Result<usize, VoiceError> {
        if mono.is_empty() {
            return Ok(0);
        }

        if self.resampler.is_none() {
            let before = out.len();
            out.reserve(mono.len());
            for &s in mono {
                out.push(if s.is_finite() { s } else { 0.0 });
            }
            return Ok(out.len() - before);
        }

        self.pending_mono.reserve(mono.len());
        for &s in mono {
            self.pending_mono.push(if s.is_finite() { s } else { 0.0 });
        }

        self.process_pending(out)
    }

    /// Flushes any trailing buffered input frames and resampler filter delay into `out`.
    pub fn flush(&mut self, out: &mut Vec<f32>) -> Result<usize, VoiceError> {
        let Some(resampler) = self.resampler.as_mut() else {
            return Ok(0);
        };

        let before = out.len();
        let delay_frames = resampler.output_delay();

        // First process any remaining partial input frames.
        if !self.pending_mono.is_empty() {
            let frames_needed = resampler.input_frames_next();
            let valid_len = self.pending_mono.len().min(frames_needed);
            if self.pending_mono.len() < frames_needed {
                self.pending_mono.resize(frames_needed, 0.0);
            }
            let out_cap = self.output_scratch.len();
            let input_adapter = InterleavedSlice::new(&self.pending_mono[..frames_needed], 1, frames_needed)
                .map_err(|e| VoiceError::Resampler(e.to_string()))?;
            let mut output_adapter = InterleavedSlice::new_mut(&mut self.output_scratch, 1, out_cap)
                .map_err(|e| VoiceError::Resampler(e.to_string()))?;
            let indexing = Indexing::new().partial_len(valid_len);
            let (_read, written) = resampler
                .process_into_buffer(&input_adapter, &mut output_adapter, Some(&indexing))
                .map_err(|e| VoiceError::Resampler(e.to_string()))?;
            self.pending_mono.clear();

            // Estimate expected output frames for the valid portion plus remaining delay.
            let expected_valid = ((valid_len as f64) * f64::from(TARGET_SAMPLE_RATE)
                / f64::from(self.input_sample_rate))
            .round() as usize;
            let emit_len = written.min(expected_valid.saturating_add(self.delay_to_trim));
            push_trimmed(&self.output_scratch[..emit_len], &mut self.delay_to_trim, out);
        }

        // Flush internal FFT delay with zero-padding chunks if any delay remains in the filter.
        let mut remaining_tail = delay_frames;
        let zero_in = vec![0.0f32; resampler.input_frames_max().max(1)];
        while remaining_tail > 0 {
            let frames_needed = resampler.input_frames_next();
            let out_cap = self.output_scratch.len();
            let input_adapter = InterleavedSlice::new(&zero_in[..frames_needed], 1, frames_needed)
                .map_err(|e| VoiceError::Resampler(e.to_string()))?;
            let mut output_adapter = InterleavedSlice::new_mut(&mut self.output_scratch, 1, out_cap)
                .map_err(|e| VoiceError::Resampler(e.to_string()))?;
            let indexing = Indexing::new().partial_len(0);
            let (_read, written) = resampler
                .process_into_buffer(&input_adapter, &mut output_adapter, Some(&indexing))
                .map_err(|e| VoiceError::Resampler(e.to_string()))?;
            if written == 0 {
                break;
            }
            let take = written.min(remaining_tail);
            push_trimmed(&self.output_scratch[..take], &mut self.delay_to_trim, out);
            remaining_tail = remaining_tail.saturating_sub(take);
        }

        Ok(out.len() - before)
    }

    fn process_pending(&mut self, out: &mut Vec<f32>) -> Result<usize, VoiceError> {
        let Some(resampler) = self.resampler.as_mut() else {
            let before = out.len();
            out.extend_from_slice(&self.pending_mono);
            self.pending_mono.clear();
            return Ok(out.len() - before);
        };

        let before = out.len();
        let mut consumed = 0usize;

        while self.pending_mono.len().saturating_sub(consumed) >= resampler.input_frames_next() {
            let frames_needed = resampler.input_frames_next();
            let out_cap = self.output_scratch.len();
            let input_slice = &self.pending_mono[consumed..consumed + frames_needed];

            let input_adapter = InterleavedSlice::new(input_slice, 1, frames_needed)
                .map_err(|e| VoiceError::Resampler(e.to_string()))?;
            let mut output_adapter = InterleavedSlice::new_mut(&mut self.output_scratch, 1, out_cap)
                .map_err(|e| VoiceError::Resampler(e.to_string()))?;

            let (frames_read, frames_written) = resampler
                .process_into_buffer(&input_adapter, &mut output_adapter, None)
                .map_err(|e| VoiceError::Resampler(e.to_string()))?;

            consumed += frames_read;
            push_trimmed(
                &self.output_scratch[..frames_written],
                &mut self.delay_to_trim,
                out,
            );
        }

        if consumed > 0 {
            self.pending_mono.drain(..consumed);
        }

        Ok(out.len() - before)
    }
}

#[inline]
fn push_trimmed(samples: &[f32], delay_to_trim: &mut usize, out: &mut Vec<f32>) {
    if *delay_to_trim >= samples.len() {
        *delay_to_trim -= samples.len();
        return;
    }
    let slice = &samples[*delay_to_trim..];
    *delay_to_trim = 0;
    out.reserve(slice.len());
    for &s in slice {
        out.push(if s.is_finite() { s } else { 0.0 });
    }
}

/// Active microphone capture handle.
///
/// All `cpal` / WASAPI device discovery, stream construction, playback, and drop occur on a
/// single dedicated OS thread (`veil-voice-cpal`) to avoid COM apartment mismatches when
/// callers run inside a Tokio async runtime.
///
/// Dropping or calling [`AudioCapture::stop`] immediately drops the underlying `cpal::Stream`,
/// closing the audio device and guaranteeing 0% idle CPU usage.
pub struct AudioCapture {
    info: CaptureInfo,
    consumer: HeapCons<f32>,
    error_consumer: HeapCons<cpal::Error>,
    resampler: MonoResampler,
    drain_scratch: Vec<f32>,
    stop_signal: Arc<(Mutex<bool>, Condvar)>,
    stream_thread: Option<JoinHandle<()>>,
}

struct StreamInitReady {
    info: CaptureInfo,
    consumer: HeapCons<f32>,
    error_consumer: HeapCons<cpal::Error>,
}

impl AudioCapture {
    /// Opens the system default input device on a dedicated OS thread, uses `BufferSize::Default`,
    /// starts capturing into a lock-free ring buffer, and prepares 16 kHz mono resampling.
    pub fn start_default() -> Result<Self, VoiceError> {
        let stop_signal = Arc::new((Mutex::new(false), Condvar::new()));
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<StreamInitReady, VoiceError>>(1);
        let stop_clone = Arc::clone(&stop_signal);

        // Perform ALL cpal / WASAPI calls (default_host, default_input_device,
        // default_input_config, build_input_stream, play, drop) on this dedicated OS thread
        // so WASAPI COM apartment state never collides with Tokio worker threads.
        let stream_thread = thread::Builder::new()
            .name("veil-voice-cpal".to_owned())
            .spawn(move || {
                let host = cpal::default_host();
                let Some(device) = host.default_input_device() else {
                    let _ = ready_tx.send(Err(VoiceError::NoInputDevice));
                    return;
                };

                let default_cfg = match device.default_input_config() {
                    Ok(cfg) => cfg,
                    Err(e) => {
                        let _ = ready_tx.send(Err(VoiceError::AudioStream(format!(
                            "default_input_config failed [{:?}]: {e} ({e:?})",
                            e.kind()
                        ))));
                        return;
                    }
                };

                let native_sample_rate = default_cfg.sample_rate();
                let native_channels = default_cfg.channels();
                let sample_format = default_cfg.sample_format();
                let device_name = device.to_string();

                let mut stream_config: StreamConfig = default_cfg.into();
                // Prefer a ~20 ms WASAPI buffer when the device explicitly advertises a compatible
                // fixed range (absorbs short scheduler/CPU spikes and reduces `Xrun` notices while
                // keeping wake-word latency well below its 80 ms step). Fall back to `Default` if
                // fixed sizing is unsupported or stream construction rejects it.
                let target_frames = (native_sample_rate / 50).clamp(256, 2048);
                let preferred_fixed = match device.supported_input_configs() {
                    Ok(mut ranges) => ranges.any(|r| {
                        r.channels() == native_channels
                            && r.sample_format() == sample_format
                            && native_sample_rate >= r.min_sample_rate()
                            && native_sample_rate <= r.max_sample_rate()
                            && matches!(
                                r.buffer_size(),
                                cpal::SupportedBufferSize::Range { min, max }
                                    if target_frames >= *min && target_frames <= *max
                            )
                    }),
                    Err(_) => false,
                };
                stream_config.buffer_size = if preferred_fixed {
                    BufferSize::Fixed(target_frames)
                } else {
                    BufferSize::Default
                };

                // Ring buffer stores already-downmixed mono f32 samples at native_sample_rate.
                let rb_capacity = (native_sample_rate as usize)
                    .saturating_mul(RINGBUF_SECONDS)
                    .max(8192);
                let rb = HeapRb::<f32>::new(rb_capacity);
                let (producer, consumer) = rb.split();

                // Lock-free error queue preserves exact cpal::Error without allocating or locking
                // inside the real-time callback.
                let err_rb = HeapRb::<cpal::Error>::new(ERROR_QUEUE_CAPACITY);
                let (err_producer, error_consumer) = err_rb.split();

                let stream_res = build_typed_input_stream(
                    &device,
                    stream_config,
                    sample_format,
                    usize::from(native_channels),
                    producer,
                    err_producer,
                );

                // If the driver rejected Fixed buffer size, retry cleanly with BufferSize::Default.
                let (stream, consumer, error_consumer) = match stream_res {
                    Ok(s) => (s, consumer, error_consumer),
                    Err(_) if preferred_fixed => {
                        let rb_fb = HeapRb::<f32>::new(rb_capacity);
                        let (prod_fb, cons_fb) = rb_fb.split();
                        let err_rb_fb = HeapRb::<cpal::Error>::new(ERROR_QUEUE_CAPACITY);
                        let (err_prod_fb, err_cons_fb) = err_rb_fb.split();
                        stream_config.buffer_size = BufferSize::Default;
                        match build_typed_input_stream(
                            &device,
                            stream_config,
                            sample_format,
                            usize::from(native_channels),
                            prod_fb,
                            err_prod_fb,
                        ) {
                            Ok(s) => (s, cons_fb, err_cons_fb),
                            Err(e) => {
                                let _ = ready_tx.send(Err(e));
                                return;
                            }
                        }
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };

                if let Err(e) = stream.play() {
                    drop(stream);
                    let _ = ready_tx.send(Err(VoiceError::AudioStream(format!(
                        "stream.play failed [{:?}]: {e} ({e:?})",
                        e.kind()
                    ))));
                    return;
                }

                let info = CaptureInfo {
                    device_name,
                    native_sample_rate,
                    native_channels,
                };
                let _ = ready_tx.send(Ok(StreamInitReady {
                    info,
                    consumer,
                    error_consumer,
                }));

                // Park completely (0% CPU) until stop() signals shutdown.
                let (lock, cvar) = &*stop_clone;
                if let Ok(mut stopped) = lock.lock() {
                    while !*stopped {
                        match cvar.wait(stopped) {
                            Ok(guard) => stopped = guard,
                            Err(_) => break,
                        }
                    }
                }

                // Explicit drop closes the WASAPI/CPAL microphone stream immediately.
                drop(stream);
            })
            .map_err(|e| VoiceError::AudioStream(format!("failed to spawn capture thread: {e}")))?;

        let init = match ready_rx.recv() {
            Ok(Ok(init)) => init,
            Ok(Err(e)) => {
                let _ = stream_thread.join();
                return Err(e);
            }
            Err(_) => {
                let _ = stream_thread.join();
                return Err(VoiceError::AudioStream(
                    "capture owner thread exited before initializing stream".to_owned(),
                ));
            }
        };

        let resampler =
            match MonoResampler::new(init.info.native_sample_rate, init.info.native_channels) {
                Ok(r) => r,
                Err(err) => {
                    let (lock, cvar) = &*stop_signal;
                    if let Ok(mut stopped) = lock.lock() {
                        *stopped = true;
                        cvar.notify_all();
                    }
                    let _ = stream_thread.join();
                    return Err(err);
                }
            };

        Ok(Self {
            info: init.info,
            consumer: init.consumer,
            error_consumer: init.error_consumer,
            resampler,
            drain_scratch: vec![0.0; DRAIN_SCRATCH_LEN],
            stop_signal,
            stream_thread: Some(stream_thread),
        })
    }

    /// Returns metadata for the opened capture device.
    #[must_use]
    pub fn info(&self) -> &CaptureInfo {
        &self.info
    }

    /// Returns `true` if one or more stream errors are queued from `cpal`.
    #[must_use]
    pub fn has_stream_error(&self) -> bool {
        !self.error_consumer.is_empty()
    }

    /// Pops the next exact `cpal::Error` emitted by the audio stream error callback, if any.
    pub fn pop_stream_error(&mut self) -> Option<cpal::Error> {
        self.error_consumer.try_pop()
    }

    /// Returns `true` if a `cpal::Error` indicates that the active stream/device disappeared
    /// (for example when a Bluetooth headset connects or disconnects) and should be reopened
    /// on the current default input device.
    #[must_use]
    pub fn is_recoverable_stream_error(err: &cpal::Error) -> bool {
        matches!(
            err.kind(),
            ErrorKind::StreamInvalidated | ErrorKind::DeviceNotAvailable
        )
    }

    /// Returns `true` if a `cpal::Error` represents a fatal stream/device failure rather than
    /// a transient or informational notice (such as WASAPI startup `ErrorKind::Xrun`,
    /// `ErrorKind::RealtimeDenied`, or automatic `ErrorKind::DeviceChanged`).
    #[must_use]
    pub fn is_fatal_stream_error(err: &cpal::Error) -> bool {
        !matches!(
            err.kind(),
            ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
        )
    }

    /// Drains all currently queued samples from the lock-free ring buffer, resamples them
    /// to 16 kHz mono `f32`, and appends them to `out`.
    pub fn drain_16k(&mut self, out: &mut Vec<f32>) -> Result<usize, VoiceError> {
        let mut total_out = 0usize;
        loop {
            let popped = self.consumer.pop_slice(&mut self.drain_scratch);
            if popped == 0 {
                break;
            }
            let written = self
                .resampler
                .push_mono(&self.drain_scratch[..popped], out)?;
            total_out += written;
        }
        Ok(total_out)
    }

    /// Stops microphone capture immediately, drops `cpal::Stream`, drains any buffered samples,
    /// and flushes the resampler tail into `out`.
    pub fn stop_and_flush(&mut self, out: &mut Vec<f32>) -> Result<usize, VoiceError> {
        self.stop();
        let drained = self.drain_16k(out)?;
        let flushed = self.resampler.flush(out)?;
        Ok(drained + flushed)
    }

    /// Stops microphone capture and joins the stream owner thread so `cpal::Stream` is
    /// guaranteed to be dropped before this call returns.
    pub fn stop(&mut self) {
        let (lock, cvar) = &*self.stop_signal;
        if let Ok(mut stopped) = lock.lock() {
            *stopped = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.stream_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Real-time audio callback helper: converts samples of type `T` to mono `f32` using a fixed
/// stack buffer and pushes into the lock-free ring buffer.
///
/// Strictly zero heap allocations, zero mutex locks, zero I/O, zero logging.
#[inline]
fn push_downmixed_rt<T>(data: &[T], channels: usize, prod: &mut HeapProd<f32>)
where
    T: SizedSample,
    f32: FromSample<T>,
{
    if channels == 0 || data.is_empty() {
        return;
    }

    let mut stack_buf = [0.0f32; CALLBACK_STACK_FRAMES];
    let mut stack_len = 0usize;

    if channels == 1 {
        for &sample in data {
            stack_buf[stack_len] = f32::from_sample(sample);
            stack_len += 1;
            if stack_len == CALLBACK_STACK_FRAMES {
                let _ = prod.push_slice(&stack_buf[..stack_len]);
                stack_len = 0;
            }
        }
    } else {
        let inv_channels = 1.0 / (channels as f32);
        for frame in data.chunks_exact(channels) {
            let mut sum = 0.0f32;
            for &sample in frame {
                sum += f32::from_sample(sample);
            }
            stack_buf[stack_len] = sum * inv_channels;
            stack_len += 1;
            if stack_len == CALLBACK_STACK_FRAMES {
                let _ = prod.push_slice(&stack_buf[..stack_len]);
                stack_len = 0;
            }
        }
    }

    if stack_len > 0 {
        let _ = prod.push_slice(&stack_buf[..stack_len]);
    }
}

fn build_typed_input_stream(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    channels: usize,
    mut prod: HeapProd<f32>,
    mut err_prod: HeapProd<cpal::Error>,
) -> Result<cpal::Stream, VoiceError> {
    let err_fn = move |err: cpal::Error| {
        // Real-time error callback: lock-free SPSC push only (no mutex, no alloc, no logging).
        let _ = err_prod.try_push(err);
    };

    let stream = match format {
        SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _| push_downmixed_rt(data, channels, &mut prod),
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            config,
            move |data: &[i16], _| push_downmixed_rt(data, channels, &mut prod),
            err_fn,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            config,
            move |data: &[u16], _| push_downmixed_rt(data, channels, &mut prod),
            err_fn,
            None,
        ),
        SampleFormat::I32 => device.build_input_stream(
            config,
            move |data: &[i32], _| push_downmixed_rt(data, channels, &mut prod),
            err_fn,
            None,
        ),
        SampleFormat::U32 => device.build_input_stream(
            config,
            move |data: &[u32], _| push_downmixed_rt(data, channels, &mut prod),
            err_fn,
            None,
        ),
        SampleFormat::F64 => device.build_input_stream(
            config,
            move |data: &[f64], _| push_downmixed_rt(data, channels, &mut prod),
            err_fn,
            None,
        ),
        SampleFormat::I8 => device.build_input_stream(
            config,
            move |data: &[i8], _| push_downmixed_rt(data, channels, &mut prod),
            err_fn,
            None,
        ),
        SampleFormat::U8 => device.build_input_stream(
            config,
            move |data: &[u8], _| push_downmixed_rt(data, channels, &mut prod),
            err_fn,
            None,
        ),
        other => {
            return Err(VoiceError::AudioStream(format!(
                "unsupported input sample format: {other:?}"
            )));
        }
    };

    stream.map_err(|e| {
        VoiceError::AudioStream(format!(
            "build_input_stream failed [{:?}]: {e} ({e:?})",
            e.kind()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48khz_stereo_sine_to_16khz_mono_without_nan_or_inf()
    -> Result<(), Box<dyn std::error::Error>> {
        let in_rate = 48_000u32;
        let channels = 2u16;
        let duration_secs = 1usize;
        let in_frames = in_rate as usize * duration_secs;

        // Generate 1 second of 48 kHz stereo 440 Hz sine wave.
        let mut stereo_in = Vec::with_capacity(in_frames * usize::from(channels));
        for i in 0..in_frames {
            let t = i as f32 / in_rate as f32;
            let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.75;
            stereo_in.push(s); // L
            stereo_in.push(s); // R
        }

        let mut resampler = MonoResampler::new(in_rate, channels)?;
        let mut out_16k = Vec::new();

        // Feed in realistic irregular audio callback chunk sizes (e.g. 480 frames = 10 ms).
        let chunk_samples = 480 * usize::from(channels);
        for chunk in stereo_in.chunks(chunk_samples) {
            resampler.push_interleaved(chunk, &mut out_16k)?;
        }
        resampler.flush(&mut out_16k)?;

        // Expected length is ~16_000 samples (allow small FFT boundary tolerance).
        let expected = TARGET_SAMPLE_RATE as usize * duration_secs;
        let diff = out_16k.len().abs_diff(expected);
        assert!(
            diff <= 256,
            "expected ~{expected} samples at 16 kHz, got {} (diff {diff})",
            out_16k.len()
        );

        // Verify zero NaN / Inf values and reasonable signal energy.
        assert!(
            out_16k.iter().all(|s| s.is_finite()),
            "resampled output contained NaN or Inf"
        );
        let peak = out_16k
            .iter()
            .fold(0.0f32, |acc, &s| acc.max(s.abs()));
        assert!(
            peak > 0.6 && peak <= 0.85,
            "unexpected sine peak amplitude after resampling: {peak}"
        );

        Ok(())
    }

    #[test]
    fn passthrough_16khz_mono_preserves_length_and_sanitizes()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut resampler = MonoResampler::new(16_000, 1)?;
        let mut out = Vec::new();
        resampler.push_interleaved(&[0.25, -0.5, f32::NAN, 0.75], &mut out)?;
        resampler.flush(&mut out)?;
        assert_eq!(out, vec![0.25, -0.5, 0.0, 0.75]);
        Ok(())
    }

    #[test]
    fn classifies_transient_vs_fatal_cpal_stream_errors() {
        assert!(!AudioCapture::is_fatal_stream_error(&cpal::Error::new(
            ErrorKind::Xrun
        )));
        assert!(!AudioCapture::is_fatal_stream_error(&cpal::Error::new(
            ErrorKind::RealtimeDenied
        )));
        assert!(!AudioCapture::is_fatal_stream_error(&cpal::Error::new(
            ErrorKind::DeviceChanged
        )));
        assert!(AudioCapture::is_fatal_stream_error(&cpal::Error::new(
            ErrorKind::DeviceNotAvailable
        )));
        assert!(AudioCapture::is_fatal_stream_error(&cpal::Error::new(
            ErrorKind::StreamInvalidated
        )));
        assert!(AudioCapture::is_fatal_stream_error(&cpal::Error::new(
            ErrorKind::BackendError
        )));

        assert!(AudioCapture::is_recoverable_stream_error(&cpal::Error::new(
            ErrorKind::StreamInvalidated
        )));
        assert!(AudioCapture::is_recoverable_stream_error(&cpal::Error::new(
            ErrorKind::DeviceNotAvailable
        )));
        assert!(!AudioCapture::is_recoverable_stream_error(&cpal::Error::new(
            ErrorKind::BackendError
        )));
        assert!(!AudioCapture::is_recoverable_stream_error(&cpal::Error::new(
            ErrorKind::Xrun
        )));
        assert!(!AudioCapture::is_recoverable_stream_error(&cpal::Error::new(
            ErrorKind::RealtimeDenied
        )));
        assert!(!AudioCapture::is_recoverable_stream_error(&cpal::Error::new(
            ErrorKind::DeviceChanged
        )));
    }

    #[test]
    fn streaming_48khz_10ms_chunks_produces_continuous_16khz_sine_without_clicks()
    -> Result<(), Box<dyn std::error::Error>> {
        let in_rate = 48_000u32;
        let freq = 440.0f32;
        let total_frames = in_rate as usize * 3; // 3 seconds
        let mono_48k: Vec<f32> = (0..total_frames)
            .map(|i| (2.0 * std::f32::consts::PI * freq * (i as f32) / (in_rate as f32)).sin() * 0.5)
            .collect();

        let mut resampler = MonoResampler::new(in_rate, 2)?;
        let mut out_16k = Vec::with_capacity(48_000);
        // Feed in 480-sample (10 ms) streaming chunks just like AudioCapture::drain_16k.
        for chunk in mono_48k.chunks(480) {
            resampler.push_mono(chunk, &mut out_16k)?;
        }
        resampler.flush(&mut out_16k)?;

        // Check steady-state middle (0.2s..2.8s) for any discontinuity/click:
        // Maximum theoretical sample-to-sample step for 0.5*sin(2*pi*440*t) at 16 kHz is
        // 0.5 * 2*pi*440/16000 ≈ 0.0864.
        let steady = &out_16k[3_200..out_16k.len().saturating_sub(3_200)];
        let max_step = steady
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_step < 0.11,
            "detected resampler click/discontinuity in 48kHz->16kHz stream: max_step={max_step}"
        );
        Ok(())
    }
}
