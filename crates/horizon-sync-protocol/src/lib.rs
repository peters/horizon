#![forbid(unsafe_code)]

//! Bounded wire contract, token comparison, input sanitization, and scrollback
//! delta helpers shared by Horizon desktop sync hosts/clients and `horizon-relay`.
//!
//! Trust boundary rules live in `docs/review/trust-boundaries/sync-relay.md`.

mod batch;
mod sanitize;

use std::fmt;

use serde::{Deserialize, Serialize};

pub use self::batch::{chunk_snapshot, chunk_sync_events, chunk_updates_for_push};
pub use self::sanitize::{
    ProtocolValidationError, is_safe_browser_url, sanitize_and_cap_scrollback, sanitize_ansi_sgr_line, sanitize_label,
    validate_and_sanitize_client_command, validate_and_sanitize_event_payload, validate_sync_id, validate_token_format,
};

/// Minimum length in bytes of a shared relay authentication token.
pub const MIN_SYNC_TOKEN_BYTES: usize = 16;

/// Maximum length in bytes of a shared relay authentication token.
pub const MAX_SYNC_TOKEN_BYTES: usize = 512;

/// Maximum single WebSocket frame size accepted by relay, host, and client (`8 MiB`),
/// matching [`MAX_WS_MESSAGE_BYTES`] because unfragmented `tungstenite` text messages
/// travel in one WebSocket frame.
pub const MAX_WS_FRAME_BYTES: usize = 8_388_608;

/// Maximum reassembled WebSocket message size accepted by relay, host, and client (`8 MiB`).
pub const MAX_WS_MESSAGE_BYTES: usize = 8_388_608;

/// Soft serialized JSON byte target (`512 KiB`) used when chunking multi-panel
/// `HostPush`, `Snapshot` / `SnapshotChunk`, and `Events` messages.
pub const MAX_SYNC_BATCH_JSON_BYTES: usize = 524_288;

/// Maximum UTF-8 byte length of the initial `host_hello` or `client_hello` text message.
pub const MAX_HELLO_MESSAGE_BYTES: usize = 4_096;

/// Maximum handshake/hello wait before an unauthenticated relay socket closes (`5 s`).
pub const HELLO_TIMEOUT_MS: u64 = 5_000;

/// Maximum concurrent authenticated client connections accepted by `horizon-relay`.
pub const MAX_CONCURRENT_CLIENTS: usize = 32;

/// Maximum `SyncEventPayload` entries accepted in one `HostPush` frame.
pub const MAX_UPDATES_PER_PUSH: usize = 128;

/// Maximum in-flight client commands tracked simultaneously across all clients by `horizon-relay`.
pub const MAX_PENDING_COMMANDS: usize = 256;

/// Maximum in-flight client commands tracked simultaneously for a single client connection.
pub const MAX_PENDING_COMMANDS_PER_CLIENT: usize = 64;

/// Maximum time in milliseconds an unacknowledged client command stays pending on `horizon-relay` (`15 s`).
pub const COMMAND_TIMEOUT_MS: u64 = 15_000;

/// Maximum workspaces carried in a synced board snapshot.
pub const MAX_SYNC_WORKSPACES: usize = 64;

/// Maximum panels carried inside a single synced workspace.
pub const MAX_SYNC_PANELS_PER_WORKSPACE: usize = 64;

/// Maximum total panels retained across a synced board or `RelayStore`.
pub const MAX_SYNC_TOTAL_PANELS: usize = 256;

/// Maximum terminal lines (scrollback + visible rows) retained per synced panel.
pub const MAX_SYNC_SCROLLBACK_LINES: usize = 5_000;

/// Maximum UTF-8 + ANSI SGR byte length of a single synced terminal line.
pub const MAX_SYNC_LINE_BYTES: usize = 4_096;

/// Maximum total UTF-8 + ANSI SGR bytes retained per synced terminal panel (`256 KiB`),
/// chosen so even worst-case JSON escaping (`\u001b`) of a full panel fits comfortably
/// below [`MAX_WS_FRAME_BYTES`].
pub const MAX_SYNC_PANEL_ANSI_BYTES: usize = 262_144;

