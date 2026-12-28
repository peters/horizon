//! Pure rules for joining pull requests and token totals to stories and
//! deriving finished pieces.
//!
//! Performs no I/O and starts no threads.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::agent_work::{PullRequestSource, SessionPullRequest, TokenTotals};

use super::model::{
    MAX_STORY_PIECE_TITLE_CHARS, MAX_STORY_PIECES, MAX_STORY_PULL_REQUESTS, StoryPiece, StoryPieceKind,
    StoryPullRequest, StoryPullRequestState, StoryShow, StoryStep, StoryStepMark, StoryTokens, cut_chars,
};
use super::shows::append_standalone_show_pieces;
use super::work::KnownPullRequest;

/// Maximum age after GitHub PR creation for a `Linked` PR to join a story (10 minutes).
pub const LINKED_PR_MAX_AGE_MS: i64 = 10 * 60 * 1_000;

/// Maximum age by `first_seen_at_ms` at join time for a PR to attach to the single `working` step (10 minutes).
pub const STEP_PR_MAX_AGE_MS: i64 = 10 * 60 * 1_000;

/// Sort position used for merged pull request pieces that have no plan step,
/// placing them after plan steps that finished at the exact same millisecond.
pub const PR_PIECE_POSITION: i64 = i64::MAX;

/// Time span of one `story_sessions` row used by Rule 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionStorySpan {
    pub story_id: String,
    pub first_ms: i64,
    pub ended_ms: Option<i64>,
}

/// Stored ownership of a pull request already persisted in `story_prs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExistingStoryPr {
    pub story_id: String,
    pub source: PullRequestSource,
    pub first_ms: Option<i64>,
    pub step_key: Option<String>,
}

/// One known session's claim on a pull request (from current or cached work facts).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrClaim {
    pub agent: String,
    pub session_id: String,
    pub story_id: Option<String>,
    pub source: PullRequestSource,
    pub first_seen_at_ms: Option<i64>,
}

/// Outcome of deciding which story owns one pull request (Rules 2, 3, 4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrJoinDecision {
    /// Leave storage unchanged (skipped, undecided, or already owned by the winner).
    NoChange,
    /// Attach or update the pull request on `story_id`.
    Attach {
        story_id: String,
        source: PullRequestSource,
        first_ms: Option<i64>,
        /// Previous owner when the pull request moved from another story.
        moved_from: Option<String>,
    },
}

/// Token tracking fields persisted on one `story_sessions` row (Rule 7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionTokenState {
    pub base: Option<TokenTotals>,
    pub newest: Option<TokenTotals>,
    pub sum: TokenTotals,
    pub complete: bool,
}

/// First-working token snapshot persisted in `story_steps` (Rule 8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepStartRecord {
    pub step_key: String,
    pub started_ms: i64,
    pub started_tokens: Option<TokenTotals>,
}

/// Output of reconciling a story's `story_steps` and `story_pieces` (Rules 6 and 8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconciledPieces {
    pub steps: Vec<StepStartRecord>,
    pub pieces: Vec<StoryPiece>,
    pub steps_changed: bool,
    pub pieces_changed: bool,
    pub has_new_piece: bool,
}

/// Normalizes a plan step text into its stable `step_key`:
/// trimmed, inner whitespace collapsed to one ASCII space, lower case (Rule 6a).
#[must_use]
pub fn normalize_step_key(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        for ch in word.chars() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        }
    }
    out
}

/// Rule 4: skip a pull request without a repository.
#[must_use]
pub const fn has_repository(pr: &SessionPullRequest) -> bool {
    pr.repository.is_some()
}

