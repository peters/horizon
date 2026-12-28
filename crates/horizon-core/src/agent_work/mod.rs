//! Conservative evidence for continuing work after a host restart.
//! Reading a conversation is not permission to start another turn.

mod brief;
mod codex_counts;
mod codex_session;
mod command;
mod compaction;
mod context_use;
mod discovery;
mod helpers;
mod hook_input;
mod instructions;
mod ledger;
mod lifecycle;
mod model_in_use;
mod person_text;
mod policy;
mod prompt_detail;
mod prompt_harmless;
mod repository;
mod sent_pictures;
mod session_pull_requests;
mod session_shows;
mod session_tokens;
mod startup;
mod store;
pub mod sync_why;
mod title;
mod tokens;
mod transcript;

pub use startup::resume_brief;
pub(crate) use startup::{RestoreBudget, WorkContinuation, append_seed, configured_resume_limit};

pub use crate::runtime_state::live_claude_session_ids_for_horizon_root;
pub use brief::{AgentBrief, MAX_BRIEF_HEAD_BYTES, MAX_BRIEF_HEAD_LINE_BYTES, MAX_BRIEF_HEAD_LINES};
pub use codex_session::codex_hook_is_from_its_panel;
pub use compaction::CompactionPace;
pub use context_use::{AgentContextUse, MAX_CONTEXT_TOKENS};
pub use helpers::{
    HelperState, MAX_ENDED_HELPER_ROWS, MAX_HELPER_NAME_CHARS, MAX_HELPER_ROWS, SessionHelper, SessionHelpers,
};
pub use lifecycle::{
    ReconciledPanelSession, ResolvedSessionFacts, SessionFactsCache, WatchedAgentPanel, WatchedAgentPoll,
    WatchedPanelGitTarget, poll_watched_agent_panels, user_home_for_horizon_root, watched_panel_git_targets,
};
pub(crate) use lifecycle::{WorkLaunch, WorkOwner, valid_observed_session_id};
pub use tokens::TokenTotals;

pub use instructions::InstructionUse;
pub use ledger::{BlockedCause, BlockedKind, HookEvent, RestingTurn, TurnLedger, WaitNotification};
pub use model_in_use::AgentModelInUse;
pub use policy::{AskReason, RestartDecision, RestartEvidence, ResumePolicy, SuspendRecord};
pub use prompt_detail::PromptDetail;
pub use prompt_harmless::classify_prompt_harmless;
pub use repository::{
    MAX_BRANCH_CHARS, MAX_JSONL_LINE_BYTES, MAX_JSONL_SCAN_BYTES, MAX_PULL_REQUEST_NUMBER, PanelGitFacts,
    RawSessionGitFacts, clean_branch_name, format_pull_request, parse_pull_request_number, parse_pull_request_str,
    read_folder_branch, resolve_panel_git_facts,
};
pub use session_pull_requests::{
    MAX_OPEN_PR_CREATE_CALLS, MAX_OPENED_PRS_PER_RESULT, MAX_SESSION_PULL_REQUESTS, PullRequestSource, RepositoryName,
    SessionPullRequest, SessionPullRequests, parse_github_pull_request_url,
};
pub use session_shows::{MAX_SESSION_SHOWS, SessionShow, SessionShows};
pub use store::{ForeignSession, HookInput, PanelMark, StoredWork, WorkStore};
pub(crate) use title::{ClaudeTitleMark, claude_title_mark};
pub use title::{
    MAX_STATE_TITLE_BYTES, TITLE_SETTLE_MILLIS, TitleClaim, TitleState, title_name, title_reports_state,
    title_shows_working_spinner, title_state,
};
pub use transcript::{
    MAX_CODEX_REVIEWER_LINE_BYTES, MAX_CODEX_REVIEWER_SCAN_BYTES, MAX_CODEX_SESSION_META_BYTES, TranscriptSnapshot,
    TurnState, codex_permission_reviewed_by_agent, codex_session_is_interactive, codex_turn_approvals_reviewer,
};

pub const WORK_ROOT_ENV: &str = "HORIZON_WORK_ROOT";
pub const WORK_PANEL_ENV: &str = "HORIZON_WORK_PANEL";
pub const WORK_OWNER_ENV: &str = "HORIZON_WORK_OWNER";
pub const WORK_KIND_ENV: &str = "HORIZON_WORK_KIND";
/// The value of [`WORK_KIND_ENV`] in the launch of a Claude Code panel.
pub(crate) const WORK_KIND_CLAUDE: &str = "claude";
pub const WORK_EXECUTABLE_ENV: &str = "HORIZON_WORK_EXECUTABLE";
pub const WORK_RESTORED_SESSION_ENV: &str = "HORIZON_WORK_RESTORED_SESSION";
/// The terminal session of a Codex panel. The shell of the launch writes it,
/// because Horizon does not know the number before the shell runs.
pub const WORK_SESSION_ENV: &str = "HORIZON_WORK_SESSION";
pub const HOOK_COMMAND: &str = "\"${HORIZON_WORK_EXECUTABLE}\" --agent-work-hook";
/// Comes after [`HOOK_COMMAND`] in the hook of Claude Code for the end of a session, which has less time than the others.
pub const SESSION_END_ARGUMENT: &str = "session-end";
pub const HOOK_SHELL: &str = "bash";
/// The Pi extension of the work plugin, relative to the plugin folder.
pub const PI_EXTENSION_FILE: &str = "pi/horizon-work.ts";
pub(crate) const WORK_ENV_KEYS: [&str; 7] = [
    WORK_ROOT_ENV,
    WORK_PANEL_ENV,
    WORK_OWNER_ENV,
    WORK_KIND_ENV,
    WORK_EXECUTABLE_ENV,
    WORK_RESTORED_SESSION_ENV,
    WORK_SESSION_ENV,
];

#[cfg(all(test, unix))]
pub(crate) use startup::StartupPlan;
