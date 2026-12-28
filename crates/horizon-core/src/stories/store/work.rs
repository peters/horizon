//! Transaction helpers for joining pull requests, updating session token
//! counters, and reconciling `story_steps` and `story_pieces`.
//!
//! Logs record story identifiers and row counts only, never titles, branch
//! names, or repository names.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::{Transaction, TransactionBehavior, params};

use crate::agent_work::{RepositoryName, TokenTotals};

use super::StoryStore;
use super::queries::{
    SessionRowWithTokens, load_existing_pr, load_session_rows_with_tokens, load_story_pieces, load_story_plan,
    load_story_prs, load_story_shows, load_story_steps, load_story_token_total, session_spans_for, to_existing_pr,
    token_u64_to_i64,
};
use super::shows::{apply_session_shows, enforce_story_show_cap};
use crate::stories::model::{
    MAX_STORY_BRANCH_CHARS, MAX_STORY_PIECE_TITLE_CHARS, MAX_STORY_PULL_REQUESTS, MediaPresence, StoryPiece,
    StoryPullRequest, StoryPullRequestState, StoryStoreError, cut_chars, new_story_id, pull_request_source_as_str,
};
use crate::stories::pieces::{
    PrClaim, PrJoinDecision, ReconcilePiecesInput, SessionStorySpan, SessionTokenState, StepStartRecord,
    advance_session_tokens, decide_pr_join, pick_step_for_pr, pick_story_for_pr, reconcile_story_steps_and_pieces,
    select_evicted_story_prs,
};
use crate::stories::work::{KnownPullRequest, SessionWorkFacts};

impl StoryStore {
    /// Applies session pull request and token facts without additional worker
    /// context (useful for direct store calls and tests).
    ///
    /// # Errors
    ///
    /// Returns [`StoryStoreError`] on SQLite or decode failure.
    pub fn record_session_work(&mut self, facts: &SessionWorkFacts) -> Result<bool, StoryStoreError> {
        self.record_session_work_with_context(facts, &[], &[], None)
    }

    /// Applies session pull request and token facts together with the latest
    /// known GitHub pull request list and any other in-memory panel work facts.
    ///
    /// Returns `true` when at least one row changed. Token updates alone do
    /// not advance `stories.updated_ms`; a new pull request or a new piece
    /// does.
    ///
    /// # Errors
    ///
    /// Returns [`StoryStoreError`] on SQLite or decode failure.
    pub fn record_session_work_with_context(
        &mut self,
        facts: &SessionWorkFacts,
        known_prs: &[KnownPullRequest],
        other_work: &[&SessionWorkFacts],
        snapshot_ms: Option<i64>,
    ) -> Result<bool, StoryStoreError> {
        let session_id = facts.session_id.trim();
        if session_id.is_empty() {
            return Ok(false);
        }

        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let session_rows = load_session_rows_with_tokens(&tx, &facts.agent, session_id)?;
        if session_rows.is_empty() {
            tx.commit()?;
            return Ok(false);
        }

        let mut batch = WorkTxBatch::default();

        // 1. Update session token totals (Rule 7).
        if let Some((story_id, snap_ms)) =
            apply_session_token_update(&tx, &session_rows, facts, session_id, snapshot_ms)?
        {
            batch.db_changed = true;
            batch.reconcile_stories.insert(story_id.clone());
            batch.token_updated_story = Some((story_id, snap_ms));
        }

        // 2. Join pull requests (Rules 1 through 5).
        if !facts.pull_requests.is_empty() {
            apply_session_pull_requests(&tx, &session_rows, facts, session_id, known_prs, other_work, &mut batch)?;
        }

        // 2b. Record `show` lines for stories of this session whose slug matches.
        if !facts.shows.is_empty() {
            apply_session_shows(&tx, &session_rows, facts, session_id, &mut batch)?;
        }

        // 3. Enforce per-story show/PR caps, reconcile pieces, and advance `updated_ms`.
        finish_work_tx_batch(&tx, &mut batch, facts.now_ms)?;

        tx.commit()?;
        if batch.db_changed {
            self.write_count = self.write_count.saturating_add(1);
            tracing::debug!(
                reconciled_stories = batch.reconcile_stories.len(),
                updated_stories = batch.bump_updated_stories.len(),
                "recorded session work for stories"
            );
        }
        Ok(batch.db_changed)
    }

