use std::sync::Arc;
use std::time::Duration;

use browserctl_core::{BackendKind, BrowserConfig, BrowserSession, BrowserShutdownSignal, FrameSlot};

use super::{BrowserPanelState, BrowserStatus, FORCED_CHROME_SHUTDOWN_WAIT, shared_session};

/// A superseded engine whose process is still finishing shutdown in parallel
/// while a different backend has already started in its own profile directory.
pub(super) struct RetiringTeardown {
    backend: BackendKind,
    signal: BrowserShutdownSignal,
    profile_guard: Option<shared_session::PersistentProfileShutdownGuard>,
}

/// What a panel goes back to when the engine it changed to cannot start.
pub(super) struct BackendRollback {
    config: BrowserConfig,
    shared_session: Option<Arc<shared_session::ProfileSession>>,
    persistent_profile_id: Option<String>,
    target: Option<String>,
}

impl BrowserPanelState {
    /// Stop the current driver and launch a replacement using another backend.
    ///
    /// Because Chromium and Firefox own disjoint profile subdirectories
    /// (`<panel_root>/chromium` vs `<panel_root>/firefox`) and separate driver
    /// ports, a live cross-backend switch retires the old session in the
    /// background, isolates the replacement on a fresh [`FrameSlot`], and starts
    /// the new engine immediately without waiting for the old process to exit.
    /// Switching back to the retiring engine before its teardown finishes still
    /// defers until that backend releases its profile lock.
    /// When the replacement cannot start, the panel goes back to the backend
    /// that it had (see [`Self::roll_back_failed_backend_switch`]).
    pub fn switch_backend(&mut self, backend: BackendKind) {
        if self.teach.is_some() || self.config.backend == backend || self.is_remote() || self.is_remote_host() {
            // A remote session's browser is fixed by its target, and the engine
            // of a page of a browser host is fixed by the profile of that host.
            return;
        }
        if self.is_shared_session() {
            self.navigation_error = Some("Shared browser panels must keep the same backend".into());
            return;
        }
        let target = self.relaunch_target();
        let (config, next_shared_session) = match self.config_for_backend(backend) {
            Ok(replacement) => replacement,
            Err(error) => {
                self.navigation_error = Some(error.to_string());
                return;
            }
        };
        let old_config = std::mem::replace(&mut self.config, config);
        let old_group = std::mem::replace(&mut self.shared_session, next_shared_session);
        let old_persistent = old_group
            .as_ref()
            .filter(|group| shared_session::is_persistent_profile(group.profile_id()))
            .map(|group| group.profile_id().to_string());
        // A panel that is not running has no working backend to go back to.
        let rollback = self.status.is_alive().then(|| {
            let shared_session = if old_persistent.is_some() {
                None
            } else {
                old_group.clone()
            };
            Box::new(BackendRollback {
                config: old_config.clone(),
                shared_session,
                persistent_profile_id: old_persistent.clone(),
                target: target.clone(),
            })
        });
        self.persisted_config_changed = true;
        if let Some(old_session) = self.session.take() {
            let old_signal = BrowserSession::shutdown_signal(*old_session);
            let profile_guard = if old_persistent.is_some()
                && let Some(group) = old_group
                && Arc::strong_count(&group) == 1
            {
                let hold_guard = !old_signal.is_complete();
                shared_session::register_closing(&old_config, group, hold_guard)
            } else {
                None
            };
            self.retiring_teardowns.push(RetiringTeardown {
                backend: old_config.backend,
                signal: old_signal,
                profile_guard,
            });
            self.swap_frame_slot();
            self.launch_session(target);
        } else {
            self.frame_slot.clear();
            self.frame_slot.clear_backend_capabilities();
            self.launch_session(target);
            if old_persistent.is_some()
                && let Some(group) = old_group
                && Arc::strong_count(&group) == 1
            {
                let hold_guard = self
                    .teardown_signal
                    .as_ref()
                    .is_some_and(|signal| !signal.is_complete());
                self.retiring_profile_guard = shared_session::register_closing(&old_config, group, hold_guard);
            }
        }
        self.backend_rollback = rollback;
    }

    fn swap_frame_slot(&mut self) {
        let fresh = Arc::new(FrameSlot::new());
        if let Some(bridge) = &self.sync_publisher {
            bridge.replace_frame_slot(Arc::clone(&fresh));
        }
        self.frame_slot = fresh;
    }

