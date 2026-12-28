//! SQLite persistence for home stories, linked sessions, joined pull requests,
//! finished pieces, and token totals.
//!
//! Only the dedicated stories worker thread writes through [`StoryStore`].
//! Logs record story identifiers and row counts only, never story text, titles,
//! branch names, or repository names.

mod actions;
pub use actions::PanelStorySeed;
mod queries;
mod shows;
mod work;

use std::path::Path;

use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};

use self::queries::{
    decode_session_token_state, load_panel_stories, load_recent_stories, load_session_rows_with_tokens,
};
use self::work::{absorb_stories, reconcile_story_in_tx, write_session_tokens};
use super::identity::{NewStoryFields, StoryDecision, StoryUpdate, decide_story};
use super::model::{MAX_STORIES, PanelStoryFacts, Story, StoryEvent, StoryStep, StoryStoreError, new_story_id};
use super::pieces::rebase_reopened_session_tokens;
use super::schema::open_database;

/// Owns one SQLite connection to `<horizon home>/stories.sqlite`.
pub struct StoryStore {
    conn: Connection,
    max_stories: usize,
    write_count: u64,
}

impl StoryStore {
    /// Opens or creates `stories.sqlite` at `path` with the default story cap
    /// ([`MAX_STORIES`]).
    ///
    /// # Errors
    ///
    /// Returns [`StoryStoreError::NewerSchemaVersion`] without opening for
    /// writing if the file has a newer `user_version`, or another
    /// [`StoryStoreError`] if the path is unsafe or SQLite fails.
    pub fn open(path: &Path) -> Result<Self, StoryStoreError> {
        Self::open_with_max_stories(path, MAX_STORIES)
    }

    /// Opens or creates `stories.sqlite` at `path` with a custom retention cap.
    ///
    /// # Errors
    ///
    /// Returns [`StoryStoreError`] on newer schema version, unsafe path, or
    /// SQLite/I/O failure.
    pub fn open_with_max_stories(path: &Path, max_stories: usize) -> Result<Self, StoryStoreError> {
        let mut opened = open_database(path)?;
        if opened.recovered_damaged {
            tracing::warn!("moved damaged stories store aside and started an empty store");
        }
        let closed = close_stale_live_sessions(&mut opened.conn)?;
        if closed > 0 {
            tracing::debug!(ended_sessions = closed, "closed stale live story sessions on open");
        }
        Ok(Self {
            conn: opened.conn,
            max_stories,
            write_count: 0,
        })
    }

    /// Number of committed write transactions performed by this handle.
    #[must_use]
    pub const fn write_count(&self) -> u64 {
        self.write_count
    }

    /// Applies one [`StoryEvent`]. Returns `true` when at least one row changed.
    ///
    /// # Errors
    ///
    /// Returns [`StoryStoreError`] if SQLite fails or a stored row is damaged.
    pub fn record_event(&mut self, event: &StoryEvent) -> Result<bool, StoryStoreError> {
        match event {
            StoryEvent::PanelObserved(facts) => self.record_panel_observed(facts),
            StoryEvent::SessionWork(facts) => self.record_session_work(facts),
            StoryEvent::LivePanels(_) | StoryEvent::PullRequestsUpdated => Ok(false),
            StoryEvent::SessionEnded {
                panel,
                agent,
                session_id,
                ended_ms,
            } => self.record_session_ended(panel, agent, session_id, *ended_ms),
            StoryEvent::PanelClosed { panel, ended_ms } => self.record_panel_closed(panel, *ended_ms),
        }
    }

    /// Records the latest observed facts of an agent panel.
    ///
    /// Writes nothing when the stored state would not change.
    ///
    /// # Errors
    ///
    /// Returns [`StoryStoreError`] on SQLite or decode failure.
    pub fn record_panel_observed(&mut self, facts: &PanelStoryFacts) -> Result<bool, StoryStoreError> {
        let known = load_panel_stories(&self.conn, &facts.panel)?;
        match decide_story(&known, facts) {
            StoryDecision::NoChange => Ok(false),
            StoryDecision::Create(new_story) => {
                let story_id = self.insert_story(&new_story)?;
                tracing::debug!(story_id = %story_id, "created story");
                Ok(true)
            }
            StoryDecision::Update(update) => {
                let story_id = update.story_id.clone();
                self.apply_update(&update)?;
                tracing::debug!(story_id = %story_id, "updated story");
                Ok(true)
            }
        }
    }

