//! Fixed-query SQLite loaders and row decoders for `stories.sqlite`.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension as _, Row, params};

use crate::agent_work::TokenTotals;

use super::super::actions::{StoredStorySettings, StoryNoteRecord, StoryNoteState};
use super::super::model::{
    MediaPresence, Story, StoryPiece, StoryPieceKind, StoryPullRequest, StoryPullRequestState, StorySession, StoryShow,
    StoryShowKind, StoryState, StoryStep, StoryStoreError, StoryTokens, parse_pull_request_source,
};
use super::super::pieces::{
    ExistingStoryPr, SessionStorySpan, SessionTokenState, StepStartRecord, session_row_tokens,
    story_tokens_from_sessions,
};

/// One `story_sessions` row together with its persisted token tracking state.
#[derive(Clone, Debug)]
pub(super) struct SessionRowWithTokens {
    pub(super) story_id: String,
    pub(super) panel: String,
    pub(super) first_ms: i64,
    pub(super) last_ms: i64,
    pub(super) ended_ms: Option<i64>,
    pub(super) tokens: SessionTokenState,
}

pub(super) fn token_u64_to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub(super) fn token_i64_to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

pub(super) fn decode_opt_tokens(
    input: Option<i64>,
    cache_write: Option<i64>,
    cache_read: Option<i64>,
    output: Option<i64>,
) -> Option<TokenTotals> {
    Some(TokenTotals {
        input: token_i64_to_u64(input?),
        cache_write: token_i64_to_u64(cache_write?),
        cache_read: token_i64_to_u64(cache_read?),
        output: token_i64_to_u64(output?),
    })
}

pub(super) fn decode_story_row(row: &Row<'_>) -> Result<Story, StoryStoreError> {
    let state_raw: String = row.get(8)?;
    let state = StoryState::parse(&state_raw).ok_or(StoryStoreError::Damaged("invalid story state"))?;
    let plan_raw: String = row.get(11)?;
    let plan: Vec<StoryStep> =
        serde_json::from_str(&plan_raw).map_err(|_| StoryStoreError::Damaged("invalid story plan json"))?;
    let settings_raw: Option<String> = row.get(15)?;
    let settings = match settings_raw {
        Some(raw) => Some(
            serde_json::from_str::<StoredStorySettings>(&raw)
                .map_err(|_| StoryStoreError::Damaged("invalid story settings json"))?,
        ),
        None => None,
    };
    Ok(Story {
        id: row.get(0)?,
        title: row.get(1)?,
        words: row.get(2)?,
        newest_words: row.get(3)?,
        words_cut: row.get::<_, i64>(4)? != 0,
        newest_words_cut: row.get::<_, i64>(5)? != 0,
        slug: row.get(6)?,
        folder: row.get(7)?,
        state,
        next: row.get(9)?,
        waits: row.get(10)?,
        plan,
        created_ms: row.get(12)?,
        updated_ms: row.get(13)?,
        finished_ms: row.get(14)?,
        sessions: Vec::new(),
        pull_requests: Vec::new(),
        pieces: Vec::new(),
        shows: Vec::new(),
        tokens: None,
        settings,
        notes: Vec::new(),
    })
}

pub(super) fn decode_note_row(row: &Row<'_>) -> Result<StoryNoteRecord, StoryStoreError> {
    let state_raw: String = row.get(3)?;
    let state = StoryNoteState::parse(&state_raw).ok_or(StoryStoreError::Damaged("invalid story note state"))?;
    Ok(StoryNoteRecord {
        panel: row.get(0)?,
        story_id: row.get(1)?,
        agent: row.get(2)?,
        state,
        note_text: row.get(4)?,
        queued_ms: row.get(5)?,
        updated_ms: row.get(6)?,
    })
}