/// Rule 1: selects the story of a session that covers `first_seen_at_ms`.
///
/// - Each row covers `[first_ms, ended_ms]` (or `[first_ms, +inf)` when live).
/// - The first story of a session (smallest `first_ms`) covers the time before
///   `first_ms` too.
/// - Without a time (`None`), picks the live story (`ended_ms.is_none()`).
#[must_use]
pub fn pick_story_for_pr(spans: &[SessionStorySpan], first_seen_at_ms: Option<i64>) -> Option<&str> {
    if spans.is_empty() {
        return None;
    }

    let Some(seen_ms) = first_seen_at_ms else {
        return spans
            .iter()
            .filter(|span| span.ended_ms.is_none())
            .max_by(|a, b| a.first_ms.cmp(&b.first_ms).then_with(|| b.story_id.cmp(&a.story_id)))
            .map(|span| span.story_id.as_str());
    };

    let first_story_id = spans
        .iter()
        .min_by(|a, b| a.first_ms.cmp(&b.first_ms).then_with(|| a.story_id.cmp(&b.story_id)))
        .map(|span| span.story_id.as_str());

    spans
        .iter()
        .filter(|span| {
            let is_first = Some(span.story_id.as_str()) == first_story_id;
            let starts_before = is_first || seen_ms >= span.first_ms;
            let ends_after = span.ended_ms.is_none_or(|end| seen_ms <= end);
            starts_before && ends_after
        })
        .max_by(|a, b| {
            a.first_ms
                .cmp(&b.first_ms)
                .then_with(|| a.ended_ms.is_none().cmp(&b.ended_ms.is_none()))
                .then_with(|| b.story_id.cmp(&a.story_id))
        })
        .map(|span| span.story_id.as_str())
}

/// Rules 2 and 3: decides which story owns a pull request given any existing
/// stored row, all known session claims for that pull request, and the latest
/// GitHub snapshot if known.
#[must_use]
pub fn decide_pr_join(
    existing: Option<&ExistingStoryPr>,
    claims: &[PrClaim],
    known_pr: Option<&KnownPullRequest>,
) -> PrJoinDecision {
    let mut best_opened: Option<(&str, Option<i64>, bool)> = None;
    let mut any_opened = false;

    if let Some(ex) = existing
        && ex.source == PullRequestSource::Opened
    {
        any_opened = true;
        best_opened = Some((ex.story_id.as_str(), ex.first_ms, true));
    }

    for claim in claims {
        if claim.source == PullRequestSource::Opened {
            any_opened = true;
            if let Some(story_id) = claim.story_id.as_deref() {
                let is_existing = existing.is_some_and(|ex| ex.story_id == story_id);
                let candidate = (story_id, claim.first_seen_at_ms, is_existing);
                best_opened = Some(match best_opened {
                    None => candidate,
                    Some(prev) => pick_earlier_candidate(prev, candidate),
                });
            }
        }
    }

    if any_opened {
        let Some((winner_story, winner_ms, _)) = best_opened else {
            return PrJoinDecision::NoChange;
        };
        return finalize_decision(existing, winner_story, PullRequestSource::Opened, winner_ms);
    }

    let Some(created_ms) = known_pr.and_then(|pr| pr.created_ms) else {
        return PrJoinDecision::NoChange;
    };
    let max_seen_ms = created_ms.saturating_add(LINKED_PR_MAX_AGE_MS);

    let mut best_linked: Option<(&str, i64, bool)> = None;
    if let Some(ex) = existing
        && let Some(ex_ms) = ex.first_ms
    {
        best_linked = Some((ex.story_id.as_str(), ex_ms, true));
    }

    for claim in claims {
        let Some(story_id) = claim.story_id.as_deref() else {
            continue;
        };
        let Some(seen_ms) = claim.first_seen_at_ms else {
            continue;
        };
        if seen_ms > max_seen_ms {
            continue;
        }
        let other_earlier = claims.iter().any(|other| {
            (other.agent != claim.agent || other.session_id != claim.session_id)
                && other.first_seen_at_ms.is_some_and(|ot| ot < seen_ms)
        });
        if other_earlier {
            continue;
        }
        let is_existing = existing.is_some_and(|ex| ex.story_id == story_id);
        let candidate = (story_id, seen_ms, is_existing);
        best_linked = Some(match best_linked {
            None => candidate,
            Some(prev) => pick_earlier_linked(prev, candidate),
        });
    }

    let Some((winner_story, winner_ms, _)) = best_linked else {
        return PrJoinDecision::NoChange;
    };
    finalize_decision(existing, winner_story, PullRequestSource::Linked, Some(winner_ms))
}

