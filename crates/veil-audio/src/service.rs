use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use veil_core::{AudioState, IslandCommand, IslandEvent, MicState};
use tokio::sync::{broadcast, mpsc, Notify};
use tracing::{debug, info, trace, warn};
use windows::Win32::Media::Audio::IMMDeviceEnumerator;

use crate::com::ComMtaGuard;
use crate::endpoint::{
    ActiveCaptureEndpoint, ActiveEndpoint, AudioSignal, EnumeratorSubscription,
};
use crate::error::AudioError;

/// Handle for gracefully shutting down the background Windows Core Audio worker thread.
pub struct AudioHandle {
    shutdown: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
    join_handle: Option<JoinHandle<()>>,
}

impl AudioHandle {
    /// Signals the Core Audio worker loop to exit without blocking.
    pub fn request_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.shutdown_notify.notify_waiters();
    }

    /// Signals shutdown and joins the worker thread so all COM callbacks are unregistered
    /// and `CoUninitialize` completes before returning.
    pub fn shutdown(mut self) {
        self.request_shutdown();
        if let Some(handle) = self.join_handle.take() {
            if let Err(err) = handle.join() {
                warn!(?err, "Core Audio worker thread panicked during shutdown");
            }
        }
    }
}

impl Drop for AudioHandle {
    fn drop(&mut self) {
        self.request_shutdown();
    }
}

/// Deduplicates consecutive identical [`AudioState`] emissions to avoid redundant UI traffic.
#[derive(Debug, Default)]
pub struct AudioStateFilter {
    last_published: Option<AudioState>,
}

impl AudioStateFilter {
    pub const fn new() -> Self {
        Self {
            last_published: None,
        }
    }

    /// Accepts `next` only when volume, mute, or device name changed materially.
    pub fn accept(&mut self, next: AudioState) -> Option<AudioState> {
        let normalized = AudioState::normalized(next.volume, next.muted, next.device_name);
        if let Some(prev) = &self.last_published {
            let vol_same = (prev.volume - normalized.volume).abs() < 0.0005;
            if vol_same
                && prev.muted == normalized.muted
                && prev.device_name == normalized.device_name
            {
                return None;
            }
        }
        self.last_published = Some(normalized.clone());
        Some(normalized)
    }

    pub fn reset(&mut self) {
        self.last_published = None;
    }
}

/// Deduplicates consecutive identical [`MicState`] emissions.
#[derive(Debug, Default)]
pub struct MicStateFilter {
    last_published: Option<MicState>,
}

impl MicStateFilter {
    pub const fn new() -> Self {
        Self {
            last_published: None,
        }
    }

    /// Accepts `next` only when availability, mute, or device name changed.
    pub fn accept(&mut self, next: MicState) -> Option<MicState> {
        if self.last_published.as_ref() == Some(&next) {
            return None;
        }
        self.last_published = Some(next.clone());
        Some(next)
    }

    pub fn reset(&mut self) {
        self.last_published = None;
    }
}

/// Event-driven Windows Core Audio master output & microphone mute service.
pub struct AudioService;

impl AudioService {
    /// Starts the zero-polling Core Audio listener & controller on a dedicated COM MTA thread.
    pub fn start(
        event_tx: mpsc::Sender<IslandEvent>,
        command_rx: broadcast::Receiver<IslandCommand>,
    ) -> Result<AudioHandle, AudioError> {
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_notify = Arc::new(Notify::new());
        let (init_tx, init_rx) = std_mpsc::sync_channel::<Result<(), AudioError>>(1);

        let worker_shutdown = Arc::clone(&shutdown);
        let worker_notify = Arc::clone(&shutdown_notify);

        let join_handle = thread::Builder::new()
            .name("veil-audio-worker".to_owned())
            .spawn(move || {
                run_worker(
                    event_tx,
                    command_rx,
                    worker_shutdown,
                    worker_notify,
                    init_tx,
                );
            })
            .map_err(AudioError::ThreadSpawn)?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(AudioHandle {
                shutdown,
                shutdown_notify,
                join_handle: Some(join_handle),
            }),
            Ok(Err(err)) => {
                let _ = join_handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = join_handle.join();
                Err(AudioError::RuntimeInit(std::io::Error::other(
                    "Core Audio worker terminated before completing initialization",
                )))
            }
        }
    }
}