pub(super) fn decode_pr_row(row: &Row<'_>) -> Result<StoryPullRequest, StoryStoreError> {
    let source_raw: String = row.get(3)?;
    let source =
        parse_pull_request_source(&source_raw).ok_or(StoryStoreError::Damaged("invalid pull request source"))?;
    let state_raw: String = row.get(8)?;
    let state =
        StoryPullRequestState::parse(&state_raw).ok_or(StoryStoreError::Damaged("invalid pull request state"))?;
    let has_film_raw: String = row.get(12)?;
    let has_film =
        MediaPresence::parse(&has_film_raw).ok_or(StoryStoreError::Damaged("invalid pull request film presence"))?;
    let has_picture_raw: String = row.get(13)?;
    let has_picture = MediaPresence::parse(&has_picture_raw)
        .ok_or(StoryStoreError::Damaged("invalid pull request picture presence"))?;
    let number = token_i64_to_u64(row.get(2)?);
    Ok(StoryPullRequest {
        story_id: row.get(0)?,
        repository: row.get(1)?,
        number,
        source,
        step_key: row.get(4)?,
        first_ms: row.get(5)?,
        title: row.get(6)?,
        branch: row.get(7)?,
        state,
        created_ms: row.get(9)?,
        updated_ms: row.get(10)?,
        finished_ms: row.get(11)?,
        has_film,
        has_picture,
    })
}

pub(super) fn decode_piece_row(row: &Row<'_>) -> Result<StoryPiece, StoryStoreError> {
    let kind_raw: String = row.get(2)?;
    let kind = StoryPieceKind::parse(&kind_raw).ok_or(StoryStoreError::Damaged("invalid story piece kind"))?;
    let tokens_known = row.get::<_, i64>(13)? != 0;
    let tokens = tokens_known.then(|| TokenTotals {
        input: token_i64_to_u64(row.get(9).unwrap_or(0)),
        cache_write: token_i64_to_u64(row.get(10).unwrap_or(0)),
        cache_read: token_i64_to_u64(row.get(11).unwrap_or(0)),
        output: token_i64_to_u64(row.get(12).unwrap_or(0)),
    });
    let number = row.get::<_, Option<i64>>(5)?.map(token_i64_to_u64);
    Ok(StoryPiece {
        id: row.get(0)?,
        story_id: row.get(1)?,
        kind,
        step_key: row.get(3)?,
        repository: row.get(4)?,
        number,
        show_key: row.get(6)?,
        title: row.get(7)?,
        finished_ms: row.get(8)?,
        tokens,
        position: row.get(14)?,
    })
}

pub(super) fn decode_show_row(row: &Row<'_>) -> Result<StoryShow, StoryStoreError> {
    let kind_raw: String = row.get(3)?;
    let kind = StoryShowKind::parse(&kind_raw).ok_or(StoryStoreError::Damaged("invalid story show kind"))?;
    let number = row.get::<_, Option<i64>>(8)?.map(token_i64_to_u64);
    Ok(StoryShow {
        story_id: row.get(0)?,
        show_key: row.get(1)?,
        title: row.get(2)?,
        kind,
        value: row.get(4)?,
        sentence: row.get(5)?,
        step_key: row.get(6)?,
        repository: row.get(7)?,
        number,
        session_id: row.get(9)?,
        folder: row.get(10)?,
        shown_ms: row.get(11)?,
    })
}

pub(super) fn decode_session_token_state(row: &Row<'_>, offset: usize) -> rusqlite::Result<SessionTokenState> {
    let base = decode_opt_tokens(
        row.get(offset)?,
        row.get(offset + 1)?,
        row.get(offset + 2)?,
        row.get(offset + 3)?,
    );
    let newest = decode_opt_tokens(
        row.get(offset + 4)?,
        row.get(offset + 5)?,
        row.get(offset + 6)?,
        row.get(offset + 7)?,
    );
    let sum = TokenTotals {
        input: token_i64_to_u64(row.get(offset + 8)?),
        cache_write: token_i64_to_u64(row.get(offset + 9)?),
        cache_read: token_i64_to_u64(row.get(offset + 10)?),
        output: token_i64_to_u64(row.get(offset + 11)?),
    };
    let complete = row.get::<_, i64>(offset + 12)? != 0;
    Ok(SessionTokenState {
        base,
        newest,
        sum,
        complete,
    })
}

