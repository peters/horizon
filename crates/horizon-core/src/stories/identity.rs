//! Pure story identity and field transition rules.
//!
//! Takes what the store already knows about a panel and its sessions together
//! with newly observed panel facts, and decides whether to do nothing, create
//! a new story, or update an existing story. Performs no I/O and starts no
//! threads.

use crate::agent_work::sync_why::AgentLane;

use super::model::{
    MAX_STORY_AGENT_CHARS, MAX_STORY_DETAIL_CHARS, MAX_STORY_FOLDER_CHARS, MAX_STORY_PANEL_CHARS,
    MAX_STORY_SESSION_ID_CHARS, MAX_STORY_SLUG_CHARS, MAX_STORY_STEP_CHARS, MAX_STORY_STEPS, MAX_STORY_TITLE_CHARS,
    MAX_STORY_WORDS_CHARS, PanelStoryFacts, Story, StorySession, StoryState, StoryStep, StoryStepMark, cut_chars,
    first_line,
};

/// Result of applying [`decide_story`] to known stories and new panel facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoryDecision {
    /// Nothing stored should change (no ask/lane, lane gone, or equal fields).
    NoChange,
    /// Create a brand-new story and its initial session row.
    Create(NewStoryFields),
    /// Update an existing story and attach or refresh its session row.
    Update(StoryUpdate),
}

/// Bounded fields for creating a new story.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewStoryFields {
    pub title: String,
    pub words: String,
    pub newest_words: String,
    pub words_cut: bool,
    pub newest_words_cut: bool,
    pub slug: Option<String>,
    pub folder: String,
    pub state: StoryState,
    pub next: Option<String>,
    pub waits: Option<String>,
    pub plan: Vec<StoryStep>,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub finished_ms: Option<i64>,
    pub agent: String,
    pub session_id: String,
    pub panel: String,
    pub lane_slug: Option<String>,
    /// Earlier stories in the same session whose live session row must end
    /// because the session moved to a new slug (rule 4).
    pub end_other_stories: Vec<String>,
}

/// Bounded fields for updating an existing story and its session links.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoryUpdate {
    pub story_id: String,
    pub title: String,
    pub words: String,
    pub newest_words: String,
    pub words_cut: bool,
    pub newest_words_cut: bool,
    pub slug: Option<String>,
    pub folder: String,
    pub state: StoryState,
    pub next: Option<String>,
    pub waits: Option<String>,
    pub plan: Vec<StoryStep>,
    /// True when any content field of the story changed (`updated_ms` advances
    /// only when this is `true`).
    pub content_changed: bool,
    pub updated_ms: i64,
    /// Observation timestamp used for session row `first_ms`, `last_ms`, and
    /// ending superseded session rows.
    pub observed_ms: i64,
    pub finished_ms: Option<i64>,
    pub agent: String,
    pub session_id: String,
    pub panel: String,
    /// Optional per-session lane slug recorded when a newly handed-over session
    /// reports a slug that differs from the story's primary slug (rule 8).
    pub lane_slug: Option<String>,
    /// Earlier live sessions on the same panel whose `ended_ms` should be set
    /// to `observed_ms` because the panel switched sessions on the same story.
    pub end_earlier_sessions: Vec<(String, String)>,
    /// Other stories in the same session whose live session row must end at
    /// `observed_ms` because the session switched back to this story (rule 3).
    pub end_other_stories: Vec<String>,
    /// Stories of this session that started before its lane named this story
    /// (rule 5). They have no slug and no other session. Their session row
    /// moves to this story, and they go in the same transaction.
    pub absorb_stories: Vec<String>,
}

struct CleanLane {
    slug: String,
    title: Option<String>,
    state: StoryState,
    next: Option<String>,
    waits: Option<String>,
    plan: Vec<StoryStep>,
}

struct CleanContext<'a> {
    first_ask: &'a str,
    newest_ask: &'a str,
    folder: String,
    agent: String,
    session_id: String,
    panel: String,
    now_ms: i64,
}

