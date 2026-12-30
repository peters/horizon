//! The computers whose desktop this home may open: the list, a change of the list, and the panel of one session.
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::{
    AllowedDesktop, BackgroundWork, DesktopTarget, DeviceInput, HorizonHome, ManagedTargetId, PanelId, PanelKind,
    PanelOptions, PeriodicGate, RemoteHost, WorkSource, WorkspaceId,
};

use crate::app::HorizonApp;
use crate::remote_hosts_overlay::WorkspaceChoice;

const REFRESH_INTERVAL: Duration = Duration::from_mins(1);

/// The text for the person, the computer that is allowed now and the new list.
struct Changed {
    notice: String,
    allowed: Option<ManagedTargetId>,
    list: Vec<AllowedDesktop>,
}

struct Change {
    label: String,
    /// The workspace for the panel of a computer that gets the permission.
    destination: Option<WorkspaceChoice>,
    result: Receiver<Changed>,
}

#[derive(Debug, PartialEq, Eq)]
struct Finished {
    notice: String,
    open: Option<(ManagedTargetId, WorkspaceChoice)>,
}

/// The last list of allowed computers. A worker reads it, because it needs files and the private network.
#[derive(Default)]
pub(in crate::app) struct AllowedDesktops {
    list: Vec<AllowedDesktop>,
    refresh: Option<Receiver<Vec<AllowedDesktop>>>,
    change: Option<Change>,
    gate: PeriodicGate,
    work: BackgroundWork,
}

impl AllowedDesktops {
    pub(in crate::app) fn list(&self) -> &[AllowedDesktop] {
        &self.list
    }

    /// The host that a worker checks or changes now.
    pub(super) fn checking(&self) -> Option<&str> {
        self.change.as_ref().map(|change| change.label.as_str())
    }

    /// The person closed the list in which they asked for the desktop. A new list must not open it.
    pub(super) fn forget_open(&mut self) {
        if let Some(change) = &mut self.change {
            change.destination = None;
        }
    }

    #[cfg(test)]
    pub(in crate::app) fn push_for_test(&mut self, desktop: AllowedDesktop) {
        self.list.push(desktop);
    }

    /// Takes the end of a change. A list that a worker started to read before the change is out of date.
    fn finish_change(&mut self) -> Option<Finished> {
        let result = self.change.as_ref()?.result.try_recv();
        if matches!(result, Err(TryRecvError::Empty)) {
            return None;
        }
        let destination = self.change.take()?.destination;
        let Ok(changed) = result else {
            return Some(Finished {
                notice: "The change of the desktop access stopped".to_owned(),
                open: None,
            });
        };
        self.list = changed.list;
        self.refresh = None;
        Some(Finished {
            notice: changed.notice,
            open: changed.allowed.zip(destination),
        })
    }

    fn start_change(
        &mut self,
        ctx: &Context,
        home: HorizonHome,
        label: String,
        destination: Option<WorkspaceChoice>,
        change: impl FnOnce(&HorizonHome) -> (String, Option<ManagedTargetId>) + Send + 'static,
    ) -> Result<(), String> {
        if self.change.is_some() {
            return Err("Wait for the other computer first".to_owned());
        }
        let (tx, result) = channel();
        let ctx = ctx.clone();
        self.work
            .spawn(WorkSource::Sync, "allow-desktop", move |ticket| {
                let (notice, allowed) = change(&home);
                let list = horizon_core::allowed_desktops(&home);
                ticket.finish(
                    || tx.send(Changed { notice, allowed, list }).is_ok(),
                    || ctx.request_repaint(),
                );
            })
            .map_err(|error| error.to_string())?;
        self.change = Some(Change {
            label,
            destination,
            result,
        });
        Ok(())
    }
}

