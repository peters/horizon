//! Repository clone engine: clone source parsing, destination checks, GitHub
//! repository listing through `gh`, local repository matching, and background
//! clone jobs.
//!
//! Trust boundary (kept in step with `docs/architecture/repo-clone.md` and
//! `docs/review/trust-boundaries/repo-clone.md`):
//! - Typed/pasted text, `gh` output, `git` stderr, destination paths, and
//!   existing `.git/config` files are untrusted.
//! - Only `https` and `ssh` transports are accepted; credentialed URLs, flags,
//!   control characters, `ext::`, `file:`, `fd::`, `..`, and empty segments are
//!   refused, and clone URLs are rebuilt from validated parts.
//! - All `gh` and `git` processes run on worker threads in their own process
//!   groups with separate arguments (never through a shell), bounded output and
//!   time limits per `gh` page call, non-interactive prompts for clones, and
//!   safe partial cleanup that never removes a pre-existing directory.

mod child;
pub mod destination;
pub mod flow;
pub mod github;
pub mod job;
mod progress;
mod prompts;
pub mod source;

pub use child::resolve_program;
pub use destination::{
    DestinationError, DestinationState, MAX_NEW_PARENT_FOLDERS, check_destination, default_destination,
    suggest_clone_root,
};
pub use flow::{
    CloneEffect, CloneStep, CloneStepEvent, ConfirmAction, DestinationCheckState, GitHubRepoRow, GitHubSectionStatus,
    MAX_GITHUB_ROWS, PastedCloneRow, can_retry_clone_error, choose_clone_root, clone_error_line,
    clone_root_from_destination, confirm_action_label, default_clone_destination, destination_reason,
    github_section_rows, github_section_status, pasted_clone_row, progress_label, resolve_destination_input,
    same_clone_source, same_remote_repo, source_matches_remote, step_title,
};
pub use github::{
    DEFAULT_GH_MAX_OUTPUT_BYTES, DEFAULT_GH_MAX_PAGES, DEFAULT_GH_MAX_REPOS, DEFAULT_GH_PAGE_SIZE, DEFAULT_GH_TIMEOUT,
    GhCall, GhClient, GhError, GhListResult, GhRepo, GhStatus, RepoList, match_repos, spawn_repo_list,
    spawn_repo_list_with_client,
};
pub(crate) use github::{classify_call_failure, spawn_gh_call};
pub use job::{
    CloneError, CloneEvent, CloneJob, CloneJobOptions, ClonePhase, CloneProgress, DEFAULT_STALL_TIMEOUT,
    parse_progress_line,
};
pub use source::{
    CloneSource, CloneTransport, CloneUrl, DEFAULT_GITHUB_HOST, MAX_HOST_LEN, MAX_OWNER_LEN, MAX_REPO_LEN,
    MAX_SOURCE_INPUT_LEN, parse_clone_source, parse_clone_source_with_shorthand,
};

#[cfg(test)]
mod tests;
