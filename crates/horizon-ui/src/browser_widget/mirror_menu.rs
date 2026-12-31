//! View menu of a mirrored browser panel: the browser engine on the home, the
//! page size, and the picture quality of the mirror on this device.
//!
//! The menu only collects choices. The app sends an engine choice to the home
//! as a board action and reads the picture quality when it builds the browser
//! watch targets, so this module does no Sync I/O. The page size section is in
//! [`super::mirror_page_size`].

use std::time::{Duration, Instant};

use egui::{Align, Layout, Popup, PopupCloseBehavior, PopupKind, RichText, Role, Stroke, Ui, WidgetInfo, vec2};
use horizon_core::browser::{BackendKind, BrowserPanelState, MirrorEngineOffer};
use horizon_core::sync::{AwayBrowserPicture, MirrorPictureQuality, SyncDeviceRole, SyncInputOutcome};

use crate::theme;

const MENU_WIDTH: f32 = 300.0;
const MENU_PADDING: i8 = 6;
const CHOICE_HEIGHT: f32 = 28.0;
pub(super) const CHOICE_GAP: f32 = 6.0;
/// After the home confirmed a switch, the menu waits this long for the panel
/// meta that names the new engine before it shows the published engine again.
const CONFIRMED_SWITCH_GRACE: Duration = Duration::from_secs(15);
/// A switch without an outcome after this time is shown as failed. The time is
/// longer than the life of a board action in the outbox, so an outcome that
/// comes later is not possible.
const UNANSWERED_SWITCH_LIMIT: Duration = Duration::from_secs(45);
/// After the home publishes the target engine, the menu watches this long for
/// the home to put the panel back on its previous engine. This must be longer
/// than the time in which a home gives up on an engine start (driver start
/// timeout plus teardown of the old engine).
const ROLLBACK_WATCH: Duration = Duration::from_secs(40);
/// How long a taken-back or unchanged engine notice stays visible before it
/// goes away by itself.
const TAKEN_BACK_NOTICE_TIME: Duration = Duration::from_secs(60);
const NO_ANSWER: &str = "the home did not answer in time";

const ENGINE_SWITCH_HINT: &str =
    "A switch reopens this page in the other browser on the home. Sign-ins and form text do not move with it.";
const ENGINE_SINGLE_HINT: &str = "The home has only this browser engine.";
const ENGINE_NOT_PUBLISHED: &str = "This home does not offer an engine choice for this panel.";
const ENGINE_BROWSER_HOST: &str = "This page runs on a browser host. That host sets its engine.";
const ENGINE_READ_ONLY: &str = "This device has read-only access, so it cannot change the engine.";
const ENGINE_OFFLINE: &str = "Connection to the home is lost, so the engine cannot be changed now.";
const QUALITY_SCOPE_HINT: &str = "For this panel on this device. A lower quality starts when the page changes next.";

struct EngineSwitch {
    previous: BackendKind,
    target: BackendKind,
    input_seq: u64,
    sent_at: Instant,
    confirmed_at: Option<Instant>,
    reached_at: Option<Instant>,
}

struct EngineMessage {
    text: String,
    /// When set, the message is a taken-back or unchanged notice that also
    /// appears under the panel toolbar and goes away by itself at this instant.
    expires_at: Option<Instant>,
}

/// View choices of one mirrored browser panel. They last as long as the panel
/// is open on this device.
#[derive(Default)]
pub(crate) struct MirrorViewState {
    quality: MirrorPictureQuality,
    engine_request: Option<BackendKind>,
    engine_switch: Option<EngineSwitch>,
    engine_message: Option<EngineMessage>,
    pub(super) page: super::mirror_page_size::MirrorPageView,
}

impl MirrorViewState {
    pub(crate) fn picture_quality(&self) -> MirrorPictureQuality {
        self.quality
    }

    pub(crate) fn set_picture_quality(&mut self, quality: MirrorPictureQuality) {
        self.quality = quality;
    }

    /// Record the engine that the user chose. The app sends it on its next Sync poll.
    pub(crate) fn request_engine(&mut self, engine: BackendKind) {
        self.engine_message = None;
        if self
            .engine_switch
            .as_ref()
            .is_some_and(|switch| switch.reached_at.is_some())
        {
            self.engine_switch = None;
        }
        self.engine_request = Some(engine);
    }

    /// Why the last engine choice did not become the engine of the panel.
    pub(crate) fn engine_error(&self) -> Option<&str> {
        self.engine_message.as_ref().map(|message| message.text.as_str())
    }

    /// Notice shown under the toolbar when the home rolled back or did not
    /// change the engine. Other engine errors stay in the menu only.
    pub(crate) fn taken_back_notice(&self) -> Option<&str> {
        self.engine_message
            .as_ref()
            .filter(|message| message.expires_at.is_some())
            .map(|message| message.text.as_str())
    }

