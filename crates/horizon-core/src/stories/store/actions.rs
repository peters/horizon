//! SQLite persistence methods on [`StoryStore`] for `stories-v1` actions:
//! story creation, settings updates, panel-to-story conversion, note delivery
//! state, and bounded 24-hour action idempotency results.

use rusqlite::{OptionalExtension as _, TransactionBehavior, params};

use super::super::actions::{
    ACTION_RESULT_TTL_MS, MAX_ACTION_RESULTS, NOTE_NOT_SENT_WAITS, StoredStorySettings, StoryActionCachedResult,
    StoryNoteRecord, StoryNoteState, action_status_as_str, parse_action_status,
};
use super::super::model::{
    MAX_STORY_AGENT_CHARS, MAX_STORY_DETAIL_CHARS, MAX_STORY_FOLDER_CHARS, MAX_STORY_PANEL_CHARS,
    MAX_STORY_SESSION_ID_CHARS, MAX_STORY_TITLE_CHARS, MAX_STORY_WORDS_CHARS, Story, StoryState, StoryStoreError,
    cut_chars, first_line, new_story_id,
};
use super::queries::{
    attach_notes_for_story, decode_note_row, decode_story_row, load_story_pieces, load_story_prs, load_story_sessions,
};
use super::{StoryStore, evict_excess};

/// Input fields for promoting a loose agent panel into a story (`make_from_panel`).
#[derive(Clone, Debug)]
pub struct PanelStorySeed<'a> {
    pub panel: &'a str,
    pub title: &'a str,
    pub words: &'a str,
    pub agent: &'a str,
    pub session_id: &'a str,
    pub folder: &'a str,
    pub now_ms: i64,
}

