//! Away-side save engine and automatic-save decision state for `conversation-files-v1`.
//!
//! Saves streamed agent-sent files to `Downloads/Horizon/` on a dedicated `sync-file-save`
//! worker thread without blocking the calling thread, without replacing existing files,
//! without following symlinks, and without ever setting an execute bit or opening/running
//! the saved file.
//! On macOS the saved file carries the download mark (`com.apple.quarantine`).
//!
//! Thread bound: [`start_conversation_file_save`] requires an already-opened
//! [`crate::sync::ConversationFileFetchHandle`]. The away client engine allows at most
//! 1 active transfer plus `CONVERSATION_FILE_CLIENT_QUEUE_CAPACITY` (8) queued requests
//! (9 total), returning [`crate::sync::ConversationFileFetchError::Busy`] on a tenth
//! request before any thread starts.

mod auto_save;
mod name;
#[cfg(any(target_os = "macos", test))]
mod quarantine;
mod worker;
mod write;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

pub use self::auto_save::{
    AutoSaveDecision, AutoSaveInput, AutoSavePanelKey, CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES,
    ConversationFileAutoSaveState, MAX_AUTO_SAVE_BYTES_PER_PANEL, MAX_AUTO_SAVE_DEDUPE_PER_PANEL,
    MAX_AUTO_SAVE_TRACKED_PANELS, MAX_AUTO_SAVES_PER_PANEL,
};
pub use self::name::{
    FALLBACK_FILE_NAME, MAX_SAFE_EXTENSION_LEN, MAX_SAFE_FILE_NAME_BYTES, sanitize_conversation_file_name,
};
pub use self::worker::{
    ConversationFileSaveError, ConversationFileSaveEvent, ConversationFileSaveHandle, ConversationFileSaveWake,
    SAVE_PROGRESS_WAKE_MIN_INTERVAL, start_conversation_file_save,
};
pub use self::write::{MAX_FINAL_NAME_TRIES, MAX_STALE_PART_SCAN_ENTRIES, STALE_PART_MAX_AGE};
pub use horizon_sync_protocol::{find_block_embed_by_index, find_embed_index_in_block, for_each_block_embed};

const CONVERSATION_FILES_SUBFOLDER: &str = "Horizon";

/// The default folder for saved away-side conversation sent files (`Downloads/Horizon`).
#[must_use]
pub fn conversation_files_folder() -> Option<PathBuf> {
    crate::downloads_folder().map(|downloads| downloads.join(CONVERSATION_FILES_SUBFOLDER))
}
