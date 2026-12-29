use std::sync::mpsc::{Receiver, SyncSender};

use egui::FullOutput;

use super::super::SettingsTab;
use super::super::tests::{click_at, ephemeral, find_text, window_frame};
use super::*;
use crate::app::HorizonApp;
use crate::app::test_support::test_app_with_startup;

const ID: &str = "0123456789ab";

struct Requests(Receiver<worker::Job>);

impl Requests {
    fn try_recv(&mut self) -> Result<Command, TryRecvError> {
        let worker::Job::Write(command, ticket) = self.0.try_recv()? else {
            panic!("expected command");
        };
        ticket.finish_quiet();
        Ok(command)
    }
}

fn fixture() -> (RemoteDesktop, SyncSender<Event>, Requests) {
    let (worker, send, requests) = Worker::channels();
    let desktop = RemoteDesktop {
        worker: Some(worker),
        phase: Phase::Starting,
        ..RemoteDesktop::default()
    };
    (desktop, send, Requests(requests))
}

fn emit(send: &SyncSender<Event>, line: &str) {
    let reply = Reply::parse(line).expect("fixture record");
    assert!(send.try_send(Event::Reply(reply, Instant::now())).is_ok());
}

fn scan() -> Reply {
    Reply::parse(&format!(
        "QR horizon://desktop?v=1&ip=100.64.0.4&pin={}&invite={}&mode=view&name=5043",
        "ab".repeat(32),
        "cd".repeat(32)
    ))
    .expect("fixture invitation")
}

fn paint(ctx: &Context, app: &mut HorizonApp) -> FullOutput {
    let _ = window_frame(ctx, app, [1600.0, 1000.0], Vec::new());
    window_frame(ctx, app, [1600.0, 1000.0], Vec::new())
}

fn click(ctx: &Context, app: &mut HorizonApp, label: &str) {
    let rect = find_text(&paint(ctx, app), label).unwrap_or_else(|| panic!("missing button {label}"));
    let _ = window_frame(ctx, app, [1600.0, 1000.0], click_at(rect.center()));
}

#[test]
fn remote_desktop_requires_local_approval_and_stop_survives_settings_close() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let (desktop, events, mut commands) = fixture();
    app.remote_desktop = desktop;
    app.toggle_settings();
    app.settings.as_mut().unwrap().active_tab = SettingsTab::RemoteDesktop;
    emit(&events, "OFF");
    emit(&events, "IDLE");
    click(&ctx, &mut app, "Turn on");
    assert!(matches!(commands.try_recv(), Ok(Command::Enable(Mode::View))));
    emit(&events, "ON view");
    emit(&events, "IDLE");
    click(&ctx, &mut app, "Create QR code");
    assert!(matches!(commands.try_recv(), Ok(Command::Invite(name)) if name == "My computer"));
    assert!(events.try_send(Event::Reply(scan(), Instant::now())).is_ok());
    assert!(find_text(&paint(&ctx, &mut app), "Allow").is_none());
    emit(&events, "VERIFY 012345");
    let output = paint(&ctx, &mut app);
    assert!(find_text(&output, "012345").is_some());
    assert!(commands.try_recv().is_err());
    click(&ctx, &mut app, "Allow");
    assert!(matches!(commands.try_recv(), Ok(Command::Allow(code)) if code.as_str() == "012345"));
    emit(&events, &format!("DEVICE {ID}"));
    emit(&events, "IDLE");
    assert!(find_text(&paint(&ctx, &mut app), ID).is_some());
    let editor = app.settings.as_ref().unwrap();
    assert_eq!(editor.original, editor.buffer);
    emit(&events, &format!("ACTIVE {ID}"));
    for size in [[1600.0, 1000.0], [800.0, 600.0]] {
        let _ = window_frame(&ctx, &mut app, size, Vec::new());
        let output = window_frame(&ctx, &mut app, size, Vec::new());
        let stop = find_text(&output, "Stop sharing").unwrap();
        let panel = app.settings.as_ref().unwrap().panel_rect.unwrap();
        assert!(stop.left() > crate::app::SIDEBAR_WIDTH && stop.right() < panel.left());
    }
    app.toggle_settings();
    click(&ctx, &mut app, "Stop sharing");
    assert!(matches!(commands.try_recv(), Ok(Command::Stop)));
    emit(&events, "IDLE");
    assert!(find_text(&paint(&ctx, &mut app), "Stop sharing").is_none());
    assert_eq!(app.remote_desktop.devices, [ID]);
}

