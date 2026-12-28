//! Pure rules for converting, capping, and joining `show` lines onto finished
//! story pieces.
//!
//! Performs no I/O and starts no threads.

use std::collections::HashMap;

use horizon_conversation::ShowKind;

use crate::agent_work::SessionShow;

use super::model::{
    MAX_STORY_FOLDER_CHARS, MAX_STORY_PIECE_TITLE_CHARS, MAX_STORY_SESSION_ID_CHARS, MAX_STORY_SHOW_SENTENCE_CHARS,
    MAX_STORY_SHOW_VALUE_CHARS, MAX_STORY_TITLE_CHARS, StoredShowNumber, StoryPiece, StoryPieceKind, StoryPullRequest,
    StoryShow, StoryShowKind, StoryStep, cut_chars,
};
use super::pieces::normalize_step_key;

/// Sort position used for standalone `show` pieces so they sort after plan
/// steps that finished at the exact same millisecond.
pub const SHOW_PIECE_POSITION: i64 = i64::MAX - 1;

/// Target that a [`StoryShow`] resolves to when joining a story's pieces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShowJoinTarget {
    /// Joins an existing finished piece at index `usize` in `pieces`.
    ExistingPiece(usize),
    /// Targets a plan step that is not done yet; waits until it finishes.
    WaitingForStep,
    /// Makes its own standalone `StoryPieceKind::Show` piece.
    OwnPiece,
}

/// Converts a parsed [`SessionShow`] into a bounded [`StoryShow`] ready for
/// `story_shows`.
#[must_use]
pub fn story_show_from_session_show(
    story_id: &str,
    plan: &[StoryStep],
    session_id: &str,
    folder: &str,
    show: &SessionShow,
    now_ms: i64,
) -> Option<StoryShow> {
    let show_key = normalize_step_key(&show.line.title);
    if show_key.is_empty() {
        return None;
    }
    let title = cut_chars(show.line.title.trim(), MAX_STORY_TITLE_CHARS).0;
    if title.is_empty() {
        return None;
    }

    let (kind, raw_value, raw_sentence) = match &show.line.kind {
        ShowKind::Film(path) => (
            StoryShowKind::Film,
            path.clone(),
            show.line.says.clone().unwrap_or_default(),
        ),
        ShowKind::Number(num) => {
            let encoded = encode_show_number(&StoredShowNumber {
                before: num.before.clone(),
                after: num.after.clone(),
                unit: num.unit.clone(),
            });
            (
                StoryShowKind::Number,
                encoded,
                show.line.says.clone().unwrap_or_default(),
            )
        }
        ShowKind::Try(address) => (
            StoryShowKind::Try,
            address.clone(),
            show.line.says.clone().unwrap_or_default(),
        ),
        ShowKind::Question(question) => (StoryShowKind::Question, String::new(), question.clone()),
        ShowKind::Pictures => (
            StoryShowKind::Pictures,
            String::new(),
            show.line.says.clone().unwrap_or_default(),
        ),
    };

    let step_key = show
        .line
        .step
        .and_then(|n| usize::from(n).checked_sub(1))
        .and_then(|idx| plan.get(idx))
        .map(|step| normalize_step_key(&step.text))
        .filter(|key| !key.is_empty());

    let repository = show.line.pr.as_ref().and_then(|pr| pr.repository.clone());
    let number = show.line.pr.as_ref().map(|pr| pr.number);

    Some(StoryShow {
        story_id: story_id.to_owned(),
        show_key,
        title,
        kind,
        value: cut_chars(&raw_value, MAX_STORY_SHOW_VALUE_CHARS).0,
        sentence: cut_chars(raw_sentence.trim(), MAX_STORY_SHOW_SENTENCE_CHARS).0,
        step_key,
        repository,
        number,
        session_id: cut_chars(session_id.trim(), MAX_STORY_SESSION_ID_CHARS).0,
        folder: cut_chars(folder.trim(), MAX_STORY_FOLDER_CHARS).0,
        shown_ms: show.shown_ms.unwrap_or(now_ms),
    })
}

/// Encodes a [`StoredShowNumber`] into `story_shows.value`.
#[must_use]
pub fn encode_show_number(number: &StoredShowNumber) -> String {
    serde_json::to_string(number).unwrap_or_default()
}

/// Decodes a [`StoredShowNumber`] from `story_shows.value`.
#[must_use]
pub fn decode_show_number(raw: &str) -> Option<StoredShowNumber> {
    let parsed: StoredShowNumber = serde_json::from_str(raw).ok()?;
    if parsed.before.trim().is_empty() || parsed.after.trim().is_empty() {
        return None;
    }
    Some(parsed)
}