    /// Applies a newly loaded GitHub pull request snapshot to existing
    /// `story_prs` rows and re-evaluates all cached `Linked` pull requests.
    ///
    /// Returns `true` when at least one row changed.
    ///
    /// # Errors
    ///
    /// Returns [`StoryStoreError`] on SQLite or decode failure.
    pub fn apply_known_pull_requests(
        &mut self,
        known_prs: &[KnownPullRequest],
        cached_work: &[&SessionWorkFacts],
        now_ms: i64,
    ) -> Result<bool, StoryStoreError> {
        if known_prs.is_empty() && cached_work.is_empty() {
            return Ok(false);
        }

        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let known_map = index_known_prs(known_prs);
        let mut batch = WorkTxBatch::default();

        // 1. Update metadata and state on already-joined pull requests.
        for known in known_prs {
            let Some(existing) = load_existing_pr(&tx, known.repository.as_str(), known.number)? else {
                continue;
            };
            let merged = merge_pr_metadata(&existing, Some(known), None);
            if merged != existing {
                write_story_pr(&tx, &merged)?;
                batch.db_changed = true;
                batch.reconcile_stories.insert(merged.story_id.clone());
            }
        }

        // 2. Re-evaluate every pull request mentioned in cached panel work facts.
        let mut distinct_prs: BTreeMap<(String, u64), RepositoryName> = BTreeMap::new();
        for work in cached_work {
            for pr in &work.pull_requests {
                if let Some(repo) = pr.repository.as_ref() {
                    distinct_prs
                        .entry((repo.as_str().to_ascii_lowercase(), pr.number))
                        .or_insert_with(|| repo.clone());
                }
            }
        }
        let mut spans_cache = HashMap::new();
        for ((repo_lower, number), repo) in distinct_prs {
            let outcome = evaluate_and_apply_pr(
                &tx,
                &repo,
                number,
                cached_work,
                &mut spans_cache,
                known_map.get(&(repo_lower, number)).copied(),
                now_ms,
            )?;
            batch.absorb_pr_outcome(outcome);
        }

        finish_work_tx_batch(&tx, &mut batch, now_ms)?;

        tx.commit()?;
        if batch.db_changed {
            self.write_count = self.write_count.saturating_add(1);
            tracing::debug!(
                reconciled_stories = batch.reconcile_stories.len(),
                updated_stories = batch.bump_updated_stories.len(),
                "applied known pull request list to stories"
            );
        }
        Ok(batch.db_changed)
    }
}

#[derive(Default)]
pub(super) struct WorkTxBatch {
    pub(super) db_changed: bool,
    pub(super) reconcile_stories: BTreeSet<String>,
    pub(super) cap_pr_stories: BTreeSet<String>,
    pub(super) cap_show_stories: BTreeSet<String>,
    pub(super) bump_updated_stories: BTreeSet<String>,
    token_updated_story: Option<(String, i64)>,
}

impl WorkTxBatch {
    fn absorb_pr_outcome(&mut self, outcome: PrApplyOutcome) {
        if outcome.changed {
            self.db_changed = true;
        }
        self.reconcile_stories.extend(outcome.reconcile_stories);
        self.cap_pr_stories.extend(outcome.cap_pr_stories);
        self.bump_updated_stories.extend(outcome.bump_updated_stories);
    }
}

fn apply_session_token_update(
    tx: &Transaction<'_>,
    session_rows: &[SessionRowWithTokens],
    facts: &SessionWorkFacts,
    session_id: &str,
    snapshot_ms: Option<i64>,
) -> Result<Option<(String, i64)>, StoryStoreError> {
    if facts.tokens.is_none() {
        return Ok(None);
    }
    let Some(target_row) = pick_token_target_row(session_rows, &facts.panel, facts.now_ms) else {
        return Ok(None);
    };
    let first_story_id = session_rows
        .iter()
        .min_by(|a, b| a.first_ms.cmp(&b.first_ms).then_with(|| a.story_id.cmp(&b.story_id)))
        .map(|row| row.story_id.as_str());
    let is_first = first_story_id == Some(target_row.story_id.as_str());
    let prev_newest = newest_tokens_from_other_stories(session_rows, &target_row.story_id);
    let next_tokens = advance_session_tokens(
        target_row.tokens,
        facts.tokens,
        facts.tokens_complete,
        is_first,
        prev_newest,
    );
    if next_tokens == target_row.tokens {
        return Ok(None);
    }
    write_session_tokens(
        tx,
        &target_row.story_id,
        &facts.agent,
        session_id,
        &target_row.panel,
        &next_tokens,
    )?;
    Ok(Some((target_row.story_id.clone(), snapshot_ms.unwrap_or(facts.now_ms))))
}

