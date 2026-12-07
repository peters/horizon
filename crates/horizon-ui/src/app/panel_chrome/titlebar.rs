use egui::{Align, Color32, Layout, Margin, Pos2, Rect, UiBuilder};
use horizon_core::{AgentStatus, PanelKind, SshConnectionStatus, agent_definition};

use crate::text::single_line_label_job;
use crate::theme;

use super::super::RenameEditAction;
use super::super::util::short_session_id;
use super::PanelChrome;
use super::badges::{
    HistoryMeter, paint_history_meter, paint_session_badge, paint_ssh_status_badge, panel_history_badge_rect,
};

pub(super) fn panel_title_color(focused: bool) -> Color32 {
    if focused { theme::FG() } else { theme::FG_SOFT() }
}

pub(super) fn paint_titlebar_contents(
    ui: &egui::Ui,
    painter: &egui::Painter,
    chrome: PanelChrome<'_>,
    accent: Color32,
) {
    if let Some(title) = chrome.title {
        if let Some(color) = chrome.workspace_accent {
            painter.circle_filled(
                Pos2::new(chrome.titlebar_rect.min.x + 14.0, chrome.titlebar_rect.center().y),
                if chrome.focused { 5.0 } else { 4.5 },
                theme::alpha(color, if chrome.focused { 240 } else { 180 }),
            );
        }
        let title_x = title_start_x(&chrome);
        let title_right = title_right_boundary(&chrome);
        let max_width = (title_right - title_x).max(0.0);
        paint_truncated_title(
            painter,
            title,
            title_x,
            chrome.titlebar_rect.center().y,
            max_width,
            chrome.focused,
        );
    }

    if let Some(session_id) = chrome.session_id
        && let Some(badge_rect) = session_badge_rect(&chrome)
    {
        paint_session_badge(
            painter,
            badge_rect,
            accent,
            short_session_id(session_id),
            chrome.focused,
        );
    }

    if let Some(status) = chrome.ssh_status {
        paint_ssh_status_badge(
            painter,
            chrome.titlebar_rect,
            chrome.controls_anchor(),
            chrome.scrollback_limit > 0,
            status,
            chrome.ssh_status_attempt,
        );
    }

    if chrome.scrollback_limit > 0 {
        paint_history_meter(
            ui,
            painter,
            HistoryMeter {
                panel_id: chrome.panel_id,
                titlebar_rect: chrome.titlebar_rect,
                close_rect: chrome.controls_anchor(),
                accent,
                history_size: chrome.history_size,
                scrollback_limit: chrome.scrollback_limit,
                focused: chrome.focused,
            },
        );
    }

    if chrome.agent_status == AgentStatus::Working {
        paint_working_indicator(
            ui,
            painter,
            chrome.titlebar_rect,
            badges_left_boundary(&chrome),
            chrome.kind,
            chrome.focused,
        );
    }
    paint_close_control(painter, chrome.close_rect, chrome.close_hovered);
}

fn paint_close_control(painter: &egui::Painter, close_rect: Rect, close_hovered: bool) {
    painter.circle_filled(
        close_rect.center(),
        5.0,
        if close_hovered {
            theme::BTN_CLOSE()
        } else {
            theme::alpha(theme::FG_DIM(), 140)
        },
    );
}

/// Compute the right x boundary where the title text must stop, accounting
/// for all badges (history meter, SSH status) that sit to its
/// right, the working slot, the optional view toggle, and the session badge
/// when one is shown.
fn title_right_boundary(chrome: &PanelChrome<'_>) -> f32 {
    let mut right = if chrome.agent_status == AgentStatus::Working {
        badges_left_boundary(chrome) - working_indicator_reserve()
    } else {
        badges_left_boundary(chrome)
    };
    if chrome.view_toggle_width > 0.0 {
        right = (badges_left_boundary(chrome) - working_indicator_reserve() - chrome.view_toggle_width).min(right);
    }
    match session_badge_rect(chrome) {
        Some(badge) => badge.min.x.min(right),
        None => right,
    }
}

/// Fixed-width pill showing the short session id, positioned left of the
/// (always reserved) working slot so it does not shift when the agent starts
/// working.
const SESSION_BADGE_WIDTH: f32 = 64.0;
const SESSION_BADGE_HEIGHT: f32 = 18.0;
const SESSION_BADGE_TITLE_GAP: f32 = 8.0;
/// Minimum title text space kept to the left of the badge, measured from the
/// title's start (behind the workspace accent dot when one is painted);
/// panels that cannot spare it hide the badge instead of covering the dot.
const SESSION_BADGE_MIN_TITLE_SPACE: f32 = 12.0;

