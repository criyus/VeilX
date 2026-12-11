use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use veil_core::{DeckSessionInfo, InputInjector, IslandCommand, IslandEvent, ShelfItem};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::error::DeckError;
use crate::qr::render_qr_svg;
use crate::routes::{build_router, AppState};
use crate::security::{generate_session_token, is_rfc1918_v4};

/// Handle for a running ephemeral PC Deck HTTP/WebSocket server instance.
pub struct RunningDeckServer {
    session: DeckSessionInfo,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl RunningDeckServer {
    /// Returns the active session metadata (URL, token, port, and SVG QR code).
    pub const fn session(&self) -> &DeckSessionInfo {
        &self.session
    }

    /// Gracefully stops the HTTP/WebSocket server and waits for its task to exit.
    pub async fn stop(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Err(err) = self.task.await {
            warn!(error = %err, "PC Deck server task exited with join error");
        }
        info!("PC Deck server stopped");
    }
}

/// On-demand PC Deck HTTP/WebSocket server builder.
pub struct DeckService;

impl DeckService {
    /// Binds `0.0.0.0:0`, generates a 32-byte cryptographic session token and QR code,
    /// and starts serving LAN requests until [`RunningDeckServer::stop`] is called.
    pub async fn start_once(
        injector: Arc<dyn InputInjector>,
        event_tx: mpsc::Sender<IslandEvent>,
        command_tx: mpsc::Sender<IslandCommand>,
        shelf_rx: watch::Receiver<Vec<ShelfItem>>,
    ) -> Result<RunningDeckServer, DeckError> {
        let lan_ip = resolve_lan_ip();
        Self::start_with_bind_addr(
            SocketAddr::from(([0, 0, 0, 0], 0)),
            lan_ip,
            injector,
            event_tx,
            command_tx,
            shelf_rx,
        )
        .await
    }

    async fn start_with_bind_addr(
        bind_addr: SocketAddr,
        advertised_ip: IpAddr,
        injector: Arc<dyn InputInjector>,
        event_tx: mpsc::Sender<IslandEvent>,
        command_tx: mpsc::Sender<IslandCommand>,
        shelf_rx: watch::Receiver<Vec<ShelfItem>>,
    ) -> Result<RunningDeckServer, DeckError> {
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(DeckError::BindFailed)?;
        let local_addr = listener.local_addr().map_err(DeckError::LocalAddrFailed)?;
        let port = local_addr.port();

        let token = generate_session_token()?;
        let host = match advertised_ip {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => format!("[{v6}]"),
        };
        let url = format!("http://{host}:{port}/?token={token}");
        let qr_svg = render_qr_svg(&url)?;

        let session = DeckSessionInfo {
            url,
            token: token.clone(),
            port,
            qr_svg,
        };

        let app = build_router(AppState {
            token: Arc::new(token),
            injector,
            event_tx,
            command_tx,
            shelf_rx,
        });

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let service = app.into_make_service_with_connect_info::<SocketAddr>();
            let server = axum::serve(listener, service).with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            });
            if let Err(err) = server.await {
                warn!(error = %err, "PC Deck HTTP server terminated with error");
            }
        });

        info!(port, advertised_ip = %advertised_ip, "PC Deck server listening");
        Ok(RunningDeckServer {
            session,
            shutdown_tx: Some(shutdown_tx),
            task,
        })
    }
}

/// Command-driven PC Deck lifecycle controller.
///
/// No listening socket is opened at startup; the server only starts upon receiving
/// [`IslandCommand::DeckStart`] and shuts down on [`IslandCommand::DeckStop`] or
/// [`IslandCommand::Shutdown`].
pub struct DeckController;

impl DeckController {
    /// Runs the PC Deck command loop until [`IslandCommand::Shutdown`] or channel closure.
    pub async fn run(
        injector: Arc<dyn InputInjector>,
        event_tx: mpsc::Sender<IslandEvent>,
        command_tx: mpsc::Sender<IslandCommand>,
        mut command_rx: broadcast::Receiver<IslandCommand>,
        shelf_rx: watch::Receiver<Vec<ShelfItem>>,
    ) {
        debug!("PC Deck controller initialized (server closed by default)");
        let mut active: Option<RunningDeckServer> = None;

        loop {
            match command_rx.recv().await {
                Ok(IslandCommand::DeckStart) => {
                    if let Some(running) = active.as_ref() {
                        debug!(port = running.session().port, "PC Deck already running");
                        continue;
                    }
                    match DeckService::start_once(
                        Arc::clone(&injector),
                        event_tx.clone(),
                        command_tx.clone(),
                        shelf_rx.clone(),
                    )
                    .await
                    {
                        Ok(server) => {
                            let info = server.session().clone();
                            active = Some(server);
                            let _ = event_tx.send(IslandEvent::DeckStarted(info)).await;
                        }
                        Err(err) => {
                            warn!(error = %err, "failed to start PC Deck server");
                        }
                    }
                }
                Ok(IslandCommand::DeckStop) => {
                    if let Some(server) = active.take() {
                        server.stop().await;
                        let _ = event_tx.send(IslandEvent::DeckStopped).await;
                    }
                }
                Ok(IslandCommand::Shutdown | IslandCommand::Quit) => {
                    debug!("PC Deck controller received Shutdown/Quit");
                    if let Some(server) = active.take() {
                        server.stop().await;
                        let _ = event_tx.send(IslandEvent::DeckStopped).await;
                    }
                    break;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!(skipped, "PC Deck command receiver lagged; continuing");
                }
                Err(broadcast::error::RecvError::Closed) => {
                    debug!("command channel closed; stopping PC Deck controller");
                    if let Some(server) = active.take() {
                        server.stop().await;
                    }
                    break;
                }
            }
        }
    }
}

