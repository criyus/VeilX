use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use veil_core::{IslandEvent, IslandState};
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;
use tracing::{debug, info, trace, warn};
use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SUCCESS};
use windows::Win32::System::Diagnostics::Etw::{
    CloseTrace, ControlTraceW, EnableTraceEx2, OpenTraceW, ProcessTrace, StartTraceW,
    CONTROLTRACE_HANDLE, EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_RECORD,
    EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_LOGFILEW_0, EVENT_TRACE_LOGFILEW_1,
    EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, PROCESSTRACE_HANDLE,
    PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, TRACE_LEVEL_INFORMATION,
    WNODE_FLAG_TRACED_GUID,
};

use crate::error::Win32Error;

/// `Microsoft-Windows-DXGI` ETW provider GUID: `{CA11C036-0102-4A2D-A6AD-F03CFED5D3C9}`.
const DXGI_PROVIDER_GUID: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9);

/// `DXGI Present_Start` ETW event descriptor ID.
const DXGI_PRESENT_START_EVENT_ID: u16 = 42;

/// Unique real-time ETW trace session name for VeilX FPS monitoring.
const ETW_SESSION_NAME: &str = "VeilXFpsTrace";
const SESSION_NAME_BUF_LEN: usize = 64;

/// Invalid handle sentinel returned by `OpenTraceW` (`INVALID_PROCESSTRACE_HANDLE = !0u64`).
const INVALID_TRACE_HANDLE_VALUE: u64 = u64::MAX;

/// Sliding window duration over which frames are counted for FPS calculation.
const FPS_WINDOW: Duration = Duration::from_secs(1);

/// Maximum idle gap without frames before FPS resets to `None`.
const FPS_STALE_TIMEOUT: Duration = Duration::from_secs(2);

/// Interval at which live FPS readings are pushed to the FSM while a game is active.
const FPS_PUBLISH_INTERVAL: Duration = Duration::from_millis(500);

/// Pure, OS-independent 1-second sliding-window frame counter for real ETW `Present_Start` events.
#[derive(Debug, Default)]
pub struct FpsCounter {
    frames: VecDeque<Instant>,
    started_at: Option<Instant>,
    last_frame_at: Option<Instant>,
}

impl FpsCounter {
    /// Creates an empty frame counter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears all recorded frame timestamps (e.g. when switching games or leaving `GameStrip`).
    pub fn reset(&mut self) {
        self.frames.clear();
        self.started_at = None;
        self.last_frame_at = None;
    }

    /// Records a single `DXGI Present_Start` frame timestamp and evicts samples older than 1s.
    pub fn record_frame_at(&mut self, now: Instant) {
        if self.started_at.is_none() {
            self.started_at = Some(now);
        }
        self.last_frame_at = Some(now);
        self.frames.push_back(now);
        self.evict_expired(now);
    }

    /// Computes the current FPS over the trailing 1-second window.
    ///
    /// Returns `None` if no frame has been observed within the last 2 seconds.
    pub fn compute_fps_at(&mut self, now: Instant) -> Option<u16> {
        let last = self.last_frame_at?;
        if now.saturating_duration_since(last) >= FPS_STALE_TIMEOUT {
            self.reset();
            return None;
        }

        self.evict_expired(now);
        if self.frames.is_empty() {
            return Some(0);
        }

        let started = self.started_at.unwrap_or(last);
        let elapsed = now.saturating_duration_since(started);
        let raw_fps = if elapsed < FPS_WINDOW && elapsed >= Duration::from_millis(100) {
            ((self.frames.len() as f64) / elapsed.as_secs_f64()).round()
        } else {
            self.frames.len() as f64
        };

        let clamped = raw_fps.clamp(0.0, f64::from(u16::MAX)) as u16;
        Some(clamped)
    }

    fn evict_expired(&mut self, now: Instant) {
        while let Some(&front) = self.frames.front() {
            if now.saturating_duration_since(front) > FPS_WINDOW {
                self.frames.pop_front();
            } else {
                break;
            }
        }
    }
}

/// Properly aligned `#[repr(C)]` buffer combining `EVENT_TRACE_PROPERTIES` with the trailing
/// UTF-16 session name required by `StartTraceW` and `ControlTraceW`.
#[repr(C)]
struct TracePropertiesBuffer {
    props: EVENT_TRACE_PROPERTIES,
    session_name: [u16; SESSION_NAME_BUF_LEN],
}

