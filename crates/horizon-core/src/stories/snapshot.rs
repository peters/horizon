//! Pure mapping from stored [`Story`] rows plus in-memory [`LivePanelFacts`]
//! into wire-ready [`StorySnapshot`] values sanitized with `horizon-sync-protocol`.
//!
//! All wire bounds come directly from `horizon_sync_protocol`; no duplicate
//! constants are defined here.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use horizon_conversation::{is_deceptive_display_char, parse_try_address};
use horizon_sync_protocol::{
    Attention as ProtoAttention, MAX_LABEL_CHARS, MAX_STORY_AGENTS, MAX_STORY_HELPERS, MAX_STORY_LOOSE_AGENTS,
    MAX_STORY_PIECES, MAX_STORY_PULL_REQUESTS, MAX_STORY_ROWS, MAX_STORY_STEPS, PanelKind as ProtoPanelKind,
    PullRequestMerge, PullRequestRow, PullRequestState as ProtoPullRequestState, StoryAgent as ProtoStoryAgent,
    StoryAgentNote as ProtoStoryAgentNote, StoryHelper as ProtoStoryHelper, StoryHelperState as ProtoStoryHelperState,
    StoryLooseAgent as ProtoStoryLooseAgent, StoryPiece as ProtoStoryPiece, StoryPieceFilm as ProtoStoryPieceFilm,
    StoryPieceKind as ProtoStoryPieceKind, StoryPieceNumber as ProtoStoryPieceNumber,
    StoryPullRequest as ProtoStoryPullRequest, StoryPullRequestMatch, StoryRow, StoryState as ProtoStoryState,
    StoryStep as ProtoStoryStep, StoryStepMark as ProtoStoryStepMark, StoryTokens as ProtoStoryTokens, sanitize_label,
    sanitize_story_place, sanitize_story_pull_request_row, sanitize_story_row, validate_sync_id,
};

use crate::Config;
use crate::agent_work::{HelperState, PullRequestSource, TokenTotals};

use super::actions::{StoredStorySettings, StoryNoteRecord};
use super::feed::{FilmKeyMap, StoryPrSnapshotMeta, StorySnapshot};
use super::film_source::{StoryFilmSource, select_piece_film_source};
use super::model::{
    LiveHelperFacts, LivePanelFacts, MediaPresence, Story, StoryPiece, StoryPieceKind, StoryPullRequest,
    StoryPullRequestState, StorySession, StoryShow, StoryShowKind, StoryState, StoryStep, StoryStepMark, StoryTokens,
};
use super::shows::{decode_show_number, find_story_pr, resolve_piece_shows};
use super::work::KnownPullRequest;

type PresentByPullRequest<'a> = HashMap<(String, u64), &'a KnownPullRequest>;

/// Result of mapping recent stored stories and live panel facts into a
/// wire-ready snapshot plus home-only film and pull request indexes.
pub struct BuiltStorySnapshot {
    pub rows: Vec<StoryRow>,
    pub loose: Vec<ProtoStoryLooseAgent>,
    pub film_sources: HashMap<String, StoryFilmSource>,
    pub film_fallbacks: HashMap<String, StoryFilmSource>,
    pub story_prs: HashMap<(String, u64), StoryPrSnapshotMeta>,
}

/// Builds a wire-ready [`StorySnapshot`] from recent stored stories and
/// in-memory live panel facts.
#[must_use]
pub fn build_story_snapshot(
    stories: &[Story],
    live_panels: &[LivePanelFacts],
    known_prs: &[KnownPullRequest],
    revision: u64,
) -> StorySnapshot {
    let mut keys = FilmKeyMap::new();
    let built = build_story_snapshot_with_keys(stories, live_panels, known_prs, &mut keys);
    StorySnapshot {
        revision,
        rows: built.rows,
        loose: built.loose,
        film_sources: built.film_sources,
        film_fallbacks: built.film_fallbacks,
        story_prs: built.story_prs,
    }
}