/// Loads up to `limit` newest stories with their sessions, pull requests,
/// finished pieces, notes, settings, and computed tokens using a fixed set of 6 SQLite queries.
pub(super) fn load_recent_stories(
    conn: &Connection,
    limit: usize,
    query_count: Option<&mut usize>,
) -> Result<Vec<Story>, StoryStoreError> {
    let mut executed = 0_usize;
    let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut stmt = conn.prepare(
        "SELECT id, title, words, newest_words, words_cut, newest_words_cut,
                slug, folder, state, next, waits, plan, created_ms, updated_ms, finished_ms, settings
         FROM stories
         ORDER BY updated_ms DESC, created_ms DESC, id ASC
         LIMIT ?1",
    )?;
    executed += 1;
    let mut rows = stmt.query(params![limit_i64])?;
    let mut stories = Vec::new();
    while let Some(row) = rows.next()? {
        stories.push(decode_story_row(row)?);
    }
    if stories.is_empty() {
        if let Some(out) = query_count {
            *out = executed;
        }
        return Ok(stories);
    }

    let index_by_id: HashMap<String, usize> = stories.iter().enumerate().map(|(idx, s)| (s.id.clone(), idx)).collect();
    executed += attach_recent_sessions(conn, limit_i64, &index_by_id, &mut stories)?;
    executed += attach_recent_prs(conn, limit_i64, &index_by_id, &mut stories)?;
    executed += attach_recent_pieces(conn, limit_i64, &index_by_id, &mut stories)?;
    executed += attach_recent_notes(conn, limit_i64, &index_by_id, &mut stories)?;
    executed += attach_recent_shows(conn, limit_i64, &index_by_id, &mut stories)?;

    if let Some(out) = query_count {
        *out = executed;
    }
    Ok(stories)
}

fn attach_recent_sessions(
    conn: &Connection,
    limit_i64: i64,
    index_by_id: &HashMap<String, usize>,
    stories: &mut [Story],
) -> Result<usize, StoryStoreError> {
    let mut session_tokens: Vec<Vec<SessionTokenState>> = vec![Vec::new(); stories.len()];
    let mut stmt = conn.prepare(
        "SELECT story_id, agent, session_id, panel, first_ms, last_ms, ended_ms,
                base_input, base_cache_write, base_cache_read, base_output,
                newest_input, newest_cache_write, newest_cache_read, newest_output,
                sum_input, sum_cache_write, sum_cache_read, sum_output, tokens_complete, lane_slug
         FROM story_sessions
         WHERE story_id IN (
             SELECT id FROM stories
             ORDER BY updated_ms DESC, created_ms DESC, id ASC
             LIMIT ?1
         )
         ORDER BY first_ms ASC, last_ms ASC, session_id ASC",
    )?;
    let mut rows = stmt.query(params![limit_i64])?;
    while let Some(row) = rows.next()? {
        let story_id: String = row.get(0)?;
        let Some(&idx) = index_by_id.get(&story_id) else {
            continue;
        };
        let tokens = decode_session_token_state(row, 7)?;
        let row_tokens = session_row_tokens(&tokens).map(|totals| StoryTokens {
            totals,
            complete: tokens.complete,
        });
        session_tokens[idx].push(tokens);
        stories[idx].sessions.push(StorySession {
            story_id,
            agent: row.get(1)?,
            session_id: row.get(2)?,
            panel: row.get(3)?,
            first_ms: row.get(4)?,
            last_ms: row.get(5)?,
            ended_ms: row.get(6)?,
            tokens: row_tokens,
            lane_slug: row.get(20)?,
        });
    }
    for (idx, token_rows) in session_tokens.iter().enumerate() {
        stories[idx].tokens = story_tokens_from_sessions(token_rows);
    }
    Ok(1)
}

fn attach_recent_prs(
    conn: &Connection,
    limit_i64: i64,
    index_by_id: &HashMap<String, usize>,
    stories: &mut [Story],
) -> Result<usize, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT story_id, repository, number, source, step_key, first_ms,
                title, branch, state, created_ms, updated_ms, finished_ms, has_film, has_picture
         FROM story_prs
         WHERE story_id IN (
             SELECT id FROM stories
             ORDER BY updated_ms DESC, created_ms DESC, id ASC
             LIMIT ?1
         )
         ORDER BY COALESCE(first_ms, 0) ASC, repository COLLATE NOCASE ASC, number ASC",
    )?;
    let mut rows = stmt.query(params![limit_i64])?;
    while let Some(row) = rows.next()? {
        let pr = decode_pr_row(row)?;
        if let Some(&idx) = index_by_id.get(&pr.story_id) {
            stories[idx].pull_requests.push(pr);
        }
    }
    Ok(1)
}

