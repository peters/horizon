//! Parsing and validation of Git clone sources.
//!
//! All input is treated as untrusted. Only `https` and `ssh` transports are
//! accepted, credentials in URLs are refused without being stored or logged,
//! and the clone URL passed to `git` is rebuilt from validated host, owner,
//! and repository parts.

/// Maximum byte length of raw text accepted by [`parse_clone_source`].
pub const MAX_SOURCE_INPUT_LEN: usize = 512;

/// Maximum byte length of a hostname.
pub const MAX_HOST_LEN: usize = 253;

/// Maximum byte length of an owner segment.
pub const MAX_OWNER_LEN: usize = 100;

/// Maximum byte length of a repository name segment.
pub const MAX_REPO_LEN: usize = 100;

/// Default host used for `owner/repo` shorthand and `gh repo clone`.
pub const DEFAULT_GITHUB_HOST: &str = "github.com";

/// Transport protocol used to clone a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CloneTransport {
    Https,
    Ssh,
}

/// Rebuilt clone URL guaranteed to use an allowed transport and validated parts.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CloneUrl {
    Https(String),
    Ssh(String),
}

impl CloneUrl {
    /// Returns the rebuilt URL string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Https(url) | Self::Ssh(url) => url.as_str(),
        }
    }

    /// Returns the transport protocol of this URL.
    #[must_use]
    pub const fn transport(&self) -> CloneTransport {
        match self {
            Self::Https(_) => CloneTransport::Https,
            Self::Ssh(_) => CloneTransport::Ssh,
        }
    }
}

/// Validated repository clone target with a rebuilt URL.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CloneSource {
    pub host: String,
    pub owner: String,
    pub repo: String,
    pub url: CloneUrl,
}

impl CloneSource {
    /// Builds a [`CloneSource`] from raw parts after validating each part.
    ///
    /// Strips a single trailing `.git` suffix from `repo` when present and
    /// rebuilds [`CloneUrl`] from the validated parts.
    #[must_use]
    pub fn from_parts(host: &str, owner: &str, repo: &str, transport: CloneTransport) -> Option<Self> {
        let host_lower = host.to_ascii_lowercase();
        if !is_valid_host(&host_lower) {
            return None;
        }
        let repo_clean = strip_git_suffix(repo);
        if !is_valid_owner(owner) || !is_valid_repo(repo_clean) {
            return None;
        }
        let url = rebuild_url(&host_lower, owner, repo_clean, transport);
        Some(Self {
            host: host_lower,
            owner: owner.to_owned(),
            repo: repo_clean.to_owned(),
            url,
        })
    }

    /// Returns a copy of this source with its URL rebuilt for `transport`.
    #[must_use]
    pub fn with_transport(&self, transport: CloneTransport) -> Self {
        Self {
            host: self.host.clone(),
            owner: self.owner.clone(),
            repo: self.repo.clone(),
            url: rebuild_url(&self.host, &self.owner, &self.repo, transport),
        }
    }

    /// Returns `owner/repo` built from the validated segments.
    #[must_use]
    pub fn owner_repo(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    /// Returns `true` when both sources refer to the same host, owner, and
    /// repository regardless of transport or ASCII letter case.
    #[must_use]
    pub fn same_repository(&self, other: &Self) -> bool {
        self.host.eq_ignore_ascii_case(&other.host)
            && self.owner.eq_ignore_ascii_case(&other.owner)
            && self.repo.eq_ignore_ascii_case(&other.repo)
    }
}

/// Parses a pasted or typed clone source without accepting `owner/repo`
/// shorthand.
///
/// Accepts `https://host/owner/repo(.git)`, `ssh://git@host/owner/repo(.git)`,
/// `git@host:owner/repo(.git)`, `git clone <url>`, and `gh repo clone <target>`.
/// Use [`parse_clone_source_with_shorthand`] when the caller has already
/// checked that the text is not a local path.
#[must_use]
pub fn parse_clone_source(text: &str) -> Option<CloneSource> {
    parse_clone_source_with_shorthand(text, false)
}

/// Parses a pasted or typed clone source, optionally accepting `owner/repo`
/// shorthand (which resolves to `github.com`).
#[must_use]
pub fn parse_clone_source_with_shorthand(text: &str, allow_shorthand: bool) -> Option<CloneSource> {
    if text.is_empty() || text.len() > MAX_SOURCE_INPUT_LEN {
        return None;
    }
    if text.chars().any(char::is_control) {
        return None;
    }

    let trimmed = text.trim_matches(' ');
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return None;
    }

    if let Some(target) = strip_git_clone_prefix(trimmed) {
        return parse_target_token(target, false);
    }
    if let Some(target) = strip_gh_repo_clone_prefix(trimmed) {
        return parse_target_token(target, true);
    }

