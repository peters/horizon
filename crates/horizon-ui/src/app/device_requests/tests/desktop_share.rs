use super::*;
use horizon_core::{DesktopTarget, DeviceInput, ManagedTargetId};

fn panel_caller() -> HostCaller {
    HostCaller::Panel {
        panel_id: PanelId(1),
        workspace_id: WorkspaceId(1),
    }
}

fn options(control: bool) -> PanelOptions {
    desktop::options(
        panel_caller(),
        device::SshRoute {
            host: "lab.invalid".into(),
            ..Default::default()
        },
        Some(device::DeviceIdentity {
            machine_name: Some("Lab screen".into()),
            ..Default::default()
        }),
        control,
    )
    .unwrap()
}

#[test]
fn sync_attended_desktop_belongs_to_the_conversation_and_is_not_saved() {
    let first = options(true);
    assert_ne!(first.local_id, options(true).local_id);
    assert_ephemeral_desktop(first, "Lab screen", Some("lab.invalid"));
}

#[test]
fn sync_managed_desktop_uses_only_the_alias_and_same_conversation_guards() {
    let target = ManagedTargetId::parse("lab-1").unwrap();
    let view = desktop::managed_options(panel_caller(), &target, false).unwrap();
    assert_eq!(view.device_input, DeviceInput::ViewOnly);
    let control = desktop::managed_options(panel_caller(), &target, true).unwrap();
    assert_ne!(control.local_id, view.local_id);
    assert_eq!(control.device_managed_target.as_ref(), Some(&target));
    assert!(control.ssh_connection.is_none());
    assert!(control.device_identity.is_none());
    assert_ephemeral_desktop(control, "lab-1", None);
}

#[test]
fn managed_desktop_stays_beside_a_manually_placed_conversation_and_keeps_arranged_layouts() {
    let (_temp, _, mut app) = app();
    let owner = app.board.panels[0].id;
    let ws = app.board.panels[0].workspace_id;
    app.board.workspace_mut(ws).unwrap().layout = None;
    let original = app.board.panel(owner).unwrap().layout;
    let mut first = options(false);
    desktop::place(&app.board, owner, &mut first);
    let at = first.position.unwrap();
    let size = first.size.unwrap();
    assert!(at[0] >= original.position[0] + original.size[0]);
    assert_eq!(at[1], original.position[1]);
    let first_id = app.board.create_panel(first, ws).unwrap();
    let target = ManagedTargetId::parse("lab-1").unwrap();
    let mut next = desktop::managed_options(panel_caller(), &target, false).unwrap();
    desktop::place(&app.board, owner, &mut next);
    assert!(next.position.unwrap()[0] >= at[0] + size[0]);
    assert_eq!(app.board.panel(owner).unwrap().layout.position, original.position);
    app.board.set_panel_visible(first_id, false);
    let mut reuse = options(false);
    desktop::place(&app.board, owner, &mut reuse);
    assert_eq!(reuse.position, Some(at));
    app.board.workspace_mut(ws).unwrap().layout = Some(horizon_core::WorkspaceLayout::Rows);
    let mut arranged = options(true);
    desktop::place(&app.board, owner, &mut arranged);
    assert!(arranged.position.is_none() && arranged.size.is_none());
}

#[test]
fn managed_desktop_rejects_ambiguous_routes_and_restore() {
    let (_temp, _, mut app) = app();
    let workspace = app.board.panels[0].workspace_id;
    let count = app.board.panels.len();
    let id = ManagedTargetId::parse("lab-1").unwrap();
    let fresh = || desktop::managed_options(panel_caller(), &id, false).unwrap();
    for request in [
        PanelOptions {
            is_restore: true,
            ..fresh()
        },
        PanelOptions {
            device_identity: options(false).device_identity,
            ..fresh()
        },
        PanelOptions {
            ssh_connection: options(false).ssh_connection,
            ..fresh()
        },
        PanelOptions {
            command: Some("127.0.0.1:5900".into()),
            ..fresh()
        },
        PanelOptions {
            command: Some("127.0.0.1:5900".into()),
            local_id: None,
            ..fresh()
        },
    ] {
        assert!(app.board.create_panel(request, workspace).is_err());
    }
    assert_eq!(app.board.panels.len(), count);
}