fn apply_session_pull_requests(
    tx: &Transaction<'_>,
    session_rows: &[SessionRowWithTokens],
    facts: &SessionWorkFacts,
    session_id: &str,
    known_prs: &[KnownPullRequest],
    other_work: &[&SessionWorkFacts],
    batch: &mut WorkTxBatch,
) -> Result<(), StoryStoreError> {
    let known_map = index_known_prs(known_prs);
    let mut all_work: Vec<&SessionWorkFacts> = Vec::with_capacity(other_work.len() + 1);
    all_work.push(facts);
    for other in other_work {
        if other.panel != facts.panel || other.agent != facts.agent || other.session_id != facts.session_id {
            all_work.push(other);
        }
    }
    let mut spans_cache = HashMap::new();
    spans_cache.insert(
        (facts.panel.clone(), facts.agent.clone(), session_id.to_owned()),
        session_spans_for(session_rows, &facts.panel),
    );
    for pr in &facts.pull_requests {
        let Some(repo) = pr.repository.as_ref() else {
            continue;
        };
        let outcome = evaluate_and_apply_pr(
            tx,
            repo,
            pr.number,
            &all_work,
            &mut spans_cache,
            known_map.get(&(repo.as_str().to_ascii_lowercase(), pr.number)).copied(),
            facts.now_ms,
        )?;
        batch.absorb_pr_outcome(outcome);
    }
    Ok(())
}

fn finish_work_tx_batch(tx: &Transaction<'_>, batch: &mut WorkTxBatch, now_ms: i64) -> Result<(), StoryStoreError> {
    // Enforce the show cap before reconciling so evicted shows do not mint pieces.
    for story_id in &batch.cap_show_stories {
        if enforce_story_show_cap(tx, story_id)? {
            batch.db_changed = true;
        }
    }
    for story_id in &batch.reconcile_stories {
        let refresh_same_pass = batch.token_updated_story.as_ref().is_some_and(|(id, _)| id == story_id);
        let reconcile_ms = batch
            .token_updated_story
            .as_ref()
            .filter(|(id, _)| id == story_id)
            .map_or(now_ms, |(_, ms)| *ms);
        let rec = reconcile_story_in_tx(tx, story_id, reconcile_ms, refresh_same_pass)?;
        if rec.changed {
            batch.db_changed = true;
        }
        if rec.has_new_piece {
            batch.bump_updated_stories.insert(story_id.clone());
        }
    }
    // The cap comes last, so a pull request that merged in this event has its piece before its row can leave.
    for story_id in &batch.cap_pr_stories {
        if enforce_story_pr_cap(tx, story_id)? {
            batch.db_changed = true;
        }
    }
    for story_id in &batch.bump_updated_stories {
        tx.execute(
            "UPDATE stories SET updated_ms = MAX(updated_ms, ?2) WHERE id = ?1",
            params![story_id, now_ms],
        )?;
    }
    Ok(())
}

pub(super) struct ReconcileTxOutcome {
    pub(super) changed: bool,
    pub(super) has_new_piece: bool,
}

