//! Pure parser for agent `show` lines and quiet-row classification.
//!
//! A `show` line is a single plain-text line, alone in its paragraph, that an
//! agent writes to describe what one finished piece of a story shows:
//!
//! `[show <slug>] <title> | <kind>: <value> | says: <one sentence> | step: <n> | pr: #123`
//!
//! All text comes from untrusted agent output. Every stored text field passes
//! through the shared sanitizer and character bounds of [`crate::why`], and
//! shares the field splitter and slug check of [`crate::lane`]. This module
//! performs no I/O, starts no threads, and has no UI dependency.

use crate::lane::{
    LANE_LINE_MAX_BYTES, LANE_ROW_MAX_TRAILING_PARAGRAPHS, LANE_SLUG_MAX_CHARS, LANE_TITLE_MAX_CHARS, LaneLine,
    flatten_paragraph_inlines, for_each_pipe_field, is_lane_row_candidate, is_valid_slug, lane_row_at,
    paragraph_has_plain_prefix, parse_lane_line, sanitize_optional,
};
use crate::model::{DocumentLimits, Inline, InlineStyle, Node, is_deceptive_display_char};
use crate::why::sanitize_and_bound;

/// Maximum UTF-8 byte length accepted by [`parse_show_line`].
pub const SHOW_LINE_MAX_BYTES: usize = LANE_LINE_MAX_BYTES;
/// Maximum character length of a sanitized `show` title.
pub const SHOW_TITLE_MAX_CHARS: usize = LANE_TITLE_MAX_CHARS;
/// Maximum character length of a sanitized `says` or `question` sentence.
pub const SHOW_SENTENCE_MAX_CHARS: usize = 240;
/// Maximum character length of each part of `number: <before> -> <after> <unit>`.
pub const SHOW_NUMBER_PART_MAX_CHARS: usize = 32;
/// Maximum UTF-8 byte length of a `try:` local loopback address.
pub const SHOW_TRY_ADDRESS_MAX_BYTES: usize = 512;
/// Maximum UTF-8 byte length of a `film:` local file path.
pub const SHOW_PATH_MAX_BYTES: usize = 1_024;
/// Maximum accepted pull request number in `pr:`.
pub const SHOW_MAX_PR_NUMBER: u64 = 999_999_999;

const MAX_OWNER_LEN: usize = 39;
const MAX_REPO_NAME_LEN: usize = 100;

/// Before/after measurement parsed from `number: <before> -> <after> <unit>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowNumber {
    pub before: String,
    pub after: String,
    pub unit: String,
}

/// Optional pull request reference parsed from `pr: #123` or `pr: owner/repo#123`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowPrRef {
    pub repository: Option<String>,
    pub number: u64,
}

/// Presentation kind and value parsed from the single kind field of a `show` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShowKind {
    Film(String),
    Number(ShowNumber),
    Try(String),
    Question(String),
    Pictures,
}

impl ShowKind {
    /// Short display word drawn on a quiet show row.
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::Film(_) => "film",
            Self::Number(_) => "number",
            Self::Try(_) => "try",
            Self::Question(_) => "question",
            Self::Pictures => "pictures",
        }
    }
}

/// Parsed representation of one valid `show` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowLine {
    pub slug: String,
    pub title: String,
    pub kind: ShowKind,
    pub says: Option<String>,
    pub step: Option<u16>,
    pub pr: Option<ShowPrRef>,
}

impl ShowLine {
    /// Plain text drawn for a quiet show row and searched by conversation find:
    /// `"Shows"`, one space, the title, one space, and the kind word.
    #[must_use]
    pub fn row_text(&self) -> String {
        let kind = self.kind.word();
        let mut out = String::with_capacity("Shows".len() + 1 + self.title.len() + 1 + kind.len());
        out.push_str("Shows ");
        out.push_str(&self.title);
        out.push(' ');
        out.push_str(kind);
        out
    }

