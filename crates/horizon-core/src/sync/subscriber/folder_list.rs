//! Away-side `folder-list-v1` request dispatch and reply handling on `SyncSubscriber`.

use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_FOLDER_LIST_V1, DeviceRole, EnvelopePayload, FolderListReply, validate_folder_list_request_path,
    validate_sync_id,
};

use super::{SubRun, SyncSubscriber, send_payload};
use crate::sync::folder_list_client::{
    DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT, FolderListError, FolderListHandle, FolderListWake, SubscriberFolderListState,
    fire_wakes,
};

const DEFAULT_FOLDER_LIST_CONSUMER_ID: u64 = 0;

#[derive(Default)]
pub(super) struct FolderListSubState {
    hub_supported: bool,
    state: SubscriberFolderListState,
}

impl FolderListSubState {
    /// Record capabilities of a new connection; any open request from a prior connection ends with `HomeOffline`.
    pub(super) fn connected(&mut self, capabilities: &[String]) -> Vec<FolderListWake> {
        let wakes = self.disconnected();
        self.hub_supported = capabilities.iter().any(|c| c == CAPABILITY_FOLDER_LIST_V1);
        wakes
    }

    pub(super) fn disconnected(&mut self) -> Vec<FolderListWake> {
        self.hub_supported = false;
        self.state.fail_all(FolderListError::HomeOffline)
    }

    pub(super) fn hub_supported(&self) -> bool {
        self.hub_supported
    }

    pub(super) fn has_pending_outbound(&self) -> bool {
        self.hub_supported && self.state.has_pending_outbound()
    }

    pub(super) fn next_timeout_wait(&self, now: Instant) -> Option<Duration> {
        self.state.next_timeout_wait(now)
    }

    pub(super) fn take_outbound(&mut self, now: Instant) -> (Option<EnvelopePayload>, Vec<FolderListWake>) {
        if !self.hub_supported {
            return (None, self.state.sweep_timeouts(now));
        }
        let (req, wakes) = self.state.take_outbound(now);
        (req.map(EnvelopePayload::FolderListRequest), wakes)
    }
}

impl SyncSubscriber {
    /// Whether the connected hub declared `folder-list-v1` in `Welcome`.
    #[must_use]
    pub fn supports_folder_list(&self) -> bool {
        let st = self.0.lock();
        st.core.0 && st.folder_list.hub_supported()
    }

    /// Request one level of direct subfolders on `node_id` without blocking the UI thread.
    ///
    /// A newer request supersedes any older open request from the default consumer.
    #[must_use]
    pub fn request_folder_list(&self, node_id: &str, path: &str, show_hidden: bool) -> FolderListHandle {
        self.request_folder_list_with_wake(node_id, path, show_hidden, None)
    }

    /// Request one level of direct subfolders on `node_id` with an optional repaint wake callback.
    ///
    /// Never blocks the UI thread and never sends a frame when offline, role-denied, or when
    /// `Welcome.capabilities` omitted `folder-list-v1`.
    #[must_use]
    pub fn request_folder_list_with_wake(
        &self,
        node_id: &str,
        path: &str,
        show_hidden: bool,
        wake: Option<FolderListWake>,
    ) -> FolderListHandle {
        if validate_sync_id(node_id, "folder_list_request.node_id").is_err()
            || validate_folder_list_request_path(path).is_err()
        {
            fire_wakes(wake);
            return FolderListHandle::ready(Err(FolderListError::Invalid));
        }

        let mut st = self.0.lock();
        if !st.core.0 {
            drop(st);
            fire_wakes(wake);
            return FolderListHandle::ready(Err(FolderListError::HomeOffline));
        }
        if !st.folder_list.hub_supported() {
            drop(st);
            fire_wakes(wake);
            return FolderListHandle::ready(Err(FolderListError::HomeTooOld));
        }
        let eff_role = st.granted_role.unwrap_or(self.0.0.1);
        if eff_role != DeviceRole::Full {
            drop(st);
            fire_wakes(wake);
            return FolderListHandle::ready(Err(FolderListError::RoleDenied));
        }
        let node_known_offline = st
            .core
            .3
            .as_ref()
            .is_some_and(|board| board.nodes.iter().any(|node| node.node_id == node_id && !node.online));
        if node_known_offline {
            drop(st);
            fire_wakes(wake);
            return FolderListHandle::ready(Err(FolderListError::HomeOffline));
        }

        let (handle, wakes) = st.folder_list.state.start_request(
            DEFAULT_FOLDER_LIST_CONSUMER_ID,
            node_id,
            path,
            show_hidden,
            Instant::now(),
            DEFAULT_FOLDER_LIST_CLIENT_TIMEOUT,
            wake,
        );
        self.0.wake(st);
        fire_wakes(wakes);
        handle
    }
}

pub(super) fn flush_folder_list_outbound(ctx: &mut SubRun<'_>) -> (bool, bool) {
    let (payload, wakes) = ctx.2.lock().folder_list.take_outbound(Instant::now());
    fire_wakes(wakes);
    let Some(payload) = payload else {
        return (true, false);
    };
    if send_payload(ctx.0, payload).is_err() {
        return (false, true);
    }
    (true, true)
}

pub(super) fn apply_reply(ctx: &mut SubRun<'_>, reply: &FolderListReply) -> bool {
    let wake = ctx.2.lock().folder_list.state.on_reply(reply, Instant::now());
    fire_wakes(wake);
    true
}
