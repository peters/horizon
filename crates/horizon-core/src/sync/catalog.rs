//! Home-side catalog types published over Device Sync.

use std::path::PathBuf;

use super::{
    SyncActivePrompt, SyncBrowserHandle, SyncBrowserPanelMeta, SyncDeviceHandle, SyncDevicePanelMeta,
    SyncMachineSummary, SyncPanelKind, SyncPanelSummary, SyncPendingRestart, SyncTerminalHandle, SyncWorkspaceSummary,
};
use crate::conversation_assets::PanelConversationAssetSource;

#[derive(Clone)]
pub struct SyncPanelRegistration {
    pub summary: SyncPanelSummary,
    pub active_prompt: Option<SyncActivePrompt>,
    pub terminal: Option<SyncTerminalHandle>,
    /// Trusted local folder for file transfers. Absent for remote and non-terminal panels.
    pub file_working_dir: Option<PathBuf>,
    /// Panel-owned conversation asset roots captured via [`PanelConversationAssetSource::from_panel`].
    ///
    /// Shared with the desktop conversation view so the home picture server applies
    /// the exact same launch directory (never a `.` fallback) and attached-file rules.
    pub conversation_assets: PanelConversationAssetSource,
    pub browser: Option<SyncBrowserHandle>,
    pub device: Option<SyncDeviceHandle>,
}

impl SyncPanelRegistration {
    #[must_use]
    pub fn new(id: &str, ws: &str, name: &str, kind: SyncPanelKind, terminal: Option<SyncTerminalHandle>) -> Self {
        let mut summary = SyncPanelSummary::default();
        (summary.panel_id, summary.workspace_id) = (id.into(), ws.into());
        (summary.name, summary.kind) = (name.into(), kind as i32);
        Self {
            summary,
            active_prompt: None,
            terminal,
            file_working_dir: None,
            conversation_assets: PanelConversationAssetSource::disallowed(),
            browser: None,
            device: None,
        }
    }

    #[must_use]
    pub fn new_browser(id: &str, ws: &str, name: &str, meta: SyncBrowserPanelMeta, browser: SyncBrowserHandle) -> Self {
        let mut reg = Self::new(id, ws, name, SyncPanelKind::Browser, None);
        reg.summary.browser_meta = Some(meta);
        reg.browser = Some(browser);
        reg
    }

    #[must_use]
    pub fn new_device(id: &str, ws: &str, name: &str, meta: SyncDevicePanelMeta, device: SyncDeviceHandle) -> Self {
        device.set_cached_dims(meta.framebuffer_width, meta.framebuffer_height);
        let mut reg = Self::new(id, ws, name, SyncPanelKind::Device, None);
        reg.summary.device_meta = Some(meta);
        reg.device = Some(device);
        reg
    }
}

#[derive(Clone, Default)]
pub struct SyncNodeCatalog {
    pub workspaces: Vec<SyncWorkspaceSummary>,
    pub panels: Vec<SyncPanelRegistration>,
    pub machines: Vec<SyncMachineSummary>,
    /// The planned restart that this home announced, for its away devices.
    pub pending_restart: Option<SyncPendingRestart>,
}