    /// Sentence shown for this piece: the question text for [`ShowKind::Question`],
    /// otherwise the optional `says` sentence.
    #[must_use]
    pub fn sentence(&self) -> Option<&str> {
        match &self.kind {
            ShowKind::Question(question) => Some(question.as_str()),
            ShowKind::Film(_) | ShowKind::Number(_) | ShowKind::Try(_) | ShowKind::Pictures => self.says.as_deref(),
        }
    }
}

/// Either quiet status row that an agent message can render in the conversation view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuietRow {
    Lane(LaneLine),
    Show(ShowLine),
}

impl QuietRow {
    /// Plain text drawn for this quiet row, copied by selection, and searched by find.
    #[must_use]
    pub fn row_text(&self) -> String {
        match self {
            Self::Lane(line) => line.row_text(),
            Self::Show(line) => line.row_text(),
        }
    }
}

/// Parses a single plain-text `show` line.
///
/// Returns `None` if the line exceeds [`SHOW_LINE_MAX_BYTES`], lacks a valid
/// `[show <slug>] ` prefix, has an empty title, has zero or multiple kind fields,
/// or carries an invalid value for its kind field. Unknown fields are ignored.
#[must_use]
pub fn parse_show_line(text: &str) -> Option<ShowLine> {
    if text.len() > SHOW_LINE_MAX_BYTES {
        return None;
    }
    let trimmed = text.trim();
    let after_prefix = trimmed.strip_prefix("[show ")?;
    let close_idx = after_prefix
        .as_bytes()
        .iter()
        .take(LANE_SLUG_MAX_CHARS + 1)
        .position(|&byte| byte == b']')?;
    let slug_str = &after_prefix[..close_idx];
    if !is_valid_slug(slug_str) {
        return None;
    }
    let rest = after_prefix[close_idx + 1..].strip_prefix(' ')?;

    let mut title: Option<String> = None;
    let mut kind: Option<ShowKind> = None;
    let mut says: Option<String> = None;
    let mut step: Option<u16> = None;
    let mut pr: Option<ShowPrRef> = None;
    let mut invalid = false;
    let mut is_first = true;

    for_each_pipe_field(rest, |field| {
        if invalid {
            return;
        }
        if is_first {
            is_first = false;
            title = sanitize_optional(field, SHOW_TITLE_MAX_CHARS);
            if title.is_none() {
                invalid = true;
            }
            return;
        }
        if field.is_empty() {
            return;
        }
        match parse_kind_field(field) {
            KindFieldResult::NotKind => {
                if let Some(val) = field.strip_prefix("says:") {
                    says = sanitize_optional(val, SHOW_SENTENCE_MAX_CHARS);
                } else if let Some(val) = field.strip_prefix("step:") {
                    if let Some(parsed) = parse_show_step(val) {
                        step = Some(parsed);
                    }
                } else if let Some(val) = field.strip_prefix("pr:")
                    && let Some(parsed) = parse_show_pr(val)
                {
                    pr = Some(parsed);
                }
            }
            KindFieldResult::Invalid => {
                invalid = true;
            }
            KindFieldResult::Valid(parsed_kind) => {
                if kind.is_some() {
                    invalid = true;
                } else {
                    kind = Some(parsed_kind);
                }
            }
        }
    });

    if invalid {
        return None;
    }
    Some(ShowLine {
        slug: slug_str.to_owned(),
        title: title?,
        kind: kind?,
        says,
        step,
        pr,
    })
}

enum KindFieldResult {
    NotKind,
    Invalid,
    Valid(ShowKind),
}

