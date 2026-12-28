//! Pure formatter for the initial note sent to an agent panel started by a story action.
//!
//! Layout (all lines of the user words up to 2,000 characters, followed by at most 7 metadata
//! lines, at most 4,000 characters total):
//! - Sanitized user words as written (never cut by a line limit; cut with `" ..."` only on char bound)
//! - `Story: <title>`
//! - `Piece: <number> <name>` (hand-over only, when a piece or step is targeted)
//! - `Before you: <one sentence of the last finished piece> (<pull request>)` (when available)
//! - `Next: <the open steps>` (when open steps exist)
//! - `You may do this without a question: <enabled switches>` (when any switch is on)
//! - `Ask first for: <disabled switches>` (when any switch is off)
//! - Lane line instruction naming the story slug.

use horizon_conversation::is_deceptive_display_char;
use horizon_sync_protocol::{
    MAX_STORY_DETAIL_CHARS, MAX_STORY_SENTENCE_CHARS, MAX_STORY_STEP_CHARS, MAX_STORY_TITLE_CHARS,
    MAX_STORY_WORDS_CHARS, sanitize_label, sanitize_story_words,
};

use super::StoredStorySettings;

/// Maximum number of metadata lines appended after the user words in a generated story note.
pub const MAX_NOTE_META_LINES: usize = 7;

/// Maximum UTF-8 character count of a generated story note.
pub const MAX_NOTE_CHARS: usize = 4_000;

const CUT_MARK: &str = " ...";
const MAX_SLUG_CHARS: usize = 48;

/// Fixed switch descriptions for `You may do this without a question:` and `Ask first for:`.
struct SwitchEntry {
    label: &'static str,
    enabled: fn(&StoredStorySettings) -> Option<String>,
}

const SWITCH_TABLE: &[SwitchEntry] = &[
    SwitchEntry {
        label: "merge pull requests",
        enabled: |s| s.may_merge.then(|| "merge pull requests".to_owned()),
    },
    SwitchEntry {
        label: "rent RunPod",
        enabled: |s| (s.runpod_usd > 0).then(|| format!("rent RunPod up to ${}", s.runpod_usd)),
    },
    SwitchEntry {
        label: "install on an away device",
        enabled: |s| s.may_install_phone.then(|| "install on an away device".to_owned()),
    },
    SwitchEntry {
        label: "restart the home",
        enabled: |s| s.may_restart_home.then(|| "restart the home".to_owned()),
    },
];

/// Piece or step target for a `hand_over` note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotePieceTarget<'a> {
    pub number: usize,
    pub name: &'a str,
}

/// Summary of the most recent finished piece before a hand-over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteBeforeYou<'a> {
    pub sentence: &'a str,
    pub pr_key: Option<&'a str>,
}

/// Inputs to [`build_story_note`]. All fields are sanitized before inclusion.
#[derive(Clone, Debug)]
pub struct NoteInput<'a> {
    pub words: &'a str,
    pub story_title: &'a str,
    pub slug: &'a str,
    pub hand_over_piece: Option<NotePieceTarget<'a>>,
    pub last_finished_piece: Option<NoteBeforeYou<'a>>,
    pub open_steps: &'a [String],
    pub settings: &'a StoredStorySettings,
}