fn attach_recent_pieces(
    conn: &Connection,
    limit_i64: i64,
    index_by_id: &HashMap<String, usize>,
    stories: &mut [Story],
) -> Result<usize, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, story_id, kind, step_key, repository, number, show_key, title, finished_ms,
                tokens_input, tokens_cache_write, tokens_cache_read, tokens_output,
                tokens_known, position
         FROM story_pieces
         WHERE story_id IN (
             SELECT id FROM stories
             ORDER BY updated_ms DESC, created_ms DESC, id ASC
             LIMIT ?1
         )
         ORDER BY finished_ms ASC, position ASC, id ASC",
    )?;
    let mut rows = stmt.query(params![limit_i64])?;
    while let Some(row) = rows.next()? {
        let piece = decode_piece_row(row)?;
        if let Some(&idx) = index_by_id.get(&piece.story_id) {
            stories[idx].pieces.push(piece);
        }
    }
    Ok(1)
}

fn attach_recent_notes(
    conn: &Connection,
    limit_i64: i64,
    index_by_id: &HashMap<String, usize>,
    stories: &mut [Story],
) -> Result<usize, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT panel, story_id, agent, state, note_text, queued_ms, updated_ms
         FROM story_notes
         WHERE story_id IN (
             SELECT id FROM stories
             ORDER BY updated_ms DESC, created_ms DESC, id ASC
             LIMIT ?1
         )
         ORDER BY queued_ms ASC, panel ASC",
    )?;
    let mut rows = stmt.query(params![limit_i64])?;
    while let Some(row) = rows.next()? {
        let note = decode_note_row(row)?;
        if let Some(&idx) = index_by_id.get(&note.story_id) {
            stories[idx].notes.push(note);
        }
    }
    Ok(1)
}

fn attach_recent_shows(
    conn: &Connection,
    limit_i64: i64,
    index_by_id: &HashMap<String, usize>,
    stories: &mut [Story],
) -> Result<usize, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT story_id, show_key, title, kind, value, sentence, step_key,
                repository, number, session_id, folder, shown_ms
         FROM story_shows
         WHERE story_id IN (
             SELECT id FROM stories
             ORDER BY updated_ms DESC, created_ms DESC, id ASC
             LIMIT ?1
         )
         ORDER BY shown_ms ASC, show_key ASC",
    )?;
    let mut rows = stmt.query(params![limit_i64])?;
    while let Some(row) = rows.next()? {
        let show = decode_show_row(row)?;
        if let Some(&idx) = index_by_id.get(&show.story_id) {
            stories[idx].shows.push(show);
        }
    }
    Ok(1)
}

pub(super) fn attach_notes_for_story(
    conn: &Connection,
    story_id: &str,
) -> Result<Vec<StoryNoteRecord>, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT panel, story_id, agent, state, note_text, queued_ms, updated_ms
         FROM story_notes
         WHERE story_id = ?1
         ORDER BY queued_ms ASC, panel ASC",
    )?;
    let mut rows = stmt.query(params![story_id])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(decode_note_row(row)?);
    }
    Ok(out)
}

pub(super) fn load_story_sessions(
    conn: &Connection,
    story_id: &str,
) -> Result<(Vec<StorySession>, Option<StoryTokens>), StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT story_id, agent, session_id, panel, first_ms, last_ms, ended_ms,
                base_input, base_cache_write, base_cache_read, base_output,
                newest_input, newest_cache_write, newest_cache_read, newest_output,
                sum_input, sum_cache_write, sum_cache_read, sum_output, tokens_complete, lane_slug
         FROM story_sessions
         WHERE story_id = ?1
         ORDER BY first_ms ASC, last_ms ASC, session_id ASC",
    )?;
    let mut rows = stmt.query(params![story_id])?;
    let mut sessions = Vec::new();
    let mut token_states = Vec::new();
    while let Some(row) = rows.next()? {
        let tokens = decode_session_token_state(row, 7)?;
        let row_tokens = session_row_tokens(&tokens).map(|totals| StoryTokens {
            totals,
            complete: tokens.complete,
        });
        token_states.push(tokens);
        sessions.push(StorySession {
            story_id: row.get(0)?,
            agent: row.get(1)?,
            session_id: row.get(2)?,
            panel: row.get(3)?,
            first_ms: row.get(4)?,
            last_ms: row.get(5)?,
            ended_ms: row.get(6)?,
            tokens: row_tokens,
            lane_slug: row.get(20)?,
        });
    }
    Ok((sessions, story_tokens_from_sessions(&token_states)))
}

