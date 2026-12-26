#![forbid(unsafe_code)]

//! Live on-demand microphone loopback (monitoring) and real-time RMS level meter
//! built on `cpal` + lock-free `ringbuf`.
//!
//! Zero idle load contract:
//! - Both `input_stream` and `output_stream` live on a dedicated OS thread spawned ONLY
//!   when the user starts a microphone test.
//! - Audio callbacks perform ZERO allocations, ZERO mutex locks, ZERO file I/O, and ZERO logging.
//! - Calling [`MicLoopbackSession::stop`] (or dropping the handle) immediately drops both
//!   `cpal::Stream`s, releasing the microphone and returning CPU usage to 0%.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

/// Target RMS level update cadence (~18 Hz) with dirty-check.
const LEVEL_POLL_INTERVAL: Duration = Duration::from_millis(55);
/// Ring-buffer horizon in milliseconds.
const RINGBUF_MS: usize = 180;
/// Pre-fill watermark in milliseconds before output begins draining (prevents startup crackle).
const PREFILL_MS: usize = 45;
/// Minimum level delta required before forwarding a UI update.
const LEVEL_DIRTY_EPSILON: f32 = 0.015;
/// Input silence/stall threshold (ms) after which reported RMS resets to `0.0`.
const INPUT_STALL_RESET_MS: u64 = 400;
/// Prolonged input stall threshold (ms) after which loopback stops cleanly with an explanation.
const INPUT_STALL_ABORT_MS: u64 = 1_200;

const ERR_NONE: u8 = 0;
const ERR_DEVICE_INVALIDATED: u8 = 1;
const ERR_STREAM_GENERIC: u8 = 2;

const BT_CONFLICT_MSG: &str =
    "Cihaz akışı kesildi — Bluetooth kulaklıkta A2DP çıkış + HFP mikrofon aynı anda çakışabilir.";

/// Active live microphone loopback session. Dropping this handle immediately stops
/// both capture and playback streams and releases the microphone.
pub struct MicLoopbackSession {
    stop_flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MicLoopbackSession {
    /// Starts live loopback from the current default input device to the current default
    /// output device, invoking `on_level` at ~18 Hz with smoothed RMS levels (`0.0..=1.0`)
    /// and `on_stopped` if the stream stalls or disconnects unexpectedly.
    pub fn start<F, G>(on_level: F, on_stopped: G) -> Result<Self, String>
    where
        F: Fn(f32) + Send + 'static,
        G: Fn(Option<String>) + Send + 'static,
    {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop_flag);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

        let handle = thread::Builder::new()
            .name("veil-mic-loopback".to_owned())
            .spawn(move || {
                run_loopback_thread(thread_stop, ready_tx, on_level, on_stopped);
            })
            .map_err(|err| format!("Mikrofon test thread'i başlatılamadı: {err}"))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop_flag,
                thread: Some(handle),
            }),
            Ok(Err(msg)) => {
                let _ = handle.join();
                Err(msg)
            }
            Err(_) => {
                let _ = handle.join();
                Err("Mikrofon testi başlatılamadı.".to_owned())
            }
        }
    }

    /// Stops capture & playback streams immediately and joins the worker thread.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MicLoopbackSession {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Computes scaled perceptual RMS level (`0.0..=1.0`) for a mono `f32` audio block.