impl TracePropertiesBuffer {
    fn new_realtime() -> Self {
        let mut buf = Self {
            props: EVENT_TRACE_PROPERTIES::default(),
            session_name: [0u16; SESSION_NAME_BUF_LEN],
        };

        let encoded: Vec<u16> = ETW_SESSION_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let copy_len = encoded.len().min(SESSION_NAME_BUF_LEN.saturating_sub(1));
        buf.session_name[..copy_len].copy_from_slice(&encoded[..copy_len]);
        buf.session_name[copy_len] = 0;

        buf.props.Wnode.BufferSize = u32::try_from(size_of::<Self>()).unwrap_or(0);
        buf.props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        buf.props.Wnode.ClientContext = 1; // QueryPerformanceCounter timestamps
        buf.props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        buf.props.LoggerNameOffset =
            u32::try_from(offset_of!(Self, session_name)).unwrap_or(0);
        buf
    }

    fn session_name_pcwstr(&self) -> PCWSTR {
        PCWSTR(self.session_name.as_ptr())
    }
}

struct EtwCallbackState {
    target_pid: AtomicU32,
    counter: Mutex<FpsCounter>,
}

fn lock_counter(counter: &Mutex<FpsCounter>) -> std::sync::MutexGuard<'_, FpsCounter> {
    match counter.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

// SAFETY: ETW invokes this callback synchronously on the `ProcessTrace` consumer thread with
// a valid pointer to `EVENT_RECORD` whose `UserContext` equals the `Arc<EtwCallbackState>`
// pointer stored in `EVENT_TRACE_LOGFILEW::Context`. `EtwFpsSession::drop` guarantees
// `ControlTraceW(STOP)`, consumer thread join, and `CloseTrace` all complete before the
// `Arc<EtwCallbackState>` is dropped.
unsafe extern "system" fn etw_event_record_callback(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }

    // SAFETY: `record` was checked non-null and is owned by ETW for the duration of the callback.
    let rec = unsafe { &*record };
    if rec.UserContext.is_null() {
        return;
    }

    if rec.EventHeader.EventDescriptor.Id != DXGI_PRESENT_START_EVENT_ID {
        return;
    }

    if rec.EventHeader.ProviderId != DXGI_PROVIDER_GUID {
        return;
    }

    let state_ptr = rec.UserContext.cast::<EtwCallbackState>();
    // SAFETY: `state_ptr` points to the live `Arc<EtwCallbackState>` pinned by `EtwFpsSession`.
    let state = unsafe { &*state_ptr };
    let target_pid = state.target_pid.load(Ordering::Relaxed);
    if target_pid != 0 && rec.EventHeader.ProcessId == target_pid {
        lock_counter(&state.counter).record_frame_at(Instant::now());
    }
}

/// Active RAII ETW real-time session + consumer thread for DXGI Present_Start events.
struct EtwFpsSession {
    session_handle: CONTROLTRACE_HANDLE,
    trace_handle: PROCESSTRACE_HANDLE,
    consumer_thread: Option<JoinHandle<()>>,
    cb_state: Arc<EtwCallbackState>,
}