/// Loads stories associated with `panel` (through `story_sessions` or `story_notes`)
/// for [`crate::stories::decide_story`].
pub(super) fn load_panel_stories(conn: &Connection, panel: &str) -> Result<Vec<Story>, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT st.id, st.title, st.words, st.newest_words, st.words_cut, st.newest_words_cut,
                st.slug, st.folder, st.state, st.next, st.waits, st.plan,
                st.created_ms, st.updated_ms, st.finished_ms, st.settings
         FROM stories st
         WHERE st.id IN (
             SELECT story_id FROM story_sessions WHERE panel = ?1
             UNION
             SELECT story_id FROM story_notes WHERE panel = ?1
         )
         ORDER BY st.updated_ms DESC, st.created_ms DESC, st.id ASC",
    )?;
    let mut rows = stmt.query(params![panel])?;
    let mut stories = Vec::new();
    while let Some(row) = rows.next()? {
        stories.push(decode_story_row(row)?);
    }
    if stories.is_empty() {
        return Ok(stories);
    }

    let index_by_id: HashMap<String, usize> = stories.iter().enumerate().map(|(idx, s)| (s.id.clone(), idx)).collect();
    let mut sess_stmt = conn.prepare(
        "SELECT story_id, agent, session_id, panel, first_ms, last_ms, ended_ms, lane_slug
         FROM story_sessions
         WHERE story_id IN (
             SELECT story_id FROM story_sessions WHERE panel = ?1
             UNION
             SELECT story_id FROM story_notes WHERE panel = ?1
         )
         ORDER BY first_ms ASC, last_ms ASC, session_id ASC",
    )?;
    let mut sess_rows = sess_stmt.query(params![panel])?;
    while let Some(row) = sess_rows.next()? {
        let story_id: String = row.get(0)?;
        if let Some(&idx) = index_by_id.get(&story_id) {
            stories[idx].sessions.push(StorySession {
                story_id,
                agent: row.get(1)?,
                session_id: row.get(2)?,
                panel: row.get(3)?,
                first_ms: row.get(4)?,
                last_ms: row.get(5)?,
                ended_ms: row.get(6)?,
                tokens: None,
                lane_slug: row.get(7)?,
            });
        }
    }
    let mut note_stmt = conn.prepare(
        "SELECT panel, story_id, agent, state, note_text, queued_ms, updated_ms
         FROM story_notes
         WHERE story_id IN (
             SELECT story_id FROM story_sessions WHERE panel = ?1
             UNION
             SELECT story_id FROM story_notes WHERE panel = ?1
         )
         ORDER BY queued_ms ASC, panel ASC",
    )?;
    let mut note_rows = note_stmt.query(params![panel])?;
    while let Some(row) = note_rows.next()? {
        let note = decode_note_row(row)?;
        if let Some(&idx) = index_by_id.get(&note.story_id) {
            stories[idx].notes.push(note);
        }
    }
    Ok(stories)
}

pub(super) fn load_session_rows_with_tokens(
    conn: &Connection,
    agent: &str,
    session_id: &str,
) -> Result<Vec<SessionRowWithTokens>, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT story_id, panel, first_ms, last_ms, ended_ms,
                base_input, base_cache_write, base_cache_read, base_output,
                newest_input, newest_cache_write, newest_cache_read, newest_output,
                sum_input, sum_cache_write, sum_cache_read, sum_output, tokens_complete
         FROM story_sessions
         WHERE agent = ?1 AND session_id = ?2
         ORDER BY first_ms ASC, story_id ASC",
    )?;
    let mut rows = stmt.query(params![agent, session_id])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(SessionRowWithTokens {
            story_id: row.get(0)?,
            panel: row.get(1)?,
            first_ms: row.get(2)?,
            last_ms: row.get(3)?,
            ended_ms: row.get(4)?,
            tokens: decode_session_token_state(row, 5)?,
        });
    }
    Ok(out)
}

pub(super) fn session_spans_for(rows: &[SessionRowWithTokens], panel: &str) -> Vec<SessionStorySpan> {
    let matching_panel: Vec<SessionStorySpan> = rows
        .iter()
        .filter(|row| row.panel == panel)
        .map(|row| SessionStorySpan {
            story_id: row.story_id.clone(),
            first_ms: row.first_ms,
            ended_ms: row.ended_ms,
        })
        .collect();
    if !matching_panel.is_empty() {
        return matching_panel;
    }
    rows.iter()
        .map(|row| SessionStorySpan {
            story_id: row.story_id.clone(),
            first_ms: row.first_ms,
            ended_ms: row.ended_ms,
        })
        .collect()
}

