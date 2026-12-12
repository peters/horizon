//! Lifecycle wiring tests for `features.conversation_pty_width`:
//! - Single-helper static and runtime bypass guards (`CONV-53`).
//! - Byte-identical `follow_panel` oracle replay against `main`'s pre-policy grid math (`CONV-53`).
//! - Strict precedence: mirrored away panel > remote Fit-to-This-Device lease > local policy (`CONV-53`).
//! - Table-driven matrix over `(panel kind, entry state, setting, surface)` x resize sequence (`CONV-54`).
//! - New, restored, and restarted panel startup with zero startup PTY resizes (`CONV-54`).

use std::path::Path;

use egui::{Event, FullOutput, Pos2, Rect, Vec2};
use horizon_core::sync::{
    SyncBoardAction, SyncBoardActionKind, SyncFitPanelAction, SyncInputOutcome, SyncMirrorHandle,
};
use horizon_core::{
    CONVERSATION_MIN_PTY_COLS, CONVERSATION_MIN_PTY_ROWS, CanvasViewState, ConversationPtyWidthMode, Panel,
    PanelContent, PanelId, PanelKind, PanelOptions, PanelState, PanelView, RuntimeState, StartupDecision, Terminal,
    WorkspaceId, WorkspaceState,
};

use super::super::bootstrap::configure_fonts;
use super::super::test_support::{
    end_board_programs, fixture_config, raw_input, run_app_frame_with_input, test_app_with_config_and_startup,
};
use super::{PanelBodyInsets, PanelRenderScope, PanelUiOutcome, panel_body_size_for_panel_size};
use crate::app::HorizonApp;
use crate::terminal_widget::pty_resize_audit::{PtyResizeAuditGuard, RecordedPtyResize};
use crate::terminal_widget::{
    PanelPtyResizeOrigin, initial_viewport_for_available_space, viewport_for_available_space,
};
use crate::test_egui::DiscardTextures;

const VIEWPORT: [f32; 2] = [1600.0, 960.0];
const FLOOR: (u16, u16) = (CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS);
const SYNTHETIC_CLAUDE_TRANSCRIPT: &[u8] = b"\
\x1b[38;2;228;233;244m\xe2\x9d\xaf Summarize the harbour tide table offset in tide-core.\r\n\
\r\n\
\xe2\x8f\xba The harbour tide table shifts by one hour on 25 October.\r\n";

const ALL_AGENT_KINDS: [PanelKind; 7] = [
    PanelKind::Claude,
    PanelKind::Codex,
    PanelKind::OpenCode,
    PanelKind::Agy,
    PanelKind::KiloCode,
    PanelKind::Pi,
    PanelKind::Grok,
];

fn app_with_runtime(
    conversation_view: bool,
    mode: ConversationPtyWidthMode,
    runtime_state: RuntimeState,
) -> (tempfile::TempDir, egui::Context, HorizonApp) {
    let mut cfg = fixture_config();
    cfg.features.conversation_view = conversation_view;
    cfg.features.conversation_pty_width = mode;
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &cfg,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(runtime_state),
        },
    );
    ctx.set_fonts(configure_fonts());
    let _ = ctx.run_ui(raw_input(VIEWPORT, None), |_| {}).discard_textures();
    app.canvas_view = CanvasViewState::default();
    (temp, ctx, app)
}

fn app_with_policy(
    conversation_view: bool,
    mode: ConversationPtyWidthMode,
) -> (tempfile::TempDir, egui::Context, HorizonApp) {
    app_with_runtime(conversation_view, mode, RuntimeState::default())
}

fn frame(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<Event>) -> FullOutput {
    let mut input = raw_input(VIEWPORT, None);
    input.events = events;
    run_app_frame_with_input(ctx, app, input)
}

fn take_msgs(audit: &PtyResizeAuditGuard, app: &HorizonApp, id: PanelId) -> Vec<RecordedPtyResize> {
    audit.take_messages_for(app.board.panel(id).expect("panel"))
}

fn track(audit: &PtyResizeAuditGuard, app: &HorizonApp, id: PanelId) {
    audit.track_panel(app.board.panel(id).expect("panel"));
}

fn push_panel(app: &mut HorizonApp, ws: WorkspaceId, panel: Panel) -> PanelId {
    let panel_id = panel.id;
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    panel_id
}

fn next_panel_id(app: &HorizonApp) -> PanelId {
    PanelId(app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1)
}

