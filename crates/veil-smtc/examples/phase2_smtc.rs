use std::error::Error;
use std::io::{self, BufRead};
use std::thread;

use veil_core::{IslandCommand, IslandEvent, StateMachine};
use veil_smtc::SmtcService;
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

fn main() -> Result<(), Box<dyn Error>> {
    init_tracing();

    info!("starting Phase 2 SMTC listener & controller");
    info!("commands: [p] play/pause | [n] next | [b] previous | [q] quit");

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let state_machine = StateMachine::new();
    let mut state_rx = state_machine.subscribe_state();
    let mut event_rx_log = state_machine.subscribe_events();
    let command_rx_smtc = state_machine.subscribe_commands();
    let command_tx = state_machine.command_sender();
    let (event_tx, event_rx_in) = mpsc::channel::<IslandEvent>(64);

    let smtc_handle = SmtcService::start(event_tx, command_rx_smtc)?;

    let fsm_task = runtime.spawn(state_machine.run(event_rx_in));

    let event_logger = runtime.spawn(async move {
        while let Ok(event) = event_rx_log.recv().await {
            match event {
                IslandEvent::MediaUpdated(meta) => {
                    info!(
                        title = %meta.title,
                        artist = %meta.artist,
                        album = %meta.album,
                        app_id = %meta.app_id,
                        thumbnail_hash = ?meta.thumbnail_hash,
                        "media metadata updated"
                    );
                }
                IslandEvent::MediaPlaybackChanged(status) => {
                    info!(?status, "media playback status changed");
                }
                IslandEvent::MediaThumbnailUpdated(thumb) => {
                    info!(
                        sha256 = %thumb.hash,
                        bytes = thumb.bytes.len(),
                        "media thumbnail cached"
                    );
                }
                other => {
                    info!(?other, "island event");
                }
            }
        }
    });

    let state_logger = runtime.spawn(async move {
        info!(state = ?*state_rx.borrow(), "initial FSM state");
        while state_rx.changed().await.is_ok() {
            info!(state = ?*state_rx.borrow_and_update(), "FSM state changed");
        }
    });

    let ctrl_c_cmd_tx = command_tx.clone();
    let signal_task = runtime.spawn(async move {
        if let Err(err) = tokio::signal::ctrl_c().await {
            warn!(error = %err, "failed to listen for Ctrl+C");
            return;
        }
        info!("Ctrl+C received; shutting down Phase 2 SMTC example");
        let _ = ctrl_c_cmd_tx.send(IslandCommand::Shutdown).await;
    });

    let stdin_cmd_tx = command_tx.clone();
    if let Err(err) = thread::Builder::new()
        .name("phase2-stdin".to_owned())
        .spawn(move || {
            let stdin = io::stdin();
            for line_res in stdin.lock().lines() {
                let Ok(line) = line_res else {
                    break;
                };
                match line.trim().to_ascii_lowercase().as_str() {
                    "p" => {
                        info!("sending MediaPlayPause");
                        if stdin_cmd_tx
                            .blocking_send(IslandCommand::MediaPlayPause)
                            .is_err()
                        {
                            break;
                        }
                    }
                    "n" => {
                        info!("sending MediaNext");
                        if stdin_cmd_tx
                            .blocking_send(IslandCommand::MediaNext)
                            .is_err()
                        {
                            break;
                        }
                    }
                    "b" => {
                        info!("sending MediaPrevious");
                        if stdin_cmd_tx
                            .blocking_send(IslandCommand::MediaPrevious)
                            .is_err()
                        {
                            break;
                        }
                    }
                    "q" => {
                        info!("quit requested; shutting down");
                        let _ = stdin_cmd_tx.blocking_send(IslandCommand::Shutdown);
                        break;
                    }
                    "" => {}
                    other => {
                        info!(input = %other, "unknown command; use p, n, b, or q");
                    }
                }
            }
        })
    {
        warn!(error = %err, "failed to spawn stdin command reader thread");
    }

    runtime.block_on(async move {
        if let Err(err) = fsm_task.await {
            error!(error = %err, "state machine task join failed");
        }
        signal_task.abort();
        event_logger.abort();
        state_logger.abort();
    });

    smtc_handle.shutdown();
    info!("Phase 2 SMTC example exited cleanly");
    Ok(())
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}
