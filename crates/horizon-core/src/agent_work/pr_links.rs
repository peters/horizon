//! Bounded in-memory tracking of pull requests linked by a Claude Code session.
//!
//! Claude Code writes `{"type":"pr-link","prNumber":...,"prUrl":...,"prRepository":...,"timestamp":...}`
//! records to its JSONL transcript. This module parses those records during the
//! existing incremental transcript scan without adding a second watcher or store.

use std::sync::Arc;

use horizon_sync_protocol::validate_repo_name_with_owner;
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::repository::MAX_PULL_REQUEST_NUMBER;

/// Maximum number of distinct pull requests retained in memory per Claude panel.
pub const MAX_LINKED_PULL_REQUESTS: usize = 64;

const GITHUB_PULL_PREFIX: &str = "https://github.com/";

/// One pull request linked in a Claude Code session transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedPullRequest {
    pub repository: String,
    pub number: u64,
    pub linked_at_ms: Option<i64>,
}

/// Bounded in-memory set of pull requests linked by one Claude session.
///
/// Uses copy-on-write sharing (`Arc`) so cloning and comparing unchanged facts
/// on each worker poll stays O(1).
#[derive(Clone, Debug, Default)]
pub struct SessionLinkedPullRequests {
    entries: Option<Arc<Vec<LinkedPullRequest>>>,
}

impl PartialEq for SessionLinkedPullRequests {
    fn eq(&self, other: &Self) -> bool {
        match (&self.entries, &other.entries) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (Some(a), None) => a.is_empty(),
            (None, Some(b)) => b.is_empty(),
        }
    }
}

impl Eq for SessionLinkedPullRequests {}

impl SessionLinkedPullRequests {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries().is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries().len()
    }

    #[must_use]
    pub fn entries(&self) -> &[LinkedPullRequest] {
        self.entries.as_deref().map_or(&[], Vec::as_slice)
    }

    /// Records `link`, keeping the oldest timestamp for a repeated `(repository, number)`
    /// pair and capping the set at [`MAX_LINKED_PULL_REQUESTS`].
    pub fn record(&mut self, link: LinkedPullRequest) {
        if !(1..=MAX_PULL_REQUEST_NUMBER).contains(&link.number)
            || validate_repo_name_with_owner(&link.repository, "prRepository").is_err()
        {
            return;
        }
        if let Some(idx) = self
            .entries()
            .iter()
            .position(|e| e.number == link.number && e.repository.eq_ignore_ascii_case(&link.repository))
        {
            let current = self.entries()[idx].linked_at_ms;
            let older = match (current, link.linked_at_ms) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if older != current {
                let list = self.entries_mut();
                list[idx].linked_at_ms = older;
            }
            return;
        }
        let list = self.entries_mut();
        if list.len() >= MAX_LINKED_PULL_REQUESTS {
            list.remove(0);
        }
        list.push(link);
    }

    fn entries_mut(&mut self) -> &mut Vec<LinkedPullRequest> {
        let arc = self.entries.get_or_insert_with(|| Arc::new(Vec::new()));
        Arc::make_mut(arc)
    }
}

/// Parses one Claude Code `pr-link` JSONL record into a [`LinkedPullRequest`].
///
/// A missing `prRepository` is taken from a valid GitHub address. An invalid
/// `prRepository`, or one that differs from the address, makes the home ignore
/// the record. When the address and `prNumber` differ, the record is also ignored.
#[must_use]
pub fn parse_pr_link_record(val: &Value) -> Option<LinkedPullRequest> {
    if val.get("type").and_then(Value::as_str) != Some("pr-link") {
        return None;
    }

    let repo_field = match val.get("prRepository") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) if raw.is_empty() => None,
        Some(Value::String(raw)) => {
            validate_repo_name_with_owner(raw, "prRepository").ok()?;
            Some(raw.as_str())
        }
        Some(_) => return None,
    };

    let num_field = match val.get("prNumber") {
        None | Some(Value::Null) => None,
        Some(Value::Number(num)) => Some(num.as_u64().filter(|v| (1..=MAX_PULL_REQUEST_NUMBER).contains(v))?),
        Some(_) => return None,
    };

    let url_parsed = val.get("prUrl").and_then(Value::as_str).and_then(parse_github_pr_url);

    let repository = match (url_parsed, repo_field) {
        (Some((url_repo, _)), Some(field_repo)) => {
            if !url_repo.eq_ignore_ascii_case(field_repo) {
                return None;
            }
            field_repo.to_owned()
        }
        (Some((url_repo, _)), None) => url_repo.to_owned(),
        (None, Some(field_repo)) => field_repo.to_owned(),
        (None, None) => return None,
    };

    let number = match (url_parsed, num_field) {
        (Some((_, url_num)), Some(field_num)) => {
            if url_num != field_num {
                return None;
            }
            field_num
        }
        (Some((_, url_num)), None) => url_num,
        (None, Some(field_num)) => field_num,
        (None, None) => return None,
    };

    Some(LinkedPullRequest {
        repository,
        number,
        linked_at_ms: parse_timestamp_ms(val),
    })
}

