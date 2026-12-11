use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use veil_core::{
    IslandCommand, IslandEvent, MediaMetadata, MediaPlaybackStatus, MediaTimeline,
};
use tokio::sync::{broadcast, mpsc, Notify};
use tracing::{debug, info, trace, warn};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
};

use crate::com::ComMtaGuard;
use crate::error::SmtcError;
use crate::session::{map_playback_status, ActiveSession, ManagerSubscription, WorkerSignal};
use crate::thumbnail::{read_thumbnail_bytes, ThumbnailCache};

/// Handle for gracefully shutting down the background SMTC worker thread.
pub struct SmtcHandle {
    shutdown: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
    join_handle: Option<JoinHandle<()>>,
}

impl SmtcHandle {
    /// Signals the SMTC worker loop to exit cleanly without blocking.
    pub fn request_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.shutdown_notify.notify_waiters();
    }

    /// Signals shutdown and waits for the SMTC worker thread to release all COM
    /// resources and exit.
    pub fn shutdown(mut self) {
        self.request_shutdown();
        if let Some(handle) = self.join_handle.take() {
            if let Err(err) = handle.join() {
                warn!(?err, "SMTC worker thread panicked during shutdown");
            }
        }
    }
}

impl Drop for SmtcHandle {
    fn drop(&mut self) {
        self.request_shutdown();
    }
}

/// Stateful filter that suppresses transient empty SMTC metadata snapshots (for
/// example during Spotify pause transitions) and deduplicates consecutive identical
/// [`MediaMetadata`] emissions.
#[derive(Debug, Default)]
pub struct MetadataFilter {
    last_published: Option<MediaMetadata>,
    last_status: Option<MediaPlaybackStatus>,
}

impl MetadataFilter {
    /// Creates an empty [`MetadataFilter`].
    pub const fn new() -> Self {
        Self {
            last_published: None,
            last_status: None,
        }
    }

    /// Updates the known playback status and clears cached metadata when `Closed`.
    pub fn set_playback_status(&mut self, status: MediaPlaybackStatus) {
        self.last_status = Some(status);
        if status == MediaPlaybackStatus::Closed {
            self.last_published = None;
        }
    }

    /// Clears the last published metadata cache (for example on session switch).
    pub fn reset(&mut self) {
        self.last_published = None;
    }

    /// Returns `true` when `title` and `artist` are both empty/whitespace while the
    /// session is not [`MediaPlaybackStatus::Closed`].
    pub fn is_transient_empty(&self, title: &str, artist: &str) -> bool {
        title.trim().is_empty()
            && artist.trim().is_empty()
            && self.last_status != Some(MediaPlaybackStatus::Closed)
    }

    /// Filters and deduplicates `metadata`, returning `Some` only when it should be
    /// published as an [`IslandEvent::MediaUpdated`] event.
    pub fn accept(&mut self, metadata: MediaMetadata) -> Option<MediaMetadata> {
        if self.is_transient_empty(&metadata.title, &metadata.artist) {
            trace!("suppressing transient empty SMTC MediaMetadata");
            return None;
        }

        if self.last_published.as_ref() == Some(&metadata) {
            trace!("suppressing duplicate SMTC MediaMetadata");
            return None;
        }

        self.last_published = Some(metadata.clone());
        Some(metadata)
    }
}

/// Event-driven WinRT SMTC listener and playback controller service.
pub struct SmtcService;

