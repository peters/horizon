//! Wire bounds, validation, sanitization, reply sizing, and error reply builder for `stories-v1`.

use horizon_conversation::is_deceptive_display_char;
use prost::Message as _;

use crate::agent_model::{is_valid_agent_effort, is_valid_agent_model_id};
use crate::brief::skip_ansi_escape;
use crate::sanitize::{ensure, validate_opt_id};
use crate::{
    CAPABILITY_STORIES_V1, MAX_AGENT_CONTEXT_TOKENS, MAX_LABEL_CHARS, ProtocolValidationError, StoryAgent, StoryHelper,
    StoryListReply, StoryListRequest, StoryListStatus, StoryLooseAgent, StoryPiece, StoryPullRequest, StoryRow,
    StorySettings, StoryState, StoryStep, StoryTokens, sanitize_label, sanitize_pull_request_row, validate_sync_id,
};

/// Maximum number of story rows carried in a [`StoryListReply`].
pub const MAX_STORY_ROWS: usize = 200;

/// Maximum number of finished pieces carried in one [`StoryRow`].
pub const MAX_STORY_PIECES: usize = 64;

/// Maximum number of pull requests carried in one [`StoryRow`].
pub const MAX_STORY_PULL_REQUESTS: usize = 64;

/// Maximum number of plan steps carried in one [`StoryRow`].
pub const MAX_STORY_STEPS: usize = 10;

/// Maximum number of agent sessions carried in one [`StoryRow`].
pub const MAX_STORY_AGENTS: usize = 16;

/// Maximum total number of helpers across all agents in one [`StoryRow`].
pub const MAX_STORY_HELPERS: usize = 32;

/// Maximum number of loose agents carried in a [`StoryListReply`].
pub const MAX_STORY_LOOSE_AGENTS: usize = 64;

/// Maximum encoded byte size of a [`StoryListReply`].
pub const MAX_STORY_LIST_REPLY_BYTES: usize = 768 * 1024;

/// Largest encoded size of `StoryListReply.request_id`: one tag byte and the longest varint.
///
/// The hub puts the request identifier of the away device in the place of its own shorter relay
/// identifier, so a fitted reply keeps this room free.
const REQUEST_ID_ROOM_BYTES: usize = 1 + 10;

/// Maximum character length of a sanitized story or piece title.
pub const MAX_STORY_TITLE_CHARS: usize = 120;

/// Maximum character length of sanitized multi-line `words` or `newest_words`.
pub const MAX_STORY_WORDS_CHARS: usize = 2_000;

/// Maximum character length of one sanitized [`StoryStep::text`].
pub const MAX_STORY_STEP_CHARS: usize = 120;

/// Maximum character length of sanitized `next` or `waits` text.
pub const MAX_STORY_DETAIL_CHARS: usize = 400;

/// Maximum character length of a sanitized [`StoryPiece::sentence`].
pub const MAX_STORY_SENTENCE_CHARS: usize = 240;

/// Maximum character length of each field of [`crate::StoryPieceNumber`].
pub const MAX_STORY_NUMBER_CHARS: usize = 32;

/// Maximum character length of a sanitized [`StoryHelper::name`].
pub const MAX_STORY_HELPER_NAME_CHARS: usize = 80;

const MIN_SHORTEN_WORDS_CHARS: usize = 32;

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// Returns `true` when `capabilities` carries [`CAPABILITY_STORIES_V1`].
#[must_use]
pub fn has_stories_capability<I, S>(capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    capabilities
        .into_iter()
        .any(|cap| cap.as_ref() == CAPABILITY_STORIES_V1)
}

/// Build a non-`Ok` [`StoryListReply`] with empty rows, empty loose agents, `truncated = false`, and `unchanged = false`.
#[must_use]
pub fn story_list_error_reply(node_id: impl Into<String>, request_id: u64, status: StoryListStatus) -> StoryListReply {
    StoryListReply {
        node_id: node_id.into(),
        request_id,
        status: status as i32,
        rows: Vec::new(),
        truncated: false,
        revision: 0,
        unchanged: false,
        home_now_ms: 0,
        loose: Vec::new(),
    }
}

