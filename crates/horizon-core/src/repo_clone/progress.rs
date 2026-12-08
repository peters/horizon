//! Progress line parsing and stderr error classification for repository clones.

use super::child::sanitize_untrusted_text;

const MAX_ERROR_CHARS: usize = 200;

/// Phase reported by `git clone --progress`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClonePhase {
    CountingObjects,
    CompressingObjects,
    ReceivingObjects,
    ResolvingDeltas,
    UpdatingFiles,
}

/// Parsed progress update from `git clone --progress`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloneProgress {
    pub phase: ClonePhase,
    pub percent: Option<u8>,
}

/// Typed failure reason for a clone job.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CloneError {
    #[error("authentication required")]
    AuthRequired,
    #[error("repository not found")]
    NotFound,
    #[error("destination already exists")]
    DestinationExists,
    #[error("network error")]
    Network,
    #[error("clone cancelled")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

/// Sanitizes untrusted clone error text for display.
#[must_use]
pub(crate) fn sanitize_clone_error(raw: &str) -> String {
    sanitize_untrusted_text(raw, MAX_ERROR_CHARS)
}

/// Parses one line of `git clone --progress` stderr output.
#[must_use]
pub fn parse_progress_line(line: &str) -> Option<CloneProgress> {
    let trimmed = line.trim();
    let body = trimmed.strip_prefix("remote:").map_or(trimmed, str::trim);
    let (label, rest) = body.split_once(':')?;
    let phase = match label.trim() {
        "Counting objects" => ClonePhase::CountingObjects,
        "Compressing objects" => ClonePhase::CompressingObjects,
        "Receiving objects" => ClonePhase::ReceivingObjects,
        "Resolving deltas" => ClonePhase::ResolvingDeltas,
        "Updating files" | "Checking out files" => ClonePhase::UpdatingFiles,
        _ => return None,
    };
    let percent = extract_percent(rest);
    Some(CloneProgress { phase, percent })
}

fn extract_percent(rest: &str) -> Option<u8> {
    let pct_index = rest.find('%')?;
    let before = rest[..pct_index].trim_end();
    let digits_start = before.rfind(|ch: char| !ch.is_ascii_digit()).map_or(0, |idx| idx + 1);
    let digits = &before[digits_start..];
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u8>().ok().map(|value| value.min(100))
}

/// Classifies untrusted stderr output from a failed clone into a typed
/// [`CloneError`], sanitizing any fallback message.
#[must_use]
pub(crate) fn classify_clone_error(raw_stderr: &str) -> CloneError {
    // Look for the patterns in the full text: progress lines can fill the start, and the
    // message for the person has a length limit.
    let lower = raw_stderr.to_ascii_lowercase();

    if lower.contains("already exists and is not an empty directory") {
        return CloneError::DestinationExists;
    }

    if [
        "authentication failed",
        "permission denied (publickey",
        "could not read username",
        "could not read password",
        "terminal prompts disabled",
        "invalid username or password",
        "invalid username or token",
        "not logged into any github hosts",
        "gh auth login",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return CloneError::AuthRequired;
    }

    if [
        "repository not found",
        "does not appear to be a git repository",
        "could not resolve to a repository",
        "remote: not found",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return CloneError::NotFound;
    }

    if [
        "could not resolve host",
        "connection refused",
        "connection reset",
        "network is unreachable",
        "timed out",
        "failed to connect",
        "could not connect",
        "temporary failure in name resolution",
        "unable to access",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return CloneError::Network;
    }

    let sanitized = sanitize_clone_error(&error_lines(raw_stderr));
    if sanitized.is_empty() {
        CloneError::Other("clone failed".to_owned())
    } else {
        CloneError::Other(sanitized)
    }
}

/// The lines of `raw_stderr` that are not progress lines. When each line is a progress
/// line, the full text is the result.
fn error_lines(raw_stderr: &str) -> String {
    let lines: Vec<&str> = raw_stderr
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|line| !line.is_empty() && parse_progress_line(line).is_none())
        .collect();
    if lines.is_empty() {
        raw_stderr.to_owned()
    } else {
        lines.join("\n")
    }
}