/// Reconciles `story_steps` and `story_pieces` for `story_id` inside an active
/// transaction.
pub(super) fn reconcile_story_in_tx(
    tx: &Transaction<'_>,
    story_id: &str,
    now_ms: i64,
    refresh_same_pass_tokens: bool,
) -> Result<ReconcileTxOutcome, StoryStoreError> {
    let Some(plan) = load_story_plan(tx, story_id)? else {
        return Ok(ReconcileTxOutcome {
            changed: false,
            has_new_piece: false,
        });
    };
    let prs = load_story_prs(tx, story_id)?;
    let shows = load_story_shows(tx, story_id)?;
    let existing_steps = load_story_steps(tx, story_id)?;
    let existing_pieces = load_story_pieces(tx, story_id)?;
    let story_total = load_story_token_total(tx, story_id)?;

    let input = ReconcilePiecesInput {
        story_id,
        plan: &plan,
        pull_requests: &prs,
        shows: &shows,
        existing_steps: &existing_steps,
        existing_pieces: &existing_pieces,
        story_total,
        now_ms,
        refresh_same_pass_tokens,
    };
    let reconciled = reconcile_story_steps_and_pieces(&input, new_story_id);
    if reconciled.steps_changed {
        replace_story_steps(tx, story_id, &reconciled.steps)?;
    }
    if reconciled.pieces_changed {
        replace_story_pieces(tx, story_id, &reconciled.pieces)?;
    }
    Ok(ReconcileTxOutcome {
        changed: reconciled.steps_changed || reconciled.pieces_changed,
        has_new_piece: reconciled.has_new_piece,
    })
}

pub(super) fn write_session_tokens(
    tx: &Transaction<'_>,
    story_id: &str,
    agent: &str,
    session_id: &str,
    panel: &str,
    state: &SessionTokenState,
) -> Result<(), StoryStoreError> {
    let (bi, bcw, bcr, bo) = opt_tokens_to_i64(state.base);
    let (ni, ncw, ncr, no) = opt_tokens_to_i64(state.newest);
    tx.execute(
        "UPDATE story_sessions
         SET base_input = ?5, base_cache_write = ?6, base_cache_read = ?7, base_output = ?8,
             newest_input = ?9, newest_cache_write = ?10, newest_cache_read = ?11, newest_output = ?12,
             sum_input = ?13, sum_cache_write = ?14, sum_cache_read = ?15, sum_output = ?16,
             tokens_complete = ?17
         WHERE story_id = ?1 AND agent = ?2 AND session_id = ?3 AND panel = ?4",
        params![
            story_id,
            agent,
            session_id,
            panel,
            bi,
            bcw,
            bcr,
            bo,
            ni,
            ncw,
            ncr,
            no,
            token_u64_to_i64(state.sum.input),
            token_u64_to_i64(state.sum.cache_write),
            token_u64_to_i64(state.sum.cache_read),
            token_u64_to_i64(state.sum.output),
            i64::from(state.complete),
        ],
    )?;
    Ok(())
}

#[derive(Default)]
struct PrApplyOutcome {
    changed: bool,
    reconcile_stories: Vec<String>,
    cap_pr_stories: Vec<String>,
    bump_updated_stories: Vec<String>,
}

type SpansCache = HashMap<(String, String, String), Vec<SessionStorySpan>>;

/// Collects the claim of each known session on one pull request, and the first branch name that a session saw.
fn collect_pr_claims<'a>(
    tx: &Transaction<'_>,
    repo: &RepositoryName,
    number: u64,
    all_work: &[&'a SessionWorkFacts],
    spans_cache: &mut SpansCache,
) -> Result<(Vec<PrClaim>, Option<&'a str>), StoryStoreError> {
    let mut claims = Vec::new();
    let mut observed_branch: Option<&str> = None;

    for work in all_work {
        let sid_trimmed = work.session_id.trim();
        if sid_trimmed.is_empty() {
            continue;
        }
        for entry in &work.pull_requests {
            if entry.number != number || entry.repository.as_ref() != Some(repo) {
                continue;
            }
            if observed_branch.is_none() {
                observed_branch = entry.branch.as_deref();
            }
            let key = (work.panel.clone(), work.agent.clone(), sid_trimmed.to_owned());
            if !spans_cache.contains_key(&key) {
                let rows = load_session_rows_with_tokens(tx, &work.agent, sid_trimmed)?;
                let computed = session_spans_for(&rows, &work.panel);
                spans_cache.insert(key.clone(), computed);
            }
            let spans = &spans_cache[&key];
            let story_id = pick_story_for_pr(spans, entry.first_seen_at_ms).map(str::to_owned);
            claims.push(PrClaim {
                agent: work.agent.clone(),
                session_id: sid_trimmed.to_owned(),
                story_id,
                source: entry.source,
                first_seen_at_ms: entry.first_seen_at_ms,
            });
        }
    }
    Ok((claims, observed_branch))
}