/// X position where the title text begins — behind the workspace accent dot
/// when one is painted.
fn title_start_x(chrome: &PanelChrome<'_>) -> f32 {
    if chrome.workspace_accent.is_some() {
        chrome.titlebar_rect.min.x + 26.0
    } else {
        chrome.titlebar_rect.min.x + 12.0
    }
}

fn session_badge_left(chrome: &PanelChrome<'_>) -> f32 {
    badges_left_boundary(chrome)
        - working_indicator_reserve()
        - chrome.view_toggle_width
        - SESSION_BADGE_TITLE_GAP
        - SESSION_BADGE_WIDTH
}

/// Horizontal bounds `(min_left, right_edge)` available for the Conversation |
/// Terminal view toggle inside the titlebar.
pub(in crate::app) fn view_toggle_bounds(chrome: &PanelChrome<'_>) -> (f32, f32) {
    (
        title_start_x(chrome),
        badges_left_boundary(chrome) - working_indicator_reserve(),
    )
}

fn session_badge_rect(chrome: &PanelChrome<'_>) -> Option<Rect> {
    let fits = chrome.session_id.is_some()
        && session_badge_left(chrome) >= title_start_x(chrome) + SESSION_BADGE_MIN_TITLE_SPACE;
    fits.then(|| {
        let left = session_badge_left(chrome);
        let center_y = chrome.titlebar_rect.center().y;
        Rect::from_min_max(
            Pos2::new(left, center_y - SESSION_BADGE_HEIGHT * 0.5),
            Pos2::new(left + SESSION_BADGE_WIDTH, center_y + SESSION_BADGE_HEIGHT * 0.5),
        )
    })
}

/// Left edge of the titlebar's right-side badge cluster (history meter,
/// SSH status).
fn badges_left_boundary(chrome: &PanelChrome<'_>) -> f32 {
    let anchor = chrome.controls_anchor();
    let mut right = anchor.min.x - 12.0;
    if chrome.scrollback_limit > 0 {
        right = panel_history_badge_rect(chrome.titlebar_rect, anchor).min.x - 8.0;
    }
    if let Some(status) = chrome.ssh_status {
        // SSH badge sits left of the history meter; reserve extra width for attempt counts.
        right -= if matches!(status, SshConnectionStatus::Reconnecting)
            && chrome.ssh_status_attempt.is_some_and(|attempt| attempt >= 3)
        {
            108.0
        } else {
            90.0
        };
    }
    right
}

/// Three-dot "working" indicator mirroring the agent TUI's own busy
/// spinner, pulsing left-to-right while the agent executes.
const WORKING_DOT_RADIUS: f32 = 2.0;
const WORKING_DOT_SPACING: f32 = 6.0;
const WORKING_BADGE_GAP: f32 = 6.0;
const WORKING_TITLE_GAP: f32 = 8.0;
const WORKING_PULSE_HZ: f32 = 1.0;

const fn working_indicator_width() -> f32 {
    WORKING_DOT_RADIUS * 6.0 + WORKING_DOT_SPACING * 2.0
}

const fn working_indicator_reserve() -> f32 {
    working_indicator_width() + WORKING_BADGE_GAP + WORKING_TITLE_GAP
}

fn working_indicator_base_color(kind: PanelKind, focused: bool) -> Color32 {
    let base = match agent_definition(kind) {
        Some(definition) => {
            let [r, g, b] = definition.accent_rgb;
            Color32::from_rgb(r, g, b)
        }
        None => theme::ACCENT(),
    };
    let base = match theme::current_theme() {
        theme::ResolvedTheme::Dark => base,
        theme::ResolvedTheme::Light => theme::ensure_terminal_text_contrast(base, theme::PANEL_BG_ALT()),
    };
    theme::alpha(base, if focused { 235 } else { 175 })
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "time-to-f32 and wave-scaled alpha both stay within representable range"
)]
#[profiling::function]
fn paint_working_indicator(
    ui: &egui::Ui,
    painter: &egui::Painter,
    titlebar_rect: Rect,
    badges_left: f32,
    kind: PanelKind,
    focused: bool,
) {
    let time = ui.input(|input| input.time as f32);
    let base = working_indicator_base_color(kind, focused);
    let base_alpha = f32::from(base.a());
    let left = badges_left - WORKING_BADGE_GAP - working_indicator_width();
    let step = WORKING_DOT_RADIUS * 2.0 + WORKING_DOT_SPACING;
    let center_y = titlebar_rect.center().y;

    for dot in [0.0_f32, 1.0, 2.0] {
        // A wave travelling left to right, like the agent's typing dots.
        let phase = time * WORKING_PULSE_HZ - dot / 3.0;
        let wave = (0.5 + 0.5 * (phase * std::f32::consts::TAU).sin()).clamp(0.0, 1.0);
        let alpha = (base_alpha * (0.30 + 0.70 * wave)) as u8;
        let x = left + WORKING_DOT_RADIUS + dot * step;
        painter.circle_filled(Pos2::new(x, center_y), WORKING_DOT_RADIUS, theme::alpha(base, alpha));
    }
}

