use egui::epaint::Shape;
use horizon_core::WorkspaceDockSide;

use crate::test_egui::DiscardTextures;

use super::{
    SidebarActions, SidebarPanelEntry, SidebarWorkspaceInsert, sidebar_workspace_drop_should_dock,
    sidebar_workspace_insert_dock_side,
};

#[test]
fn sidebar_drop_docks_attached_workspace_against_attached_target() {
    assert!(sidebar_workspace_drop_should_dock(false));
}

#[test]
fn sidebar_drop_preserves_detached_workspace_reposition_against_attached_target() {
    assert!(sidebar_workspace_drop_should_dock(false));
}

#[test]
fn sidebar_drop_skips_board_docking_when_target_workspace_is_detached() {
    assert!(!sidebar_workspace_drop_should_dock(true));
}

#[test]
fn sidebar_insert_side_maps_to_expected_dock_side() {
    assert_eq!(
        sidebar_workspace_insert_dock_side(SidebarWorkspaceInsert::Before),
        WorkspaceDockSide::Left
    );
    assert_eq!(
        sidebar_workspace_insert_dock_side(SidebarWorkspaceInsert::After),
        WorkspaceDockSide::Right
    );
}

fn is_workspace_open(app: &crate::app::HorizonApp, workspace: horizon_core::WorkspaceId) -> bool {
    let ws = app.board.workspace(workspace).expect("workspace");
    app.workspace_is_open(&ws.local_id, !ws.panels.is_empty(), app.active_workspace_local_id())
}

// `is_focused` is decorative in these tests: the reveal helpers read the
// board's own focus state, not the sidebar entry flag.
fn sidebar_entry(id: horizon_core::PanelId, is_focused: bool) -> SidebarPanelEntry {
    SidebarPanelEntry {
        id,
        title: "panel".to_string(),
        label: "panel".to_string(),
        kind: horizon_core::PanelKind::Device,
        shared_desktop: false,
        is_focused,
        attention: horizon_core::Attention::Idle,
        brief: None,
        update_wait: None,
    }
}

fn editor_panel_options(name: &str) -> horizon_core::PanelOptions {
    horizon_core::PanelOptions {
        name: Some(name.to_string()),
        kind: horizon_core::PanelKind::Device,
        command: Some("127.0.0.1:5900".to_string()),
        ..horizon_core::PanelOptions::default()
    }
}

#[test]
fn workspace_reveal_panel_prefers_the_focused_panel_of_the_workspace() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    let workspace = app.board.create_workspace("a");
    let first = app
        .board
        .create_panel(editor_panel_options("first"), workspace)
        .expect("panel");
    let second = app
        .board
        .create_panel(editor_panel_options("second"), workspace)
        .expect("panel");
    app.board.focus(second);

    let panels = [sidebar_entry(first, false), sidebar_entry(second, true)];
    assert_eq!(app.workspace_reveal_panel(workspace, &panels), Some(second));
}

#[test]
fn workspace_reveal_panel_falls_back_to_first_panel() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    let workspace = app.board.create_workspace("a");
    let other = app.board.create_workspace("b");
    let first = app
        .board
        .create_panel(editor_panel_options("first"), workspace)
        .expect("panel");
    let second = app
        .board
        .create_panel(editor_panel_options("second"), workspace)
        .expect("panel");
    let outsider = app
        .board
        .create_panel(editor_panel_options("other"), other)
        .expect("panel");

    // Focus lives in another workspace -> the workspace's first panel.
    app.board.focus(outsider);
    let panels = [sidebar_entry(first, false), sidebar_entry(second, false)];
    assert_eq!(app.workspace_reveal_panel(workspace, &panels), Some(first));

    // No focus at all -> first panel; no panels -> nothing to reveal.
    app.board.focused = None;
    assert_eq!(app.workspace_reveal_panel(workspace, &panels), Some(first));
    assert_eq!(app.workspace_reveal_panel(other, &[]), None);
}