    /// Marks the active session row for `(panel, agent, session_id)` as ended.
    ///
    /// # Errors
    ///
    /// Returns [`StoryStoreError`] on SQLite failure.
    pub fn record_session_ended(
        &mut self,
        panel: &str,
        agent: &str,
        session_id: &str,
        ended_ms: i64,
    ) -> Result<bool, StoryStoreError> {
        if session_id.trim().is_empty() {
            return Ok(false);
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE story_sessions
             SET ended_ms = ?1, last_ms = MAX(last_ms, ?1)
             WHERE panel = ?2 AND agent = ?3 AND session_id = ?4 AND ended_ms IS NULL",
            params![ended_ms, panel, agent, session_id],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(false);
        }
        let evicted = evict_excess(&tx, self.max_stories)?;
        tx.commit()?;
        self.write_count = self.write_count.saturating_add(1);
        tracing::debug!(
            ended_sessions = changed,
            evicted_stories = evicted,
            "ended story session"
        );
        Ok(true)
    }

    /// Marks every live session row on `panel` as ended when the panel leaves the board.
    ///
    /// # Errors
    ///
    /// Returns [`StoryStoreError`] on SQLite failure.
    pub fn record_panel_closed(&mut self, panel: &str, ended_ms: i64) -> Result<bool, StoryStoreError> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE story_sessions
             SET ended_ms = ?1, last_ms = MAX(last_ms, ?1)
             WHERE panel = ?2 AND ended_ms IS NULL",
            params![ended_ms, panel],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(false);
        }
        let evicted = evict_excess(&tx, self.max_stories)?;
        tx.commit()?;
        self.write_count = self.write_count.saturating_add(1);
        tracing::debug!(
            ended_sessions = changed,
            evicted_stories = evicted,
            "closed story panel"
        );
        Ok(true)
    }

    /// Returns up to `limit` stories with their linked sessions, pull requests,
    /// finished pieces, and tokens, newest change first, using a fixed number
    /// of SQLite queries.
    ///
    /// # Errors
    ///
    /// Returns [`StoryStoreError`] on SQLite or decode failure.
    pub fn recent(&self, limit: usize) -> Result<Vec<Story>, StoryStoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        load_recent_stories(&self.conn, limit, None)
    }

    #[cfg(test)]
    pub(crate) fn recent_with_query_count(&self, limit: usize) -> Result<(Vec<Story>, usize), StoryStoreError> {
        if limit == 0 {
            return Ok((Vec::new(), 0));
        }
        let mut queries = 0;
        let stories = load_recent_stories(&self.conn, limit, Some(&mut queries))?;
        Ok((stories, queries))
    }

    #[cfg(test)]
    pub(crate) fn connection_for_test(&self) -> &Connection {
        &self.conn
    }

    fn insert_story(&mut self, new_story: &NewStoryFields) -> Result<String, StoryStoreError> {
        let story_id = new_story_id();
        let plan_json = encode_plan(&new_story.plan)?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO stories (
                 id, title, words, newest_words, words_cut, newest_words_cut,
                 slug, folder, state, next, waits, plan, created_ms, updated_ms, finished_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                story_id,
                new_story.title,
                new_story.words,
                new_story.newest_words,
                i64::from(new_story.words_cut),
                i64::from(new_story.newest_words_cut),
                new_story.slug,
                new_story.folder,
                new_story.state.as_str(),
                new_story.next,
                new_story.waits,
                plan_json,
                new_story.created_ms,
                new_story.updated_ms,
                new_story.finished_ms,
            ],
        )?;
        tx.execute(
            "INSERT INTO story_sessions (story_id, agent, session_id, panel, first_ms, last_ms, ended_ms, lane_slug)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)",
            params![
                story_id,
                new_story.agent,
                new_story.session_id,
                new_story.panel,
                new_story.created_ms,
                new_story.updated_ms,
                new_story.lane_slug,
            ],
        )?;
        end_other_story_sessions(
            &tx,
            &new_story.end_other_stories,
            &new_story.panel,
            &new_story.agent,
            &new_story.session_id,
            new_story.created_ms,
        )?;
        if !new_story.plan.is_empty() {
            let _ = reconcile_story_in_tx(&tx, &story_id, new_story.created_ms, false)?;
        }
        let evicted = evict_excess(&tx, self.max_stories)?;
        tx.commit()?;
        self.write_count = self.write_count.saturating_add(1);
        if evicted > 0 {
            tracing::debug!(evicted_stories = evicted, "evicted old stories");
        }
        Ok(story_id)
    }

    fn apply_update(&mut self, update: &StoryUpdate) -> Result<(), StoryStoreError> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if update.content_changed {
            let plan_json = encode_plan(&update.plan)?;
            tx.execute(
                "UPDATE stories
                 SET title = ?2,
                     words = ?3,
                     newest_words = ?4,
                     words_cut = ?5,
                     newest_words_cut = ?6,
                     slug = ?7,
                     folder = ?8,
                     state = ?9,
                     next = ?10,
                     waits = ?11,
                     plan = ?12,
                     updated_ms = ?13,
                     finished_ms = ?14
                 WHERE id = ?1",
                params![
                    update.story_id,
                    update.title,
                    update.words,
                    update.newest_words,
                    i64::from(update.words_cut),
                    i64::from(update.newest_words_cut),
                    update.slug,
                    update.folder,
                    update.state.as_str(),
                    update.next,
                    update.waits,
                    plan_json,
                    update.updated_ms,
                    update.finished_ms,
                ],
            )?;
        }
        for (old_agent, old_session_id) in &update.end_earlier_sessions {
            tx.execute(
                "UPDATE story_sessions
                 SET ended_ms = ?1, last_ms = MAX(last_ms, ?1)
                 WHERE story_id = ?2 AND panel = ?3 AND agent = ?4 AND session_id = ?5 AND ended_ms IS NULL",
                params![
                    update.observed_ms,
                    update.story_id,
                    update.panel,
                    old_agent,
                    old_session_id
                ],
            )?;
        }
        end_other_story_sessions(
            &tx,
            &update.end_other_stories,
            &update.panel,
            &update.agent,
            &update.session_id,
            update.observed_ms,
        )?;
        absorb_stories(&tx, &update.absorb_stories, &update.story_id)?;
        // When returning to an earlier story in the same session (Rule 3),
        // commit that row's previous token segment so intervening story tokens
        // are not counted twice.
        if !update.end_other_stories.is_empty() {
            rebase_reopened_row_if_needed(&tx, update)?;
        }
        tx.execute(
            "INSERT INTO story_sessions (story_id, agent, session_id, panel, first_ms, last_ms, ended_ms, lane_slug)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, NULL, ?6)
             ON CONFLICT(story_id, agent, session_id, panel) DO UPDATE SET
                 last_ms = MAX(last_ms, excluded.last_ms),
                 ended_ms = NULL,
                 lane_slug = COALESCE(excluded.lane_slug, lane_slug)",
            params![
                update.story_id,
                update.agent,
                update.session_id,
                update.panel,
                update.observed_ms,
                update.lane_slug,
            ],
        )?;
        if update.content_changed || !update.absorb_stories.is_empty() {
            let _ = reconcile_story_in_tx(&tx, &update.story_id, update.observed_ms, false)?;
        }
        let evicted = evict_excess(&tx, self.max_stories)?;
        tx.commit()?;
        self.write_count = self.write_count.saturating_add(1);
        if evicted > 0 {
            tracing::debug!(evicted_stories = evicted, "evicted old stories");
        }
        Ok(())
    }
}

