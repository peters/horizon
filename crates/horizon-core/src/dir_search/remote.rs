//! Git `origin` remote URL extraction and parsing.
//!
//! Parsed remotes are display and search text only, never a trusted identity.
//! Any user, password or token component in a URL is discarded before anything
//! is kept.

use url::Url;

/// Maximum length of a remote URL accepted for parsing.
const MAX_REMOTE_URL_BYTES: usize = 2048;

/// Host, owner and repository name parsed from a checkout's `origin` remote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteName {
    pub host: String,
    pub owner: String,
    pub repo: String,
}

impl RemoteName {
    /// Formatted `owner/repo` string for display and matching.
    #[must_use]
    pub fn owner_repo(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

/// Extract the raw `url` value from the `[remote "origin"]` section of a Git
/// config file.
pub(crate) fn origin_url(config: &str) -> Option<String> {
    let mut inside = false;
    for line in config.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[') {
            // The section name is case-insensitive in Git; the subsection name is not.
            let header = header.trim_end_matches(']');
            inside = header.split_once('"').is_some_and(|(section, rest)| {
                section.trim().eq_ignore_ascii_case("remote") && rest.trim_end_matches('"') == "origin"
            });
        } else if inside
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            return Some(value.trim().to_owned());
        }
    }
    None
}

/// Parse an `origin` remote URL into [`RemoteName`].
///
/// Accepts `https://`, `ssh://`, and scp-like `git@host:owner/repo(.git)`
/// forms. Drops any user, password or token component before returning.
/// Returns `None` for any other scheme, malformed input, or unsafe text.
#[must_use]
pub fn parse_remote_url(raw: &str) -> Option<RemoteName> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_REMOTE_URL_BYTES
        || trimmed.starts_with('-')
        || trimmed.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return None;
    }

    if trimmed.contains("://") {
        parse_scheme_url(trimmed)
    } else {
        parse_scp_url(trimmed)
    }
}

fn parse_scheme_url(trimmed: &str) -> Option<RemoteName> {
    // Reject dot-segments in the raw path before `Url::parse` normalizes them.
    let (_, after_scheme) = trimmed.split_once("://")?;
    let (_, raw_path) = after_scheme.split_once('/')?;
    if raw_path.split('/').any(|seg| seg == "." || seg == "..") {
        return None;
    }

    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "https" | "ssh") {
        return None;
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return None;
    }

    // `host_str()` excludes username, password and port.
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !is_valid_host(&host) {
        return None;
    }

    let (owner, repo) = parse_owner_repo(parsed.path())?;
    Some(RemoteName { host, owner, repo })
}

fn parse_scp_url(trimmed: &str) -> Option<RemoteName> {
    let (before_at, after_at) = trimmed.rsplit_once('@')?;
    if before_at.is_empty() || before_at.contains('/') || before_at.contains('\\') || before_at.contains("::") {
        return None;
    }

    let (raw_host, raw_path) = after_at.split_once(':')?;
    let host = raw_host.to_ascii_lowercase();
    if !is_valid_host(&host) {
        return None;
    }

    let (owner, repo) = parse_owner_repo(raw_path)?;
    Some(RemoteName { host, owner, repo })
}

fn is_valid_host(host: &str) -> bool {
    if host.is_empty() || host.starts_with('-') || host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        return !inner.is_empty()
            && inner
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || matches!(byte, b':' | b'.'));
    }
    host.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
}

fn parse_owner_repo(raw_path: &str) -> Option<(String, String)> {
    let path = raw_path.strip_prefix('/').unwrap_or(raw_path);
    let path = path.strip_suffix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() < 2 {
        return None;
    }
    if !segments.iter().all(|seg| is_valid_segment(seg)) {
        return None;
    }
    let (&repo, owner_parts) = segments.split_last()?;
    Some((owner_parts.join("/"), repo.to_owned()))
}

fn is_valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, '\\' | ':' | '?' | '#' | '@'))
}

#[cfg(test)]
mod tests {
    use super::{RemoteName, origin_url, parse_remote_url};