impl HorizonApp {
    /// Keep the list fresh while an away device or the overlay can show it.
    pub(super) fn refresh_allowed_desktops(&mut self, ctx: &Context) {
        if let Some(finished) = self.allowed_desktops.finish_change() {
            self.end_desktop_change(ctx, finished);
        }
        if self.remote_hosts_overlay.is_none() && !self.sync.publishes_board() {
            return;
        }
        let state = &mut self.allowed_desktops;
        if let Some(refresh) = &state.refresh {
            match refresh.try_recv() {
                Ok(list) => state.list = list,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {}
            }
            state.refresh = None;
        }
        if state.change.is_some() || !state.gate.due(&state.work, Instant::now(), REFRESH_INTERVAL) {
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

    /// Opening a computer unlocks its screen. Do it only while the person still has the list open.
    fn end_desktop_change(&mut self, ctx: &Context, finished: Finished) {
        self.show_desktop_notice(finished.notice);
        if let Some((target, destination)) = finished.open
            && self.remote_hosts_overlay.is_some()
        {
            self.dismiss_remote_hosts_overlay(ctx);
            self.open_desktop_here(ctx, &target, &destination);
        }
    }

    pub(super) fn allow_desktop_async(
        &mut self,
        ctx: &Context,
        host: RemoteHost,
        user: String,
        destination: WorkspaceChoice,
    ) {
        let home = self.session_store.home().clone();
        let started =
            self.allowed_desktops
                .start_change(ctx, home, host.label.clone(), Some(destination), move |home| {
                    match horizon_core::allow_desktop(home, &host, &user) {
                        Ok(id) => (format!("You can open the desktop of \"{}\" now", host.label), Some(id)),
                        Err(error) => (format!("Could not allow \"{}\": {error}", host.label), None),
                    }
                });
        if let Err(reason) = started {
            self.show_desktop_notice(reason);
        }
    }

    pub(super) fn remove_desktop_async(&mut self, ctx: &Context, target: ManagedTargetId) {
        let home = self.session_store.home().clone();
        let label = target.as_str().to_owned();
        let started = self
            .allowed_desktops
            .start_change(ctx, home, label.clone(), None, move |home| {
                let notice = match horizon_core::disallow_desktop(home, &target) {
                    Ok(()) => format!("No device can open the desktop of \"{label}\" now"),
                    Err(error) => format!("Could not remove \"{label}\": {error}"),
                };
                (notice, None)
            });
        if let Err(reason) = started {
            self.show_desktop_notice(reason);
        }
    }

    fn show_desktop_notice(&mut self, notice: String) {
        tracing::info!(%notice, "allowed desktops");
        if let Some(overlay) = self.remote_hosts_overlay.as_mut() {
            overlay.set_notice(notice);
        }
    }

    /// The panels of one computer, and whether each has a session that did not end.
    pub(in crate::app) fn managed_desktop_panels<'a>(
        &'a self,
        target: &'a ManagedTargetId,
    ) -> impl Iterator<Item = (PanelId, bool)> + 'a {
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

    /// Starts the one session of a computer and replaces the panels of sessions that ended. Returns `None` while
    /// another session is live.
    pub(in crate::app) fn start_allowed_desktop(
        &mut self,
        ctx: &Context,
        target: ManagedTargetId,
        local_id: String,
        workspace: WorkspaceId,
    ) -> Option<horizon_core::Result<PanelId>> {
        for id in ended_panels(self.managed_desktop_panels(&target))? {
            self.close_panel(id);
        }
        let options = PanelOptions {
            name: Some(target.as_str().to_owned()),
            kind: PanelKind::Device,
            local_id: Some(local_id),
            device_managed_target: Some(target),
            device_input: DeviceInput::Accepted,
            ..PanelOptions::default()
        };
        Some(self.start_desktop_viewer(ctx, options, workspace))
    }

    /// Opens a computer for the person at this window. A computer that is open already comes into view.
    pub(super) fn open_desktop_here(&mut self, ctx: &Context, target: &ManagedTargetId, destination: &WorkspaceChoice) {
        let live = self
            .managed_desktop_panels(target)
            .find_map(|(id, live)| live.then_some(id));
        let id = if let Some(id) = live {
            id
        } else {
            let workspace = self.resolve_remote_destination(ctx, destination);
            let local_id = format!("desktop-direct-{}", horizon_core::new_local_id());
            match self.start_allowed_desktop(ctx, target.clone(), local_id, workspace) {
                Some(Ok(id)) => id,
                Some(Err(error)) => {
                    tracing::error!(%error, "failed to open an allowed desktop");
                    return;
                }
                None => return,
            }
        };
        if let Some(state) = self.panel_render_caches.device_ui_state.get_mut(&id) {
            state.open_when_ready = true;
        }
        if let Some(workspace) = self.board.panel(id).map(|panel| panel.workspace_id) {
            self.reveal_new_panel(ctx, workspace, id);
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
    use horizon_core::RemoteHostStatus;

    use super::*;
    use crate::app::test_support::test_app;
    use crate::remote_hosts_overlay::RemoteHostsOverlay;

    fn desktop(name: &str) -> AllowedDesktop {
        AllowedDesktop {
            id: ManagedTargetId::parse(name).expect("name"),
            host: format!("{name}.example.test"),
            status: RemoteHostStatus::Online,
            last_seen_secs: None,
        }
    }

    #[test]
    fn a_new_session_never_replaces_a_live_session() {
        let ended = |id| (PanelId(id), false);
        assert_eq!(ended_panels([].into_iter()), Some(Vec::new()));
        assert_eq!(
            ended_panels([ended(1), ended(2)].into_iter()),
            Some(vec![PanelId(1), PanelId(2)])
        );
        assert_eq!(ended_panels([ended(1), (PanelId(2), true)].into_iter()), None);
    }

    #[test]
    fn a_change_gives_the_new_list_and_drops_an_older_read() {
        let mut desktops = AllowedDesktops::default();
        let (old, refresh) = channel();
        desktops.refresh = Some(refresh);
        let (tx, result) = channel();
        desktops.change = Some(Change {
            label: "workshop".into(),
            destination: Some(WorkspaceChoice::Default),
            result,
        });
        assert_eq!(desktops.finish_change(), None);
        assert_eq!(desktops.checking(), Some("workshop"));

        old.send(Vec::new()).expect("open");
        let list = vec![desktop("workshop")];
        let notice = "done".to_owned();
        let allowed = ManagedTargetId::parse("workshop").ok();
        let open = allowed.clone().zip(Some(WorkspaceChoice::Default));
        assert!(
            tx.send(Changed {
                notice: notice.clone(),
                allowed,
                list
            })
            .is_ok()
        );
        assert_eq!(desktops.finish_change(), Some(Finished { notice, open }));
        assert_eq!(desktops.list(), [desktop("workshop")]);
        assert_eq!(desktops.checking(), None);
        assert!(desktops.refresh.is_none(), "the older read has no effect");
    }

    #[test]
    fn a_change_that_stops_tells_the_person_and_permits_the_next() {
        let mut desktops = AllowedDesktops::default();
        let (tx, result) = channel::<Changed>();
        desktops.change = Some(Change {
            label: "workshop".into(),
            destination: Some(WorkspaceChoice::Default),
            result,
        });
        drop(tx);
        let finished = desktops.finish_change().expect("the person gets a text");
        assert_eq!(finished.open, None);
        assert_eq!(desktops.checking(), None);
    }

    #[test]
    fn a_new_permission_opens_the_computer_only_while_the_list_is_open() {
        let (_temp, mut app) = test_app();
        let ctx = Context::default();
        let target = ManagedTargetId::parse("workshop-not-real").expect("name");
        let finished = || Finished {
            notice: "done".into(),
            open: Some((target.clone(), WorkspaceChoice::Default)),
        };
        app.remote_hosts_overlay = None;
        app.end_desktop_change(&ctx, finished());
        assert_eq!(app.managed_desktop_panels(&target).count(), 0);

        app.remote_hosts_overlay = Some(RemoteHostsOverlay::new());
        app.end_desktop_change(&ctx, finished());
        assert_eq!(app.managed_desktop_panels(&target).count(), 1);
        assert!(app.remote_hosts_overlay.is_none());
    }

    #[test]
    fn a_list_that_the_person_closed_and_opened_again_does_not_open_the_computer() {
        let (_temp, mut app) = test_app();
        let ctx = Context::default();
        let target = ManagedTargetId::parse("workshop-not-real").expect("name");
        // No worker of this test reads the network.
        app.remote_hosts_refresh_in_flight = true;
        for (closes, panels) in [(true, 0), (false, 1)] {
            app.remote_hosts_overlay = None;
            app.toggle_remote_hosts_overlay(&ctx);
            let (tx, result) = channel();
            app.allowed_desktops.change = Some(Change {
                label: "workshop".into(),
                destination: Some(WorkspaceChoice::Default),
                result,
            });
            if closes {
                app.toggle_remote_hosts_overlay(&ctx);
                app.toggle_remote_hosts_overlay(&ctx);
            }
            tx.send(Changed {
                notice: "done".into(),
                allowed: Some(target.clone()),
                list: Vec::new(),
            })
            .expect("result");
            let finished = app.allowed_desktops.finish_change().expect("the end of the change");
            app.end_desktop_change(&ctx, finished);
            assert_eq!(app.managed_desktop_panels(&target).count(), panels);
            assert_eq!(app.remote_hosts_overlay.is_some(), closes);
        }
    }

    #[test]
    fn open_desktop_opens_one_panel_that_shows_its_picture_when_it_is_ready() {
        let (_temp, mut app) = test_app();
        let ctx = Context::default();
        let target = ManagedTargetId::parse("workshop-not-real").expect("name");
        app.open_desktop_here(&ctx, &target, &WorkspaceChoice::default());
        let panels: Vec<_> = app.managed_desktop_panels(&target).map(|(id, _)| id).collect();
        let [id] = panels[..] else {
            panic!("one panel: {panels:?}");
        };
        let panel = app.board.panel(id).expect("panel");
        assert_eq!(panel.device().map(|device| device.input), Some(DeviceInput::Accepted));
        assert!(app.panel_render_caches.device_ui_state[&id].open_when_ready);
    }
}
