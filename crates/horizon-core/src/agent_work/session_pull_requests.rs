//! In-memory tracking of every pull request linked or opened during an agent session.
//!
//! A transcript `pr-link` record proves only that a session mentioned a pull request.
//! Opening a pull request requires a shell tool call whose command runs `gh pr create`
//! and a matching non-error tool result that prints a `https://github.com/<owner>/<name>/pull/<n>`
//! address. All repository names and pull-request lists stay in memory only.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use super::repository::{MAX_PULL_REQUEST_NUMBER, clean_branch_name};

mod command;
mod tracker;

pub(super) use tracker::{PrCreateTracker, apply_jsonl_pull_requests, record_timestamp_ms};

/// Maximum number of pull requests retained per session.
pub const MAX_SESSION_PULL_REQUESTS: usize = 64;

/// Maximum number of in-flight `gh pr create` tool calls tracked per transcript scan.
pub const MAX_OPEN_PR_CREATE_CALLS: usize = 16;

/// Maximum number of pull-request addresses accepted from a single `gh pr create` result.
pub const MAX_OPENED_PRS_PER_RESULT: usize = 4;

const MAX_OWNER_LEN: usize = 39;
const MAX_REPO_NAME_LEN: usize = 100;
const GITHUB_URL_PREFIX: &str = "https://github.com/";

/// Validated GitHub `owner/name` repository identifier kept in memory only.
///
/// Equality and hashing ignore ASCII case while preserving the first observed spelling.
#[derive(Clone, Debug)]
pub struct RepositoryName {
    raw: String,
    slash: usize,
}

impl RepositoryName {
    /// Parses and validates an `owner/name` repository name.
    ///
    /// Rules: `owner` is 1..=39 bytes of `[A-Za-z0-9-]`, and `name` is 1..=100 bytes
    /// of `[A-Za-z0-9._-]` other than `.` or `..`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let (owner, name) = raw.split_once('/')?;
        Self::from_parts(owner, name)
    }

    #[must_use]
    fn from_parts(owner: &str, name: &str) -> Option<Self> {
        if !valid_owner(owner) || !valid_repo_name(name) {
            return None;
        }
        let mut raw = String::with_capacity(owner.len() + 1 + name.len());
        raw.push_str(owner);
        raw.push('/');
        raw.push_str(name);
        Some(Self {
            raw,
            slash: owner.len(),
        })
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    #[must_use]
    pub fn owner(&self) -> &str {
        &self.raw[..self.slash]
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.raw[self.slash + 1..]
    }
}

impl fmt::Display for RepositoryName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

impl PartialEq for RepositoryName {
    fn eq(&self, other: &Self) -> bool {
        self.raw.eq_ignore_ascii_case(&other.raw)
    }
}

impl Eq for RepositoryName {}

impl Hash for RepositoryName {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for byte in self.raw.bytes() {
            state.write_u8(byte.to_ascii_lowercase());
        }
        state.write_u8(0xff);
    }
}

fn valid_owner(owner: &str) -> bool {
    (1..=MAX_OWNER_LEN).contains(&owner.len()) && owner.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn valid_repo_name(name: &str) -> bool {
    (1..=MAX_REPO_NAME_LEN).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Strength of evidence that a session is associated with a pull request.
///
/// Ordered so `Opened` upgrades `Linked` and `Linked` never downgrades `Opened`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PullRequestSource {
    Linked,
    Opened,
}

/// One pull request observed in a session transcript, hook, or session store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionPullRequest {
    pub repository: Option<RepositoryName>,
    pub number: u64,
    pub branch: Option<String>,
    pub first_seen_at_ms: Option<i64>,
    pub source: PullRequestSource,
}

/// Bounded in-memory list of pull requests observed in one session.
///
/// Uses copy-on-write sharing (`Arc`) so cloning and comparing unchanged facts
/// on each worker poll stays O(1).
#[derive(Clone, Debug, Default)]
pub struct SessionPullRequests {
    entries: Option<Arc<Vec<SessionPullRequest>>>,
}

impl PartialEq for SessionPullRequests {
    fn eq(&self, other: &Self) -> bool {
        match (&self.entries, &other.entries) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (Some(a), None) => a.is_empty(),
            (None, Some(b)) => b.is_empty(),
        }
    }
}

impl Eq for SessionPullRequests {}