/// Decides how `facts` map onto `known` stories.
///
/// Rules:
/// 1. No ask and no lane: no story.
/// 2. The session has a story without a slug, and its first lane arrives:
///    the same story gets the slug, title, and plan.
/// 3. The session has a story with this slug: the same story.
/// 4. The slug changed: a new story whose words are the newest ask at that
///    time; the old story stays as it was.
/// 5. The panel has a story with this slug and the session id changed:
///    the same story with a new session row, and earlier live rows on that
///    panel get `ended_ms`. When the ask of the new session came before its
///    lane, the story without a slug that the ask made goes into this story.
///    The slug that an earlier session of the panel recorded (rule 8) counts
///    as well, and the story keeps its own slug.
/// 6. The same slug in a different panel never joins.
/// 7. A lane that is gone, or an empty `AgentWhy`, changes nothing.
/// 8. A panel opened by a story action (`start` or `hand_over`) is linked to
///    its story before its session starts. The first ask and the first lane of
///    that session join that story by its session, also when the lane slug
///    differs from the story's existing slug. That slug is kept on the session
///    row so later updates stay on the story while earlier panels keep matching
///    the story's slug, and a subsequent slug change still starts a new story.
///    This is for the first work of the panel only: when a session of the panel
///    has a recorded slug, a later session joins by its slug (rule 5) or not at
///    all, so new work after a clear does not go into the old story.
#[must_use]
pub fn decide_story(known: &[Story], facts: &PanelStoryFacts) -> StoryDecision {
    let session_id = cut_chars(facts.session_id.trim(), MAX_STORY_SESSION_ID_CHARS).0;
    if session_id.is_empty() {
        return StoryDecision::NoChange;
    }

    let Some(why) = facts.why.as_ref() else {
        return StoryDecision::NoChange;
    };

    let first_ask = why.first_ask.trim();
    let newest_ask = why.newest_ask.trim();
    let has_ask = !first_ask.is_empty() || !newest_ask.is_empty();
    let lane = why.lane.as_ref().and_then(clean_lane);

    if !has_ask && lane.is_none() {
        return StoryDecision::NoChange;
    }

    let ctx = CleanContext {
        first_ask,
        newest_ask,
        folder: cut_chars(facts.folder.trim(), MAX_STORY_FOLDER_CHARS).0,
        agent: cut_chars(facts.agent.trim(), MAX_STORY_AGENT_CHARS).0,
        session_id,
        panel: cut_chars(facts.panel.trim(), MAX_STORY_PANEL_CHARS).0,
        now_ms: facts.now_ms,
    };

    // Rule 6: stories from other panels are completely invisible here.
    let panel_stories: Vec<&Story> = known
        .iter()
        .filter(|story| story_has_panel(story, &ctx.panel))
        .collect();

    match lane {
        Some(lane) => decide_with_lane(&panel_stories, &lane, ctx),
        None => decide_without_lane(&panel_stories, ctx),
    }
}