#[profiling::function]
fn paint_truncated_title(painter: &egui::Painter, title: &str, x: f32, center_y: f32, max_width: f32, focused: bool) {
    let font = egui::FontId::proportional(13.0);
    let job = single_line_label_job(title, &font, panel_title_color(focused), max_width);
    let galley = painter.layout_job(job);
    let text_height = galley.size().y;
    painter.galley(Pos2::new(x, center_y - text_height * 0.5), galley, Color32::TRANSPARENT);
}

pub(in crate::app) fn panel_title_content_rect(chrome: &PanelChrome<'_>) -> Rect {
    let titlebar = chrome.titlebar_rect;
    let left = title_start_x(chrome);
    // Same right-side boundary as the painted title: the badge cluster (history
    // meter, SSH) narrowed to the session badge's left edge
    // when the badge is painted.
    let mut right = badges_left_boundary(chrome);
    if chrome.view_toggle_width > 0.0 {
        right = (badges_left_boundary(chrome) - working_indicator_reserve() - chrome.view_toggle_width).min(right);
    }
    if let Some(badge) = session_badge_rect(chrome) {
        right = badge.min.x;
    }
    let right = right.max(left + 1.0);

    Rect::from_min_max(
        Pos2::new(left, titlebar.min.y + 2.0),
        Pos2::new(right, titlebar.max.y - 2.0),
    )
}

pub(in crate::app) fn show_inline_rename_editor(
    ui: &mut egui::Ui,
    rect: Rect,
    buffer: &mut String,
    font: egui::FontId,
) -> RenameEditAction {
    let mut ui = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let edit = egui::TextEdit::singleline(buffer)
        .font(font)
        .text_color(theme::FG())
        .frame(egui::Frame::NONE)
        .desired_width(rect.width())
        .margin(Margin::ZERO);
    let response = ui.add(edit);
    if !response.has_focus() {
        response.request_focus();
    }

    let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
    let lost_focus = response.lost_focus();

    if escape {
        RenameEditAction::Cancel
    } else if enter || lost_focus {
        RenameEditAction::Commit
    } else {
        RenameEditAction::None
    }
}

#[cfg(test)]
mod tests {
    use egui::{Pos2, Rect};

    use super::super::tests::{approx_eq, test_chrome};
    use super::{
        AgentStatus, PanelChrome, SESSION_BADGE_MIN_TITLE_SPACE, SESSION_BADGE_TITLE_GAP, SESSION_BADGE_WIDTH,
        WORKING_BADGE_GAP, badges_left_boundary, panel_title_content_rect, session_badge_rect, title_right_boundary,
        working_indicator_reserve, working_indicator_width,
    };

