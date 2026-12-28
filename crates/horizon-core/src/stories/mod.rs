//! Persistent story store filled from agent panel `AgentWhy` summaries and
//! turn-ledger session metadata on Device Sync homes.
//!
//! Stories live in `<horizon home>/stories.sqlite` (mode `0600`, WAL,
//! `user_version = 1`) and survive panel closure, session end, and process
//! restarts. One worker thread registered in [`crate::BackgroundWork`] owns
//! all writes so the UI thread never blocks on disk.

pub mod identity;
pub mod model;
mod schema;
pub mod store;
pub mod worker;

pub use identity::{NewStoryFields, StoryDecision, StoryUpdate, decide_story};
pub use model::{
    MAX_STORIES, MAX_STORY_AGENT_CHARS, MAX_STORY_DETAIL_CHARS, MAX_STORY_FOLDER_CHARS, MAX_STORY_PANEL_CHARS,
    MAX_STORY_SESSION_ID_CHARS, MAX_STORY_SLUG_CHARS, MAX_STORY_STEP_CHARS, MAX_STORY_STEPS, MAX_STORY_TITLE_CHARS,
    MAX_STORY_WORDS_CHARS, PanelStoryFacts, STORY_ID_HEX_LEN, Story, StoryEvent, StorySession, StoryState, StoryStep,
    StoryStepMark, StoryStoreError, cut_chars, first_line, new_story_id, story_agent_kind,
};
pub use schema::SCHEMA_VERSION;
pub use store::StoryStore;
pub use worker::{STORY_CHANNEL_CAPACITY, STORY_EXIT_FLUSH_TIMEOUT, StoryRecorder};

#[cfg(test)]
mod tests;
