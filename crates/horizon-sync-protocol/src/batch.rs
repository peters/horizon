use std::io;

use serde::Serialize;

use crate::{
    MAX_SYNC_BATCH_JSON_BYTES, MAX_UPDATES_PER_PUSH, RelayMessage, SyncBrowserFrame, SyncEvent, SyncEventPayload,
    SyncTerminalContent, SyncWorkspace,
};

struct ByteCounter(usize);

impl io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn json_byte_len<T: Serialize>(value: &T) -> usize {
    let mut counter = ByteCounter(0);
    if serde_json::to_writer(&mut counter, value).is_ok() {
        counter.0
    } else {
        MAX_SYNC_BATCH_JSON_BYTES
    }
}

/// Split `updates` into bounded batches (`<= MAX_UPDATES_PER_PUSH` items and
/// `<= MAX_SYNC_BATCH_JSON_BYTES` serialized JSON per batch; an individual payload
/// larger than `MAX_SYNC_BATCH_JSON_BYTES` is emitted in its own 1-item batch).
#[must_use]
pub fn chunk_updates_for_push(updates: Vec<SyncEventPayload>) -> Vec<Vec<SyncEventPayload>> {
    const WRAPPER_OVERHEAD: usize = 32;
    let mut batches = Vec::new();
    let mut current = Vec::new();
    let mut current_bytes = WRAPPER_OVERHEAD;

    for payload in updates {
        let item_bytes = json_byte_len(&payload).saturating_add(2);
        if !current.is_empty()
            && (current.len() >= MAX_UPDATES_PER_PUSH
                || current_bytes.saturating_add(item_bytes) > MAX_SYNC_BATCH_JSON_BYTES)
        {
            batches.push(std::mem::take(&mut current));
            current_bytes = WRAPPER_OVERHEAD;
        }
        current_bytes = current_bytes.saturating_add(item_bytes);
        current.push(payload);
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

/// Split `events` into bounded `RelayMessage::Events` frames (`<= MAX_SYNC_BATCH_JSON_BYTES`
/// serialized JSON per message, or 1 event when an individual event exceeds that soft target).
#[must_use]
pub fn chunk_sync_events(events: Vec<SyncEvent>) -> Vec<RelayMessage> {
    const WRAPPER_OVERHEAD: usize = 32;
    let mut out = Vec::new();
    let mut current = Vec::new();
    let mut current_bytes = WRAPPER_OVERHEAD;

    for ev in events {
        let item_bytes = json_byte_len(&ev).saturating_add(2);
        if !current.is_empty()
            && (current.len() >= MAX_UPDATES_PER_PUSH
                || current_bytes.saturating_add(item_bytes) > MAX_SYNC_BATCH_JSON_BYTES)
        {
            out.push(RelayMessage::Events {
                events: std::mem::take(&mut current),
            });
            current_bytes = WRAPPER_OVERHEAD;
        }
        current_bytes = current_bytes.saturating_add(item_bytes);
        current.push(ev);
    }
    if !current.is_empty() {
        out.push(RelayMessage::Events { events: current });
    }
    out
}

/// Pack a snapshot into an initial `RelayMessage::Snapshot` followed by zero or more
/// `RelayMessage::SnapshotChunk` frames so no single WebSocket frame exceeds
/// [`MAX_SYNC_BATCH_JSON_BYTES`] unless a single browser PNG itself is larger.
#[must_use]
pub fn chunk_snapshot(
    seq: u64,
    host_online: bool,
    host_name: Option<String>,
    workspaces: Vec<SyncWorkspace>,
    terminals: Vec<SyncTerminalContent>,
    browser_frames: Vec<SyncBrowserFrame>,
) -> Vec<RelayMessage> {
    const HEADER_OVERHEAD: usize = 160;
    let ws_bytes = json_byte_len(&workspaces);
    let mut used = HEADER_OVERHEAD.saturating_add(ws_bytes);

    let mut first_terms = Vec::new();
    let mut first_browsers = Vec::new();
    let mut rest_terms = Vec::new();
    let mut rest_browsers = Vec::new();
    let mut spilled = false;

    for term in terminals {
        let sz = json_byte_len(&term).saturating_add(2);
        if !spilled && used.saturating_add(sz) <= MAX_SYNC_BATCH_JSON_BYTES {
            used = used.saturating_add(sz);
            first_terms.push(term);
        } else {
            spilled = true;
            rest_terms.push(term);
        }
    }

    for frame in browser_frames {
        let sz = json_byte_len(&frame).saturating_add(2);
        if !spilled && used.saturating_add(sz) <= MAX_SYNC_BATCH_JSON_BYTES {
            used = used.saturating_add(sz);
            first_browsers.push(frame);
        } else {
            spilled = true;
            rest_browsers.push(frame);
        }
    }

    let mut messages = vec![RelayMessage::Snapshot {
        seq,
        host_online,
        host_name,
        workspaces,
        terminals: first_terms,
        browser_frames: first_browsers,
    }];

    append_snapshot_chunks(&mut messages, seq, rest_terms, rest_browsers);
    messages
}

fn append_snapshot_chunks(
    messages: &mut Vec<RelayMessage>,
    seq: u64,
    terminals: Vec<SyncTerminalContent>,
    browser_frames: Vec<SyncBrowserFrame>,
) {
    const CHUNK_OVERHEAD: usize = 96;
    let mut cur_terms = Vec::new();
    let mut cur_browsers = Vec::new();
    let mut cur_bytes = CHUNK_OVERHEAD;

    for term in terminals {
        let sz = json_byte_len(&term).saturating_add(2);
        if (!cur_terms.is_empty() || !cur_browsers.is_empty())
            && cur_bytes.saturating_add(sz) > MAX_SYNC_BATCH_JSON_BYTES
        {
            messages.push(RelayMessage::SnapshotChunk {
                seq,
                terminals: std::mem::take(&mut cur_terms),
                browser_frames: std::mem::take(&mut cur_browsers),
            });
            cur_bytes = CHUNK_OVERHEAD;
        }
        cur_bytes = cur_bytes.saturating_add(sz);
        cur_terms.push(term);
    }

    for frame in browser_frames {
        let sz = json_byte_len(&frame).saturating_add(2);
        if (!cur_terms.is_empty() || !cur_browsers.is_empty())
            && cur_bytes.saturating_add(sz) > MAX_SYNC_BATCH_JSON_BYTES
        {
            messages.push(RelayMessage::SnapshotChunk {
                seq,
                terminals: std::mem::take(&mut cur_terms),
                browser_frames: std::mem::take(&mut cur_browsers),
            });
            cur_bytes = CHUNK_OVERHEAD;
        }
        cur_bytes = cur_bytes.saturating_add(sz);
        cur_browsers.push(frame);
    }

    if !cur_terms.is_empty() || !cur_browsers.is_empty() {
        messages.push(RelayMessage::SnapshotChunk {
            seq,
            terminals: cur_terms,
            browser_frames: cur_browsers,
        });
    }
}
