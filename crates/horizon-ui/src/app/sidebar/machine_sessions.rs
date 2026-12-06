//! Compact indented `tmux` session sub-rows beneath each registered machine
//! row in the sidebar.

use std::collections::BTreeSet;

use egui::{Color32, CursorIcon, Pos2, Rect, Sense, Stroke, Vec2, pos2};
use horizon_core::agent_definition;
use horizon_core::machine_watch::{MachineWatchLink, MachineWatchState, WatchedAgentState, WatchedSession};

use crate::app::panels::panel_kind_icon;
use crate::theme;

use super::rows;
use super::text;

/// Vertical height of one compact `tmux` session sub-row.
pub(super) const SESSION_ROW_HEIGHT: f32 = 24.0;
pub(super) const STATUS_ROW_HEIGHT: f32 = 22.0;
const BADGE_MAX_WIDTH: f32 = 80.0;
const BADGE_GAP: f32 = 6.0;
const BADGE_SIZE: f32 = 9.5;
const NAME_SIZE: f32 = 11.5;
const STATUS_SIZE: f32 = 10.5;
const ICON_SIZE: f32 = 9.0;
const DOT_RADIUS: f32 = 2.75;
const DOT_INSET: f32 = 12.0;

/// User action produced by clicking a watched `tmux` session sub-row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MachineSessionAction {
    Attach { machine: String, session: String },
}

/// Render compact indented `tmux` session sub-rows (or a quiet status line)
/// beneath one registered machine row in the sidebar.
///
/// `guide_x` is the horizontal center of the parent machine row's indicator
/// box (`machines::dot_center(card).x`). `open_sessions` lists the `tmux`
/// session names on `machine_name` that already have an attached panel.
pub(super) fn render_machine_session_rows(
    ui: &mut egui::Ui,
    machine_name: &str,
    guide_x: f32,
    watch_state: Option<&MachineWatchState>,
    open_sessions: &BTreeSet<String>,
) -> Option<MachineSessionAction> {
    let state = watch_state?;
    match state.link {
        MachineWatchLink::Connected => {
            if state.sessions.is_empty() {
                render_status_row(
                    ui,
                    machine_name,
                    guide_x,
                    "No tmux sessions",
                    Some("No tmux sessions are running on this machine."),
                );
                return None;
            }
            let mut action = None;
            let count = state.sessions.len();
            for (index, session) in state.sessions.iter().enumerate() {
                let last = index + 1 == count;
                let is_open = open_sessions.contains(&session.name);
                if render_session_row(ui, machine_name, guide_x, session, is_open, last) {
                    action = Some(MachineSessionAction::Attach {
                        machine: machine_name.to_owned(),
                        session: session.name.clone(),
                    });
                }
            }
            action
        }
        other => {
            if let Some(label) = other.status_label() {
                render_status_row(ui, machine_name, guide_x, label, other.status_detail());
            }
            None
        }
    }
}

fn render_status_row(ui: &mut egui::Ui, machine_name: &str, guide_x: f32, label: &str, detail: Option<&str>) {
    let row = ui.allocate_space(Vec2::new(ui.available_width(), STATUS_ROW_HEIGHT)).1;
    let card = rows::card(row);
    let center_y = row.center().y;
    let left = guide_x + 13.0;
    let color = text::secondary();
    let galley = text::line(
        ui,
        label,
        STATUS_SIZE,
        text::REGULAR,
        color,
        (card.max.x - left - 8.0).max(1.0),
    );
    ui.painter()
        .galley(pos2(left, center_y - galley.size().y / 2.0), galley, color);

    let response = ui.interact(
        row,
        ui.make_persistent_id(("sidebar_machine_status", machine_name, label)),
        Sense::hover(),
    );
    if let Some(hover) = detail {
        let _ = response.on_hover_text(hover);
    }
}