/// Returns the `show_key`s to evict when `shows` exceeds `cap`
/// ([`super::model::MAX_STORY_SHOWS`]), oldest `shown_ms` first.
#[must_use]
pub fn select_evicted_story_shows(shows: &[StoryShow], cap: usize) -> Vec<String> {
    if shows.len() <= cap {
        return Vec::new();
    }
    let mut ranked: Vec<&StoryShow> = shows.iter().collect();
    ranked.sort_by(|a, b| a.shown_ms.cmp(&b.shown_ms).then_with(|| a.show_key.cmp(&b.show_key)));
    ranked
        .into_iter()
        .take(shows.len() - cap)
        .map(|show| show.show_key.clone())
        .collect()
}

struct NonShowPieceIndex<'a> {
    step_pieces: HashMap<&'a str, usize>,
    pr_pieces: HashMap<(String, u64), usize>,
}

/// Decides which piece (if any) a [`StoryShow`] joins, in priority order:
/// 1. `step: n` (resolved `step_key` from the plan at that time); waits while
///    that step is in the plan and not finished. A step that left the plan
///    without a finish does not hold the show back.
/// 2. A step piece with the same normalized title (`show_key`); waits if an
///    unfinished step in the current plan has that same normalized title.
/// 3. The piece of `pr` (either its `pull_request` piece or the `step` piece
///    that owns that pull request).
/// 4. Otherwise, its own standalone `show` piece.
#[must_use]
fn match_show_to_piece(
    show: &StoryShow,
    plan_keys: &HashMap<String, usize>,
    index: &NonShowPieceIndex<'_>,
    story_prs: &[StoryPullRequest],
) -> ShowJoinTarget {
    if let Some(sk) = show.step_key.as_deref() {
        if let Some(&idx) = index.step_pieces.get(sk) {
            return ShowJoinTarget::ExistingPiece(idx);
        }
        if plan_keys.contains_key(sk) {
            return ShowJoinTarget::WaitingForStep;
        }
    }

    if let Some(&idx) = index.step_pieces.get(show.show_key.as_str()) {
        return ShowJoinTarget::ExistingPiece(idx);
    }
    if plan_keys.contains_key(&show.show_key) {
        return ShowJoinTarget::WaitingForStep;
    }

    if let Some(num) = show.number {
        if let Some(idx) = find_pr_piece_index(show.repository.as_deref(), num, &index.pr_pieces) {
            return ShowJoinTarget::ExistingPiece(idx);
        }
        if let Some(pr) = find_story_pr(show.repository.as_deref(), num, story_prs)
            && let Some(sk) = pr.step_key.as_deref()
            && let Some(&idx) = index.step_pieces.get(sk)
        {
            return ShowJoinTarget::ExistingPiece(idx);
        }
    }

    ShowJoinTarget::OwnPiece
}

/// Appends standalone `StoryPieceKind::Show` pieces for every show in `shows`
/// that does not join an existing step/PR piece and is not waiting for an
/// unfinished step. Returns `true` when at least one new show piece was minted.
pub(super) fn append_standalone_show_pieces<F: FnMut() -> String>(
    story_id: &str,
    plan_keys: &HashMap<String, usize>,
    story_prs: &[StoryPullRequest],
    shows: &[StoryShow],
    existing_show_pieces: &HashMap<&str, &StoryPiece>,
    pieces: &mut Vec<StoryPiece>,
    id_gen: &mut F,
) -> bool {
    if shows.is_empty() {
        return false;
    }
    let piece_index = index_non_show_pieces(pieces);
    let mut new_pieces = Vec::new();
    let mut has_new = false;

    for show in shows {
        if match_show_to_piece(show, plan_keys, &piece_index, story_prs) != ShowJoinTarget::OwnPiece {
            continue;
        }
        let title = cut_chars(show.title.trim(), MAX_STORY_PIECE_TITLE_CHARS).0;
        let resolved_repo = show.repository.clone().or_else(|| {
            show.number
                .and_then(|num| find_story_pr(None, num, story_prs))
                .map(|pr| pr.repository.clone())
        });
        if let Some(prev) = existing_show_pieces.get(show.show_key.as_str()) {
            new_pieces.push(StoryPiece {
                id: prev.id.clone(),
                story_id: story_id.to_owned(),
                kind: StoryPieceKind::Show,
                step_key: None,
                repository: resolved_repo,
                number: show.number,
                show_key: Some(show.show_key.clone()),
                title,
                finished_ms: show.shown_ms,
                tokens: None,
                position: SHOW_PIECE_POSITION,
            });
        } else {
            has_new = true;
            new_pieces.push(StoryPiece {
                id: id_gen(),
                story_id: story_id.to_owned(),
                kind: StoryPieceKind::Show,
                step_key: None,
                repository: resolved_repo,
                number: show.number,
                show_key: Some(show.show_key.clone()),
                title,
                finished_ms: show.shown_ms,
                tokens: None,
                position: SHOW_PIECE_POSITION,
            });
        }
    }

    pieces.extend(new_pieces);
    has_new
}