    pub(super) fn prune_retiring_teardowns(&mut self) {
        let before = self.retiring_teardowns.len();
        self.retiring_teardowns.retain(|item| !item.signal.is_complete());
        if self.retiring_teardowns.len() != before {
            shared_session::prune_idle_closing_profiles();
        }
    }

    pub(super) fn has_retiring_backend(&self, backend: BackendKind) -> bool {
        self.retiring_teardowns
            .iter()
            .any(|item| item.backend == backend && !item.signal.is_complete())
    }

    pub(crate) fn take_retiring_shutdown_signals(
        &mut self,
    ) -> Vec<(
        BrowserShutdownSignal,
        Option<shared_session::PersistentProfileShutdownGuard>,
    )> {
        self.retiring_teardowns
            .drain(..)
            .map(|item| (item.signal, item.profile_guard))
            .collect()
    }

    pub(super) fn wait_all_shutdown_signals(&mut self, timeout: Duration) -> bool {
        let mut all_ok = self
            .take_shutdown_signal()
            .is_none_or(|signal| signal.wait(timeout) || signal.force_cleanup(FORCED_CHROME_SHUTDOWN_WAIT));
        for (signal, _guard) in self.take_retiring_shutdown_signals() {
            if !(signal.wait(timeout) || signal.force_cleanup(FORCED_CHROME_SHUTDOWN_WAIT)) {
                all_ok = false;
            }
        }
        all_ok
    }

    /// The new backend reached `Ready`: the change is complete.
    pub(super) fn commit_backend_switch(&mut self) {
        self.backend_rollback = None;
    }

