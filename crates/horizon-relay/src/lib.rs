#![forbid(unsafe_code)]

//! Hardened WebSocket and SQLite scrollback relay for Horizon Sync.
//!
//! Security and transport invariants:
//! - Every WebSocket upgrade requires `Authorization: Bearer <token>` matching the
//!   configured relay secret in constant time before any WebSocket frame is read,
//!   followed by a bounded `HostHello` or `ClientHello` frame check.
//! - Non-loopback TCP binds require an explicitly configured token; plaintext `ws://`
//!   over untrusted networks is unsupported and requires TLS termination (`wss://`) or
//!   a private encrypted tunnel (such as Tailscale or SSH port forwarding).
//! - Secret tokens are redacted from `Debug` output and zeroized on drop, and raw
//!   `tungstenite` trace logging is suppressed so handshake headers are never logged.

pub mod server;
pub mod store;

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

use horizon_sync_protocol::{MAX_WS_FRAME_BYTES, MAX_WS_MESSAGE_BYTES, ProtocolValidationError, validate_token_format};
use thiserror::Error;
use tungstenite::client::IntoClientRequest as _;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::WebSocketConfig;
use zeroize::Zeroize as _;

pub use horizon_sync_protocol::token_matches;
pub use server::{RelayHandle, start_relay};
pub use store::{CatchUp, RelayStore};

#[derive(Debug, Error)]
pub enum RelayError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("websocket error: {0}")]
    WebSocket(#[from] Box<tungstenite::Error>),
    #[error("protocol validation error: {0}")]
    Protocol(#[from] ProtocolValidationError),
    #[error("invalid configuration: {0}")]
    Config(String),
}

pub type Result<T> = std::result::Result<T, RelayError>;

#[derive(Clone)]
pub struct RelayConfig {
    pub listen: SocketAddr,
    pub db_path: PathBuf,
    pub token: String,
    pub token_is_explicit: bool,
}

impl RelayConfig {
    #[must_use]
    pub fn new(listen: SocketAddr, db_path: PathBuf, token: String) -> Self {
        Self {
            listen,
            db_path,
            token,
            token_is_explicit: true,
        }
    }

    /// Validate token strength and non-loopback bind safety.
    ///
    /// # Errors
    /// Returns [`RelayError::Config`] if the token fails format/length validation or if a
    /// non-loopback listener does not have an explicitly configured token.
    pub fn validate(&self) -> Result<()> {
        validate_token_format(&self.token).map_err(|err| RelayError::Config(err.to_string()))?;
        if !self.listen.ip().is_loopback() && !self.token_is_explicit {
            return Err(RelayError::Config(
                "non-loopback --listen requires an explicit authentication token via HORIZON_RELAY_TOKEN or an existing private --token-file".to_string(),
            ));
        }
        Ok(())
    }
}

impl fmt::Debug for RelayConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelayConfig")
            .field("listen", &self.listen)
            .field("db_path", &self.db_path)
            .field("token", &"[REDACTED]")
            .field("token_is_explicit", &self.token_is_explicit)
            .finish()
    }
}

impl Drop for RelayConfig {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

/// Shared bounded `WebSocketConfig` enforced on every relay connection.
#[must_use]
pub fn ws_transport_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_WS_FRAME_BYTES))
        .accept_unmasked_frames(false)
}

/// Extract the token portion from an HTTP `Authorization: Bearer <token>` header value.
#[must_use]
pub fn extract_bearer_token(header_value: &str) -> Option<&str> {
    let (scheme, rest) = header_value.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    (!token.is_empty()).then_some(token)
}

/// Build an authenticated WebSocket client request with `Authorization: Bearer <token>`.
///
/// # Errors
/// Returns [`RelayError::Config`] or [`RelayError::WebSocket`] if the URL or token header is invalid.
pub fn build_authenticated_ws_request(url: &str, token: &str) -> Result<tungstenite::http::Request<()>> {
    validate_token_format(token).map_err(|err| RelayError::Config(err.to_string()))?;
    let mut request = url.into_client_request().map_err(Box::new)?;
    let header_val = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| RelayError::Config("invalid characters in bearer token".to_string()))?;
    request.headers_mut().insert("Authorization", header_val);
    Ok(request)
}

/// Suppress `tungstenite` trace-level frame/header dumps so `Authorization` headers never reach logs.
#[must_use]
pub fn recordable_log_target(metadata: &tracing::Metadata<'_>) -> bool {
    let target = metadata.target();
    !(target == "tungstenite" || target.starts_with("tungstenite::"))
}