pub fn compute_block_rms_level(mono_samples: &[f32]) -> f32 {
    if mono_samples.is_empty() {
        return 0.0;
    }
    let mut sum_sq: f64 = 0.0;
    for &s in mono_samples {
        if s.is_finite() {
            let v = f64::from(s);
            sum_sq += v * v;
        }
    }
    let rms = (sum_sq / mono_samples.len() as f64).sqrt() as f32;
    if rms.is_finite() {
        (rms * 4.5).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Downmixes interleaved multi-channel input into mono `f32` samples and pushes into `prod`,
/// returning the block's scaled RMS level (`0.0..=1.0`).
fn push_interleaved_mono<T>(data: &[T], channels: usize, prod: &mut HeapProd<f32>) -> f32
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ch = channels.max(1);
    let frames = data.len() / ch;
    if frames == 0 {
        return 0.0;
    }
    let mut sum_sq: f64 = 0.0;
    let inv_ch = 1.0_f32 / (ch as f32);
    for frame in 0..frames {
        let base = frame * ch;
        let mut acc = 0.0_f32;
        for c in 0..ch {
            let s = f32::from_sample(data[base + c]);
            if s.is_finite() {
                acc += s;
            }
        }
        let mono = (acc * inv_ch).clamp(-1.0, 1.0);
        sum_sq += f64::from(mono) * f64::from(mono);
        let _ = prod.try_push(mono);
    }
    let rms = (sum_sq / frames as f64).sqrt() as f32;
    if rms.is_finite() {
        (rms * 4.5).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Stateful real-time linear resampler with pre-fill gating, continuous inter-block `phase`,
/// and clean fade-to-zero underrun handling (never repeats stale samples).
struct LinearStreamReader {
    ratio: f64,
    phase: f64,
    prev: f32,
    curr: f32,
    primed: bool,
    prefill_samples: usize,
    last_out: f32,
    underrun_fade: f32,
}

impl LinearStreamReader {
    fn new(in_rate: u32, out_rate: u32, prefill_samples: usize) -> Self {
        let ratio = if in_rate == 0 || out_rate == 0 {
            1.0
        } else {
            f64::from(in_rate) / f64::from(out_rate)
        };
        Self {
            ratio,
            phase: 0.0,
            prev: 0.0,
            curr: 0.0,
            primed: false,
            prefill_samples: prefill_samples.max(2),
            last_out: 0.0,
            underrun_fade: 0.0,
        }
    }

    fn emit_underrun_fade(&mut self) -> f32 {
        if self.underrun_fade <= 0.0 {
            self.last_out = 0.0;
            return 0.0;
        }
        // Short ~32-sample linear fade to 0.0 eliminates underrun clicks without repeating audio.
        self.underrun_fade = (self.underrun_fade - (1.0 / 32.0)).max(0.0);
        let faded = self.last_out * self.underrun_fade;
        if self.underrun_fade == 0.0 {
            self.last_out = 0.0;
        }
        faded
    }

    fn next_sample(&mut self, cons: &mut HeapCons<f32>) -> f32 {
        // Gate output with silence until the ring buffer has accumulated ~45ms of audio.
        if !self.primed {
            if cons.occupied_len() < self.prefill_samples {
                return self.emit_underrun_fade();
            }
            if (self.ratio - 1.0).abs() < 1e-6 {
                self.primed = true;
            } else {
                let Some(first) = cons.try_pop() else {
                    return self.emit_underrun_fade();
                };
                let Some(second) = cons.try_pop() else {
                    return self.emit_underrun_fade();
                };
                self.prev = first;
                self.curr = second;
                self.phase = 0.0;
                self.primed = true;
            }
        }

        if (self.ratio - 1.0).abs() < 1e-6 {
            if let Some(sample) = cons.try_pop() {
                let clamped = sample.clamp(-1.0, 1.0);
                self.last_out = clamped;
                self.underrun_fade = 1.0;
                return clamped;
            }
            // Underrun: re-arm pre-fill and fade cleanly to 0.0.
            self.primed = false;
            return self.emit_underrun_fade();
        }

        let out = (self.prev + (self.curr - self.prev) * (self.phase as f32)).clamp(-1.0, 1.0);
        self.last_out = out;
        self.underrun_fade = 1.0;

        self.phase += self.ratio;
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            self.prev = self.curr;
            if let Some(next) = cons.try_pop() {
                self.curr = next;
            } else {
                // Underrun: do not repeat stale samples; re-arm pre-fill and fade to silence.
                self.primed = false;
                self.phase = 0.0;
                self.prev = 0.0;
                self.curr = 0.0;
                break;
            }
        }
        out
    }
}

fn fill_interleaved_output<T>(
    out: &mut [T],
    channels: usize,
    cons: &mut HeapCons<f32>,
    reader: &mut LinearStreamReader,
    max_queued_samples: usize,
) where
    T: SizedSample + FromSample<f32>,
{
    // If producer drifted ahead of consumer, trim excess latency while staying above pre-fill.
    let occ = cons.occupied_len();
    if occ > max_queued_samples {
        let target = reader.prefill_samples.max(max_queued_samples / 2);
        if occ > target {
            let _ = cons.skip(occ - target);
        }
    }

    let ch = channels.max(1);
    let frames = out.len() / ch;
    for frame in 0..frames {
        let sample = reader.next_sample(cons);
        let converted = T::from_sample(sample);
        let base = frame * ch;
        for c in 0..ch {
            out[base + c] = converted;
        }
    }
}

fn update_atomic_peak(slot: &AtomicU32, level: f32) {
    let mut cur_bits = slot.load(Ordering::Relaxed);
    loop {
        let cur = f32::from_bits(cur_bits);
        if level <= cur {
            break;
        }
        match slot.compare_exchange_weak(
            cur_bits,
            level.to_bits(),
            Ordering::Release,
            Ordering::Relaxed,
        ) {
            Ok(_) => break,
            Err(next_bits) => cur_bits = next_bits,
        }
    }
}

fn record_cpal_error(slot: &AtomicU8, err: &cpal::Error) {
    let code = if matches!(err.kind(), ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated) {
        ERR_DEVICE_INVALIDATED
    } else {
        ERR_STREAM_GENERIC
    };
    let _ = slot.compare_exchange(ERR_NONE, code, Ordering::Release, Ordering::Relaxed);
}

fn run_loopback_thread<F, G>(
    stop_flag: Arc<AtomicBool>,
    ready_tx: mpsc::SyncSender<Result<(), String>>,
    on_level: F,
    on_stopped: G,
) where
    F: Fn(f32) + Send + 'static,
    G: Fn(Option<String>) + Send + 'static,
{
    let host = cpal::default_host();
    let Some(in_dev) = host.default_input_device() else {
        let _ = ready_tx.send(Err("Aktif mikrofon bulunamadı.".to_owned()));
        return;
    };
    let Some(out_dev) = host.default_output_device() else {
        let _ = ready_tx.send(Err("Aktif hoparlör bulunamadı.".to_owned()));
        return;
    };

    let in_supported = match in_dev.default_input_config() {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = ready_tx.send(Err(format!("Mikrofon yapılandırılamadı: {err}")));
            return;
        }
    };
    let out_supported = match out_dev.default_output_config() {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = ready_tx.send(Err(format!("Hoparlör yapılandırılamadı: {err}")));
            return;
        }
    };

    let in_format = in_supported.sample_format();
    let out_format = out_supported.sample_format();
    let in_rate = in_supported.sample_rate();
    let out_rate = out_supported.sample_rate();
    let in_channels = usize::from(in_supported.channels());
    let out_channels = usize::from(out_supported.channels());

    let in_config = StreamConfig {
        channels: in_supported.channels(),
        sample_rate: in_rate,
        buffer_size: BufferSize::Default,
    };
    let out_config = StreamConfig {
        channels: out_supported.channels(),
        sample_rate: out_rate,
        buffer_size: BufferSize::Default,
    };

    let in_rate_usize = usize::try_from(in_rate).unwrap_or(48_000);
    let prefill_samples = ((in_rate_usize * PREFILL_MS) / 1000).max(512);
    let rb_cap = ((in_rate_usize * RINGBUF_MS) / 1000).max(prefill_samples * 3);
    let max_queued = (rb_cap * 3) / 4;
    let rb = HeapRb::<f32>::new(rb_cap);
    let (mut prod, mut cons) = rb.split();

    let session_start = Instant::now();
    let last_input_ms = Arc::new(AtomicU64::new(0));
    let in_ts = Arc::clone(&last_input_ms);
    let level_bits = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
    let in_level = Arc::clone(&level_bits);
    let stream_err_code = Arc::new(AtomicU8::new(ERR_NONE));
    let in_err = Arc::clone(&stream_err_code);
    let out_err = Arc::clone(&stream_err_code);

    let input_stream = match in_format {
        SampleFormat::F32 => in_dev.build_input_stream(
            in_config,
            move |data: &[f32], _| {
                let now_ms = u64::try_from(session_start.elapsed().as_millis()).unwrap_or(u64::MAX);
                in_ts.store(now_ms, Ordering::Release);
                let lvl = push_interleaved_mono(data, in_channels, &mut prod);
                update_atomic_peak(&in_level, lvl);
            },
            move |err| record_cpal_error(&in_err, &err),
            None,
        ),
        SampleFormat::I16 => in_dev.build_input_stream(
            in_config,
            move |data: &[i16], _| {
                let now_ms = u64::try_from(session_start.elapsed().as_millis()).unwrap_or(u64::MAX);
                in_ts.store(now_ms, Ordering::Release);
                let lvl = push_interleaved_mono(data, in_channels, &mut prod);
                update_atomic_peak(&in_level, lvl);
            },
            move |err| record_cpal_error(&in_err, &err),
            None,
        ),
        SampleFormat::U16 => in_dev.build_input_stream(
            in_config,
            move |data: &[u16], _| {
                let now_ms = u64::try_from(session_start.elapsed().as_millis()).unwrap_or(u64::MAX);
                in_ts.store(now_ms, Ordering::Release);
                let lvl = push_interleaved_mono(data, in_channels, &mut prod);
                update_atomic_peak(&in_level, lvl);
            },
            move |err| record_cpal_error(&in_err, &err),
            None,
        ),
        other => {
            let _ = ready_tx.send(Err(format!("Desteklenmeyen mikrofon formatı: {other:?}")));
            return;
        }
    };

    let input_stream = match input_stream {
        Ok(s) => s,
        Err(err) => {
            let _ = ready_tx.send(Err(format!("Mikrofon akışı açılamadı: {err}")));
            return;
        }
    };

    let mut reader = LinearStreamReader::new(in_rate, out_rate, prefill_samples);
    let output_stream = match out_format {
        SampleFormat::F32 => out_dev.build_output_stream(
            out_config,
            move |out: &mut [f32], _| {
                fill_interleaved_output(out, out_channels, &mut cons, &mut reader, max_queued);
            },
            move |err| record_cpal_error(&out_err, &err),
            None,
        ),
        SampleFormat::I16 => out_dev.build_output_stream(
            out_config,
            move |out: &mut [i16], _| {
                fill_interleaved_output(out, out_channels, &mut cons, &mut reader, max_queued);
            },
            move |err| record_cpal_error(&out_err, &err),
            None,
        ),
        SampleFormat::U16 => out_dev.build_output_stream(
            out_config,
            move |out: &mut [u16], _| {
                fill_interleaved_output(out, out_channels, &mut cons, &mut reader, max_queued);
            },
            move |err| record_cpal_error(&out_err, &err),
            None,
        ),
        other => {
            let _ = ready_tx.send(Err(format!("Desteklenmeyen hoparlör formatı: {other:?}")));
            return;
        }
    };

    let output_stream = match output_stream {
        Ok(s) => s,
        Err(err) => {
            drop(input_stream);
            let _ = ready_tx.send(Err(format!("Hoparlör akışı açılamadı: {err}")));
            return;
        }
    };

    if let Err(err) = output_stream.play() {
        drop(output_stream);
        drop(input_stream);
        let _ = ready_tx.send(Err(format!("Hoparlör başlatılamadı: {err}")));
        return;
    }
    if let Err(err) = input_stream.play() {
        drop(output_stream);
        drop(input_stream);
        let _ = ready_tx.send(Err(format!("Mikrofon başlatılamadı: {err}")));
        return;
    }

    let _ = ready_tx.send(Ok(()));

    let mut smoothed: f32 = 0.0;
    let mut last_sent: f32 = -1.0;
    let mut abort_reason: Option<String> = None;

    while !stop_flag.load(Ordering::Acquire) {
        let err_code = stream_err_code.load(Ordering::Acquire);
        if err_code != ERR_NONE {
            abort_reason = Some(BT_CONFLICT_MSG.to_owned());
            break;
        }

        let now_ms = u64::try_from(session_start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let last_in = last_input_ms.load(Ordering::Acquire);
        let stall_ms = now_ms.saturating_sub(last_in);

        if stall_ms >= INPUT_STALL_ABORT_MS {
            abort_reason = Some(BT_CONFLICT_MSG.to_owned());
            break;
        }

        if stall_ms >= INPUT_STALL_RESET_MS {
            smoothed = 0.0;
            if last_sent != 0.0 {
                last_sent = 0.0;
                on_level(0.0);
            }
            thread::sleep(LEVEL_POLL_INTERVAL);
            continue;
        }

        let raw_bits = level_bits.swap(0.0_f32.to_bits(), Ordering::AcqRel);
        let raw = f32::from_bits(raw_bits);
        smoothed = if raw > smoothed {
            raw
        } else {
            smoothed * 0.68 + raw * 0.32
        };
        let next = if smoothed < 0.01 { 0.0 } else { smoothed };
        if (next - last_sent).abs() >= LEVEL_DIRTY_EPSILON || (next == 0.0 && last_sent != 0.0) {
            last_sent = next;
            on_level(next);
        }
        thread::sleep(LEVEL_POLL_INTERVAL);
    }

    // Deterministically drop both streams before notifying UI so WASAPI releases mic & speaker.
    drop(input_stream);
    drop(output_stream);

    if !stop_flag.load(Ordering::Acquire) {
        if last_sent != 0.0 {
            on_level(0.0);
        }
        on_stopped(abort_reason);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_level_scales_and_clamps_cleanly() {
        assert_eq!(compute_block_rms_level(&[]), 0.0);
        assert_eq!(compute_block_rms_level(&[0.0; 64]), 0.0);
        let mid = compute_block_rms_level(&[0.1; 64]);
        assert!(mid > 0.4 && mid < 0.5);
        assert_eq!(compute_block_rms_level(&[1.0; 64]), 1.0);
        assert_eq!(compute_block_rms_level(&[f32::NAN, f32::INFINITY]), 0.0);
    }

    #[test]
    fn prefill_outputs_silence_until_watermark_and_preserves_phase_across_blocks() {
        let rb = HeapRb::<f32>::new(1024);
        let (mut prod, mut cons) = rb.split();
        let prefill = 64;
        let mut reader = LinearStreamReader::new(48_000, 44_100, prefill);

        // Push fewer than `prefill` samples -> output must stay strictly silent (0.0).
        for _ in 0..32 {
            let _ = prod.try_push(0.5);
        }
        let mut silent_out = [1.0_f32; 32];
        fill_interleaved_output(&mut silent_out, 2, &mut cons, &mut reader, 768);
        assert!(silent_out.iter().all(|&v| v == 0.0));

        // Top up past prefill -> output becomes primed and preserves phase across two blocks.
        for i in 0..256 {
            let s = (i as f32 / 256.0) * 0.8;
            let _ = prod.try_push(s);
        }
        let mut block1 = [0.0_f32; 64];
        let mut block2 = [0.0_f32; 64];
        fill_interleaved_output(&mut block1, 2, &mut cons, &mut reader, 768);
        let phase_after_block1 = reader.phase;
        assert!(phase_after_block1 > 0.0 && phase_after_block1 < 1.0);
        fill_interleaved_output(&mut block2, 2, &mut cons, &mut reader, 768);

        for pair in block1.as_chunks::<2>().0 {
            assert!((pair[0] - pair[1]).abs() < 1e-6);
        }
        assert!(block1.iter().any(|&v| v > 0.1));
        assert!(block2.iter().all(|v| v.is_finite() && (-1.0..=1.0).contains(v)));
    }

    #[test]
    fn underrun_fades_cleanly_to_zero_without_repeating_stale_samples() {
        let rb = HeapRb::<f32>::new(256);
        let (mut prod, mut cons) = rb.split();
        let mut reader = LinearStreamReader::new(48_000, 48_000, 8);
        for _ in 0..10 {
            let _ = prod.try_push(0.8);
        }
        // Drain 10 samples + 60 underrun samples -> tail must fade smoothly to exact 0.0.
        let mut out = [0.0_f32; 70];
        fill_interleaved_output(&mut out, 1, &mut cons, &mut reader, 200);
        assert!((out[0] - 0.8).abs() < 1e-6);
        assert_eq!(out[69], 0.0);
        assert!(!reader.primed);
    }
}