fn rebase_reopened_row_if_needed(tx: &Transaction<'_>, update: &StoryUpdate) -> Result<(), StoryStoreError> {
    let existing: Option<(Option<i64>, super::pieces::SessionTokenState)> = tx
        .query_row(
            "SELECT ended_ms,
                    base_input, base_cache_write, base_cache_read, base_output,
                    newest_input, newest_cache_write, newest_cache_read, newest_output,
                    sum_input, sum_cache_write, sum_cache_read, sum_output, tokens_complete
             FROM story_sessions
             WHERE story_id = ?1 AND agent = ?2 AND session_id = ?3 AND panel = ?4",
            params![update.story_id, update.agent, update.session_id, update.panel],
            |row| Ok((row.get(0)?, decode_session_token_state(row, 1)?)),
        )
        .optional()?;
    let Some((Some(_), current_tokens)) = existing else {
        return Ok(());
    };
    let all_rows = load_session_rows_with_tokens(tx, &update.agent, &update.session_id)?;
    let intervening_newest = all_rows
        .iter()
        .filter(|row| row.story_id != update.story_id)
        .filter_map(|row| row.tokens.newest.map(|newest| (row.last_ms, newest)))
        .max_by_key(|(last_ms, newest)| (*last_ms, newest.total()))
        .map(|(_, newest)| newest);
    let rebased = rebase_reopened_session_tokens(current_tokens, intervening_newest);
    if rebased != current_tokens {
        write_session_tokens(
            tx,
            &update.story_id,
            &update.agent,
            &update.session_id,
            &update.panel,
            &rebased,
        )?;
    }
    Ok(())
}

