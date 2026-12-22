//! Panel file transfers of the subscriber: the fetch of a file from a home panel and the upload of a local file to
//! one. The hub permits one transfer for each device, so a fetch and an upload do not run together.

use std::sync::Arc;
use std::time::Instant;

use horizon_sync_protocol::{
    CAPABILITY_PANEL_FILE_FETCH_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1,
    CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1, DeviceRole, EnvelopePayload, MAX_PANEL_FILE_BYTES,
    PANEL_FILE_UPLOAD_WINDOW, PanelFileChunk, PanelFileUploadReply, is_legacy_panel_upload_media_type,
    validate_panel_file_path, validate_sync_id,
};

use super::{SubRun, SyncSubscriber, send_payload};
use crate::sync::panel_file_client::{
    DEFAULT_CLIENT_PANEL_FILE_TIMEOUT, PanelFileFetchError, PanelFileFetchHandle, SubscriberFileFetchState,
};
use crate::sync::panel_upload_client::{
    PanelFileUploadError, PanelFileUploadHandle, PanelUploadFile, SubscriberFileUploadState,
};

#[derive(Default)]
pub(super) struct PanelFileTransfers {
    fetch_capable: bool,
    upload_capable: bool,
    upload_window_capable: bool,
    upload_any_capable: bool,
    fetch: SubscriberFileFetchState,
    upload: SubscriberFileUploadState,
}

impl PanelFileTransfers {
    /// Record the capabilities of a new connection. A transfer of the connection before it cannot continue.
    pub(super) fn connected(&mut self, capabilities: &[String]) {
        self.disconnected();
        self.fetch_capable = capabilities.iter().any(|c| c == CAPABILITY_PANEL_FILE_FETCH_V1);
        self.upload_capable = capabilities.iter().any(|c| c == CAPABILITY_PANEL_FILE_TRANSFER_V1);
        self.upload_window_capable =
            self.upload_capable && capabilities.iter().any(|c| c == CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1);
        self.upload_any_capable =
            self.upload_capable && capabilities.iter().any(|c| c == CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1);
    }

    pub(super) fn disconnected(&mut self) {
        (
            self.fetch_capable,
            self.upload_capable,
            self.upload_window_capable,
            self.upload_any_capable,
        ) = (false, false, false, false);
        self.fetch.fail_all(PanelFileFetchError::Disconnected);
        self.upload.fail_all(PanelFileUploadError::Disconnected);
    }

    /// End the transfers that timed out and take the messages that start or advance a transfer.
    pub(super) fn take_outbound(&mut self, now: Instant) -> Vec<EnvelopePayload> {
        self.fetch.sweep_timeout(now);
        self.upload.sweep_timeout(now);
        let mut out = Vec::new();
        if let Some(req) = self.fetch.take_outbound_request() {
            out.push(EnvelopePayload::PanelFileRequest(req));
        }
        out.extend(
            self.upload
                .take_outbound_chunks(now)
                .into_iter()
                .map(EnvelopePayload::PanelFileUpload),
        );
        out
    }

    pub(super) fn has_active(&self) -> bool {
        self.fetch.has_in_flight() || self.upload.has_in_flight()
    }
}

impl SyncSubscriber {
    #[must_use]
    pub fn supports_panel_file_fetch(&self) -> bool {
        let st = self.0.lock();
        st.core.0 && st.panel_files.fetch_capable
    }

    /// Whether the connected hub relays a panel file upload. The home can still refuse the upload.
    #[must_use]
    pub fn supports_panel_file_upload(&self) -> bool {
        let st = self.0.lock();
        st.core.0 && st.panel_files.upload_capable
    }

    /// Whether the connected home accepts any regular file of up to 2 GiB on panel file upload.
    #[must_use]
    pub fn supports_panel_file_upload_any(&self) -> bool {
        let st = self.0.lock();
        st.core.0 && st.panel_files.upload_any_capable
    }