/// Maps each finished piece index in `pieces` to its winning [`StoryShow`]
/// (if any). When multiple shows join the same piece, the newest `(shown_ms,
/// show_key)` wins.
#[must_use]
pub fn resolve_piece_shows<'a>(
    pieces: &[StoryPiece],
    plan: &[StoryStep],
    story_prs: &[StoryPullRequest],
    shows: &'a [StoryShow],
) -> HashMap<usize, &'a StoryShow> {
    if pieces.is_empty() || shows.is_empty() {
        return HashMap::new();
    }
    let mut plan_keys = HashMap::new();
    for (idx, step) in plan.iter().enumerate() {
        let key = normalize_step_key(&step.text);
        if !key.is_empty() {
            plan_keys.entry(key).or_insert(idx);
        }
    }
    let piece_index = index_non_show_pieces(pieces);
    let mut show_pieces: HashMap<&str, usize> = HashMap::new();
    for (idx, piece) in pieces.iter().enumerate() {
        if piece.kind == StoryPieceKind::Show
            && let Some(key) = piece.show_key.as_deref()
        {
            show_pieces.insert(key, idx);
        }
    }

    let mut winners: HashMap<usize, &'a StoryShow> = HashMap::new();
    for show in shows {
        let target_idx = match match_show_to_piece(show, &plan_keys, &piece_index, story_prs) {
            ShowJoinTarget::ExistingPiece(idx) => Some(idx),
            ShowJoinTarget::OwnPiece => show_pieces.get(show.show_key.as_str()).copied(),
            ShowJoinTarget::WaitingForStep => None,
        };
        if let Some(idx) = target_idx {
            winners
                .entry(idx)
                .and_modify(|prev| {
                    if (show.shown_ms, show.show_key.as_str()) >= (prev.shown_ms, prev.show_key.as_str()) {
                        *prev = show;
                    }
                })
                .or_insert(show);
        }
    }
    winners
}

fn index_non_show_pieces(pieces: &[StoryPiece]) -> NonShowPieceIndex<'_> {
    let mut step_pieces = HashMap::new();
    let mut pr_pieces = HashMap::new();
    for (idx, piece) in pieces.iter().enumerate() {
        match piece.kind {
            StoryPieceKind::Step => {
                if let Some(key) = piece.step_key.as_deref() {
                    step_pieces.insert(key, idx);
                }
            }
            StoryPieceKind::PullRequest => {
                if let (Some(repo), Some(num)) = (piece.repository.as_deref(), piece.number) {
                    pr_pieces.insert((repo.to_ascii_lowercase(), num), idx);
                }
            }
            StoryPieceKind::Show => {}
        }
    }
    NonShowPieceIndex { step_pieces, pr_pieces }
}

fn find_pr_piece_index(
    repository: Option<&str>,
    number: u64,
    pr_pieces: &HashMap<(String, u64), usize>,
) -> Option<usize> {
    if let Some(repo) = repository {
        return pr_pieces.get(&(repo.to_ascii_lowercase(), number)).copied();
    }
    let mut found = None;
    for (&(_, num), &idx) in pr_pieces {
        if num == number {
            if found.is_some() {
                return None;
            }
            found = Some(idx);
        }
    }
    found
}

/// Finds the unique [`StoryPullRequest`] matching `(repository, number)` (or
/// matching `number` uniquely when `repository` is `None`).
#[must_use]
pub fn find_story_pr<'a>(
    repository: Option<&str>,
    number: u64,
    story_prs: &'a [StoryPullRequest],
) -> Option<&'a StoryPullRequest> {
    if let Some(repo) = repository {
        return story_prs
            .iter()
            .find(|pr| pr.number == number && pr.repository.eq_ignore_ascii_case(repo));
    }
    let mut found = None;
    for pr in story_prs {
        if pr.number == number {
            if found.is_some() {
                return None;
            }
            found = Some(pr);
        }
    }
    found
}