#[test]
fn workspace_row_reveal_gate_covers_accordion_and_panel_count() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    let workspace = app.board.create_workspace("a");
    let first = app
        .board
        .create_panel(editor_panel_options("first"), workspace)
        .expect("panel");
    let second = app
        .board
        .create_panel(editor_panel_options("second"), workspace)
        .expect("panel");
    let solo = app.board.create_workspace("solo");
    let only = app
        .board
        .create_panel(editor_panel_options("only"), solo)
        .expect("panel");
    let empty = app.board.create_workspace("empty");

    // Creation leaves focus on the last created panel (`only`), so put
    // it back in `workspace` for the focused-in-workspace case.
    app.board.focus(second);
    let two = [sidebar_entry(first, false), sidebar_entry(second, true)];
    let one = [sidebar_entry(only, false)];

    // Accordion rows always reveal a panel: focused-in-workspace for
    // multi-panel, the only panel for single-panel, nothing for empty.
    assert_eq!(app.workspace_row_reveal(true, workspace, &two), Some(second));
    assert_eq!(app.workspace_row_reveal(true, solo, &one), Some(only));
    assert_eq!(app.workspace_row_reveal(true, empty, &[]), None);

    // Flat rows only reveal single-panel workspaces; multi-panel rows
    // keep panning to the workspace bounds (None).
    assert_eq!(app.workspace_row_reveal(false, solo, &one), Some(only));
    assert_eq!(app.workspace_row_reveal(false, workspace, &two), None);
}

#[test]
fn keyboard_focus_on_a_panel_row_shows_its_close_button() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    app.template_config.features.sidebar_accordion = true;
    let workspace = app.board.create_workspace("Quiet zone");
    let first = app
        .board
        .create_panel(editor_panel_options("first"), workspace)
        .expect("panel");
    let second = app
        .board
        .create_panel(editor_panel_options("second"), workspace)
        .expect("panel");
    app.board.active_workspace = Some(workspace);
    app.board.focus(first);
    let ctx = egui::Context::default();
    let frame = |app: &mut crate::app::HorizonApp| {
        let input = crate::app::test_support::raw_input([1400.0, 900.0], None);
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    };
    let crosses_on = |output: &egui::FullOutput, label: &str| {
        let texts: Vec<(String, egui::Pos2)> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some((
                    text.galley.job.text.clone(),
                    egui::Rect::from_min_size(text.pos, text.galley.size()).center(),
                )),
                _ => None,
            })
            .collect();
        let row = texts
            .iter()
            .find(|(text, _)| text == label)
            .map(|(_, at)| *at)
            .expect(label);
        texts
            .iter()
            .any(|(text, at)| text == "\u{00D7}" && (at.y - row.y).abs() < 4.0)
    };
    // An area shows from its second frame on.
    frame(&mut app);
    assert!(
        !crosses_on(&frame(&mut app), "second"),
        "a resting row hides its close button"
    );

    ctx.memory_mut(|memory| memory.request_focus(super::sidebar_panel_row_id(second)));
    frame(&mut app);
    assert!(
        crosses_on(&frame(&mut app), "second"),
        "a keyboard-focused row shows it"
    );
}