fn pick_earlier_candidate<'a>(
    a: (&'a str, Option<i64>, bool),
    b: (&'a str, Option<i64>, bool),
) -> (&'a str, Option<i64>, bool) {
    match cmp_opt_time(a.1, b.1)
        .then_with(|| b.2.cmp(&a.2))
        .then_with(|| a.0.cmp(b.0))
    {
        Ordering::Greater => b,
        Ordering::Less | Ordering::Equal => a,
    }
}

fn pick_earlier_linked<'a>(a: (&'a str, i64, bool), b: (&'a str, i64, bool)) -> (&'a str, i64, bool) {
    match a.1.cmp(&b.1).then_with(|| b.2.cmp(&a.2)).then_with(|| a.0.cmp(b.0)) {
        Ordering::Greater => b,
        Ordering::Less | Ordering::Equal => a,
    }
}

fn cmp_opt_time(a: Option<i64>, b: Option<i64>) -> Ordering {
    match (a, b) {
        (Some(ta), Some(tb)) => ta.cmp(&tb),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn finalize_decision(
    existing: Option<&ExistingStoryPr>,
    winner_story: &str,
    source: PullRequestSource,
    first_ms: Option<i64>,
) -> PrJoinDecision {
    if let Some(ex) = existing {
        if ex.story_id == winner_story {
            if ex.source == source && ex.first_ms == first_ms {
                return PrJoinDecision::NoChange;
            }
            return PrJoinDecision::Attach {
                story_id: winner_story.to_owned(),
                source,
                first_ms,
                moved_from: None,
            };
        }
        return PrJoinDecision::Attach {
            story_id: winner_story.to_owned(),
            source,
            first_ms,
            moved_from: Some(ex.story_id.clone()),
        };
    }
    PrJoinDecision::Attach {
        story_id: winner_story.to_owned(),
        source,
        first_ms,
        moved_from: None,
    }
}

/// Rule 5: at join time, if `first_seen_at_ms` is at most 10 minutes old and
/// the plan has exactly one `working` step, returns that step's normalized key.
#[must_use]
pub fn pick_step_for_pr(plan: &[StoryStep], first_seen_at_ms: Option<i64>, join_ms: i64) -> Option<String> {
    let seen_ms = first_seen_at_ms?;
    if join_ms.saturating_sub(seen_ms) > STEP_PR_MAX_AGE_MS {
        return None;
    }
    let mut working_key: Option<String> = None;
    for step in plan {
        if step.mark != StoryStepMark::Working {
            continue;
        }
        let key = normalize_step_key(&step.text);
        if key.is_empty() {
            continue;
        }
        if working_key.is_some() {
            return None;
        }
        working_key = Some(key);
    }
    working_key
}

/// Whether any component of `observed` decreased compared to `previous`.
#[must_use]
pub const fn totals_went_down(observed: TokenTotals, previous: TokenTotals) -> bool {
    observed.input < previous.input
        || observed.cache_write < previous.cache_write
        || observed.cache_read < previous.cache_read
        || observed.output < previous.output
}

/// Rule 7: advances one `story_sessions` row's token state on a new observation.
///
/// - `observed == None` leaves the row unchanged ("not known" until a total arrives).
/// - The first story of a session starts at `TokenTotals::ZERO`.
/// - A later story of the same session starts at `prev_session_newest` (if known
///   and not greater than `observed`), else `observed`.
/// - When any counter goes down, the current segment `(newest - base)` is added
///   to `sum` and `observed` becomes the new start (`base = newest = observed`).
#[must_use]
pub fn advance_session_tokens(
    current: SessionTokenState,
    observed: Option<TokenTotals>,
    observed_complete: bool,
    is_first_story_of_session: bool,
    prev_session_newest: Option<TokenTotals>,
) -> SessionTokenState {
    let Some(obs) = observed else {
        return current;
    };
    if let (Some(base), Some(newest)) = (current.base, current.newest) {
        if totals_went_down(obs, newest) {
            let kept = current.sum.saturating_add(newest.saturating_sub(base));
            SessionTokenState {
                base: Some(obs),
                newest: Some(obs),
                sum: kept,
                complete: observed_complete,
            }
        } else {
            SessionTokenState {
                base: Some(base),
                newest: Some(obs),
                sum: current.sum,
                complete: observed_complete,
            }
        }
    } else {
        let base = if is_first_story_of_session {
            TokenTotals::ZERO
        } else {
            prev_session_newest
                .filter(|prev| !totals_went_down(obs, *prev))
                .unwrap_or(obs)
        };
        SessionTokenState {
            base: Some(base),
            newest: Some(obs),
            sum: current.sum,
            complete: observed_complete,
        }
    }
}

/// Commits the current token segment of a reopened session row before it resumes
/// after another story ran in the same session, so the other story's tokens are
/// not counted twice.
#[must_use]
pub fn rebase_reopened_session_tokens(
    current: SessionTokenState,
    intervening_newest: Option<TokenTotals>,
) -> SessionTokenState {
    let (Some(base), Some(newest)) = (current.base, current.newest) else {
        return current;
    };
    let Some(other_newest) = intervening_newest else {
        return current;
    };
    if other_newest == newest {
        return current;
    }
    let kept = current.sum.saturating_add(newest.saturating_sub(base));
    SessionTokenState {
        base: Some(other_newest),
        newest: Some(other_newest),
        sum: kept,
        complete: current.complete,
    }
}

/// Computes the token total for one `story_sessions` row, or `None` when not known.
#[must_use]
pub const fn session_row_tokens(state: &SessionTokenState) -> Option<TokenTotals> {
    let (Some(base), Some(newest)) = (state.base, state.newest) else {
        return None;
    };
    Some(state.sum.saturating_add(newest.saturating_sub(base)))
}

/// Sums token totals across all session rows of one story.
///
/// Returns `None` ("not known", never zero) when no session row has a known total.
#[must_use]
pub fn story_tokens_from_sessions(rows: &[SessionTokenState]) -> Option<StoryTokens> {
    let mut sum = TokenTotals::ZERO;
    let mut any_known = false;
    let mut all_complete = true;
    for row in rows {
        if let Some(tokens) = session_row_tokens(row) {
            sum.add_assign(tokens);
            any_known = true;
            if !row.complete {
                all_complete = false;
            }
        } else {
            all_complete = false;
        }
    }
    any_known.then_some(StoryTokens {
        totals: sum,
        complete: all_complete,
    })
}

/// Inputs for reconciling one story's `story_steps` and `story_pieces`.
pub struct ReconcilePiecesInput<'a> {
    pub story_id: &'a str,
    pub plan: &'a [StoryStep],
    pub pull_requests: &'a [StoryPullRequest],
    pub shows: &'a [StoryShow],
    pub existing_steps: &'a [StepStartRecord],
    pub existing_pieces: &'a [StoryPiece],
    pub story_total: Option<TokenTotals>,
    pub now_ms: i64,
    pub refresh_same_pass_tokens: bool,
}

/// Rules 6 and 8: reconciles `story_steps` and `story_pieces` for one story.
///
/// - When a step becomes `working` for the first time, records `started_ms` and
///   `started_tokens` in `steps`.
/// - When a step has mark `done`, creates or keeps one `step` piece (deduped by
///   normalized `step_key`, random ID stays). If the step is in the plan and not
///   `done`, removes its piece. If the step left the plan, keeps its piece.
/// - A merged PR with `step_key == None` creates or keeps one `pull_request`
///   piece. A merged PR with `step_key == Some(_)` belongs to that step's piece.
///   A closed (unmerged) PR creates no piece. The piece of a PR that is no
///   longer in the story stays; the store removes it when the PR moves to
///   another story.
/// - Orders pieces by `(finished_ms, position, id)` and drops the oldest
///   finished pieces above [`MAX_STORY_PIECES`], but never the piece of a step
///   that is in the plan.
pub fn reconcile_story_steps_and_pieces<F>(input: &ReconcilePiecesInput<'_>, mut id_gen: F) -> ReconciledPieces
where
    F: FnMut() -> String,
{
    let mut step_map: HashMap<String, StepStartRecord> = input
        .existing_steps
        .iter()
        .cloned()
        .map(|rec| (rec.step_key.clone(), rec))
        .collect();
    let (plan_entries, plan_key_set) = dedup_plan_entries(input.plan);

    record_working_step_starts(&plan_entries, &mut step_map, input);

    let mut partitioned = partition_existing_pieces(input.existing_pieces, input.pull_requests, &plan_key_set);

    let mut has_new_piece = append_step_pieces(
        &plan_entries,
        &step_map,
        &partitioned.step_pieces,
        input,
        &mut partitioned.kept,
        &mut id_gen,
    );
    has_new_piece |= append_merged_pr_pieces(
        input.pull_requests,
        &partitioned.pr_pieces,
        input.story_id,
        input.now_ms,
        &mut partitioned.kept,
        &mut id_gen,
    );
    has_new_piece |= append_standalone_show_pieces(
        input.story_id,
        &plan_key_set,
        input.pull_requests,
        input.shows,
        &partitioned.show_pieces,
        &mut partitioned.kept,
        &mut id_gen,
    );

    sort_and_bound_pieces(&mut partitioned.kept, &plan_key_set);
    finalize_reconciled_pieces(
        step_map,
        partitioned.kept,
        input.existing_steps,
        input.existing_pieces,
        has_new_piece,
    )
}

type PlanEntry<'a> = (String, usize, &'a StoryStep);

struct PartitionedPieces<'a> {
    kept: Vec<StoryPiece>,
    step_pieces: HashMap<&'a str, &'a StoryPiece>,
    pr_pieces: HashMap<(String, u64), &'a StoryPiece>,
    show_pieces: HashMap<&'a str, &'a StoryPiece>,
}