    fn test_chrome_with_session(agent_status: AgentStatus, session_id: Option<&'static str>) -> PanelChrome<'static> {
        let mut chrome = test_chrome(agent_status);
        chrome.session_id = session_id;
        chrome
    }

    /// Panel at a given titlebar width with the session badge — 320 px is the
    /// supported minimum panel width.
    fn chrome_at_width_with_session(agent_status: AgentStatus, titlebar_width: f32) -> PanelChrome<'static> {
        let mut chrome = test_chrome_with_session(agent_status, Some("session-42"));
        let right = 10.0 + titlebar_width;
        chrome.panel_rect = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(right, 400.0));
        chrome.titlebar_rect = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(right, 54.0));
        chrome.close_rect = Rect::from_center_size(Pos2::new(right - 18.0, 37.0), egui::Vec2::splat(16.0));
        chrome
    }

    #[test]
    fn working_indicator_reserves_titlebar_space() {
        let idle = test_chrome(AgentStatus::Idle);
        let working = test_chrome(AgentStatus::Working);

        assert!(approx_eq(title_right_boundary(&idle), badges_left_boundary(&idle)));
        assert!(approx_eq(
            title_right_boundary(&working),
            badges_left_boundary(&working) - working_indicator_reserve()
        ));
        assert!(title_right_boundary(&working) < title_right_boundary(&idle));
    }

    #[test]
    fn session_badge_reserves_titlebar_space_left_of_working_slot() {
        let plain = test_chrome(AgentStatus::Idle);
        let idle = test_chrome_with_session(AgentStatus::Idle, Some("session-42"));
        let working = test_chrome_with_session(AgentStatus::Working, Some("session-42"));

        let expected =
            badges_left_boundary(&idle) - working_indicator_reserve() - SESSION_BADGE_TITLE_GAP - SESSION_BADGE_WIDTH;
        assert!(approx_eq(title_right_boundary(&idle), expected));
        assert!(approx_eq(title_right_boundary(&working), expected));
        assert!(title_right_boundary(&idle) < title_right_boundary(&plain));
    }

    #[test]
    fn session_badge_rect_sits_left_of_working_slot_and_stays_stable() {
        let idle = test_chrome_with_session(AgentStatus::Idle, Some("session-42"));
        let working = test_chrome_with_session(AgentStatus::Working, Some("session-42"));
        let Some(idle_badge) = session_badge_rect(&idle) else {
            panic!("expected session badge rect");
        };
        let Some(working_badge) = session_badge_rect(&working) else {
            panic!("expected session badge rect while working");
        };

        assert!(
            idle_badge == working_badge,
            "badge must not shift while the agent works"
        );
        let badges_left = badges_left_boundary(&idle);
        let working_left = badges_left - WORKING_BADGE_GAP - working_indicator_width();
        assert!(
            idle_badge.max.x < working_left,
            "badge must sit left of the working slot"
        );
        assert!(approx_eq(idle_badge.width(), SESSION_BADGE_WIDTH));
        assert!(idle.titlebar_rect.contains(idle_badge.center()));
        assert!(session_badge_rect(&test_chrome(AgentStatus::Idle)).is_none());
    }

    /// Below the supported 320 px minimum, where the badge no longer leaves room for a title.
    const NARROW_TITLEBAR_WIDTH: f32 = 240.0;

    #[test]
    fn session_badge_hides_when_titlebar_is_too_narrow() {
        let idle = chrome_at_width_with_session(AgentStatus::Idle, NARROW_TITLEBAR_WIDTH);
        let working = chrome_at_width_with_session(AgentStatus::Working, NARROW_TITLEBAR_WIDTH);

        assert!(session_badge_rect(&idle).is_none());
        // Without the badge, the title falls back to the working-slot math.
        assert!(approx_eq(title_right_boundary(&idle), badges_left_boundary(&idle)));
        assert!(approx_eq(
            title_right_boundary(&working),
            badges_left_boundary(&working) - working_indicator_reserve()
        ));
    }

    #[test]
    fn session_badge_shows_on_wide_and_minimum_width_titlebars() {
        let wide = test_chrome_with_session(AgentStatus::Idle, Some("session-42"));
        let Some(wide_badge) = session_badge_rect(&wide) else {
            panic!("expected badge on wide titlebar");
        };

        assert!(wide_badge.min.x >= wide.titlebar_rect.min.x + SESSION_BADGE_MIN_TITLE_SPACE);
        assert!(session_badge_rect(&chrome_at_width_with_session(AgentStatus::Idle, 320.0)).is_some());
    }

    #[test]
    fn session_badge_protects_the_accent_dot_at_intermediate_widths() {
        let chrome = chrome_at_width_with_session(AgentStatus::Idle, 372.0);
        let rect = session_badge_rect(&chrome).expect("badge fits at 372 px");
        assert!(rect.min.x >= chrome.titlebar_rect.min.x + 26.0 + SESSION_BADGE_MIN_TITLE_SPACE);
    }

    #[test]
    fn rename_editor_stops_at_painted_badge_or_full_width_when_hidden() {
        // Wide titlebar: the badge fits and the editor stops at its left edge.
        let wide = test_chrome_with_session(AgentStatus::Idle, Some("session-42"));
        let badge = session_badge_rect(&wide).expect("badge on wide titlebar");
        let editor_wide = panel_title_content_rect(&wide);
        assert!(approx_eq(editor_wide.right(), badge.min.x));

        // Without a session at all the editor always keeps the full width.
        let plain = test_chrome(AgentStatus::Idle);
        let editor_plain = panel_title_content_rect(&plain);
        assert!(approx_eq(editor_plain.right(), badges_left_boundary(&plain)));
    }

    #[test]
    fn working_indicator_reserve_covers_three_dots_and_gaps() {
        // Three dots of radius 2 (width 4) plus two 6px gaps, plus the
        // badge gap (6) and the title gap (8).
        assert!(approx_eq(
            working_indicator_reserve(),
            4.0 * 3.0 + 6.0 * 2.0 + 6.0 + 8.0
        ));
        assert!(working_indicator_reserve() > 0.0);
    }
}