fn parse_kind_field(field: &str) -> KindFieldResult {
    if let Some(val) = field.strip_prefix("film:") {
        return match parse_film_path(val) {
            Some(path) => KindFieldResult::Valid(ShowKind::Film(path)),
            None => KindFieldResult::Invalid,
        };
    }
    if let Some(val) = field.strip_prefix("number:") {
        return match parse_show_number(val) {
            Some(num) => KindFieldResult::Valid(ShowKind::Number(num)),
            None => KindFieldResult::Invalid,
        };
    }
    if let Some(val) = field.strip_prefix("try:") {
        return match parse_try_address(val) {
            Some(addr) => KindFieldResult::Valid(ShowKind::Try(addr)),
            None => KindFieldResult::Invalid,
        };
    }
    if let Some(val) = field.strip_prefix("question:") {
        return match sanitize_optional(val, SHOW_SENTENCE_MAX_CHARS) {
            Some(question) => KindFieldResult::Valid(ShowKind::Question(question)),
            None => KindFieldResult::Invalid,
        };
    }
    if field == "pictures" {
        return KindFieldResult::Valid(ShowKind::Pictures);
    }
    if field.starts_with("pictures:") {
        return KindFieldResult::Invalid;
    }
    KindFieldResult::NotKind
}

fn parse_film_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > SHOW_PATH_MAX_BYTES
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || is_deceptive_display_char(ch))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn parse_show_number(raw: &str) -> Option<ShowNumber> {
    let (left, right) = raw.split_once("->")?;
    let before = sanitize_optional(left, SHOW_NUMBER_PART_MAX_CHARS)?;
    let right_trimmed = right.trim();
    if right_trimmed.is_empty() {
        return None;
    }
    let (after_raw, unit_raw) = match right_trimmed.split_once(char::is_whitespace) {
        Some((after, unit)) => (after, unit),
        None => (right_trimmed, ""),
    };
    let after = sanitize_optional(after_raw, SHOW_NUMBER_PART_MAX_CHARS)?;
    let unit = sanitize_and_bound(unit_raw, SHOW_NUMBER_PART_MAX_CHARS);
    Some(ShowNumber { before, after, unit })
}

/// Validates a `try:` local loopback address.
///
/// Accepts only `http://` or `https://` with host `localhost`, `127.0.0.1`, or
/// `[::1]`, an explicit port (`1..=65535`, no leading zero), and an optional
/// path and query. Rejects addresses longer than [`SHOW_TRY_ADDRESS_MAX_BYTES`],
/// userinfo (`@`), backslashes, fragments (`#`), whitespace, control characters,
/// and deceptive display characters.
#[must_use]
pub fn parse_try_address(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > SHOW_TRY_ADDRESS_MAX_BYTES {
        return None;
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || is_deceptive_display_char(ch) || matches!(ch, '\\' | '#'))
    {
        return None;
    }
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))?;
    let auth_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }

    let port_str = if let Some(after_ipv6) = authority.strip_prefix("[::1]:") {
        after_ipv6
    } else {
        let (host, port) = authority.split_once(':')?;
        if host != "localhost" && host != "127.0.0.1" {
            return None;
        }
        port
    };

    if port_str.is_empty() || port_str.starts_with('0') || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }

    Some(trimmed.to_owned())
}

fn parse_show_step(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('0') || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let step: u16 = trimmed.parse().ok()?;
    (step >= 1).then_some(step)
}

fn parse_show_pr(raw: &str) -> Option<ShowPrRef> {
    let trimmed = raw.trim();
    if let Some(digits) = trimmed.strip_prefix('#') {
        let number = parse_pr_digits(digits)?;
        return Some(ShowPrRef {
            repository: None,
            number,
        });
    }
    let (repo, digits) = trimmed.split_once('#')?;
    if !is_valid_repo_name(repo) {
        return None;
    }
    let number = parse_pr_digits(digits)?;
    Some(ShowPrRef {
        repository: Some(repo.to_owned()),
        number,
    })
}

fn parse_pr_digits(digits: &str) -> Option<u64> {
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits
        .parse::<u64>()
        .ok()
        .filter(|n| (1..=SHOW_MAX_PR_NUMBER).contains(n))
}

fn is_valid_repo_name(raw: &str) -> bool {
    let Some((owner, name)) = raw.split_once('/') else {
        return false;
    };
    let owner_ok =
        (1..=MAX_OWNER_LEN).contains(&owner.len()) && owner.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let name_ok = (1..=MAX_REPO_NAME_LEN).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    owner_ok && name_ok
}

