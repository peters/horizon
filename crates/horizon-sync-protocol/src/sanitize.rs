use std::collections::{HashMap, HashSet};

use thiserror::Error;

use crate::agent_context::sanitize_agent_context;
use crate::agent_model::{
    is_valid_agent_effort, is_valid_agent_model_id, sanitize_agent_model_catalogs, sanitize_agent_model_wait,
};
use crate::agent_why::sanitize_agent_why;
use crate::board_action_rules::{
    clamp_machine_timestamp_ms, current_unix_ms, sanitize_board_action, sanitize_machines,
};
use crate::brief::sanitize_brief_field;
use crate::browser::{
    sanitize_browser_action, sanitize_browser_frame, sanitize_browser_frame_ack, sanitize_browser_panel_meta,
    sanitize_browser_watch, sanitize_browser_watch_demand,
};
use crate::client_info::{MAX_CLIENT_SOFTWARE_BYTES, MAX_CLIENT_VERSION_BYTES, sanitize_hello_client_field};
use crate::conversation::{
    sanitize_conversation_delta, sanitize_conversation_fallback, sanitize_conversation_file_cancel,
    sanitize_conversation_file_chunk, sanitize_conversation_file_chunk_ack, sanitize_conversation_file_request,
    sanitize_conversation_full, sanitize_conversation_history_page, sanitize_conversation_history_request,
    sanitize_conversation_picture_cancel, sanitize_conversation_picture_chunk, sanitize_conversation_picture_request,
    sanitize_conversation_resync, sanitize_conversation_subscribe, sanitize_conversation_unsubscribe,
};
use crate::device::{
    sanitize_device_action, sanitize_device_frame, sanitize_device_frame_ack, sanitize_device_panel_meta,
    sanitize_device_watch, sanitize_device_watch_demand,
};
use crate::direct_desktop::{validate_direct_reply, validate_direct_request};
use crate::folder_list::{sanitize_folder_list_reply, sanitize_folder_list_request};
use crate::github_references::{sanitize_github_reference_reply, sanitize_github_reference_request};
use crate::home_health::{sanitize_home_health, sanitize_pong_node_health};
use crate::network_share::{
    sanitize_network_share_offer, sanitize_network_stream_close, sanitize_network_stream_data,
    sanitize_network_stream_open, sanitize_network_stream_result, sanitize_network_stream_window,
};
use crate::osc8;
use crate::paired_devices::sanitize_paired;
use crate::panel_file::{sanitize_panel_file_chunk, sanitize_panel_file_chunk_ack, sanitize_panel_file_request};
use crate::prompt_detail::{sanitize_prompt_detail, sanitize_prompt_tool};
use crate::pull_requests::{
    sanitize_pull_request_list_reply, sanitize_pull_request_list_request, sanitize_pull_request_picture_reply,
    sanitize_pull_request_picture_request,
};
use crate::repo_clone::{
    sanitize_repo_clone_cancel, sanitize_repo_clone_event, sanitize_repo_clone_probe_reply,
    sanitize_repo_clone_probe_request, sanitize_repo_clone_start, sanitize_repo_search_reply,
    sanitize_repo_search_request,
};
use crate::stories::{
    sanitize_story_action_reply, sanitize_story_action_request, sanitize_story_list_reply, sanitize_story_list_request,
};
use crate::story_films::{sanitize_story_film_reply, sanitize_story_film_request};
use crate::{
    AgentUpdateWait, Attention, BoardSummary, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, Hello,
    INPUT_MODES_KNOWN, InputOutcome, MAX_BATCH_ANSI_BYTES, MAX_BATCH_LINES, MAX_CAPABILITIES, MAX_COORDINATE_MAGNITUDE,
    MAX_ID_BYTES, MAX_LABEL_CHARS, MAX_PATH_BYTES, MAX_PROMPT_REPLY_BYTES, MAX_RAW_INPUT_BYTES,
    MAX_RESTART_REASON_CHARS, MAX_SCROLLBACK_PAGE_LIMIT, MAX_SUBSCRIBED_PANELS, MAX_SYNC_CURSORS, MAX_SYNC_LINE_BYTES,
    MAX_SYNC_NODES, MAX_SYNC_PANELS_PER_WORKSPACE, MAX_SYNC_SCROLLBACK_LINES, MAX_SYNC_TOKEN_BYTES,
    MAX_SYNC_TOTAL_PANELS, MAX_SYNC_WORKSPACES, MAX_TERMINAL_COLS, MAX_TERMINAL_ROWS, MAX_WELCOME_CAPABILITIES,
    MIN_SYNC_TOKEN_BYTES, PROTOCOL_VERSION, PanelKind, PanelSummary, PanelSyncCursor, PendingRestart, PromptAction,
    PromptDecision, ScreenSnapshot, SyncEnvelope, WorkspaceLayoutPreset, WorkspaceSummary,
    effective_client_input_ttl_ms,
};
use horizon_conversation::DocumentLimits;