fn decide_with_lane(panel_stories: &[&Story], lane: &CleanLane, ctx: CleanContext<'_>) -> StoryDecision {
    // Rule 3: same session + same slug (or session's own recorded lane_slug from rule 8).
    if let Some(existing) = pick_newest(panel_stories.iter().copied().filter(|story| {
        story_has_session(story, &ctx.panel, &ctx.agent, &ctx.session_id)
            && story_matches_session_slug(story, &ctx.panel, &ctx.agent, &ctx.session_id, &lane.slug)
    })) {
        let end_other_stories = live_other_story_ids(panel_stories, Some(&existing.id), &ctx);
        let preserve_story_slug = existing.slug.is_some() && existing.slug.as_deref() != Some(lane.slug.as_str());
        return build_update(existing, Some(lane), ctx, end_other_stories, &[], preserve_story_slug);
    }

    // Rule 5: same panel + same slug, different session (clear, restart, resume).
    if let Some(existing) = pick_newest(
        panel_stories
            .iter()
            .copied()
            .filter(|story| story_matches_panel_slug(story, &ctx.panel, &lane.slug)),
    ) {
        let early: Vec<&Story> = panel_stories
            .iter()
            .copied()
            .filter(|story| is_early_story(story, &ctx))
            .collect();
        let mut end_other_stories = live_other_story_ids(panel_stories, Some(&existing.id), &ctx);
        end_other_stories.retain(|id| early.iter().all(|story| story.id != *id));
        let preserve_story_slug = existing.slug.is_some() && existing.slug.as_deref() != Some(lane.slug.as_str());
        return build_update(
            existing,
            Some(lane),
            ctx,
            end_other_stories,
            &early,
            preserve_story_slug,
        );
    }

    // Rule 2: same session has a story without a slug; its first lane arrives.
    if let Some(existing) = pick_newest(
        panel_stories
            .iter()
            .copied()
            .filter(|story| story_has_session(story, &ctx.panel, &ctx.agent, &ctx.session_id) && story.slug.is_none()),
    ) {
        let end_other_stories = live_other_story_ids(panel_stories, Some(&existing.id), &ctx);
        return build_update(existing, Some(lane), ctx, end_other_stories, &[], false);
    }

    // Rule 8: panel opened by a story action (`start` or `hand_over`); the first lane of the
    // new session joins that story even when the lane slug differs from the story's slug.
    let session_already_has_slug = panel_stories
        .iter()
        .any(|story| session_recorded_slug(story, &ctx.panel, &ctx.agent, &ctx.session_id));
    if !session_already_has_slug
        && let Some(assigned) = pick_newest(
            panel_stories
                .iter()
                .copied()
                .filter(|story| story_takes_first_work(story, &ctx.panel)),
        )
    {
        let end_other_stories = live_other_story_ids(panel_stories, Some(&assigned.id), &ctx);
        let preserve_story_slug = assigned.slug.is_some();
        return build_update(assigned, Some(lane), ctx, end_other_stories, &[], preserve_story_slug);
    }

    // Rule 4 (slug changed in this session) vs first story with a lane.
    let slug_changed = panel_stories
        .iter()
        .any(|story| session_recorded_slug(story, &ctx.panel, &ctx.agent, &ctx.session_id));
    let raw_words = if slug_changed {
        if ctx.newest_ask.is_empty() {
            ctx.first_ask
        } else {
            ctx.newest_ask
        }
    } else if ctx.first_ask.is_empty() {
        ctx.newest_ask
    } else {
        ctx.first_ask
    };
    let raw_newest = if ctx.newest_ask.is_empty() {
        raw_words
    } else {
        ctx.newest_ask
    };
    let end_other_stories = live_other_story_ids(panel_stories, None, &ctx);

    build_create(Some(lane), raw_words, raw_newest, ctx, end_other_stories)
}

fn decide_without_lane(panel_stories: &[&Story], ctx: CleanContext<'_>) -> StoryDecision {
    // Rule 7: if this session already has a story with a recorded slug and the lane is gone,
    // change nothing.
    if panel_stories
        .iter()
        .any(|story| session_recorded_slug(story, &ctx.panel, &ctx.agent, &ctx.session_id))
    {
        return StoryDecision::NoChange;
    }

    // Update existing story for this session (slugless or newly attached via rule 8).
    if let Some(existing) = pick_newest(
        panel_stories
            .iter()
            .copied()
            .filter(|story| story_has_session(story, &ctx.panel, &ctx.agent, &ctx.session_id)),
    ) {
        let end_other_stories = live_other_story_ids(panel_stories, Some(&existing.id), &ctx);
        return build_update(existing, None, ctx, end_other_stories, &[], true);
    }

    // Rule 8: panel opened by a story action (`start` or `hand_over`); attach its first ask
    // to the assigned story instead of creating a duplicate slugless story.
    if let Some(assigned) = pick_newest(
        panel_stories
            .iter()
            .copied()
            .filter(|story| story_takes_first_work(story, &ctx.panel)),
    ) {
        let end_other_stories = live_other_story_ids(panel_stories, Some(&assigned.id), &ctx);
        return build_update(assigned, None, ctx, end_other_stories, &[], true);
    }

    // Brand-new slugless story from the session's ask.
    let raw_words = if ctx.first_ask.is_empty() {
        ctx.newest_ask
    } else {
        ctx.first_ask
    };
    let raw_newest = if ctx.newest_ask.is_empty() {
        raw_words
    } else {
        ctx.newest_ask
    };
    let end_other_stories = live_other_story_ids(panel_stories, None, &ctx);
    build_create(None, raw_words, raw_newest, ctx, end_other_stories)
}