fn evaluate_and_apply_pr(
    tx: &Transaction<'_>,
    repo: &RepositoryName,
    number: u64,
    all_work: &[&SessionWorkFacts],
    spans_cache: &mut SpansCache,
    known: Option<&KnownPullRequest>,
    now_ms: i64,
) -> Result<PrApplyOutcome, StoryStoreError> {
    let (claims, observed_branch) = collect_pr_claims(tx, repo, number, all_work, spans_cache)?;
    let existing = load_existing_pr(tx, repo.as_str(), number)?;
    let existing_owner = existing.as_ref().map(to_existing_pr);
    let decision = decide_pr_join(existing_owner.as_ref(), &claims, known);

    let mut outcome = PrApplyOutcome::default();
    match decision {
        PrJoinDecision::Attach {
            story_id,
            source,
            first_ms,
            moved_from,
        } => {
            let is_new_for_story = existing.is_none() || moved_from.is_some();
            let step_key = if is_new_for_story {
                load_story_plan(tx, &story_id)?.and_then(|plan| pick_step_for_pr(&plan, first_ms, now_ms))
            } else {
                existing.as_ref().and_then(|ex| ex.step_key.clone())
            };
            let base = StoryPullRequest {
                story_id: story_id.clone(),
                repository: existing
                    .as_ref()
                    .map_or_else(|| repo.as_str().to_owned(), |ex| ex.repository.clone()),
                number,
                source,
                step_key,
                first_ms,
                title: existing.as_ref().map_or_else(String::new, |ex| ex.title.clone()),
                branch: existing.as_ref().map_or_else(String::new, |ex| ex.branch.clone()),
                state: existing.as_ref().map_or(StoryPullRequestState::Unknown, |ex| ex.state),
                created_ms: existing.as_ref().and_then(|ex| ex.created_ms),
                updated_ms: existing.as_ref().and_then(|ex| ex.updated_ms),
                finished_ms: existing.as_ref().and_then(|ex| ex.finished_ms),
                has_film: existing.as_ref().map_or(MediaPresence::Unknown, |ex| ex.has_film),
                has_picture: existing.as_ref().map_or(MediaPresence::Unknown, |ex| ex.has_picture),
            };
            let merged = merge_pr_metadata(&base, known, observed_branch);
            if existing.is_none() && cap_drops_new_pr(tx, &merged)? {
                return Ok(outcome);
            }
            write_story_pr(tx, &merged)?;
            if is_new_for_story {
                delete_pr_piece_of_other_stories(tx, &merged)?;
            }
            outcome.changed = true;
            outcome.reconcile_stories.push(story_id.clone());
            outcome.cap_pr_stories.push(story_id.clone());
            if is_new_for_story {
                outcome.bump_updated_stories.push(story_id);
            }
            if let Some(old_story) = moved_from {
                outcome.reconcile_stories.push(old_story);
            }
        }
        PrJoinDecision::NoChange => {
            if let Some(existing) = existing {
                let merged = merge_pr_metadata(&existing, known, observed_branch);
                if merged != existing {
                    write_story_pr(tx, &merged)?;
                    outcome.changed = true;
                    outcome.reconcile_stories.push(merged.story_id);
                }
            }
        }
    }

    Ok(outcome)
}

fn merge_pr_metadata(
    base: &StoryPullRequest,
    known: Option<&KnownPullRequest>,
    observed_branch: Option<&str>,
) -> StoryPullRequest {
    let mut next = base.clone();
    if let Some(known) = known {
        next.title = cut_chars(known.title.trim(), MAX_STORY_PIECE_TITLE_CHARS).0;
        next.branch = cut_chars(known.branch.trim(), MAX_STORY_BRANCH_CHARS).0;
        next.state = known.state;
        next.created_ms = known.created_ms.or(next.created_ms);
        next.updated_ms = known.updated_ms.or(next.updated_ms);
        next.finished_ms = known.finished_ms;
        next.has_film = next.has_film.merge(known.present.has_film);
        next.has_picture = next
            .has_picture
            .merge(MediaPresence::from_known_bool(known.present.has_picture));
    } else if next.branch.is_empty()
        && let Some(branch) = observed_branch
    {
        next.branch = cut_chars(branch.trim(), MAX_STORY_BRANCH_CHARS).0;
    }
    next
}