#[test]
fn the_snapshot_labels_only_the_panel_rows_that_show() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    let shown = app.board.create_workspace("shown");
    let hidden = app.board.create_workspace("hidden");
    app.board
        .create_panel(editor_panel_options("first"), shown)
        .expect("panel");
    app.board
        .create_panel(editor_panel_options("second"), hidden)
        .expect("panel");
    app.board.active_workspace = Some(shown);
    let shown_local = app.board.workspace(shown).expect("workspace").local_id.clone();
    let hidden_local = app.board.workspace(hidden).expect("workspace").local_id.clone();
    let labels = |app: &crate::app::HorizonApp, workspace| {
        app.sidebar_workspace_data()
            .into_iter()
            .find(|entry| entry.id == workspace)
            .expect("workspace")
            .panels
            .into_iter()
            .map(|panel| panel.label)
            .collect::<Vec<_>>()
    };

    // With accordion disabled, workspaces with panels start expanded until folded.
    app.template_config.features.sidebar_accordion = false;
    assert_eq!(labels(&app, shown), ["first"]);
    assert_eq!(labels(&app, hidden), ["second"]);

    app.apply_sidebar_actions(
        &egui::Context::default(),
        &SidebarActions {
            toggle_fold: Some(hidden_local),
            ..Default::default()
        },
    );
    assert_eq!(labels(&app, shown), ["first"]);
    assert_eq!(labels(&app, hidden), [""], "a folded workspace builds no labels");

    // With accordion enabled, the active workspace expands automatically and
    // inactive workspaces fold.
    app.template_config.features.sidebar_accordion = true;
    assert_eq!(labels(&app, shown), ["first"]);
    assert_eq!(labels(&app, hidden), [""], "accordion folds inactive workspaces");

    // Switching the active workspace expands the newly active workspace.
    app.board.active_workspace = Some(hidden);
    assert_eq!(labels(&app, shown), [""]);
    assert_eq!(labels(&app, hidden), ["second"]);

    // Switching back and manually collapsing the active workspace hides its labels
    // until re-opened or until active workspace changes.
    app.board.active_workspace = Some(shown);
    assert_eq!(labels(&app, shown), ["first"]);
    app.apply_sidebar_actions(
        &egui::Context::default(),
        &SidebarActions {
            toggle_fold: Some(shown_local.clone()),
            ..Default::default()
        },
    );
    assert_eq!(labels(&app, shown), [""]);
    assert!(!app.sync_sidebar_folds(), "manual collapse persists while active");
    assert_eq!(labels(&app, shown), [""]);

    app.apply_sidebar_actions(
        &egui::Context::default(),
        &SidebarActions {
            toggle_fold: Some(shown_local),
            ..Default::default()
        },
    );
    assert_eq!(labels(&app, shown), ["first"]);
    assert_eq!(labels(&app, hidden), [""]);
}

