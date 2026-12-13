use horizon_core::sync::{SyncCreatePanelAction, SyncPanelKind};
use horizon_core::{PanelKind, PanelResume, PresetConfig};

use crate::app::test_support::test_app;

mod launch;

fn create(name: &str, command: &str) -> SyncCreatePanelAction {
    SyncCreatePanelAction {
        workspace_id: "work".into(),
        kind: SyncPanelKind::Codex as i32,
        name: name.into(),
        command: command.into(),
        ..SyncCreatePanelAction::default()
    }
}

fn preset(name: &str, args: &[&str]) -> PresetConfig {
    PresetConfig {
        name: name.into(),
        alias: None,
        kind: PanelKind::Codex,
        command: None,
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        resume: PanelResume::Fresh,
        ssh_connection: None,
    }
}

#[test]
fn unique_panel_name_uses_the_inline_screen_without_inheriting_a_preset() {
    let (_tmp, mut app) = test_app();
    app.presets = vec![preset("Codex", &["--model", "custom"])];
    let options = app
        .resolve_create_panel_options(&create("Codex 1a2b3c4d", ""))
        .expect("fresh panel");

    assert_eq!(options.kind, PanelKind::Codex);
    assert_eq!(options.name.as_deref(), Some("Codex 1a2b3c4d"));
    assert_eq!(options.name_is_custom, Some(true));
    assert_eq!(options.resume, PanelResume::Fresh);
    assert!(options.command.is_none());
    assert_eq!(options.args, ["--no-alt-screen"]);
}

#[test]
fn an_unnamed_default_launch_also_uses_the_inline_screen() {
    let (_tmp, mut app) = test_app();
    app.presets.clear();
    let options = app.resolve_create_panel_options(&create(" ", " ")).expect("unnamed");

    assert!(options.name.is_none());
    assert!(options.command.is_none());
    assert_eq!(options.args, ["--no-alt-screen"]);
}

#[test]
fn an_exact_preset_keeps_its_screen_choice_even_with_no_arguments() {
    let (_tmp, mut app) = test_app();
    for args in [&[][..], &["--no-alt-screen"], &["--model", "custom"]] {
        app.presets = vec![preset("Work", args)];
        let options = app.resolve_create_panel_options(&create(" Work ", "")).expect("preset");
        assert_eq!(options.args, args);
    }
}

#[test]
fn an_explicit_command_gets_no_screen_option_with_or_without_a_preset_match() {
    let (_tmp, mut app) = test_app();
    app.presets = vec![preset("Work", &["--no-alt-screen"])];
    for name in ["Work", "Other"] {
        for command in ["wrapper", "codex"] {
            let options = app
                .resolve_create_panel_options(&create(name, command))
                .expect("explicit command");
            assert_eq!(options.command.as_deref(), Some(command));
            assert_eq!(options.args, Vec::<String>::new());
        }
    }
}
