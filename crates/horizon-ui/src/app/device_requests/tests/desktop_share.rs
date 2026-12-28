use super::*;
use horizon_core::DeviceInput;

fn options(control: bool) -> PanelOptions {
    desktop::options(
        HostCaller::Panel {
            panel_id: PanelId(1),
            workspace_id: WorkspaceId(1),
        },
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
    let (_temp, ctx, mut app) = app();
    let owner = app.board.panels[0].local_id.clone();
    let ws = app.board.panels[0].workspace_id;
    let first = options(true);
    let id = first.local_id.clone().unwrap();
    assert_ne!(options(true).local_id.as_ref(), Some(&id));
    assert!(first.command.is_none());
    let panel_id = app.board.create_panel(first, ws).unwrap();
    let panel = app.board.panel(panel_id).unwrap();
    let device = panel.device().unwrap();
    assert!(!device.connect_on_start);
    assert!(device.ssh_tunnel.is_none());
    assert_eq!(device.attended_ssh.as_ref().unwrap().host, "lab.invalid");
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
    assert_eq!(registration.summary.name, "Lab screen");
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
    assert_eq!(inspected.ssh.unwrap().host, "lab.invalid");
    assert!(!inspected.endpoint.contains("127.0.0.1"));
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
    assert!(
        desktop::options(
            HostCaller::Panel {
                panel_id: PanelId(1),
                workspace_id: WorkspaceId(1)
            },
            route,
            None,
            false
        )
        .is_err()
    );
}