/// Builds the bounded initial note for a newly started story agent.
///
/// Keeps all lines of the person's sanitized words (up to [`MAX_STORY_WORDS_CHARS`], never cut
/// by a line limit), followed by at most [`MAX_NOTE_META_LINES`] metadata lines, within
/// [`MAX_NOTE_CHARS`] characters total. Never passes unchecked agent text into the note: every
/// metadata field is reduced to a single sanitized line, and user words pass through
/// [`sanitize_story_words`].
#[must_use]
pub fn build_story_note(input: &NoteInput<'_>) -> String {
    let mut meta: Vec<String> = Vec::with_capacity(7);

    let title = sanitize_single_line(input.story_title, MAX_STORY_TITLE_CHARS);
    if !title.is_empty() {
        meta.push(format!("Story: {title}"));
    }

    if let Some(piece) = &input.hand_over_piece {
        let name = sanitize_single_line(piece.name, MAX_STORY_STEP_CHARS);
        if !name.is_empty() {
            if piece.number > 0 {
                meta.push(format!("Piece: {} {name}", piece.number));
            } else {
                meta.push(format!("Piece: {name}"));
            }
        }
    }

    if let Some(before) = &input.last_finished_piece {
        let sentence = sanitize_single_line(before.sentence, MAX_STORY_SENTENCE_CHARS);
        if !sentence.is_empty() {
            let pr = before
                .pr_key
                .map(|key| sanitize_single_line(key, 64))
                .filter(|key| !key.is_empty());
            match pr {
                Some(pr) => meta.push(format!("Before you: {sentence} ({pr})")),
                None => meta.push(format!("Before you: {sentence}")),
            }
        }
    }

    let clean_steps: Vec<String> = input
        .open_steps
        .iter()
        .map(|s| sanitize_single_line(s, MAX_STORY_STEP_CHARS))
        .filter(|s| !s.is_empty())
        .collect();
    if !clean_steps.is_empty() {
        let joined = sanitize_single_line(&clean_steps.join("; "), MAX_STORY_DETAIL_CHARS);
        if !joined.is_empty() {
            meta.push(format!("Next: {joined}"));
        }
    }

    let (may_do, ask_first) = format_switches(input.settings);
    if !may_do.is_empty() {
        meta.push(format!("You may do this without a question: {}", may_do.join(", ")));
    }
    if !ask_first.is_empty() {
        meta.push(format!("Ask first for: {}", ask_first.join(", ")));
    }

    let slug = sanitize_slug(input.slug);
    meta.push(format!("Report progress with a [lane {slug}] line."));

    if meta.len() > MAX_NOTE_META_LINES {
        meta.truncate(MAX_NOTE_META_LINES);
    }

    let meta_block = meta.join("\n");
    let meta_chars = meta_block.chars().count();
    // 1 extra char for the separating '\n' between words and meta_block.
    let words_char_budget = MAX_STORY_WORDS_CHARS.min(MAX_NOTE_CHARS.saturating_sub(meta_chars + 1));

    let words_block = fit_words(input.words, words_char_budget);
    if words_block.is_empty() {
        return meta_block;
    }
    format!("{words_block}\n{meta_block}")
}

fn format_switches(settings: &StoredStorySettings) -> (Vec<String>, Vec<String>) {
    let mut may_do = Vec::new();
    let mut ask_first = Vec::new();
    for entry in SWITCH_TABLE {
        if let Some(enabled_text) = (entry.enabled)(settings) {
            may_do.push(enabled_text);
        } else {
            ask_first.push(entry.label.to_owned());
        }
    }
    (may_do, ask_first)
}

fn fit_words(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let (mut clean, was_cut_by_sanitizer) = sanitize_story_words(raw, max_chars);
    if was_cut_by_sanitizer || clean.chars().count() > max_chars {
        clean = append_cut_mark(&clean, max_chars);
    }
    clean
}

fn append_cut_mark(text: &str, max_chars: usize) -> String {
    let mark_len = CUT_MARK.chars().count();
    if max_chars <= mark_len {
        return text.chars().take(max_chars).collect();
    }
    let keep_chars = max_chars - mark_len;
    let trimmed: String = text.chars().take(keep_chars).collect();
    let trimmed = trimmed.trim_end();
    format!("{trimmed}{CUT_MARK}")
}

fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let stripped: String = raw.chars().filter(|&ch| !is_deceptive_display_char(ch)).collect();
    sanitize_label(&stripped, max_chars)
}

fn sanitize_slug(raw: &str) -> String {
    let clean: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(MAX_SLUG_CHARS)
        .collect();
    if clean.is_empty() { "story".to_owned() } else { clean }
}