    /// Whether the app has an engine choice to send or an answer to wait for.
    pub(crate) fn has_engine_work(&self) -> bool {
        self.engine_request.is_some() || self.unsettled_engine_seq().is_some()
    }

    /// The engine that the user chose and that the app did not send yet.
    pub(crate) fn take_engine_request(&mut self) -> Option<BackendKind> {
        self.engine_request.take()
    }

    pub(crate) fn engine_request_sent(
        &mut self,
        previous: BackendKind,
        target: BackendKind,
        input_seq: u64,
        now: Instant,
    ) {
        self.engine_message = None;
        self.engine_switch = Some(EngineSwitch {
            previous,
            target,
            input_seq,
            sent_at: now,
            confirmed_at: None,
            reached_at: None,
        });
    }

    /// Show why `target` did not become the engine and end the wait for it.
    pub(crate) fn engine_request_failed(&mut self, target: BackendKind, why: &str) {
        self.engine_switch = None;
        self.engine_message = Some(EngineMessage {
            text: format!("No switch to {}: {why}", target.display_name()),
            expires_at: None,
        });
    }

    /// The sequence number of the engine switch that waits for its outcome.
    pub(crate) fn unsettled_engine_seq(&self) -> Option<u64> {
        self.engine_switch
            .as_ref()
            .filter(|switch| switch.confirmed_at.is_none() && switch.reached_at.is_none())
            .map(|switch| switch.input_seq)
    }

    /// Record the outcome that the home or the hub gave for the pending switch.
    /// Once the home has published the target engine, later outcomes are ignored.
    pub(crate) fn settle_engine_switch(&mut self, outcome: SyncInputOutcome, detail: &str, now: Instant) {
        let Some(switch) = self.engine_switch.as_mut() else {
            return;
        };
        if switch.reached_at.is_some() {
            return;
        }
        if outcome == SyncInputOutcome::Delivered {
            switch.confirmed_at = Some(now);
            return;
        }
        let target = switch.target;
        let detail = detail.trim();
        let why = if detail.is_empty() {
            match outcome {
                SyncInputOutcome::Expired => NO_ANSWER,
                SyncInputOutcome::RoleDenied => "this device has read-only access",
                SyncInputOutcome::TargetMissing => "the panel is closed on the home",
                _ => "the home refused it",
            }
        } else {
            detail
        };
        self.engine_request_failed(target, why);
    }

