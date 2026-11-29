use std::time::{Duration, Instant};

use horizon_browser_control::manifest::screenshot::{self, Operation, Outcome, ScreenshotInput};

use super::BrowserController;

impl BrowserController {
    pub(crate) async fn browser_screenshot(&self, input: ScreenshotInput) -> Result<Outcome, String> {
        let identity = self.identity();
        if !identity.workspace_scoped()
            || identity
                .host_instance
                .is_none_or(|host| !horizon_browser_control::manifest::valid_host_instance(host))
        {
            return Err("Browser screenshots require an agent launched inside Horizon with its host identity".into());
        }
        self.ensure_claim(&input.panel_id).map_err(|error| error.to_string())?;
        let panel_id = input.panel_id.clone();
        let started = Instant::now();
        let mut last_heartbeat = started;
        let timeout = Duration::from_secs(10);
        let request = screenshot::enqueue(self.identity(), Operation::BrowserScreenshot { input }, timeout)
            .map_err(|error| error.to_string())?;
        loop {
            if let Some(result) = screenshot::take_result(&request).map_err(|error| error.to_string())? {
                self.refresh_claim(&panel_id).map_err(|error| error.to_string())?;
                return Ok(result);
            }
            if started.elapsed() >= timeout + Duration::from_secs(5) {
                return Ok(Outcome::failed(
                    "host_timeout",
                    "The Horizon host did not answer within 15 seconds. Retry browser_screenshot after checking that the host is responsive.",
                ));
            }
            if last_heartbeat.elapsed() >= super::HEARTBEAT_INTERVAL {
                self.refresh_claim(&panel_id).map_err(|error| error.to_string())?;
                last_heartbeat = Instant::now();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}