fn dedup_plan_entries(plan: &[StoryStep]) -> (Vec<PlanEntry<'_>>, HashMap<String, usize>) {
    let mut entries = Vec::new();
    let mut keys = HashMap::new();
    for (idx, step) in plan.iter().enumerate() {
        let key = normalize_step_key(&step.text);
        if key.is_empty() || keys.contains_key(&key) {
            continue;
        }
        keys.insert(key.clone(), idx);
        entries.push((key, idx, step));
    }
    (entries, keys)
}

fn record_working_step_starts(
    plan_entries: &[PlanEntry<'_>],
    step_map: &mut HashMap<String, StepStartRecord>,
    input: &ReconcilePiecesInput<'_>,
) {
    for (key, _, step) in plan_entries {
        if step.mark != StoryStepMark::Working {
            continue;
        }
        if let Some(existing) = step_map.get_mut(key) {
            if input.refresh_same_pass_tokens && existing.started_ms == input.now_ms {
                existing.started_tokens = input.story_total;
            }
        } else {
            step_map.insert(
                key.clone(),
                StepStartRecord {
                    step_key: key.clone(),
                    started_ms: input.now_ms,
                    started_tokens: input.story_total,
                },
            );
        }
    }
}

fn partition_existing_pieces<'a>(
    existing_pieces: &'a [StoryPiece],
    pull_requests: &[StoryPullRequest],
    plan_key_set: &HashMap<String, usize>,
) -> PartitionedPieces<'a> {
    let story_prs: HashSet<(String, u64)> = pull_requests
        .iter()
        .map(|pr| (pr.repository.to_ascii_lowercase(), pr.number))
        .collect();
    let mut kept = Vec::new();
    let mut step_pieces = HashMap::new();
    let mut pr_pieces = HashMap::new();
    let mut show_pieces = HashMap::new();
    for piece in existing_pieces {
        match piece.kind {
            StoryPieceKind::Step => {
                if let Some(key) = piece.step_key.as_deref() {
                    if plan_key_set.contains_key(key) {
                        step_pieces.insert(key, piece);
                    } else {
                        // Rule 6a: step left the plan, so its piece stays.
                        kept.push(piece.clone());
                    }
                }
            }
            StoryPieceKind::PullRequest => {
                if let (Some(repo), Some(num)) = (piece.repository.as_deref(), piece.number) {
                    let key = (repo.to_ascii_lowercase(), num);
                    if story_prs.contains(&key) {
                        pr_pieces.insert(key, piece);
                    } else {
                        // Rule 6b: the cap removed the pull request, so its piece stays.
                        kept.push(piece.clone());
                    }
                }
            }
            StoryPieceKind::Show => {
                if let Some(key) = piece.show_key.as_deref() {
                    show_pieces.insert(key, piece);
                }
            }
        }
    }
    PartitionedPieces {
        kept,
        step_pieces,
        pr_pieces,
        show_pieces,
    }
}