/// Sanitizes multi-line story text (`words` or `newest_words`): strips ANSI escape sequences,
/// C0/C1 controls (except `\n`), and deceptive display characters, normalizes `\r\n` and `\r`
/// to `\n` and `\t` to `' '`, trims outer whitespace, and caps at `max_chars` characters.
/// Returns `(sanitized, was_cut)`.
#[must_use]
pub fn sanitize_story_words(raw: &str, max_chars: usize) -> (String, bool) {
    let bytes = raw.as_bytes();
    let mut cleaned = String::with_capacity(bytes.len().min(max_chars.saturating_mul(2)));
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == 0x1b {
            idx = skip_ansi_escape(bytes, idx);
            continue;
        }
        let Some(ch) = raw[idx..].chars().next() else {
            break;
        };
        idx += ch.len_utf8();
        match ch {
            '\r' => {
                if bytes.get(idx) == Some(&b'\n') {
                    idx += 1;
                }
                cleaned.push('\n');
            }
            '\n' => cleaned.push('\n'),
            '\t' => cleaned.push(' '),
            c if c.is_control() || is_deceptive_display_char(c) => {}
            c => cleaned.push(c),
        }
    }
    let trimmed = cleaned.trim();
    if let Some((byte_idx, _)) = trimmed.char_indices().nth(max_chars) {
        (trimmed[..byte_idx].trim_end().to_owned(), true)
    } else {
        (trimmed.to_owned(), false)
    }
}

/// Keeps only the last path segment of a folder name so full paths never cross the wire.
#[must_use]
pub fn sanitize_story_place(raw: &str) -> String {
    let last = raw
        .split(['/', '\\'])
        .map(str::trim)
        .rfind(|segment| !segment.is_empty())
        .unwrap_or("");
    let clean = sanitize_plain_label(last, MAX_LABEL_CHARS);
    if matches!(clean.as_str(), "" | "." | "..") {
        return String::new();
    }
    clean
}

/// Like [`sanitize_label`], and removes the invisible and direction characters that can disguise text.
fn sanitize_plain_label(raw: &str, max_chars: usize) -> String {
    let stripped: String = raw.chars().filter(|&ch| !is_deceptive_display_char(ch)).collect();
    sanitize_label(&stripped, max_chars)
}

fn sanitize_story_tokens(tokens: &mut Option<StoryTokens>) {
    if let Some(t) = tokens.as_mut()
        && !t.known
    {
        t.input = 0;
        t.cache_write = 0;
        t.cache_read = 0;
        t.output = 0;
        t.complete = false;
    }
}

fn sanitize_story_step(step: &mut StoryStep) {
    step.text = sanitize_plain_label(&step.text, MAX_STORY_STEP_CHARS);
    step.mark = step.mark() as i32;
    step.waits = sanitize_plain_label(&step.waits, MAX_STORY_DETAIL_CHARS);
}

fn sanitize_story_piece(piece: &mut StoryPiece) -> VResult {
    validate_sync_id(&piece.id, "story_piece.id")?;
    piece.title = sanitize_plain_label(&piece.title, MAX_STORY_TITLE_CHARS);
    piece.sentence = sanitize_plain_label(&piece.sentence, MAX_STORY_SENTENCE_CHARS);
    piece.kind = piece.kind() as i32;
    ensure(
        piece.pr_keys.len() <= MAX_STORY_PULL_REQUESTS,
        VErr::CountExceeded("story_piece.pr_keys", piece.pr_keys.len(), MAX_STORY_PULL_REQUESTS),
    )?;
    for key in &mut piece.pr_keys {
        *key = sanitize_plain_label(key, MAX_LABEL_CHARS);
    }
    sanitize_story_tokens(&mut piece.tokens);
    if let Some(film) = piece.film.as_ref() {
        validate_sync_id(&film.key, "story_piece_film.key")?;
    }
    if let Some(number) = piece.number.as_mut() {
        number.before = sanitize_plain_label(&number.before, MAX_STORY_NUMBER_CHARS);
        number.after = sanitize_plain_label(&number.after, MAX_STORY_NUMBER_CHARS);
        number.unit = sanitize_plain_label(&number.unit, MAX_STORY_NUMBER_CHARS);
    }
    Ok(())
}