/// Pure function mapping stored `stories` (at most [`MAX_STORY_ROWS`]) and
/// in-memory `live_panels` into sanitized `(rows, loose)`. `known_prs` is the
/// newest GitHub list: it gives the facts that the store does not keep.
#[must_use]
pub fn build_story_snapshot_content(
    stories: &[Story],
    live_panels: &[LivePanelFacts],
    known_prs: &[KnownPullRequest],
) -> (Vec<StoryRow>, Vec<ProtoStoryLooseAgent>) {
    let mut keys = FilmKeyMap::new();
    let built = build_story_snapshot_with_keys(stories, live_panels, known_prs, &mut keys);
    (built.rows, built.loose)
}

/// Maps stored `stories`, `live_panels`, and `known_prs` into wire rows and
/// home-only film and pull request maps while keeping process-local random
/// film keys stable in `film_keys`.
pub fn build_story_snapshot_with_keys(
    stories: &[Story],
    live_panels: &[LivePanelFacts],
    known_prs: &[KnownPullRequest],
    film_keys: &mut FilmKeyMap,
) -> BuiltStorySnapshot {
    let present_by_pr: PresentByPullRequest<'_> = known_prs.iter().map(|pr| (known_pull_request_key(pr), pr)).collect();
    let live_by_panel: HashMap<&str, &LivePanelFacts> = live_panels.iter().map(|lp| (lp.panel.as_str(), lp)).collect();

    let mut claimed_live_panels: HashSet<&str> = HashSet::new();
    let mut rows = Vec::with_capacity(stories.len().min(MAX_STORY_ROWS));
    let mut film_sources = HashMap::new();
    let mut film_fallbacks = HashMap::new();
    let mut active_sources = HashSet::new();
    let mut story_prs = HashMap::new();

    for story in stories.iter().take(MAX_STORY_ROWS) {
        for session in &story.sessions {
            if session.is_live() {
                claimed_live_panels.insert(session.panel.as_str());
            }
        }
        for note in &story.notes {
            if live_by_panel.contains_key(note.panel.as_str()) {
                claimed_live_panels.insert(note.panel.as_str());
            }
        }
        let mut film_index = FilmSnapshotIndex {
            film_keys,
            film_sources: &mut film_sources,
            film_fallbacks: &mut film_fallbacks,
            active_sources: &mut active_sources,
        };
        if let Some(row) = build_story_row(story, &live_by_panel, &present_by_pr, &mut film_index, &mut story_prs) {
            rows.push(row);
        }
    }
    film_keys.retain_sources(&active_sources);

    let loose = build_loose_agents(live_panels, &claimed_live_panels);
    BuiltStorySnapshot {
        rows,
        loose,
        film_sources,
        film_fallbacks,
        story_prs,
    }
}

struct FilmSnapshotIndex<'a> {
    film_keys: &'a mut FilmKeyMap,
    film_sources: &'a mut HashMap<String, StoryFilmSource>,
    film_fallbacks: &'a mut HashMap<String, StoryFilmSource>,
    active_sources: &'a mut HashSet<StoryFilmSource>,
}

fn build_story_row(
    story: &Story,
    live_by_panel: &HashMap<&str, &LivePanelFacts>,
    present_by_pr: &PresentByPullRequest<'_>,
    film_index: &mut FilmSnapshotIndex<'_>,
    story_prs: &mut HashMap<(String, u64), StoryPrSnapshotMeta>,
) -> Option<StoryRow> {
    let (pieces, step_piece_ids, pr_piece_ids) = map_pieces(story, present_by_pr, film_index);
    let prs = map_pull_requests(
        &story.pull_requests,
        &step_piece_ids,
        &pr_piece_ids,
        present_by_pr,
        story_prs,
    );
    let (agents, live_needs_you) = map_agents(&story.sessions, &story.notes, live_by_panel);

    let state = if live_needs_you {
        ProtoStoryState::NeedsYou
    } else {
        map_story_state(story.state)
    };

    let mut row = StoryRow {
        id: story.id.clone(),
        title: story.title.clone(),
        words: story.words.clone(),
        newest_words: story.newest_words.clone(),
        words_cut: story.words_cut || story.newest_words_cut,
        state: state as i32,
        next: story.next.clone().unwrap_or_default(),
        waits: story.waits.clone().unwrap_or_default(),
        created_ms: non_neg_u64(story.created_ms),
        updated_ms: non_neg_u64(story.updated_ms),
        finished_ms: story.finished_ms.map_or(0, non_neg_u64),
        steps: story.plan.iter().take(MAX_STORY_STEPS).map(map_step).collect(),
        pieces,
        prs,
        agents,
        tokens: Some(map_story_tokens(story.tokens)),
        settings: story.settings.as_ref().map(StoredStorySettings::to_proto),
        place: sanitize_story_place(&story.folder),
    };

    sanitize_story_row(&mut row).ok().map(|()| row)
}

