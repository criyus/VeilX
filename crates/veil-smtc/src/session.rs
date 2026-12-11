use veil_core::MediaPlaybackStatus;
use tokio::sync::mpsc;
use tracing::{debug, trace};
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    CurrentSessionChangedEventArgs, GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus, MediaPropertiesChangedEventArgs,
    PlaybackInfoChangedEventArgs, TimelinePropertiesChangedEventArgs,
};

use crate::error::SmtcError;

/// WinRT event registration token returned by `windows` 0.62 event subscription methods.
pub type EventRegistrationToken = i64;

/// Internal zero-polling notifications pushed from WinRT callbacks to the worker loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerSignal {
    /// Active SMTC session changed on the system manager.
    CurrentSessionChanged,
    /// Metadata properties changed on session `generation`.
    MediaPropertiesChanged { generation: u64 },
    /// Playback info changed on session `generation`.
    PlaybackInfoChanged { generation: u64 },
    /// Timeline properties changed on session `generation`.
    TimelinePropertiesChanged { generation: u64 },
}

/// RAII wrapper holding the system manager's `CurrentSessionChanged` subscription.
pub struct ManagerSubscription {
    manager: GlobalSystemMediaTransportControlsSessionManager,
    current_session_token: EventRegistrationToken,
}

impl ManagerSubscription {
    /// Subscribes to `CurrentSessionChanged` on `manager` and forwards notifications to `signal_tx`.
    pub fn attach(
        manager: GlobalSystemMediaTransportControlsSessionManager,
        signal_tx: mpsc::UnboundedSender<WorkerSignal>,
    ) -> Result<Self, SmtcError> {
        let handler = TypedEventHandler::<
            GlobalSystemMediaTransportControlsSessionManager,
            CurrentSessionChangedEventArgs,
        >::new(move |_, _| {
            let _ = signal_tx.send(WorkerSignal::CurrentSessionChanged);
            Ok(())
        });

        let token = manager
            .CurrentSessionChanged(&handler)
            .map_err(|source| SmtcError::WinRt {
                context: "SessionManager::CurrentSessionChanged",
                source,
            })?;

        debug!(token, "subscribed to SMTC CurrentSessionChanged");
        Ok(Self {
            manager,
            current_session_token: token,
        })
    }

    /// Borrows the underlying WinRT SMTC session manager.
    pub const fn manager(&self) -> &GlobalSystemMediaTransportControlsSessionManager {
        &self.manager
    }
}

impl Drop for ManagerSubscription {
    fn drop(&mut self) {
        if let Err(err) = self
            .manager
            .RemoveCurrentSessionChanged(self.current_session_token)
        {
            trace!(
                token = self.current_session_token,
                error = %err,
                "failed to remove CurrentSessionChanged handler"
            );
        } else {
            debug!(
                token = self.current_session_token,
                "unsubscribed SMTC CurrentSessionChanged"
            );
        }
    }
}

/// RAII wrapper holding an active SMTC session and its three event registration tokens.
///
/// Dropping [`ActiveSession`] automatically unregisters all tokens to prevent callback
/// leaks and ghost events across session switches.
pub struct ActiveSession {
    session: GlobalSystemMediaTransportControlsSession,
    generation: u64,
    media_properties_token: Option<EventRegistrationToken>,
    playback_info_token: Option<EventRegistrationToken>,
    timeline_properties_token: Option<EventRegistrationToken>,
}