fn build_create(
    lane: Option<&CleanLane>,
    raw_words: &str,
    raw_newest: &str,
    ctx: CleanContext<'_>,
    end_other_stories: Vec<String>,
) -> StoryDecision {
    let (words, words_cut) = cut_chars(raw_words, MAX_STORY_WORDS_CHARS);
    let (newest_words, newest_words_cut) = cut_chars(raw_newest, MAX_STORY_WORDS_CHARS);
    let title = resolve_title(lane, &words, "");
    let state = lane.map_or(StoryState::None, |l| l.state);
    let finished_ms = (state == StoryState::Done).then_some(ctx.now_ms);
    let (slug, next, waits, plan) = match lane {
        Some(l) => (Some(l.slug.clone()), l.next.clone(), l.waits.clone(), l.plan.clone()),
        None => (None, None, None, Vec::new()),
    };

    StoryDecision::Create(NewStoryFields {
        title,
        words,
        newest_words,
        words_cut,
        newest_words_cut,
        slug,
        folder: ctx.folder,
        state,
        next,
        waits,
        plan,
        created_ms: ctx.now_ms,
        updated_ms: ctx.now_ms,
        finished_ms,
        agent: ctx.agent,
        session_id: ctx.session_id,
        panel: ctx.panel,
        lane_slug: None,
        end_other_stories,
    })
}

fn build_update(
    existing: &Story,
    lane: Option<&CleanLane>,
    ctx: CleanContext<'_>,
    end_other_stories: Vec<String>,
    absorbed: &[&Story],
    preserve_story_slug: bool,
) -> StoryDecision {
    let (words, words_cut, newest_words, newest_words_cut) = resolve_update_words(existing, &ctx, absorbed);
    let title = resolve_title(lane, &words, &existing.title);
    let lane_fields = resolve_update_lane_fields(existing, lane, &ctx, preserve_story_slug);
    let folder = if ctx.folder.is_empty() {
        existing.folder.clone()
    } else {
        ctx.folder
    };

    let end_earlier_sessions: Vec<(String, String)> = existing
        .sessions
        .iter()
        .filter(|s| s.panel == ctx.panel && s.is_live() && (s.agent != ctx.agent || s.session_id != ctx.session_id))
        .map(|s| (s.agent.clone(), s.session_id.clone()))
        .collect();

    let has_matching_live_session = existing.sessions.iter().any(|s| {
        s.panel == ctx.panel
            && s.agent == ctx.agent
            && s.session_id == ctx.session_id
            && s.is_live()
            && (lane_fields.lane_slug.is_none() || s.lane_slug == lane_fields.lane_slug)
    });

    let content_changed = existing.title != title
        || existing.words != words
        || existing.newest_words != newest_words
        || existing.words_cut != words_cut
        || existing.newest_words_cut != newest_words_cut
        || existing.slug != lane_fields.slug
        || existing.folder != folder
        || existing.state != lane_fields.state
        || existing.next != lane_fields.next
        || existing.waits != lane_fields.waits
        || existing.plan != lane_fields.plan
        || existing.finished_ms != lane_fields.finished_ms;

    if !content_changed
        && has_matching_live_session
        && end_earlier_sessions.is_empty()
        && end_other_stories.is_empty()
        && absorbed.is_empty()
    {
        return StoryDecision::NoChange;
    }

    let updated_ms = if content_changed {
        ctx.now_ms
    } else {
        existing.updated_ms
    };

    StoryDecision::Update(StoryUpdate {
        story_id: existing.id.clone(),
        title,
        words,
        newest_words,
        words_cut,
        newest_words_cut,
        slug: lane_fields.slug,
        folder,
        state: lane_fields.state,
        next: lane_fields.next,
        waits: lane_fields.waits,
        plan: lane_fields.plan,
        content_changed,
        updated_ms,
        observed_ms: ctx.now_ms,
        finished_ms: lane_fields.finished_ms,
        agent: ctx.agent,
        session_id: ctx.session_id,
        panel: ctx.panel,
        lane_slug: lane_fields.lane_slug,
        end_earlier_sessions,
        end_other_stories,
        absorb_stories: absorbed.iter().map(|story| story.id.clone()).collect(),
    })
}