fn write_story_pr(tx: &Transaction<'_>, pr: &StoryPullRequest) -> Result<(), StoryStoreError> {
    tx.execute(
        "INSERT INTO story_prs (
             story_id, repository, number, source, step_key, first_ms,
             title, branch, state, created_ms, updated_ms, finished_ms, has_film, has_picture
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT(repository, number) DO UPDATE SET
             story_id = excluded.story_id,
             source = excluded.source,
             step_key = excluded.step_key,
             first_ms = excluded.first_ms,
             title = excluded.title,
             branch = excluded.branch,
             state = excluded.state,
             created_ms = excluded.created_ms,
             updated_ms = excluded.updated_ms,
             finished_ms = excluded.finished_ms,
             has_film = excluded.has_film,
             has_picture = excluded.has_picture",
        params![
            pr.story_id,
            pr.repository,
            token_u64_to_i64(pr.number),
            pull_request_source_as_str(pr.source),
            pr.step_key,
            pr.first_ms,
            pr.title,
            pr.branch,
            pr.state.as_str(),
            pr.created_ms,
            pr.updated_ms,
            pr.finished_ms,
            pr.has_film.as_str(),
            pr.has_picture.as_str(),
        ],
    )?;
    Ok(())
}

/// Moves the session rows, pull requests and pieces of each absorbed story to `into`, then deletes the story.
///
/// The session rows keep their start time and their token counters. An absorbed story has no plan, so it has no steps.
pub(super) fn absorb_stories(tx: &Transaction<'_>, absorbed: &[String], into: &str) -> Result<(), StoryStoreError> {
    for story_id in absorbed {
        for statement in [
            "UPDATE OR IGNORE story_sessions SET story_id = ?1 WHERE story_id = ?2",
            "UPDATE story_prs SET story_id = ?1 WHERE story_id = ?2",
            "UPDATE story_pieces SET story_id = ?1 WHERE story_id = ?2",
            "UPDATE OR IGNORE story_shows SET story_id = ?1 WHERE story_id = ?2",
        ] {
            tx.execute(statement, params![into, story_id])?;
        }
        tx.execute("DELETE FROM stories WHERE id = ?1", params![story_id])?;
    }
    if !absorbed.is_empty() {
        enforce_story_pr_cap(tx, into)?;
    }
    Ok(())
}

/// Whether the cap removes `candidate` in the same transaction that adds it.
///
/// A session keeps its claim on a pull request that the cap removed, so each later event offers it again.
fn cap_drops_new_pr(tx: &Transaction<'_>, candidate: &StoryPullRequest) -> Result<bool, StoryStoreError> {
    let mut prs = load_story_prs(tx, &candidate.story_id)?;
    if prs.len() < MAX_STORY_PULL_REQUESTS {
        return Ok(false);
    }
    prs.push(candidate.clone());
    Ok(select_evicted_story_prs(&prs, MAX_STORY_PULL_REQUESTS)
        .iter()
        .any(|(repository, number)| {
            *number == candidate.number && repository.eq_ignore_ascii_case(&candidate.repository)
        }))
}

fn enforce_story_pr_cap(tx: &Transaction<'_>, story_id: &str) -> Result<bool, StoryStoreError> {
    let prs = load_story_prs(tx, story_id)?;
    let evicted = select_evicted_story_prs(&prs, MAX_STORY_PULL_REQUESTS);
    if evicted.is_empty() {
        return Ok(false);
    }
    for (repo, num) in evicted {
        tx.execute(
            "DELETE FROM story_prs WHERE repository = ?1 AND number = ?2",
            params![repo, token_u64_to_i64(num)],
        )?;
    }
    Ok(true)
}

/// A pull request has one owner, and its piece belongs to that story only.
fn delete_pr_piece_of_other_stories(tx: &Transaction<'_>, pr: &StoryPullRequest) -> Result<(), StoryStoreError> {
    tx.execute(
        "DELETE FROM story_pieces
         WHERE kind = 'pull_request' AND repository = ?1 AND number = ?2 AND story_id <> ?3",
        params![pr.repository, token_u64_to_i64(pr.number), pr.story_id],
    )?;
    Ok(())
}

