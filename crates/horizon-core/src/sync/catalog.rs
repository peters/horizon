//! Home-side catalog types published over Device Sync.

use std::path::PathBuf;

use super::{
    SyncActivePrompt, SyncBrowserHandle, SyncBrowserPanelMeta, SyncDeviceHandle, SyncDevicePanelMeta,
    SyncMachineSummary, SyncPanelKind, SyncPanelSummary, SyncPendingRestart, SyncTerminalHandle, SyncWorkspaceSummary,
};
use crate::TitlePermission;
use crate::conversation_assets::PanelConversationAssetSource;

#[derive(Clone)]
pub struct SyncPanelRegistration {
    pub summary: SyncPanelSummary,
    pub active_prompt: Option<SyncActivePrompt>,
    /// Only approvals derived from a title and parsed screen require this
    /// terminal generation. Hook prompts keep their own lifecycle.
    pub title_permission: Option<TitlePermission>,
    /// The menu that the ID of a hook prompt stands for, when the home saw it on the screen.
    pub prompt_menu: Option<u64>,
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
            title_permission: None,
            prompt_menu: None,
            terminal,
            file_working_dir: None,
            conversation_assets: PanelConversationAssetSource::disallowed(),
            browser: None,
            device: None,
        }
    }

    /// The catalog can lag behind the PTY. An input that came after the look of the home ends an approval at once.
    /// Other output does not: the home looks again, and an answer looks for itself.
    pub(super) fn current_prompt(&self) -> Option<&SyncActivePrompt> {
        let prompt = self.active_prompt.as_ref()?;
        if let Some(permission) = &self.title_permission {
            let terminal = self.terminal.as_ref()?;
            if prompt.prompt_id != permission.id()
                || !terminal.is_live()
                || !permission.is_open(terminal.prompt_inputs())
            {
                return None;
            }
        } else if TitlePermission::recognizes_id(&prompt.prompt_id) {
            return None;
        }
        Some(prompt)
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

impl TitlePermission {
    pub(crate) const MAX_AGE_MS: u32 = 500;

    /// This ID selects the short-lived delivery path on the away desktop.
    /// The home accepts only the choice bound to its own current screen.
    #[must_use]
    pub fn recognizes_id(id: &str) -> bool {
        id.starts_with(Self::PREFIX)
    }

    #[must_use]
    pub fn prompt(&self) -> SyncActivePrompt {
        SyncActivePrompt {
            prompt_id: self.id().to_owned(),
            label: crate::SYNC_PROMPT_LABEL_PERMISSION.into(),
            approve_bytes: vec![b'1'],
            reject_bytes: vec![self.refusal],
        }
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