impl EtwFpsSession {
    fn start(target_pid: u32) -> Option<Self> {
        // Silently stop any orphaned session left over from a prior abnormal termination.
        stop_etw_session_by_name(CONTROLTRACE_HANDLE { Value: 0 });

        let mut props_buf = TracePropertiesBuffer::new_realtime();
        let mut session_handle = CONTROLTRACE_HANDLE { Value: 0 };

        // SAFETY: `props_buf` is a properly aligned `#[repr(C)]` `EVENT_TRACE_PROPERTIES`
        // buffer with valid `BufferSize`, `LoggerNameOffset`, and null-terminated UTF-16 name.
        let start_status = unsafe {
            StartTraceW(
                &mut session_handle,
                props_buf.session_name_pcwstr(),
                &mut props_buf.props,
            )
        };

        if start_status == ERROR_ACCESS_DENIED {
            warn!(
                session = ETW_SESSION_NAME,
                "ETW StartTraceW denied (ERROR_ACCESS_DENIED); real-time DXGI FPS requires membership in 'Performance Log Users' group or elevated privileges"
            );
            return None;
        }
        if start_status != ERROR_SUCCESS {
            warn!(
                code = start_status.0,
                session = ETW_SESSION_NAME,
                "ETW StartTraceW failed; real-time FPS disabled for this game session"
            );
            return None;
        }

        // SAFETY: `session_handle` is a valid live ETW session handle returned by `StartTraceW`.
        let enable_status = unsafe {
            EnableTraceEx2(
                session_handle,
                &DXGI_PROVIDER_GUID,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                TRACE_LEVEL_INFORMATION as u8,
                0,
                0,
                0,
                None,
            )
        };
        if enable_status != ERROR_SUCCESS {
            warn!(
                code = enable_status.0,
                "ETW EnableTraceEx2(Microsoft-Windows-DXGI) failed; stopping trace session"
            );
            stop_etw_session_by_name(session_handle);
            return None;
        }

        let cb_state = Arc::new(EtwCallbackState {
            target_pid: AtomicU32::new(target_pid),
            counter: Mutex::new(FpsCounter::new()),
        });

        let mut session_name_utf16: Vec<u16> = ETW_SESSION_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let mut logfile = EVENT_TRACE_LOGFILEW {
            LoggerName: PWSTR(session_name_utf16.as_mut_ptr()),
            Anonymous1: EVENT_TRACE_LOGFILEW_0 {
                ProcessTraceMode: PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD,
            },
            Anonymous2: EVENT_TRACE_LOGFILEW_1 {
                EventRecordCallback: Some(etw_event_record_callback),
            },
            Context: Arc::as_ptr(&cb_state).cast::<c_void>().cast_mut(),
            ..Default::default()
        };

        // SAFETY: `logfile` references our valid null-terminated UTF-16 session name and
        // `cb_state` pointer which remains live for the entire lifetime of the returned handle.
        let trace_handle = unsafe { OpenTraceW(&mut logfile) };
        if trace_handle.Value == INVALID_TRACE_HANDLE_VALUE {
            warn!("ETW OpenTraceW failed; stopping DXGI FPS trace session");
            stop_etw_session_by_name(session_handle);
            return None;
        }

        let trace_val = trace_handle.Value;
        let consumer_thread = match thread::Builder::new()
            .name("island-fps-consumer".to_owned())
            .spawn(move || {
                let handles = [PROCESSTRACE_HANDLE { Value: trace_val }];
                // SAFETY: `handles[0]` is a valid real-time consumer handle opened via `OpenTraceW`.
                // `ProcessTrace` blocks until `ControlTraceW(..., EVENT_TRACE_CONTROL_STOP)` stops the session.
                let status = unsafe { ProcessTrace(&handles, None, None) };
                debug!(code = status.0, "ETW ProcessTrace consumer thread exited");
            }) {
            Ok(handle) => handle,
            Err(err) => {
                warn!(error = %err, "failed to spawn ETW ProcessTrace consumer thread");
                stop_etw_session_by_name(session_handle);
                // SAFETY: `trace_handle` was opened via `OpenTraceW` and never handed to `ProcessTrace`.
                let _ = unsafe { CloseTrace(trace_handle) };
                return None;
            }
        };

        info!(
            pid = target_pid,
            session = ETW_SESSION_NAME,
            "started Microsoft-Windows-DXGI ETW FPS session"
        );

        Some(Self {
            session_handle,
            trace_handle,
            consumer_thread: Some(consumer_thread),
            cb_state,
        })
    }

    fn set_target_pid(&self, pid: u32) {
        let prev = self.cb_state.target_pid.swap(pid, Ordering::AcqRel);
        if prev != pid {
            lock_counter(&self.cb_state.counter).reset();
        }
    }

    fn sample_fps(&self) -> Option<u16> {
        lock_counter(&self.cb_state.counter).compute_fps_at(Instant::now())
    }
}

impl Drop for EtwFpsSession {
    fn drop(&mut self) {
        // 1. Stop the ETW session so `ProcessTrace` on the consumer thread returns immediately.
        stop_etw_session_by_name(self.session_handle);

        // 2. Join the consumer thread BEFORE closing/freeing `cb_state` so no callback can run.
        if let Some(handle) = self.consumer_thread.take() {
            if let Err(err) = handle.join() {
                warn!(?err, "ETW FPS consumer thread panicked during shutdown");
            }
        }

        // 3. Close the trace consumer handle.
        if self.trace_handle.Value != INVALID_TRACE_HANDLE_VALUE {
            // SAFETY: `self.trace_handle` is a valid consumer handle whose `ProcessTrace` loop has exited.
            let status = unsafe { CloseTrace(self.trace_handle) };
            trace!(code = status.0, "ETW CloseTrace completed");
            self.trace_handle.Value = INVALID_TRACE_HANDLE_VALUE;
        }

        debug!(session = ETW_SESSION_NAME, "stopped DXGI ETW FPS session");
    }
}