    /// Go back to the previous backend when the session of a backend change
    /// ended before it was ready. The panel stays open, and
    /// `navigation_error` tells why the change did not occur. Returns `true`
    /// when the panel went back.
    pub(super) fn roll_back_failed_backend_switch(&mut self) -> bool {
        if self.backend_rollback.is_none() || !self.has_ended() {
            return false;
        }
        let Some(rollback) = self.backend_rollback.take() else {
            return false;
        };
        let failed = self.config.backend;
        let cause = match &self.status {
            BrowserStatus::Error { message } => message.clone(),
            _ => "the browser stopped before it was ready".to_string(),
        };
        tracing::warn!(
            panel = %self.panel_local_id,
            failed = failed.display_name(),
            restored = rollback.config.backend.display_name(),
            %cause,
            "browser engine change failed; the panel goes back to its engine"
        );
        let message = format!(
            "{} could not start, so this panel is on {} again: {cause}",
            failed.display_name(),
            rollback.config.backend.display_name()
        );
        let BackendRollback {
            config,
            shared_session,
            persistent_profile_id,
            target,
        } = *rollback;
        let restored_session = match (shared_session, persistent_profile_id) {
            (Some(group), _) => Some(group),
            (None, Some(profile_id)) => {
                shared_session::acquire_for_panel(&config, &profile_id, &self.panel_local_id).ok()
            }
            (None, None) => None,
        };
        self.config = config;
        self.shared_session = restored_session;
        self.persisted_config_changed = true;
        self.frame_slot.clear();
        self.frame_slot.clear_backend_capabilities();
        self.launch_session(target);
        self.navigation_error = Some(message);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use browserctl_core::BackendKind;
    use browserctl_core::session::BrowserShutdownSignal;

    use super::super::{BrowserPanelState, BrowserStatus};

    /// A running panel whose old driver stays in teardown, so a backend change
    /// queues the replacement and starts no browser.
    fn running_panel() -> (BrowserPanelState, std::sync::mpsc::Sender<()>) {
        let (completion, receiver) = std::sync::mpsc::channel();
        let mut panel = BrowserPanelState::inert();
        panel.status = BrowserStatus::Ready;
        panel.url = Some("https://example.test/page".into());
        panel.teardown_signal = Some(Box::new(BrowserShutdownSignal::for_test(receiver)));
        (panel, completion)
    }

    fn fail_start(panel: &mut BrowserPanelState, message: &str) {
        panel.pending_relaunch = None;
        panel.status = BrowserStatus::Error {
            message: message.into(),
        };
    }

    #[test]
    fn a_backend_that_cannot_start_puts_the_panel_back_on_its_backend() {
        let (mut panel, completion) = running_panel();
        let before = panel.backend();
        let other = if before == BackendKind::FirefoxBidi {
            BackendKind::ChromiumCdp
        } else {
            BackendKind::FirefoxBidi
        };

        panel.switch_backend(other);
        assert_eq!(panel.backend(), other);
        assert!(
            !panel.roll_back_failed_backend_switch(),
            "a change that is in progress stays"
        );

        fail_start(&mut panel, "binary is not a browser executable");
        assert!(panel.has_ended());
        assert!(panel.drain_events().had_output);

        assert_eq!(panel.backend(), before);
        assert!(!panel.has_ended(), "the panel stays open");
        assert!(panel.status.is_alive());
        assert_eq!(
            panel.relaunch_target().as_deref(),
            Some("https://example.test/page"),
            "the page of the panel opens again"
        );
        let error = panel.navigation_error.clone().expect("the cause is shown");
        assert!(error.contains(other.display_name()) && error.contains(before.display_name()));
        assert!(error.contains("binary is not a browser executable"));

        // The old backend has no second fallback.
        fail_start(&mut panel, "gone");
        assert!(!panel.roll_back_failed_backend_switch());
        assert!(panel.has_ended());
        drop(completion);
    }

    #[test]
    fn a_backend_that_became_ready_has_no_fallback() {
        let (mut panel, completion) = running_panel();
        let other = if panel.backend() == BackendKind::FirefoxBidi {
            BackendKind::ChromiumCdp
        } else {
            BackendKind::FirefoxBidi
        };
        panel.switch_backend(other);
        panel.commit_backend_switch();

        fail_start(&mut panel, "the browser stopped later");
        assert!(!panel.roll_back_failed_backend_switch());
        assert_eq!(panel.backend(), other);
        drop(completion);
    }

    #[test]
    fn a_panel_that_was_not_running_has_no_fallback() {
        let (mut panel, completion) = running_panel();
        panel.status = BrowserStatus::Stopped { code: None };
        let other = if panel.backend() == BackendKind::FirefoxBidi {
            BackendKind::ChromiumCdp
        } else {
            BackendKind::FirefoxBidi
        };
        panel.switch_backend(other);
        fail_start(&mut panel, "cannot start");
        assert!(!panel.roll_back_failed_backend_switch());
        assert_eq!(panel.backend(), other);
        drop(completion);
    }

    #[test]
    fn retiring_teardown_of_other_backend_does_not_block_target_backend() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut panel = BrowserPanelState::inert();
        panel.config.backend = BackendKind::FirefoxBidi;
        panel.retiring_teardowns.push(super::RetiringTeardown {
            backend: BackendKind::ChromiumCdp,
            signal: BrowserShutdownSignal::for_test(rx),
            profile_guard: None,
        });

        assert!(
            panel.retry_ready(),
            "a retiring Chromium session must not block Firefox from starting in parallel"
        );

        // Switching back to Chromium while its retiring session is still running must wait.
        panel.config.backend = BackendKind::ChromiumCdp;
        assert!(!panel.retry_ready());

        tx.send(()).expect("complete retiring teardown");
        assert!(panel.retry_ready());
        assert!(panel.retiring_teardowns.is_empty());
    }

    #[test]
    fn swap_frame_slot_isolates_retiring_frames_and_updates_sync_handle() {
        let mut panel = BrowserPanelState::inert();
        let old_slot = Arc::clone(&panel.frame_slot);
        let sync_handle = panel.sync_handle();
        let _ = old_slot.store_rgb(8, 8, vec![10; 8 * 8 * 3]);
        assert_eq!(sync_handle.frame_slot().latest().map(|f| f.width), Some(8));

        panel.swap_frame_slot();
        assert!(!Arc::ptr_eq(&old_slot, &panel.frame_slot));
        assert!(Arc::ptr_eq(&panel.frame_slot, &sync_handle.frame_slot()));
        assert!(sync_handle.frame_slot().latest().is_none());

        // A late frame from the retiring old driver must not appear in the active slot.
        let _ = old_slot.store_rgb(16, 16, vec![99; 16 * 16 * 3]);
        assert!(panel.frame_slot.latest().is_none());
        assert!(sync_handle.frame_slot().latest().is_none());
    }
}