/// Resolves the preferred RFC1918 local LAN IPv4 address, falling back to `127.0.0.1`.
pub fn resolve_lan_ip() -> IpAddr {
    if let Ok(IpAddr::V4(v4)) = local_ip_address::local_ip() {
        if is_rfc1918_v4(v4) {
            return IpAddr::V4(v4);
        }
    }

    if let Ok(interfaces) = local_ip_address::list_afinet_netifas() {
        for (_name, ip) in interfaces {
            if let IpAddr::V4(v4) = ip {
                if is_rfc1918_v4(v4) {
                    return IpAddr::V4(v4);
                }
            }
        }
    }

    warn!("no RFC1918 LAN IPv4 interface found; falling back to 127.0.0.1");
    IpAddr::V4(Ipv4Addr::LOCALHOST)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use veil_core::{CoreError, DeckInputEvent};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    use super::*;

    struct RecordingInjector {
        events: Mutex<Vec<DeckInputEvent>>,
    }

    impl RecordingInjector {
        fn new() -> Self {
            Self {
                events: Mutex::new(Vec::new()),
            }
        }
    }

    impl InputInjector for RecordingInjector {
        fn inject(&self, event: DeckInputEvent) -> Result<(), CoreError> {
            if let Ok(mut guard) = self.events.lock() {
                guard.push(event);
            }
            Ok(())
        }
    }

    async fn http_get(port: u16, path_and_query: &str) -> std::io::Result<(String, Vec<u8>)> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
        let req = format!(
            "GET {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).await?;

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;

        let sep = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| std::io::Error::other("missing HTTP header terminator"))?;
        let head = String::from_utf8_lossy(&raw[..sep]).into_owned();
        let body = raw[sep + 4..].to_vec();
        Ok((head, body))
    }

    #[tokio::test]
    async fn server_enforces_token_and_streams_shelf_file() -> Result<(), Box<dyn std::error::Error>>
    {
        let temp_dir = std::env::temp_dir();
        let file_path = temp_dir.join(format!("opennotch_deck_test_{}.txt", std::process::id()));
        let expected_bytes = b"OpenNotch Phase 4A streaming test payload - 1234567890!";
        tokio::fs::write(&file_path, expected_bytes).await?;

        let injector = Arc::new(RecordingInjector::new());
        let (event_tx, _event_rx) = mpsc::channel(16);
        let (command_tx, _command_rx) = mpsc::channel(16);
        let shelf_item = ShelfItem {
            id: 7,
            path: file_path.clone(),
            file_name: "rapor örneği.txt".to_owned(),
            size_bytes: u64::try_from(expected_bytes.len()).unwrap_or(0),
            is_dir: false,
        };
        let (_shelf_tx, shelf_rx) = watch::channel(vec![shelf_item]);

        let server = DeckService::start_with_bind_addr(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            injector,
            event_tx,
            command_tx,
            shelf_rx,
        )
        .await?;

        let port = server.session().port;
        let token = server.session().token.clone();

        // Missing or wrong token must be rejected with 401 Unauthorized.
        let (head_no_auth, _) = http_get(port, "/").await?;
        assert!(head_no_auth.starts_with("HTTP/1.1 401"));

        let (head_bad_auth, _) = http_get(port, "/api/shelf?token=deadbeef").await?;
        assert!(head_bad_auth.starts_with("HTTP/1.1 401"));

        // Valid token renders embedded HTML page.
        let (head_ok, body_ok) = http_get(port, &format!("/?token={token}")).await?;
        assert!(head_ok.starts_with("HTTP/1.1 200"));
        assert!(String::from_utf8_lossy(&body_ok).contains("VeilX PC Deck"));

        // Valid token lists shelf JSON.
        let (head_list, body_list) = http_get(port, &format!("/api/shelf?token={token}")).await?;
        assert!(head_list.starts_with("HTTP/1.1 200"));
        assert!(String::from_utf8_lossy(&body_list).contains("rapor örneği.txt"));

        // Valid token streams exact file bytes without buffering in RAM.
        let (head_dl, body_dl) =
            http_get(port, &format!("/api/shelf/7/download?token={token}")).await?;
        assert!(head_dl.starts_with("HTTP/1.1 200"));
        assert!(head_dl.to_ascii_lowercase().contains("content-disposition: attachment;"));
        assert_eq!(body_dl.as_slice(), expected_bytes);

        server.stop().await;
        let _ = tokio::fs::remove_file(&file_path).await;
        Ok(())
    }
}
