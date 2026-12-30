//! The alert that the scheduler hands to the relay, its subject, and its deterministic keys.

use std::borrow::Cow;

use sha2::{Digest, Sha256};

/// Optional structured subject carried inside a sealed outbound push alert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushSubject {
    Question { question_id: String, panel_id: String },
    Ready { repository: String, number: u64 },
    Notice { panel_id: String },
}

/// Sanitized outbound push descriptor ready for sealing by the relay transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundPush {
    /// Deterministic idempotency key (`16` bytes, suitable for `b64u` encoding).
    pub push_id: [u8; 16],
    /// Deterministic panel or digest collapse key (`16` bytes); `None` for silent badge-only updates.
    pub panel_collapse_id: Option<[u8; 16]>,
    pub panel_label: String,
    pub workspace_label: Option<String>,
    pub prompt_label: Cow<'static, str>,
    pub panel_unhandled_count: u32,
    pub badge: u32,
    pub sound: bool,
    pub remove: bool,
    /// Number of distinct prompts folded into this alert when > 1.
    pub digest_count: u32,
    pub subject: Option<PushSubject>,
}

pub(super) fn hash16(input: &str) -> [u8; 16] {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}
