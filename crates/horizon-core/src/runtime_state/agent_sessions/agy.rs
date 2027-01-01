use std::path::Path;

use rusqlite::types::ValueRef;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use url::Url;

use crate::error::{Error, Result};
use crate::local_store::{agy_sessions_db_path, open_read_only_sqlite};

use super::{AgentSessionCatalog, AgentSessionRecord, PanelKind, normalize_cwd};

/// Cap on catalog rows: the picker and binding bootstrap only consume
/// recent sessions, and unbounded tables would slow every startup.
const MAX_SESSION_ROWS: i64 = 1000;

/// Load Agy conversations from the CLI-maintained local summary database
/// (`~/.gemini/antigravity-cli/conversation_summaries.db`).
pub(super) fn load_agy_sessions() -> Result<Vec<AgentSessionRecord>> {
    let Some(db_path) = agy_sessions_db_path() else {
        return Ok(Vec::new());
    };
    if !db_path.exists() {
        return Ok(Vec::new());
    }
    load_agy_sessions_from_path(&db_path)
}

pub(super) fn load_agy_sessions_from_path(db_path: &Path) -> Result<Vec<AgentSessionRecord>> {
    let connection = open_read_only_sqlite(db_path)?;
    let table_rows: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'conversation_summaries'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| Error::State(error.to_string()))?;
    if table_rows == 0 {
        return Ok(Vec::new());
    }

    let mut statement = connection
        .prepare(&format!(
            "SELECT conversation_id, title, last_modified_time, workspace_uris
             FROM conversation_summaries
             WHERE parent_conversation_id = '' AND nesting_depth = 0
             ORDER BY last_modified_time DESC
             LIMIT {MAX_SESSION_ROWS}"
        ))
        .map_err(|error| Error::State(error.to_string()))?;

    let rows = statement
        .query_map([], |row| {
            let session_id: String = row.get(0)?;
            let title = row
                .get::<_, String>(1)
                .ok()
                .filter(|title| !title.trim().is_empty())
                .or_else(|| Some("Agy session".to_string()));
            let updated_at = match row.get_ref(2)? {
                ValueRef::Text(bytes) => std::str::from_utf8(bytes)
                    .ok()
                    .and_then(parse_timestamp_millis)
                    .unwrap_or(0),
                ValueRef::Integer(value) => normalize_epoch_millis(value),
                _ => 0,
            };
            let cwd = row.get::<_, String>(3).ok().and_then(|raw| parse_workspace_cwd(&raw));

            Ok(AgentSessionRecord {
                kind: PanelKind::Agy,
                session_id,
                label: title,
                cwd,
                updated_at,
                interactive: true,
            })
        })
        .map_err(|error| Error::State(error.to_string()))?;

    let mut sessions = Vec::new();
    for row in rows {
        sessions.push(row.map_err(|error| Error::State(error.to_string()))?);
    }
    Ok(sessions)
}

impl AgentSessionCatalog {
    /// Verify a past binding before a root model call repairs it. A missing,
    /// busy or incompatible catalog gives no evidence of a relationship.
    #[must_use]
    pub fn agy_is_descendant(child: &str, root: &str) -> bool {
        agy_sessions_db_path().is_some_and(|path| is_descendant_in(&path, child, root))
    }
}

fn is_descendant_in(path: &Path, child: &str, root: &str) -> bool {
    let Ok(db) = open_read_only_sqlite(path) else {
        return false;
    };
    if db.busy_timeout(std::time::Duration::ZERO).is_err() {
        return false;
    }
    // Follow at most 16 indexed parents. A cycle or a gap in the depths
    // must not make another session eligible to take the panel.
    db.query_row(
        "WITH RECURSIVE lineage(id, parent, depth) AS (
             SELECT conversation_id, parent_conversation_id, nesting_depth
             FROM conversation_summaries
             WHERE conversation_id = ?1 AND nesting_depth BETWEEN 1 AND 16
             UNION ALL
             SELECT c.conversation_id, c.parent_conversation_id, c.nesting_depth
             FROM lineage l JOIN conversation_summaries c ON c.conversation_id = l.parent
             WHERE l.depth > 0 AND l.parent != '' AND c.nesting_depth = l.depth - 1
             LIMIT 17
         )
         SELECT EXISTS (SELECT 1 FROM lineage WHERE id = ?2 AND parent = '' AND depth = 0)",
        [child, root],
        |row| row.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

fn parse_workspace_cwd(raw_uris: &str) -> Option<String> {
    let uris: Vec<String> = serde_json::from_str(raw_uris).ok()?;
    for entry in uris {
        if let Ok(url) = Url::parse(&entry)
            && url.scheme() == "file"
            && let Ok(path) = url.to_file_path()
            && let Some(normalized) = normalize_cwd(path.to_str())
        {
            return Some(normalized);
        }
        if let Some(normalized) = normalize_cwd(Some(entry.as_str()))
            && !entry.contains("://")
        {
            return Some(normalized);
        }
    }
    None
}

fn parse_timestamp_millis(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = trimmed.parse::<i64>() {
        return Some(normalize_epoch_millis(parsed));
    }
    let normalized = if trimmed.as_bytes().get(10) == Some(&b' ') {
        let mut owned = trimmed.to_string();
        owned.replace_range(10..11, "T");
        owned
    } else {
        trimmed.to_string()
    };
    let parsed = OffsetDateTime::parse(&normalized, &Rfc3339).ok()?;
    i64::try_from(parsed.unix_timestamp_nanos() / 1_000_000).ok()
}

fn normalize_epoch_millis(value: i64) -> i64 {
    const SECOND_TIMESTAMP_THRESHOLD: u64 = 1_000_000_000_000;

    if value.unsigned_abs() < SECOND_TIMESTAMP_THRESHOLD {
        value.saturating_mul(1000)
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_recovers_only_a_proven_descendant_of_the_root() {
        let home = tempfile::tempdir().expect("home");
        let path = home.path().join("summary.db");
        assert!(!is_descendant_in(&path, "child", "main"));
        assert!(!path.exists());
        let db = rusqlite::Connection::open(&path).expect("catalog");
        assert!(!is_descendant_in(&path, "child", "main"));
        db.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY, parent_conversation_id TEXT, nesting_depth INTEGER
            );
            INSERT INTO conversation_summaries VALUES
                ('main', '', 0), ('other', '', 0), ('child', 'main', 1), ('nested', 'child', 2),
                ('gap', 'main', 2), ('cycle', 'cycle', 1);",
        )
        .expect("catalog rows");
        assert!(is_descendant_in(&path, "child", "main"));
        assert!(is_descendant_in(&path, "nested", "main"));
        for id in ["main", "other", "gap", "cycle", "unknown"] {
            assert!(!is_descendant_in(&path, id, "main"));
        }
        assert!(!is_descendant_in(&path, "nested", "child"));
        assert!(!is_descendant_in(&path, "child", "other"));
        db.execute_batch("BEGIN EXCLUSIVE").expect("lock");
        assert!(!is_descendant_in(&path, "child", "main"));
    }
}
