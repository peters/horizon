mod publisher;

use std::fmt;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use horizon_sync_protocol::{
    Attention as SyncAttention, PanelKind as SyncPanelKind, PanelSummary as SyncPanelSummary,
    WorkspaceSummary as SyncWorkspaceSummary,
};
use horizon_sync_protocol::{
    DeviceRole, EnvelopePayload, HELLO_TIMEOUT_MS, Hello, MAX_FRAME_BYTES, MAX_LABEL_CHARS, PING_INTERVAL_MS,
    PROTOCOL_VERSION, ProtocolValidationError, SILENCE_TIMEOUT_MS, SyncEnvelope, Welcome, WireCodecError,
    decode_and_sanitize_envelope, encode_envelope, sanitize_label, validate_sync_id, validate_token_format,
};
use socket2::{SockRef, TcpKeepalive};
use thiserror::Error;
use tungstenite::client::{IntoClientRequest as _, client_with_config};
use tungstenite::http::HeaderValue;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};
use url::Url;
use zeroize::Zeroizing;

use crate::terminal::SyncTerminalHandle;

#[derive(Debug, Error)]
pub enum SyncPublisherError {
    #[error("invalid hub URL: {0}")]
    InvalidUrl(String),
    #[error("invalid publisher timing configuration: {0}")]
    InvalidTiming(&'static str),
    #[error(transparent)]
    Validation(#[from] ProtocolValidationError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("websocket error: {0}")]
    WebSocket(#[from] Box<tungstenite::Error>),
    #[error("wire codec error: {0}")]
    Codec(#[from] WireCodecError),
    #[error("hub handshake failed: {0}")]
    Handshake(String),
}

#[derive(Clone)]
pub struct SyncPublisherConfig {
    pub hub_url: String,
    pub bearer_token: Zeroizing<String>,
    pub device_id: String,
    pub node_id: String,
    pub display_name: String,
    pub color_idx: u32,
    pub ping_interval: Duration,
    pub silence_timeout: Duration,
    pub hello_timeout: Duration,
    pub poll_interval: Duration,
    pub reconnect_min: Duration,
    pub reconnect_max: Duration,
}

impl fmt::Debug for SyncPublisherConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncPublisherConfig")
            .field("hub_url", &self.hub_url)
            .field("bearer_token", &"[REDACTED]")
            .field("node_id", &self.node_id)
            .finish_non_exhaustive()
    }
}

impl SyncPublisherConfig {
    #[must_use]
    pub fn new(
        hub_url: impl Into<String>,
        bearer_token: impl Into<String>,
        device_id: impl Into<String>,
        node_id: impl Into<String>,
        display_name: impl Into<String>,
    ) -> Self {
        Self {
            hub_url: hub_url.into(),
            bearer_token: Zeroizing::new(bearer_token.into()),
            device_id: device_id.into(),
            node_id: node_id.into(),
            display_name: display_name.into(),
            color_idx: 0,
            ping_interval: Duration::from_millis(PING_INTERVAL_MS),
            silence_timeout: Duration::from_millis(SILENCE_TIMEOUT_MS),
            hello_timeout: Duration::from_millis(HELLO_TIMEOUT_MS),
            poll_interval: Duration::from_millis(40),
            reconnect_min: Duration::from_millis(500),
            reconnect_max: Duration::from_secs(30),
        }
    }

    /// # Errors
    /// Returns [`SyncPublisherError`] when the URL, token, identifiers, or timers are invalid.
    pub fn validate(&self) -> Result<(), SyncPublisherError> {
        let parsed = Url::parse(&self.hub_url).map_err(|e| SyncPublisherError::InvalidUrl(e.to_string()))?;
        match parsed.scheme() {
            "ws" if parsed.host_str().is_some_and(|h| !h.is_empty()) => {}
            "ws" => return Err(SyncPublisherError::InvalidUrl("missing host".into())),
            "wss" => return Err(SyncPublisherError::InvalidUrl("wss:// requires TLS proxy".into())),
            other => return Err(SyncPublisherError::InvalidUrl(format!("unsupported scheme '{other}'"))),
        }
        validate_token_format(&self.bearer_token)?;
        validate_sync_id(&self.device_id, "device_id")?;
        validate_sync_id(&self.node_id, "node_id")?;
        let (p, r) = (self.ping_interval, self.reconnect_min);
        let zero = [p, self.hello_timeout, self.poll_interval, r].contains(&Duration::ZERO);
        if zero || self.silence_timeout <= p || self.reconnect_max < r {
            return Err(SyncPublisherError::InvalidTiming("invalid timer bounds"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncActivePrompt {
    pub prompt_id: String,
    pub label: String,
    pub approve_bytes: Vec<u8>,
    pub reject_bytes: Vec<u8>,
}

#[derive(Clone)]
pub struct SyncPanelRegistration {
    pub summary: SyncPanelSummary,
    pub active_prompt: Option<SyncActivePrompt>,
    pub terminal: Option<SyncTerminalHandle>,
}

impl SyncPanelRegistration {
    #[must_use]
    pub fn new(
        panel_id: impl Into<String>,
        workspace_id: impl Into<String>,
        name: impl Into<String>,
        kind: SyncPanelKind,
        terminal: Option<SyncTerminalHandle>,
    ) -> Self {
        let summary = SyncPanelSummary {
            panel_id: panel_id.into(),
            workspace_id: workspace_id.into(),
            name: name.into(),
            kind: kind as i32,
            ..Default::default()
        };
        Self {
            summary,
            active_prompt: None,
            terminal,
        }
    }
}

#[derive(Clone, Default)]
pub struct SyncNodeCatalog {
    pub workspaces: Vec<SyncWorkspaceSummary>,
    pub panels: Vec<SyncPanelRegistration>,
}

#[derive(Default)]
pub(crate) struct PublisherSlot {
    pub(crate) catalog: Mutex<Option<SyncNodeCatalog>>,
    pub(crate) stop: AtomicBool,
    pub(crate) condvar: Condvar,
}

impl PublisherSlot {
    pub(crate) fn catalog_lock(&self) -> std::sync::MutexGuard<'_, Option<SyncNodeCatalog>> {
        self.catalog.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

/// Off-UI-thread node publisher streaming catalog metadata, grid-backed scrollback,
/// and latest screens to a `horizon-hub` instance while routing `ClientInput` frames.
pub struct SyncPublisher {
    slot: Arc<PublisherSlot>,
    worker: Option<JoinHandle<()>>,
}

impl SyncPublisher {
    /// # Errors
    /// Returns [`SyncPublisherError`] if `config` is invalid or thread spawning fails.
    pub fn start(config: SyncPublisherConfig) -> Result<Self, SyncPublisherError> {
        config.validate()?;
        let slot = Arc::new(PublisherSlot::default());
        let bg = Arc::clone(&slot);
        let worker = std::thread::Builder::new()
            .name("horizon-sync-pub".into())
            .spawn(move || publisher::run_publisher_worker(&config, &bg))?;
        Ok(Self {
            slot,
            worker: Some(worker),
        })
    }

    pub fn set_catalog(&self, catalog: SyncNodeCatalog) {
        *self.slot.catalog_lock() = Some(catalog);
        self.slot.condvar.notify_all();
    }

    pub fn notify_output(&self) {
        self.slot.condvar.notify_all();
    }

    #[must_use]
    pub fn shutdown(&mut self, timeout: Duration) -> bool {
        self.slot.stop.store(true, Ordering::Release);
        self.slot.condvar.notify_all();
        let Some(handle) = self.worker.take() else { return true };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let _ = (handle.join(), tx.send(()));
        });
        rx.recv_timeout(timeout).is_ok()
    }
}

impl Drop for SyncPublisher {
    fn drop(&mut self) {
        self.slot.stop.store(true, Ordering::Release);
        self.slot.condvar.notify_all();
    }
}

pub(crate) fn send_payload(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) -> Result<(), SyncPublisherError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    ws.send(Message::Binary(bytes.into())).map_err(Box::new)?;
    Ok(())
}

pub(crate) fn connect_node_ws(
    cfg: &SyncPublisherConfig,
    known_store_id: &str,
) -> Result<(WebSocket<TcpStream>, Welcome), SyncPublisherError> {
    let parsed = Url::parse(&cfg.hub_url).map_err(|e| SyncPublisherError::InvalidUrl(e.to_string()))?;
    let stream = connect_any(&parsed.socket_addrs(|| Some(80))?, cfg.hello_timeout)?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(cfg.hello_timeout));
    let _ = stream.set_write_timeout(Some(cfg.hello_timeout));
    let ka = TcpKeepalive::new().with_time(Duration::from_secs(15));
    let _ = SockRef::from(&stream).set_tcp_keepalive(&ka.with_interval(Duration::from_secs(5)));

    let mut req = cfg.hub_url.as_str().into_client_request().map_err(Box::new)?;
    let hdr = format!("Bearer {}", cfg.bearer_token.as_str());
    let mut auth = HeaderValue::from_str(&hdr).map_err(|_| SyncPublisherError::Handshake("invalid auth".into()))?;
    auth.set_sensitive(true);
    req.headers_mut().insert("Authorization", auth);

    let cap = MAX_FRAME_BYTES.saturating_add(4_096);
    let mut ws_cfg = WebSocketConfig::default();
    ws_cfg.max_message_size = Some(cap);
    ws_cfg.max_frame_size = Some(cap);
    let (mut ws, _) =
        client_with_config(req, stream, Some(ws_cfg)).map_err(|e| SyncPublisherError::Handshake(e.to_string()))?;

    let clean = sanitize_label(&cfg.display_name, MAX_LABEL_CHARS);
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: cfg.device_id.clone(),
        node_id: cfg.node_id.clone(),
        display_name: if clean.is_empty() { cfg.node_id.clone() } else { clean },
        color_idx: cfg.color_idx,
        role: DeviceRole::Full as i32,
        capabilities: vec!["line_log_v2".into(), "paged_scrollback_v2".into()],
        known_store_id: known_store_id.to_string(),
    };
    send_payload(&mut ws, EnvelopePayload::Hello(hello))?;
    let welcome = await_welcome(&mut ws, cfg.hello_timeout)?;

    let (min_r, max_r) = (Duration::from_millis(5), Duration::from_millis(25));
    let (min_w, max_w) = (Duration::from_millis(50), Duration::from_secs(2));
    let sock = ws.get_ref();
    let _ = sock.set_read_timeout(Some(cfg.poll_interval.clamp(min_r, max_r)));
    let _ = sock.set_write_timeout(Some(cfg.silence_timeout.clamp(min_w, max_w)));
    Ok((ws, welcome))
}

fn connect_any(addrs: &[SocketAddr], timeout: Duration) -> Result<TcpStream, std::io::Error> {
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(addr, timeout) {
            Ok(stream) => return Ok(stream),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::new(ErrorKind::AddrNotAvailable, "no resolved hub address")))
}

fn await_welcome(ws: &mut WebSocket<TcpStream>, timeout: Duration) -> Result<Welcome, SyncPublisherError> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(bytes)) => match decode_and_sanitize_envelope(&bytes)?.payload {
                Some(EnvelopePayload::Welcome(w)) => {
                    let full = DeviceRole::try_from(w.role).ok() == Some(DeviceRole::Full);
                    if w.protocol_version != PROTOCOL_VERSION || !full {
                        return Err(SyncPublisherError::Handshake("incompatible Welcome".into()));
                    }
                    return Ok(w);
                }
                Some(EnvelopePayload::Error(e)) => {
                    return Err(SyncPublisherError::Handshake(format!("{}: {}", e.code, e.message)));
                }
                _ => {}
            },
            Ok(Message::Ping(_)) => {
                let _ = ws.flush();
            }
            Ok(Message::Close(_)) => return Err(SyncPublisherError::Handshake("hub closed before Welcome".into())),
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(err) => return Err(SyncPublisherError::WebSocket(Box::new(err))),
        }
    }
    Err(SyncPublisherError::Handshake("timed out waiting for Welcome".into()))
}

pub(crate) struct BackoffState(Duration, Duration, Duration, u64);

impl BackoffState {
    pub(crate) fn new(min: Duration, max: Duration, seed: u64) -> Self {
        Self(min, min, max, seed | 1)
    }

    pub(crate) fn reset(&mut self) {
        self.0 = self.1;
    }

    pub(crate) fn next_delay(&mut self) -> Duration {
        let base_ms = u64::try_from(self.0.as_millis()).unwrap_or(u64::MAX).max(1);
        self.0 = self.0.saturating_mul(2).min(self.2);
        self.3 = self.3.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = (self.3 ^ (self.3 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        Duration::from_millis(base_ms.saturating_mul(850 + ((z ^ (z >> 31)) % 301)) / 1_000).clamp(self.1, self.2)
    }
}