/// Maximum incremental events retained in the relay SQLite ring buffer before
/// older clients fall back to a full snapshot.
pub const MAX_RETENTION_EVENTS: usize = 2_000;

/// Maximum width or height in pixels of a synced browser frame or viewport resize.
pub const MAX_BROWSER_FRAME_DIM: u32 = 4_096;

/// Maximum pixel count (`width * height`) of a synced browser frame (`3840 * 2160`).
pub const MAX_BROWSER_FRAME_PIXELS: u64 = 8_294_400;

/// Maximum base64-encoded PNG payload length for a synced browser frame (`4 MiB`).
pub const MAX_BROWSER_PNG_B64_BYTES: usize = 4_194_304;

/// Maximum UTF-8 byte length of a synced browser URL.
pub const MAX_BROWSER_URL_BYTES: usize = 4_096;

/// Maximum UTF-8 byte length of text inserted via `SyncBrowserAction::Text`.
pub const MAX_BROWSER_TEXT_BYTES: usize = 4_096;

/// Maximum UTF-8 byte length of a key chord in `SyncBrowserAction::Key`.
pub const MAX_BROWSER_KEY_BYTES: usize = 64;

/// Maximum absolute coordinate magnitude accepted in browser pointer/wheel actions.
pub const MAX_BROWSER_COORD: f32 = 16_384.0;

/// Maximum base64-encoded payload length for a `TerminalInput` command (`16 KiB`).
pub const MAX_TERMINAL_INPUT_B64_BYTES: usize = 16_384;

/// Maximum UTF-8 byte length of a command string in `CreatePanel`.
pub const MAX_COMMAND_BYTES: usize = 4_096;

/// Maximum ASCII byte length of wire identifiers (`panel_id`, `workspace_id`, `command_id`, etc.).
pub const MAX_ID_BYTES: usize = 128;

/// Maximum character count of display labels (`name`, `title`, `host_name`, `handoff_reason`).
pub const MAX_LABEL_CHARS: usize = 128;