#[test]
fn clicking_fold_chevron_toggles_panels_without_changing_active_workspace() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    app.template_config.features.sidebar_accordion = true;
    let active = app.board.create_workspace("Active");
    let other = app.board.create_workspace("Other");
    app.board
        .create_panel(editor_panel_options("alpha"), active)
        .expect("panel");
    app.board
        .create_panel(editor_panel_options("beta"), other)
        .expect("panel");
    app.board.active_workspace = Some(active);

    let ctx = egui::Context::default();
    let run = |app: &mut crate::app::HorizonApp, events: Vec<egui::Event>| {
        let mut input = crate::app::test_support::raw_input([1200.0, 800.0], None);
        input.events = events;
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    };

    // Prime area geometry and locate the "Other" workspace row.
    run(&mut app, Vec::new());
    let output = run(&mut app, Vec::new());
    assert!(is_workspace_open(&app, active));
    assert!(!is_workspace_open(&app, other));
    let other_y = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.job.text == "Other" => Some(text.pos.y + text.galley.size().y * 0.5),
            _ => None,
        })
        .expect("Other workspace text");

    // Hover and click the fold chevron at the right edge of the 210 pt sidebar.
    let chevron_pos = egui::pos2(crate::app::SIDEBAR_WIDTH - 15.0, other_y + 6.0);
    run(&mut app, vec![egui::Event::PointerMoved(chevron_pos)]);
    run(
        &mut app,
        vec![
            egui::Event::PointerMoved(chevron_pos),
            egui::Event::PointerButton {
                pos: chevron_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: chevron_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );

    assert!(is_workspace_open(&app, other));
    assert!(!is_workspace_open(&app, active));
    assert_eq!(
        app.board.active_workspace,
        Some(active),
        "folding must not change the active workspace"
    );
}

#[test]
fn keyboard_only_tab_and_enter_expands_and_folds_without_pointer_hover() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    app.template_config.features.sidebar_accordion = true;
    let active = app.board.create_workspace("Active");
    let other = app.board.create_workspace("Other");
    app.board
        .create_panel(editor_panel_options("alpha"), active)
        .expect("panel");
    app.board
        .create_panel(editor_panel_options("beta"), other)
        .expect("panel");
    app.board.active_workspace = Some(active);
    let other_local = app.board.workspace(other).expect("workspace").local_id.clone();
    let other_fold_id = super::fold::id(&other_local);

    let ctx = egui::Context::default();
    let run = |app: &mut crate::app::HorizonApp, events: Vec<egui::Event>| {
        let mut input = crate::app::test_support::raw_input([1200.0, 800.0], None);
        input.events = events;
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    };
    let key_press = |key: egui::Key| {
        vec![
            egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::Key {
                key,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };

    // Prime widget registration with no pointer events at all.
    run(&mut app, Vec::new());
    run(&mut app, Vec::new());
    assert!(is_workspace_open(&app, active));
    assert!(!is_workspace_open(&app, other));

    // Tab through sidebar controls until the folded workspace's chevron gains focus.
    let mut reached_fold = false;
    for _ in 0..12 {
        run(&mut app, key_press(egui::Key::Tab));
        if ctx.memory(|memory| memory.has_focus(other_fold_id)) {
            reached_fold = true;
            break;
        }
    }
    assert!(
        reached_fold,
        "Tab must reach the fold button of a folded workspace without pointer hover"
    );

    // Press Enter to expand its panel rows.
    run(&mut app, key_press(egui::Key::Enter));
    assert!(is_workspace_open(&app, other));
    assert_eq!(
        app.board.active_workspace,
        Some(active),
        "expanding via keyboard must not change the active workspace"
    );
    let output = run(&mut app, Vec::new());
    let has_beta = output.shapes.iter().any(|shape| match &shape.shape {
        Shape::Text(text) => text.galley.job.text == "beta",
        _ => false,
    });
    assert!(has_beta, "expanded panel row must render after keyboard open");

    // Press Space while still focused to fold it back closed.
    run(&mut app, key_press(egui::Key::Space));
    assert!(!is_workspace_open(&app, other));
}

#[test]
fn accordion_expands_on_workspace_row_click_and_keeps_collapsed_active_chevron_visible() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    app.template_config.features.sidebar_accordion = true;
    let alpha = app.board.create_workspace("Alpha");
    let beta = app.board.create_workspace("Beta");
    let one = app
        .board
        .create_panel(editor_panel_options("one"), alpha)
        .expect("panel");
    app.board
        .create_panel(editor_panel_options("two"), beta)
        .expect("panel");
    app.board.focus(one);

    let ctx = egui::Context::default();
    let run = |app: &mut crate::app::HorizonApp, events: Vec<egui::Event>| {
        let mut input = crate::app::test_support::raw_input([1200.0, 800.0], None);
        input.events = events;
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    };
    let click_at = |pos: egui::Pos2| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    let has_text = |output: &egui::FullOutput, target: &str| {
        output.shapes.iter().any(|shape| match &shape.shape {
            Shape::Text(text) => text.galley.job.text == target,
            _ => false,
        })
    };
    let text_center = |output: &egui::FullOutput, target: &str| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.job.text == target => Some(text.pos + text.galley.size() * 0.5),
                _ => None,
            })
            .expect(target)
    };
    let has_chevron_near_y = |output: &egui::FullOutput, row_y: f32| {
        let band = egui::Rect::from_min_max(
            egui::pos2(crate::app::SIDEBAR_WIDTH - 28.0, row_y - 16.0),
            egui::pos2(crate::app::SIDEBAR_WIDTH, row_y + 16.0),
        );
        output.shapes.iter().any(|shape| match &shape.shape {
            Shape::LineSegment { points, .. } => band.contains(points[0]) && band.contains(points[1]),
            _ => false,
        })
    };

    // Frame 1: Alpha starts active with its panel row visible; Beta starts folded.
    run(&mut app, Vec::new());
    let output = run(&mut app, Vec::new());
    assert!(has_text(&output, "one"));
    assert!(!has_text(&output, "two"));

    // Click Beta's workspace row: Beta becomes active and expands "two"; Alpha folds.
    let beta_row_pos = text_center(&output, "Beta");
    run(&mut app, click_at(beta_row_pos));
    let output = run(&mut app, Vec::new());
    assert_eq!(app.board.active_workspace, Some(beta));
    assert!(!has_text(&output, "one"));
    assert!(has_text(&output, "two"));

    // Click Beta's fold chevron, then move the pointer away from the sidebar:
    // Beta collapses manually and its chevron stays visible at rest, while
    // folded inactive Alpha hides its chevron at rest.
    let beta_y = text_center(&output, "Beta").y + 6.0;
    let beta_chevron = egui::pos2(crate::app::SIDEBAR_WIDTH - 15.0, beta_y);
    run(&mut app, click_at(beta_chevron));
    let output = run(&mut app, vec![egui::Event::PointerMoved(egui::pos2(600.0, 400.0))]);
    assert!(!has_text(&output, "two"));
    let alpha_y = text_center(&output, "Alpha").y + 6.0;
    let beta_y = text_center(&output, "Beta").y + 6.0;
    assert!(
        has_chevron_near_y(&output, beta_y),
        "manually collapsed active workspace must keep its chevron visible"
    );
    assert!(
        !has_chevron_near_y(&output, alpha_y),
        "inactive folded workspace keeps its chevron hidden at rest"
    );

    // Click Beta's visible chevron again: Beta re-opens its panel rows.
    let beta_chevron = egui::pos2(crate::app::SIDEBAR_WIDTH - 15.0, beta_y);
    run(&mut app, click_at(beta_chevron));
    let output = run(&mut app, Vec::new());
    assert!(has_text(&output, "two"));
}