type PieceIdMaps = (
    Vec<ProtoStoryPiece>,
    HashMap<String, String>,
    HashMap<(String, u64), String>,
);

fn map_pieces(
    story: &Story,
    present_by_pr: &PresentByPullRequest<'_>,
    film_index: &mut FilmSnapshotIndex<'_>,
) -> PieceIdMaps {
    let start = story.pieces.len().saturating_sub(MAX_STORY_PIECES);
    let kept = &story.pieces[start..];

    let mut prs_by_step: HashMap<&str, Vec<&StoryPullRequest>> = HashMap::new();
    let mut pr_by_key: HashMap<(String, u64), &StoryPullRequest> = HashMap::new();
    for pr in &story.pull_requests {
        pr_by_key.insert((pr.repository.to_ascii_lowercase(), pr.number), pr);
        if let Some(step_key) = pr.step_key.as_deref() {
            let list = prs_by_step.entry(step_key).or_default();
            if !list.iter().any(|existing| {
                existing.repository.eq_ignore_ascii_case(&pr.repository) && existing.number == pr.number
            }) && list.len() < MAX_STORY_PULL_REQUESTS
            {
                list.push(pr);
            }
        }
    }

    let piece_shows = resolve_piece_shows(kept, &story.plan, &story.pull_requests, &story.shows);

    let mut out = Vec::with_capacity(kept.len());
    let mut step_piece_ids = HashMap::new();
    let mut pr_piece_ids = HashMap::new();
    let story_complete = story.tokens.is_none_or(|t| t.complete);

    for (piece_idx, piece) in kept.iter().enumerate() {
        if validate_sync_id(&piece.id, "story_piece.id").is_err() {
            continue;
        }
        let pr_keys = piece_pr_keys(piece, &prs_by_step, &story.pull_requests);
        let pr_with_film =
            first_piece_pr_with_film(piece, &prs_by_step, &pr_by_key, &story.pull_requests, present_by_pr);
        let show = piece_shows.get(&piece_idx).copied();
        let (kind, sentence, film, number, try_address) = map_piece_presentation(show, pr_with_film, film_index);
        match piece.kind {
            StoryPieceKind::Step => {
                if let Some(step_key) = piece.step_key.as_deref() {
                    step_piece_ids.insert(step_key.to_owned(), piece.id.clone());
                }
            }
            StoryPieceKind::PullRequest => {
                if let (Some(repo), Some(num)) = (piece.repository.as_deref(), piece.number) {
                    pr_piece_ids.insert((repo.to_ascii_lowercase(), num), piece.id.clone());
                }
            }
            StoryPieceKind::Show => {
                if let Some((repo, num)) = resolved_show_piece_pr(piece, &story.pull_requests) {
                    pr_piece_ids
                        .entry((repo.to_ascii_lowercase(), num))
                        .or_insert_with(|| piece.id.clone());
                }
            }
        }
        out.push(ProtoStoryPiece {
            id: piece.id.clone(),
            title: piece.title.clone(),
            sentence,
            kind: kind as i32,
            finished_ms: non_neg_u64(piece.finished_ms),
            pr_keys,
            tokens: Some(map_optional_totals(piece.tokens, story_complete)),
            film,
            number,
            try_address,
        });
    }

    (out, step_piece_ids, pr_piece_ids)
}