    if trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    parse_target_token(trimmed, allow_shorthand)
}

fn strip_git_clone_prefix(text: &str) -> Option<&str> {
    let mut parts = text.split(' ').filter(|part| !part.is_empty());
    if parts.next() != Some("git") || parts.next() != Some("clone") {
        return None;
    }
    let target = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some(target)
}

fn strip_gh_repo_clone_prefix(text: &str) -> Option<&str> {
    let mut parts = text.split(' ').filter(|part| !part.is_empty());
    if parts.next() != Some("gh") || parts.next() != Some("repo") || parts.next() != Some("clone") {
        return None;
    }
    let target = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some(target)
}

fn parse_target_token(token: &str, allow_shorthand: bool) -> Option<CloneSource> {
    if token.is_empty() || token.starts_with('-') {
        return None;
    }
    if token
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, '\\' | '?' | '#'))
    {
        return None;
    }

    let lower = token.to_ascii_lowercase();
    for forbidden in ["ext::", "file:", "fd::", "http://", "git://", "ftp://", "ftps://"] {
        if lower.starts_with(forbidden) {
            return None;
        }
    }

    if let Some(rest) = strip_ascii_prefix(token, "https://") {
        return parse_https(rest);
    }
    if let Some(rest) = strip_ascii_prefix(token, "ssh://") {
        return parse_ssh_uri(rest);
    }
    if let Some(rest) = token.strip_prefix("git@") {
        return parse_scp_ssh(rest);
    }
    if allow_shorthand && !token.contains(':') && !token.contains('@') {
        let (owner, repo) = split_owner_repo(token)?;
        return CloneSource::from_parts(DEFAULT_GITHUB_HOST, owner, repo, CloneTransport::Https);
    }
    None
}

fn strip_ascii_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &text[prefix.len()..])
}

fn parse_https(rest: &str) -> Option<CloneSource> {
    let (authority, path) = rest.split_once('/')?;
    // Refuse userinfo (passwords or tokens) and non-standard ports.
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        return None;
    }
    let (owner, repo) = split_owner_repo(path)?;
    CloneSource::from_parts(authority, owner, repo, CloneTransport::Https)
}

fn parse_ssh_uri(rest: &str) -> Option<CloneSource> {
    let (authority, path) = rest.split_once('/')?;
    let (user, host) = authority.split_once('@')?;
    // Only `git@host` is accepted; any `:` in userinfo (password) or host is refused.
    if user != "git" || host.is_empty() || host.contains('@') || host.contains(':') {
        return None;
    }
    let (owner, repo) = split_owner_repo(path)?;
    CloneSource::from_parts(host, owner, repo, CloneTransport::Ssh)
}

fn parse_scp_ssh(rest: &str) -> Option<CloneSource> {
    let (host, path) = rest.split_once(':')?;
    if host.is_empty() || host.contains('@') || host.contains('/') || host.contains(':') {
        return None;
    }
    if path.starts_with('/') {
        return None;
    }
    let (owner, repo) = split_owner_repo(path)?;
    CloneSource::from_parts(host, owner, repo, CloneTransport::Ssh)
}

fn split_owner_repo(path: &str) -> Option<(&str, &str)> {
    let path = path.strip_suffix('/').unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    Some((owner, repo))
}

fn strip_git_suffix(repo: &str) -> &str {
    repo.strip_suffix(".git").unwrap_or(repo)
}

/// Validates a lowercase hostname (`github.com`, `git.example.org`, etc.).
#[must_use]
fn is_valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > MAX_HOST_LEN || !host.contains('.') {
        return false;
    }
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Validates a repository owner segment (`[A-Za-z0-9._-]`, sane length).
#[must_use]
fn is_valid_owner(owner: &str) -> bool {
    is_valid_segment(owner, MAX_OWNER_LEN) && !owner.starts_with('.')
}

/// Validates a repository name segment (`[A-Za-z0-9._-]`, sane length).
#[must_use]
fn is_valid_repo(repo: &str) -> bool {
    is_valid_segment(repo, MAX_REPO_LEN)
}

fn is_valid_segment(segment: &str, max_len: usize) -> bool {
    if segment.is_empty() || segment.len() > max_len {
        return false;
    }
    if segment == "." || segment == ".." || segment.contains("..") || segment.starts_with('-') {
        return false;
    }
    segment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn rebuild_url(host: &str, owner: &str, repo: &str, transport: CloneTransport) -> CloneUrl {
    match transport {
        CloneTransport::Https => CloneUrl::Https(format!("https://{host}/{owner}/{repo}.git")),
        CloneTransport::Ssh => CloneUrl::Ssh(format!("git@{host}:{owner}/{repo}.git")),
    }
}
