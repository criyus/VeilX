use std::path::PathBuf;
use std::sync::Arc;

use veil_core::{IslandCommand, IslandEvent};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tracing::{debug, trace};

use crate::error::ClipboardError;
use crate::win32_clip::{Win32ClipboardWorker, WorkerCommand};

/// Handle to the running clipboard history service and Win32 listener thread.
pub struct ClipboardHandle {
    cmd_task: Option<JoinHandle<()>>,
    worker: Option<Arc<Win32ClipboardWorker>>,
}

impl ClipboardHandle {
    /// Gracefully stops the command forwarder task and Win32 clipboard listener thread.
    pub fn shutdown(mut self) {
        if let Some(task) = self.cmd_task.take() {
            task.abort();
        }
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
    }
}

impl Drop for ClipboardHandle {
    fn drop(&mut self) {
        if let Some(task) = self.cmd_task.take() {
            task.abort();
        }
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
    }
}

/// Entrypoint for OpenNotch's event-driven clipboard history service.
pub struct ClipboardService;

impl ClipboardService {
    /// Starts the zero-polling Win32 clipboard listener backed by SQLite at `db_path`,
    /// immediately publishes existing history via [`IslandEvent::ClipboardUpdated`],
    /// and routes clipboard [`IslandCommand`]s until `Quit` / `Shutdown`.
    pub fn start(
        db_path: PathBuf,
        event_tx: mpsc::Sender<IslandEvent>,
        mut command_rx: broadcast::Receiver<IslandCommand>,
    ) -> Result<ClipboardHandle, ClipboardError> {
        let rt = tokio::runtime::Handle::try_current()
            .map_err(|_| ClipboardError::NoTokioRuntime)?;
        let worker = Arc::new(Win32ClipboardWorker::start(db_path, event_tx)?);
        let worker_for_cmds = Arc::clone(&worker);

        let cmd_task = rt.spawn(async move {
            loop {
                match command_rx.recv().await {
                    Ok(IslandCommand::ClipboardCopyItem(id)) => {
                        worker_for_cmds.send_command(WorkerCommand::CopyItem(id));
                    }
                    Ok(IslandCommand::ClipboardTogglePin(id)) => {
                        worker_for_cmds.send_command(WorkerCommand::TogglePin(id));
                    }
                    Ok(IslandCommand::ClipboardDeleteItem(id)) => {
                        worker_for_cmds.send_command(WorkerCommand::DeleteItem(id));
                    }
                    Ok(IslandCommand::ClipboardClearUnpinned) => {
                        worker_for_cmds.send_command(WorkerCommand::ClearUnpinned);
                    }
                    Ok(IslandCommand::Quit | IslandCommand::Shutdown) => {
                        debug!("clipboard command router stopping on Quit/Shutdown");
                        break;
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        trace!(skipped, "clipboard command receiver lagged");
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        debug!("command channel closed; stopping clipboard command router");
                        break;
                    }
                }
            }
        });

        Ok(ClipboardHandle {
            cmd_task: Some(cmd_task),
            worker: Some(worker),
        })
    }
}