#[test]
fn managed_desktop_rejects_external_callers_before_opening_a_panel() {
    let (_temp, ctx, mut app) = app();
    let count = app.board.panels.len();
    let operation = Operation::ManagedDesktop {
        target_id: ManagedTargetId::parse("lab-1").unwrap(),
        request_control: true,
    };
    let mut external = request(&app, operation);
    external.actor = "horizon:external:extone".into();
    assert!(
        matches!(app.apply_device_request(&external, &ctx), Outcome::Failed { code, .. } if code == "caller_unavailable")
    );
    let actor = manifest::live_host::panel_actor(&app.board.panels[0].local_id);
    external.actor = manifest::live_host::session_panel_actor(&actor, "detached").unwrap();
    for kind in [PanelKind::Shell, PanelKind::Command] {
        app.board.panels[0].kind = kind;
        assert!(app.resolve_host_caller(&external.actor).is_ok());
        assert!(
            matches!(app.apply_device_request(&external, &ctx), Outcome::Failed { code, .. } if code == "caller_unavailable")
        );
    }
    assert_eq!(app.board.panels.len(), count);
}

#[test]
fn managed_desktop_ends_with_the_conversation_even_across_workspaces() {
    for close_workspace in [false, true] {
        let (_temp, _, mut app) = app();
        let owner = app.board.panels[0].id;
        let home = app.board.panels[0].workspace_id;
        let first = horizon_core::browser_actor(&app.board.panels[0].local_id);
        let second = horizon_core::browser_actor(&app.board.panels[1].local_id);
        let away = app.board.panels[1].workspace_id;
        let target = ManagedTargetId::parse("lab-1").unwrap();
        let new_managed = || desktop::managed_options(panel_caller(), &target, true).unwrap();
        let managed = app.board.create_panel(new_managed(), away).unwrap();
        let other = app.board.create_panel(new_managed(), away).unwrap();
        let attended = app.board.create_panel(options(false), away).unwrap();
        for (id, actor) in [(managed, &first), (other, &second), (attended, &first)] {
            app.panel_render_caches.device_ui_state.entry(id).or_default().owner = Some(actor.clone());
        }

        if close_workspace {
            app.close_workspace_panels(home);
        } else {
            app.close_panel(owner);
        }

        assert!(app.board.panel(managed).is_none());
        assert!(!app.panel_render_caches.device_ui_state.contains_key(&managed));
        assert!(app.board.panel(other).is_some());
        assert!(app.board.panel(attended).is_some());
    }
}

#[test]
fn sync_managed_desktop_mirrors_cannot_be_acquired_or_recorded_as_local_viewers() {
    use horizon_core::{DevicePanelState, Panel, PanelContent, sync::SyncDeviceRole};

    let (_temp, ctx, mut app) = app();
    let ws = app.board.panels[0].workspace_id;
    let (device, _handle) = DevicePanelState::synced_mirror(None, SyncDeviceRole::Full);
    let id = PanelId(9001);
    let mirror = Panel::from_content(id, ws, PanelKind::Device, PanelContent::Device(device));
    let remote = mirror.local_id.clone();
    app.board.panels.push(mirror);
    app.board.workspace_mut(ws).unwrap().add_panel(id);

    for operation in [
        Operation::Reconnect {
            panel_id: remote.clone(),
        },
        Operation::Video {
            panel_id: remote.clone(),
            action: device::VideoAction::Start,
        },
        Operation::Screenshot {
            input: device::ScreenshotInput {
                panel_id: remote.clone(),
                copy_to_clipboard: false,
            },
        },
    ] {
        assert!(
            matches!(app.apply_device_request(&request(&app, operation), &ctx), Outcome::Failed { code, .. } if code == "unsupported")
        );
    }
    assert!(app.panel_render_caches.device_ui_state[&id].owner.is_none());
}

#[test]
fn sync_direct_desktop_reserved_ids_reject_local_vnc_and_legacy_routes() {
    let (_temp, _, mut app) = app();
    let ws = app.board.panels[0].workspace_id;
    let mut legacy = options(false);
    legacy.local_id = Some(format!("desktop-stream-{}", horizon_core::new_local_id()));
    assert!(app.board.create_panel(legacy, ws).is_err());
    let mut vnc = options(false);
    vnc.command = Some("127.0.0.1:5900".into());
    assert!(app.board.create_panel(vnc, ws).is_err());
}