    /// Advance the active engine switch, rollback watch, and timed notice
    /// against `current` and `now`. Returns the shortest time until the next
    /// needed check.
    pub(crate) fn advance_engine_state(&mut self, current: Option<BackendKind>, now: Instant) -> Option<Duration> {
        if let Some(expires_at) = self.engine_message.as_ref().and_then(|message| message.expires_at)
            && now >= expires_at
        {
            self.engine_message = None;
        }
        let switch_recheck = self.advance_switch(current, now);
        let notice_recheck = self
            .engine_message
            .as_ref()
            .and_then(|message| message.expires_at)
            .map(|expires_at| expires_at.saturating_duration_since(now));
        match (switch_recheck, notice_recheck) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    fn advance_switch(&mut self, current: Option<BackendKind>, now: Instant) -> Option<Duration> {
        let switch = self.engine_switch.as_mut()?;
        if let Some(reached_at) = switch.reached_at {
            let watched = now.saturating_duration_since(reached_at);
            if watched >= ROLLBACK_WATCH {
                self.engine_switch = None;
                return None;
            }
            if current == Some(switch.target) {
                return Some(ROLLBACK_WATCH.saturating_sub(watched));
            }
            let (previous, target) = (switch.previous, switch.target);
            self.engine_switch = None;
            if current == Some(previous) {
                self.set_taken_back_notice(
                    format!(
                        "{} could not start on the home. This page is on {} again.",
                        target.display_name(),
                        previous.display_name()
                    ),
                    now,
                );
            }
            return None;
        }
        if current == Some(switch.target) {
            switch.reached_at = Some(now);
            return Some(ROLLBACK_WATCH);
        }
        let (since, limit) = match switch.confirmed_at {
            Some(confirmed_at) => (confirmed_at, CONFIRMED_SWITCH_GRACE),
            None => (switch.sent_at, UNANSWERED_SWITCH_LIMIT),
        };
        let waited = now.saturating_duration_since(since);
        if waited < limit {
            return Some(limit.saturating_sub(waited));
        }
        let (previous, target, confirmed) = (switch.previous, switch.target, switch.confirmed_at.is_some());
        if confirmed {
            self.engine_switch = None;
            if current == Some(previous) {
                self.set_taken_back_notice(
                    format!(
                        "The home did not change to {}. This page is on {}.",
                        target.display_name(),
                        previous.display_name()
                    ),
                    now,
                );
            }
        } else {
            self.engine_request_failed(target, NO_ANSWER);
        }
        None
    }

    fn set_taken_back_notice(&mut self, text: String, now: Instant) {
        self.engine_message = Some(EngineMessage {
            text,
            expires_at: Some(now + TAKEN_BACK_NOTICE_TIME),
        });
    }

    /// The engine that a sent choice waits for.
    pub(crate) fn switching_to(&self) -> Option<BackendKind> {
        self.engine_switch
            .as_ref()
            .filter(|switch| switch.reached_at.is_none())
            .map(|switch| switch.target)
    }
}

/// What the engine section shows, from the access of this device and the offer of the home.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EngineSection {
    Note(&'static str),
    Choice {
        current: BackendKind,
        offer: MirrorEngineOffer,
        can_switch: bool,
    },
}

fn engine_section(offer: MirrorEngineOffer, role: Option<SyncDeviceRole>) -> EngineSection {
    match offer {
        MirrorEngineOffer::NotPublished => EngineSection::Note(ENGINE_NOT_PUBLISHED),
        MirrorEngineOffer::FixedByBrowserHost => EngineSection::Note(ENGINE_BROWSER_HOST),
        MirrorEngineOffer::Engines { current, .. } => EngineSection::Choice {
            current,
            offer,
            can_switch: role == Some(SyncDeviceRole::Full),
        },
    }
}

/// The words on the toolbar button: the current engine, when the home published
/// it, and the picture quality.
fn button_text(view: &MirrorViewState, offer: MirrorEngineOffer) -> String {
    let quality = view.quality.label();
    if let Some(target) = view.switching_to() {
        return format!("Switching to {}\u{2026}  \u{25be}", target.display_name());
    }
    match offer.current() {
        Some(engine) => format!("{} \u{b7} {quality}  \u{25be}", engine.display_name()),
        None => format!("{quality}  \u{25be}"),
    }
}

/// Draw the toolbar button and, while it is open, its menu. Returns whether
/// the button or a choice was clicked.
pub(super) fn show(
    ui: &mut Ui,
    panel_id: horizon_core::PanelId,
    browser: &BrowserPanelState,
    view: &mut MirrorViewState,
    interactive: bool,
) -> bool {
    let Some(offer) = browser.sync_mirror_engine_offer() else {
        return false;
    };
    if let Some(recheck) = view.advance_engine_state(offer.current(), Instant::now()) {
        ui.ctx().request_repaint_after(recheck);
    }
    let button = ui.add_enabled(
        interactive,
        egui::Button::new(
            RichText::new(button_text(view, offer))
                .size(11.5)
                .color(theme::FG_SOFT()),
        )
        .min_size(vec2(0.0, 22.0))
        .fill(theme::PANEL_BG_ALT())
        .corner_radius(6)
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE())),
    );
    let enabled = button.enabled();
    button.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, "Browser engine, page size and picture quality"));
    let button =
        button.on_hover_text_at_pointer("Browser engine and page size on the home, and picture quality of this mirror");
    let mut clicked = button.clicked();
    let online = browser.is_sync_mirror_online();
    view.page.set_offline(!online);
    let section = if online {
        engine_section(offer, browser.sync_mirror_role())
    } else {
        EngineSection::Note(ENGINE_OFFLINE)
    };
    // The workspace toolbar is an area of the tooltip order. A menu of the
    // default order opens below it, and the toolbar then hides its rows.
    Popup::menu(&button)
        .kind(PopupKind::Tooltip)
        .id(menu_id(panel_id))
        .width(MENU_WIDTH)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(MENU_WIDTH);
            // A menu justifies its rows, which stretches the words of a wrapped hint.
            egui::Frame::NONE.inner_margin(MENU_PADDING).show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    clicked |= engine_rows(ui, view, section);
                    section_gap(ui);
                    clicked |= super::mirror_page_size::rows(ui, &mut view.page);
                    section_gap(ui);
                    clicked |= quality_rows(ui, view, browser.sync_mirror_picture());
                });
            });
        });
    if clicked {
        // The app reads a new choice on its next Sync poll, which is the next frame.
        ui.ctx().request_repaint();
    }
    clicked
}

/// Draw the taken-back or unchanged engine notice as one line under the
/// toolbar when present, and record its height for page-size fitting.
pub(super) fn engine_notice_line(ui: &mut Ui, view: &mut MirrorViewState) {
    let Some(notice) = view.taken_back_notice() else {
        view.page.set_notice_line_height(0.0);
        return;
    };
    let response = ui.add(
        egui::Label::new(RichText::new(notice).size(10.5).color(theme::PALETTE_RED()))
            .wrap()
            .sense(egui::Sense::hover()),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, notice));
    view.page
        .set_notice_line_height(response.rect.height() + ui.spacing().item_spacing.y);
}