    /// Request an allowed image or PDF file named in a home panel's output.
    ///
    /// Never blocks the UI thread and never sends a request to a home that did not declare
    /// [`CAPABILITY_PANEL_FILE_FETCH_V1`] in `Welcome`.
    ///
    /// # Errors
    /// Returns [`PanelFileFetchError`] if offline, unsupported, role-denied, invalid, or busy.
    pub fn request_panel_file(
        &self,
        node_id: &str,
        panel_id: &str,
        path: &str,
    ) -> Result<PanelFileFetchHandle, PanelFileFetchError> {
        validate_sync_id(node_id, "node_id").map_err(|e| PanelFileFetchError::InvalidRequest(e.to_string()))?;
        validate_sync_id(panel_id, "panel_id").map_err(|e| PanelFileFetchError::InvalidRequest(e.to_string()))?;
        validate_panel_file_path(path).map_err(|e| PanelFileFetchError::InvalidRequest(e.to_string()))?;
        let mut st = self.0.lock();
        if !st.core.0 {
            return Err(PanelFileFetchError::Offline);
        }
        if !st.panel_files.fetch_capable {
            return Err(PanelFileFetchError::Unsupported);
        }
        let eff_role = st.granted_role.unwrap_or(self.0.0.1);
        if eff_role != DeviceRole::Full {
            return Err(PanelFileFetchError::RoleDenied);
        }
        if st.panel_files.upload.has_in_flight() {
            return Err(PanelFileFetchError::Busy);
        }
        let handle = st
            .panel_files
            .fetch
            .start_request(node_id, panel_id, path, DEFAULT_CLIENT_PANEL_FILE_TIMEOUT)?;
        self.0.wake(st);
        Ok(handle)
    }

    /// Send a checked local file to a home panel. The home saves it in the private folder of the panel and the handle
    /// gives the saved path.
    ///
    /// Never blocks the UI thread and never sends a chunk through a hub that did not declare
    /// [`CAPABILITY_PANEL_FILE_TRANSFER_V1`] in `Welcome`.
    ///
    /// # Errors
    /// Returns [`PanelFileUploadError`] if offline, unsupported, role-denied, invalid, or busy.
    pub fn upload_panel_file(
        &self,
        node_id: &str,
        panel_id: &str,
        file: PanelUploadFile,
    ) -> Result<PanelFileUploadHandle, PanelFileUploadError> {
        validate_sync_id(node_id, "node_id").map_err(|e| PanelFileUploadError::InvalidRequest(e.to_string()))?;
        validate_sync_id(panel_id, "panel_id").map_err(|e| PanelFileUploadError::InvalidRequest(e.to_string()))?;
        let mut st = self.0.lock();
        if !st.core.0 {
            return Err(PanelFileUploadError::Offline);
        }
        if !st.panel_files.upload_capable {
            return Err(PanelFileUploadError::Unsupported);
        }
        if !st.panel_files.upload_any_capable
            && (file.len() > MAX_PANEL_FILE_BYTES || !is_legacy_panel_upload_media_type(file.media_type()))
        {
            return Err(PanelFileUploadError::HomeTooOld);
        }
        let eff_role = st.granted_role.unwrap_or(self.0.0.1);
        if eff_role != DeviceRole::Full {
            return Err(PanelFileUploadError::RoleDenied);
        }
        if st.panel_files.fetch.has_in_flight() {
            return Err(PanelFileUploadError::Busy);
        }
        let window = if st.panel_files.upload_window_capable {
            PANEL_FILE_UPLOAD_WINDOW
        } else {
            1
        };
        let wake_ref = Arc::downgrade(&self.0);
        let wake = Arc::new(move || {
            if let Some(sh) = wake_ref.upgrade() {
                sh.wake_io();
            }
        });
        let handle = st.panel_files.upload.start(
            node_id,
            panel_id,
            file,
            DEFAULT_CLIENT_PANEL_FILE_TIMEOUT,
            window,
            Some(wake),
        )?;
        self.0.wake(st);
        Ok(handle)
    }
}

pub(super) fn apply_chunk(ctx: &mut SubRun<'_>, chunk: &PanelFileChunk) -> bool {
    let ack = ctx.2.lock().panel_files.fetch.on_chunk(chunk);
    ack.is_none_or(|a| send_payload(ctx.0, EnvelopePayload::PanelFileChunkAck(a)).is_ok())
}

pub(super) fn apply_upload_reply(ctx: &mut SubRun<'_>, reply: &PanelFileUploadReply) -> bool {
    let next = ctx.2.lock().panel_files.upload.on_reply(reply, Instant::now());
    next.into_iter()
        .all(|chunk| send_payload(ctx.0, EnvelopePayload::PanelFileUpload(chunk)).is_ok())
}
