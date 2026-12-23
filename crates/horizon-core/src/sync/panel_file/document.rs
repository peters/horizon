//! Paths that the conversation document of a panel names in full.
//!
//! An agent often changes the folder in a command and then names a file with a relative path. The
//! terminal output holds only that relative path, but the conversation document holds the joined path
//! of the embed. An away device sends the joined path when the person opens the original file, so the
//! document is the second proof that this panel named the file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use horizon_conversation::{BlockBody, ConversationDocument};
use horizon_sync_protocol::for_each_block_embed;

/// The current conversation document of one panel, and the folder for its relative paths.
#[derive(Clone, Debug)]
pub(crate) struct PanelDocumentPaths {
    pub(crate) document: Arc<ConversationDocument>,
    pub(crate) cwd: PathBuf,
}

impl PanelDocumentPaths {
    /// Whether an embed in an **agent** block of the document names `path`.
    ///
    /// A path that only a block of the person holds does not count. The compare is lexical and does
    /// no file access; the place rule and all file checks run after it.
    pub(crate) fn names(&self, path: &str, home_dir: Option<&Path>) -> bool {
        let Some(wanted) = self.full_path(path, home_dir) else {
            return false;
        };
        let mut found = false;
        for block in &self.document.blocks {
            if found {
                break;
            }
            if matches!(block.body, BlockBody::Agent(_)) {
                for_each_block_embed(block, |_, embed| {
                    found = found || self.full_path(embed.asset.as_str(), home_dir).as_ref() == Some(&wanted);
                });
            }
        }
        found
    }

    fn full_path(&self, raw: &str, home_dir: Option<&Path>) -> Option<PathBuf> {
        if let Some(rest) = raw.strip_prefix("~/") {
            return home_dir.map(|home| home.join(rest));
        }
        // `join` keeps an absolute path as it is.
        (!raw.is_empty() && !raw.starts_with('~')).then(|| self.cwd.join(raw))
    }
}