fn run_worker(
    event_tx: mpsc::Sender<IslandEvent>,
    mut command_rx: broadcast::Receiver<IslandCommand>,
    shutdown: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
    init_tx: std_mpsc::SyncSender<Result<(), AudioError>>,
) {
    // `_com` MUST remain first in scope so `CoUninitialize` runs strictly AFTER
    // `active_capture`, `active_render`, and `enumerator_sub` are dropped.
    let _com = match ComMtaGuard::init() {
        Ok(guard) => guard,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    let runtime = match tokio::runtime::Builder::new_current_thread().build() {
        Ok(rt) => rt,
        Err(err) => {
            let _ = init_tx.send(Err(AudioError::RuntimeInit(err)));
            return;
        }
    };

    let (signal_tx, mut signal_rx) = mpsc::unbounded_channel::<AudioSignal>();
    let enumerator_sub = match EnumeratorSubscription::attach(signal_tx.clone()) {
        Ok(sub) => sub,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    let _ = init_tx.send(Ok(()));
    info!("Core Audio event-driven service started (render + capture)");

    runtime.block_on(async move {
        let mut render_gen: u64 = 1;
        let mut capture_gen: u64 = 1;
        let mut render_filter = AudioStateFilter::new();
        let mut mic_filter = MicStateFilter::new();

        let mut active_render = rebind_default_render(
            enumerator_sub.enumerator(),
            render_gen,
            &signal_tx,
            &mut render_filter,
            &event_tx,
        )
        .await;
        let mut active_capture = rebind_default_capture(
            enumerator_sub.enumerator(),
            capture_gen,
            &signal_tx,
            &mut mic_filter,
            &event_tx,
        )
        .await;

        while !shutdown.load(Ordering::Relaxed) {
            tokio::select! {
                maybe_signal = signal_rx.recv() => {
                    match maybe_signal {
                        Some(AudioSignal::RenderVolume {
                            generation: sig_gen,
                            volume,
                            muted,
                        }) => {
                            if sig_gen != render_gen {
                                trace!(sig_gen, render_gen, "ignoring stale render volume callback");
                                continue;
                            }
                            let device_name = active_render
                                .as_ref()
                                .map(|ep| ep.device_name().to_owned())
                                .unwrap_or_default();
                            emit_render_if_changed(
                                AudioState::normalized(volume, muted, device_name),
                                &mut render_filter,
                                &event_tx,
                            )
                            .await;
                        }
                        Some(AudioSignal::CaptureMute {
                            generation: sig_gen,
                            muted,
                        }) => {
                            if sig_gen != capture_gen {
                                trace!(sig_gen, capture_gen, "ignoring stale capture mute callback");
                                continue;
                            }
                            let device_name = active_capture
                                .as_ref()
                                .map(|ep| ep.device_name().to_owned())
                                .unwrap_or_default();
                            emit_mic_if_changed(
                                MicState {
                                    available: active_capture.is_some(),
                                    muted,
                                    device_name,
                                },
                                &mut mic_filter,
                                &event_tx,
                            )
                            .await;
                        }
                        Some(AudioSignal::DefaultRenderDevice) => {
                            debug!("default render endpoint changed; rebinding Core Audio callback");
                            drop(active_render.take());
                            render_gen = render_gen.wrapping_add(1);
                            render_filter.reset();
                            active_render = rebind_default_render(
                                enumerator_sub.enumerator(),
                                render_gen,
                                &signal_tx,
                                &mut render_filter,
                                &event_tx,
                            )
                            .await;
                        }
                        Some(AudioSignal::DefaultCaptureDevice) => {
                            debug!("default capture (mic) endpoint changed; rebinding Core Audio callback");
                            drop(active_capture.take());
                            capture_gen = capture_gen.wrapping_add(1);
                            mic_filter.reset();
                            active_capture = rebind_default_capture(
                                enumerator_sub.enumerator(),
                                capture_gen,
                                &signal_tx,
                                &mut mic_filter,
                                &event_tx,
                            )
                            .await;
                        }
                        None => {
                            debug!("Core Audio internal signal channel closed");
                            break;
                        }
                    }
                }
                cmd_result = command_rx.recv() => {
                    match cmd_result {
                        Ok(IslandCommand::Shutdown | IslandCommand::Quit) => {
                            debug!("Core Audio worker received Shutdown/Quit command");
                            break;
                        }
                        Ok(IslandCommand::SetMasterVolume(level)) => {
                            if let Some(ep) = active_render.as_ref() {
                                if let Err(err) = ep.set_volume(level) {
                                    warn!(error = %err, level, "SetMasterVolumeLevelScalar failed");
                                }
                            }
                        }
                        Ok(IslandCommand::ToggleMasterMute) => {
                            if let Some(ep) = active_render.as_ref() {
                                if let Err(err) = ep.toggle_mute() {
                                    warn!(error = %err, "SetMute(render) toggle failed");
                                }
                            }
                        }
                        Ok(IslandCommand::ToggleMicMute) => {
                            if let Some(ep) = active_capture.as_ref() {
                                match ep.toggle_mute_with_comms_sync(enumerator_sub.enumerator()) {
                                    Ok(muted) => {
                                        let state = MicState {
                                            available: true,
                                            muted,
                                            device_name: ep.device_name().to_owned(),
                                        };
                                        emit_mic_if_changed(state, &mut mic_filter, &event_tx).await;
                                    }
                                    Err(err) => {
                                        warn!(error = %err, "SetMute(capture) toggle failed");
                                    }
                                }
                            } else {
                                debug!("ignoring ToggleMicMute: no active default microphone");
                            }
                        }
                        Ok(_) => {}
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(skipped, "Core Audio command receiver lagged; continuing");
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            debug!("command broadcast channel closed; stopping Core Audio worker");
                            break;
                        }
                    }
                }
                () = shutdown_notify.notified() => {
                    debug!("Core Audio worker received shutdown notification");
                    break;
                }
            }
        }

        // Release both endpoint callbacks BEFORE enumerator callback BEFORE `ComMtaGuard::drop`.
        drop(active_capture);
        drop(active_render);
        drop(enumerator_sub);
        info!("Core Audio worker stopped");
    });
}

async fn rebind_default_render(
    enumerator: &IMMDeviceEnumerator,
    generation: u64,
    signal_tx: &mpsc::UnboundedSender<AudioSignal>,
    filter: &mut AudioStateFilter,
    event_tx: &mpsc::Sender<IslandEvent>,
) -> Option<ActiveEndpoint> {
    match ActiveEndpoint::attach_default(enumerator, generation, signal_tx.clone()) {
        Ok(endpoint) => {
            match endpoint.read_state() {
                Ok(initial) => {
                    emit_render_if_changed(initial, filter, event_tx).await;
                }
                Err(err) => {
                    warn!(error = %err, "failed to read initial render endpoint state");
                }
            }
            Some(endpoint)
        }
        Err(err) => {
            debug!(error = %err, "no active default audio render endpoint available");
            emit_render_if_changed(AudioState::default(), filter, event_tx).await;
            None
        }
    }
}

async fn rebind_default_capture(
    enumerator: &IMMDeviceEnumerator,
    generation: u64,
    signal_tx: &mpsc::UnboundedSender<AudioSignal>,
    filter: &mut MicStateFilter,
    event_tx: &mpsc::Sender<IslandEvent>,
) -> Option<ActiveCaptureEndpoint> {
    match ActiveCaptureEndpoint::attach_default(enumerator, generation, signal_tx.clone()) {
        Ok(endpoint) => {
            match endpoint.read_state() {
                Ok(initial) => {
                    emit_mic_if_changed(initial, filter, event_tx).await;
                }
                Err(err) => {
                    warn!(error = %err, "failed to read initial capture endpoint state");
                }
            }
            Some(endpoint)
        }
        Err(err) => {
            debug!(error = %err, "no active default microphone available; continuing without capture endpoint");
            emit_mic_if_changed(
                MicState {
                    available: false,
                    muted: false,
                    device_name: String::new(),
                },
                filter,
                event_tx,
            )
            .await;
            None
        }
    }
}

async fn emit_render_if_changed(
    state: AudioState,
    filter: &mut AudioStateFilter,
    event_tx: &mpsc::Sender<IslandEvent>,
) {
    if let Some(accepted) = filter.accept(state) {
        if let Err(err) = event_tx.send(IslandEvent::AudioStateChanged(accepted)).await {
            warn!(error = %err, "failed to forward AudioStateChanged to veil-core");
        }
    }
}

async fn emit_mic_if_changed(
    state: MicState,
    filter: &mut MicStateFilter,
    event_tx: &mpsc::Sender<IslandEvent>,
) {
    if let Some(accepted) = filter.accept(state) {
        if let Err(err) = event_tx.send(IslandEvent::MicStateChanged(accepted)).await {
            warn!(error = %err, "failed to forward MicStateChanged to veil-core");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_state_filter_deduplicates_and_resets_on_device_change() {
        let mut filter = AudioStateFilter::new();
        let a = AudioState::normalized(0.5, false, "Speakers".to_owned());

        assert_eq!(filter.accept(a.clone()), Some(a.clone()));
        // Tiny sub-0.05% float jitter is suppressed.
        assert_eq!(
            filter.accept(AudioState::normalized(0.5001, false, "Speakers".to_owned())),
            None
        );

        // Muting emits immediately.
        let muted = AudioState::normalized(0.5, true, "Speakers".to_owned());
        assert_eq!(filter.accept(muted.clone()), Some(muted));

        // Device switch emits immediately even at same volume/mute.
        let headset = AudioState::normalized(0.5, true, "Headset".to_owned());
        assert_eq!(filter.accept(headset.clone()), Some(headset.clone()));

        // Reset allows re-emitting the same state after rebind.
        filter.reset();
        assert_eq!(filter.accept(headset.clone()), Some(headset));
    }

    #[test]
    fn mic_state_filter_deduplicates_and_tracks_availability_and_mute() {
        let mut filter = MicStateFilter::new();
        let unavailable = MicState::default();
        assert_eq!(filter.accept(unavailable.clone()), Some(unavailable.clone()));
        assert_eq!(filter.accept(unavailable), None);

        let live = MicState {
            available: true,
            muted: false,
            device_name: "Blue Yeti".to_owned(),
        };
        assert_eq!(filter.accept(live.clone()), Some(live.clone()));
        assert_eq!(filter.accept(live), None);

        let muted = MicState {
            available: true,
            muted: true,
            device_name: "Blue Yeti".to_owned(),
        };
        assert_eq!(filter.accept(muted.clone()), Some(muted.clone()));

        filter.reset();
        assert_eq!(filter.accept(muted.clone()), Some(muted));
    }
}