fn sanitize_story_pull_request(pr: &mut StoryPullRequest) -> VResult {
    let Some(row) = pr.row.as_mut() else {
        return Err(VErr::InvalidPayload("story_pull_request.row"));
    };
    sanitize_pull_request_row(row)?;
    validate_opt_id(&pr.piece_id, "story_pull_request.piece_id")?;
    pr.match_kind = pr.match_kind() as i32;
    Ok(())
}

fn sanitize_story_helper(helper: &mut StoryHelper) {
    helper.name = sanitize_plain_label(&helper.name, MAX_STORY_HELPER_NAME_CHARS);
    if !is_valid_agent_model_id(&helper.model) {
        helper.model.clear();
    }
    helper.state = helper.state() as i32;
    sanitize_story_tokens(&mut helper.tokens);
}

fn sanitize_story_agent(agent: &mut StoryAgent, total_helpers: &mut usize) -> VResult {
    validate_opt_id(&agent.panel_id, "story_agent.panel_id")?;
    agent.agent = agent.agent() as i32;
    if !is_valid_agent_model_id(&agent.model) {
        agent.model.clear();
    }
    if !is_valid_agent_effort(&agent.effort) {
        agent.effort.clear();
    }
    if agent.context_tokens > MAX_AGENT_CONTEXT_TOKENS {
        agent.context_tokens = 0;
    }
    sanitize_story_tokens(&mut agent.tokens);
    *total_helpers = total_helpers.saturating_add(agent.helpers.len());
    ensure(
        *total_helpers <= MAX_STORY_HELPERS,
        VErr::CountExceeded("story_row.helpers", *total_helpers, MAX_STORY_HELPERS),
    )?;
    for helper in &mut agent.helpers {
        sanitize_story_helper(helper);
    }
    Ok(())
}

fn sanitize_story_settings(settings: &mut StorySettings) {
    settings.agent = settings.agent() as i32;
    if !is_valid_agent_model_id(&settings.model) {
        settings.model.clear();
    }
    if !is_valid_agent_effort(&settings.effort) {
        settings.effort.clear();
    }
    if !is_valid_agent_effort(&settings.speed) {
        settings.speed.clear();
    }
}

fn sanitize_story_loose_agent(loose: &mut StoryLooseAgent) -> VResult {
    validate_sync_id(&loose.panel_id, "story_loose_agent.panel_id")?;
    loose.name = sanitize_plain_label(&loose.name, MAX_LABEL_CHARS);
    loose.agent = loose.agent() as i32;
    Ok(())
}

/// Bounds every text field and list of `row`, checks identifiers and pull request rows,
/// preserves line breaks in `words` and `newest_words`, and maps unknown enum values to
/// their unspecified variant without rejecting the row.
///
/// # Errors
/// Returns [`ProtocolValidationError`] if an identifier or nested pull request row is invalid
/// or if a list count exceeds the `stories-v1` limits.
pub fn sanitize_story_row(row: &mut StoryRow) -> VResult {
    validate_sync_id(&row.id, "story_row.id")?;
    row.title = sanitize_plain_label(&row.title, MAX_STORY_TITLE_CHARS);
    let (words, cut_words) = sanitize_story_words(&row.words, MAX_STORY_WORDS_CHARS);
    row.words = words;
    let (newest_words, cut_newest) = sanitize_story_words(&row.newest_words, MAX_STORY_WORDS_CHARS);
    row.newest_words = newest_words;
    row.words_cut |= cut_words || cut_newest;
    row.state = row.state() as i32;
    row.next = sanitize_plain_label(&row.next, MAX_STORY_DETAIL_CHARS);
    row.waits = sanitize_plain_label(&row.waits, MAX_STORY_DETAIL_CHARS);
    row.place = sanitize_story_place(&row.place);

    ensure(
        row.steps.len() <= MAX_STORY_STEPS,
        VErr::CountExceeded("story_row.steps", row.steps.len(), MAX_STORY_STEPS),
    )?;
    for step in &mut row.steps {
        sanitize_story_step(step);
    }

    ensure(
        row.pieces.len() <= MAX_STORY_PIECES,
        VErr::CountExceeded("story_row.pieces", row.pieces.len(), MAX_STORY_PIECES),
    )?;
    for piece in &mut row.pieces {
        sanitize_story_piece(piece)?;
    }

    ensure(
        row.prs.len() <= MAX_STORY_PULL_REQUESTS,
        VErr::CountExceeded("story_row.prs", row.prs.len(), MAX_STORY_PULL_REQUESTS),
    )?;
    for pr in &mut row.prs {
        sanitize_story_pull_request(pr)?;
    }

    ensure(
        row.agents.len() <= MAX_STORY_AGENTS,
        VErr::CountExceeded("story_row.agents", row.agents.len(), MAX_STORY_AGENTS),
    )?;
    let mut total_helpers = 0usize;
    for agent in &mut row.agents {
        sanitize_story_agent(agent, &mut total_helpers)?;
    }

    sanitize_story_tokens(&mut row.tokens);
    if let Some(settings) = row.settings.as_mut() {
        sanitize_story_settings(settings);
    }
    Ok(())
}