impl StoryStore {
    /// Creates a new story from a `start` action before opening its panel.
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite or JSON encoding failure.
    pub fn create_story_from_action(
        &mut self,
        words_raw: &str,
        folder_raw: &str,
        settings: &StoredStorySettings,
        now_ms: i64,
    ) -> Result<String, StoryStoreError> {
        let story_id = new_story_id();
        let (words, words_cut) = cut_chars(words_raw.trim(), MAX_STORY_WORDS_CHARS);
        let title = cut_chars(first_line(&words), MAX_STORY_TITLE_CHARS).0;
        let folder = cut_chars(folder_raw.trim(), MAX_STORY_FOLDER_CHARS).0;
        let settings_json = encode_settings(settings)?;

        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO stories (
                 id, title, words, newest_words, words_cut, newest_words_cut,
                 slug, folder, state, next, waits, plan, created_ms, updated_ms, finished_ms, settings
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, NULL, NULL, '[]', ?9, ?9, NULL, ?10)",
            params![
                story_id,
                title,
                words,
                words,
                i64::from(words_cut),
                i64::from(words_cut),
                folder,
                StoryState::None.as_str(),
                now_ms,
                settings_json,
            ],
        )?;
        let _ = evict_excess(&tx, self.max_stories)?;
        tx.commit()?;
        self.write_count = self.write_count.saturating_add(1);
        tracing::debug!(story_id = %story_id, "created story from action");
        Ok(story_id)
    }

    /// Creates a story from a loose agent panel (`make_from_panel`).
    ///
    /// Returns `Ok(None)` if `seed.panel` already has a live session or a note in any state on any
    /// story: a story action opened that panel, and the snapshot shows it as an agent of that story.
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite failure.
    pub fn create_story_from_panel(&mut self, seed: &PanelStorySeed<'_>) -> Result<Option<String>, StoryStoreError> {
        let panel = cut_chars(seed.panel.trim(), MAX_STORY_PANEL_CHARS).0;
        if panel.is_empty() {
            return Ok(None);
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let already_claimed: i64 = tx.query_row(
            "SELECT
                 (SELECT COUNT(*) FROM story_sessions WHERE panel = ?1 AND ended_ms IS NULL)
               + (SELECT COUNT(*) FROM story_notes WHERE panel = ?1)",
            params![panel],
            |row| row.get(0),
        )?;
        if already_claimed > 0 {
            tx.commit()?;
            return Ok(None);
        }

        let story_id = new_story_id();
        let (words, words_cut) = cut_chars(seed.words.trim(), MAX_STORY_WORDS_CHARS);
        let title_trimmed = seed.title.trim();
        let title = if title_trimmed.is_empty() {
            cut_chars(first_line(&words), MAX_STORY_TITLE_CHARS).0
        } else {
            cut_chars(title_trimmed, MAX_STORY_TITLE_CHARS).0
        };
        let folder = cut_chars(seed.folder.trim(), MAX_STORY_FOLDER_CHARS).0;
        let agent = cut_chars(seed.agent.trim(), MAX_STORY_AGENT_CHARS).0;
        let session_id = cut_chars(seed.session_id.trim(), MAX_STORY_SESSION_ID_CHARS).0;
        let now_ms = seed.now_ms;

        tx.execute(
            "INSERT INTO stories (
                 id, title, words, newest_words, words_cut, newest_words_cut,
                 slug, folder, state, next, waits, plan, created_ms, updated_ms, finished_ms, settings
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, NULL, NULL, '[]', ?9, ?9, NULL, NULL)",
            params![
                story_id,
                title,
                words,
                words,
                i64::from(words_cut),
                i64::from(words_cut),
                folder,
                StoryState::None.as_str(),
                now_ms,
            ],
        )?;
        if !session_id.is_empty() && !agent.is_empty() {
            tx.execute(
                "INSERT INTO story_sessions (story_id, agent, session_id, panel, first_ms, last_ms, ended_ms, lane_slug)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, NULL, NULL)",
                params![story_id, agent, session_id, panel, now_ms],
            )?;
        }
        let _ = evict_excess(&tx, self.max_stories)?;
        tx.commit()?;
        self.write_count = self.write_count.saturating_add(1);
        tracing::debug!(story_id = %story_id, "created story from loose panel");
        Ok(Some(story_id))
    }

    /// Updates `stories.settings` for an existing story. Returns `false` if `story_id` does not exist.
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite or JSON encoding failure.
    pub fn update_story_settings(
        &mut self,
        story_id: &str,
        settings: &StoredStorySettings,
        now_ms: i64,
    ) -> Result<bool, StoryStoreError> {
        let settings_json = encode_settings(settings)?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE stories SET settings = ?2, updated_ms = MAX(updated_ms, ?3) WHERE id = ?1",
            params![story_id, settings_json, now_ms],
        )?;
        tx.commit()?;
        if changed > 0 {
            self.write_count = self.write_count.saturating_add(1);
            tracing::debug!(story_id = %story_id, "updated story settings");
        }
        Ok(changed > 0)
    }

    /// Persists the latest `hand_over` user words in `stories.newest_words` and `newest_words_cut`
    /// when a hand-over action is accepted, so the words remain even after note text clears on
    /// `SENT` or `NOT_SENT`.
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite failure.
    pub fn update_story_newest_words(
        &mut self,
        story_id: &str,
        words_raw: &str,
        now_ms: i64,
    ) -> Result<bool, StoryStoreError> {
        let (newest_words, newest_words_cut) = cut_chars(words_raw.trim(), MAX_STORY_WORDS_CHARS);
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE stories
             SET newest_words = ?2,
                 newest_words_cut = ?3,
                 updated_ms = MAX(updated_ms, ?4)
             WHERE id = ?1",
            params![story_id, newest_words, i64::from(newest_words_cut), now_ms],
        )?;
        tx.commit()?;
        if changed > 0 {
            self.write_count = self.write_count.saturating_add(1);
        }
        Ok(changed > 0)
    }

    /// Marks an existing story as waiting with `reason` (for example after panel open failure).
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite failure.
    pub fn set_story_waits(&mut self, story_id: &str, reason: &str, now_ms: i64) -> Result<bool, StoryStoreError> {
        let waits = cut_chars(reason.trim(), MAX_STORY_DETAIL_CHARS).0;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE stories
             SET state = ?2, waits = ?3, updated_ms = MAX(updated_ms, ?4), finished_ms = NULL
             WHERE id = ?1",
            params![story_id, StoryState::Waits.as_str(), waits, now_ms],
        )?;
        tx.commit()?;
        if changed > 0 {
            self.write_count = self.write_count.saturating_add(1);
        }
        Ok(changed > 0)
    }

    /// Loads one story by `story_id` with its sessions, pull requests, pieces, settings, and notes.
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite or decode failure.
    pub fn load_story(&self, story_id: &str) -> Result<Option<Story>, StoryStoreError> {
        let Some(mut story) = self
            .conn
            .query_row(
                "SELECT id, title, words, newest_words, words_cut, newest_words_cut,
                        slug, folder, state, next, waits, plan, created_ms, updated_ms, finished_ms, settings
                 FROM stories
                 WHERE id = ?1",
                params![story_id],
                |row| Ok(decode_story_row(row)),
            )
            .optional()?
            .transpose()?
        else {
            return Ok(None);
        };
        let (sessions, tokens) = load_story_sessions(&self.conn, story_id)?;
        story.sessions = sessions;
        story.tokens = tokens;
        story.pull_requests = load_story_prs(&self.conn, story_id)?;
        story.pieces = load_story_pieces(&self.conn, story_id)?;
        story.notes = attach_notes_for_story(&self.conn, story_id)?;
        Ok(Some(story))
    }

    /// Persists a queued initial note for `record.panel` so it survives a home restart.
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite failure.
    pub fn queue_story_note(&mut self, record: &StoryNoteRecord) -> Result<(), StoryStoreError> {
        let panel = cut_chars(record.panel.trim(), MAX_STORY_PANEL_CHARS).0;
        let agent = cut_chars(record.agent.trim(), MAX_STORY_AGENT_CHARS).0;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO story_notes (panel, story_id, agent, state, note_text, queued_ms, updated_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(panel) DO UPDATE SET
                 story_id = excluded.story_id,
                 agent = excluded.agent,
                 state = excluded.state,
                 note_text = excluded.note_text,
                 queued_ms = excluded.queued_ms,
                 updated_ms = excluded.updated_ms",
            params![
                panel,
                record.story_id,
                agent,
                record.state.as_str(),
                record.note_text,
                record.queued_ms,
                record.updated_ms,
            ],
        )?;
        tx.commit()?;
        self.write_count = self.write_count.saturating_add(1);
        Ok(())
    }

    /// Atomically transitions a `waiting` note for `panel` to `sent` and clears `note_text`.
    ///
    /// Called BEFORE Enter is written to the PTY so a note can never be sent twice even
    /// across a crash or restart. Returns `true` only when the row transitioned from `waiting`.
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite failure.
    pub fn mark_note_sent(&mut self, panel: &str, now_ms: i64) -> Result<bool, StoryStoreError> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE story_notes
             SET state = ?2, note_text = '', updated_ms = ?3
             WHERE panel = ?1 AND state = 'waiting'",
            params![panel, StoryNoteState::Sent.as_str(), now_ms],
        )?;
        tx.commit()?;
        if changed > 0 {
            self.write_count = self.write_count.saturating_add(1);
        }
        Ok(changed > 0)
    }

    /// Transitions a `waiting` note for `panel` to `not_sent`, clears `note_text`, and sets
    /// the owning story's `waits` to [`NOTE_NOT_SENT_WAITS`].
    ///
    /// A `sent` note changes as well: the store gets `sent` before Enter goes out, so the
    /// publisher takes it back when Enter did not go out. A note that is `not_sent` stays so.
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite failure.
    pub fn mark_note_not_sent(&mut self, panel: &str, now_ms: i64) -> Result<bool, StoryStoreError> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let story_id: Option<String> = tx
            .query_row(
                "SELECT story_id FROM story_notes WHERE panel = ?1 AND state IN ('waiting', 'sent')",
                params![panel],
                |row| row.get(0),
            )
            .optional()?;
        let Some(story_id) = story_id else {
            tx.commit()?;
            return Ok(false);
        };
        tx.execute(
            "UPDATE story_notes
             SET state = ?2, note_text = '', updated_ms = ?3
             WHERE panel = ?1 AND state IN ('waiting', 'sent')",
            params![panel, StoryNoteState::NotSent.as_str(), now_ms],
        )?;
        tx.execute(
            "UPDATE stories
             SET state = CASE WHEN state = 'done' THEN state ELSE ?2 END,
                 waits = ?3,
                 updated_ms = MAX(updated_ms, ?4)
             WHERE id = ?1",
            params![story_id, StoryState::Waits.as_str(), NOTE_NOT_SENT_WAITS, now_ms],
        )?;
        tx.commit()?;
        self.write_count = self.write_count.saturating_add(1);
        Ok(true)
    }

    /// Loads all `waiting` notes persisted in `story_notes` (used on startup after a restart).
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite or decode failure.
    pub fn load_waiting_notes(&self) -> Result<Vec<StoryNoteRecord>, StoryStoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT panel, story_id, agent, state, note_text, queued_ms, updated_ms
             FROM story_notes
             WHERE state = 'waiting'
             ORDER BY queued_ms ASC, panel ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(decode_note_row(row)?);
        }
        Ok(out)
    }

    /// Persists one completed `action_id` result and enforces the 1-day TTL and 256-row cap.
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite failure.
    pub fn record_action_result(
        &mut self,
        result: &StoryActionCachedResult,
        now_ms: i64,
    ) -> Result<(), StoryStoreError> {
        let cutoff = now_ms.saturating_sub(ACTION_RESULT_TTL_MS);
        let cap = i64::try_from(MAX_ACTION_RESULTS).unwrap_or(256);
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO story_action_results (action_id, status, story_id, panel_id, created_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(action_id) DO UPDATE SET
                 status = excluded.status,
                 story_id = excluded.story_id,
                 panel_id = excluded.panel_id,
                 created_ms = excluded.created_ms",
            params![
                result.action_id.as_slice(),
                action_status_as_str(result.status),
                result.story_id,
                result.panel_id,
                result.created_ms,
            ],
        )?;
        tx.execute(
            "DELETE FROM story_action_results WHERE created_ms <= ?1",
            params![cutoff],
        )?;
        tx.execute(
            "DELETE FROM story_action_results
             WHERE action_id IN (
                 SELECT action_id FROM story_action_results
                 ORDER BY created_ms DESC, action_id DESC
                 LIMIT -1 OFFSET ?1
             )",
            params![cap],
        )?;
        tx.commit()?;
        self.write_count = self.write_count.saturating_add(1);
        Ok(())
    }

    /// Loads non-expired persisted action results (up to 256) to seed in-memory deduplication.
    ///
    /// # Errors
    /// Returns [`StoryStoreError`] on SQLite or decode failure.
    pub fn load_action_results(&self, now_ms: i64) -> Result<Vec<StoryActionCachedResult>, StoryStoreError> {
        let cutoff = now_ms.saturating_sub(ACTION_RESULT_TTL_MS);
        let cap = i64::try_from(MAX_ACTION_RESULTS).unwrap_or(256);
        let mut stmt = self.conn.prepare(
            "SELECT action_id, status, story_id, panel_id, created_ms
             FROM story_action_results
             WHERE created_ms > ?1
             ORDER BY created_ms ASC, action_id ASC
             LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![cutoff, cap])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let blob: Vec<u8> = row.get(0)?;
            let action_id: [u8; 16] = blob
                .try_into()
                .map_err(|_| StoryStoreError::Damaged("invalid action_id length"))?;
            let status_raw: String = row.get(1)?;
            let status =
                parse_action_status(&status_raw).ok_or(StoryStoreError::Damaged("invalid story action status"))?;
            out.push(StoryActionCachedResult {
                action_id,
                status,
                story_id: row.get(2)?,
                panel_id: row.get(3)?,
                created_ms: row.get(4)?,
            });
        }
        Ok(out)
    }
}

fn encode_settings(settings: &StoredStorySettings) -> Result<String, StoryStoreError> {
    serde_json::to_string(settings).map_err(|_| StoryStoreError::Damaged("failed to encode story settings"))
}