    #[test]
    fn origin_url_reads_only_origin_section() {
        let config = "[core]\n\turl = nope\n[remote \"upstream\"]\n\turl = https://x/up.git\n\
                      [remote \"origin\"]\n\tfetch = +refs/heads/*\n\turl = git@github.com:acme/web.git\n";
        assert_eq!(origin_url(config).as_deref(), Some("git@github.com:acme/web.git"));
        assert_eq!(origin_url("[core]\n"), None);
        assert_eq!(
            origin_url("[REMOTE \"origin\"]\n\tURL = https://github.com/acme/web\n").as_deref(),
            Some("https://github.com/acme/web"),
            "section and key names are case-insensitive"
        );
        assert_eq!(
            origin_url("[remote \"Origin\"]\n\turl = x\n"),
            None,
            "the remote's name is exact"
        );
    }

    #[test]
    fn parses_https_ssh_and_scp_forms() {
        let expected = RemoteName {
            host: "github.com".to_string(),
            owner: "acme".to_string(),
            repo: "parking-web".to_string(),
        };
        for raw in [
            "https://github.com/acme/parking-web.git",
            "https://github.com/acme/parking-web",
            "https://github.com/acme/parking-web/",
            "https://github.com:443/acme/parking-web.git",
            "ssh://git@github.com/acme/parking-web.git",
            "ssh://git@github.com:22/acme/parking-web.git",
            "ssh://git@github.com/acme/parking-web",
            "git@github.com:acme/parking-web.git",
            "git@github.com:acme/parking-web",
            "git@github.com:/acme/parking-web.git",
            "  git@GitHub.COM:acme/parking-web.git  ",
        ] {
            assert_eq!(parse_remote_url(raw), Some(expected.clone()), "input: {raw}");
        }
        assert_eq!(expected.owner_repo(), "acme/parking-web");
    }

    #[test]
    fn parses_nested_group_owners() {
        assert_eq!(
            parse_remote_url("ssh://git@gitlab.example.com:2222/team/sub/app.git"),
            Some(RemoteName {
                host: "gitlab.example.com".to_string(),
                owner: "team/sub".to_string(),
                repo: "app".to_string(),
            })
        );
    }

    #[test]
    fn drops_credentials_before_returning() {
        let expected = RemoteName {
            host: "github.com".to_string(),
            owner: "acme".to_string(),
            repo: "parking-web".to_string(),
        };
        for raw in [
            "https://oauth2:secret-token-123@github.com/acme/parking-web.git",
            "https://secret-token-123@github.com/acme/parking-web.git",
            "ssh://alice:password123@github.com:22/acme/parking-web.git",
            "alice:password123@github.com:acme/parking-web.git",
        ] {
            let parsed = parse_remote_url(raw).expect("valid remote");
            assert_eq!(parsed, expected, "input: {raw}");
            assert!(!parsed.host.contains("secret"));
            assert!(!parsed.host.contains("password"));
            assert!(!parsed.owner.contains("alice"));
        }
    }

    #[test]
    fn rejects_odd_unsafe_and_unsupported_inputs() {
        let long_url = format!("https://github.com/acme/{}", "a".repeat(3000));
        for raw in [
            "",
            "   ",
            "-oProxyCommand=x",
            "ext::sh -c id",
            "ext::git@github.com:acme/web.git",
            "file:///tmp/acme/web",
            "http://github.com/acme/web.git",
            "git://github.com/acme/web.git",
            "https://github.com/only-one",
            "https://github.com/acme/../secret",
            "https://github.com/acme/web?token=secret",
            "https://github.com/acme/web#frag",
            "https://-bad.example.com/acme/web",
            "git@-bad.example.com:acme/web.git",
            "git@github.com:acme/web with spaces.git",
            "git@github.com:acme/web\n.git",
            "C:\\code\\repo",
            "github.com:acme/web.git",
            long_url.as_str(),
        ] {
            assert_eq!(parse_remote_url(raw), None, "should reject: {raw}");
        }
    }
}
