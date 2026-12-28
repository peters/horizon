//! Persistent story store filled from agent panel `AgentWhy` summaries,
//! session pull requests, session token totals, and turn-ledger metadata on
//! Device Sync homes.
//!
//! Stories live in `<horizon home>/stories.sqlite` (mode `0600`, WAL,
//! `user_version = 3`) and survive panel closure, session end, and process
//! restarts. One worker thread registered in [`crate::BackgroundWork`] owns
//! all writes so the UI thread never blocks on disk.

pub mod action_bridge;
pub mod actions;
pub mod feed;
pub mod film_cache;
pub mod film_media;
pub mod film_source;
pub mod identity;
pub mod model;
pub mod pieces;
mod schema;
pub mod shows;
pub mod snapshot;
pub mod store;
pub mod work;
pub mod worker;
mod worker_actions;
mod worker_state;

pub use action_bridge::{
    IncomingStoryAction, LoosePanelInfo, NoteCommit, StoryActionHandle, StoryActionWake, StoryUiJob, StoryUiOutcome,
};
pub use horizon_sync_protocol::StoryActionStatus;

pub use actions::{
    ACTION_RESULT_TTL_MS, ActionDispatch, ActionResultMemory, FAST_SPEED_KINDS, FolderGrantTracker, MAX_ACTION_RESULTS,
    MAX_NOTE_CHARS, MAX_NOTE_META_LINES, NOTE_NOT_SENT_WAITS, NOTE_TIMEOUT_MS, NoteBeforeYou, NoteInput,
    NotePieceTarget, ResolvedAgentSettings, START_RATE_HOUR_MAX, START_RATE_HOUR_MS, START_RATE_MINUTE_MAX,
    START_RATE_MINUTE_MS, StartRateLimiter, StoredStorySettings, StoryActionCachedResult, StoryAgentPreset,
    StoryNoteRecord, StoryNoteState, build_story_note, resolve_allowed_folder, validate_and_resolve_settings,
    validate_settings_update,
};

pub use feed::{
    FilmKeyMap, LIVE_PANELS_INTERVAL, RevisionCounter, STORY_SNAPSHOT_INTERVAL, StoryFeed, StoryFeedReader,
    StoryFeedState, StoryPrSnapshotMeta, StorySnapshot,
};
pub use film_cache::{
    DEFAULT_STORY_FILM_CACHE_MAX_BYTES, DEFAULT_STORY_FILM_CACHE_MAX_FILES, STORY_FILMS_DIR_NAME, StoryFilmCache,
    StoryFilmCacheError, format_sha256_hex, is_valid_sha256_hex,
};
pub use film_media::{
    FilmInspectError, FilmKind, FilmMetadata, inspect_film_bytes, inspect_film_reader, sniff_film_kind,
};
pub use film_source::{
    ShowFileError, ShowFileInspectError, StoryFilmSource, copy_show_film, current_user_uid, open_show_file,
    select_piece_film_source,
};
pub use identity::{NewStoryFields, StoryDecision, StoryUpdate, decide_story};
pub use model::{
    LiveHelperFacts, LivePanelFacts, MAX_STORIES, MAX_STORY_AGENT_CHARS, MAX_STORY_BRANCH_CHARS,
    MAX_STORY_DETAIL_CHARS, MAX_STORY_FOLDER_CHARS, MAX_STORY_PANEL_CHARS, MAX_STORY_PIECE_TITLE_CHARS,
    MAX_STORY_PIECES, MAX_STORY_PULL_REQUESTS, MAX_STORY_SESSION_ID_CHARS, MAX_STORY_SHOW_SENTENCE_CHARS,
    MAX_STORY_SHOW_VALUE_CHARS, MAX_STORY_SHOWS, MAX_STORY_SLUG_CHARS, MAX_STORY_STEP_CHARS, MAX_STORY_STEPS,
    MAX_STORY_TITLE_CHARS, MAX_STORY_WORDS_CHARS, MediaPresence, PanelStoryFacts, STORY_ID_HEX_LEN, StoredShowNumber,
    Story, StoryEvent, StoryPiece, StoryPieceKind, StoryPullRequest, StoryPullRequestState, StorySession, StoryShow,
    StoryShowKind, StoryState, StoryStep, StoryStepMark, StoryStoreError, StoryTokens, cut_chars, first_line,
    new_story_id, parse_pull_request_source, pull_request_source_as_str, story_agent_kind,
};
pub use pieces::{
    ExistingStoryPr, LINKED_PR_MAX_AGE_MS, PR_PIECE_POSITION, PrClaim, PrJoinDecision, ReconcilePiecesInput,
    ReconciledPieces, STEP_PR_MAX_AGE_MS, SessionStorySpan, SessionTokenState, StepStartRecord, advance_session_tokens,
    decide_pr_join, has_repository, normalize_step_key, pick_step_for_pr, pick_story_for_pr,
    rebase_reopened_session_tokens, reconcile_story_steps_and_pieces, select_evicted_story_prs,
    select_evicted_story_prs_default, session_row_tokens, story_tokens_from_sessions, totals_went_down,
};
pub use schema::{SCHEMA_V1, SCHEMA_VERSION};
pub use shows::{
    SHOW_PIECE_POSITION, ShowJoinTarget, decode_show_number, encode_show_number, find_story_pr, resolve_piece_shows,
    select_evicted_story_shows, story_show_from_session_show,
};
pub use snapshot::{
    BuiltStorySnapshot, build_story_snapshot, build_story_snapshot_content, build_story_snapshot_with_keys,
};
pub use store::StoryStore;
pub use work::{
    KnownPullRequest, MAX_CACHED_WORK_PANELS, PullRequestListSlot, PullRequestPresentFacts,
    SESSION_WORK_TOKEN_INTERVAL, SessionWorkFacts, StoryPullRequestSink,
};
pub use worker::{STORY_CHANNEL_CAPACITY, STORY_EXIT_FLUSH_TIMEOUT, StoryRecorder};

#[cfg(test)]
mod tests;
