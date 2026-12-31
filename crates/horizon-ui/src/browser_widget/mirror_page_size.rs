//! Page size of a mirrored browser panel: the section of the view menu, the
//! line under the toolbar, and the request to the home (`SYNC-96`).
//!
//! `horizon_core::sync::MirrorPageSizeState` decides when this device asks the
//! home for a size. This module gives it the facts of each frame, sends the
//! request through the panel, and draws its state.

use std::time::Instant;

use egui::{RichText, Role, Stroke, Ui, WidgetInfo, vec2};
use horizon_core::browser::{BrowserCommand, BrowserPanelState};
use horizon_core::sync::{
    MirrorPageSize, MirrorPageSizeState, MirrorPageSizeStatus, PageSize, PageSizeInputs, SyncDeviceRole,
};

use super::mirror_menu::{CHOICE_GAP, caption, choice_button, choice_width, hint};
use crate::theme;

const NOT_PUBLISHED: &str = "The home did not publish a page size for this panel.";
const READ_ONLY: &str = "This device has read-only access, so it cannot change the page size.";
/// A focus of the panel this long after a click in the window is a focus that
/// the person gave.
const FOCUS_CLICK_SECONDS: f32 = 1.0;
const SCOPE_HINT: &str = "The page has one size for all devices. The device in use sets it.";
const UNREPORTED: &str = "This home does not report its page size. Update Horizon on the home to see the size here.";

/// Page size state of one mirrored browser panel on this device.
#[derive(Default)]
pub(crate) struct MirrorPageView {
    state: MirrorPageSizeState,
    /// The facts of the last frame. The toolbar is drawn before the body, so
    /// the menu and the line show the state of the frame before.
    inputs: Option<PageSizeInputs>,
    /// Whether the home of this mirrored panel is currently unreachable.
    offline: bool,
    /// Whether the panel and its window had focus in the last frame.
    focused: bool,
    /// The height that the takeover line under the toolbar took in this frame.
    /// The body gets it back when the line goes away, so the fit size includes it.
    line_height: f32,
    /// The height that the engine notice line under the toolbar took in this
    /// frame. Added to the fit size in the same way as `line_height`.
    notice_line_height: f32,
    /// The height that the offline connection line under the toolbar took in
    /// this frame. Added to the fit size in the same way as `line_height`.
    offline_line_height: f32,
    /// The words of the line and the state that they describe.
    line_text: Option<(MirrorPageSizeStatus, String)>,
}

impl MirrorPageView {
    pub(super) fn set_notice_line_height(&mut self, height: f32) {
        self.notice_line_height = height;
    }

    pub(super) fn set_offline_line_height(&mut self, height: f32) {
        self.offline_line_height = height;
    }

    pub(super) fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    fn extra_line_height(&self) -> f32 {
        self.line_height + self.notice_line_height + self.offline_line_height
    }

    fn status(&self) -> Option<MirrorPageSizeStatus> {
        self.inputs.map(|inputs| self.state.status(inputs))
    }

    fn offers_takeover(&self) -> bool {
        self.inputs.is_some_and(|inputs| self.state.offers_takeover(inputs))
    }

    #[cfg(test)]
    pub(crate) fn choice(&self) -> MirrorPageSize {
        self.state.choice()
    }
}

/// What the person did with the panel in this frame.
#[derive(Clone, Copy)]
struct PanelUse {
    /// The panel and its window have focus.
    focused: bool,
    /// The person clicked in the page.
    clicked: bool,
    /// The person clicked in the window a moment ago, so a new focus of the
    /// panel is theirs and not a focus that a start or a reconnect restored.
    recent_click: bool,
    interactive: bool,
}

/// Drive the page size of `panel` from the body that this frame drew.
pub(super) fn drive_panel(
    ui: &Ui,
    panel: &horizon_core::Panel,
    state: &mut super::BrowserUiState,
    body: &super::render::BodyOutput,
    focused: bool,
    interactive: bool,
) {
    let Some(browser) = panel.browser() else {
        return;
    };
    let panel_use = PanelUse {
        focused,
        clicked: body.body_clicked,
        recent_click: ui.input(|input| input.pointer.time_since_last_click() <= FOCUS_CLICK_SECONDS),
        interactive,
    };
    drive(ui, browser, &mut state.mirror.page, body.viewport_size, panel_use);
}