fn append_step_pieces<F: FnMut() -> String>(
    plan_entries: &[PlanEntry<'_>],
    step_map: &HashMap<String, StepStartRecord>,
    existing_step_pieces: &HashMap<&str, &StoryPiece>,
    input: &ReconcilePiecesInput<'_>,
    pieces: &mut Vec<StoryPiece>,
    id_gen: &mut F,
) -> bool {
    let mut has_new = false;
    for (key, plan_idx, step) in plan_entries {
        if step.mark != StoryStepMark::Done {
            continue;
        }
        let title = cut_chars(step.text.trim(), MAX_STORY_PIECE_TITLE_CHARS).0;
        let position = i64::try_from(*plan_idx).unwrap_or(i64::MAX - 1);
        if let Some(prev) = existing_step_pieces.get(key.as_str()) {
            let tokens = if input.refresh_same_pass_tokens && prev.finished_ms == input.now_ms {
                compute_step_piece_tokens(step_map.get(key), input.story_total)
            } else {
                prev.tokens
            };
            pieces.push(StoryPiece {
                id: prev.id.clone(),
                story_id: input.story_id.to_owned(),
                kind: StoryPieceKind::Step,
                step_key: Some(key.clone()),
                repository: None,
                number: None,
                show_key: None,
                title,
                finished_ms: prev.finished_ms,
                tokens,
                position,
            });
        } else {
            has_new = true;
            let tokens = compute_step_piece_tokens(step_map.get(key), input.story_total);
            pieces.push(StoryPiece {
                id: id_gen(),
                story_id: input.story_id.to_owned(),
                kind: StoryPieceKind::Step,
                step_key: Some(key.clone()),
                repository: None,
                number: None,
                show_key: None,
                title,
                finished_ms: input.now_ms,
                tokens,
                position,
            });
        }
    }
    has_new
}

fn append_merged_pr_pieces<F: FnMut() -> String>(
    pull_requests: &[StoryPullRequest],
    existing_pr_pieces: &HashMap<(String, u64), &StoryPiece>,
    story_id: &str,
    now_ms: i64,
    pieces: &mut Vec<StoryPiece>,
    id_gen: &mut F,
) -> bool {
    let mut has_new = false;
    for pr in pull_requests {
        if pr.state != StoryPullRequestState::Merged || pr.step_key.is_some() {
            continue;
        }
        let raw_title = pr.title.trim();
        let title = if raw_title.is_empty() {
            format!("PR #{}", pr.number)
        } else {
            cut_chars(raw_title, MAX_STORY_PIECE_TITLE_CHARS).0
        };
        let key = (pr.repository.to_ascii_lowercase(), pr.number);
        if let Some(prev) = existing_pr_pieces.get(&key) {
            let finished_ms = pr.finished_ms.unwrap_or(prev.finished_ms);
            pieces.push(StoryPiece {
                id: prev.id.clone(),
                story_id: story_id.to_owned(),
                kind: StoryPieceKind::PullRequest,
                step_key: None,
                repository: Some(pr.repository.clone()),
                number: Some(pr.number),
                show_key: None,
                title,
                finished_ms,
                tokens: None,
                position: PR_PIECE_POSITION,
            });
        } else {
            has_new = true;
            let finished_ms = pr.finished_ms.or(pr.updated_ms).unwrap_or(now_ms);
            pieces.push(StoryPiece {
                id: id_gen(),
                story_id: story_id.to_owned(),
                kind: StoryPieceKind::PullRequest,
                step_key: None,
                repository: Some(pr.repository.clone()),
                number: Some(pr.number),
                show_key: None,
                title,
                finished_ms,
                tokens: None,
                position: PR_PIECE_POSITION,
            });
        }
    }
    has_new
}

/// Orders the pieces and drops the oldest above [`MAX_STORY_PIECES`].
///
/// The piece of a step that is still in the plan stays. Without it, the next pass would make the same piece again
/// with a new time.
fn sort_and_bound_pieces(pieces: &mut Vec<StoryPiece>, plan_keys: &HashMap<String, usize>) {
    pieces.sort_by(|a, b| {
        a.finished_ms
            .cmp(&b.finished_ms)
            .then_with(|| a.position.cmp(&b.position))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut excess = pieces.len().saturating_sub(MAX_STORY_PIECES);
    pieces.retain(|piece| {
        let in_plan = piece.step_key.as_deref().is_some_and(|key| plan_keys.contains_key(key));
        if excess == 0 || in_plan {
            return true;
        }
        excess -= 1;
        false
    });
}

fn finalize_reconciled_pieces(
    step_map: HashMap<String, StepStartRecord>,
    pieces: Vec<StoryPiece>,
    existing_steps: &[StepStartRecord],
    existing_pieces: &[StoryPiece],
    mut has_new_piece: bool,
) -> ReconciledPieces {
    let mut steps: Vec<StepStartRecord> = step_map.into_values().collect();
    steps.sort_by(|a, b| a.step_key.cmp(&b.step_key));

    let mut sorted_existing_steps: Vec<StepStartRecord> = existing_steps.to_vec();
    sorted_existing_steps.sort_by(|a, b| a.step_key.cmp(&b.step_key));

    let mut sorted_existing_pieces: Vec<StoryPiece> = existing_pieces.to_vec();
    sorted_existing_pieces.sort_by(|a, b| {
        a.finished_ms
            .cmp(&b.finished_ms)
            .then_with(|| a.position.cmp(&b.position))
            .then_with(|| a.id.cmp(&b.id))
    });

    let steps_changed = steps != sorted_existing_steps;
    let pieces_changed = pieces != sorted_existing_pieces;
    if !pieces_changed {
        has_new_piece = false;
    }

    ReconciledPieces {
        steps,
        pieces,
        steps_changed,
        pieces_changed,
        has_new_piece,
    }
}

const fn compute_step_piece_tokens(
    start: Option<&StepStartRecord>,
    story_total: Option<TokenTotals>,
) -> Option<TokenTotals> {
    let (Some(start_rec), Some(end_total)) = (start, story_total) else {
        return None;
    };
    let Some(start_total) = start_rec.started_tokens else {
        return None;
    };
    Some(end_total.saturating_sub(start_total))
}

/// Returns the `(repository, number)` keys of pull requests to evict from one
/// story when it exceeds `cap` ([`MAX_STORY_PULL_REQUESTS`]), dropping the
/// oldest finished pull requests first, then the oldest unfinished.
#[must_use]
pub fn select_evicted_story_prs(prs: &[StoryPullRequest], cap: usize) -> Vec<(String, u64)> {
    if prs.len() <= cap {
        return Vec::new();
    }
    let mut ranked: Vec<&StoryPullRequest> = prs.iter().collect();
    ranked.sort_by(|a, b| {
        let a_finished = a.state.is_finished() || a.finished_ms.is_some();
        let b_finished = b.state.is_finished() || b.finished_ms.is_some();
        b_finished
            .cmp(&a_finished)
            .then_with(|| pr_eviction_time(a).cmp(&pr_eviction_time(b)))
            .then_with(|| {
                a.repository
                    .to_ascii_lowercase()
                    .cmp(&b.repository.to_ascii_lowercase())
            })
            .then_with(|| a.number.cmp(&b.number))
    });
    let excess = prs.len() - cap;
    ranked
        .into_iter()
        .take(excess)
        .map(|pr| (pr.repository.clone(), pr.number))
        .collect()
}

fn pr_eviction_time(pr: &StoryPullRequest) -> i64 {
    pr.finished_ms.or(pr.updated_ms).or(pr.first_ms).unwrap_or(i64::MAX)
}

/// Ensures [`MAX_STORY_PULL_REQUESTS`] is used as the default PR cap.
#[must_use]
pub fn select_evicted_story_prs_default(prs: &[StoryPullRequest]) -> Vec<(String, u64)> {
    select_evicted_story_prs(prs, MAX_STORY_PULL_REQUESTS)
}
