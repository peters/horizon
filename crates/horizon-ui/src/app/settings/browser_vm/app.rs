//! The window-side effects of the Browser VM section: the host bridge runs every request
//! off the UI thread.
use egui::Context;
#[cfg(test)]
use horizon_core::SshConnection;

use super::{Action, READ_INTERVAL};
use crate::app::HorizonApp;
#[cfg(test)]
use crate::app::browser_vm_requests::DeviceRoute;
use crate::app::settings::SettingsTab;

impl HorizonApp {
    /// Keeps the run flag of the section current and reads the phase when it is due, before
    /// the section draws. An answer arrives in a later frame.
    pub(in crate::app) fn refresh_browser_vm_settings(&mut self, ctx: &Context) {
        let running = self.browser_create_host.provider_usage.browser_vm.running();
        let visible = self
            .settings
            .as_ref()
            .is_some_and(|editor| editor.active_tab == SettingsTab::BrowserVm);
        let request = self
            .settings
            .as_mut()
            .and_then(|editor| editor.browser_vm.sync(visible, running));
        if running {
            // A run in flight changes the record on its own thread. Frames carry the phase
            // and the run flag back into the section.
            ctx.request_repaint_after(READ_INTERVAL / 2);
        }
        if let Some(request) = request {
            self.queue_settings_browser_vm(request, ctx);
        }
    }

    /// Applies what the section recorded while it drew.
    pub(in crate::app) fn apply_browser_vm_settings(&mut self, ctx: &Context) {
        let actions = self
            .settings
            .as_mut()
            .map(|editor| editor.browser_vm.take_actions())
            .unwrap_or_default();
        for action in actions {
            match action {
                Action::Queue(request) => self.queue_settings_browser_vm(request, ctx),
            }
        }
    }
}

/// The SSH route of the Browser VM display.
#[cfg(test)]
pub(super) fn device_connection(route: &DeviceRoute) -> Option<SshConnection> {
    if route.is_loopback() {
        return None;
    }
    Some(SshConnection {
        host: route.host.clone(),
        user: Some(route.user.clone()),
        ..SshConnection::default()
    })
}