fn map_piece_presentation(
    show: Option<&StoryShow>,
    pr_with_film: Option<(String, u64)>,
    film_index: &mut FilmSnapshotIndex<'_>,
) -> (
    ProtoStoryPieceKind,
    String,
    Option<ProtoStoryPieceFilm>,
    Option<ProtoStoryPieceNumber>,
    String,
) {
    let Some(show) = show else {
        let film = register_film_source(select_piece_film_source(None, pr_with_film), None, film_index);
        let kind = if film.is_some() {
            ProtoStoryPieceKind::Film
        } else {
            ProtoStoryPieceKind::Unspecified
        };
        return (kind, String::new(), film, None, String::new());
    };

    match show.kind {
        StoryShowKind::Film => {
            let show_file = (!show.folder.is_empty() && !show.value.is_empty())
                .then(|| (PathBuf::from(&show.folder), PathBuf::from(&show.value)));
            let source = select_piece_film_source(show_file, pr_with_film.clone());
            let fallback = matches!(source, Some(StoryFilmSource::ShowFile { .. }))
                .then_some(pr_with_film)
                .flatten()
                .map(|(repository, number)| StoryFilmSource::PullRequest { repository, number });
            let film = register_film_source(source, fallback, film_index);
            (
                ProtoStoryPieceKind::Film,
                show.sentence.clone(),
                film,
                None,
                String::new(),
            )
        }
        StoryShowKind::Pictures => (
            ProtoStoryPieceKind::Pictures,
            show.sentence.clone(),
            None,
            None,
            String::new(),
        ),
        StoryShowKind::Number => {
            let number = decode_show_number(&show.value).map(|num| ProtoStoryPieceNumber {
                before: num.before,
                after: num.after,
                unit: num.unit,
            });
            (
                ProtoStoryPieceKind::Number,
                show.sentence.clone(),
                None,
                number,
                String::new(),
            )
        }
        StoryShowKind::Try => {
            let try_address = parse_try_address(&show.value).unwrap_or_default();
            (ProtoStoryPieceKind::Try, show.sentence.clone(), None, None, try_address)
        }
        StoryShowKind::Question => (
            ProtoStoryPieceKind::Question,
            show.sentence.clone(),
            None,
            None,
            String::new(),
        ),
    }
}

fn register_film_source(
    source: Option<StoryFilmSource>,
    fallback: Option<StoryFilmSource>,
    film_index: &mut FilmSnapshotIndex<'_>,
) -> Option<ProtoStoryPieceFilm> {
    let source = source?;
    let key = film_index.film_keys.key_for(&source);
    film_index.active_sources.insert(source.clone());
    film_index.film_sources.insert(key.clone(), source);
    if let Some(fb) = fallback {
        film_index.film_fallbacks.insert(key.clone(), fb);
    }
    Some(ProtoStoryPieceFilm {
        key,
        has_closed: false,
        has_open: false,
    })
}

fn resolved_show_piece_pr(piece: &StoryPiece, story_prs: &[StoryPullRequest]) -> Option<(String, u64)> {
    let num = piece.number.filter(|&n| n > 0)?;
    if let Some(repo) = piece.repository.as_deref().filter(|r| !r.is_empty()) {
        return Some((repo.to_owned(), num));
    }
    find_story_pr(None, num, story_prs).map(|pr| (pr.repository.clone(), pr.number))
}

fn effective_pr_has_film(pr: &StoryPullRequest, known: Option<&KnownPullRequest>) -> MediaPresence {
    known.map_or(pr.has_film, |k| pr.has_film.merge(k.present.has_film))
}

