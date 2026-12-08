//! Clone source parsing and clone destination checks.
//!
//! Trust boundary (kept in step with `docs/architecture/repo-clone.md` and
//! `docs/review/trust-boundaries/repo-clone.md`):
//! - Typed or pasted text, destination paths, and existing `.git/config` files
//!   are untrusted.
//! - Only `https` and `ssh` transports are accepted; credentialed URLs, flags,
//!   control characters, `ext::`, `file:`, `fd::`, `..`, and empty segments are
//!   refused, and clone URLs are rebuilt from validated parts.
//! - Destination checks require an absolute path with a plain folder name, no
//!   `.git` component, and a parent that exists or is creatable one level deep,
//!   and read `.git/config` only as a non-symlink regular file up to 256 KiB.

pub mod destination;
pub mod source;

pub use destination::{DestinationError, DestinationState, check_destination, default_destination, suggest_clone_root};
pub use source::{
    CloneSource, CloneTransport, CloneUrl, DEFAULT_GITHUB_HOST, MAX_HOST_LEN, MAX_OWNER_LEN, MAX_REPO_LEN,
    MAX_SOURCE_INPUT_LEN, parse_clone_source, parse_clone_source_with_shorthand,
};

#[cfg(test)]
mod tests;
