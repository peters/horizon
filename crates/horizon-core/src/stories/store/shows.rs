//! Transaction helpers for persisting `story_shows` and enforcing the
//! per-story 64-show cap.
//!
//! Logs record story identifiers and row counts only, never titles, paths,
//! addresses, or sentences.

use std::collections::{BTreeMap, HashMap};

use rusqlite::{OptionalExtension as _, Transaction, params};

use super::queries::{SessionRowWithTokens, load_story_plan, load_story_shows, token_u64_to_i64};
use super::work::WorkTxBatch;
use crate::stories::model::{MAX_STORY_SHOWS, StoryShow, StoryStep, StoryStoreError};
use crate::stories::shows::{select_evicted_story_shows, story_show_from_session_show};
use crate::stories::work::SessionWorkFacts;

struct StorySlugMeta {
    story_id: String,
    plan: Vec<StoryStep>,
    folder: String,
}

/// Applies `facts.shows` to `story_shows` for the stories of this session
/// whose recorded lane slug matches each show line's slug.
pub(super) fn apply_session_shows(
    tx: &Transaction<'_>,
    session_rows: &[SessionRowWithTokens],
    facts: &SessionWorkFacts,
    session_id: &str,
    batch: &mut WorkTxBatch,
) -> Result<(), StoryStoreError> {
    let by_slug = load_session_story_slugs(tx, session_rows)?;
    if by_slug.is_empty() {
        return Ok(());
    }

    // Fold chronologically per (story_id, show_key) so a later line with the
    // same normalized title replaces the earlier one in one idempotent write.
    let mut latest_by_key: BTreeMap<(String, String), (StoryShow, bool)> = BTreeMap::new();
    for entry in &facts.shows {
        let Some(meta) = by_slug.get(entry.line.slug.as_str()) else {
            continue;
        };
        let folder = if facts.folder.trim().is_empty() {
            meta.folder.as_str()
        } else {
            facts.folder.as_str()
        };
        let Some(show) =
            story_show_from_session_show(&meta.story_id, &meta.plan, session_id, folder, entry, facts.now_ms)
        else {
            continue;
        };
        latest_by_key.insert(
            (meta.story_id.clone(), show.show_key.clone()),
            (show, entry.shown_ms.is_some()),
        );
    }

    if latest_by_key.is_empty() {
        return Ok(());
    }

    let mut existing_by_story: HashMap<String, Vec<StoryShow>> = HashMap::new();
    for ((story_id, show_key), (mut candidate, has_explicit_time)) in latest_by_key {
        let existing_list = match existing_by_story.entry(story_id.clone()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(load_story_shows(tx, &story_id)?),
        };
        if let Some(pos) = existing_list.iter().position(|row| row.show_key == show_key) {
            let prev = &existing_list[pos];
            keep_first_context(prev, &mut candidate, has_explicit_time);
            if *prev == candidate {
                continue;
            }
            write_story_show(tx, &candidate)?;
            existing_list[pos] = candidate;
        } else {
            if cap_drops_new_show(existing_list, &candidate) {
                continue;
            }
            write_story_show(tx, &candidate)?;
            existing_list.push(candidate);
        }

        batch.db_changed = true;
        batch.reconcile_stories.insert(story_id.clone());
        batch.cap_show_stories.insert(story_id.clone());
        batch.bump_updated_stories.insert(story_id);
    }

    Ok(())
}

/// Drops the oldest `story_shows` rows above [`MAX_STORY_SHOWS`] for `story_id`.
pub(super) fn enforce_story_show_cap(tx: &Transaction<'_>, story_id: &str) -> Result<bool, StoryStoreError> {
    let shows = load_story_shows(tx, story_id)?;
    let evicted = select_evicted_story_shows(&shows, MAX_STORY_SHOWS);
    if evicted.is_empty() {
        return Ok(false);
    }
    for show_key in evicted {
        tx.execute(
            "DELETE FROM story_shows WHERE story_id = ?1 AND show_key = ?2",
            params![story_id, show_key],
        )?;
    }
    Ok(true)
}

fn load_session_story_slugs(
    tx: &Transaction<'_>,
    session_rows: &[SessionRowWithTokens],
) -> Result<HashMap<String, StorySlugMeta>, StoryStoreError> {
    // Rank live/newest rows last so they win if two rows share a slug.
    let mut ordered: Vec<&SessionRowWithTokens> = session_rows.iter().collect();
    ordered.sort_by(|a, b| {
        a.ended_ms
            .is_some()
            .cmp(&b.ended_ms.is_some())
            .reverse()
            .then_with(|| a.last_ms.cmp(&b.last_ms))
            .then_with(|| a.first_ms.cmp(&b.first_ms))
            .then_with(|| a.story_id.cmp(&b.story_id))
    });

    let mut by_slug = HashMap::new();
    for row in ordered {
        let meta: Option<(Option<String>, String)> = tx
            .query_row(
                "SELECT slug, folder FROM stories WHERE id = ?1",
                params![row.story_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((Some(slug), folder)) = meta else {
            continue;
        };
        if slug.is_empty() {
            continue;
        }
        let Some(plan) = load_story_plan(tx, &row.story_id)? else {
            continue;
        };
        by_slug.insert(
            slug,
            StorySlugMeta {
                story_id: row.story_id.clone(),
                plan,
                folder,
            },
        );
    }
    Ok(by_slug)
}

/// A line that the home reads again keeps the plan step and the folder of the
/// time when it came. A later plan has other steps under the same numbers.
fn keep_first_context(prev: &StoryShow, next: &mut StoryShow, has_explicit_time: bool) {
    let same_line = prev.title == next.title
        && prev.kind == next.kind
        && prev.value == next.value
        && prev.sentence == next.sentence
        && prev.repository == next.repository
        && prev.number == next.number
        && prev.session_id == next.session_id
        && (!has_explicit_time || prev.shown_ms == next.shown_ms);
    if !same_line {
        return;
    }
    next.shown_ms = prev.shown_ms;
    if prev.step_key.is_some() {
        next.step_key.clone_from(&prev.step_key);
    }
    if !prev.folder.is_empty() {
        next.folder.clone_from(&prev.folder);
    }
}

fn cap_drops_new_show(existing: &[StoryShow], candidate: &StoryShow) -> bool {
    if existing.len() < MAX_STORY_SHOWS {
        return false;
    }
    let mut combined = Vec::with_capacity(existing.len() + 1);
    combined.extend_from_slice(existing);
    combined.push(candidate.clone());
    select_evicted_story_shows(&combined, MAX_STORY_SHOWS)
        .iter()
        .any(|key| key == &candidate.show_key)
}

fn write_story_show(tx: &Transaction<'_>, show: &StoryShow) -> Result<(), StoryStoreError> {
    let number_i64 = show.number.map(token_u64_to_i64);
    tx.execute(
        "INSERT INTO story_shows (
             story_id, show_key, title, kind, value, sentence,
             step_key, repository, number, session_id, folder, shown_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(story_id, show_key) DO UPDATE SET
             title = excluded.title,
             kind = excluded.kind,
             value = excluded.value,
             sentence = excluded.sentence,
             step_key = excluded.step_key,
             repository = excluded.repository,
             number = excluded.number,
             session_id = excluded.session_id,
             folder = excluded.folder,
             shown_ms = excluded.shown_ms",
        params![
            show.story_id,
            show.show_key,
            show.title,
            show.kind.as_str(),
            show.value,
            show.sentence,
            show.step_key,
            show.repository,
            number_i64,
            show.session_id,
            show.folder,
            show.shown_ms,
        ],
    )?;
    Ok(())
}