struct UpdateLaneFields {
    slug: Option<String>,
    state: StoryState,
    next: Option<String>,
    waits: Option<String>,
    plan: Vec<StoryStep>,
    finished_ms: Option<i64>,
    lane_slug: Option<String>,
}

fn resolve_update_words(existing: &Story, ctx: &CleanContext<'_>, absorbed: &[&Story]) -> (String, bool, String, bool) {
    let (words, words_cut) = if existing.words.is_empty() {
        let seed = if ctx.first_ask.is_empty() {
            ctx.newest_ask
        } else {
            ctx.first_ask
        };
        if seed.is_empty() {
            (existing.words.clone(), existing.words_cut)
        } else {
            cut_chars(seed, MAX_STORY_WORDS_CHARS)
        }
    } else {
        (existing.words.clone(), existing.words_cut)
    };

    let (newest_words, newest_words_cut) = if !ctx.newest_ask.is_empty() {
        cut_chars(ctx.newest_ask, MAX_STORY_WORDS_CHARS)
    } else if let Some(early) = pick_newest(absorbed.iter().copied()) {
        (early.newest_words.clone(), early.newest_words_cut)
    } else if existing.newest_words.is_empty() && !ctx.first_ask.is_empty() {
        cut_chars(ctx.first_ask, MAX_STORY_WORDS_CHARS)
    } else {
        (existing.newest_words.clone(), existing.newest_words_cut)
    };

    (words, words_cut, newest_words, newest_words_cut)
}

fn resolve_update_lane_fields(
    existing: &Story,
    lane: Option<&CleanLane>,
    ctx: &CleanContext<'_>,
    preserve_story_slug: bool,
) -> UpdateLaneFields {
    match lane {
        Some(l) => {
            let slug = if preserve_story_slug {
                existing.slug.clone().or_else(|| Some(l.slug.clone()))
            } else {
                Some(l.slug.clone())
            };
            let finished_ms = match l.state {
                StoryState::Done => existing.finished_ms.or(Some(ctx.now_ms)),
                _ => None,
            };
            let lane_slug = (story_assigned_to_panel(existing, &ctx.panel) || slug.as_deref() != Some(l.slug.as_str()))
                .then(|| l.slug.clone());
            UpdateLaneFields {
                slug,
                state: l.state,
                next: l.next.clone(),
                waits: l.waits.clone(),
                plan: l.plan.clone(),
                finished_ms,
                lane_slug,
            }
        }
        None => UpdateLaneFields {
            slug: existing.slug.clone(),
            state: existing.state,
            next: existing.next.clone(),
            waits: existing.waits.clone(),
            plan: existing.plan.clone(),
            finished_ms: existing.finished_ms,
            lane_slug: existing
                .sessions
                .iter()
                .find(|s| s.panel == ctx.panel && s.agent == ctx.agent && s.session_id == ctx.session_id)
                .and_then(|s| s.lane_slug.clone()),
        },
    }
}

/// A story that the ask of this session made before its lane came: no slug, and no other session.
fn is_early_story(story: &Story, ctx: &CleanContext<'_>) -> bool {
    story.slug.is_none()
        && !story.sessions.is_empty()
        && story
            .sessions
            .iter()
            .all(|s| s.panel == ctx.panel && s.agent == ctx.agent && s.session_id == ctx.session_id)
}

fn live_other_story_ids(panel_stories: &[&Story], keep_story_id: Option<&str>, ctx: &CleanContext<'_>) -> Vec<String> {
    panel_stories
        .iter()
        .filter(|story| keep_story_id != Some(story.id.as_str()))
        .filter(|story| {
            story
                .sessions
                .iter()
                .any(|s| s.panel == ctx.panel && s.agent == ctx.agent && s.session_id == ctx.session_id && s.is_live())
        })
        .map(|story| story.id.clone())
        .collect()
}

