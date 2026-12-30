//! The managed desktops that a home offers to its away devices, and the request of a device to open one.

use egui::Context;
use horizon_core::RemoteHostStatus;
use horizon_core::sync::{SyncDesktopReach, SyncDesktopTarget, SyncInputOutcome, SyncOpenDesktopAction};

use super::super::SyncController;
use crate::app::HorizonApp;

impl SyncController {
    /// Whether an away device can see the board of this process.
    pub(in crate::app) fn publishes_board(&self) -> bool {
        self.home_service.is_some() || self.pub_sub.0.is_some()
    }
}

impl HorizonApp {
    pub(in crate::app::sync) fn collect_sync_desktops(&self) -> Vec<SyncDesktopTarget> {
        self.allowed_desktops
            .list()
            .iter()
            .map(|desktop| SyncDesktopTarget {
                target_id: desktop.id.as_str().to_owned(),
                reach: match desktop.status {
                    RemoteHostStatus::Unknown => SyncDesktopReach::Unspecified,
                    RemoteHostStatus::Online => SyncDesktopReach::Online,
                    RemoteHostStatus::Offline => SyncDesktopReach::Offline,
                } as i32,
                last_seen_ms: desktop
                    .last_seen_secs
                    .and_then(|secs| u64::try_from(secs).ok())
                    .map_or(0, |secs| secs.saturating_mul(1_000)),
                panel_id: self
                    .managed_desktop_panels(&desktop.id)
                    .find(|&(_, live)| live)
                    .and_then(|(id, _)| self.board.panel(id))
                    .map(|panel| panel.local_id.clone())
                    .unwrap_or_default(),
            })
            .collect()
    }

    /// Opens one allowed computer for the person at an away device. The operator gave the access when they made the
    /// target. The request can name a target of the list only, never a route.
    pub(super) fn exec_open_desktop(&mut self, ctx: &Context, a: &SyncOpenDesktopAction) -> (SyncInputOutcome, String) {
        let known = self
            .allowed_desktops
            .list()
            .iter()
            .find(|desktop| desktop.id.as_str() == a.target_id);
        let Some(target) = known.map(|desktop| desktop.id.clone()) else {
            return (
                SyncInputOutcome::TargetMissing,
                "The home does not allow this computer".into(),
            );
        };
        if self.board.panel_id_by_local_id(&a.panel_id).is_some() {
            return (SyncInputOutcome::Delivered, String::new());
        }
        let workspace = self.resolve_active_local_workspace(ctx, None);
        match self.start_allowed_desktop(ctx, target, a.panel_id.clone(), workspace) {
            Some(Ok(_)) => (SyncInputOutcome::Delivered, String::new()),
            Some(Err(error)) => (SyncInputOutcome::Refused, error.to_string()),
            None => (SyncInputOutcome::Refused, "This computer is already open".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use horizon_core::sync::{SyncBoardAction, SyncBoardActionKind};
    use horizon_core::{AllowedDesktop, DeviceInput, ManagedTargetId, PanelKind, PanelOptions};

    use super::*;
    use crate::app::test_support::test_app;

    const FIRST: &str = "desktop-direct-11111111-1111-4111-8111-111111111111";
    const SECOND: &str = "desktop-direct-22222222-2222-4222-8222-222222222222";

    fn allow(app: &mut HorizonApp, name: &str, status: RemoteHostStatus, last_seen_secs: Option<i64>) {
        app.allowed_desktops.push_for_test(AllowedDesktop {
            id: ManagedTargetId::parse(name).expect("name"),
            host: format!("{name}.example.test"),
            status,
            last_seen_secs,
        });
    }

    fn open(app: &mut HorizonApp, ctx: &Context, target_id: &str, panel_id: &str) -> SyncInputOutcome {
        let action = SyncBoardAction {
            action: Some(SyncBoardActionKind::OpenDesktop(SyncOpenDesktopAction {
                target_id: target_id.into(),
                panel_id: panel_id.into(),
            })),
        };
        app.execute_inbound_board_action(ctx, "phone", action).0
    }

    fn desktops(app: &HorizonApp) -> Vec<&str> {
        let panels = app.board.panels.iter();
        panels
            .filter(|panel| panel.device().is_some())
            .map(|panel| panel.local_id.as_str())
            .collect()
    }

    /// No target has a profile here, so each session ends without a connection.
    fn wait_for_the_end(app: &HorizonApp, panel_id: &str) {
        let id = app.board.panel_id_by_local_id(panel_id).expect("panel");
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.panel_render_caches.device_ui_state[&id]
            .direct_desktop_handle()
            .is_some()
        {
            assert!(Instant::now() < deadline, "the session did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn sync_open_desktop_opens_an_allowed_computer_once_and_keeps_the_focus() {
        let (_temp, mut app) = test_app();
        let ctx = Context::default();
        allow(&mut app, "workshop-not-real", RemoteHostStatus::Online, None);
        let workspace = app.board.ensure_workspace();
        let options = PanelOptions {
            kind: PanelKind::Shell,
            ..PanelOptions::default()
        };
        let focused = app.board.create_panel(options, workspace).expect("panel");
        app.board.focus(focused);

        let missing = open(&mut app, &ctx, "elsewhere", FIRST);
        assert_eq!(missing, SyncInputOutcome::TargetMissing);
        assert!(desktops(&app).is_empty());

        for _ in 0..2 {
            let outcome = open(&mut app, &ctx, "workshop-not-real", FIRST);
            assert_eq!(outcome, SyncInputOutcome::Delivered);
            assert_eq!(desktops(&app), [FIRST]);
        }
        assert_eq!(app.board.focused, Some(focused));
        let id = app.board.panel_id_by_local_id(FIRST).expect("panel");
        let device = app.board.panel(id).and_then(|panel| panel.device()).expect("device");
        assert_eq!(device.input, DeviceInput::Accepted);
        assert!(app.panel_render_caches.device_ui_state[&id].owner.is_none());

        wait_for_the_end(&app, FIRST);
        let outcome = open(&mut app, &ctx, "workshop-not-real", SECOND);
        assert_eq!(outcome, SyncInputOutcome::Delivered);
        assert_eq!(desktops(&app), [SECOND], "a session that ended leaves no panel");
    }

    #[test]
    fn sync_desktop_list_has_only_the_name_the_reach_and_the_time() {
        let (_temp, mut app) = test_app();
        allow(&mut app, "workshop", RemoteHostStatus::Online, None);
        allow(&mut app, "office", RemoteHostStatus::Offline, Some(1_700_000_000));
        allow(&mut app, "attic", RemoteHostStatus::Unknown, Some(-1));
        let entry = |name: &str, reach: SyncDesktopReach, last_seen_ms| SyncDesktopTarget {
            target_id: name.into(),
            reach: reach as i32,
            last_seen_ms,
            panel_id: String::new(),
        };
        assert_eq!(
            app.collect_sync_desktops(),
            [
                entry("workshop", SyncDesktopReach::Online, 0),
                entry("office", SyncDesktopReach::Offline, 1_700_000_000_000),
                entry("attic", SyncDesktopReach::Unspecified, 0),
            ]
        );
    }
}