fn first_piece_pr_with_film(
    piece: &StoryPiece,
    prs_by_step: &HashMap<&str, Vec<&StoryPullRequest>>,
    pr_by_key: &HashMap<(String, u64), &StoryPullRequest>,
    story_prs: &[StoryPullRequest],
    present_by_pr: &PresentByPullRequest<'_>,
) -> Option<(String, u64)> {
    match piece.kind {
        StoryPieceKind::Step => piece
            .step_key
            .as_deref()
            .and_then(|key| prs_by_step.get(key))
            .and_then(|prs| {
                prs.iter().find_map(|pr| {
                    let key = (pr.repository.to_ascii_lowercase(), pr.number);
                    let has_film = effective_pr_has_film(pr, present_by_pr.get(&key).copied());
                    (has_film == MediaPresence::Yes).then(|| (pr.repository.clone(), pr.number))
                })
            }),
        StoryPieceKind::PullRequest => {
            let (Some(repo), Some(num)) = (piece.repository.as_deref(), piece.number) else {
                return None;
            };
            if repo.is_empty() || num == 0 {
                return None;
            }
            let key = (repo.to_ascii_lowercase(), num);
            let pr = pr_by_key.get(&key).copied();
            let known = present_by_pr.get(&key).copied();
            let has_film = match pr {
                Some(pr) => effective_pr_has_film(pr, known),
                None => known.map_or(MediaPresence::Unknown, |k| k.present.has_film),
            };
            (has_film == MediaPresence::Yes).then(|| (repo.to_owned(), num))
        }
        StoryPieceKind::Show => {
            let (repo, num) = resolved_show_piece_pr(piece, story_prs)?;
            let key = (repo.to_ascii_lowercase(), num);
            let pr = pr_by_key.get(&key).copied();
            let known = present_by_pr.get(&key).copied();
            let has_film = match pr {
                Some(pr) => effective_pr_has_film(pr, known),
                None => known.map_or(MediaPresence::Unknown, |k| k.present.has_film),
            };
            (has_film == MediaPresence::Yes).then_some((repo, num))
        }
    }
}

fn piece_pr_keys(
    piece: &StoryPiece,
    prs_by_step: &HashMap<&str, Vec<&StoryPullRequest>>,
    story_prs: &[StoryPullRequest],
) -> Vec<String> {
    match piece.kind {
        StoryPieceKind::Step => piece
            .step_key
            .as_deref()
            .and_then(|key| prs_by_step.get(key))
            .map(|prs| {
                prs.iter()
                    .map(|pr| format!("{}#{}", pr.repository, pr.number))
                    .collect()
            })
            .unwrap_or_default(),
        StoryPieceKind::PullRequest => match (piece.repository.as_deref(), piece.number) {
            (Some(repo), Some(num)) if !repo.is_empty() && num > 0 => vec![format!("{repo}#{num}")],
            _ => Vec::new(),
        },
        StoryPieceKind::Show => match resolved_show_piece_pr(piece, story_prs) {
            Some((repo, num)) => vec![format!("{repo}#{num}")],
            None => Vec::new(),
        },
    }
}

fn map_pull_requests(
    prs: &[StoryPullRequest],
    step_piece_ids: &HashMap<String, String>,
    pr_piece_ids: &HashMap<(String, u64), String>,
    present_by_pr: &PresentByPullRequest<'_>,
    story_prs: &mut HashMap<(String, u64), StoryPrSnapshotMeta>,
) -> Vec<ProtoStoryPullRequest> {
    let mut out = Vec::with_capacity(prs.len().min(MAX_STORY_PULL_REQUESTS));
    for pr in prs {
        if out.len() >= MAX_STORY_PULL_REQUESTS {
            break;
        }
        let key = (pr.repository.to_ascii_lowercase(), pr.number);
        let known = present_by_pr.get(&key).copied();
        let Some(row) = build_pull_request_row(pr, known) else {
            continue;
        };
        let has_picture_presence = known.map_or(pr.has_picture, |k| {
            pr.has_picture
                .merge(MediaPresence::from_known_bool(k.present.has_picture))
        });
        let has_film_presence = effective_pr_has_film(pr, known);
        story_prs.insert(
            key.clone(),
            StoryPrSnapshotMeta {
                updated_ms: row.updated_ms,
                has_picture: has_picture_presence,
                has_film: has_film_presence,
            },
        );
        let piece_id = pr
            .step_key
            .as_deref()
            .and_then(|key| step_piece_ids.get(key))
            .or_else(|| pr_piece_ids.get(&key))
            .cloned()
            .unwrap_or_default();
        let match_kind = match pr.source {
            PullRequestSource::Opened => StoryPullRequestMatch::Opened,
            PullRequestSource::Linked => StoryPullRequestMatch::Linked,
        };
        out.push(ProtoStoryPullRequest {
            row: Some(row),
            piece_id,
            match_kind: match_kind as i32,
        });
    }
    out
}