fn resolve_title(lane: Option<&CleanLane>, words: &str, fallback: &str) -> String {
    if let Some(title) = lane.and_then(|l| l.title.as_deref()) {
        return title.to_owned();
    }
    let heading = first_line(words);
    if !heading.is_empty() {
        return cut_chars(heading, MAX_STORY_TITLE_CHARS).0;
    }
    cut_chars(fallback, MAX_STORY_TITLE_CHARS).0
}

fn clean_lane(lane: &AgentLane) -> Option<CleanLane> {
    let raw_slug = lane.slug.trim();
    if raw_slug.is_empty() {
        return None;
    }
    let slug = cut_chars(raw_slug, MAX_STORY_SLUG_CHARS).0;
    let title = non_empty_bounded(&lane.title, MAX_STORY_TITLE_CHARS);
    let state = StoryState::from_lane_state(lane.state());
    let next = non_empty_bounded(&lane.next, MAX_STORY_DETAIL_CHARS);
    let waits = non_empty_bounded(&lane.waits, MAX_STORY_DETAIL_CHARS);
    let plan = lane
        .steps
        .iter()
        .take(MAX_STORY_STEPS)
        .filter_map(|step| {
            let label = non_empty_bounded(&step.text, MAX_STORY_STEP_CHARS)?;
            let note = non_empty_bounded(&step.note, MAX_STORY_STEP_CHARS);
            Some(StoryStep {
                text: label,
                mark: StoryStepMark::from_lane_mark(step.mark()),
                note,
            })
        })
        .collect();
    Some(CleanLane {
        slug,
        title,
        state,
        next,
        waits,
        plan,
    })
}

fn non_empty_bounded(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(cut_chars(trimmed, max_chars).0)
}

fn story_has_panel(story: &Story, panel: &str) -> bool {
    story.sessions.iter().any(|s| s.panel == panel) || story_assigned_to_panel(story, panel)
}

fn story_assigned_to_panel(story: &Story, panel: &str) -> bool {
    story.notes.iter().any(|n| n.panel == panel)
}

/// A story action opened `panel` for `story`, and no session of the panel has named its work yet.
fn story_takes_first_work(story: &Story, panel: &str) -> bool {
    story_assigned_to_panel(story, panel) && !story.sessions.iter().any(|s| s.panel == panel && s.lane_slug.is_some())
}

/// The story has `slug`, or an earlier session of `panel` in the story recorded it.
fn story_matches_panel_slug(story: &Story, panel: &str, slug: &str) -> bool {
    story.slug.as_deref() == Some(slug)
        || story
            .sessions
            .iter()
            .any(|s| s.panel == panel && s.lane_slug.as_deref() == Some(slug))
}

fn story_has_session(story: &Story, panel: &str, agent: &str, session_id: &str) -> bool {
    story
        .sessions
        .iter()
        .any(|s| s.panel == panel && s.agent == agent && s.session_id == session_id)
}

fn story_matches_session_slug(story: &Story, panel: &str, agent: &str, session_id: &str, slug: &str) -> bool {
    if story.slug.as_deref() == Some(slug) {
        return true;
    }
    story.sessions.iter().any(|s| {
        s.panel == panel && s.agent == agent && s.session_id == session_id && s.lane_slug.as_deref() == Some(slug)
    })
}

fn session_recorded_slug(story: &Story, panel: &str, agent: &str, session_id: &str) -> bool {
    story.sessions.iter().any(|s| {
        s.panel == panel
            && s.agent == agent
            && s.session_id == session_id
            && (s.lane_slug.is_some() || (!story_assigned_to_panel(story, panel) && story.slug.is_some()))
    })
}

fn pick_newest<'a>(stories: impl Iterator<Item = &'a Story>) -> Option<&'a Story> {
    stories.max_by(|left, right| {
        left.updated_ms
            .cmp(&right.updated_ms)
            .then_with(|| left.created_ms.cmp(&right.created_ms))
            .then_with(|| left.id.cmp(&right.id))
            .then_with(|| latest_session_ms(&left.sessions).cmp(&latest_session_ms(&right.sessions)))
    })
}

fn latest_session_ms(sessions: &[StorySession]) -> i64 {
    sessions.iter().map(|s| s.last_ms).max().unwrap_or(0)
}
