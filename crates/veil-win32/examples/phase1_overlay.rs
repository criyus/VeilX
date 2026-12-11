use std::error::Error;

use veil_core::{IslandCommand, IslandEvent, StateMachine};
use veil_win32::{OverlayConfig, OverlayWindow};
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

fn main() -> Result<(), Box<dyn Error>> {
    init_tracing();

    info!("starting Phase 1 Dynamic Island overlay prototype (Ctrl+C to exit)");

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let state_machine = StateMachine::new();
    let state_rx = state_machine.subscribe_state();
    let mut event_rx_log = state_machine.subscribe_events();
    let command_tx = state_machine.command_sender();
    let (event_tx, event_rx_in) = mpsc::channel::<IslandEvent>(64);

    let fsm_task = runtime.spawn(state_machine.run(event_rx_in));

    let log_task = runtime.spawn(async move {
        while let Ok(event) = event_rx_log.recv().await {
            info!(?event, "broadcast event observed");
        }
    });

    let overlay = OverlayWindow::new(OverlayConfig::default());
    let overlay_handle = overlay.handle();

    let ctrl_c_handle = overlay_handle.clone();
    let ctrl_c_cmd_tx = command_tx.clone();
    let signal_task = runtime.spawn(async move {
        if let Err(err) = tokio::signal::ctrl_c().await {
            warn!(error = %err, "failed to listen for Ctrl+C signal");
            return;
        }
        info!("Ctrl+C received; shutting down overlay");
        let _ = ctrl_c_cmd_tx.send(IslandCommand::Shutdown).await;
        ctrl_c_handle.request_shutdown();
    });

    let run_result = overlay.run(event_tx, state_rx);

    signal_task.abort();
    if let Err(err) = command_tx.try_send(IslandCommand::Shutdown) {
        warn!(error = %err, "failed to send Shutdown command during teardown");
    }

    runtime.block_on(async move {
        if let Err(err) = fsm_task.await {
            error!(error = %err, "state machine task join failed");
        }
        log_task.abort();
    });

    run_result?;
    Ok(())
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}