fn known_pull_request_key(pr: &KnownPullRequest) -> (String, u64) {
    (pr.repository.to_string().to_ascii_lowercase(), pr.number)
}

fn build_pull_request_row(pr: &StoryPullRequest, known: Option<&KnownPullRequest>) -> Option<PullRequestRow> {
    let proto_state = match pr.state {
        StoryPullRequestState::Unknown => ProtoPullRequestState::Unspecified,
        StoryPullRequestState::Open => ProtoPullRequestState::Open,
        StoryPullRequestState::Draft => ProtoPullRequestState::Draft,
        StoryPullRequestState::Merged => ProtoPullRequestState::Merged,
        StoryPullRequestState::Closed => ProtoPullRequestState::Closed,
    };
    let finished = matches!(
        proto_state,
        ProtoPullRequestState::Merged | ProtoPullRequestState::Closed
    );
    let updated_ms = pr.updated_ms.or(pr.first_ms).map_or(0, non_neg_u64);
    let finished_ms = if finished {
        pr.finished_ms
            .or(pr.updated_ms)
            .or(pr.first_ms)
            .map_or(1, |ms| non_neg_u64(ms).max(1))
    } else {
        0
    };
    let present = known.map(|pr| pr.present.clone()).unwrap_or_default();
    // A merge state belongs to the state that it came with.
    let merge = if known.is_some_and(|known| known.state == pr.state) {
        present.merge
    } else {
        PullRequestMerge::None
    };
    let has_picture = match known {
        Some(known) => known.present.has_picture,
        None => pr.has_picture == MediaPresence::Yes,
    };
    let mut row = PullRequestRow {
        repository: pr.repository.clone(),
        number: pr.number,
        title: pr.title.clone(),
        head_branch: pr.branch.clone(),
        state: proto_state as i32,
        checks: present.checks as i32,
        review: present.review as i32,
        updated_ms,
        finished_ms,
        summary: present.summary,
        has_picture,
        merge: merge as i32,
    };
    sanitize_story_pull_request_row(&mut row).ok().map(|()| row)
}

