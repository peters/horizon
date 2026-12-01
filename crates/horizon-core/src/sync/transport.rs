use std::net::TcpStream;
use std::time::Duration;

use horizon_sync_protocol::{MAX_WS_FRAME_BYTES, MAX_WS_MESSAGE_BYTES, validate_token_format};
use thiserror::Error;
use tungstenite::WebSocket;
use tungstenite::client::IntoClientRequest as _;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::stream::MaybeTlsStream;

#[derive(Debug, Error)]
pub(super) enum SyncTransportError {
    #[error("invalid authentication token")]
    InvalidToken,
    #[error("websocket error: {0}")]
    WebSocket(#[from] Box<tungstenite::Error>),
}

#[must_use]
pub(super) fn ws_transport_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_WS_FRAME_BYTES))
}

pub(super) fn connect_authenticated_ws(
    url: &str,
    token: &str,
) -> Result<WebSocket<MaybeTlsStream<TcpStream>>, SyncTransportError> {
    validate_token_format(token).map_err(|_| SyncTransportError::InvalidToken)?;
    let mut request = url.into_client_request().map_err(Box::new)?;
    let header_value =
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| SyncTransportError::InvalidToken)?;
    request.headers_mut().insert("Authorization", header_value);
    let (ws, _) =
        tungstenite::client::connect_with_config(request, Some(ws_transport_config()), 3).map_err(Box::new)?;
    set_stream_timeouts(&ws, Duration::from_millis(40), Duration::from_secs(5));
    Ok(ws)
}

pub(super) fn set_stream_timeouts(
    ws: &WebSocket<MaybeTlsStream<TcpStream>>,
    read_timeout: Duration,
    write_timeout: Duration,
) {
    match ws.get_ref() {
        MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(Some(read_timeout));
            let _ = tcp.set_write_timeout(Some(write_timeout));
        }
        MaybeTlsStream::Rustls(tls) => {
            let _ = tls.get_ref().set_read_timeout(Some(read_timeout));
            let _ = tls.get_ref().set_write_timeout(Some(write_timeout));
        }
        _ => {}
    }
}