impl<'a> IntoIterator for &'a SessionPullRequests {
    type Item = &'a SessionPullRequest;
    type IntoIter = std::slice::Iter<'a, SessionPullRequest>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl SessionPullRequests {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries().is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries().len()
    }

    #[must_use]
    pub fn entries(&self) -> &[SessionPullRequest] {
        self.entries.as_deref().map_or(&[], Vec::as_slice)
    }

    pub fn iter(&self) -> std::slice::Iter<'_, SessionPullRequest> {
        self.entries().iter()
    }

    /// Records a pull request, updating an existing entry or inserting a new one
    /// within [`MAX_SESSION_PULL_REQUESTS`].
    pub fn record(
        &mut self,
        repository: Option<RepositoryName>,
        number: u64,
        branch: Option<&str>,
        first_seen_at_ms: Option<i64>,
        source: PullRequestSource,
    ) {
        if !(1..=MAX_PULL_REQUEST_NUMBER).contains(&number) {
            return;
        }
        let branch = branch.and_then(clean_branch_name);
        let existing_idx = self.find_match(repository.as_ref(), number);
        if let Some(idx) = existing_idx {
            let existing = &self.entries()[idx];
            let needs_repo = existing.repository.is_none() && repository.is_some();
            let needs_source = source > existing.source;
            let needs_branch = existing.branch.is_none() && branch.is_some();
            let needs_time = existing.first_seen_at_ms.is_none() && first_seen_at_ms.is_some();
            if !needs_repo && !needs_source && !needs_branch && !needs_time {
                return;
            }
            let list = self.entries_mut();
            let entry = &mut list[idx];
            if entry.repository.is_none() {
                entry.repository = repository;
            }
            if source > entry.source {
                entry.source = source;
            }
            if entry.branch.is_none() {
                entry.branch = branch;
            }
            if entry.first_seen_at_ms.is_none() {
                entry.first_seen_at_ms = first_seen_at_ms;
            }
            return;
        }

        let list = self.entries_mut();
        if list.len() >= MAX_SESSION_PULL_REQUESTS {
            let evict_idx = list
                .iter()
                .position(|entry| entry.source == PullRequestSource::Linked)
                .unwrap_or(0);
            list.remove(evict_idx);
        }
        list.push(SessionPullRequest {
            repository,
            number,
            branch,
            first_seen_at_ms,
            source,
        });
    }

    /// Merges all entries from `other` into `self`.
    pub fn merge_from(&mut self, other: &Self) {
        if other.is_empty() {
            return;
        }
        if self.is_empty() {
            self.entries.clone_from(&other.entries);
            return;
        }
        for entry in other.entries() {
            self.record(
                entry.repository.clone(),
                entry.number,
                entry.branch.as_deref(),
                entry.first_seen_at_ms,
                entry.source,
            );
        }
    }

    fn find_match(&self, repository: Option<&RepositoryName>, number: u64) -> Option<usize> {
        let entries = self.entries();
        if let Some(repo) = repository {
            if let Some(idx) = entries
                .iter()
                .position(|entry| entry.number == number && entry.repository.as_ref() == Some(repo))
            {
                return Some(idx);
            }
            return entries
                .iter()
                .position(|entry| entry.number == number && entry.repository.is_none());
        }
        let mut single_match = None;
        let mut match_count = 0usize;
        let mut repo_less_match = None;
        for (idx, entry) in entries.iter().enumerate() {
            if entry.number == number {
                match_count += 1;
                single_match = Some(idx);
                if entry.repository.is_none() && repo_less_match.is_none() {
                    repo_less_match = Some(idx);
                }
            }
        }
        if match_count == 1 {
            single_match
        } else {
            repo_less_match
        }
    }

    fn entries_mut(&mut self) -> &mut Vec<SessionPullRequest> {
        let arc = self.entries.get_or_insert_with(|| Arc::new(Vec::new()));
        Arc::make_mut(arc)
    }
}

/// Parses a strict `https://github.com/<owner>/<name>/pull/<n>` address.
///
/// Allows only an optional `/files` or `/commits` segment and an optional
/// query (`?...`) or fragment (`#...`). Rejects credentials, ports, other
/// schemes, and other hosts.
#[must_use]
pub fn parse_github_pull_request_url(raw: &str) -> Option<(RepositoryName, u64)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let rest = trimmed.strip_prefix(GITHUB_URL_PREFIX)?;
    let path = rest.split(['?', '#']).next()?;
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let name = parts.next()?;
    if parts.next()? != "pull" {
        return None;
    }
    let num_str = parts.next()?;
    if num_str.is_empty() || num_str.starts_with('0') || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = num_str
        .parse::<u64>()
        .ok()
        .filter(|v| (1..=MAX_PULL_REQUEST_NUMBER).contains(v))?;
    match parts.next() {
        None => {}
        Some("") if parts.next().is_none() => {}
        Some("files" | "commits") => match parts.next() {
            None => {}
            Some("") if parts.next().is_none() => {}
            _ => return None,
        },
        _ => return None,
    }
    let repository = RepositoryName::from_parts(owner, name)?;
    Some((repository, number))
}

/// Extracts at most [`MAX_OPENED_PRS_PER_RESULT`] strict GitHub pull-request
/// addresses from shell tool output text.
#[must_use]
fn extract_github_pull_request_urls(text: &str) -> Vec<(RepositoryName, u64)> {
    let mut found = Vec::new();
    let bytes = text.as_bytes();
    let mut search_from = 0usize;
    while search_from < text.len() && found.len() < MAX_OPENED_PRS_PER_RESULT {
        let Some(rel) = text[search_from..].find(GITHUB_URL_PREFIX) else {
            break;
        };
        let start = search_from + rel;
        search_from = start + GITHUB_URL_PREFIX.len();
        if start > 0 && !valid_url_preceding_byte(bytes[start - 1]) {
            continue;
        }
        let mut end = search_from;
        while end < bytes.len() && !is_url_stop_byte(bytes[end]) {
            end += 1;
        }
        let candidate = text[start..end].trim_end_matches(['.', ':', '!', ',']);
        if let Some(parsed) = parse_github_pull_request_url(candidate) {
            found.push(parsed);
        }
    }
    found
}

fn valid_url_preceding_byte(b: u8) -> bool {
    b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'(' | b'[' | b'<' | b'`' | b',' | b';')
}

fn is_url_stop_byte(b: u8) -> bool {
    b.is_ascii_whitespace()
        || b.is_ascii_control()
        || matches!(
            b,
            b'"' | b'\'' | b'<' | b'>' | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'`' | b',' | b';' | b'\\'
        )
}

#[cfg(test)]
mod tests;
