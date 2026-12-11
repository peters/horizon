//! Save-handle abstraction and off-UI-thread desktop opener for saved sent files.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};

use horizon_core::sync::{
    ConversationFileSaveEvent, ConversationFileSaveHandle, ConversationFileSaveWake, conversation_files_folder,
};

/// Non-blocking save handle interface implemented by [`ConversationFileSaveHandle`]
/// and by stand-in handles in deterministic tests.
pub(crate) trait SaveHandle: Send {
    fn progress(&self) -> (u64, u64);
    fn try_recv(&self) -> Option<ConversationFileSaveEvent>;
    fn cancel(&self);
}

impl SaveHandle for ConversationFileSaveHandle {
    fn progress(&self) -> (u64, u64) {
        Self::progress(self)
    }

    fn try_recv(&self) -> Option<ConversationFileSaveEvent> {
        Self::try_recv(self)
    }

    fn cancel(&self) {
        Self::cancel(self);
    }
}

/// Target requested by clicking **Open** or **Show in folder** on a saved row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OpenRequest {
    File(PathBuf),
    Folder(PathBuf),
}

/// Result of the off-UI-thread existence check and desktop open call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenOutcome {
    Opened,
    FileMissing,
    Failed,
}

/// Seam that resolves the target folder (`Downloads/Horizon` in production, a temp folder in tests).
pub(crate) type DownloadsFolderFn = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

/// Seam that checks existence and invokes the system opener off the UI thread.
pub(crate) type OpenDispatcher =
    Arc<dyn Fn(OpenRequest, ConversationFileSaveWake) -> Receiver<OpenOutcome> + Send + Sync>;

#[must_use]
pub(crate) fn default_downloads_folder() -> DownloadsFolderFn {
    Arc::new(conversation_files_folder)
}

#[must_use]
pub(crate) fn default_open_dispatcher() -> OpenDispatcher {
    Arc::new(|request, wake| {
        let (tx, rx) = sync_channel(1);
        let spawned = std::thread::Builder::new()
            .name("sync-file-open".into())
            .spawn(move || {
                let outcome = execute_open_request(&request);
                let _ = tx.send(outcome);
                wake();
            });
        if spawned.is_err() {
            let (err_tx, err_rx) = sync_channel(1);
            let _ = err_tx.send(OpenOutcome::Failed);
            return err_rx;
        }
        rx
    })
}

fn execute_open_request(request: &OpenRequest) -> OpenOutcome {
    match request {
        OpenRequest::File(path) => {
            if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
                return OpenOutcome::FileMissing;
            }
            let target = path.to_string_lossy();
            match horizon_core::open_url(&target) {
                Ok(()) => OpenOutcome::Opened,
                Err(error) => {
                    tracing::warn!(%error, "could not open saved conversation file");
                    OpenOutcome::Failed
                }
            }
        }
        OpenRequest::Folder(folder) => {
            let target = folder.to_string_lossy();
            match horizon_core::open_url(&target) {
                Ok(()) => OpenOutcome::Opened,
                Err(error) => {
                    tracing::warn!(%error, "could not open saved conversation folder");
                    OpenOutcome::Failed
                }
            }
        }
    }
}