fn assert_ephemeral_desktop(first: PanelOptions, title: &str, host: Option<&str>) {
    let (_temp, ctx, mut app) = app();
    let owner = app.board.panels[0].local_id.clone();
    let ws = app.board.panels[0].workspace_id;
    let id = first.local_id.clone().unwrap();
    assert!(horizon_core::sync::is_direct_desktop_id(&id));
    assert!(first.command.is_none());
    let panel_id = app.board.create_panel(first, ws).unwrap();
    let panel = app.board.panel(panel_id).unwrap();
    let device = panel.device().unwrap();
    assert!(!device.connect_on_start);
    assert!(device.ssh_tunnel.is_none());
    assert!(device.is_shared_desktop());
    match device.desktop_target.as_ref().unwrap() {
        DesktopTarget::Attended(ssh) => assert_eq!(Some(ssh.host.as_str()), host),
        DesktopTarget::Managed(target) => {
            assert!(host.is_none());
            assert_eq!(target.as_str(), title);
        }
    }
    assert_eq!(device.input, DeviceInput::Accepted);
    assert!(!device.sync_device_meta(None, false, None).desktop_control);
    assert!(device.sync_device_meta(None, true, None).desktop_control);
    let actor = format!("horizon:{owner}");
    app.panel_render_caches
        .device_ui_state
        .entry(panel_id)
        .or_default()
        .owner = Some(actor);
    let catalog = app.next_sync_catalog().unwrap();
    let registration = catalog.panels.iter().find(|p| p.summary.panel_id == id).unwrap();
    assert!(
        registration.device.is_none(),
        "a direct panel cannot export a Device bridge"
    );
    assert!(
        registration.direct_desktop.is_none(),
        "a panel alone cannot grant access"
    );
    let meta = registration.summary.device_meta.as_ref().unwrap();
    assert!(meta.view_only && !meta.connected && !meta.desktop_control);
    assert_eq!((meta.framebuffer_width, meta.framebuffer_height), (0, 0));
    assert_eq!(registration.summary.name, title);
    assert_eq!(registration.summary.owner_panel_id, owner);
    let snapshot = RuntimeState::from_board(&app.board, horizon_core::WindowConfig::default(), app.canvas_view);
    assert!(
        !snapshot
            .workspaces
            .iter()
            .flat_map(|ws| &ws.panels)
            .any(|p| p.local_id == id)
    );
    for operation in [
        Operation::Reconnect { panel_id: id.clone() },
        Operation::Video {
            panel_id: id.clone(),
            action: device::VideoAction::Start,
        },
        Operation::Screenshot {
            input: device::ScreenshotInput {
                panel_id: id.clone(),
                copy_to_clipboard: false,
            },
        },
    ] {
        assert!(
            matches!(app.apply_device_request(&request(&app, operation), &ctx), Outcome::Failed { code, .. } if code == "unsupported")
        );
    }
    let inspected = one(app.apply_device_request(&request(&app, Operation::Inspect { panel_id: id.clone() }), &ctx));
    assert_eq!(inspected.ssh.as_ref().map(|ssh| ssh.host.as_str()), host);
    if host.is_none() {
        assert!(inspected.identity.is_none());
        assert!(inspected.endpoint.contains(title));
    }
    assert!(!inspected.endpoint.contains("127.0.0.1"));
    let mut other = request(&app, Operation::Close { panel_id: id.clone() });
    other.actor = format!("horizon:{}", app.board.panels[1].local_id);
    assert!(
        matches!(app.apply_device_request(&other, &ctx), Outcome::Failed { code, .. } if code == "panel_unavailable")
    );
    app.board.active_workspace = Some(ws);
    other.actor = "horizon:external:extone".into();
    assert!(matches!(app.apply_device_request(&other, &ctx), Outcome::Failed { code, .. } if code == "not_owner"));
    assert!(matches!(
        app.apply_device_request(&request(&app, Operation::Close { panel_id: id }), &ctx),
        Outcome::Closed { .. }
    ));
}

#[test]
fn attended_desktop_is_view_only_by_default_and_rejects_external_callers() {
    assert_eq!(options(false).device_input, DeviceInput::ViewOnly);
    let mut route = device::SshRoute {
        host: "lab.invalid".into(),
        ..Default::default()
    };
    assert!(desktop::options(HostCaller::External { workspace_id: None }, route.clone(), None, true).is_err());
    route.host = "-oProxyCommand=anything".into();
    assert!(desktop::options(panel_caller(), route, None, false).is_err());
}