fn map_agents(
    sessions: &[StorySession],
    notes: &[StoryNoteRecord],
    live_by_panel: &HashMap<&str, &LivePanelFacts>,
) -> (Vec<ProtoStoryAgent>, bool) {
    let note_by_panel: HashMap<&str, &StoryNoteRecord> = notes.iter().map(|n| (n.panel.as_str(), n)).collect();
    let selected = select_bounded_sessions(sessions);
    let mut out = Vec::with_capacity(selected.len().saturating_add(notes.len()).min(MAX_STORY_AGENTS));
    let mut remaining_helpers = MAX_STORY_HELPERS;
    let mut live_needs_you = false;
    let mut seen_note_panels: HashSet<&str> = HashSet::new();

    for session in selected {
        let is_live = session.is_live();
        let live_match = if is_live {
            live_by_panel
                .get(session.panel.as_str())
                .copied()
                .filter(|lp| lp.session_id.is_empty() || lp.session_id == session.session_id)
        } else {
            None
        };

        let panel_id = if is_live && validate_sync_id(&session.panel, "story_agent.panel_id").is_ok() {
            session.panel.clone()
        } else {
            String::new()
        };

        let (model, effort, context_tokens, helpers) = if let Some(lp) = live_match {
            if lp.attention == ProtoAttention::NeedsYou {
                live_needs_you = true;
            }
            let take = lp.helpers.len().min(remaining_helpers);
            remaining_helpers = remaining_helpers.saturating_sub(take);
            let mapped_helpers = lp
                .helpers
                .iter()
                .take(take)
                .map(|helper| map_helper(helper, lp.helpers_complete))
                .collect();
            (lp.model.clone(), lp.effort.clone(), lp.context_tokens, mapped_helpers)
        } else {
            (String::new(), String::new(), 0, Vec::new())
        };

        let note = note_by_panel
            .get(session.panel.as_str())
            .map_or(ProtoStoryAgentNote::None, |n| {
                seen_note_panels.insert(n.panel.as_str());
                n.state.to_proto()
            });

        out.push(ProtoStoryAgent {
            panel_id,
            agent: parse_story_agent_kind(&session.agent) as i32,
            model,
            effort,
            is_live,
            started_ms: non_neg_u64(session.first_ms),
            ended_ms: session.ended_ms.map_or(0, non_neg_u64),
            context_tokens,
            tokens: Some(map_story_tokens(session.tokens)),
            helpers,
            note: note as i32,
        });
    }

    // Newly launched action panels that have not emitted a session_id yet still appear with their note state.
    for note in notes {
        if out.len() >= MAX_STORY_AGENTS || seen_note_panels.contains(note.panel.as_str()) {
            continue;
        }
        let live_match = live_by_panel.get(note.panel.as_str()).copied();
        let is_live = live_match.is_some();
        let panel_id = if is_live && validate_sync_id(&note.panel, "story_agent.panel_id").is_ok() {
            note.panel.clone()
        } else {
            String::new()
        };
        let (model, effort, context_tokens) = if let Some(lp) = live_match {
            if lp.attention == ProtoAttention::NeedsYou {
                live_needs_you = true;
            }
            (lp.model.clone(), lp.effort.clone(), lp.context_tokens)
        } else {
            (String::new(), String::new(), 0)
        };
        out.push(ProtoStoryAgent {
            panel_id,
            agent: parse_story_agent_kind(&note.agent) as i32,
            model,
            effort,
            is_live,
            started_ms: non_neg_u64(note.queued_ms),
            ended_ms: if is_live { 0 } else { non_neg_u64(note.updated_ms) },
            context_tokens,
            tokens: Some(unknown_story_tokens()),
            helpers: Vec::new(),
            note: note.state.to_proto() as i32,
        });
    }

    (out, live_needs_you)
}

/// Keeps at most [`MAX_STORY_AGENTS`] sessions while preferring live sessions
/// and the newest ended sessions, preserving chronological order.
fn select_bounded_sessions(sessions: &[StorySession]) -> Vec<&StorySession> {
    if sessions.len() <= MAX_STORY_AGENTS {
        return sessions.iter().collect();
    }
    let mut ranked: Vec<(usize, &StorySession)> = sessions.iter().enumerate().collect();
    ranked.sort_by_key(|(idx, s)| (Reverse(s.is_live()), Reverse(s.last_ms), Reverse(s.first_ms), *idx));
    ranked.truncate(MAX_STORY_AGENTS);
    ranked.sort_by_key(|(idx, _)| *idx);
    ranked.into_iter().map(|(_, s)| s).collect()
}

fn map_helper(helper: &LiveHelperFacts, helpers_complete: bool) -> ProtoStoryHelper {
    let state = match helper.state {
        HelperState::Running => ProtoStoryHelperState::Running,
        HelperState::Ended => ProtoStoryHelperState::Ended,
        HelperState::Unknown => ProtoStoryHelperState::Unknown,
    };
    ProtoStoryHelper {
        name: helper.name.clone(),
        model: helper.model.clone(),
        state: state as i32,
        last_activity_ms: helper.last_activity_ms,
        tokens: Some(map_optional_totals(helper.tokens, helpers_complete)),
    }
}