/// Gives each `show` and `lane` line at the end of a message its own paragraph.
///
/// An agent can write the lines under each other without an empty line. They
/// then arrive as one paragraph, and the lane line would be lost. Reads only
/// the last node. A paragraph stays as it is when one part is not a valid line.
pub(crate) fn split_adjacent_lines(nodes: &mut Vec<Node>) {
    let Some(parts) = nodes.last().and_then(adjacent_lines) else {
        return;
    };
    if nodes.len() - 1 + parts.len() > DocumentLimits::MAX_NODES_PER_CONTAINER {
        return;
    }
    nodes.pop();
    nodes.extend(parts.into_iter().map(Node::Paragraph));
}

fn adjacent_lines(node: &Node) -> Option<Vec<Vec<Inline>>> {
    let Node::Paragraph(inlines) = node else {
        return None;
    };
    if !paragraph_has_plain_prefix(node, "[show ") {
        return None;
    }
    let mut parts = vec![Vec::new()];
    for inline in inlines {
        let mut rest = inline.text.as_str();
        while inline.style == InlineStyle::NONE
            && inline.link.is_none()
            && let Some(at) = next_line_start(rest)
        {
            push_text(&mut parts, inline, rest[..at].trim_end());
            if parts.len() == LANE_ROW_MAX_TRAILING_PARAGRAPHS {
                return None;
            }
            parts.push(Vec::new());
            rest = &rest[at..];
        }
        push_text(&mut parts, inline, rest);
    }
    (parts.len() > 1 && parts.iter().all(|part| is_status_line(part))).then_some(parts)
}

/// Byte offset of the next `[show ` or `[lane ` that follows white space.
fn next_line_start(text: &str) -> Option<usize> {
    text.match_indices('[').map(|(at, _)| at).find(|&at| {
        text[..at].ends_with([' ', '\n']) && (text[at..].starts_with("[lane ") || text[at..].starts_with("[show "))
    })
}

fn push_text(parts: &mut [Vec<Inline>], source: &Inline, text: &str) {
    if let Some(part) = parts.last_mut()
        && !text.is_empty()
    {
        part.push(Inline {
            text: text.to_owned(),
            style: source.style,
            link: source.link.clone(),
        });
    }
}

fn is_status_line(inlines: &[Inline]) -> bool {
    flatten_paragraph_inlines(inlines, SHOW_LINE_MAX_BYTES)
        .is_some_and(|text| parse_lane_line(&text).is_some() || parse_show_line(&text).is_some())
}

/// Zero-allocation candidate check for whether top-level agent node
/// `nodes[idx]` may render as a quiet `show` row.
#[must_use]
pub fn is_show_row_candidate(nodes: &[Node], idx: usize) -> bool {
    nodes
        .get(idx)
        .is_some_and(|node| paragraph_has_plain_prefix(node, "[show "))
}

/// Parse top-level agent node `nodes[idx]` as a quiet `show` row.
#[must_use]
pub fn show_row_at(nodes: &[Node], idx: usize) -> Option<ShowLine> {
    let node = nodes.get(idx)?;
    if !paragraph_has_plain_prefix(node, "[show ") {
        return None;
    }
    let Node::Paragraph(inlines) = node else {
        return None;
    };
    let flat = flatten_paragraph_inlines(inlines, SHOW_LINE_MAX_BYTES)?;
    parse_show_line(&flat)
}

/// Zero-allocation candidate check for whether top-level agent node
/// `nodes[idx]` may render as either a lane row or a show row.
#[must_use]
pub fn is_quiet_row_candidate(nodes: &[Node], idx: usize) -> bool {
    is_lane_row_candidate(nodes, idx) || is_show_row_candidate(nodes, idx)
}

/// Parse top-level agent node `nodes[idx]` as either a lane row or a show row.
#[must_use]
pub fn quiet_row_at(nodes: &[Node], idx: usize) -> Option<QuietRow> {
    if let Some(lane) = lane_row_at(nodes, idx) {
        return Some(QuietRow::Lane(lane));
    }
    show_row_at(nodes, idx).map(QuietRow::Show)
}

#[cfg(test)]
mod tests;