fn stop_etw_session_by_name(session_handle: CONTROLTRACE_HANDLE) {
    let mut stop_buf = TracePropertiesBuffer::new_realtime();
    // SAFETY: `stop_buf` is a properly aligned `EVENT_TRACE_PROPERTIES` buffer with a valid
    // null-terminated UTF-16 session name; `ControlTraceW(..., EVENT_TRACE_CONTROL_STOP)` stops
    // any active trace matching `session_handle` or `ETW_SESSION_NAME`.
    let status = unsafe {
        ControlTraceW(
            session_handle,
            stop_buf.session_name_pcwstr(),
            &mut stop_buf.props,
            EVENT_TRACE_CONTROL_STOP,
        )
    };
    trace!(code = status.0, session = ETW_SESSION_NAME, "ETW ControlTraceW(STOP)");
}

/// RAII supervisor managing the on-demand Windows ETW (`Microsoft-Windows-DXGI`) FPS reader.
///
/// Strictly zero-idle-cost: never starts an ETW session at app launch. Sleeps passively on
/// `watch` channels until `IslandState::GameStrip` is active with a valid fullscreen game PID,
/// and stops/cleans up the ETW trace immediately upon leaving `GameStrip` or dropping.
pub struct FpsWatcher {
    stop_tx: watch::Sender<bool>,
    handle: Option<JoinHandle<()>>,
}

impl FpsWatcher {
    /// Spawns the zero-idle-cost FPS supervisor thread bound to the current Tokio runtime handle.
    pub fn start(
        state_rx: watch::Receiver<IslandState>,
        game_pid_rx: watch::Receiver<Option<u32>>,
        event_tx: mpsc::Sender<IslandEvent>,
    ) -> Result<Self, Win32Error> {
        let rt_handle = tokio::runtime::Handle::try_current().map_err(|err| {
            Win32Error::ThreadSpawn {
                name: "island-fps-etw",
                source: std::io::Error::other(err.to_string()),
            }
        })?;
        let (stop_tx, stop_rx) = watch::channel(false);

        let handle = thread::Builder::new()
            .name("island-fps-etw".to_owned())
            .spawn(move || {
                rt_handle.block_on(run_fps_supervisor(
                    state_rx,
                    game_pid_rx,
                    stop_rx,
                    event_tx,
                ));
            })
            .map_err(|source| Win32Error::ThreadSpawn {
                name: "island-fps-etw",
                source,
            })?;

        Ok(Self {
            stop_tx,
            handle: Some(handle),
        })
    }

    /// Signals shutdown, stops any active ETW session via `ControlTraceW(STOP)`, and joins.
    pub fn stop(mut self) {
        self.stop_tx.send_replace(true);
        if let Some(handle) = self.handle.take() {
            if let Err(err) = handle.join() {
                warn!(?err, "FPS supervisor thread panicked during shutdown");
            }
        }
    }
}