/// Give the decision the facts of this frame and send the request that it
/// returns. Does nothing for a panel that is not a mirror.
fn drive(
    ui: &Ui,
    browser: &BrowserPanelState,
    view: &mut MirrorPageView,
    body_size: Option<PageSize>,
    panel_use: PanelUse,
) {
    let Some(home) = browser.sync_mirror_home_page_size() else {
        return;
    };
    let online = browser.is_sync_mirror_online();
    view.offline = !online;
    view.state.note_home_online(online);
    if !online {
        view.focused = panel_use.focused;
        return;
    }
    let inputs = PageSizeInputs {
        panel: body_size
            .map(|(width, height)| (width, height.saturating_add(rounded_height(view.extra_line_height())))),
        home,
        can_resize: browser.sync_mirror_role() == Some(SyncDeviceRole::Full),
    };
    let focus_gained = panel_use.focused && !view.focused && panel_use.recent_click;
    view.focused = panel_use.focused;
    if panel_use.interactive && (focus_gained || panel_use.clicked) {
        view.state.engage();
    }
    let offered = view.offers_takeover();
    let step = view.state.drive(inputs, Instant::now());
    if let Some((width, height)) = step.request
        && !browser.try_send(BrowserCommand::SetViewport { width, height })
    {
        view.state.request_failed();
    }
    view.inputs = Some(inputs);
    if let Some(recheck) = step.recheck {
        ui.ctx().request_repaint_after(recheck);
    }
    if offered != view.offers_takeover() {
        // The toolbar of this frame showed the state from before the change.
        ui.ctx().request_repaint();
    }
}

// The height of one line of text is small, finite and not negative.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn rounded_height(height: f32) -> u32 {
    height.max(0.0).round() as u32
}

/// Draw the page size section of the view menu. Returns whether a choice was clicked.
pub(super) fn rows(ui: &mut Ui, view: &mut MirrorPageView) -> bool {
    caption(ui, "PAGE SIZE");
    let Some(status) = view.status() else {
        hint(ui, NOT_PUBLISHED);
        return false;
    };
    match status {
        MirrorPageSizeStatus::NotPublished => {
            hint(ui, NOT_PUBLISHED);
            return false;
        }
        MirrorPageSizeStatus::Fixed { home } => {
            hint(ui, &fixed_text(home));
            return false;
        }
        _ => {}
    }
    let in_effect = status.choice_in_effect();
    let can_choose = status.can_choose() && !view.offline;
    let mut clicked = false;
    let width = choice_width(ui, MirrorPageSize::ALL.len());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = CHOICE_GAP;
        for choice in MirrorPageSize::ALL {
            let selected = in_effect && choice == view.state.choice();
            if choice_button(ui, choice.label(), width, selected, can_choose) && !selected {
                view.state.choose(choice);
                clicked = true;
            }
        }
    });
    match status {
        MirrorPageSizeStatus::Waiting { target } => {
            ui.label(
                RichText::new(format!("Asking the home for {} \u{d7} {}\u{2026}", target.0, target.1))
                    .size(11.0)
                    .color(theme::PALETTE_YELLOW()),
            );
        }
        MirrorPageSizeStatus::ReadOnly { home } => {
            if let Some((width, height)) = home {
                hint(ui, &format!("The page is {width} \u{d7} {height}."));
            }
            hint(ui, READ_ONLY);
            return false;
        }
        MirrorPageSizeStatus::Unreported { .. } => hint(ui, UNREPORTED),
        _ => {
            if let Some(text) = status.elsewhere_text() {
                ui.add(egui::Label::new(RichText::new(text).size(11.0).color(theme::FG())).wrap());
            }
        }
    }
    hint(ui, view.state.choice().hint());
    hint(ui, SCOPE_HINT);
    clicked
}

fn fixed_text(home: Option<PageSize>) -> String {
    let reason = "A device session and a size that an agent set do not follow this panel.";
    match home {
        Some((width, height)) => format!("The home keeps this page at {width} \u{d7} {height}. {reason}"),
        None => format!("The home keeps the size of this page. {reason}"),
    }
}

/// Draw the line under the toolbar that names a size from another device and
/// offers the size of this device. Returns whether its button was clicked.
pub(super) fn takeover_line(ui: &mut Ui, view: &mut MirrorPageView, interactive: bool) -> bool {
    let status = view.status().filter(|_| view.offers_takeover());
    let Some(status) = status else {
        view.line_height = 0.0;
        view.line_text = None;
        return false;
    };
    if view.line_text.as_ref().is_none_or(|(shown, _)| *shown != status) {
        view.line_text = status.elsewhere_text().map(|text| (status, text));
    }
    let Some((_, text)) = view.line_text.as_ref() else {
        view.line_height = 0.0;
        return false;
    };
    let label = view.state.choice().takeover_label();
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(RichText::new(text).size(10.5).color(theme::FG_SOFT()));
        let button = ui.add_enabled(
            interactive,
            egui::Button::new(RichText::new(label).size(10.5).color(theme::FG()))
                .min_size(vec2(0.0, 18.0))
                .fill(theme::PANEL_BG_ALT())
                .corner_radius(6)
                .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE())),
        );
        let enabled = button.enabled();
        button.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
        button
            .on_hover_text_at_pointer("Ask the home to give the page the size of this device")
            .clicked()
    });
    view.line_height = row.response.rect.height() + ui.spacing().item_spacing.y;
    if row.inner {
        view.state.engage();
        ui.ctx().request_repaint();
    }
    row.inner
}

#[cfg(test)]
mod tests;
