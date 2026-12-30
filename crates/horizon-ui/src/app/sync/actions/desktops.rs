//! The managed desktops that a home offers to its away devices, and the request of a device to open one.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::sync::{SyncDesktopReach, SyncDesktopTarget, SyncInputOutcome, SyncOpenDesktopAction};
use horizon_core::{
    AllowedDesktop, BackgroundWork, DesktopTarget, DeviceInput, ManagedTargetId, PanelId, PanelKind, PanelOptions,
    PeriodicGate, RemoteHostStatus, WorkSource,
};

use crate::app::HorizonApp;

const REFRESH_INTERVAL: Duration = Duration::from_mins(1);

/// The last list of allowed computers. A worker reads it, because it needs files and the private network.
#[derive(Default)]
pub(in crate::app::sync) struct AllowedDesktops {
    list: Vec<AllowedDesktop>,
    refresh: Option<Receiver<Vec<AllowedDesktop>>>,
    gate: PeriodicGate,
    work: BackgroundWork,
}

impl HorizonApp {
    pub(super) fn refresh_allowed_desktops(&mut self, ctx: &Context) {
        if self.sync.home_service.is_none() && self.sync.pub_sub.0.is_none() {
            return;
        }
        let state = &mut self.sync.allowed_desktops;
        if let Some(refresh) = &state.refresh {
            match refresh.try_recv() {
                Ok(list) => state.list = list,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {}
            }
            state.refresh = None;
        }
        if !state.gate.due(&state.work, Instant::now(), REFRESH_INTERVAL) {
            return;
        }
        let (tx, rx) = channel();
        let home = self.session_store.home().clone();
        let ctx = ctx.clone();
        let started = state.work.spawn(WorkSource::Sync, "allowed-desktops", move |ticket| {
            let list = horizon_core::allowed_desktops(&home);
            ticket.finish(|| tx.send(list).is_ok(), || ctx.request_repaint());
        });
        match started {
            Ok(()) => state.refresh = Some(rx),
            Err(error) => tracing::warn!(%error, "cannot read the allowed desktops"),
        }
    }

    pub(in crate::app::sync) fn collect_sync_desktops(&self) -> Vec<SyncDesktopTarget> {
        self.sync
            .allowed_desktops
            .list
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

    /// The panels of one computer, and whether each has a session that did not end.
    fn managed_desktop_panels<'a>(&'a self, target: &'a ManagedTargetId) -> impl Iterator<Item = (PanelId, bool)> + 'a {
        self.board.panels.iter().filter_map(move |panel| {
            let device = panel.device()?;
            matches!(&device.desktop_target, Some(DesktopTarget::Managed(id)) if id == target).then(|| {
                let state = self.panel_render_caches.device_ui_state.get(&panel.id);
                (
                    panel.id,
                    state.is_some_and(|state| state.direct_desktop_handle().is_some()),
                )
            })
        })
    }

    /// Opens one allowed computer for the person at an away device. The operator gave the access when they made the
    /// target. The request can name a target of the list only, never a route.
    pub(super) fn exec_open_desktop(&mut self, ctx: &Context, a: &SyncOpenDesktopAction) -> (SyncInputOutcome, String) {
        let known = self
            .sync
            .allowed_desktops
            .list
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
        let Some(ended) = ended_panels(self.managed_desktop_panels(&target)) else {
            return (SyncInputOutcome::Refused, "This computer is already open".into());
        };
        for id in ended {
            self.close_panel(id);
        }
        let options = PanelOptions {
            name: Some(target.as_str().to_owned()),
            kind: PanelKind::Device,
            local_id: Some(a.panel_id.clone()),
            device_managed_target: Some(target),
            device_input: DeviceInput::Accepted,
            ..PanelOptions::default()
        };
        let workspace = self.resolve_active_local_workspace(ctx, None);
        match self.start_desktop_viewer(ctx, options, workspace) {
            Ok(_) => (SyncInputOutcome::Delivered, String::new()),
            Err(error) => (SyncInputOutcome::Refused, error.to_string()),
        }
    }
}

/// The panels that a new session replaces, or `None` while one session is live. A computer has one session at a time.
fn ended_panels(mut panels: impl Iterator<Item = (PanelId, bool)>) -> Option<Vec<PanelId>> {
    panels.try_fold(Vec::new(), |mut ended, (id, live)| {
        (!live).then(|| {
            ended.push(id);
            ended
        })
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use horizon_core::sync::{SyncBoardAction, SyncBoardActionKind};

    use super::*;
    use crate::app::test_support::test_app;

    const FIRST: &str = "desktop-direct-11111111-1111-4111-8111-111111111111";
    const SECOND: &str = "desktop-direct-22222222-2222-4222-8222-222222222222";

    fn allow(app: &mut HorizonApp, name: &str, status: RemoteHostStatus, last_seen_secs: Option<i64>) {
        app.sync.allowed_desktops.list.push(AllowedDesktop {
            id: ManagedTargetId::parse(name).expect("name"),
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
    fn sync_open_desktop_never_replaces_a_live_session() {
        let ended = |id| (PanelId(id), false);
        assert_eq!(ended_panels([].into_iter()), Some(Vec::new()));
        assert_eq!(
            ended_panels([ended(1), ended(2)].into_iter()),
            Some(vec![PanelId(1), PanelId(2)])
        );
        assert_eq!(ended_panels([ended(1), (PanelId(2), true)].into_iter()), None);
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