fn render_session_row(
    ui: &mut egui::Ui,
    machine_name: &str,
    guide_x: f32,
    session: &WatchedSession,
    is_open: bool,
    last: bool,
) -> bool {
    let row = ui.allocate_space(Vec2::new(ui.available_width(), SESSION_ROW_HEIGHT)).1;
    let row_id = ui.make_persistent_id(("sidebar_machine_session", machine_name, &session.name));
    let response = ui.interact(row, row_id, Sense::click());
    let hovered = response.hovered() || ui.rect_contains_pointer(row);

    let card = rows::card(row);
    let center_y = row.center().y;
    let painter = ui.painter();

    let guide = Stroke::new(1.0_f32, theme::alpha(theme::BORDER_STRONG(), 180));
    let guide_bottom = if last { center_y } else { row.max.y };
    painter.line_segment([pos2(guide_x, row.min.y), pos2(guide_x, guide_bottom)], guide);
    painter.line_segment([pos2(guide_x, center_y), pos2(guide_x + 8.0, center_y)], guide);
    let left = guide_x + 13.0;

    if hovered {
        let highlight = Rect::from_min_max(pos2(left - 5.0, row.min.y + 1.0), pos2(card.max.x, row.max.y - 1.0));
        painter.rect_filled(highlight, 6, theme::alpha(theme::PANEL_BG_ALT(), 170));
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    // Compact icon: agent 2-letter monogram when running an agent, or quiet tmux glyph.
    let (icon_text, icon_color) = session_icon(session);
    let icon = text::mono(ui, icon_text, ICON_SIZE, icon_color);
    let name_left = left + icon.size().x.max(15.0) + 5.0;
    painter.galley(pos2(left, center_y - icon.size().y / 2.0), icon, icon_color);

    let badge = session_state_badge(session);
    let dot_color = session_status_dot(session, is_open);
    let dot_center = Pos2::new(card.max.x - DOT_INSET, center_y);
    let right_limit = if dot_color.is_some() {
        dot_center.x - DOT_RADIUS - 6.0
    } else {
        card.max.x - 8.0
    };

    let mut name_right = right_limit;
    let badge_galley = badge.map(|(word, color)| {
        let galley = text::line(ui, word, BADGE_SIZE, text::REGULAR, color, BADGE_MAX_WIDTH);
        let width = galley.size().x.min(((right_limit - name_left).max(0.0)) * 0.5);
        name_right = (right_limit - width - BADGE_GAP).max(name_left);
        (galley, right_limit - width, color)
    });

    let name_color = if hovered
        || is_open
        || session
            .agent
            .as_ref()
            .is_some_and(|agent| matches!(agent.state, WatchedAgentState::NeedsYou | WatchedAgentState::Done))
    {
        theme::FG()
    } else {
        theme::FG_SOFT()
    };
    let name_galley = text::line(
        ui,
        &session.name,
        NAME_SIZE,
        text::MEDIUM,
        name_color,
        (name_right - name_left).max(1.0),
    );
    painter.galley(
        pos2(name_left, center_y - name_galley.size().y / 2.0),
        name_galley,
        name_color,
    );

    if let Some((galley, badge_left, badge_color)) = badge_galley {
        painter.galley(pos2(badge_left, center_y - galley.size().y / 2.0), galley, badge_color);
    }

    if let Some(dot) = dot_color {
        painter.circle_filled(dot_center, DOT_RADIUS, dot);
    }

    response.widget_info(|| {
        let spoken = session_spoken(machine_name, session, is_open);
        egui::WidgetInfo::labeled(egui::Role::Button, true, spoken)
    });
    let tooltip = session_tooltip(machine_name, session, is_open);
    let response = response.on_hover_text(tooltip);
    response.clicked()
}

fn session_icon(session: &WatchedSession) -> (&'static str, Color32) {
    if let Some(agent) = &session.agent
        && agent_definition(agent.kind).is_some()
    {
        return panel_kind_icon(agent.kind, theme::ACCENT(), true);
    }
    ("tm", theme::FG_DIM())
}

pub(super) fn session_state_badge(session: &WatchedSession) -> Option<(&'static str, Color32)> {
    let agent = session.agent.as_ref()?;
    match agent.state {
        WatchedAgentState::NeedsYou => Some(("Needs you", theme::PALETTE_YELLOW())),
        WatchedAgentState::Done => Some(("Done", theme::ACCENT())),
        WatchedAgentState::Working => Some(("Working", theme::FG_SOFT())),
        WatchedAgentState::Idle => None,
    }
}

pub(super) fn session_status_dot(session: &WatchedSession, is_open: bool) -> Option<Color32> {
    if let Some(agent) = &session.agent {
        match agent.state {
            WatchedAgentState::NeedsYou => return Some(theme::PALETTE_YELLOW()),
            WatchedAgentState::Done => return Some(theme::ACCENT()),
            WatchedAgentState::Working => return Some(theme::PALETTE_GREEN()),
            WatchedAgentState::Idle => {}
        }
    }
    is_open.then(|| theme::alpha(theme::ACCENT(), 190))
}

fn session_spoken(machine_name: &str, session: &WatchedSession, is_open: bool) -> String {
    let mut parts = vec![format!("{machine_name} session {}", session.name)];
    if let Some(agent) = &session.agent
        && let Some(word) = agent.state.word()
    {
        parts.push(word.to_lowercase());
    }
    if is_open {
        parts.push("open".to_owned());
    }
    parts.join(", ")
}

fn session_tooltip(machine_name: &str, session: &WatchedSession, is_open: bool) -> String {
    let mut lines = vec![format!("{machine_name} \u{00B7} {}", session.name)];
    if let Some(agent) = &session.agent {
        let mut summary = agent.kind.display_name().to_owned();
        if let Some(word) = agent.state.word() {
            summary.push_str(" \u{00B7} ");
            summary.push_str(word);
        }
        lines.push(summary);
    }
    if let Some(folder) = &session.folder {
        match &session.command {
            Some(cmd) => lines.push(format!("{folder} ({cmd})")),
            None => lines.push(folder.clone()),
        }
    } else if let Some(cmd) = &session.command {
        lines.push(cmd.clone());
    }
    lines.push(if is_open {
        "Click to focus attached panel".to_owned()
    } else {
        "Click to attach tmux session".to_owned()
    });
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
    use horizon_core::PanelKind;
    use horizon_core::machine_watch::{
        MachineWatchLink, MachineWatchState, WatchRefusal, WatchedAgent, WatchedAgentState, WatchedSession,
    };

    use crate::test_egui::DiscardTextures;
    use crate::theme;

    use super::{MachineSessionAction, render_machine_session_rows, session_state_badge, session_status_dot};

    fn collect_texts(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
        match shape {
            egui::Shape::Text(text) => {
                out.push((
                    text.galley.job.text.clone(),
                    Rect::from_min_size(text.pos, text.galley.size()),
                ));
            }
            egui::Shape::Vec(shapes) => {
                for item in shapes {
                    collect_texts(item, out);
                }
            }
            _ => {}
        }
    }

    fn painted_texts(output: &egui::FullOutput) -> Vec<(String, Rect)> {
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        texts
    }

    fn sample_state() -> MachineWatchState {
        MachineWatchState {
            machine: "gpu-box".to_owned(),
            link: MachineWatchLink::Connected,
            sessions: vec![
                WatchedSession {
                    name: "build".to_owned(),
                    agent: None,
                    folder: Some("horizon".to_owned()),
                    command: Some("cargo".to_owned()),
                },
                WatchedSession {
                    name: "hz-a1b2c3d4-1".to_owned(),
                    agent: Some(WatchedAgent {
                        kind: PanelKind::Codex,
                        state: WatchedAgentState::NeedsYou,
                        label: "app".to_owned(),
                    }),
                    folder: Some("app".to_owned()),
                    command: Some("codex".to_owned()),
                },
                WatchedSession {
                    name: "train".to_owned(),
                    agent: Some(WatchedAgent {
                        kind: PanelKind::Agy,
                        state: WatchedAgentState::Done,
                        label: "ml".to_owned(),
                    }),
                    folder: Some("ml".to_owned()),
                    command: Some("agy".to_owned()),
                },
            ],
        }
    }

    #[test]
    fn maps_agent_states_and_open_status_to_expected_badges_and_dots() {
        theme::set_theme(theme::ResolvedTheme::Dark);
        let state = sample_state();

        // Plain non-agent session: no badge, subtle open dot only when open.
        assert_eq!(session_state_badge(&state.sessions[0]), None);
        assert_eq!(session_status_dot(&state.sessions[0], false), None);
        assert!(session_status_dot(&state.sessions[0], true).is_some());

        // NeedsYou -> PALETTE_YELLOW.
        assert_eq!(
            session_state_badge(&state.sessions[1]),
            Some(("Needs you", theme::PALETTE_YELLOW()))
        );
        assert_eq!(
            session_status_dot(&state.sessions[1], false),
            Some(theme::PALETTE_YELLOW())
        );

        // Done -> ACCENT.
        assert_eq!(session_state_badge(&state.sessions[2]), Some(("Done", theme::ACCENT())));
        assert_eq!(session_status_dot(&state.sessions[2], false), Some(theme::ACCENT()));

        // Working -> FG_SOFT badge + PALETTE_GREEN dot.
        let working = WatchedSession {
            name: "work".to_owned(),
            agent: Some(WatchedAgent {
                kind: PanelKind::Claude,
                state: WatchedAgentState::Working,
                label: "repo".to_owned(),
            }),
            folder: None,
            command: None,
        };
        assert_eq!(session_state_badge(&working), Some(("Working", theme::FG_SOFT())));
        assert_eq!(session_status_dot(&working, false), Some(theme::PALETTE_GREEN()));
    }

    #[test]
    fn renders_session_sub_rows_badges_and_emits_attach_action_on_click() {
        theme::set_theme(theme::ResolvedTheme::Dark);
        let ctx = egui::Context::default();
        let state = sample_state();
        let open = BTreeSet::from(["build".to_owned()]);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(210.0, 400.0));

        let input = RawInput {
            screen_rect: Some(screen),
            ..RawInput::default()
        };
        let mut action = None;
        let output = ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    action = render_machine_session_rows(ui, "gpu-box", 30.0, Some(&state), &open);
                });
            })
            .discard_textures();
        assert_eq!(action, None);

        let texts = painted_texts(&output);
        assert!(texts.iter().any(|(text, _)| text == "build"));
        assert!(texts.iter().any(|(text, _)| text == "hz-a1b2c3d4-1"));
        assert!(texts.iter().any(|(text, _)| text == "train"));
        assert!(texts.iter().any(|(text, _)| text == "Needs you"));
        assert!(texts.iter().any(|(text, _)| text == "Done"));

        let train_rect = texts.iter().find(|(text, _)| text == "train").expect("train row").1;
        let click_input = RawInput {
            screen_rect: Some(screen),
            events: vec![
                Event::PointerMoved(train_rect.center()),
                Event::PointerButton {
                    pos: train_rect.center(),
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos: train_rect.center(),
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            ..RawInput::default()
        };
        let _ = ctx
            .run_ui(click_input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    action = render_machine_session_rows(ui, "gpu-box", 30.0, Some(&state), &open);
                });
            })
            .discard_textures();

        assert_eq!(
            action,
            Some(MachineSessionAction::Attach {
                machine: "gpu-box".to_owned(),
                session: "train".to_owned(),
            })
        );
    }

    #[test]
    fn renders_quiet_status_rows_for_non_connected_watch_links() {
        theme::set_theme(theme::ResolvedTheme::Dark);
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(210.0, 200.0));
        let open = BTreeSet::new();

        for (link, expected) in [
            (MachineWatchLink::Connecting, "Checking tmux\u{2026}"),
            (MachineWatchLink::NoTmux, "tmux not installed"),
            (MachineWatchLink::NoServer, "No tmux sessions"),
            (
                MachineWatchLink::Refused(WatchRefusal::HostNotTrusted),
                "Host key not trusted",
            ),
            (MachineWatchLink::Refused(WatchRefusal::AuthFailed), "Auth failed"),
            (MachineWatchLink::Offline, "Offline"),
        ] {
            let state = MachineWatchState {
                machine: "gpu-box".to_owned(),
                link,
                sessions: Vec::new(),
            };
            let output = ctx
                .run_ui(
                    RawInput {
                        screen_rect: Some(screen),
                        ..RawInput::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            assert_eq!(
                                render_machine_session_rows(ui, "gpu-box", 30.0, Some(&state), &open),
                                None
                            );
                        });
                    },
                )
                .discard_textures();
            let texts = painted_texts(&output);
            assert!(
                texts.iter().any(|(text, _)| text == expected),
                "link {link:?} should render '{expected}', got: {:?}",
                texts.iter().map(|(t, _)| t).collect::<Vec<_>>()
            );
        }
    }
}
