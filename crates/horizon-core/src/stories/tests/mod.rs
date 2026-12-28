mod actions;
mod feed;
mod film_cache;
mod film_media;
mod film_source;
mod identity;
mod migration;
mod pieces;
mod shows;
mod snapshot;
mod store;
mod work;
mod worker;

use crate::agent_work::sync_why::{AgentLane, AgentLaneMark, AgentLaneState, AgentLaneStep, AgentWhy};

use super::{PanelStoryFacts, Story, StorySession, StoryState, StoryStep};

pub(super) fn make_step(text: &str, mark: AgentLaneMark, note: &str) -> AgentLaneStep {
    AgentLaneStep {
        text: text.to_owned(),
        mark: mark as i32,
        note: note.to_owned(),
    }
}

pub(super) fn make_lane(slug: &str, state: AgentLaneState, title: &str) -> AgentLane {
    AgentLane {
        slug: slug.to_owned(),
        state: state as i32,
        title: title.to_owned(),
        steps: Vec::new(),
        next: String::new(),
        waits: String::new(),
        stale: false,
    }
}

pub(super) fn make_why(first_ask: &str, newest_ask: &str, lane: Option<AgentLane>) -> AgentWhy {
    let ask_count = u32::from(!first_ask.is_empty()) + u32::from(!newest_ask.is_empty());
    AgentWhy {
        first_ask: first_ask.to_owned(),
        newest_ask: newest_ask.to_owned(),
        ask_count,
        lane,
    }
}

pub(super) fn make_facts(
    panel: &str,
    agent: &str,
    session_id: &str,
    folder: &str,
    why: Option<AgentWhy>,
    now_ms: i64,
) -> PanelStoryFacts {
    PanelStoryFacts {
        panel: panel.to_owned(),
        agent: agent.to_owned(),
        session_id: session_id.to_owned(),
        folder: folder.to_owned(),
        why,
        now_ms,
    }
}

pub(super) fn sample_story(
    id: &str,
    slug: Option<&str>,
    panel: &str,
    agent: &str,
    session_id: &str,
    state: StoryState,
    words: &str,
) -> Story {
    Story {
        id: id.to_owned(),
        title: words.lines().next().unwrap_or("").to_owned(),
        words: words.to_owned(),
        newest_words: words.to_owned(),
        words_cut: false,
        newest_words_cut: false,
        slug: slug.map(str::to_owned),
        folder: "/example/board".to_owned(),
        state,
        next: None,
        waits: None,
        plan: Vec::<StoryStep>::new(),
        created_ms: 1_000,
        updated_ms: 1_000,
        finished_ms: (state == StoryState::Done).then_some(1_000),
        sessions: vec![StorySession {
            story_id: id.to_owned(),
            agent: agent.to_owned(),
            session_id: session_id.to_owned(),
            panel: panel.to_owned(),
            first_ms: 1_000,
            last_ms: 1_000,
            ended_ms: None,
            tokens: None,
            lane_slug: None,
        }],
        pull_requests: Vec::new(),
        pieces: Vec::new(),
        shows: Vec::new(),
        tokens: None,
        settings: None,
        notes: Vec::new(),
    }
}