impl SmtcService {
    /// Starts the SMTC service on a dedicated MTA thread.
    ///
    /// Emits [`IslandEvent::MediaUpdated`], [`IslandEvent::MediaPlaybackChanged`], and
    /// [`IslandEvent::MediaThumbnailUpdated`] into `event_tx`, and executes
    /// [`IslandCommand::MediaPlayPause`], [`IslandCommand::MediaNext`], and
    /// [`IslandCommand::MediaPrevious`] received from `command_rx`.
    pub fn start(
        event_tx: mpsc::Sender<IslandEvent>,
        command_rx: broadcast::Receiver<IslandCommand>,
    ) -> Result<SmtcHandle, SmtcError> {
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_notify = Arc::new(Notify::new());
        let (init_tx, init_rx) = std_mpsc::sync_channel::<Result<(), SmtcError>>(1);

        let worker_shutdown = Arc::clone(&shutdown);
        let worker_notify = Arc::clone(&shutdown_notify);

        let join_handle = thread::Builder::new()
            .name("veil-smtc-worker".to_owned())
            .spawn(move || {
                run_worker(
                    event_tx,
                    command_rx,
                    worker_shutdown,
                    worker_notify,
                    init_tx,
                );
            })
            .map_err(SmtcError::ThreadSpawn)?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(SmtcHandle {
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
                Err(SmtcError::RuntimeInit(std::io::Error::other(
                    "SMTC worker terminated before completing initialization",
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
    init_tx: std_mpsc::SyncSender<Result<(), SmtcError>>,
) {
    // `_com` MUST remain first in scope so `CoUninitialize` executes strictly AFTER
    // all WinRT COM wrappers (`manager_sub`, `active_session`) are dropped.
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
            let _ = init_tx.send(Err(SmtcError::RuntimeInit(err)));
            return;
        }
    };

    runtime.block_on(async move {
        let manager_op = match GlobalSystemMediaTransportControlsSessionManager::RequestAsync() {
            Ok(op) => op,
            Err(source) => {
                let _ = init_tx.send(Err(SmtcError::WinRt {
                    context: "SessionManager::RequestAsync",
                    source,
                }));
                return;
            }
        };

        let manager = match manager_op.await {
            Ok(mgr) => mgr,
            Err(source) => {
                let _ = init_tx.send(Err(SmtcError::WinRt {
                    context: "SessionManager::RequestAsync::await",
                    source,
                }));
                return;
            }
        };

        let (signal_tx, mut signal_rx) = mpsc::unbounded_channel::<WorkerSignal>();
        let manager_sub = match ManagerSubscription::attach(manager, signal_tx.clone()) {
            Ok(sub) => sub,
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        };

        let _ = init_tx.send(Ok(()));
        info!("SMTC event-driven listener started");

        let mut worker_state = WorkerState::new();

        sync_current_session(
            manager_sub.manager(),
            &signal_tx,
            &mut worker_state,
            &event_tx,
        )
        .await;

        while !shutdown.load(Ordering::Relaxed) {
            tokio::select! {
                maybe_signal = signal_rx.recv() => {
                    match maybe_signal {
                        Some(WorkerSignal::CurrentSessionChanged) => {
                            debug!("SMTC CurrentSessionChanged signal received");
                            sync_current_session(
                                manager_sub.manager(),
                                &signal_tx,
                                &mut worker_state,
                                &event_tx,
                            )
                            .await;
                        }
                        Some(WorkerSignal::MediaPropertiesChanged { generation: sig_gen }) => {
                            if sig_gen != worker_state.generation {
                                trace!(sig_gen, current = worker_state.generation, "ignoring stale MediaPropertiesChanged signal");
                                continue;
                            }
                            if let Some(session) = worker_state.active_session.as_ref().map(|a| a.session().clone()) {
                                emit_media_properties(&session, &mut worker_state, &event_tx).await;
                                emit_timeline_properties(&session, &mut worker_state, &event_tx).await;
                            }
                        }
                        Some(WorkerSignal::PlaybackInfoChanged { generation: sig_gen }) => {
                            if sig_gen != worker_state.generation {
                                trace!(sig_gen, current = worker_state.generation, "ignoring stale PlaybackInfoChanged signal");
                                continue;
                            }
                            if let Some(session) = worker_state.active_session.as_ref().map(|a| a.session().clone()) {
                                emit_playback_status(&session, &mut worker_state, &event_tx).await;
                                emit_timeline_properties(&session, &mut worker_state, &event_tx).await;
                            }
                        }
                        Some(WorkerSignal::TimelinePropertiesChanged { generation: sig_gen }) => {
                            if sig_gen != worker_state.generation {
                                trace!(sig_gen, current = worker_state.generation, "ignoring stale TimelinePropertiesChanged signal");
                                continue;
                            }
                            if let Some(session) = worker_state.active_session.as_ref().map(|a| a.session().clone()) {
                                emit_timeline_properties(&session, &mut worker_state, &event_tx).await;
                            }
                        }
                        None => {
                            debug!("SMTC internal signal channel closed");
                            break;
                        }
                    }
                }
                cmd_result = command_rx.recv() => {
                    match cmd_result {
                        Ok(IslandCommand::Shutdown | IslandCommand::Quit) => {
                            debug!("SMTC worker received Shutdown/Quit command");
                            break;
                        }
                        Ok(command) => {
                            handle_media_command(&mut worker_state, command, &event_tx).await;
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(skipped, "SMTC command receiver lagged; continuing");
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            debug!("command broadcast channel closed; stopping SMTC worker");
                            break;
                        }
                    }
                }
                () = shutdown_notify.notified() => {
                    debug!("SMTC worker received shutdown notification");
                    break;
                }
            }
        }

        // Release all WinRT session/manager COM pointers explicitly before exiting
        // `block_on` so `ComMtaGuard::drop` uninitializes COM cleanly afterwards.
        drop(worker_state);
        drop(manager_sub);
        info!("SMTC worker stopped");
    });
}

struct WorkerState {
    generation: u64,
    active_session: Option<ActiveSession>,
    thumb_cache: ThumbnailCache,
    last_status: Option<MediaPlaybackStatus>,
    metadata_filter: MetadataFilter,
    last_timeline_start_ticks: i64,
}

impl WorkerState {
    fn new() -> Self {
        Self {
            generation: 0,
            active_session: None,
            thumb_cache: ThumbnailCache::new(),
            last_status: None,
            metadata_filter: MetadataFilter::new(),
            last_timeline_start_ticks: 0,
        }
    }
}

async fn sync_current_session(
    manager: &GlobalSystemMediaTransportControlsSessionManager,
    signal_tx: &mpsc::UnboundedSender<WorkerSignal>,
    state: &mut WorkerState,
    event_tx: &mpsc::Sender<IslandEvent>,
) {
    // Drop the previous session first so old EventRegistrationTokens are removed
    // before attaching to the replacement session.
    drop(state.active_session.take());
    state.metadata_filter.reset();
    state.last_timeline_start_ticks = 0;
    state.generation = state.generation.wrapping_add(1);
    let current_gen = state.generation;

    let maybe_session = match manager.GetCurrentSession() {
        Ok(session) => Some(session),
        Err(err) => {
            trace!(error = %err, "no active SMTC current session");
            None
        }
    };

    let Some(session) = maybe_session else {
        state.thumb_cache.clear();
        state.metadata_filter.set_playback_status(MediaPlaybackStatus::Closed);
        if state.last_status != Some(MediaPlaybackStatus::Closed) {
            state.last_status = Some(MediaPlaybackStatus::Closed);
            send_event(
                event_tx,
                IslandEvent::MediaPlaybackChanged(MediaPlaybackStatus::Closed),
            )
            .await;
        }
        return;
    };

    match ActiveSession::attach(session, current_gen, signal_tx.clone()) {
        Ok(attached) => {
            let session_handle = attached.session().clone();
            emit_playback_status(&session_handle, state, event_tx).await;
            emit_media_properties(&session_handle, state, event_tx).await;
            emit_timeline_properties(&session_handle, state, event_tx).await;
            state.active_session = Some(attached);
        }
        Err(err) => {
            warn!(error = %err, "failed to attach event handlers to current SMTC session");
        }
    }
}

async fn emit_playback_status(
    session: &GlobalSystemMediaTransportControlsSession,
    state: &mut WorkerState,
    event_tx: &mpsc::Sender<IslandEvent>,
) {
    let info = match session.GetPlaybackInfo() {
        Ok(info) => info,
        Err(err) => {
            warn!(error = %err, "Session::GetPlaybackInfo failed");
            return;
        }
    };

    let winrt_status = match info.PlaybackStatus() {
        Ok(status) => status,
        Err(err) => {
            warn!(error = %err, "PlaybackInfo::PlaybackStatus failed");
            return;
        }
    };

    if let Some(mapped) = map_playback_status(winrt_status) {
        state.metadata_filter.set_playback_status(mapped);
        if state.last_status != Some(mapped) {
            state.last_status = Some(mapped);
            send_event(event_tx, IslandEvent::MediaPlaybackChanged(mapped)).await;
        }
    }
}

async fn emit_media_properties(
    session: &GlobalSystemMediaTransportControlsSession,
    state: &mut WorkerState,
    event_tx: &mpsc::Sender<IslandEvent>,
) {
    let app_id = session
        .SourceAppUserModelId()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();

    let props_op = match session.TryGetMediaPropertiesAsync() {
        Ok(op) => op,
        Err(err) => {
            warn!(error = %err, "Session::TryGetMediaPropertiesAsync failed");
            return;
        }
    };

    let props = match props_op.await {
        Ok(props) => props,
        Err(err) => {
            warn!(error = %err, "TryGetMediaPropertiesAsync::await failed");
            return;
        }
    };

    let title = props.Title().map(|s| s.to_string_lossy()).unwrap_or_default();
    let artist = props.Artist().map(|s| s.to_string_lossy()).unwrap_or_default();
    if state.metadata_filter.is_transient_empty(&title, &artist) {
        trace!(%app_id, "ignoring transient empty SMTC MediaMetadata");
        return;
    }

    let album = props
        .AlbumTitle()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();

    let thumbnail_hash = match props.Thumbnail() {
        Ok(thumb_ref) => match read_thumbnail_bytes(&thumb_ref).await {
            Ok(Some(bytes)) => {
                let (hash, maybe_thumbnail) = state.thumb_cache.update(bytes);
                if let Some(thumbnail) = maybe_thumbnail {
                    send_event(event_tx, IslandEvent::MediaThumbnailUpdated(thumbnail)).await;
                }
                Some(hash)
            }
            Ok(None) => None,
            Err(err) => {
                warn!(error = %err, "failed to read SMTC thumbnail stream");
                state.thumb_cache.last_hash().map(str::to_owned)
            }
        },
        Err(err) => {
            trace!(error = %err, "media session provided no thumbnail reference");
            None
        }
    };

    let metadata = MediaMetadata {
        title,
        artist,
        album,
        app_id,
        thumbnail_hash,
    };

    if let Some(filtered) = state.metadata_filter.accept(metadata) {
        send_event(event_tx, IslandEvent::MediaUpdated(filtered)).await;
    }
}

const TICKS_PER_MS: i64 = 10_000;
/// 100-nanosecond ticks between 1601-01-01 (Windows FILETIME epoch) and 1970-01-01 (Unix epoch).
const WINDOWS_TO_UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|dur| u64::try_from(dur.as_millis()).ok())
        .unwrap_or(0)
}

fn ticks_to_timeline(
    start_ticks: i64,
    end_ticks: i64,
    position_ticks: i64,
    last_updated_universal_ticks: Option<i64>,
    now_unix_ms: u64,
) -> MediaTimeline {
    let duration_ticks = end_ticks.saturating_sub(start_ticks).max(0);
    let relative_pos_ticks = position_ticks
        .saturating_sub(start_ticks)
        .clamp(0, duration_ticks);

    let duration_ms = u64::try_from(duration_ticks / TICKS_PER_MS).unwrap_or(0);
    let position_ms = u64::try_from(relative_pos_ticks / TICKS_PER_MS).unwrap_or(0);

    let last_updated_unix_ms = last_updated_universal_ticks
        .filter(|ticks| *ticks > WINDOWS_TO_UNIX_EPOCH_TICKS)
        .and_then(|ticks| {
            u64::try_from(ticks.saturating_sub(WINDOWS_TO_UNIX_EPOCH_TICKS) / TICKS_PER_MS).ok()
        })
        .map(|ts| if now_unix_ms > 0 { ts.min(now_unix_ms) } else { ts })
        .unwrap_or(now_unix_ms);

    MediaTimeline {
        position_ms,
        duration_ms,
        last_updated_unix_ms,
    }
}

fn seek_ms_to_ticks(start_ticks: i64, target_ms: u64) -> i64 {
    let offset_ms = i64::try_from(target_ms).unwrap_or(i64::MAX / TICKS_PER_MS);
    start_ticks.saturating_add(offset_ms.saturating_mul(TICKS_PER_MS))
}

async fn emit_timeline_properties(
    session: &GlobalSystemMediaTransportControlsSession,
    state: &mut WorkerState,
    event_tx: &mpsc::Sender<IslandEvent>,
) {
    let props = match session.GetTimelineProperties() {
        Ok(props) => props,
        Err(err) => {
            trace!(error = %err, "Session::GetTimelineProperties failed");
            return;
        }
    };

    let start_ticks = props.StartTime().map(|t| t.Duration).unwrap_or(0);
    let end_ticks = props.EndTime().map(|t| t.Duration).unwrap_or(0);
    let pos_ticks = props.Position().map(|t| t.Duration).unwrap_or(0);
    let last_updated_ticks = props.LastUpdatedTime().ok().map(|dt| dt.UniversalTime);

    state.last_timeline_start_ticks = start_ticks;
    let timeline = ticks_to_timeline(
        start_ticks,
        end_ticks,
        pos_ticks,
        last_updated_ticks,
        current_unix_ms(),
    );
    trace!(?timeline, "emitting SMTC MediaTimelineUpdated");
    send_event(event_tx, IslandEvent::MediaTimelineUpdated(timeline)).await;
}

async fn handle_media_command(
    worker_state: &mut WorkerState,
    command: IslandCommand,
    event_tx: &mpsc::Sender<IslandEvent>,
) {
    let Some(session) = worker_state
        .active_session
        .as_ref()
        .map(|active| active.session().clone())
    else {
        if matches!(
            command,
            IslandCommand::MediaPlayPause
                | IslandCommand::MediaNext
                | IslandCommand::MediaPrevious
                | IslandCommand::MediaSeek(_)
        ) {
            debug!(?command, "ignoring media command without an active SMTC session");
        }
        return;
    };

    match command {
        IslandCommand::MediaPlayPause => match session.TryTogglePlayPauseAsync() {
            Ok(op) => {
                if let Err(err) = op.await {
                    warn!(error = %err, "TryTogglePlayPauseAsync failed");
                }
            }
            Err(err) => warn!(error = %err, "Session::TryTogglePlayPauseAsync failed"),
        },
        IslandCommand::MediaNext => match session.TrySkipNextAsync() {
            Ok(op) => {
                if let Err(err) = op.await {
                    warn!(error = %err, "TrySkipNextAsync failed");
                }
            }
            Err(err) => warn!(error = %err, "Session::TrySkipNextAsync failed"),
        },
        IslandCommand::MediaPrevious => match session.TrySkipPreviousAsync() {
            Ok(op) => {
                if let Err(err) = op.await {
                    warn!(error = %err, "TrySkipPreviousAsync failed");
                }
            }
            Err(err) => warn!(error = %err, "Session::TrySkipPreviousAsync failed"),
        },
        IslandCommand::MediaSeek(target_ms) => {
            let requested_ticks = seek_ms_to_ticks(worker_state.last_timeline_start_ticks, target_ms);
            match session.TryChangePlaybackPositionAsync(requested_ticks) {
                Ok(op) => match op.await {
                    Ok(_) => {
                        emit_timeline_properties(&session, worker_state, event_tx).await;
                    }
                    Err(err) => warn!(error = %err, target_ms, "TryChangePlaybackPositionAsync failed"),
                },
                Err(err) => {
                    warn!(error = %err, target_ms, "Session::TryChangePlaybackPositionAsync failed");
                }
            }
        }
        _ => {}
    }
}

async fn send_event(event_tx: &mpsc::Sender<IslandEvent>, event: IslandEvent) {
    if let Err(err) = event_tx.send(event).await {
        warn!(error = %err, "failed to forward SMTC event to veil-core");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_metadata(title: &str, artist: &str) -> MediaMetadata {
        MediaMetadata {
            title: title.to_owned(),
            artist: artist.to_owned(),
            album: "Album".to_owned(),
            app_id: "Spotify.exe".to_owned(),
            thumbnail_hash: Some("hash1".to_owned()),
        }
    }

    #[test]
    fn empty_metadata_is_filtered_unless_session_closed() {
        let mut filter = MetadataFilter::new();
        filter.set_playback_status(MediaPlaybackStatus::Playing);

        assert_eq!(filter.accept(sample_metadata("", "")), None);
        assert_eq!(filter.accept(sample_metadata("   ", "\t")), None);

        filter.set_playback_status(MediaPlaybackStatus::Paused);
        assert_eq!(filter.accept(sample_metadata("", " ")), None);

        filter.set_playback_status(MediaPlaybackStatus::Stopped);
        assert_eq!(filter.accept(sample_metadata("", "")), None);

        // When Closed, an empty clear snapshot is allowed without triggering transient filter.
        filter.set_playback_status(MediaPlaybackStatus::Closed);
        assert!(filter.accept(sample_metadata("", "")).is_some());
    }

    #[test]
    fn duplicate_metadata_is_suppressed_and_reset_on_close_or_session_switch() {
        let mut filter = MetadataFilter::new();
        filter.set_playback_status(MediaPlaybackStatus::Playing);

        let track_a = sample_metadata("Track A", "Artist A");
        let track_b = sample_metadata("Track B", "Artist B");

        assert_eq!(filter.accept(track_a.clone()), Some(track_a.clone()));
        // Immediate duplicate (Spotify double-fire) is suppressed.
        assert_eq!(filter.accept(track_a.clone()), None);

        // Transient empty blip during pause does not overwrite or emit, and returning
        // to the same Track A still deduplicates properly.
        filter.set_playback_status(MediaPlaybackStatus::Paused);
        assert_eq!(filter.accept(sample_metadata("", "")), None);
        assert_eq!(filter.accept(track_a.clone()), None);

        // Changing to Track B emits immediately.
        assert_eq!(filter.accept(track_b.clone()), Some(track_b.clone()));
        assert_eq!(filter.accept(track_b.clone()), None);

        // Session switch resets cache so Track B emits again if resumed on a new session.
        filter.reset();
        assert_eq!(filter.accept(track_b.clone()), Some(track_b.clone()));

        // Closing the session resets cache as well.
        filter.set_playback_status(MediaPlaybackStatus::Closed);
        filter.set_playback_status(MediaPlaybackStatus::Playing);
        assert_eq!(filter.accept(track_b.clone()), Some(track_b));
    }

    #[test]
    fn ticks_to_timeline_handles_offsets_clamping_and_seek_conversion() {
        let start = 5_000 * TICKS_PER_MS;
        let end = 191_000 * TICKS_PER_MS;
        let pos = 103_000 * TICKS_PER_MS;
        let now_ms = 1_700_000_000_500;
        let last_updated_win = WINDOWS_TO_UNIX_EPOCH_TICKS + 1_700_000_000_000 * TICKS_PER_MS;

        let tl = ticks_to_timeline(start, end, pos, Some(last_updated_win), now_ms);
        assert_eq!(tl.position_ms, 98_000);
        assert_eq!(tl.duration_ms, 186_000);
        assert_eq!(tl.last_updated_unix_ms, 1_700_000_000_000);

        // Zero LastUpdatedTime falls back cleanly to `now_unix_ms`.
        let fallback = ticks_to_timeline(0, 60_000 * TICKS_PER_MS, 99_000 * TICKS_PER_MS, Some(0), now_ms);
        assert_eq!(fallback.position_ms, 60_000);
        assert_eq!(fallback.duration_ms, 60_000);
        assert_eq!(fallback.last_updated_unix_ms, now_ms);

        assert_eq!(seek_ms_to_ticks(start, 45_000), 50_000 * TICKS_PER_MS);
    }
}
