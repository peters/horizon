use std::time::Instant;

use horizon_core::browser::{BackendKind, BrowserStatus};

use super::HorizonApp;

/// Driver errors can include the process's stderr. Only send the fixed guidance.
pub(super) fn browser_launch_hint(backend: BackendKind, location: &str) -> String {
    let check = match backend {
        BackendKind::ChromiumCdp => "Check that Chrome or Chromium is installed",
        BackendKind::FirefoxBidi => "Check that Firefox and geckodriver are installed",
        BackendKind::SafariWebDriver => "Check that Safari allows remote automation",
    };
    format!("The browser could not start. {check} {location}, then try again.")
}

impl HorizonApp {
    pub(super) fn close_ended_browser_panels(&mut self) -> bool {
        let ended: Vec<_> = self
            .board
            .ended_browser_panels()
            // The create result must retain its typed backend/provider failure.
            .filter(|id| !self.browser_create_is_pending(*id))
            .collect();
        for &id in &ended {
            if let Some(panel) = self.board.panel(id)
                && let Some(browser) = panel.browser()
            {
                let failed = matches!(browser.status, BrowserStatus::Error { .. })
                    || matches!(browser.status, BrowserStatus::Stopped { code: Some(code) } if code != 0);
                tracing::info!(panel_id = id.0, failed, "closing ended browser panel");
                if failed
                    && browser.url.is_none()
                    && !browser.is_remote()
                    && !browser.is_remote_host()
                    && panel.visible
                    && self.board.focused == Some(id)
                    && self.is_panel_visible_in_board_mode(id)
                {
                    self.sync.set_notice(
                        browser_launch_hint(browser.backend(), "on this computer"),
                        Instant::now(),
                    );
                }
            }
            if self.fullscreen_panel == Some(id) {
                self.fullscreen_panel = None;
            }
            self.close_panel(id);
            self.panel_screen_rects.remove(&id);
            self.terminal_body_screen_rects.remove(&id);
        }
        if !ended.is_empty() {
            self.mark_runtime_dirty();
        }
        !ended.is_empty()
    }
}

#[cfg(test)]
mod tests;
