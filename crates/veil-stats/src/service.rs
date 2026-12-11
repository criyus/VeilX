use std::time::Duration;

use veil_core::{IslandCommand, IslandEvent, IslandState};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use tracing::{debug, info, trace, warn};

use crate::error::StatsError;
use crate::sampler::{should_sample_for_state, HardwareSampler, SystemHardwareSampler};

/// Default sampling period while [`IslandState::GameStrip`] is active.
pub const DEFAULT_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// Handle to a running background [`StatsService`] task.
pub struct StatsHandle {
    task: Option<JoinHandle<()>>,
}

impl StatsHandle {
    /// Awaits clean completion of the telemetry service task (after `IslandCommand::Quit`).
    pub async fn join(mut self) {
        if let Some(task) = self.task.take() {
            if let Err(err) = task.await {
                warn!(error = %err, "stats service task ended abnormally");
            }
        }
    }

    /// Aborts the background telemetry task immediately if still running.
    pub fn abort(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Drop for StatsHandle {
    fn drop(&mut self) {
        self.abort();
    }
}

/// Zero-idle-CPU hardware telemetry service driving [`IslandState::GameStrip`].
pub struct StatsService;

impl StatsService {
    /// Spawns the telemetry loop on the current Tokio runtime using [`SystemHardwareSampler`]
    /// and a 1-second sampling interval strictly gated on [`IslandState::GameStrip`].
    pub fn start(
        state_rx: watch::Receiver<IslandState>,
        event_tx: mpsc::Sender<IslandEvent>,
        command_rx: broadcast::Receiver<IslandCommand>,
    ) -> Result<StatsHandle, StatsError> {
        let handle =
            tokio::runtime::Handle::try_current().map_err(|_| StatsError::NoTokioRuntime)?;
        let task = handle.spawn(Self::run(state_rx, event_tx, command_rx));
        Ok(StatsHandle { task: Some(task) })
    }

    /// Runs the telemetry loop asynchronously until [`IslandCommand::Quit`] / `Shutdown`
    /// or channel closure.
    pub async fn run(
        state_rx: watch::Receiver<IslandState>,
        event_tx: mpsc::Sender<IslandEvent>,
        command_rx: broadcast::Receiver<IslandCommand>,
    ) {
        let sampler = SystemHardwareSampler::new();
        Self::run_with_sampler(
            state_rx,
            event_tx,
            command_rx,
            sampler,
            DEFAULT_SAMPLE_INTERVAL,
        )
        .await;
    }

    /// Runs the telemetry loop with a custom [`HardwareSampler`] and cadence (for tests).
    pub async fn run_with_sampler<S: HardwareSampler>(
        mut state_rx: watch::Receiver<IslandState>,
        event_tx: mpsc::Sender<IslandEvent>,
        mut command_rx: broadcast::Receiver<IslandCommand>,
        sampler: S,
        sample_interval: Duration,
    ) {
        info!("hardware stats telemetry service started (idle until GameStrip)");
        let mut sampler_slot = Some(sampler);

        loop {
            // Zero-idle-CPU wait whenever outside `IslandState::GameStrip`.
            while !should_sample_for_state(&state_rx.borrow_and_update()) {
                tokio::select! {
                    biased;
                    cmd = command_rx.recv() => {
                        if should_stop_on_command(cmd) {
                            debug!("stats service stopping while idle");
                            return;
                        }
                    }
                    changed = state_rx.changed() => {
                        if changed.is_err() {
                            debug!("state watch channel closed; stopping stats service");
                            return;
                        }
                    }
                }
            }

            debug!("GameStrip active; starting hardware telemetry sampling loop");
            let mut interval = tokio::time::interval(sample_interval);
            interval.set_missed_tick_behavior(MissedTickBehavior::Skip);

            while should_sample_for_state(&state_rx.borrow_and_update()) {
                tokio::select! {
                    biased;
                    cmd = command_rx.recv() => {
                        if should_stop_on_command(cmd) {
                            debug!("stats service stopping on quit command");
                            return;
                        }
                    }
                    changed = state_rx.changed() => {
                        if changed.is_err() {
                            debug!("state watch channel closed; stopping stats service");
                            return;
                        }
                    }
                    _ = interval.tick() => {
                        let Some(mut active_sampler) = sampler_slot.take() else {
                            return;
                        };
                        match tokio::task::spawn_blocking(move || {
                            let snapshot = active_sampler.sample();
                            (active_sampler, snapshot)
                        })
                        .await
                        {
                            Ok((returned_sampler, snapshot)) => {
                                sampler_slot = Some(returned_sampler);
                                if event_tx
                                    .send(IslandEvent::HardwareStatsUpdated(snapshot))
                                    .await
                                    .is_err()
                                {
                                    debug!("event channel closed; stopping stats service");
                                    return;
                                }
                            }
                            Err(err) => {
                                warn!(error = %err, "hardware telemetry blocking sample task failed");
                                return;
                            }
                        }
                    }
                }
            }

            debug!("GameStrip exited; hardware telemetry returning to 0% idle sleep");
        }
    }
}

fn should_stop_on_command(result: Result<IslandCommand, broadcast::error::RecvError>) -> bool {
    match result {
        Ok(IslandCommand::Quit | IslandCommand::Shutdown) => true,
        Ok(_) => false,
        Err(broadcast::error::RecvError::Closed) => true,
        Err(broadcast::error::RecvError::Lagged(skipped)) => {
            trace!(skipped, "stats service command broadcast lagged");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use veil_core::HardwareStats;

    use super::*;

    struct MockSampler {
        calls: Arc<AtomicUsize>,
    }

    impl HardwareSampler for MockSampler {
        fn sample(&mut self) -> HardwareStats {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            HardwareStats {
                fps: None,
                cpu_percent: u8::try_from(n.min(100)).unwrap_or(100),
                cpu_temp_c: None,
                ram_used_gb: 14.2,
                ram_total_gb: 32.0,
                ram_percent: 44,
                gpu_percent: Some(68),
                gpu_temp_c: Some(64),
                net_down_mbps: 1.0,
                clock_hhmm: "12:09".to_owned(),
            }
        }
    }

    #[tokio::test]
    async fn samples_only_during_game_strip_and_stops_cleanly_on_quit() {
        let (state_tx, state_rx) = watch::channel(IslandState::Collapsed);
        let (event_tx, mut event_rx) = mpsc::channel(16);
        let (cmd_tx, cmd_rx) = broadcast::channel(16);
        let calls = Arc::new(AtomicUsize::new(0));

        let task = tokio::spawn(StatsService::run_with_sampler(
            state_rx,
            event_tx,
            cmd_rx,
            MockSampler {
                calls: Arc::clone(&calls),
            },
            Duration::from_millis(25),
        ));

        // While Collapsed, zero samples must occur (0% idle CPU).
        tokio::time::sleep(Duration::from_millis(70)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(event_rx.try_recv().is_err());

        // Enter GameStrip -> sampling starts immediately and emits HardwareStatsUpdated.
        let _ = state_tx.send(IslandState::GameStrip);
        let first = tokio::time::timeout(Duration::from_millis(250), event_rx.recv()).await;
        assert!(matches!(
            first,
            Ok(Some(IslandEvent::HardwareStatsUpdated(_)))
        ));
        assert!(calls.load(Ordering::SeqCst) >= 1);

        // Leave GameStrip -> sampling stops immediately and count freezes.
        let _ = state_tx.send(IslandState::Collapsed);
        tokio::time::sleep(Duration::from_millis(40)).await;
        let count_after_exit = calls.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(calls.load(Ordering::SeqCst), count_after_exit);

        // Quit command exits cleanly while idle.
        let _ = cmd_tx.send(IslandCommand::Quit);
        let joined = tokio::time::timeout(Duration::from_millis(250), task).await;
        assert!(matches!(joined, Ok(Ok(()))));
    }
}
