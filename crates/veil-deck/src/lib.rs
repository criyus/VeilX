#![forbid(unsafe_code)]

//! On-demand RFC1918 LAN HTTP/WebSocket PC Deck server for Dynamic Island for Windows.
//!
//! Starts closed by default, binds `0.0.0.0:0` only on `IslandCommand::DeckStart`,
//! authenticates clients with a 32-byte constant-time session token, streams shelf
//! files directly via `ReaderStream`, and dispatches remote input through `veil-core`'s
//! [`veil_core::InputInjector`] trait without any direct OS or `windows` dependency.

pub mod error;
pub mod html;
pub mod qr;
pub mod routes;
pub mod security;
pub mod server;

pub use error::DeckError;
pub use qr::{render_qr_ascii, render_qr_svg};
pub use security::{
    build_content_disposition, constant_time_eq, generate_session_token, is_allowed_lan_ip,
};
pub use server::{resolve_lan_ip, DeckController, DeckService, RunningDeckServer};
