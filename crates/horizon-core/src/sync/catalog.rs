//! Home-side catalog types published over Device Sync.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use horizon_sync_protocol::{MAX_SYNC_PANELS_PER_WORKSPACE, MAX_SYNC_TOTAL_PANELS, validate_sync_id};

use super::{
    SyncActivePrompt, SyncBrowserHandle, SyncBrowserPanelMeta, SyncDesktopTarget, SyncDeviceHandle,
    SyncDevicePanelMeta, SyncMachineSummary, SyncPanelKind, SyncPanelSummary, SyncPendingRestart, SyncTerminalHandle,
    SyncWorkspaceSummary,
};
use crate::conversation_assets::PanelConversationAssetSource;
use crate::{DirectDesktopHandle, TitlePermission};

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
    /// Connection grants only. A direct desktop has no frame exporter or relayed input.
    pub direct_desktop: Option<DirectDesktopHandle>,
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
            direct_desktop: None,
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

    /// Register a direct desktop without a media or input handle.
    #[must_use]
    pub fn new_direct_desktop(
        id: &str,
        ws: &str,
        name: &str,
        mut meta: SyncDevicePanelMeta,
        handle: Option<DirectDesktopHandle>,
    ) -> Self {
        let mut reg = Self::new(id, ws, name, SyncPanelKind::Device, None);
        if horizon_sync_protocol::is_direct_desktop_id(id) {
            reg.direct_desktop = handle;
        }
        let status = reg.direct_desktop.as_ref().and_then(DirectDesktopHandle::progress);
        meta.connected &= status.is_some_and(|s| s.connected);
        meta.desktop_control &= meta.connected && !meta.view_only && status.is_some_and(|s| s.control);
        meta.view_only = !meta.desktop_control;
        reg.summary.device_meta = Some(meta);
        reg
    }

    #[must_use]
    pub fn new_device(id: &str, ws: &str, name: &str, meta: SyncDevicePanelMeta, device: SyncDeviceHandle) -> Self {
        if horizon_sync_protocol::is_conversation_desktop_id(id) {
            return Self::new_direct_desktop(id, ws, name, meta, None);
        }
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
    /// The computers that this home can open as managed desktops.
    pub desktops: Vec<SyncDesktopTarget>,
}

/// Only a negotiated direct desktop can occupy its reserved ID. It cannot have any media handles.
pub(super) fn published_panels(cat: &SyncNodeCatalog, direct: bool) -> Vec<&SyncPanelRegistration> {
    let (mut seen, mut per_ws, mut out) = (HashSet::new(), HashMap::new(), Vec::new());
    for p in &cat.panels {
        let s = &p.summary;
        if horizon_sync_protocol::is_attended_desktop_id(&s.panel_id) {
            continue;
        }
        if horizon_sync_protocol::is_direct_desktop_id(&s.panel_id)
            && (!direct
                || s.kind != SyncPanelKind::Device as i32
                || s.device_meta.is_none()
                || p.device.is_some()
                || p.terminal.is_some()
                || p.browser.is_some())
        {
            continue;
        }
        let valid = validate_sync_id(&s.panel_id, "id").is_ok() && validate_sync_id(&s.workspace_id, "id").is_ok();
        if out.len() >= MAX_SYNC_TOTAL_PANELS || !valid || !seen.insert(s.panel_id.as_str()) {
            continue;
        }
        let cnt = per_ws.entry(s.workspace_id.as_str()).or_insert(0usize);
        if *cnt < MAX_SYNC_PANELS_PER_WORKSPACE {
            *cnt += 1;
            out.push(p);
        }
    }
    out
}