#[test]
fn non_accordion_expands_workspaces_by_default_and_preserves_manual_folds() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    app.template_config.features.sidebar_accordion = false;
    let alpha = app.board.create_workspace("Alpha");
    let beta = app.board.create_workspace("Beta");
    let one = app
        .board
        .create_panel(editor_panel_options("one"), alpha)
        .expect("panel");
    app.board
        .create_panel(editor_panel_options("two"), beta)
        .expect("panel");
    app.board.focus(one);

    let ctx = egui::Context::default();
    let run = |app: &mut crate::app::HorizonApp, events: Vec<egui::Event>| {
        let mut input = crate::app::test_support::raw_input([1200.0, 800.0], None);
        input.events = events;
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    };
    let click_at = |pos: egui::Pos2| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    let has_text = |output: &egui::FullOutput, target: &str| {
        output.shapes.iter().any(|shape| match &shape.shape {
            Shape::Text(text) => text.galley.job.text == target,
            _ => false,
        })
    };
    let text_center = |output: &egui::FullOutput, target: &str| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.job.text == target => Some(text.pos + text.galley.size() * 0.5),
                _ => None,
            })
            .expect(target)
    };

    // Both workspaces with panels start expanded when accordion is off.
    run(&mut app, Vec::new());
    let output = run(&mut app, Vec::new());
    assert!(has_text(&output, "one"));
    assert!(has_text(&output, "two"));

    // Fold Beta via its chevron: Beta hides "two" while Alpha stays open.
    let beta_chevron = egui::pos2(crate::app::SIDEBAR_WIDTH - 15.0, text_center(&output, "Beta").y + 6.0);
    run(&mut app, click_at(beta_chevron));
    let output = run(&mut app, Vec::new());
    assert!(has_text(&output, "one"));
    assert!(!has_text(&output, "two"));

    // Clicking Beta's row focuses Beta without undoing the manual fold in flat mode.
    run(&mut app, click_at(text_center(&output, "Beta")));
    let output = run(&mut app, Vec::new());
    assert_eq!(app.board.active_workspace, Some(beta));
    assert!(!has_text(&output, "two"));

    // Clicking Beta's chevron again re-expands "two".
    let beta_chevron = egui::pos2(crate::app::SIDEBAR_WIDTH - 15.0, text_center(&output, "Beta").y + 6.0);
    run(&mut app, click_at(beta_chevron));
    let output = run(&mut app, Vec::new());
    assert!(has_text(&output, "two"));
}