fn replace_story_steps(tx: &Transaction<'_>, story_id: &str, steps: &[StepStartRecord]) -> Result<(), StoryStoreError> {
    tx.execute("DELETE FROM story_steps WHERE story_id = ?1", params![story_id])?;
    let mut stmt = tx.prepare(
        "INSERT INTO story_steps (
             story_id, step_key, started_ms,
             started_input, started_cache_write, started_cache_read, started_output
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for step in steps {
        let (si, scw, scr, so) = opt_tokens_to_i64(step.started_tokens);
        stmt.execute(params![story_id, step.step_key, step.started_ms, si, scw, scr, so])?;
    }
    Ok(())
}

fn replace_story_pieces(tx: &Transaction<'_>, story_id: &str, pieces: &[StoryPiece]) -> Result<(), StoryStoreError> {
    tx.execute("DELETE FROM story_pieces WHERE story_id = ?1", params![story_id])?;
    let mut stmt = tx.prepare(
        "INSERT INTO story_pieces (
             id, story_id, kind, step_key, repository, number, show_key, title, finished_ms,
             tokens_input, tokens_cache_write, tokens_cache_read, tokens_output,
             tokens_known, position
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
    )?;
    for piece in pieces {
        let (ti, tcw, tcr, to, known) = match piece.tokens {
            Some(t) => (
                token_u64_to_i64(t.input),
                token_u64_to_i64(t.cache_write),
                token_u64_to_i64(t.cache_read),
                token_u64_to_i64(t.output),
                1_i64,
            ),
            None => (0, 0, 0, 0, 0),
        };
        let number_i64 = piece.number.map(token_u64_to_i64);
        stmt.execute(params![
            piece.id,
            story_id,
            piece.kind.as_str(),
            piece.step_key,
            piece.repository,
            number_i64,
            piece.show_key,
            piece.title,
            piece.finished_ms,
            ti,
            tcw,
            tcr,
            to,
            known,
            piece.position,
        ])?;
    }
    Ok(())
}

fn pick_token_target_row<'a>(
    rows: &'a [SessionRowWithTokens],
    panel: &str,
    now_ms: i64,
) -> Option<&'a SessionRowWithTokens> {
    let preferred: Vec<&SessionRowWithTokens> = rows.iter().filter(|row| row.panel == panel).collect();
    let pool: Vec<&SessionRowWithTokens> = if preferred.is_empty() {
        rows.iter().collect()
    } else {
        preferred
    };
    if let Some(live) = pool
        .iter()
        .copied()
        .filter(|row| row.ended_ms.is_none())
        .max_by(|a, b| a.first_ms.cmp(&b.first_ms).then_with(|| b.story_id.cmp(&a.story_id)))
    {
        return Some(live);
    }
    let spans: Vec<_> = pool
        .iter()
        .map(|row| crate::stories::pieces::SessionStorySpan {
            story_id: row.story_id.clone(),
            first_ms: row.first_ms,
            ended_ms: row.ended_ms,
        })
        .collect();
    let story_id = pick_story_for_pr(&spans, Some(now_ms))?;
    pool.into_iter().find(|row| row.story_id == story_id)
}

fn newest_tokens_from_other_stories(rows: &[SessionRowWithTokens], exclude_story_id: &str) -> Option<TokenTotals> {
    rows.iter()
        .filter(|row| row.story_id != exclude_story_id)
        .filter_map(|row| row.tokens.newest.map(|newest| (row.last_ms, newest)))
        .max_by_key(|(last_ms, newest)| (*last_ms, newest.total()))
        .map(|(_, newest)| newest)
}

fn index_known_prs(known_prs: &[KnownPullRequest]) -> HashMap<(String, u64), &KnownPullRequest> {
    known_prs
        .iter()
        .map(|pr| ((pr.repository.as_str().to_ascii_lowercase(), pr.number), pr))
        .collect()
}

fn opt_tokens_to_i64(tokens: Option<TokenTotals>) -> (Option<i64>, Option<i64>, Option<i64>, Option<i64>) {
    match tokens {
        Some(t) => (
            Some(token_u64_to_i64(t.input)),
            Some(token_u64_to_i64(t.cache_write)),
            Some(token_u64_to_i64(t.cache_read)),
            Some(token_u64_to_i64(t.output)),
        ),
        None => (None, None, None, None),
    }
}