pub(super) fn load_story_plan(conn: &Connection, story_id: &str) -> Result<Option<Vec<StoryStep>>, StoryStoreError> {
    let raw: Option<String> = conn
        .query_row("SELECT plan FROM stories WHERE id = ?1", params![story_id], |row| {
            row.get(0)
        })
        .optional()?;
    let Some(plan_raw) = raw else {
        return Ok(None);
    };
    let plan: Vec<StoryStep> =
        serde_json::from_str(&plan_raw).map_err(|_| StoryStoreError::Damaged("invalid story plan json"))?;
    Ok(Some(plan))
}

pub(super) fn load_story_token_total(
    conn: &Connection,
    story_id: &str,
) -> Result<Option<TokenTotals>, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT base_input, base_cache_write, base_cache_read, base_output,
                newest_input, newest_cache_write, newest_cache_read, newest_output,
                sum_input, sum_cache_write, sum_cache_read, sum_output, tokens_complete
         FROM story_sessions
         WHERE story_id = ?1",
    )?;
    let mut rows = stmt.query(params![story_id])?;
    let mut states = Vec::new();
    while let Some(row) = rows.next()? {
        states.push(decode_session_token_state(row, 0)?);
    }
    Ok(story_tokens_from_sessions(&states).map(|t| t.totals))
}

pub(super) fn load_story_prs(conn: &Connection, story_id: &str) -> Result<Vec<StoryPullRequest>, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT story_id, repository, number, source, step_key, first_ms,
                title, branch, state, created_ms, updated_ms, finished_ms, has_film, has_picture
         FROM story_prs
         WHERE story_id = ?1
         ORDER BY COALESCE(first_ms, 0) ASC, repository COLLATE NOCASE ASC, number ASC",
    )?;
    let mut rows = stmt.query(params![story_id])?;
    let mut prs = Vec::new();
    while let Some(row) = rows.next()? {
        prs.push(decode_pr_row(row)?);
    }
    Ok(prs)
}

pub(super) fn load_existing_pr(
    conn: &Connection,
    repository: &str,
    number: u64,
) -> Result<Option<StoryPullRequest>, StoryStoreError> {
    let number_i64 = token_u64_to_i64(number);
    conn.query_row(
        "SELECT story_id, repository, number, source, step_key, first_ms,
                title, branch, state, created_ms, updated_ms, finished_ms, has_film, has_picture
         FROM story_prs
         WHERE repository = ?1 AND number = ?2",
        params![repository, number_i64],
        |row| Ok(decode_pr_row(row)),
    )
    .optional()?
    .transpose()
}

pub(super) fn to_existing_pr(pr: &StoryPullRequest) -> ExistingStoryPr {
    ExistingStoryPr {
        story_id: pr.story_id.clone(),
        source: pr.source,
        first_ms: pr.first_ms,
        step_key: pr.step_key.clone(),
    }
}

pub(super) fn load_story_steps(conn: &Connection, story_id: &str) -> Result<Vec<StepStartRecord>, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT step_key, started_ms, started_input, started_cache_write, started_cache_read, started_output
         FROM story_steps
         WHERE story_id = ?1
         ORDER BY step_key ASC",
    )?;
    let mut rows = stmt.query(params![story_id])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(StepStartRecord {
            step_key: row.get(0)?,
            started_ms: row.get(1)?,
            started_tokens: decode_opt_tokens(row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?),
        });
    }
    Ok(out)
}

pub(super) fn load_story_pieces(conn: &Connection, story_id: &str) -> Result<Vec<StoryPiece>, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, story_id, kind, step_key, repository, number, show_key, title, finished_ms,
                tokens_input, tokens_cache_write, tokens_cache_read, tokens_output,
                tokens_known, position
         FROM story_pieces
         WHERE story_id = ?1
         ORDER BY finished_ms ASC, position ASC, id ASC",
    )?;
    let mut rows = stmt.query(params![story_id])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(decode_piece_row(row)?);
    }
    Ok(out)
}

pub(super) fn load_story_shows(conn: &Connection, story_id: &str) -> Result<Vec<StoryShow>, StoryStoreError> {
    let mut stmt = conn.prepare(
        "SELECT story_id, show_key, title, kind, value, sentence, step_key,
                repository, number, session_id, folder, shown_ms
         FROM story_shows
         WHERE story_id = ?1
         ORDER BY shown_ms ASC, show_key ASC",
    )?;
    let mut rows = stmt.query(params![story_id])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(decode_show_row(row)?);
    }
    Ok(out)
}
