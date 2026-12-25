//! What the person did with the last turn of a panel, beside its work record.
//!
//! The hook program of the agent writes the work record, so the mark has a file
//! of its own that only the attention worker of the board writes.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{WorkStore, invalid, panel_path, private_directory, replace_file};

const MARK_VERSION: u32 = 1;
const MAX_MARK_BYTES: u64 = 4 * 1024;

/// What the person saw of one agent session. A mark counts only for the session
/// that it names.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PanelMark {
    pub session_id: String,
    /// When the person last had the panel in view, in Unix milliseconds.
    pub seen_at_millis: i64,
    /// Whether the person used **Mark as unread** since then.
    pub marked_unread: bool,
    /// When the terminal showed that a turn was interrupted without a hook. It
    /// counts until the ledger advances past this time.
    #[serde(default)]
    pub reconciled_idle_at_millis: Option<i64>,
}

#[derive(Deserialize, Serialize)]
struct StoredMark {
    version: u32,
    #[serde(flatten)]
    mark: PanelMark,
}

impl WorkStore {
    /// Read the mark of a panel, or `None` when none was saved.
    ///
    /// # Errors
    /// Rejects an invalid identity and an unreadable, oversized or corrupt file
    /// or one of another version.
    pub fn read_mark(&self, panel_local_id: &str) -> io::Result<Option<PanelMark>> {
        let file = match File::open(self.mark_path(panel_local_id)?) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(MAX_MARK_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_MARK_BYTES {
            return Err(invalid("attention mark exceeds size limit"));
        }
        let stored: StoredMark = serde_json::from_slice(&bytes).map_err(|_| invalid("invalid attention mark"))?;
        if stored.version != MARK_VERSION {
            return Err(invalid("attention mark schema mismatch"));
        }
        Ok(Some(stored.mark))
    }

    /// Replace the mark of a panel in one step. The last writer wins.
    ///
    /// # Errors
    /// Rejects an invalid identity and reports a file that it cannot write.
    pub fn save_mark(&self, panel_local_id: &str, mark: &PanelMark) -> io::Result<()> {
        let path = self.mark_path(panel_local_id)?;
        let bytes = serde_json::to_vec(&StoredMark {
            version: MARK_VERSION,
            mark: mark.clone(),
        })
        .map_err(|_| invalid("cannot serialize attention mark"))?;
        let parent = path.parent().ok_or_else(|| invalid("missing mark directory"))?;
        private_directory(parent)?;
        replace_file(parent, &path, &bytes)
    }

    pub(super) fn forget_mark(&self, panel_local_id: &str) -> io::Result<()> {
        match fs::remove_file(self.mark_path(panel_local_id)?) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    fn mark_path(&self, panel_local_id: &str) -> io::Result<PathBuf> {
        Ok(self
            .root
            .join("marks")
            .join(panel_path(panel_local_id)?)
            .with_extension("json"))
    }
}