impl ActiveSession {
    /// Attaches event handlers to `session` tagged with `generation`.
    pub fn attach(
        session: GlobalSystemMediaTransportControlsSession,
        generation: u64,
        signal_tx: mpsc::UnboundedSender<WorkerSignal>,
    ) -> Result<Self, SmtcError> {
        let mut active = Self {
            session,
            generation,
            media_properties_token: None,
            playback_info_token: None,
            timeline_properties_token: None,
        };

        let media_tx = signal_tx.clone();
        let media_handler = TypedEventHandler::<
            GlobalSystemMediaTransportControlsSession,
            MediaPropertiesChangedEventArgs,
        >::new(move |_, _| {
            let _ = media_tx.send(WorkerSignal::MediaPropertiesChanged { generation });
            Ok(())
        });
        let media_token = active
            .session
            .MediaPropertiesChanged(&media_handler)
            .map_err(|source| SmtcError::WinRt {
                context: "Session::MediaPropertiesChanged",
                source,
            })?;
        active.media_properties_token = Some(media_token);

        let playback_tx = signal_tx.clone();
        let playback_handler = TypedEventHandler::<
            GlobalSystemMediaTransportControlsSession,
            PlaybackInfoChangedEventArgs,
        >::new(move |_, _| {
            let _ = playback_tx.send(WorkerSignal::PlaybackInfoChanged { generation });
            Ok(())
        });
        let playback_token = active
            .session
            .PlaybackInfoChanged(&playback_handler)
            .map_err(|source| SmtcError::WinRt {
                context: "Session::PlaybackInfoChanged",
                source,
            })?;
        active.playback_info_token = Some(playback_token);

        let timeline_handler = TypedEventHandler::<
            GlobalSystemMediaTransportControlsSession,
            TimelinePropertiesChangedEventArgs,
        >::new(move |_, _| {
            let _ = signal_tx.send(WorkerSignal::TimelinePropertiesChanged { generation });
            Ok(())
        });
        let timeline_token = active
            .session
            .TimelinePropertiesChanged(&timeline_handler)
            .map_err(|source| SmtcError::WinRt {
                context: "Session::TimelinePropertiesChanged",
                source,
            })?;
        active.timeline_properties_token = Some(timeline_token);

        debug!(
            generation,
            media_token,
            playback_token,
            timeline_token,
            "attached SMTC session event handlers"
        );
        Ok(active)
    }

    /// Returns the generation counter assigned to this session attachment.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Borrows the underlying WinRT session handle.
    pub const fn session(&self) -> &GlobalSystemMediaTransportControlsSession {
        &self.session
    }
}

impl Drop for ActiveSession {
    fn drop(&mut self) {
        if let Some(token) = self.media_properties_token.take() {
            if let Err(err) = self.session.RemoveMediaPropertiesChanged(token) {
                trace!(generation = self.generation, token, error = %err, "RemoveMediaPropertiesChanged failed");
            }
        }
        if let Some(token) = self.playback_info_token.take() {
            if let Err(err) = self.session.RemovePlaybackInfoChanged(token) {
                trace!(generation = self.generation, token, error = %err, "RemovePlaybackInfoChanged failed");
            }
        }
        if let Some(token) = self.timeline_properties_token.take() {
            if let Err(err) = self.session.RemoveTimelinePropertiesChanged(token) {
                trace!(generation = self.generation, token, error = %err, "RemoveTimelinePropertiesChanged failed");
            }
        }
        debug!(generation = self.generation, "detached SMTC session handlers");
    }
}

/// Maps WinRT `GlobalSystemMediaTransportControlsSessionPlaybackStatus` values to
/// OS-independent [`MediaPlaybackStatus`], filtering out transient states.
pub fn map_playback_status(
    status: GlobalSystemMediaTransportControlsSessionPlaybackStatus,
) -> Option<MediaPlaybackStatus> {
    match status {
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing => {
            Some(MediaPlaybackStatus::Playing)
        }
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused => {
            Some(MediaPlaybackStatus::Paused)
        }
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Stopped => {
            Some(MediaPlaybackStatus::Stopped)
        }
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed => {
            Some(MediaPlaybackStatus::Closed)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_playback_status_handles_core_and_transient_variants() {
        assert_eq!(
            map_playback_status(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing),
            Some(MediaPlaybackStatus::Playing)
        );
        assert_eq!(
            map_playback_status(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused),
            Some(MediaPlaybackStatus::Paused)
        );
        assert_eq!(
            map_playback_status(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Stopped),
            Some(MediaPlaybackStatus::Stopped)
        );
        assert_eq!(
            map_playback_status(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed),
            Some(MediaPlaybackStatus::Closed)
        );
        assert_eq!(
            map_playback_status(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Opened),
            None
        );
        assert_eq!(
            map_playback_status(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Changing),
            None
        );
    }
}