fn menu_id(panel_id: horizon_core::PanelId) -> egui::Id {
    egui::Id::unique(("browser-mirror-menu", panel_id))
}

fn engine_rows(ui: &mut Ui, view: &mut MirrorViewState, section: EngineSection) -> bool {
    caption(ui, "BROWSER ENGINE");
    let (current, offer, can_switch) = match section {
        EngineSection::Note(note) => {
            hint(ui, note);
            return false;
        }
        EngineSection::Choice {
            current,
            offer,
            can_switch,
        } => (current, offer, can_switch),
    };
    let switching_to = view.switching_to();
    let mut clicked = false;
    let shown = |engine: &BackendKind| *engine == current || offer.lists(*engine);
    let listed = MirrorEngineOffer::SWITCHABLE
        .iter()
        .filter(|engine| shown(engine))
        .count();
    let width = choice_width(ui, listed);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = CHOICE_GAP;
        for engine in MirrorEngineOffer::SWITCHABLE {
            if !shown(&engine) {
                continue;
            }
            let selected = engine == current;
            let enabled = can_switch && switching_to.is_none();
            if choice_button(ui, engine.display_name(), width, selected, enabled) && !selected {
                view.request_engine(engine);
                clicked = true;
            }
        }
    });
    if let Some(target) = switching_to {
        ui.label(
            RichText::new(format!("Switching to {}\u{2026}", target.display_name()))
                .size(11.0)
                .color(theme::PALETTE_YELLOW()),
        );
    }
    if let Some(error) = view.engine_error() {
        ui.add(egui::Label::new(RichText::new(error).size(11.0).color(theme::PALETTE_RED())).wrap());
    }
    hint(
        ui,
        if !can_switch {
            ENGINE_READ_ONLY
        } else if offer.has_alternative() {
            ENGINE_SWITCH_HINT
        } else {
            ENGINE_SINGLE_HINT
        },
    );
    clicked
}

fn quality_rows(ui: &mut Ui, view: &mut MirrorViewState, picture: Option<AwayBrowserPicture>) -> bool {
    caption(ui, "PICTURE QUALITY");
    let mut clicked = false;
    let width = choice_width(ui, MirrorPictureQuality::ALL.len());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = CHOICE_GAP;
        for preset in MirrorPictureQuality::ALL {
            let selected = preset == view.quality;
            if choice_button(ui, preset.label(), width, selected, true) && !selected {
                view.set_picture_quality(preset);
                clicked = true;
            }
        }
    });
    if let Some(picture) = picture {
        picture_format_rows(ui, picture);
    }
    hint(ui, view.quality.hint());
    hint(ui, QUALITY_SCOPE_HINT);
    clicked
}

fn picture_format_rows(ui: &mut Ui, picture: AwayBrowserPicture) {
    let format_line = format!("Format: {}", picture.format().label());
    ui.add(egui::Label::new(RichText::new(format_line).size(11.0).color(theme::FG())).wrap());
    if let Some(reason) = picture.jpeg_reason() {
        let reason_line = format!("{}.", reason.description());
        hint(ui, &reason_line);
    }
}

fn section_gap(ui: &mut Ui) {
    ui.add_space(2.0);
    ui.separator();
    ui.add_space(2.0);
}

pub(super) fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(10.5).strong().color(theme::FG_DIM()));
}

pub(super) fn hint(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(11.0).color(theme::FG_SOFT())).wrap());
}

/// The width that gives `count` choices equal shares of one row.
pub(super) fn choice_width(ui: &Ui, count: usize) -> f32 {
    let count = u16::try_from(count.max(1)).map_or(1.0, f32::from);
    ((ui.available_width() - CHOICE_GAP * (count - 1.0)) / count).floor()
}

/// One plain choice in a row. The selected choice is the current state, so a
/// click on it does nothing.
pub(super) fn choice_button(ui: &mut Ui, label: &str, width: f32, selected: bool, enabled: bool) -> bool {
    let (text, fill, stroke) = if selected {
        (
            theme::FG(),
            theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.22),
            theme::ACCENT(),
        )
    } else {
        (theme::FG_SOFT(), theme::PANEL_BG_ALT(), theme::BORDER_SUBTLE())
    };
    let response = ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(12.5).color(text))
            .min_size(vec2(width, CHOICE_HEIGHT))
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .corner_radius(8),
    );
    let enabled = response.enabled();
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, selected, label));
    response.clicked()
}

#[cfg(test)]
pub(super) mod tests;