#[test]
fn sidebar_keeps_fixed_width_and_caption_at_narrow_viewport() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    let message =
        "No matching agent on this home. Terminal selected. Install an agent there or check Settings → Presets.";
    app.attention.set_notice(
        message.into(),
        std::time::Instant::now() + std::time::Duration::from_secs(30),
    );
    let workspace = app.board.create_workspace("Checkout");
    app.board
        .create_panel(editor_panel_options("shell"), workspace)
        .expect("panel");

    let ctx = egui::Context::default();
    let render = |app: &mut crate::app::HorizonApp| {
        let input = crate::app::test_support::raw_input([800.0, 600.0], None);
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    };
    let _ = render(&mut app);
    let output = render(&mut app);

    let texts: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Text(text) => Some(text.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|text| text == "WORKSPACES"), "texts: {texts:?}");
    assert!(texts.iter().any(|text| text == "1"), "count shown: {texts:?}");
    assert!(texts.iter().any(|text| text == "1 panel"), "factual line: {texts:?}");

    let notice = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.job.text == message => Some(text),
            _ => None,
        })
        .expect("visible guidance");
    assert!(notice.galley.rows.len() > 1);
    assert!(!notice.galley.elided);
    assert!(notice.pos.x + notice.galley.size().x <= crate::app::SIDEBAR_WIDTH);

    let canvas = app.canvas_rect(&ctx);
    assert!((canvas.min.x - crate::app::SIDEBAR_WIDTH).abs() <= f32::EPSILON);
}

#[test]
fn an_empty_workspace_is_removed_from_its_row_and_the_last_one_stays() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    let lone = app.board.create_workspace("lone");
    let rows = app.sidebar_workspace_data();
    assert!(
        !rows
            .iter()
            .find(|row| row.id == lone)
            .unwrap()
            .capabilities
            .can_remove_empty,
        "the board keeps one workspace"
    );

    let empty = app.board.create_workspace("empty");
    let with_panel = app.board.create_workspace("with a panel");
    app.board
        .create_panel(editor_panel_options("a panel"), with_panel)
        .unwrap();
    let rows = app.sidebar_workspace_data();
    let capability = |id| {
        rows.iter()
            .find(|row| row.id == id)
            .unwrap()
            .capabilities
            .can_remove_empty
    };
    assert!(capability(empty), "an empty workspace can go");
    assert!(!capability(with_panel), "a workspace with a panel stays");

    app.apply_sidebar_actions(
        &egui::Context::default(),
        &SidebarActions {
            remove_empty_workspace: Some(empty),
            ..Default::default()
        },
    );
    assert!(app.board.workspace(empty).is_none(), "the row's action removed it");
    assert!(app.board.workspace(with_panel).is_some());
    assert!(app.board.workspace(lone).is_some());
}