fn add_static_panel(
    app: &mut HorizonApp,
    ws: WorkspaceId,
    kind: PanelKind,
    size: [f32; 2],
    view: Option<PanelView>,
) -> PanelId {
    let panel = Panel::spawn_waiting(
        next_panel_id(app),
        ws,
        PanelOptions {
            kind,
            view,
            rows: 24,
            cols: 80,
            position: Some([40.0, 40.0]),
            size: Some(size),
            ..PanelOptions::default()
        },
    )
    .expect("spawn waiting static panel");
    if let Some(terminal) = panel.terminal() {
        terminal.feed_static_bytes(SYNTHETIC_CLAUDE_TRANSCRIPT);
    }
    push_panel(app, ws, panel)
}

fn add_mirrored_panel(
    app: &mut HorizonApp,
    ws: WorkspaceId,
    kind: PanelKind,
    size: [f32; 2],
    mirror_dims: (u16, u16),
    view: Option<PanelView>,
) -> (PanelId, SyncMirrorHandle) {
    let (terminal, handle) = Terminal::spawn_synced_mirror(mirror_dims.0, mirror_dims.1, 2000);
    let mut panel = Panel::from_content(next_panel_id(app), ws, kind, PanelContent::Terminal(terminal));
    if let Some(view) = view {
        let _ = panel.set_view(view);
    }
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = size;
    (push_panel(app, ws, panel), handle)
}

fn panel_size_for_cells(cols: u16, rows: u16) -> [f32; 2] {
    [
        ((f32::from(cols) * 7.8) + 40.0).max(320.0),
        ((f32::from(rows) * 16.9) + 100.0).max(220.0),
    ]
}

fn panel_dims(app: &HorizonApp, panel_id: PanelId) -> (u16, u16) {
    let terminal = app.board.panel(panel_id).and_then(Panel::terminal).expect("terminal");
    (terminal.rows(), terminal.cols())
}

fn center_canvas_on_panel(app: &mut HorizonApp, panel_id: PanelId) {
    app.pan_target = None;
    let pos = app.board.panel(panel_id).map_or([0.0, 0.0], |p| p.layout.position);
    app.canvas_view = CanvasViewState::new([40.0 - pos[0], 40.0 - pos[1]], 1.0);
}

fn drag_resize_and_commit(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    ws: WorkspaceId,
    panel_id: PanelId,
    target_size: [f32; 2],
    detached: bool,
) {
    center_canvas_on_panel(app, panel_id);
    let canvas_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(VIEWPORT[0], VIEWPORT[1]));
    let snapshot = app.panel_snapshot(panel_id, canvas_rect).expect("panel snapshot");
    let outcome = PanelUiOutcome {
        resize_delta: Vec2::from(target_size) - snapshot.canvas_size,
        commit_terminal_resize: true,
        ..PanelUiOutcome::default()
    };
    let _ = app.apply_panel_outcome(ctx, panel_id, &snapshot, &outcome, &[ws], None);
    if detached {
        render_detached_panel_frame(ctx, app, ws, panel_id);
    } else {
        let _ = frame(ctx, app, Vec::new());
    }
}

fn commit_current_panel_viewport(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) {
    let Some(panel) = app.board.panel(panel_id) else {
        return;
    };
    let body = panel_body_size_for_panel_size(
        Vec2::from(panel.layout.size),
        app.panel_has_row2(panel),
        app.panel_body_insets(panel),
        1.0,
    );
    let vp = viewport_for_available_space(ctx, body);
    let _ = app.commit_local_terminal_resize(panel_id, vp.rows, vp.cols, vp.cell_width, vp.cell_height);
}

fn render_detached_panel_frame(ctx: &egui::Context, app: &mut HorizonApp, ws: WorkspaceId, panel_id: PanelId) {
    center_canvas_on_panel(app, panel_id);
    let canvas_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(VIEWPORT[0], VIEWPORT[1]));
    let _ = ctx
        .run_ui(raw_input(VIEWPORT, None), |ui| {
            let _ = app.render_panel(
                ui.ctx(),
                canvas_rect,
                panel_id,
                &[ws],
                &[],
                PanelRenderScope {
                    detached: true,
                    host_dialog_open: false,
                    frame_has_pointer_button: false,
                },
            );
        })
        .discard_textures();
}