fn build_loose_agents(
    live_panels: &[LivePanelFacts],
    claimed_live_panels: &HashSet<&str>,
) -> Vec<ProtoStoryLooseAgent> {
    let mut loose: Vec<ProtoStoryLooseAgent> = live_panels
        .iter()
        .filter(|lp| lp.attention != ProtoAttention::Exited)
        .filter(|lp| !claimed_live_panels.contains(lp.panel.as_str()))
        .filter(|lp| validate_sync_id(&lp.panel, "story_loose_agent.panel_id").is_ok())
        .map(|lp| ProtoStoryLooseAgent {
            panel_id: lp.panel.clone(),
            name: sanitize_plain_label(&lp.name, MAX_LABEL_CHARS),
            agent: Config::to_sync_panel_kind(lp.kind) as i32,
            updated_ms: lp.updated_ms,
        })
        .collect();
    loose.sort_by(|a, b| {
        b.updated_ms
            .cmp(&a.updated_ms)
            .then_with(|| a.panel_id.cmp(&b.panel_id))
    });
    loose.truncate(MAX_STORY_LOOSE_AGENTS);
    loose
}

fn sanitize_plain_label(raw: &str, max_chars: usize) -> String {
    let stripped: String = raw.chars().filter(|&ch| !is_deceptive_display_char(ch)).collect();
    sanitize_label(&stripped, max_chars)
}

const fn map_story_state(state: StoryState) -> ProtoStoryState {
    match state {
        StoryState::None => ProtoStoryState::None,
        StoryState::NeedsYou => ProtoStoryState::NeedsYou,
        StoryState::Working => ProtoStoryState::Working,
        StoryState::Waits => ProtoStoryState::Waits,
        StoryState::Parked => ProtoStoryState::Parked,
        StoryState::Done => ProtoStoryState::Done,
    }
}

fn map_step(step: &StoryStep) -> ProtoStoryStep {
    let mark = match step.mark {
        StoryStepMark::None => ProtoStoryStepMark::Open,
        StoryStepMark::Working => ProtoStoryStepMark::Working,
        StoryStepMark::Waits => ProtoStoryStepMark::Waits,
        StoryStepMark::Done => ProtoStoryStepMark::Done,
    };
    ProtoStoryStep {
        text: step.text.clone(),
        mark: mark as i32,
        waits: step.note.clone().unwrap_or_default(),
    }
}

const fn map_story_tokens(tokens: Option<StoryTokens>) -> ProtoStoryTokens {
    match tokens {
        Some(t) => ProtoStoryTokens {
            known: true,
            input: t.totals.input,
            cache_write: t.totals.cache_write,
            cache_read: t.totals.cache_read,
            output: t.totals.output,
            complete: t.complete,
        },
        None => unknown_story_tokens(),
    }
}

const fn map_optional_totals(totals: Option<TokenTotals>, complete: bool) -> ProtoStoryTokens {
    match totals {
        Some(t) => ProtoStoryTokens {
            known: true,
            input: t.input,
            cache_write: t.cache_write,
            cache_read: t.cache_read,
            output: t.output,
            complete,
        },
        None => unknown_story_tokens(),
    }
}

const fn unknown_story_tokens() -> ProtoStoryTokens {
    ProtoStoryTokens {
        known: false,
        input: 0,
        cache_write: 0,
        cache_read: 0,
        output: 0,
        complete: false,
    }
}

fn parse_story_agent_kind(agent: &str) -> ProtoPanelKind {
    match agent {
        "claude" => ProtoPanelKind::Claude,
        "codex" => ProtoPanelKind::Codex,
        "opencode" => ProtoPanelKind::OpenCode,
        "agy" => ProtoPanelKind::Agy,
        "kilo_code" => ProtoPanelKind::KiloCode,
        "pi" => ProtoPanelKind::Pi,
        "grok" => ProtoPanelKind::Grok,
        _ => ProtoPanelKind::Unspecified,
    }
}

fn non_neg_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}