/// Trims `reply` so its row count, loose count, and encoded size fit within
/// [`MAX_STORY_LIST_REPLY_BYTES`], setting `truncated = true` whenever anything leaves or shrinks.
/// The reply stays within the limit with every `request_id` that the hub can put in it.
///
/// Eviction order:
/// 1. Oldest finished rows without a live agent.
/// 2. Oldest remaining rows without a live agent.
/// 3. Live rows never leave for size: first their `newest_words` gets shorter, then their finished pieces.
pub fn fit_story_list_reply(reply: &mut StoryListReply) {
    fit_story_list_reply_to(reply, MAX_STORY_LIST_REPLY_BYTES - REQUEST_ID_ROOM_BYTES);
}

/// Like [`fit_story_list_reply`] with an explicit encoded-size ceiling `max_bytes`.
pub fn fit_story_list_reply_to(reply: &mut StoryListReply, max_bytes: usize) {
    while reply.loose.len() > MAX_STORY_LOOSE_AGENTS {
        if let Some(idx) = oldest_loose_index(&reply.loose) {
            reply.loose.remove(idx);
            reply.truncated = true;
        } else {
            break;
        }
    }
    while reply.rows.len() > MAX_STORY_ROWS || reply.encoded_len() > max_bytes {
        if let Some(idx) = oldest_finished_non_live_index(&reply.rows) {
            reply.rows.remove(idx);
            reply.truncated = true;
            continue;
        }
        if let Some(idx) = oldest_non_live_index(&reply.rows) {
            reply.rows.remove(idx);
            reply.truncated = true;
            continue;
        }
        if reply.rows.len() > MAX_STORY_ROWS {
            if let Some(idx) = oldest_any_index(&reply.rows) {
                reply.rows.remove(idx);
                reply.truncated = true;
                continue;
            }
            break;
        }
        if shrink_live_rows(reply) {
            reply.truncated = true;
            continue;
        }
        break;
    }
}

fn has_live_agent(row: &StoryRow) -> bool {
    row.agents.iter().any(|agent| agent.is_live)
}

fn is_finished_row(row: &StoryRow) -> bool {
    row.state() == StoryState::Done || row.finished_ms > 0
}

fn oldest_finished_non_live_index(rows: &[StoryRow]) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| !has_live_agent(row) && is_finished_row(row))
        .min_by_key(|(idx, row)| {
            let end_ms = if row.finished_ms > 0 {
                row.finished_ms
            } else {
                row.updated_ms
            };
            (end_ms, row.updated_ms, row.created_ms, *idx)
        })
        .map(|(idx, _)| idx)
}

fn oldest_non_live_index(rows: &[StoryRow]) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| !has_live_agent(row))
        .min_by_key(|(idx, row)| (row.updated_ms, row.created_ms, *idx))
        .map(|(idx, _)| idx)
}

fn oldest_any_index(rows: &[StoryRow]) -> Option<usize> {
    rows.iter()
        .enumerate()
        .min_by_key(|(idx, row)| (row.updated_ms, row.created_ms, *idx))
        .map(|(idx, _)| idx)
}

fn oldest_loose_index(loose: &[StoryLooseAgent]) -> Option<usize> {
    loose
        .iter()
        .enumerate()
        .min_by_key(|(idx, item)| (item.updated_ms, *idx))
        .map(|(idx, _)| idx)
}