/// Strip inline test module tails so the static audit inspects production code only.
fn production_prefix(source: &str) -> String {
    let mut out = String::new();
    let mut pending: Vec<&str> = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed == "#[cfg(test)]" {
            for prev in pending.drain(..) {
                out.push_str(prev);
                out.push('\n');
            }
            pending.push(line);
            continue;
        }
        if !pending.is_empty() {
            if trimmed.is_empty() || trimmed.starts_with("//") {
                pending.push(line);
                continue;
            }
            if (trimmed.starts_with("mod tests") || trimmed.starts_with("pub(crate) mod pty_resize_audit"))
                && trimmed.ends_with('{')
            {
                break;
            }
            for prev in pending.drain(..) {
                out.push_str(prev);
                out.push('\n');
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn is_test_source_path(rel: &str) -> bool {
    let name = Path::new(rel).file_name().and_then(|n| n.to_str()).unwrap_or("");
    rel.contains("/tests/")
        || matches!(name, "tests.rs" | "test.rs" | "test_support.rs")
        || name.ends_with("_test.rs")
        || name.ends_with("_tests.rs")
        || name.starts_with("test_")
}

fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_production_ui_path_bypasses_single_pty_grid_helper() {
    let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_root, &mut files);
    files.sort();
    assert!(!files.is_empty());

    let (
        mut resolve_callers,
        mut size_to_panel_callers,
        mut direct_resize_callers,
        mut viewport_callers,
        mut direct_grid_mappings,
    ) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());

    for path in files {
        let rel = path
            .strip_prefix(&src_root)
            .expect("relative path")
            .to_string_lossy()
            .replace('\\', "/");
        if is_test_source_path(&rel) {
            continue;
        }
        let prod = production_prefix(&std::fs::read_to_string(&path).expect("read source"));
        direct_grid_mappings.extend(crate::terminal_widget::forbidden_grid_mapping_lines(&rel, &prod));
        for (idx, line) in prod.lines().enumerate() {
            if line.trim().starts_with("//") {
                continue;
            }
            let loc = format!("{rel}:{}", idx + 1);
            if line.contains("resolve_pty_grid_size(") {
                resolve_callers.push(loc.clone());
            }
            if line.contains("size_to_panel(") {
                size_to_panel_callers.push(loc.clone());
            }
            if line.contains(".resize(") || line.contains(".resize_immediately(") {
                direct_resize_callers.push(loc.clone());
            }
            if line.contains("terminal_viewport_size(")
                || line.contains("viewport_for_available_space(")
                || line.contains("initial_viewport_for_available_space(")
            {
                viewport_callers.push(loc);
            }
        }
    }

    assert!(
        !resolve_callers.is_empty()
            && resolve_callers
                .iter()
                .all(|loc| loc.starts_with("terminal_widget/pty_size.rs:")),
        "resolve_pty_grid_size must only be called inside terminal_widget/pty_size.rs; found: {resolve_callers:?}"
    );
    assert!(
        !size_to_panel_callers.is_empty()
            && size_to_panel_callers
                .iter()
                .all(|loc| loc.starts_with("terminal_widget/pty_size.rs:")),
        "StartRequest::size_to_panel must only be called inside terminal_widget/pty_size.rs; found: {size_to_panel_callers:?}"
    );
    assert!(
        direct_resize_callers.iter().all(|loc| {
            loc.starts_with("terminal_widget/pty_size.rs:") || loc.starts_with("app/sync/actions/fit_lease.rs:")
        }),
        "no production UI file outside pty_size.rs and fit_lease.rs may call .resize/.resize_immediately; found: {direct_resize_callers:?}"
    );
    let allowed_viewport_files = [
        "terminal_widget/layout.rs:",
        "terminal_widget/mod.rs:",
        "app/panels/interaction.rs:",
        "app/panel_starts.rs:",
        "app/headless/grid_fit.rs:",
        "app/sync/actions/fit_lease.rs:",
    ];
    assert!(
        viewport_callers
            .iter()
            .all(|loc| allowed_viewport_files.iter().any(|prefix| loc.starts_with(prefix))),
        "unexpected panel-pixels-to-cells conversion outside audited call sites: {viewport_callers:?}"
    );
    assert!(
        direct_grid_mappings.is_empty(),
        "production code in terminal_widget/ or app/ outside grid_viewport.rs must not map cells/pixels directly; found: {direct_grid_mappings:?}"
    );
}

#[test]
fn direct_pty_resize_without_helper_is_caught_by_origin_audit() {
    let audit = PtyResizeAuditGuard::start();
    let (_temp, ctx, mut app) = app_with_policy(true, ConversationPtyWidthMode::Fixed);
    let ws = app.board.create_workspace("tide-pool");
    let panel_id = add_static_panel(&mut app, ws, PanelKind::Claude, [520.0, 340.0], None);
    track(&audit, &app, panel_id);

    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(audit.sync_panel(app.board.panel(panel_id).expect("panel")).is_ok());

    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .resize_immediately(20, 60, 7, 16);
    let err = audit
        .sync_panel(app.board.panel(panel_id).expect("panel"))
        .expect_err("direct resize bypassing helper must fail audit");
    assert!(err.contains("unaccounted=1"), "expected unaccounted=1, got: {err}");
    end_board_programs(&mut app);
}

/// Pre-policy `main` grid calculation kept as a test oracle for `follow_panel`.
fn main_oracle_target_grid(rows: u16, cols: u16, mirror: Option<(u16, u16)>, locked: Option<(u16, u16)>) -> (u16, u16) {
    let (r, c) = mirror.or(locked).unwrap_or((rows, cols));
    (r.max(1), c.max(2))
}

fn push_oracle_resize(
    term: &mut Terminal,
    target: (u16, u16),
    cell: (u16, u16),
    immediate: bool,
    out: &mut Vec<(u16, u16, u16, u16)>,
) {
    let before = term.pty_resize_count();
    if immediate {
        term.resize_immediately(target.0, target.1, cell.0, cell.1);
    } else {
        term.resize(target.0, target.1, cell.0, cell.1);
    }
    for _ in 0..term.pty_resize_count().saturating_sub(before) {
        out.push((term.rows(), term.cols(), cell.0, cell.1));
    }
}

#[test]
fn follow_panel_replays_exact_pty_resize_messages_matching_main_oracle() {
    let audit = PtyResizeAuditGuard::start();
    let sequence = [
        (panel_size_for_cells(40, 14), false, false),
        (panel_size_for_cells(62, 16), true, false),
        (panel_size_for_cells(100, 22), false, false),
        (panel_size_for_cells(140, 36), true, false),
        (panel_size_for_cells(50, 15), false, true),
        (panel_size_for_cells(80, 20), false, false),
    ];

    for conversation_view in [false, true] {
        for kind in [PanelKind::Claude, PanelKind::Shell] {
            let (_temp, ctx, mut app) = app_with_policy(conversation_view, ConversationPtyWidthMode::FollowPanel);
            let ws = app.board.create_workspace("tide-pool");
            let panel_id = add_static_panel(&mut app, ws, kind, [520.0, 340.0], None);
            track(&audit, &app, panel_id);

            let mut oracle = Terminal::new_static(24, 80, 2000, false, b"", false);
            let (mut oracle_msgs, mut actual_msgs) = (Vec::new(), Vec::new());
            let has_row2 = app.board.panel(panel_id).is_some_and(|p| app.panel_has_row2(p));

            let init_body =
                panel_body_size_for_panel_size(Vec2::new(520.0, 340.0), has_row2, PanelBodyInsets::ZERO, 1.0);
            let init_vp = viewport_for_available_space(&ctx, init_body);
            let init_target = main_oracle_target_grid(init_vp.rows, init_vp.cols, None, None);
            let init_cell = (init_vp.cell_width, init_vp.cell_height);
            push_oracle_resize(&mut oracle, init_target, init_cell, false, &mut oracle_msgs);
            let _ = frame(&ctx, &mut app, Vec::new());
            actual_msgs.extend(
                take_msgs(&audit, &app, panel_id)
                    .into_iter()
                    .map(|m| (m.rows, m.cols, m.cell_width, m.cell_height)),
            );
            assert_eq!(actual_msgs, oracle_msgs);

            for (size, toggle_view, headless_step) in sequence {
                if toggle_view && conversation_view && kind.conversation_agent_kind().is_some() {
                    app.toggle_focused_panel_conversation_view(&ctx);
                }
                let body = panel_body_size_for_panel_size(Vec2::from(size), has_row2, PanelBodyInsets::ZERO, 1.0);
                if headless_step {
                    assert!(app.board.resize_panel(panel_id, size));
                    let vp = initial_viewport_for_available_space(body);
                    let (r, c) = horizon_core::bounded_terminal_grid(vp.rows, vp.cols);
                    let target = main_oracle_target_grid(r, c, None, None);
                    if (oracle.rows(), oracle.cols()) != target {
                        push_oracle_resize(
                            &mut oracle,
                            target,
                            (vp.cell_width, vp.cell_height),
                            true,
                            &mut oracle_msgs,
                        );
                    }
                    let _ = app.fit_headless_terminal_grids();
                } else {
                    let vp = viewport_for_available_space(&ctx, body);
                    let target = main_oracle_target_grid(vp.rows, vp.cols, None, None);
                    let cell = (vp.cell_width, vp.cell_height);
                    push_oracle_resize(&mut oracle, target, cell, true, &mut oracle_msgs);
                    push_oracle_resize(&mut oracle, target, cell, false, &mut oracle_msgs);
                    drag_resize_and_commit(&ctx, &mut app, ws, panel_id, size, false);
                }
                actual_msgs.extend(
                    take_msgs(&audit, &app, panel_id)
                        .into_iter()
                        .map(|m| (m.rows, m.cols, m.cell_width, m.cell_height)),
                );
                assert_eq!(actual_msgs, oracle_msgs, "size={size:?} kind={kind:?}");
                assert_eq!(panel_dims(&app, panel_id), (oracle.rows(), oracle.cols()));
            }
            assert!(!actual_msgs.is_empty());
            end_board_programs(&mut app);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryScenario {
    StartedConversation,
    StartedTerminalNeverEntered,
    EnteredConversationThenTerminal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Surface {
    Canvas,
    Detached,
    Fullscreen,
    Headless,
    Mirrored,
}

fn run_surface_frame(ctx: &egui::Context, app: &mut HorizonApp, ws: WorkspaceId, panel_id: PanelId, surface: Surface) {
    match surface {
        Surface::Canvas | Surface::Fullscreen | Surface::Mirrored => {
            let _ = frame(ctx, app, Vec::new());
        }
        Surface::Detached => render_detached_panel_frame(ctx, app, ws, panel_id),
        Surface::Headless => {
            let _ = app.fit_headless_terminal_grids();
        }
    }
}

fn resize_on_surface(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    ws: WorkspaceId,
    panel_id: PanelId,
    size: [f32; 2],
    surface: Surface,
) {
    match surface {
        Surface::Canvas => drag_resize_and_commit(ctx, app, ws, panel_id, size, false),
        Surface::Detached => drag_resize_and_commit(ctx, app, ws, panel_id, size, true),
        Surface::Headless => {
            assert!(app.board.resize_panel(panel_id, size));
            let _ = app.fit_headless_terminal_grids();
        }
        Surface::Mirrored => {
            assert!(app.board.resize_panel(panel_id, size));
            let _ = frame(ctx, app, Vec::new());
            let _ = app.fit_headless_terminal_grids();
        }
        Surface::Fullscreen => unreachable!(),
    }
}

fn assert_fullscreen_transition(
    audit: &PtyResizeAuditGuard,
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    floor_active: bool,
    label: &str,
) {
    app.fullscreen_panel = Some(panel_id);
    let _ = frame(ctx, app, Vec::new());
    let (fs_rows, fs_cols) = panel_dims(app, panel_id);
    assert!(
        fs_cols > FLOOR.1 && fs_rows > FLOOR.0,
        "got {fs_rows}x{fs_cols} ({label})"
    );
    assert!(
        take_msgs(audit, app, panel_id)
            .iter()
            .all(|m| m.origin == PanelPtyResizeOrigin::Viewport)
    );

    app.fullscreen_panel = None;
    let _ = frame(ctx, app, Vec::new());
    let _ = take_msgs(audit, app, panel_id);
    let back = panel_dims(app, panel_id);
    if floor_active {
        assert_eq!(back, FLOOR, "{label}");
    } else {
        assert!(back.1 < FLOOR.1, "{label}");
    }
}

fn assert_matrix_cell(
    audit: &PtyResizeAuditGuard,
    kind: PanelKind,
    entry: EntryScenario,
    conversation_view: bool,
    mode: ConversationPtyWidthMode,
    surface: Surface,
) {
    let (_temp, ctx, mut app) = app_with_policy(conversation_view, mode);
    if surface == Surface::Detached {
        let keep = app.board.create_workspace("keep-attached");
        app.board.move_workspace(keep, [-2_000.0, 0.0]);
    }
    let ws = app.board.create_workspace("tide-pool");
    let initial_view = (entry != EntryScenario::StartedConversation).then_some(PanelView::Terminal);
    let initial_size = panel_size_for_cells(62, 16);
    let mut _mirror_handle = None;
    let panel_id = if surface == Surface::Mirrored {
        let (id, handle) = add_mirrored_panel(&mut app, ws, kind, initial_size, (28, 96), initial_view);
        _mirror_handle = Some(handle);
        id
    } else {
        add_static_panel(&mut app, ws, kind, initial_size, initial_view)
    };
    if surface == Surface::Detached {
        app.detach_workspace(ws);
    }
    track(audit, &app, panel_id);

    run_surface_frame(&ctx, &mut app, ws, panel_id, surface);
    if entry == EntryScenario::EnteredConversationThenTerminal && conversation_view {
        app.set_panel_conversation_view(&ctx, panel_id, PanelView::Conversation);
        run_surface_frame(&ctx, &mut app, ws, panel_id, surface);
        if !matches!(surface, Surface::Headless | Surface::Mirrored) {
            commit_current_panel_viewport(&ctx, &mut app, panel_id);
        }
        app.set_panel_conversation_view(&ctx, panel_id, PanelView::Terminal);
        run_surface_frame(&ctx, &mut app, ws, panel_id, surface);
    }
    let _ = take_msgs(audit, &app, panel_id);

    let floor_active = surface != Surface::Mirrored
        && mode == ConversationPtyWidthMode::Fixed
        && conversation_view
        && kind.conversation_agent_kind().is_some()
        && entry != EntryScenario::StartedTerminalNeverEntered;
    let label = format!("kind={kind:?} entry={entry:?} flag={conversation_view} mode={mode:?} surface={surface:?}");

    if surface == Surface::Fullscreen {
        assert_fullscreen_transition(audit, &ctx, &mut app, panel_id, floor_active, &label);
        end_board_programs(&mut app);
        return;
    }

    for (cols, rows) in [(40_u16, 14_u16), (62, 16), (95, 22), (119, 28), (40, 14)] {
        resize_on_surface(&ctx, &mut app, ws, panel_id, panel_size_for_cells(cols, rows), surface);
    }
    let narrow_msgs = take_msgs(audit, &app, panel_id);
    let narrow = panel_dims(&app, panel_id);
    if surface == Surface::Mirrored {
        assert!(narrow_msgs.is_empty() && narrow == (28, 96), "{label}");
    } else if floor_active {
        assert!(
            narrow_msgs.is_empty(),
            "expected 0 narrow resizes, got {narrow_msgs:?} ({label})"
        );
        assert_eq!(narrow, FLOOR, "{label}");
    } else {
        assert!(!narrow_msgs.is_empty() && narrow.1 < FLOOR.1, "{label}");
    }

    if conversation_view
        && kind.conversation_agent_kind().is_some()
        && entry != EntryScenario::StartedTerminalNeverEntered
    {
        app.toggle_focused_panel_conversation_view(&ctx);
        run_surface_frame(&ctx, &mut app, ws, panel_id, surface);
        app.toggle_focused_panel_conversation_view(&ctx);
        run_surface_frame(&ctx, &mut app, ws, panel_id, surface);
        assert!(
            take_msgs(audit, &app, panel_id).is_empty(),
            "view switch must send 0 resizes ({label})"
        );
    }

    resize_on_surface(&ctx, &mut app, ws, panel_id, panel_size_for_cells(145, 38), surface);
    let wide_msgs = take_msgs(audit, &app, panel_id);
    let wide = panel_dims(&app, panel_id);
    if surface == Surface::Mirrored {
        assert!(wide_msgs.is_empty() && wide == (28, 96), "{label}");
    } else {
        assert!(
            !wide_msgs.is_empty() && wide.1 > FLOOR.1 && wide.0 > FLOOR.0,
            "got {wide:?} ({label})"
        );
    }

    resize_on_surface(&ctx, &mut app, ws, panel_id, panel_size_for_cells(50, 15), surface);
    let _ = take_msgs(audit, &app, panel_id);
    let after = panel_dims(&app, panel_id);
    if surface == Surface::Mirrored {
        assert_eq!(after, (28, 96), "{label}");
    } else if floor_active {
        assert_eq!(after, FLOOR, "{label}");
    } else {
        assert!(after.1 < FLOOR.1, "{label}");
    }
    end_board_programs(&mut app);
}

#[test]
fn table_driven_matrix_across_kinds_entry_setting_and_surfaces() {
    let audit = PtyResizeAuditGuard::start();
    let entries = [
        EntryScenario::StartedConversation,
        EntryScenario::StartedTerminalNeverEntered,
        EntryScenario::EnteredConversationThenTerminal,
    ];
    let settings = [
        (true, ConversationPtyWidthMode::FollowPanel),
        (true, ConversationPtyWidthMode::Fixed),
        (false, ConversationPtyWidthMode::Fixed),
    ];
    let surfaces = [
        Surface::Canvas,
        Surface::Detached,
        Surface::Fullscreen,
        Surface::Headless,
        Surface::Mirrored,
    ];

    for kind in [PanelKind::Claude, PanelKind::Shell] {
        for entry in entries {
            for (flag, mode) in settings {
                for surface in surfaces {
                    assert_matrix_cell(&audit, kind, entry, flag, mode, surface);
                }
            }
        }
    }
    for kind in ALL_AGENT_KINDS {
        for entry in entries {
            for surface in [Surface::Canvas, Surface::Headless] {
                assert_matrix_cell(&audit, kind, entry, true, ConversationPtyWidthMode::Fixed, surface);
            }
        }
    }
}

fn fit_panel_action(panel_id: String, rows: u32, cols: u32, release: bool) -> SyncBoardAction {
    SyncBoardAction {
        action: Some(SyncBoardActionKind::FitPanel(SyncFitPanelAction {
            panel_id,
            rows,
            cols,
            release,
        })),
    }
}

#[test]
fn precedence_mirror_then_remote_fit_lease_then_fixed_policy_across_ui_and_headless() {
    let audit = PtyResizeAuditGuard::start();
    let (_temp, ctx, mut app) = app_with_policy(true, ConversationPtyWidthMode::Fixed);
    let ws = app.board.create_workspace("tide-pool");

    let local_id = add_static_panel(&mut app, ws, PanelKind::Claude, [520.0, 340.0], None);
    let local_panel_id = app.board.panel(local_id).expect("local panel").local_id.clone();
    track(&audit, &app, local_id);
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = take_msgs(&audit, &app, local_id);
    assert_eq!(panel_dims(&app, local_id), FLOOR);

    // Remote Fit-to-This-Device lease overrides Fixed policy (precedence 2 > 3).
    let (outcome, detail) =
        app.execute_inbound_board_action(&ctx, "away-1", fit_panel_action(local_panel_id.clone(), 42, 90, false));
    assert_eq!(outcome, SyncInputOutcome::Delivered, "{detail}");
    assert_eq!(panel_dims(&app, local_id), (42, 90));
    track(&audit, &app, local_id);

    assert!(app.board.resize_panel(local_id, panel_size_for_cells(50, 15)));
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(!app.commit_local_terminal_resize(local_id, 15, 50, 7, 16));
    assert!(!app.fit_headless_terminal_grids());
    assert_eq!(panel_dims(&app, local_id), (42, 90));
    assert!(take_msgs(&audit, &app, local_id).is_empty());

    let (release_outcome, _) =
        app.execute_inbound_board_action(&ctx, "away-1", fit_panel_action(local_panel_id, 0, 0, true));
    assert_eq!(release_outcome, SyncInputOutcome::Delivered);
    assert_eq!(panel_dims(&app, local_id), FLOOR);

    // Mirrored away panel beats both remote fit lease and Fixed policy (precedence 1).
    let (mirror_id, _handle) = add_mirrored_panel(&mut app, ws, PanelKind::Claude, [520.0, 340.0], (28, 96), None);
    track(&audit, &app, mirror_id);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(!app.commit_local_terminal_resize(mirror_id, 20, 60, 7, 16));
    assert!(!app.fit_headless_terminal_grids());
    assert_eq!(panel_dims(&app, mirror_id), (28, 96));
    assert!(take_msgs(&audit, &app, mirror_id).is_empty());
    end_board_programs(&mut app);
}

#[test]
fn entered_latch_decides_never_current_view_alone_including_fallback() {
    let audit = PtyResizeAuditGuard::start();
    let (_temp, ctx, mut app) = app_with_policy(true, ConversationPtyWidthMode::Fixed);
    let ws = app.board.create_workspace("tide-pool");

    let panel_id = add_static_panel(
        &mut app,
        ws,
        PanelKind::Claude,
        [520.0, 340.0],
        Some(PanelView::Terminal),
    );
    track(&audit, &app, panel_id);
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = take_msgs(&audit, &app, panel_id);
    assert!(!app.board.panel(panel_id).expect("panel").has_opened_conversation(true));
    assert!(panel_dims(&app, panel_id).1 < FLOOR.1);

    app.set_panel_conversation_view(&ctx, panel_id, PanelView::Conversation);
    let _ = frame(&ctx, &mut app, Vec::new());
    commit_current_panel_viewport(&ctx, &mut app, panel_id);
    assert_eq!(take_msgs(&audit, &app, panel_id).len(), 1);
    assert!(app.board.panel(panel_id).expect("panel").has_opened_conversation(true));
    assert_eq!(panel_dims(&app, panel_id), FLOOR);

    app.set_panel_conversation_view(&ctx, panel_id, PanelView::Terminal);
    let _ = frame(&ctx, &mut app, Vec::new());
    for cols in [40_u16, 60, 119, 45] {
        drag_resize_and_commit(&ctx, &mut app, ws, panel_id, panel_size_for_cells(cols, 15), false);
    }
    assert!(take_msgs(&audit, &app, panel_id).is_empty());
    assert_eq!(panel_dims(&app, panel_id), FLOOR);

    app.set_panel_conversation_view(&ctx, panel_id, PanelView::Conversation);
    app.board
        .panel(panel_id)
        .and_then(Panel::terminal)
        .expect("terminal")
        .feed_static_bytes(b"\x1b[?1049hAlt screen content\r\n");
    let _ = frame(&ctx, &mut app, Vec::new());
    drag_resize_and_commit(&ctx, &mut app, ws, panel_id, panel_size_for_cells(50, 16), false);
    assert!(take_msgs(&audit, &app, panel_id).is_empty());
    assert_eq!(panel_dims(&app, panel_id), FLOOR);
    end_board_programs(&mut app);
}

fn panel_id_by_local(app: &HorizonApp, local_id: &str) -> PanelId {
    app.board
        .panels
        .iter()
        .find(|p| p.local_id == local_id)
        .map(|p| p.id)
        .expect("restored")
}

#[test]
fn new_and_restarted_panels_start_at_floor_with_zero_startup_resize() {
    let audit = PtyResizeAuditGuard::start();
    let (temp, ctx, mut app) = app_with_policy(true, ConversationPtyWidthMode::Fixed);
    let ws = app.board.create_workspace("tide-pool");
    let make_opts = |kind: PanelKind, view: Option<PanelView>| PanelOptions {
        kind,
        view,
        command: Some("/bin/sh".into()),
        args: vec!["-c".into(), "exec sleep 60".into()],
        cwd: Some(temp.path().to_path_buf()),
        size: Some([520.0, 340.0]),
        ..PanelOptions::default()
    };

    let conv_agent = app
        .create_panel_with_options(make_opts(PanelKind::Claude, None), ws)
        .expect("conv");
    let term_agent = app
        .create_panel_with_options(make_opts(PanelKind::Codex, Some(PanelView::Terminal)), ws)
        .expect("term");
    let shell_panel = app
        .create_panel_with_options(make_opts(PanelKind::Shell, None), ws)
        .expect("shell");

    app.settle_panel_starts();
    assert_eq!(panel_dims(&app, conv_agent), FLOOR);
    assert!(panel_dims(&app, term_agent).1 < FLOOR.1);
    assert!(panel_dims(&app, shell_panel).1 < FLOOR.1);

    for id in [conv_agent, term_agent, shell_panel] {
        track(&audit, &app, id);
    }
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(take_msgs(&audit, &app, conv_agent).is_empty());

    app.finish_panel_restart(conv_agent);
    app.settle_panel_restarts();
    assert_eq!(panel_dims(&app, conv_agent), FLOOR);
    track(&audit, &app, conv_agent);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(take_msgs(&audit, &app, conv_agent).is_empty());
    end_board_programs(&mut app);
}

#[test]
fn restored_panels_start_at_floor_with_zero_startup_resize() {
    let audit = PtyResizeAuditGuard::start();
    let work_dir = tempfile::tempdir().expect("work dir");
    let make_state = |local_id: &str, kind: PanelKind, dims: (u16, u16), view: Option<PanelView>| PanelState {
        local_id: local_id.into(),
        name: local_id.into(),
        kind,
        command: Some("/bin/sh".into()),
        args: vec!["-c".into(), "exec sleep 60".into()],
        cwd: Some(work_dir.path().display().to_string()),
        position: Some([40.0, 40.0]),
        size: Some([520.0, 340.0]),
        rows: dims.0,
        cols: dims.1,
        view,
        ..PanelState::default()
    };
    let state = RuntimeState {
        workspaces: vec![WorkspaceState {
            local_id: "ws-restore".into(),
            name: "tide-pool".into(),
            panels: vec![
                make_state("p-legacy-conv", PanelKind::Claude, (15, 62), None),
                make_state("p-floor-conv", PanelKind::Codex, FLOOR, Some(PanelView::Conversation)),
                make_state(
                    "p-restored-term",
                    PanelKind::Claude,
                    (15, 62),
                    Some(PanelView::Terminal),
                ),
            ],
            ..WorkspaceState::default()
        }],
        ..RuntimeState::default()
    };

    let (_temp, ctx, mut app) = app_with_runtime(true, ConversationPtyWidthMode::Fixed, state.clone());
    app.settle_panel_starts();
    let [legacy_conv, floor_conv, restored_term] =
        ["p-legacy-conv", "p-floor-conv", "p-restored-term"].map(|id| panel_id_by_local(&app, id));
    assert_eq!(panel_dims(&app, legacy_conv), FLOOR);
    assert_eq!(panel_dims(&app, floor_conv), FLOOR);
    assert_eq!(panel_dims(&app, restored_term), (15, 62));
    assert!(
        !app.board
            .panel(restored_term)
            .expect("panel")
            .has_opened_conversation(true)
    );

    for id in [legacy_conv, floor_conv, restored_term] {
        track(&audit, &app, id);
    }
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(take_msgs(&audit, &app, legacy_conv).is_empty());
    assert!(take_msgs(&audit, &app, floor_conv).is_empty());
    assert!(panel_dims(&app, restored_term).1 < FLOOR.1);
    end_board_programs(&mut app);

    let (_temp2, _ctx2, mut follow_app) = app_with_runtime(true, ConversationPtyWidthMode::FollowPanel, state);
    follow_app.settle_panel_starts();
    assert_eq!(
        panel_dims(&follow_app, panel_id_by_local(&follow_app, "p-legacy-conv")),
        (15, 62)
    );
    end_board_programs(&mut follow_app);
}