/// Constant-time byte comparison for bearer and hello authentication tokens.
///
/// Rejects tokens shorter than [`MIN_SYNC_TOKEN_BYTES`] or longer than
/// [`MAX_SYNC_TOKEN_BYTES`].
#[must_use]
pub fn token_matches(expected: &str, candidate: &str) -> bool {
    let a = expected.as_bytes();
    let b = candidate.as_bytes();
    if validate_token_format(expected).is_err() || validate_token_format(candidate).is_err() {
        return false;
    }
    let max_len = a.len().max(b.len());
    let mut diff = u8::from(a.len() != b.len());
    for idx in 0..max_len {
        let x = a.get(idx).copied().unwrap_or(0);
        let y = b.get(idx).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncAttention {
    Working,
    Background,
    NeedsYou,
    Done,
    #[default]
    Idle,
    Exited,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncPanelKind {
    #[default]
    Shell,
    Ssh,
    Codex,
    Claude,
    OpenCode,
    Agy,
    KiloCode,
    Pi,
    Grok,
    Command,
    Browser,
    Device,
}

const fn default_panel_size() -> [f32; 2] {
    [680.0, 460.0]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncWorkspace {
    pub id: String,
    pub name: String,
    pub color_idx: usize,
    #[serde(default)]
    pub position: [f32; 2],
    #[serde(default)]
    pub layout: Option<String>,
    #[serde(default)]
    pub active: bool,
    pub panels: Vec<SyncPanelSummary>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncPanelSummary {
    pub id: String,
    pub workspace_id: String,
    pub name: String,
    pub title: String,
    pub kind: SyncPanelKind,
    pub attention: SyncAttention,
    pub rev: u64,
    pub rows: u16,
    pub cols: u16,
    #[serde(default)]
    pub position: [f32; 2],
    #[serde(default = "default_panel_size")]
    pub size: [f32; 2],
    pub line_count: usize,
    pub browser_url: Option<String>,
    pub browser_loading: bool,
    pub handoff_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncTerminalContent {
    pub panel_id: String,
    pub rev: u64,
    pub lines: Vec<String>,
}

/// Compact line-level update for a terminal's scrollback + screen buffer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncTerminalDelta {
    pub panel_id: String,
    /// Previous panel revision against which `dropped_top` and `replace_from` were computed (`0` if unspecified).
    #[serde(default)]
    pub base_rev: u64,
    pub rev: u64,
    /// Number of oldest lines dropped from the front of the previous buffer.
    pub dropped_top: usize,
    /// Index (after dropping `dropped_top` lines) from which `lines` replaces the tail.
    pub replace_from: usize,
    /// Replacement tail lines starting at `replace_from`.
    pub lines: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBrowserFrame {
    pub panel_id: String,
    pub rev: u64,
    pub width: u32,
    pub height: u32,
    pub png_b64: String,
    pub url: String,
    pub title: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncMouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SyncBrowserAction {
    Navigate { url: String },
    Back,
    Forward,
    Reload,
    Click { x: f32, y: f32, button: SyncMouseButton },
    PointerDown { x: f32, y: f32, button: SyncMouseButton },
    PointerMove { x: f32, y: f32 },
    PointerUp { x: f32, y: f32, button: SyncMouseButton },
    Wheel { x: f32, y: f32, dx: f32, dy: f32 },
    Text { text: String },
    Key { key: String },
    Resize { width: u32, height: u32 },
    HandoffDone,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SyncEventPayload {
    BoardUpdated { workspaces: Vec<SyncWorkspace> },
    TerminalFull { content: SyncTerminalContent },
    TerminalDelta { delta: SyncTerminalDelta },
    BrowserFrame { frame: SyncBrowserFrame },
    PanelRemoved { panel_id: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SyncEvent {
    pub seq: u64,
    pub payload: SyncEventPayload,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum SyncClientCommand {
    TerminalInput {
        command_id: String,
        panel_id: String,
        data_b64: String,
        expected_rev: Option<u64>,
    },
    CreatePanel {
        command_id: String,
        workspace_id: String,
        kind: SyncPanelKind,
        command: Option<String>,
        name: Option<String>,
    },
    CreateWorkspace {
        command_id: String,
        name: String,
    },
    BrowserAction {
        command_id: String,
        panel_id: String,
        browser_action: SyncBrowserAction,
    },
}

impl SyncClientCommand {
    #[must_use]
    pub fn command_id(&self) -> &str {
        match self {
            Self::TerminalInput { command_id, .. }
            | Self::CreatePanel { command_id, .. }
            | Self::CreateWorkspace { command_id, .. }
            | Self::BrowserAction { command_id, .. } => command_id,
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PeerMessage {
    HostHello {
        host_id: String,
        host_name: String,
        token: String,
    },
    ClientHello {
        client_id: String,
        client_name: String,
        token: String,
        since_seq: u64,
    },
    HostPush {
        updates: Vec<SyncEventPayload>,
    },
    HostCommandResult {
        command_id: String,
        accepted: bool,
        reason: Option<String>,
    },
    ClientCommand {
        command: SyncClientCommand,
    },
    Ping {
        ts: u64,
    },
}

impl fmt::Debug for PeerMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HostHello { host_id, host_name, .. } => f
                .debug_struct("HostHello")
                .field("host_id", host_id)
                .field("host_name", host_name)
                .field("token", &"[REDACTED]")
                .finish(),
            Self::ClientHello {
                client_id,
                client_name,
                since_seq,
                ..
            } => f
                .debug_struct("ClientHello")
                .field("client_id", client_id)
                .field("client_name", client_name)
                .field("token", &"[REDACTED]")
                .field("since_seq", since_seq)
                .finish(),
            Self::HostPush { updates } => f
                .debug_struct("HostPush")
                .field("update_count", &updates.len())
                .finish(),
            Self::HostCommandResult {
                command_id,
                accepted,
                reason,
            } => f
                .debug_struct("HostCommandResult")
                .field("command_id", command_id)
                .field("accepted", accepted)
                .field("reason", reason)
                .finish(),
            Self::ClientCommand { command } => f.debug_struct("ClientCommand").field("command", command).finish(),
            Self::Ping { ts } => f.debug_struct("Ping").field("ts", ts).finish(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelayMessage {
    Welcome {
        role: String,
        host_online: bool,
        host_name: Option<String>,
        latest_seq: u64,
    },
    Snapshot {
        seq: u64,
        host_online: bool,
        host_name: Option<String>,
        workspaces: Vec<SyncWorkspace>,
        terminals: Vec<SyncTerminalContent>,
        browser_frames: Vec<SyncBrowserFrame>,
    },
    SnapshotChunk {
        seq: u64,
        terminals: Vec<SyncTerminalContent>,
        browser_frames: Vec<SyncBrowserFrame>,
    },
    Events {
        events: Vec<SyncEvent>,
    },
    HostStatus {
        host_online: bool,
        host_name: Option<String>,
    },
    ForwardCommand {
        from_client: String,
        command: SyncClientCommand,
    },
    CommandResult {
        command_id: String,
        accepted: bool,
        reason: Option<String>,
    },
    Error {
        code: String,
        message: String,
    },
    Pong {
        ts: u64,
    },
}

/// Sanitize and cap `lines` to the newest [`MAX_SYNC_SCROLLBACK_LINES`] entries
/// and [`MAX_SYNC_PANEL_ANSI_BYTES`] total bytes.
#[must_use]
pub fn cap_scrollback_lines(lines: Vec<String>) -> Vec<String> {
    sanitize_and_cap_scrollback(lines)
}

/// Compute a minimal tail/scroll delta from `prev` (`base_rev`) to `next` (`rev`).
#[must_use]
pub fn compute_terminal_delta_with_base(
    panel_id: &str,
    prev: &[String],
    next: &[String],
    base_rev: u64,
    rev: u64,
) -> SyncTerminalDelta {
    let max_shift = prev.len().min(64);
    let mut best_drop = 0;
    let mut best_prefix = common_prefix_len(prev, next);

    for drop_top in 1..=max_shift {
        let shifted = &prev[drop_top..];
        let prefix = common_prefix_len(shifted, next);
        if prefix > best_prefix && prefix >= 2 {
            best_drop = drop_top;
            best_prefix = prefix;
        }
    }

    SyncTerminalDelta {
        panel_id: panel_id.to_string(),
        base_rev,
        rev,
        dropped_top: best_drop,
        replace_from: best_prefix,
        lines: next[best_prefix..].to_vec(),
    }
}

/// Compute a minimal tail/scroll delta from `prev` to `next`.
#[must_use]
pub fn compute_terminal_delta(panel_id: &str, prev: &[String], next: &[String], rev: u64) -> SyncTerminalDelta {
    compute_terminal_delta_with_base(panel_id, prev, next, rev.saturating_sub(1), rev)
}

/// Apply `delta` in place to a cached scrollback buffer, sanitizing incoming
/// lines and capping at [`MAX_SYNC_SCROLLBACK_LINES`] and [`MAX_SYNC_PANEL_ANSI_BYTES`].
pub fn apply_terminal_delta(buffer: &mut Vec<String>, delta: &SyncTerminalDelta) {
    let drop_count = delta.dropped_top.min(buffer.len());
    if drop_count > 0 {
        buffer.drain(0..drop_count);
    }
    let keep = delta.replace_from.min(buffer.len());
    buffer.truncate(keep);
    for line in delta.lines.iter().take(MAX_SYNC_SCROLLBACK_LINES) {
        buffer.push(sanitize_ansi_sgr_line(line));
    }
    let capped = sanitize_and_cap_scrollback(std::mem::take(buffer));
    *buffer = capped;
}

fn common_prefix_len(left: &[String], right: &[String]) -> usize {
    left.iter().zip(right.iter()).take_while(|(a, b)| a == b).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_roundtrip_preserves_appended_and_edited_lines() {
        let prev = vec![
            "prompt$ ls".to_string(),
            "Cargo.toml".to_string(),
            "prompt$ ".to_string(),
        ];
        let next = vec![
            "prompt$ ls".to_string(),
            "Cargo.toml".to_string(),
            "prompt$ echo hi".to_string(),
            "hi".to_string(),
            "prompt$ ".to_string(),
        ];

        let delta = compute_terminal_delta("p1", &prev, &next, 2);
        assert_eq!(delta.dropped_top, 0);
        assert_eq!(delta.replace_from, 2);

        let mut buf = prev;
        apply_terminal_delta(&mut buf, &delta);
        assert_eq!(buf, next);
    }

    #[test]
    fn delta_roundtrip_handles_scrollback_ring_shift() {
        let prev: Vec<String> = (0..10).map(|i| format!("line-{i}")).collect();
        let next: Vec<String> = (3..13).map(|i| format!("line-{i}")).collect();

        let delta = compute_terminal_delta("p1", &prev, &next, 5);
        assert_eq!(delta.dropped_top, 3);
        assert_eq!(delta.replace_from, 7);
        assert_eq!(delta.lines.len(), 3);

        let mut buf = prev;
        apply_terminal_delta(&mut buf, &delta);
        assert_eq!(buf, next);
    }

    #[test]
    fn wire_messages_serialize_with_flat_type_tag_and_redact_debug_tokens() {
        let secret = "super-secret-sync-token-value";
        let msg = PeerMessage::ClientHello {
            client_id: "ios-1".to_string(),
            client_name: "Mobile Client".to_string(),
            token: secret.to_string(),
            since_seq: 17,
        };
        let debug_repr = format!("{msg:?}");
        assert!(!debug_repr.contains(secret));
        assert!(debug_repr.contains("[REDACTED]"));

        let json = serde_json::to_string(&msg).expect("serialize");
        assert!(json.contains("\"type\":\"client_hello\""));
        let decoded: PeerMessage = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn token_matches_enforces_length_bounds_and_exact_equality() {
        let good = "0123456789abcdef-valid-token";
        assert!(token_matches(good, good));
        assert!(!token_matches(good, "0123456789abcdef-valid-tokeX"));
        assert!(!token_matches(good, "short"));
        assert!(!token_matches("short", "short"));
        let overlong = "a".repeat(MAX_SYNC_TOKEN_BYTES + 1);
        assert!(!token_matches(&overlong, &overlong));
    }

    #[test]
    fn chunking_splits_multi_panel_pushes_and_snapshots_below_batch_cap() {
        let big_lines: Vec<String> = (0..3500)
            .map(|i| format!("\x1b[0;1;32mrow-{i:04}-payload-0123456789abcdef0123456789abcdef\x1b[0m"))
            .collect();
        let updates: Vec<SyncEventPayload> = (0..6)
            .map(|p| SyncEventPayload::TerminalFull {
                content: SyncTerminalContent {
                    panel_id: format!("panel-{p}"),
                    rev: 1,
                    lines: big_lines.clone(),
                },
            })
            .collect();
        let batches = chunk_updates_for_push(updates);
        assert!(
            batches.len() >= 3,
            "expected multiple bounded batches, got {}",
            batches.len()
        );
        for batch in &batches {
            let json = serde_json::to_vec(&PeerMessage::HostPush { updates: batch.clone() }).expect("serialize push");
            assert!(json.len() <= MAX_SYNC_BATCH_JSON_BYTES);
        }

        let terminals: Vec<SyncTerminalContent> = (0..6)
            .map(|p| SyncTerminalContent {
                panel_id: format!("panel-{p}"),
                rev: 1,
                lines: big_lines.clone(),
            })
            .collect();
        let snap_msgs = chunk_snapshot(12, true, Some("host".to_string()), Vec::new(), terminals, Vec::new());
        assert!(snap_msgs.len() >= 3, "expected Snapshot + SnapshotChunks");
        assert!(matches!(snap_msgs[0], RelayMessage::Snapshot { seq: 12, .. }));
        assert!(
            snap_msgs[1..]
                .iter()
                .all(|m| matches!(m, RelayMessage::SnapshotChunk { seq: 12, .. }))
        );
    }
}