#[test]
fn clicking_an_empty_workspace_cross_keeps_the_active_panel() {
    use crate::app::test_support::{drawn_texts, raw_input, test_app};

    let (_temp, mut app) = test_app();
    let keep = app.board.create_workspace("Keep");
    let panel = app.board.create_panel(editor_panel_options("Panel"), keep).unwrap();
    let empty = app.board.create_workspace("Empty");
    let ctx = egui::Context::default();
    let mut frame = |events| {
        let mut input = raw_input([1000.0, 700.0], None);
        input.events = events;
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    };

    frame(Vec::new());
    let texts = drawn_texts(&frame(Vec::new()));
    let row_y = texts.iter().find(|item| item.text == "Empty").unwrap().rect.center().y;
    let pos = texts
        .iter()
        .find(|item| item.text == "×" && (item.rect.center().y - row_y).abs() < 15.0)
        .expect("visible close button on the empty row")
        .rect
        .center();
    frame(vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        frame(vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
    assert!(app.board.workspace(empty).is_none());
    assert_eq!(app.board.active_workspace, Some(keep));
    assert_eq!(app.board.focused, Some(panel));
}

#[test]
fn scrolled_sidebar_culls_offscreen_row_painting_and_skips_folded_titles() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    app.template_config.features.sidebar_accordion = true;
    // This test is about culling: keep the rows in board order, not newest first.
    app.template_config.features.sidebar_workspace_order = horizon_core::SidebarWorkspaceOrder::Manual;
    let mut first_ws = None;
    for idx in 0..26 {
        let ws = app.board.create_workspace(&format!("Workspace {idx:02}"));
        if first_ws.is_none() {
            first_ws = Some(ws);
        }
        app.board
            .create_panel(editor_panel_options(&format!("panel-{idx:02}")), ws)
            .expect("panel");
    }
    app.board.active_workspace = first_ws;

    let snapshot = app.sidebar_workspace_data();
    assert_ne!(snapshot[0].panels[0].title, "");
    assert_eq!(
        snapshot[25].panels[0].title, "",
        "folded workspaces must not allocate panel display titles every frame"
    );

    let ctx = egui::Context::default();
    let render = |app: &mut crate::app::HorizonApp| {
        let input = crate::app::test_support::raw_input([1200.0, 520.0], None);
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    };
    let _ = render(&mut app);
    let output = render(&mut app);
    let painted_texts: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Text(text) => Some(text.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    assert!(painted_texts.iter().any(|text| text == "Workspace 00"));
    assert!(
        !painted_texts.iter().any(|text| text == "Workspace 25"),
        "off-viewport bottom workspace rows must not build or paint text galleys"
    );
}

#[test]
fn clicking_sidebar_close_button_in_one_frame_closes_focused_panel_and_ignores_blind_tap() {
    let (_temp, mut app) = crate::app::test_support::test_app();
    let workspace = app.board.create_workspace("Mike");
    let first = app
        .board
        .create_panel(editor_panel_options("keep"), workspace)
        .expect("keep");
    let second = app
        .board
        .create_panel(editor_panel_options("ticker"), workspace)
        .expect("ticker");
    app.board.focus(first);

    let ctx = egui::Context::default();
    let run = |app: &mut crate::app::HorizonApp, events: Vec<egui::Event>| {
        let mut input = crate::app::test_support::raw_input([1200.0, 800.0], None);
        input.events = events;
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    };
    let click_at = |pos: egui::Pos2| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    let text_center = |output: &egui::FullOutput, target: &str| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.job.text == target => Some(text.pos + text.galley.size() * 0.5),
                _ => None,
            })
            .expect(target)
    };

    run(&mut app, Vec::new());
    let output = run(&mut app, Vec::new());
    let ticker_pos = text_center(&output, "ticker");
    let ticker_close_pos = egui::pos2(crate::app::SIDEBAR_WIDTH - 21.0, ticker_pos.y);

    run(&mut app, click_at(ticker_close_pos));
    assert_eq!(app.board.panels.len(), 2, "blind tap on hidden close must not close");
    assert_eq!(app.board.focused, Some(second));

    let output = run(&mut app, Vec::new());
    let ticker_pos = text_center(&output, "ticker");
    let ticker_close_pos = egui::pos2(crate::app::SIDEBAR_WIDTH - 21.0, ticker_pos.y);
    run(&mut app, click_at(ticker_close_pos));
    assert_eq!(app.board.panels.len(), 1);
    assert!(app.board.panel(second).is_none());
}
