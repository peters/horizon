//! Plain-text agent question alert metadata, text bounds, and repeat-alert history.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const QUESTION_ALERT_DELAY_SECS: u64 = 120;
pub const QUESTION_SETTLE_SECS: u64 = 90;
pub const QUESTION_REPEAT_SILENT_SECS: u64 = 24 * 3600;
pub const MAX_QUESTION_LABEL_CHARS: usize = 240;
pub const MAX_RECENT_QUESTIONS: usize = 64;

/// Plain-text question details attached to a [`super::PromptInput`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlainQuestion {
    pub id: String,
    pub text: String,
    pub asks: [u8; 32],
}

/// Optional structured subject carried inside a sealed outbound push alert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushSubject {
    Question { question_id: String, panel_id: String },
}

/// Durable metadata for an unhandled plain-text agent question (text is never stored).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredPlainQuestion {
    pub question_id: String,
    pub asks: [u8; 32],
    #[serde(default)]
    pub silent_repeat: bool,
}

/// Durable record of a recently alerted plain-text question for 24-hour repeat silencing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentQuestionAlert {
    pub prompt_id: String,
    pub asks: [u8; 32],
    pub alerted_at: u64,
}

/// SHA-256 digest of the newest message of the person, short answers included, to detect a reply between repeats.
///
/// `line` is the line of the message in the terminal log, so two messages with the same words give two digests.
#[must_use]
pub fn plain_question_asks_hash(line: u64, text: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(line.to_le_bytes());
    hasher.update(text.as_bytes());
    hasher.finalize().into()
}

pub(crate) fn clean_text_bounded(raw: &str, max_chars: usize) -> String {
    let (mut out, mut prev_space, mut count) = (String::new(), true, 0usize);
    for ch in raw.chars() {
        if count >= max_chars {
            break;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
                count += 1;
            }
        } else {
            out.push(ch);
            prev_space = false;
            count += 1;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(crate) fn clean_question_text(raw: &str) -> String {
    clean_text_bounded(raw, MAX_QUESTION_LABEL_CHARS)
}

pub(crate) fn is_recent_question_repeat(
    recent: &[RecentQuestionAlert],
    prompt_id: &str,
    asks: [u8; 32],
    now: u64,
) -> bool {
    recent.iter().any(|entry| {
        entry.prompt_id == prompt_id
            && entry.asks == asks
            && now.saturating_sub(entry.alerted_at) < QUESTION_REPEAT_SILENT_SECS
    })
}

pub(crate) fn record_recent_question(recent: &mut Vec<RecentQuestionAlert>, prompt_id: &str, asks: [u8; 32], now: u64) {
    recent.retain(|entry| entry.prompt_id != prompt_id);
    if recent.len() >= MAX_RECENT_QUESTIONS
        && let Some((oldest_idx, _)) = recent.iter().enumerate().min_by_key(|(_, entry)| entry.alerted_at)
    {
        recent.remove(oldest_idx);
    }
    recent.push(RecentQuestionAlert {
        prompt_id: prompt_id.to_owned(),
        asks,
        alerted_at: now,
    });
}