impl Drop for FpsWatcher {
    fn drop(&mut self) {
        self.stop_tx.send_replace(true);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn desired_target_pid(
    state_rx: &mut watch::Receiver<IslandState>,
    game_pid_rx: &mut watch::Receiver<Option<u32>>,
) -> Option<u32> {
    if matches!(*state_rx.borrow_and_update(), IslandState::GameStrip) {
        (*game_pid_rx.borrow_and_update()).filter(|&pid| pid != 0)
    } else {
        let _ = game_pid_rx.borrow_and_update();
        None
    }
}

async fn run_fps_supervisor(
    mut state_rx: watch::Receiver<IslandState>,
    mut game_pid_rx: watch::Receiver<Option<u32>>,
    mut stop_rx: watch::Receiver<bool>,
    event_tx: mpsc::Sender<IslandEvent>,
) {
    debug!("ETW FPS supervisor started (idle until GameStrip + game PID)");
    let mut last_published_fps: Option<u16> = None;

    loop {
        if *stop_rx.borrow_and_update() {
            break;
        }

        // Wait with 0% CPU and zero ETW session whenever outside GameStrip or without a game PID.
        let mut active_pid = desired_target_pid(&mut state_rx, &mut game_pid_rx);
        while active_pid.is_none() {
            if *stop_rx.borrow_and_update() {
                debug!("ETW FPS supervisor stopping while idle");
                return;
            }
            tokio::select! {
                biased;
                res = stop_rx.changed() => {
                    if res.is_err() || *stop_rx.borrow_and_update() {
                        debug!("ETW FPS supervisor stopping while idle");
                        return;
                    }
                }
                res = state_rx.changed() => {
                    if res.is_err() {
                        return;
                    }
                }
                res = game_pid_rx.changed() => {
                    if res.is_err() {
                        return;
                    }
                }
            }
            active_pid = desired_target_pid(&mut state_rx, &mut game_pid_rx);
        }

        let Some(pid) = active_pid else {
            continue;
        };

        let Some(session) = EtwFpsSession::start(pid) else {
            if last_published_fps.is_some() {
                last_published_fps = None;
                let _ = event_tx.send(IslandEvent::FpsUpdated(None)).await;
            } else {
                let _ = event_tx.send(IslandEvent::FpsUpdated(None)).await;
            }

            // Do not spin-retry StartTraceW while still in the same game session; wait for state/PID change.
            while desired_target_pid(&mut state_rx, &mut game_pid_rx) == Some(pid) {
                if *stop_rx.borrow_and_update() {
                    return;
                }
                tokio::select! {
                    biased;
                    res = stop_rx.changed() => {
                        if res.is_err() || *stop_rx.borrow_and_update() {
                            return;
                        }
                    }
                    res = state_rx.changed() => {
                        if res.is_err() {
                            return;
                        }
                    }
                    res = game_pid_rx.changed() => {
                        if res.is_err() {
                            return;
                        }
                    }
                }
            }
            continue;
        };

        let mut publish_interval = tokio::time::interval(FPS_PUBLISH_INTERVAL);
        publish_interval.set_missed_tick_behavior(MissedTickBehavior::Skip);

        loop {
            if *stop_rx.borrow_and_update() {
                drop(session);
                return;
            }

            match desired_target_pid(&mut state_rx, &mut game_pid_rx) {
                Some(current_pid) => session.set_target_pid(current_pid),
                None => break,
            }

            tokio::select! {
                biased;
                res = stop_rx.changed() => {
                    if res.is_err() || *stop_rx.borrow_and_update() {
                        drop(session);
                        return;
                    }
                }
                res = state_rx.changed() => {
                    if res.is_err() {
                        drop(session);
                        return;
                    }
                }
                res = game_pid_rx.changed() => {
                    if res.is_err() {
                        drop(session);
                        return;
                    }
                }
                _ = publish_interval.tick() => {
                    let fps = session.sample_fps();
                    if fps != last_published_fps {
                        last_published_fps = fps;
                        if event_tx.send(IslandEvent::FpsUpdated(fps)).await.is_err() {
                            drop(session);
                            return;
                        }
                    }
                }
            }
        }

        // Left GameStrip or game exited: drop stops ETW cleanly and clears FPS to None.
        drop(session);
        if last_published_fps.is_some() {
            last_published_fps = None;
            let _ = event_tx.send(IslandEvent::FpsUpdated(None)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_counter_computes_sliding_window_and_expires_after_two_seconds() {
        let mut counter = FpsCounter::new();
        let base = Instant::now();

        assert_eq!(counter.compute_fps_at(base), None);

        // Simulate 60 frames over 1000 ms (one frame every ~16.67 ms).
        for i in 0..60u64 {
            let t = base + Duration::from_micros(i * 16_667);
            counter.record_frame_at(t);
        }
        let at_1s = base + Duration::from_secs(1);
        assert_eq!(counter.compute_fps_at(at_1s), Some(60));

        // 500 ms later with no new frames: roughly half the frames remain in the trailing 1s window.
        let at_1_5s = base + Duration::from_millis(1500);
        let half = counter.compute_fps_at(at_1_5s);
        assert!(matches!(half, Some(28..=32)));

        // Advance >= 2 seconds past the last recorded frame -> expires to None.
        let stale = base + Duration::from_millis(3100);
        assert_eq!(counter.compute_fps_at(stale), None);
    }

    #[test]
    fn fps_counter_handles_high_refresh_and_reset() {
        let mut counter = FpsCounter::new();
        let base = Instant::now();

        // Simulate 180 frames across 1000 ms.
        for i in 0..180u64 {
            let t = base + Duration::from_micros(i * 5_555);
            counter.record_frame_at(t);
        }
        let fps = counter.compute_fps_at(base + Duration::from_secs(1));
        assert_eq!(fps, Some(180));

        counter.reset();
        assert_eq!(counter.compute_fps_at(base + Duration::from_secs(1)), None);
    }

    #[test]
    fn trace_properties_buffer_layout_sets_aligned_offsets() {
        let buf = TracePropertiesBuffer::new_realtime();
        assert_eq!(
            usize::try_from(buf.props.Wnode.BufferSize).ok(),
            Some(size_of::<TracePropertiesBuffer>())
        );
        assert_eq!(
            usize::try_from(buf.props.LoggerNameOffset).ok(),
            Some(offset_of!(TracePropertiesBuffer, session_name))
        );
        assert_eq!(buf.props.LogFileMode, EVENT_TRACE_REAL_TIME_MODE);
        assert_eq!(buf.props.Wnode.Flags, WNODE_FLAG_TRACED_GUID);
    }
}
