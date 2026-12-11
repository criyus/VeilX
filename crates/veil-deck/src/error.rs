use thiserror::Error;

/// Errors produced by the local PC Deck HTTP/WebSocket server, token generator, and QR renderer.
#[derive(Debug, Error)]
pub enum DeckError {
    /// Operating system CSPRNG failed while generating the 32-byte session token.
    #[error("cryptographic RNG failure: {0}")]
    RngFailed(String),

    /// Failed to encode the session URL into a QR code.
    #[error("QR code generation failed: {0}")]
    QrGeneration(String),

    /// Failed to bind TCP listener on `0.0.0.0:0`.
    #[error("failed to bind PC Deck TCP listener: {0}")]
    BindFailed(#[source] std::io::Error),

    /// Failed to query bound ephemeral port from the TCP listener.
    #[error("failed to query local listener address: {0}")]
    LocalAddrFailed(#[source] std::io::Error),

    /// HTTP/WebSocket server terminated with an I/O error.
    #[error("PC Deck server error: {0}")]
    ServerFailed(#[source] std::io::Error),
}