/// Ends any session rows left live by an earlier process that stopped without
/// a normal exit, in one transaction. Leaves `stories` untouched.
fn close_stale_live_sessions(conn: &mut Connection) -> Result<usize, StoryStoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let ended = tx.execute(
        "UPDATE story_sessions SET ended_ms = last_ms WHERE ended_ms IS NULL",
        [],
    )?;
    tx.commit()?;
    Ok(ended)
}

fn end_other_story_sessions(
    tx: &Transaction<'_>,
    story_ids: &[String],
    panel: &str,
    agent: &str,
    session_id: &str,
    ended_ms: i64,
) -> Result<(), StoryStoreError> {
    for old_story_id in story_ids {
        tx.execute(
            "UPDATE story_sessions
             SET ended_ms = ?1, last_ms = MAX(last_ms, ?1)
             WHERE story_id = ?2 AND panel = ?3 AND agent = ?4 AND session_id = ?5 AND ended_ms IS NULL",
            params![ended_ms, old_story_id, panel, agent, session_id],
        )?;
    }
    Ok(())
}

fn encode_plan(plan: &[StoryStep]) -> Result<String, StoryStoreError> {
    serde_json::to_string(plan).map_err(|_| StoryStoreError::Damaged("failed to encode story plan"))
}

/// Evicts excess stories above `max_stories`:
/// 1. Oldest finished story without a live session first.
/// 2. Oldest unfinished story without a live session next.
/// 3. Stories with a live session are never evicted.
fn evict_excess(tx: &Transaction<'_>, max_stories: usize) -> Result<usize, StoryStoreError> {
    let total_i64: i64 = tx.query_row("SELECT COUNT(*) FROM stories", [], |row| row.get(0))?;
    let total = usize::try_from(total_i64).unwrap_or(0);
    if total <= max_stories {
        return Ok(0);
    }
    let excess = i64::try_from(total - max_stories).unwrap_or(i64::MAX);
    let deleted = tx.execute(
        "DELETE FROM stories
         WHERE id IN (
             SELECT st.id
             FROM stories st
             WHERE NOT EXISTS (
                 SELECT 1
                 FROM story_sessions ss
                 WHERE ss.story_id = st.id AND ss.ended_ms IS NULL
             )
             ORDER BY
                 CASE WHEN st.finished_ms IS NOT NULL THEN 0 ELSE 1 END ASC,
                 COALESCE(st.finished_ms, st.updated_ms) ASC,
                 st.updated_ms ASC,
                 st.created_ms ASC,
                 st.id ASC
             LIMIT ?1
         )",
        params![excess],
    )?;
    Ok(deleted)
}
