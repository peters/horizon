//! Clone source parsing, clone destination checks, GitHub repository listing
//! through `gh`, and local repository matching.
//!
//! Trust boundary (kept in step with `docs/architecture/repo-clone.md` and
//! `docs/review/trust-boundaries/repo-clone.md`):
//! - Typed or pasted text, `gh` output, destination paths, and existing
//!   `.git/config` files are untrusted.
//! - Only `https` and `ssh` transports are accepted; credentialed URLs, flags,
//!   control characters, `ext::`, `file:`, `fd::`, `..`, and empty segments are
//!   refused, and clone URLs are rebuilt from validated parts.
//! - Destination checks require an absolute path with a plain folder name, no
//!   `.git` component in any letter case, and a parent that exists or is
//!   creatable one level deep, and read `.git/config` only as a non-symlink
//!   regular file up to 256 KiB.
//! - All `gh` processes run on worker threads in their own process groups with
//!   separate arguments (never through a shell) and bounded output and time
//!   limits per page call.

mod child;
pub mod destination;
pub mod github;
pub mod source;

pub use child::resolve_program;
pub use destination::{DestinationError, DestinationState, check_destination, default_destination, suggest_clone_root};
pub use github::{
    DEFAULT_GH_MAX_OUTPUT_BYTES, DEFAULT_GH_MAX_PAGES, DEFAULT_GH_MAX_REPOS, DEFAULT_GH_PAGE_SIZE, DEFAULT_GH_TIMEOUT,
    GhClient, GhError, GhListResult, GhRepo, GhStatus, RepoList, match_repos, spawn_repo_list,
    spawn_repo_list_with_client,
};
pub use source::{
    CloneSource, CloneTransport, CloneUrl, DEFAULT_GITHUB_HOST, MAX_HOST_LEN, MAX_OWNER_LEN, MAX_REPO_LEN,
    MAX_SOURCE_INPUT_LEN, parse_clone_source, parse_clone_source_with_shorthand,
};

#[cfg(test)]
mod tests;