const MAX_SGR_PARAM_BYTES: usize = 48;
const SGR_RESET: &str = "\x1b[0m";

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ProtocolValidationError {
    #[error("invalid identifier for {0}")]
    InvalidId(&'static str),
    #[error("authentication token must be {MIN_SYNC_TOKEN_BYTES}..={MAX_SYNC_TOKEN_BYTES} printable ASCII bytes")]
    InvalidToken,
    #[error("invalid pairing code: {0}")]
    InvalidPairingCode(&'static str),
    #[error("unsupported protocol version {0} (expected {PROTOCOL_VERSION})")]
    UnsupportedProtocolVersion(u32),
    #[error("device role is not permitted for this operation")]
    RoleDenied,
    #[error("{0} count {1} exceeds maximum {2}")]
    CountExceeded(&'static str, usize, usize),
    #[error("duplicate or mismatched identifier in {0}")]
    IdentityConflict(&'static str),
    #[error("invalid geometry or screen dimensions in {0}")]
    InvalidGeometry(&'static str),
    #[error("invalid range or payload in {0}")]
    InvalidPayload(&'static str),
    #[error("field {0} exceeds maximum length of {1} bytes")]
    FieldTooLong(&'static str, usize),
}

/// # Errors
/// Returns [`ProtocolValidationError::InvalidToken`] when outside bounds or containing controls.
pub fn validate_token_format(token: &str) -> Result<(), ProtocolValidationError> {
    let b = token.as_bytes();
    let ok = (MIN_SYNC_TOKEN_BYTES..=MAX_SYNC_TOKEN_BYTES).contains(&b.len()) && b.iter().all(u8::is_ascii_graphic);
    ensure(ok, VErr::InvalidToken)
}

/// # Errors
/// Returns [`ProtocolValidationError::InvalidId`] if empty, oversized, or containing disallowed bytes.
pub fn validate_sync_id(raw: &str, field: &'static str) -> Result<(), ProtocolValidationError> {
    let b = raw.as_bytes();
    let is_id_byte = |c: &u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b':' | b'-');
    let ok = (1..=MAX_ID_BYTES).contains(&b.len()) && b[0] != b'-' && b.iter().all(is_id_byte);
    ensure(ok, VErr::InvalidId(field))
}

#[must_use]
pub fn sanitize_label(raw: &str, max_chars: usize) -> String {
    let keep = |c: &char| matches!(c, '\n' | '\r' | '\t') || !c.is_control();
    let norm = |c: char| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c };
    let cleaned: String = raw.chars().filter(keep).take(max_chars).map(norm).collect();
    cleaned.trim().to_string()
}

#[must_use]
pub fn sanitize_path_display(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_PATH_BYTES));
    for ch in raw.trim().chars().filter(|ch| !ch.is_control()) {
        if out.len() + ch.len_utf8() > MAX_PATH_BYTES {
            break;
        }
        out.push(ch);
    }
    out
}

/// Strip OSC 52, OSC titles, DSR queries, cursor/mode mutations, and C0/C1 controls while
/// preserving printable Unicode text, tabs, bounded SGR sequences and bounded OSC 8 hyperlinks.
#[must_use]
pub fn sanitize_ansi_sgr_line(raw: &str) -> String {
    let (budget, bytes) = (MAX_SYNC_LINE_BYTES.saturating_sub(SGR_RESET.len()), raw.as_bytes());
    let mut out = String::with_capacity(bytes.len().min(MAX_SYNC_LINE_BYTES));
    let (mut saw_sgr, mut idx) = (false, 0usize);
    let mut link_open = false;
    while idx < bytes.len() {
        let text_budget = if link_open { budget - osc8::CLOSE.len() } else { budget };
        if bytes[idx] == 0x1b {
            let Some(&next) = bytes.get(idx + 1) else { break };
            idx = match next {
                b'[' => handle_esc_csi(bytes, idx, text_budget, &mut out, &mut saw_sgr),
                b']' => {
                    let end = skip_control_string(bytes, idx + 2);
                    if let Some(osc) = raw.get(idx..end)
                        && osc.starts_with("\x1b]8;")
                    {
                        link_open = replace_osc8(&mut out, osc, link_open, budget);
                    }
                    end
                }
                b'P' | b'_' | b'^' | b'X' => skip_control_string(bytes, idx + 2),
                0x20..=0x2f => skip_seq_tail(bytes, idx + 2, 0x2f, 0x30),
                0x30..=0x7e => idx + 2,
                _ => idx + 1,
            };
            continue;
        }
        let Some(ch) = raw.get(idx..).and_then(|tail| tail.chars().next()) else {
            idx += 1;
            continue;
        };
        let ch_len = ch.len_utf8();
        match ch {
            '\u{9b}' => idx = skip_seq_tail(bytes, idx + ch_len, 0x3f, 0x40),
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => idx = skip_control_string(bytes, idx + ch_len),
            _ if ch == '\t' || !ch.is_control() => {
                if out.len() + ch_len > text_budget {
                    break;
                }
                out.push(ch);
                idx += ch_len;
            }
            _ => idx += ch_len,
        }
    }
    if link_open {
        out.push_str(osc8::CLOSE);
    }
    if saw_sgr && !out.ends_with(SGR_RESET) {
        out.push_str(SGR_RESET);
    }
    out
}

fn replace_osc8(out: &mut String, osc: &str, was_open: bool, budget: usize) -> bool {
    if was_open {
        out.push_str(osc8::CLOSE);
    }
    let Some(uri) = osc
        .strip_prefix(osc8::PREFIX)
        .and_then(|s| s.strip_suffix(osc8::ST))
        .and_then(osc8::sanitize_uri)
    else {
        return false;
    };
    if out.len() + osc8::PREFIX.len() + uri.len() + osc8::ST.len() + osc8::CLOSE.len() > budget {
        return false;
    }
    out.push_str(osc8::PREFIX);
    out.push_str(&uri);
    out.push_str(osc8::ST);
    true
}

fn handle_esc_csi(bytes: &[u8], esc_idx: usize, budget: usize, out: &mut String, saw_sgr: &mut bool) -> usize {
    let params_start = esc_idx + 2;
    let mut scan = params_start;
    while scan < bytes.len() && (bytes[scan].is_ascii_digit() || matches!(bytes[scan], b';' | b':')) {
        scan += 1;
    }
    if scan < bytes.len() && bytes[scan] == b'm' && (scan - params_start) <= MAX_SGR_PARAM_BYTES {
        if out.len() + (scan + 1 - esc_idx) <= budget
            && let Ok(seq) = std::str::from_utf8(&bytes[esc_idx..=scan])
        {
            out.push_str(seq);
            *saw_sgr = seq != SGR_RESET && seq != "\x1b[m";
        }
        scan + 1
    } else {
        skip_seq_tail(bytes, params_start, 0x3f, 0x40)
    }
}

fn skip_seq_tail(bytes: &[u8], mut scan: usize, inter_max: u8, final_min: u8) -> usize {
    while scan < bytes.len() && (0x20..=inter_max).contains(&bytes[scan]) {
        scan += 1;
    }
    scan + usize::from(scan < bytes.len() && (final_min..=0x7e).contains(&bytes[scan]))
}

fn skip_control_string(bytes: &[u8], mut idx: usize) -> usize {
    while idx < bytes.len() {
        if bytes[idx] == 0x07 {
            return idx + 1;
        }
        if matches!(bytes.get(idx..idx + 2), Some(b"\x1b\\" | [0xc2, 0x9c])) {
            return idx + 2;
        }
        idx += 1;
    }
    idx
}

/// # Errors
/// Returns [`ProtocolValidationError`] when structural or size bounds are violated.
pub fn validate_and_sanitize_envelope(envelope: SyncEnvelope) -> Result<SyncEnvelope, ProtocolValidationError> {
    let payload = envelope.payload.ok_or(VErr::InvalidPayload("empty_envelope"))?;
    let clean = match payload {
        EnvelopePayload::Hello(m) => EnvelopePayload::Hello(validate_and_sanitize_hello(m)?),
        EnvelopePayload::Welcome(mut m) => {
            check_handshake(
                m.protocol_version,
                &m.capabilities,
                MAX_WELCOME_CAPABILITIES,
                "welcome.capability",
            )?;
            validate_sync_id(&m.store_id, "welcome.store_id")?;
            m.role = DeviceRole::try_from(m.role).map_or(0, |v| v as i32);
            EnvelopePayload::Welcome(m)
        }
        EnvelopePayload::Ping(mut p) => {
            p.node_health = sanitize_home_health(p.node_health.take(), current_unix_ms());
            EnvelopePayload::Ping(p)
        }
        EnvelopePayload::Pong(mut p) => {
            p.node_health = sanitize_pong_node_health(std::mem::take(&mut p.node_health), current_unix_ms());
            EnvelopePayload::Pong(p)
        }
        p @ (EnvelopePayload::DeviceSelfRevoke(_) | EnvelopePayload::DeviceSelfRevokeResult(_)) => p,
        p @ (EnvelopePayload::PairedDevicesRequest(_) | EnvelopePayload::PairedDevicesReply(_)) => sanitize_paired(p)?,
        EnvelopePayload::HomeSettingsRequest(m) => m.validate().map(|()| EnvelopePayload::HomeSettingsRequest(m))?,
        EnvelopePayload::HomeSettingsReply(m) => m.validate().map(|()| EnvelopePayload::HomeSettingsReply(m))?,
        EnvelopePayload::Error(mut m) => {
            validate_sync_id(&m.code, "protocol_error.code")?;
            m.message = sanitize_label(&m.message, MAX_LABEL_CHARS);
            EnvelopePayload::Error(m)
        }
        EnvelopePayload::BoardSummary(m) => EnvelopePayload::BoardSummary(sanitize_board_summary(m)?),
        EnvelopePayload::NodePublish(mut m) => {
            validate_sync_id(&m.node_id, "node_publish.node_id")?;
            sanitize_catalog(&mut m.workspaces, &mut m.panels, Some(m.node_id.as_str()))?;
            sanitize_machines(&mut m.machines, Some(m.node_id.as_str()))?;
            sanitize_agent_model_catalogs(&mut m.agent_models, Some(m.node_id.as_str()))?;
            sanitize_pending_restart(&mut m.pending_restart);
            m.health = sanitize_home_health(m.health.take(), current_unix_ms());
            EnvelopePayload::NodePublish(m)
        }
        EnvelopePayload::SetSubscription(m) => {
            check_count(m.visible_panels.len(), MAX_SUBSCRIBED_PANELS, "visible_panels")?;
            for r in &m.visible_panels {
                validate_id_pair(&r.node_id, &r.panel_id, "panel_ref")?;
            }
            validate_cursors(&m.cursors)?;
            EnvelopePayload::SetSubscription(m)
        }
        EnvelopePayload::PanelSyncRequest(m) => {
            validate_cursors(&m.cursors)?;
            EnvelopePayload::PanelSyncRequest(m)
        }
        EnvelopePayload::LineLogBatch(mut m) => {
            check_line_slice(
                &m.node_id,
                &m.panel_id,
                (m.epoch, m.base_line_no, m.start_line_no),
                &mut m.lines,
            )?;
            EnvelopePayload::LineLogBatch(m)
        }
        EnvelopePayload::ScreenSnapshot(m) => EnvelopePayload::ScreenSnapshot(sanitize_screen_snapshot(m)?),
        EnvelopePayload::ScrollbackPageRequest(m) => {
            validate_id_pair(&m.node_id, &m.panel_id, "page_request")?;
            let ok = m.epoch > 0 && (1..=MAX_SCROLLBACK_PAGE_LIMIT).contains(&m.limit);
            ensure(ok, VErr::InvalidPayload("page_request"))?;
            EnvelopePayload::ScrollbackPageRequest(m)
        }
        EnvelopePayload::ScrollbackPageResponse(mut m) => {
            let range = (m.epoch, m.base_line_no, m.start_line_no);
            check_line_slice(&m.node_id, &m.panel_id, range, &mut m.lines)?;
            EnvelopePayload::ScrollbackPageResponse(m)
        }
        EnvelopePayload::ClientInput(m) => EnvelopePayload::ClientInput(sanitize_client_input(m)?),
        EnvelopePayload::InputAck(m) => {
            validate_sync_id(&m.device_id, "input_ack.device_id")?;
            EnvelopePayload::InputAck(m)
        }
        EnvelopePayload::InputStatus(mut m) => {
            validate_sync_id(&m.device_id, "input_status.device_id")?;
            ensure(m.input_seq > 0, VErr::InvalidPayload("input_status.input_seq"))?;
            m.outcome = InputOutcome::try_from(m.outcome).map_or(0, |v| v as i32);
            m.detail = sanitize_label(&m.detail, MAX_LABEL_CHARS);
            EnvelopePayload::InputStatus(m)
        }
        EnvelopePayload::BrowserWatch(m) => EnvelopePayload::BrowserWatch(sanitize_browser_watch(m)?),
        EnvelopePayload::BrowserWatchDemand(m) => {
            EnvelopePayload::BrowserWatchDemand(sanitize_browser_watch_demand(m)?)
        }
        EnvelopePayload::BrowserFrame(m) => EnvelopePayload::BrowserFrame(sanitize_browser_frame(m)?),
        EnvelopePayload::BrowserFrameAck(m) => EnvelopePayload::BrowserFrameAck(sanitize_browser_frame_ack(m)?),
        other => sanitize_extension_payload(other)?,
    };
    Ok(SyncEnvelope { payload: Some(clean) })
}

fn sanitize_extension_payload(payload: EnvelopePayload) -> VResult<EnvelopePayload> {
    Ok(match payload {
        EnvelopePayload::PanelFileUpload(m) => {
            EnvelopePayload::PanelFileUpload(crate::panel_upload::sanitize_upload(m)?)
        }
        EnvelopePayload::PanelFileUploadReply(m) => {
            EnvelopePayload::PanelFileUploadReply(crate::panel_upload::sanitize_reply(m)?)
        }
        EnvelopePayload::PanelFileDiscard(m) => {
            EnvelopePayload::PanelFileDiscard(crate::panel_upload::sanitize_discard(m)?)
        }
        EnvelopePayload::PanelFileDiscardReply(m) => {
            EnvelopePayload::PanelFileDiscardReply(crate::panel_upload::sanitize_discard_reply(m)?)
        }
        EnvelopePayload::PanelFilePreview(m) => EnvelopePayload::PanelFilePreview(sanitize_panel_file_request(m)?),
        EnvelopePayload::PanelFileRequest(m) => EnvelopePayload::PanelFileRequest(sanitize_panel_file_request(m)?),
        EnvelopePayload::PanelFileChunk(m) => EnvelopePayload::PanelFileChunk(sanitize_panel_file_chunk(m)?),
        EnvelopePayload::PanelFileChunkAck(m) => EnvelopePayload::PanelFileChunkAck(sanitize_panel_file_chunk_ack(m)?),
        EnvelopePayload::DeviceWatch(m) => EnvelopePayload::DeviceWatch(sanitize_device_watch(m)?),
        EnvelopePayload::DeviceWatchDemand(m) => EnvelopePayload::DeviceWatchDemand(sanitize_device_watch_demand(m)?),
        EnvelopePayload::DeviceFrame(m) => EnvelopePayload::DeviceFrame(sanitize_device_frame(m)?),
        EnvelopePayload::DeviceFrameAck(m) => EnvelopePayload::DeviceFrameAck(sanitize_device_frame_ack(m)?),
        EnvelopePayload::DirectDesktopRequest(m) => {
            validate_direct_request(&m)?;
            EnvelopePayload::DirectDesktopRequest(m)
        }
        EnvelopePayload::DirectDesktopReply(m) => {
            validate_direct_reply(&m)?;
            EnvelopePayload::DirectDesktopReply(m)
        }
        EnvelopePayload::FolderListRequest(m) => EnvelopePayload::FolderListRequest(sanitize_folder_list_request(m)?),
        EnvelopePayload::FolderListReply(m) => EnvelopePayload::FolderListReply(sanitize_folder_list_reply(m)?),
        EnvelopePayload::NetworkShareOffer(m) => EnvelopePayload::NetworkShareOffer(sanitize_network_share_offer(m)?),
        EnvelopePayload::NetworkStreamOpen(m) => EnvelopePayload::NetworkStreamOpen(sanitize_network_stream_open(m)?),
        EnvelopePayload::NetworkStreamResult(m) => {
            EnvelopePayload::NetworkStreamResult(sanitize_network_stream_result(m)?)
        }
        EnvelopePayload::NetworkStreamData(m) => EnvelopePayload::NetworkStreamData(sanitize_network_stream_data(m)?),
        EnvelopePayload::NetworkStreamWindow(m) => {
            EnvelopePayload::NetworkStreamWindow(sanitize_network_stream_window(m)?)
        }
        EnvelopePayload::NetworkStreamClose(m) => {
            EnvelopePayload::NetworkStreamClose(sanitize_network_stream_close(m)?)
        }
        EnvelopePayload::ConversationSubscribe(m) => {
            EnvelopePayload::ConversationSubscribe(sanitize_conversation_subscribe(m)?)
        }
        EnvelopePayload::ConversationUnsubscribe(m) => {
            EnvelopePayload::ConversationUnsubscribe(sanitize_conversation_unsubscribe(m)?)
        }
        EnvelopePayload::ConversationResync(m) => EnvelopePayload::ConversationResync(sanitize_conversation_resync(m)?),
        EnvelopePayload::ConversationFull(m) => EnvelopePayload::ConversationFull(sanitize_conversation_full(m)?),
        EnvelopePayload::ConversationDelta(m) => EnvelopePayload::ConversationDelta(sanitize_conversation_delta(m)?),
        EnvelopePayload::ConversationFallback(m) => {
            EnvelopePayload::ConversationFallback(sanitize_conversation_fallback(m)?)
        }
        EnvelopePayload::ConversationPictureRequest(m) => {
            EnvelopePayload::ConversationPictureRequest(sanitize_conversation_picture_request(m)?)
        }
        EnvelopePayload::ConversationPictureChunk(m) => {
            EnvelopePayload::ConversationPictureChunk(sanitize_conversation_picture_chunk(m)?)
        }
        EnvelopePayload::ConversationPictureCancel(m) => {
            EnvelopePayload::ConversationPictureCancel(sanitize_conversation_picture_cancel(m)?)
        }
        EnvelopePayload::ConversationFileRequest(m) => {
            EnvelopePayload::ConversationFileRequest(sanitize_conversation_file_request(m)?)
        }
        EnvelopePayload::ConversationFileChunk(m) => {
            EnvelopePayload::ConversationFileChunk(sanitize_conversation_file_chunk(m)?)
        }
        EnvelopePayload::ConversationFileChunkAck(m) => {
            EnvelopePayload::ConversationFileChunkAck(sanitize_conversation_file_chunk_ack(m)?)
        }
        EnvelopePayload::ConversationFileCancel(m) => {
            EnvelopePayload::ConversationFileCancel(sanitize_conversation_file_cancel(m)?)
        }
        EnvelopePayload::ConversationHistoryRequest(m) => {
            EnvelopePayload::ConversationHistoryRequest(sanitize_conversation_history_request(m)?)
        }
        EnvelopePayload::ConversationHistoryPage(m) => {
            EnvelopePayload::ConversationHistoryPage(sanitize_conversation_history_page(m)?)
        }
        EnvelopePayload::RepoSearchRequest(m) => EnvelopePayload::RepoSearchRequest(sanitize_repo_search_request(m)?),
        EnvelopePayload::RepoSearchReply(m) => EnvelopePayload::RepoSearchReply(sanitize_repo_search_reply(m)?),
        EnvelopePayload::RepoCloneProbeRequest(m) => {
            EnvelopePayload::RepoCloneProbeRequest(sanitize_repo_clone_probe_request(m)?)
        }
        EnvelopePayload::RepoCloneProbeReply(m) => {
            EnvelopePayload::RepoCloneProbeReply(sanitize_repo_clone_probe_reply(m)?)
        }
        EnvelopePayload::RepoCloneStart(m) => EnvelopePayload::RepoCloneStart(sanitize_repo_clone_start(m)?),
        EnvelopePayload::RepoCloneEvent(m) => EnvelopePayload::RepoCloneEvent(sanitize_repo_clone_event(m)?),
        EnvelopePayload::RepoCloneCancel(m) => EnvelopePayload::RepoCloneCancel(sanitize_repo_clone_cancel(m)?),
        other => sanitize_github_payload(other)?,
    })
}

fn sanitize_github_payload(payload: EnvelopePayload) -> VResult<EnvelopePayload> {
    Ok(match payload {
        EnvelopePayload::PullRequestListRequest(m) => {
            EnvelopePayload::PullRequestListRequest(sanitize_pull_request_list_request(m)?)
        }
        EnvelopePayload::PullRequestListReply(m) => {
            EnvelopePayload::PullRequestListReply(sanitize_pull_request_list_reply(m)?)
        }
        EnvelopePayload::PullRequestPictureRequest(m) => {
            EnvelopePayload::PullRequestPictureRequest(sanitize_pull_request_picture_request(m)?)
        }
        EnvelopePayload::PullRequestPictureReply(m) => {
            EnvelopePayload::PullRequestPictureReply(sanitize_pull_request_picture_reply(m)?)
        }
        EnvelopePayload::GithubReferenceRequest(m) => {
            EnvelopePayload::GithubReferenceRequest(sanitize_github_reference_request(m)?)
        }
        EnvelopePayload::GithubReferenceReply(m) => {
            EnvelopePayload::GithubReferenceReply(sanitize_github_reference_reply(m)?)
        }
        EnvelopePayload::StoryListRequest(m) => EnvelopePayload::StoryListRequest(sanitize_story_list_request(m)?),
        EnvelopePayload::StoryListReply(m) => EnvelopePayload::StoryListReply(sanitize_story_list_reply(m)?),
        EnvelopePayload::StoryActionRequest(m) => {
            EnvelopePayload::StoryActionRequest(sanitize_story_action_request(m)?)
        }
        EnvelopePayload::StoryActionReply(m) => EnvelopePayload::StoryActionReply(sanitize_story_action_reply(m)?),
        EnvelopePayload::StoryFilmRequest(m) => EnvelopePayload::StoryFilmRequest(sanitize_story_film_request(m)?),
        EnvelopePayload::StoryFilmReply(m) => EnvelopePayload::StoryFilmReply(sanitize_story_film_reply(m)?),
        other => sanitize_push_target_payload(other)?,
    })
}

fn sanitize_push_target_payload(payload: EnvelopePayload) -> VResult<EnvelopePayload> {
    Ok(match payload {
        EnvelopePayload::PushTargetRegister(m) => {
            m.validate()?;
            EnvelopePayload::PushTargetRegister(m)
        }
        EnvelopePayload::PushTargetClear(m) => {
            m.validate()?;
            EnvelopePayload::PushTargetClear(m)
        }
        EnvelopePayload::PushAlertCommand(m) => {
            m.validate()?;
            EnvelopePayload::PushAlertCommand(m)
        }
        EnvelopePayload::PushAlertState(m) => {
            m.validate()?;
            EnvelopePayload::PushAlertState(m)
        }
        other => other,
    })
}

/// Splits a capability list for [`Hello`]: the first [`MAX_CAPABILITIES`] names stay in
/// `capabilities` and any remaining names go to `more_capabilities`.
#[must_use]
pub fn split_hello_capabilities(mut capabilities: Vec<String>) -> (Vec<String>, Vec<String>) {
    if capabilities.len() <= MAX_CAPABILITIES {
        return (capabilities, Vec::new());
    }
    let more = capabilities.split_off(MAX_CAPABILITIES);
    (capabilities, more)
}

/// Iterates over every capability declared in `hello` (`capabilities` followed by `more_capabilities`).
pub fn hello_capabilities(hello: &Hello) -> impl Iterator<Item = &str> {
    hello
        .capabilities
        .iter()
        .chain(hello.more_capabilities.iter())
        .map(String::as_str)
}

/// # Errors
/// Returns [`ProtocolValidationError`] if version, IDs, role, or capabilities are invalid.
pub fn validate_and_sanitize_hello(mut hello: Hello) -> Result<Hello, ProtocolValidationError> {
    check_handshake(
        hello.protocol_version,
        &hello.capabilities,
        MAX_CAPABILITIES,
        "hello.capability",
    )?;
    check_count(hello.more_capabilities.len(), MAX_CAPABILITIES, "hello.more_capability")?;
    // A repeat inside `capabilities` was always accepted, so an older device can have one.
    let mut seen: HashSet<&str> = hello.capabilities.iter().map(String::as_str).collect();
    for cap in &hello.more_capabilities {
        validate_sync_id(cap, "hello.more_capability")?;
        ensure(
            seen.insert(cap.as_str()),
            VErr::IdentityConflict("hello.more_capability"),
        )?;
    }
    validate_sync_id(&hello.device_id, "hello.device_id")?;
    let role = DeviceRole::try_from(hello.role).unwrap_or(DeviceRole::Unspecified);
    let role_ok = role != DeviceRole::Unspecified && (hello.node_id.is_empty() || role == DeviceRole::Full);
    ensure(role_ok, VErr::RoleDenied)?;
    validate_opt_id(&hello.node_id, "hello.node_id")?;
    validate_opt_id(&hello.known_store_id, "hello.known_store_id")?;
    hello.display_name = fallback_label(&hello.display_name, "Peer");
    sanitize_hello_client_field(&mut hello.client_software, MAX_CLIENT_SOFTWARE_BYTES);
    sanitize_hello_client_field(&mut hello.client_version, MAX_CLIENT_VERSION_BYTES);
    Ok(hello)
}

fn sanitize_board_summary(mut summary: BoardSummary) -> VResult<BoardSummary> {
    validate_sync_id(&summary.store_id, "board_summary.store_id")?;
    check_count(summary.nodes.len(), MAX_SYNC_NODES, "board_summary.nodes")?;
    let now_ms = current_unix_ms();
    let mut seen_nodes = HashSet::with_capacity(summary.nodes.len());
    for node in &mut summary.nodes {
        validate_sync_id(&node.node_id, "node.node_id")?;
        ensure(seen_nodes.insert(node.node_id.clone()), VErr::IdentityConflict("nodes"))?;
        node.display_name = fallback_label(&node.display_name, &node.node_id);
        sanitize_pending_restart(&mut node.pending_restart);
        node.health = if node.online {
            sanitize_home_health(node.health.take(), now_ms)
        } else {
            None
        };
    }
    sanitize_catalog(&mut summary.workspaces, &mut summary.panels, None)?;
    sanitize_machines(&mut summary.machines, None)?;
    sanitize_agent_model_catalogs(&mut summary.agent_models, None)?;
    Ok(summary)
}

/// Drops a restart with no deadline and bounds the reason to one plain line.
pub fn sanitize_pending_restart(restart: &mut Option<PendingRestart>) {
    if let Some(pending) = restart {
        if pending.deadline_ms == 0 {
            *restart = None;
        } else {
            pending.reason = sanitize_label(&pending.reason, MAX_RESTART_REASON_CHARS);
        }
    }
}

fn sanitize_catalog(workspaces: &mut [WorkspaceSummary], panels: &mut [PanelSummary], owner: Option<&str>) -> VResult {
    check_count(workspaces.len(), MAX_SYNC_WORKSPACES, "workspaces")?;
    check_count(panels.len(), MAX_SYNC_TOTAL_PANELS, "panels")?;
    let mut seen_ws = HashSet::with_capacity(workspaces.len());
    for ws in workspaces {
        check_owner(&mut ws.node_id, owner, "workspace.node_id")?;
        validate_sync_id(&ws.workspace_id, "workspace.workspace_id")?;
        let uniq = seen_ws.insert((ws.node_id.clone(), ws.workspace_id.clone()));
        ensure(uniq, VErr::IdentityConflict("workspaces"))?;
        clamp_coords(&mut [&mut ws.position_x, &mut ws.position_y])?;
        ws.name = fallback_label(&ws.name, "Workspace");
        ws.cwd = sanitize_path_display(&ws.cwd);
        ws.origin_label = sanitize_label(&ws.origin_label, MAX_LABEL_CHARS);
        ws.layout = WorkspaceLayoutPreset::try_from(ws.layout).map_or(0, |v| v as i32);
    }
    let (mut seen_panels, mut per_ws) = (HashSet::with_capacity(panels.len()), HashMap::new());
    let now_ms = current_unix_ms();
    panels
        .iter_mut()
        .try_for_each(|p| sanitize_panel_summary(p, owner, now_ms, &mut seen_panels, &mut per_ws))
}

fn sanitize_panel_summary(
    p: &mut PanelSummary,
    owner: Option<&str>,
    now_ms: u64,
    seen: &mut HashSet<(String, String)>,
    per_ws: &mut HashMap<(String, String), usize>,
) -> VResult {
    check_owner(&mut p.node_id, owner, "panel.node_id")?;
    validate_id_pair(&p.panel_id, &p.workspace_id, "panel")?;
    let uniq = seen.insert((p.node_id.clone(), p.panel_id.clone()));
    ensure(uniq, VErr::IdentityConflict("panels"))?;
    let count = per_ws.entry((p.node_id.clone(), p.workspace_id.clone())).or_insert(0);
    *count += 1;
    check_count(*count, MAX_SYNC_PANELS_PER_WORKSPACE, "workspace.panels")?;
    validate_opt_id(&p.active_prompt_id, "panel.active_prompt_id")?;
    if p.owner_panel_id.is_empty() {
        p.owner_updated_at_ms = 0;
    } else {
        validate_sync_id(&p.owner_panel_id, "panel_summary.owner_panel_id")?;
        ensure(
            p.owner_panel_id != p.panel_id,
            VErr::IdentityConflict("panel_summary.owner_panel_id"),
        )?;
    }
    p.kind = PanelKind::try_from(p.kind).map_or(0, |v| v as i32);
    ensure(
        !crate::is_conversation_desktop_id(&p.panel_id) || p.kind == PanelKind::Device as i32,
        VErr::InvalidPayload("panel_summary.kind"),
    )?;
    p.attention = Attention::try_from(p.attention).map_or(0, |v| v as i32);
    p.name = fallback_label(&p.name, "Panel");
    p.title = sanitize_label(&p.title, MAX_LABEL_CHARS);
    p.active_prompt_label = sanitize_label(&p.active_prompt_label, MAX_LABEL_CHARS);
    p.brief_goal = sanitize_brief_field(&p.brief_goal);
    p.brief_now = sanitize_brief_field(&p.brief_now);
    p.brief_result = sanitize_brief_field(&p.brief_result);
    p.agent_why = sanitize_agent_why(p.agent_why.take());
    p.agent_model_wait = sanitize_agent_model_wait(p.agent_model_wait.take());
    if p.active_prompt_id.is_empty() {
        p.prompt_detail.clear();
        p.prompt_tool.clear();
        p.prompt_harmless = false;
    } else {
        p.prompt_detail = sanitize_prompt_detail(&p.prompt_detail);
        p.prompt_tool = sanitize_prompt_tool(&p.prompt_tool);
    }
    (p.rows, p.cols) = (p.rows.min(MAX_TERMINAL_ROWS), p.cols.min(MAX_TERMINAL_COLS));
    let max_sb = u32::try_from(MAX_SYNC_SCROLLBACK_LINES).unwrap_or(u32::MAX);
    p.scrollback_limit = p.scrollback_limit.min(max_sb);
    let hist_cap = if p.scrollback_limit > 0 {
        u64::from(p.scrollback_limit)
    } else {
        MAX_SYNC_SCROLLBACK_LINES as u64
    };
    p.history_lines = p.history_lines.min(hist_cap);
    if let Some(meta) = p.browser_meta.take() {
        p.browser_meta = Some(sanitize_browser_panel_meta(meta)?);
    }
    if let Some(meta) = p.device_meta.take() {
        p.device_meta = Some(sanitize_device_panel_meta(meta, &p.panel_id));
    }
    if !is_valid_agent_model_id(&p.agent_model) {
        p.agent_model.clear();
    }
    if p.agent_model.is_empty() || !is_valid_agent_effort(&p.agent_effort) {
        p.agent_effort.clear();
    }
    p.last_activity_at_ms = clamp_machine_timestamp_ms(p.last_activity_at_ms, now_ms);
    (p.agent_context_tokens, p.agent_cache_expires_at_ms) =
        sanitize_agent_context(p.agent_context_tokens, p.agent_cache_expires_at_ms, now_ms);
    p.agent_update_wait = AgentUpdateWait::try_from(p.agent_update_wait).map_or(0, |v| v as i32);
    clamp_coords(&mut [&mut p.position_x, &mut p.position_y, &mut p.width, &mut p.height])
}

fn sanitize_screen_snapshot(mut s: ScreenSnapshot) -> VResult<ScreenSnapshot> {
    validate_id_pair(&s.node_id, &s.panel_id, "screen_snapshot")?;
    let rev_ok = s.epoch > 0 && s.screen_rev > 0 && s.tail_line_no >= s.base_line_no;
    ensure(rev_ok, VErr::InvalidPayload("screen_snapshot"))?;
    let dims_ok = (1..=MAX_TERMINAL_ROWS).contains(&s.rows)
        && (2..=MAX_TERMINAL_COLS).contains(&s.cols)
        && s.cursor_row < s.rows
        && s.cursor_col <= s.cols;
    ensure(dims_ok, VErr::InvalidGeometry("screen_snapshot"))?;
    check_count(s.lines.len(), s.rows as usize, "screen_snapshot.lines")?;
    sanitize_lines_in_place(&mut s.lines)?;
    s.input_modes &= INPUT_MODES_KNOWN;
    Ok(s)
}

fn sanitize_client_input(mut input: ClientInput) -> VResult<ClientInput> {
    validate_sync_id(&input.device_id, "client_input.device_id")?;
    validate_sync_id(&input.target_node_id, "client_input.target")?;
    ensure(
        !crate::is_conversation_desktop_id(&input.target_panel_id),
        VErr::InvalidPayload("client_input.target"),
    )?;
    if matches!(input.payload, Some(ClientInputPayload::BoardAction(_))) {
        validate_opt_id(&input.target_panel_id, "client_input.target")?;
    } else {
        validate_sync_id(&input.target_panel_id, "client_input.target")?;
    }
    ensure(input.input_seq > 0, VErr::InvalidPayload("client_input.input_seq"))?;
    input.ttl_ms = effective_client_input_ttl_ms(&input);
    input.payload = Some(match input.payload {
        Some(ClientInputPayload::RawBytes(bytes)) => {
            ensure(!bytes.is_empty(), VErr::InvalidPayload("raw_bytes"))?;
            check_len(bytes.len(), MAX_RAW_INPUT_BYTES, "raw_bytes")?;
            ClientInputPayload::RawBytes(bytes)
        }
        Some(ClientInputPayload::PromptAction(a)) => ClientInputPayload::PromptAction(sanitize_prompt_action(a)?),
        Some(ClientInputPayload::BrowserAction(a)) => ClientInputPayload::BrowserAction(sanitize_browser_action(a)?),
        Some(ClientInputPayload::BoardAction(a)) => ClientInputPayload::BoardAction(sanitize_board_action(a)?),
        Some(ClientInputPayload::DeviceAction(a)) => ClientInputPayload::DeviceAction(sanitize_device_action(a)?),
        Some(ClientInputPayload::OpenWaitingQuestions(open)) => {
            ensure(
                (1..=DocumentLimits::MAX_QUESTION_TABS).contains(&(open.count as usize)),
                VErr::InvalidPayload("open_waiting_questions.count"),
            )?;
            ClientInputPayload::OpenWaitingQuestions(open)
        }
        None => return Err(VErr::InvalidPayload("client_input.payload")),
    });
    let raw = matches!(input.payload, Some(ClientInputPayload::RawBytes(_)));
    input.submit &= raw;
    input.direct_terminal_input &= raw && !input.submit;
    input.question_answer = input
        .question_answer
        .filter(|_| raw && !input.submit && !input.direct_terminal_input);
    if let Some(answer) = &input.question_answer {
        // The limit of the question itself, so that a device can name each row that a home shows.
        let label = answer.option_label.as_deref().unwrap_or_default();
        let longest = answer.title.len().max(label.len());
        check_len(longest, DocumentLimits::MAX_TEXT_BYTES, "question_answer")?;
    }
    Ok(input)
}

fn sanitize_prompt_action(mut action: PromptAction) -> VResult<PromptAction> {
    validate_sync_id(&action.prompt_id, "prompt_action.prompt_id")?;
    match PromptDecision::try_from(action.decision).unwrap_or(PromptDecision::Unspecified) {
        PromptDecision::Approve | PromptDecision::Reject if action.reply_text.is_empty() => Ok(action),
        PromptDecision::ReplyText => {
            check_len(action.reply_text.len(), MAX_PROMPT_REPLY_BYTES, "reply_text")?;
            let keep = |ch: &char| matches!(ch, '\n' | '\t') || !ch.is_control();
            let clean: String = action.reply_text.chars().filter(keep).collect();
            ensure(!clean.trim().is_empty(), VErr::InvalidPayload("reply_text"))?;
            action.reply_text = clean;
            Ok(action)
        }
        _ => Err(VErr::InvalidPayload("prompt_decision")),
    }
}

fn check_handshake(version: u32, caps: &[String], max_caps: usize, field: &'static str) -> VResult {
    ensure(version == PROTOCOL_VERSION, VErr::UnsupportedProtocolVersion(version))?;
    check_count(caps.len(), max_caps, field)?;
    caps.iter().try_for_each(|cap| validate_sync_id(cap, field))
}

fn validate_id_pair(a: &str, b: &str, field: &'static str) -> VResult {
    validate_sync_id(a, field).and_then(|()| validate_sync_id(b, field))
}

pub(crate) fn validate_opt_id(raw: &str, field: &'static str) -> VResult {
    if raw.is_empty() {
        return Ok(());
    }
    validate_sync_id(raw, field)
}

fn validate_cursors(cursors: &[PanelSyncCursor]) -> VResult {
    check_count(cursors.len(), MAX_SYNC_CURSORS, "cursors")?;
    for c in cursors {
        validate_id_pair(&c.node_id, &c.panel_id, "cursor")?;
    }
    Ok(())
}

fn check_line_slice(node: &str, panel: &str, range: (u64, u64, u64), lines: &mut [String]) -> VResult {
    validate_id_pair(node, panel, "line_slice")?;
    let end_ok = range.0 > 0 && range.2 >= range.1 && range.2.checked_add(lines.len() as u64).is_some();
    ensure(end_ok, VErr::InvalidPayload("line_slice"))?;
    check_count(lines.len(), MAX_BATCH_LINES, "line_slice")?;
    sanitize_lines_in_place(lines)
}

fn sanitize_lines_in_place(lines: &mut [String]) -> VResult {
    let mut total = 0usize;
    for line in lines {
        let clean = sanitize_ansi_sgr_line(line);
        total = total.saturating_add(clean.len());
        check_len(total, MAX_BATCH_ANSI_BYTES, "terminal_lines")?;
        *line = clean;
    }
    Ok(())
}

fn check_len(len: usize, max: usize, field: &'static str) -> VResult {
    ensure(len <= max, VErr::FieldTooLong(field, max))
}

fn check_count(count: usize, max: usize, field: &'static str) -> VResult {
    ensure(count <= max, VErr::CountExceeded(field, count, max))
}

pub(crate) fn check_owner(node_id: &mut String, owner: Option<&str>, field: &'static str) -> VResult {
    if let Some(expected) = owner {
        if node_id.is_empty() {
            expected.clone_into(node_id);
            return Ok(());
        }
        ensure(node_id == expected, VErr::IdentityConflict(field))?;
    }
    validate_sync_id(node_id, field)
}

pub(crate) fn clamp_coords(coords: &mut [&mut f32]) -> VResult {
    for val in coords {
        ensure(val.is_finite(), VErr::InvalidGeometry("coordinate"))?;
        **val = val.clamp(-MAX_COORDINATE_MAGNITUDE, MAX_COORDINATE_MAGNITUDE);
    }
    Ok(())
}

fn fallback_label(raw: &str, default: &str) -> String {
    let cleaned = sanitize_label(raw, MAX_LABEL_CHARS);
    if cleaned.is_empty() {
        return default.to_string();
    }
    cleaned
}

pub(crate) fn ensure(cond: bool, err: VErr) -> VResult {
    cond.then_some(()).ok_or(err)
}