#[test]
fn remote_desktop_cancel_expiry_and_failure_drop_the_invitation() {
    let ctx = Context::default();
    let (mut desktop, events, mut requests) = fixture();
    emit(&events, "ON view");
    emit(&events, "IDLE");
    desktop.poll(&ctx);
    desktop.phase = Phase::Inviting;
    desktop.leave();
    assert!(matches!(requests.try_recv(), Ok(Command::Cancel)));
    desktop.receive(&ctx, scan(), Instant::now());
    emit(&events, "VERIFY 123456");
    emit(&events, "IDLE");
    desktop.poll(&ctx);
    assert!(matches!(desktop.phase, Phase::Idle));
    desktop.phase = Phase::Inviting;
    desktop.receive(&ctx, scan(), Instant::now());
    emit(&events, "VERIFY 123456");
    desktop.poll(&ctx);
    let Phase::Compare(_, deadline) = &mut desktop.phase else {
        panic!("expected number comparison");
    };
    *deadline = Instant::now();
    desktop.poll(&ctx);
    assert!(matches!(requests.try_recv(), Ok(Command::Cancel)));
    assert!(desktop.phase.expires().is_none());
    emit(&events, "ERROR BUSY");
    drop(events);
    desktop.poll(&ctx);
    assert!(matches!(desktop.phase, Phase::Offline));
    assert!(matches!(desktop.problem, Some(Problem::Host(Failure::Busy))));
    assert!(desktop.worker.is_none());
}

#[test]
fn remote_desktop_removal_and_turn_off_require_confirmation() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let (desktop, events, mut requests) = fixture();
    app.remote_desktop = desktop;
    app.toggle_settings();
    app.settings.as_mut().unwrap().active_tab = SettingsTab::RemoteDesktop;
    for line in ["ON control", "DEVICE 0123456789ab", "DEVICE 9876543210ab", "IDLE"] {
        emit(&events, line);
    }
    click(&ctx, &mut app, "Remove");
    assert!(requests.try_recv().is_err());
    click(&ctx, &mut app, "Remove device");
    assert!(matches!(requests.try_recv(), Ok(Command::Revoke(id)) if id == ID));
    emit(&events, &format!("REMOVED {ID}"));
    emit(&events, "IDLE");
    click(&ctx, &mut app, "Turn off");
    assert!(requests.try_recv().is_err());
    assert_eq!(app.remote_desktop.devices, ["9876543210ab"]);
    click(&ctx, &mut app, "Turn off and remove all");
    assert!(matches!(requests.try_recv(), Ok(Command::Disable)));
    emit(&events, "OFF");
    emit(&events, "IDLE");
    assert!(find_text(&paint(&ctx, &mut app), "Turn on").is_some());
    assert_eq!(app.remote_desktop.devices, Vec::<String>::new());
    assert!(app.remote_desktop.mode.is_none());
}

#[test]
fn remote_desktop_network_recovery_replaces_the_device_list_without_changing_access() {
    let (mut desktop, events, _requests) = fixture();
    let ctx = Context::default();
    for line in [
        "ON view",
        "DEVICE 0123456789ab",
        "DEVICE 9876543210ab",
        "IDLE",
        "ERROR NETWORK",
        "IDLE",
    ] {
        emit(&events, line);
    }
    desktop.poll(&ctx);
    assert!(matches!(desktop.problem, Some(Problem::Host(Failure::Network))));
    assert_eq!(desktop.devices.len(), 2);
    for line in ["ON view", "DEVICE 0123456789ab", "DEVICE 0123456789ab", "IDLE"] {
        emit(&events, line);
    }
    desktop.poll(&ctx);
    assert!(desktop.problem.is_none());
    assert_eq!(desktop.devices, [ID]);
    assert!(matches!(desktop.phase, Phase::Idle));
    emit(&events, "ON control");
    desktop.poll(&ctx);
    assert!(matches!(desktop.phase, Phase::Offline));
}