fn parse_github_pr_url(raw: &str) -> Option<(&str, u64)> {
    if raw.is_empty() || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let rest = raw.strip_prefix(GITHUB_PULL_PREFIX)?;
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
    let repo = &path[..owner.len() + 1 + name.len()];
    validate_repo_name_with_owner(repo, "prUrl").ok()?;
    Some((repo, number))
}

fn parse_timestamp_ms(val: &Value) -> Option<i64> {
    match val.get("timestamp")? {
        Value::String(raw) => {
            let parsed = OffsetDateTime::parse(raw, &Rfc3339).ok()?;
            i64::try_from(parsed.unix_timestamp_nanos().div_euclid(1_000_000)).ok()
        }
        Value::Number(num) => num.as_i64(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write as _;

    use serde_json::json;

    use super::*;
    use crate::PanelKind;
    use crate::agent_work::lifecycle::{SessionFactsCache, WatchedAgentPoll, WatchedPanelGitTarget};
    use crate::agent_work::repository::{JsonlGitScanState, scan_jsonl_session_facts};
    use crate::agent_work::store::WorkStore;

    #[test]
    fn parse_pr_link_record_handles_valid_invalid_and_mismatched_records() {
        let valid = json!({
            "type": "pr-link",
            "prNumber": 42,
            "prUrl": "https://github.com/example/board/pull/42",
            "prRepository": "example/board",
            "timestamp": "2026-04-01T10:00:00.250Z"
        });
        assert_eq!(
            parse_pr_link_record(&valid),
            Some(LinkedPullRequest {
                repository: "example/board".into(),
                number: 42,
                linked_at_ms: Some(1_775_037_600_250),
            })
        );

        // Case-only difference between prUrl and prRepository is accepted.
        let case_match = json!({
            "type": "pr-link",
            "prNumber": 42,
            "prUrl": "https://github.com/Example/Board/pull/42/files?w=1",
            "prRepository": "example/board",
            "timestamp": 1_000
        });
        assert_eq!(
            parse_pr_link_record(&case_match),
            Some(LinkedPullRequest {
                repository: "example/board".into(),
                number: 42,
                linked_at_ms: Some(1_000),
            })
        );

        // Non-GitHub URL counts only when prRepository is valid.
        let non_github_with_repo = json!({
            "type": "pr-link",
            "prNumber": 9,
            "prUrl": "https://git.example.invalid/example/board/-/merge_requests/9",
            "prRepository": "example/board"
        });
        assert_eq!(
            parse_pr_link_record(&non_github_with_repo),
            Some(LinkedPullRequest {
                repository: "example/board".into(),
                number: 9,
                linked_at_ms: None,
            })
        );

        // Valid GitHub URL alone provides repository and number.
        let url_only = json!({
            "type": "pr-link",
            "prUrl": "https://github.com/example/board/pull/15"
        });
        assert_eq!(
            parse_pr_link_record(&url_only),
            Some(LinkedPullRequest {
                repository: "example/board".into(),
                number: 15,
                linked_at_ms: None,
            })
        );

        let rejected = [
            // Not the type
            json!({"type": "user", "prNumber": 42, "prRepository": "example/board"}),
            json!({"prNumber": 42, "prRepository": "example/board"}),
            // Bad repository
            json!({"type": "pr-link", "prNumber": 42, "prRepository": "only-owner"}),
            json!({"type": "pr-link", "prNumber": 42, "prRepository": "example/../board"}),
            json!({"type": "pr-link", "prNumber": 42, "prRepository": "bad repo"}),
            json!({"type": "pr-link", "prNumber": 42, "prUrl": "https://git.example.invalid/example/board/pull/42"}),
            json!({"type": "pr-link", "prNumber": 42}),
            // Bad number
            json!({"type": "pr-link", "prNumber": 0, "prRepository": "example/board"}),
            json!({"type": "pr-link", "prNumber": -1, "prRepository": "example/board"}),
            json!({"type": "pr-link", "prNumber": "42", "prRepository": "example/board"}),
            json!({"type": "pr-link", "prNumber": MAX_PULL_REQUEST_NUMBER + 1, "prRepository": "example/board"}),
            json!({"type": "pr-link", "prRepository": "example/board"}),
            // Address and repository or number differ
            json!({
                "type": "pr-link",
                "prNumber": 42,
                "prUrl": "https://github.com/example/other/pull/42",
                "prRepository": "example/board"
            }),
            json!({
                "type": "pr-link",
                "prNumber": 42,
                "prUrl": "https://github.com/example/board/pull/99",
                "prRepository": "example/board"
            }),
        ];
        for bad in rejected {
            assert_eq!(parse_pr_link_record(&bad), None, "{bad}");
        }
    }

    #[test]
    fn linked_pull_requests_caps_at_64_and_keeps_oldest_timestamp_for_repeats() {
        let mut set = SessionLinkedPullRequests::default();
        for n in 1..=70_u64 {
            set.record(LinkedPullRequest {
                repository: "example/board".into(),
                number: n,
                linked_at_ms: Some(i64::try_from(n).expect("n") * 100),
            });
        }
        assert_eq!(set.len(), MAX_LINKED_PULL_REQUESTS);
        assert_eq!(set.entries().first().map(|e| e.number), Some(7));
        assert_eq!(set.entries().last().map(|e| e.number), Some(70));

        // Repeating an entry with a different repo case keeps the earlier timestamp and does not evict.
        set.record(LinkedPullRequest {
            repository: "Example/Board".into(),
            number: 70,
            linked_at_ms: Some(50),
        });
        assert_eq!(set.len(), MAX_LINKED_PULL_REQUESTS);
        assert_eq!(set.entries().last().and_then(|e| e.linked_at_ms), Some(50));
    }

    #[test]
    fn incremental_scan_handles_partial_last_line_shorter_file_and_sidechain() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tx = dir.path().join("session.jsonl");
        let mut state = JsonlGitScanState::default();

        // Sidechain pr-link is ignored; partial last line waits for the rest.
        let initial = concat!(
            r#"{"type":"pr-link","isSidechain":true,"prNumber":1,"prRepository":"example/board","timestamp":10}"#,
            "\n",
            r#"{"type":"pr-link","prNum"#
        );
        fs::write(&tx, initial).expect("write initial");
        let first = scan_jsonl_session_facts(&tx, &mut state).expect("first scan");
        assert!(first.linked_pull_requests.is_empty());

        let rest = "ber\":42,\"prRepository\":\"example/board\",\"timestamp\":200}\n";
        fs::OpenOptions::new()
            .append(true)
            .open(&tx)
            .expect("open")
            .write_all(rest.as_bytes())
            .expect("append rest");
        let second = scan_jsonl_session_facts(&tx, &mut state).expect("second scan");
        assert_eq!(
            second.linked_pull_requests.entries(),
            &[LinkedPullRequest {
                repository: "example/board".into(),
                number: 42,
                linked_at_ms: Some(200),
            }]
        );

        // A shorter file resets and reads from its start.
        fs::write(
            &tx,
            "{\"type\":\"pr-link\",\"prNumber\":9,\"prRepository\":\"example/board\",\"timestamp\":300}\n",
        )
        .expect("truncate");
        let third = scan_jsonl_session_facts(&tx, &mut state).expect("third scan");
        assert_eq!(
            third.linked_pull_requests.entries(),
            &[LinkedPullRequest {
                repository: "example/board".into(),
                number: 9,
                linked_at_ms: Some(300),
            }]
        );

        // Replacing the file with another inode resets and reads from the start even if longer.
        let replacement = dir.path().join("replacement.jsonl");
        fs::write(
            &replacement,
            concat!(
                r#"{"type":"user","text":"longer replacement line to exceed previous byte offset"}"#,
                "\n",
                r#"{"type":"pr-link","prNumber":11,"prRepository":"example/board","timestamp":400}"#,
                "\n"
            ),
        )
        .expect("write replacement");
        fs::rename(&replacement, &tx).expect("rename");
        let fourth = scan_jsonl_session_facts(&tx, &mut state).expect("fourth scan");
        assert_eq!(
            fourth.linked_pull_requests.entries(),
            &[LinkedPullRequest {
                repository: "example/board".into(),
                number: 11,
                linked_at_ms: Some(400),
            }]
        );
    }

    #[test]
    fn new_session_in_panel_starts_an_empty_set_and_closed_panel_drops_its_set() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = WorkStore::new(&dir.path().join(".horizon"));
        let project = dir.path().join(".claude/projects/example");
        fs::create_dir_all(&project).expect("projects");
        fs::write(
            project.join("sess-1.jsonl"),
            "{\"type\":\"pr-link\",\"prNumber\":12,\"prRepository\":\"example/board\",\"timestamp\":100}\n",
        )
        .expect("write sess-1");
        fs::write(project.join("sess-2.jsonl"), "{\"type\":\"user\",\"text\":\"hi\"}\n").expect("write sess-2");

        let mut cache = SessionFactsCache::default();
        let target_s1 = WatchedPanelGitTarget {
            local_id: "panel-1".into(),
            kind: PanelKind::Claude,
            cwd: None,
            session_id: Some("sess-1".into()),
            work_owner_token: None,
        };
        let r1 = cache.resolve_with_briefs(&store, Some(dir.path()), &[target_s1], &WatchedAgentPoll::default());
        assert_eq!(
            r1.linked_pull_requests
                .get("panel-1")
                .map(SessionLinkedPullRequests::len),
            Some(1)
        );

        // Same panel switches to a new session -> starts an empty set.
        let target_s2 = WatchedPanelGitTarget {
            local_id: "panel-1".into(),
            kind: PanelKind::Claude,
            cwd: None,
            session_id: Some("sess-2".into()),
            work_owner_token: None,
        };
        let r2 = cache.resolve_with_briefs(&store, Some(dir.path()), &[target_s2], &WatchedAgentPoll::default());
        assert!(!r2.linked_pull_requests.contains_key("panel-1"));

        // Closed panel (not in targets) takes its set with it.
        let r3 = cache.resolve_with_briefs(&store, Some(dir.path()), &[], &WatchedAgentPoll::default());
        assert!(r3.linked_pull_requests.is_empty());
    }
}
