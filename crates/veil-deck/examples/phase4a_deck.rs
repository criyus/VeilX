use std::error::Error;
use std::path::PathBuf;
use std::sync::Arc;

use veil_core::{
    CoreError, DeckInputEvent, InputInjector, IslandCommand, IslandEvent, ShelfItem, StateMachine,
};
use veil_deck::{render_qr_ascii, DeckController};
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

struct LoggingInputInjector;

impl InputInjector for LoggingInputInjector {
    fn inject(&self, event: DeckInputEvent) -> Result<(), CoreError> {
        info!(?event, "received Deck input event (dry-run logger)");
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    init_tracing();

    info!("starting Phase 4A PC Deck prototype (LoggingInputInjector mode)");

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    runtime.block_on(async {
        let state_machine = StateMachine::new();
        let mut event_rx_log = state_machine.subscribe_events();
        let command_rx_deck = state_machine.subscribe_commands();
        let shelf_rx = state_machine.subscribe_shelf();
        let command_tx = state_machine.command_sender();
        let (event_tx, event_rx_in) = mpsc::channel::<IslandEvent>(64);

        let injector: Arc<dyn InputInjector> = Arc::new(LoggingInputInjector);
        let deck_task = tokio::spawn(DeckController::run(
            injector,
            event_tx.clone(),
            command_tx.clone(),
            command_rx_deck,
            shelf_rx,
        ));
        let fsm_task = tokio::spawn(state_machine.run(event_rx_in));

        // Seed 1 sample shelf file for testing mobile downloads.
        let sample_path = resolve_sample_file().await?;
        let size_bytes = tokio::fs::metadata(&sample_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        let sample_name = sample_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "sample.txt".to_owned());

        let _ = event_tx
            .send(IslandEvent::ShelfFilesDropped(vec![ShelfItem {
                id: 1,
                path: sample_path.clone(),
                file_name: sample_name,
                size_bytes,
                is_dir: false,
            }]))
            .await;

        let logger_task = tokio::spawn(async move {
            while let Ok(event) = event_rx_log.recv().await {
                match event {
                    IslandEvent::DeckStarted(session) => {
                        info!(url = %session.url, port = session.port, "PC Deck started");
                        println!("\n=== OpenNotch PC Deck URL ===\n{}\n", session.url);
                        match render_qr_ascii(&session.url) {
                            Ok(qr) => println!("{qr}\n"),
                            Err(err) => warn!(error = %err, "failed to render terminal QR code"),
                        }
                        println!("Scan the QR code from your phone on the same Wi-Fi LAN (Ctrl+C to stop).");
                    }
                    IslandEvent::DeckStopped => info!("PC Deck stopped"),
                    IslandEvent::DeckClientConnected(peer) => info!(%peer, "client connected"),
                    IslandEvent::DeckClientDisconnected(peer) => info!(%peer, "client disconnected"),
                    other => info!(?other, "island event"),
                }
            }
        });

        let _ = command_tx.send(IslandCommand::DeckStart).await;

        if let Err(err) = tokio::signal::ctrl_c().await {
            warn!(error = %err, "failed to listen for Ctrl+C");
        }
        info!("Ctrl+C received; stopping PC Deck");

        let _ = command_tx.send(IslandCommand::DeckStop).await;
        let _ = command_tx.send(IslandCommand::Shutdown).await;

        if let Err(err) = deck_task.await {
            error!(error = %err, "PC Deck controller task failed");
        }
        if let Err(err) = fsm_task.await {
            error!(error = %err, "FSM task failed");
        }
        logger_task.abort();

        Ok::<(), Box<dyn Error>>(())
    })
}

async fn resolve_sample_file() -> Result<PathBuf, std::io::Error> {
    let arch_doc = PathBuf::from("docs/ARCHITECTURE.md");
    if tokio::fs::try_exists(&arch_doc).await.unwrap_or(false) {
        return Ok(arch_doc);
    }
    let fallback = std::env::temp_dir().join("opennotch_phase4a_sample.txt");
    tokio::fs::write(
        &fallback,
        b"OpenNotch Phase 4A sample file for mobile LAN download.\n",
    )
    .await?;
    Ok(fallback)
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}
