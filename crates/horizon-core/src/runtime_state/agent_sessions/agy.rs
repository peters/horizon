use std::path::Path;

use rusqlite::types::ValueRef;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use url::Url;

use crate::error::{Error, Result};
use crate::local_store::{agy_sessions_db_path, open_read_only_sqlite};

use super::{AgentSessionRecord, PanelKind, normalize_cwd};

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