fn shorten_text_in_place(text: &mut String) -> bool {
    if text.is_empty() {
        return false;
    }
    let char_count = text.chars().count();
    if char_count <= MIN_SHORTEN_WORDS_CHARS {
        text.clear();
        return true;
    }
    let target = char_count / 2;
    if let Some((byte_idx, _)) = text.char_indices().nth(target) {
        text.truncate(byte_idx);
        let trimmed_len = text.trim_end().len();
        text.truncate(trimmed_len);
    }
    true
}

fn shrink_live_rows(reply: &mut StoryListReply) -> bool {
    if let Some(row) = reply
        .rows
        .iter_mut()
        .filter(|row| !row.newest_words.is_empty())
        .max_by_key(|row| row.newest_words.len())
        && shorten_text_in_place(&mut row.newest_words)
    {
        row.words_cut = true;
        return true;
    }
    if let Some(piece) = reply
        .rows
        .iter_mut()
        .flat_map(|row| row.pieces.iter_mut())
        .filter(|piece| !piece.sentence.is_empty())
        .max_by_key(|piece| piece.sentence.len())
        && shorten_text_in_place(&mut piece.sentence)
    {
        return true;
    }
    if let Some((row_idx, piece_idx)) = reply
        .rows
        .iter()
        .enumerate()
        .flat_map(|(r_idx, row)| {
            row.pieces
                .iter()
                .enumerate()
                .map(move |(p_idx, piece)| (r_idx, p_idx, piece.finished_ms))
        })
        .min_by_key(|&(r_idx, p_idx, finished_ms)| (finished_ms, r_idx, p_idx))
        .map(|(r_idx, p_idx, _)| (r_idx, p_idx))
    {
        reply.rows[row_idx].pieces.remove(piece_idx);
        return true;
    }
    if let Some(row) = reply
        .rows
        .iter_mut()
        .filter(|row| !row.words.is_empty())
        .max_by_key(|row| row.words.len())
        && shorten_text_in_place(&mut row.words)
    {
        row.words_cut = true;
        return true;
    }
    if let Some(idx) = oldest_loose_index(&reply.loose) {
        reply.loose.remove(idx);
        return true;
    }
    if let Some(row) = reply.rows.iter_mut().max_by_key(|row| row.prs.len())
        && !row.prs.is_empty()
    {
        row.prs.pop();
        return true;
    }
    false
}

pub(crate) fn sanitize_story_list_request(req: StoryListRequest) -> VResult<StoryListRequest> {
    validate_sync_id(&req.node_id, "story_list_request.node_id")?;
    ensure(
        req.request_id > 0,
        VErr::InvalidPayload("story_list_request.request_id"),
    )?;
    Ok(req)
}

pub(crate) fn sanitize_story_list_reply(mut reply: StoryListReply) -> VResult<StoryListReply> {
    validate_sync_id(&reply.node_id, "story_list_reply.node_id")?;
    ensure(
        reply.request_id > 0,
        VErr::InvalidPayload("story_list_reply.request_id"),
    )?;
    let status = reply.status();
    ensure(
        status != StoryListStatus::Unspecified,
        VErr::InvalidPayload("story_list_reply.status"),
    )?;
    ensure(
        reply.encoded_len() <= MAX_STORY_LIST_REPLY_BYTES,
        VErr::FieldTooLong("story_list_reply", MAX_STORY_LIST_REPLY_BYTES),
    )?;
    ensure(
        status == StoryListStatus::Ok
            || (reply.rows.is_empty() && reply.loose.is_empty() && !reply.truncated && !reply.unchanged),
        VErr::InvalidPayload("story_list_reply.rows"),
    )?;
    ensure(
        !reply.unchanged || (reply.rows.is_empty() && reply.loose.is_empty() && !reply.truncated),
        VErr::InvalidPayload("story_list_reply.unchanged"),
    )?;
    ensure(
        reply.rows.len() <= MAX_STORY_ROWS,
        VErr::CountExceeded("story_list_reply.rows", reply.rows.len(), MAX_STORY_ROWS),
    )?;
    ensure(
        reply.loose.len() <= MAX_STORY_LOOSE_AGENTS,
        VErr::CountExceeded("story_list_reply.loose", reply.loose.len(), MAX_STORY_LOOSE_AGENTS),
    )?;
    for row in &mut reply.rows {
        sanitize_story_row(row)?;
    }
    for loose in &mut reply.loose {
        sanitize_story_loose_agent(loose)?;
    }
    Ok(reply)
}
