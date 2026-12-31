//! Browser panel chrome strip: navigation buttons, URL bar, ownership and
//! passkey chip, and the handoff banner. A mirrored panel shows the view menu
//! of [`super::mirror_menu`] in place of the controls of a local session.

use egui::{
    RichText, Role, Stroke, TextEdit, TextWrapMode, Ui, WidgetInfo,
    text::{CCursor, CCursorRange},
    vec2,
};
use horizon_core::browser::{
    BackendAvailability, BackendKind, BrowserCommand, BrowserPanelState, BrowserVideoOperation, BrowserVideoState,
    normalize_navigation_target,
};
use horizon_core::sync::SyncDeviceRole;

use crate::browser_widget::BrowserUiState;
use crate::theme;

const CHROME_HEIGHT: f32 = 30.0;
/// The URL bar keeps at least this much width even when an owner chip is
/// present on a narrow panel.
const URL_MIN_WIDTH: f32 = 120.0;
const VIDEO_QUEUE_REJECTED: &str = "browser command queue is full; video command was not queued";
const ISOLATED_BADGE_LABEL: &str = "Isolated";
const ISOLATED_BADGE_TOOLTIP: &str =
    "Isolated browser profile: cookies and site data are isolated to this panel and cleared when closed.";
pub(crate) const MIRROR_OFFLINE_NOTICE: &str =
    "Connection to the home is lost. Picture and input return when the home reconnects.";

/// Draw the top strip. Returns whether the URL bar has focus and whether
/// any chrome widget was clicked this frame (for panel-focus requests).
pub fn show(
    ui: &mut Ui,
    panel_id: horizon_core::PanelId,
    browser: &mut BrowserPanelState,
    state: &mut BrowserUiState,
    routes: &horizon_core::browser::route::BrowserRoutes,
    interactive: bool,
) -> (bool, bool) {
    if let Some(identity) = browser.remote_identity_display() {
        let disclosure = browser
            .active_backend_capabilities()
            .map(|active| active.automation_disclosure.as_str());
        remote_identity_header(ui, identity, disclosure);
    }
    let chrome_row = ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if browser.is_remote() {
            ui.spacing_mut().button_padding = vec2(4.0, 4.0);
        }
        ui.set_min_height(CHROME_HEIGHT);
        // Reserve the chip's width up front so the URL bar's expanding
        // width cannot starve it (a trailing `right_to_left` scope gets
        // zero remaining width and the chip renders invisibly).
        let chip = ownership_chip_label(browser);
        let natural_chip_width = chip.as_ref().map_or(0.0, |(label, _)| {
            ui.painter()
                .layout_no_wrap(label.clone(), egui::FontId::proportional(11.0), egui::Color32::WHITE)
                .size()
                .x
        });
        let live_interactive = interactive && browser.is_sync_mirror_online();
        let mut clicked = false;
        clicked |= nav_button(ui, "←", "Back", browser, BrowserCommand::Back, live_interactive);
        clicked |= nav_button(ui, "→", "Forward", browser, BrowserCommand::Forward, live_interactive);
        clicked |= reload_button(ui, browser, live_interactive);
        // A mirror shows the page of another machine. This device cannot record
        // it or zoom it, so the row leaves out those two controls instead of
        // showing them permanently disabled.
        let mirror = browser.is_sync_mirror();
        if !mirror {
            clicked |= video_controls(ui, browser, interactive);
        }
        clicked |=
            state
                .screenshots
                .copy_button(ui, interactive && crate::screenshot::browser_available(browser), || {
                    crate::screenshot::browser_image(browser)
                });
        clicked |= remote_host_upload_button(ui, browser, live_interactive);
        clicked |= super::orientation::controls(ui, browser, live_interactive);
        clicked |= backend_picker(ui, panel_id, browser, live_interactive);
        clicked |= super::route_picker::chrome_picker(
            ui,
            panel_id,
            browser,
            routes,
            picker_enabled(browser, live_interactive),
        );
        if mirror {
            clicked |= super::mirror_menu::show(ui, panel_id, browser, &mut state.mirror, interactive);
        } else {
            clicked |= zoom_picker(ui, browser, state, live_interactive);
        }
        isolated_profile_badge(ui, browser);
        // Measure after the nav buttons so the cap fits the real remainder.
        // The owner name is an unrestricted external string: cap the chip to
        // what the row can spare while keeping the URL bar a usable minimum
        // width, and let the chip truncate (full name on hover). Without a
        // chip the bar keeps its old full-width behavior.
        let chip_width = if chip.is_some() {
            natural_chip_width.min((ui.available_width() - URL_MIN_WIDTH - 8.0).max(0.0))
        } else {
            0.0
        };
        let url_max_width = if chip.is_some() {
            (ui.available_width() - chip_width - 8.0).max(URL_MIN_WIDTH)
        } else {
            f32::INFINITY
        };
        let (url_focused, url_clicked) = url_bar(ui, panel_id, browser, state, live_interactive, url_max_width);
        clicked |= url_clicked;
        if let Some((label, color)) = &chip {
            ui.add_sized(
                egui::vec2(chip_width, CHROME_HEIGHT),
                egui::Label::new(RichText::new(label.clone()).size(11.0).color(*color).strong())
                    .wrap_mode(TextWrapMode::Truncate),
            )
            .on_hover_text(label.clone());
        }
        (url_focused, clicked)
    });
    let (url_focused, mut clicked) = chrome_row.inner;
    let live_interactive = interactive && browser.is_sync_mirror_online();
    clicked |= show_chrome_notices(ui, browser, state, live_interactive);
    (url_focused, clicked)
}

fn show_chrome_notices(
    ui: &mut Ui,
    browser: &mut BrowserPanelState,
    state: &mut BrowserUiState,
    live_interactive: bool,
) -> bool {
    let mut clicked = false;
    if browser.handoff_reason.is_some() {
        clicked |= handoff_banner(ui, browser, live_interactive);
    }
    super::orientation::status(ui, browser);

    if let Some(error) = &browser.navigation_error {
        ui.label(RichText::new(error).size(10.5).color(theme::PALETTE_RED()));
    }

    if let Some(note) = browser.remote_host_note() {
        ui.label(RichText::new(note).size(10.5).color(theme::FG_SOFT()));
    }

    if let Some(note) = browser.kept_host_note() {
        ui.label(RichText::new(note).size(10.5).color(theme::FG_SOFT()));
    }
    mirror_offline_line(ui, browser, &mut state.mirror.page);
    clicked |= super::mirror_page_size::takeover_line(ui, &mut state.mirror.page, live_interactive);
    if browser.is_sync_mirror() {
        super::mirror_menu::engine_notice_line(ui, &mut state.mirror);
    }

    if upload_note_applies(
        matches!(browser.status, horizon_core::browser::BrowserStatus::Ready),
        browser.frame_slot.file_chooser().supported(),
        browser.is_remote_host() || browser.is_sync_mirror(),
    ) {
        let message = "Manual upload selection is unavailable. Use local Chromium, or update local Firefox to a build with file-dialog support.";
        ui.label(RichText::new(message).size(10.5).color(theme::PALETTE_YELLOW()));
    }
    clicked |= crate::browser_widget::teach::show(ui, browser, live_interactive);
    clicked
}

fn mirror_offline_line(ui: &mut Ui, browser: &BrowserPanelState, page: &mut super::mirror_page_size::MirrorPageView) {
    if !browser.is_sync_mirror() || browser.is_sync_mirror_online() {
        page.set_offline_line_height(0.0);
        return;
    }
    let response = ui.add(
        egui::Label::new(
            RichText::new(MIRROR_OFFLINE_NOTICE)
                .size(11.0)
                .color(theme::PALETTE_YELLOW()),
        )
        .wrap()
        .sense(egui::Sense::hover()),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, MIRROR_OFFLINE_NOTICE));
    page.set_offline_line_height(response.rect.height() + ui.spacing().item_spacing.y);
}

/// Whether this panel is a local Chromium or Firefox panel using an isolated
/// non-persistent profile (not the shared persistent default profile).
fn is_isolated_local_panel(browser: &BrowserPanelState) -> bool {
    !browser.is_remote()
        && !browser.is_remote_host()
        && !browser.is_sync_mirror()
        && matches!(browser.backend(), BackendKind::ChromiumCdp | BackendKind::FirefoxBidi)
        && browser
            .shared_profile_id()
            .is_some_and(|id| !horizon_core::browser::is_persistent_profile(id))
}

fn isolated_profile_badge(ui: &mut Ui, browser: &BrowserPanelState) {
    if !is_isolated_local_panel(browser) {
        return;
    }
    let inner = egui::Frame::new()
        .fill(theme::PANEL_BG_ALT())
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE()))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(ISOLATED_BADGE_LABEL).size(10.5).color(theme::FG_SOFT()))
                    .selectable(false),
            )
        });
    inner.inner.on_hover_text_at_pointer(ISOLATED_BADGE_TOOLTIP);
}

fn zoom_picker(ui: &mut Ui, browser: &BrowserPanelState, state: &mut BrowserUiState, interactive: bool) -> bool {
    if !super::supports_panel_zoom(browser) {
        let reason = if browser.frame_slot.has_explicit_viewport() {
            "Page zoom is unavailable while browser_resize pins the viewport"
        } else if browser.is_remote()
            || browser.is_remote_host()
            || browser.is_sync_mirror()
            || browser.backend() == BackendKind::SafariWebDriver
        {
            "Page zoom requires local Chromium or Firefox"
        } else {
            "Page zoom is unavailable while the viewport is fixed"
        };
        ui.add_enabled(false, egui::Button::new("Fit"))
            .on_disabled_hover_text(reason);
        return false;
    }
    let mut selected = state.zoom.requested_percent();
    let displayed = state.zoom.effective_percent();
    if !crate::panel_zoom::dropdown_percent(ui, "browser_zoom", &mut selected, displayed, interactive) {
        return false;
    }
    if state.zoom.select_ui(selected) {
        // The body was already laid out at the previous scale this frame.
        ui.ctx().request_repaint();
    }
    true
}

/// Whether a ready page shows why it takes no file from this computer. A page of
/// a browser host takes files on the machine of the host, so the advice about the
/// engine of this computer is not about it.
fn upload_note_applies(ready: bool, file_dialog_supported: bool, remote_host: bool) -> bool {
    ready && !file_dialog_supported && !remote_host
}

fn remote_identity_header(
    ui: &mut Ui,
    identity: &horizon_core::browser::RemoteIdentityDisplay,
    disclosure: Option<&str>,
) {
    // A dedicated row keeps the hover target usable at the minimum panel width.
    // Disclosure is read here because the cached identity text is built before
    // the session publishes its status. The tooltip closure runs only while open.
    ui.add_sized(
        vec2(ui.available_width(), CHROME_HEIGHT),
        egui::Label::new(identity.label())
            .wrap_mode(TextWrapMode::Truncate)
            .show_tooltip_when_elided(false),
    )
    .on_hover_ui(|ui| {
        ui.set_max_width(crate::text::stable_tooltip_max_width(ui));
        ui.add(egui::Label::new(identity.tooltip()).wrap());
        if let Some(status) = disclosure {
            ui.label(status);
        }
    });
}

/// The picker acts only for an interactive local panel that is not teaching.
fn picker_enabled(browser: &BrowserPanelState, interactive: bool) -> bool {
    interactive
        && browser.teach().is_none()
        && !browser.is_remote()
        && !browser.is_remote_host()
        && !browser.is_sync_mirror()
}

/// The SSH target of the browser host of this panel. The target is the name that
/// `ssh` resolves, never an endpoint of the host.
fn remote_host_label(ui: &mut Ui, browser: &BrowserPanelState) {
    let Some(target) = browser.remote_host_target() else {
        return;
    };
    ui.add(egui::Label::new(
        RichText::new(target).size(11.0).color(theme::FG_SOFT()),
    ))
    .on_hover_text("This page belongs to a browser host on this SSH target");
}

fn remote_host_upload_button(ui: &mut Ui, browser: &BrowserPanelState, interactive: bool) -> bool {
    if !browser.is_remote_host() {
        return false;
    }
    let enabled = interactive
        && matches!(browser.status, horizon_core::browser::BrowserStatus::Ready)
        && browser.remote_host_is_live()
        && browser.frame_slot.file_chooser().request().is_none();
    let response = ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new("Upload").size(11.0))
            .min_size(vec2(0.0, 22.0))
            .fill(theme::PANEL_BG_ALT())
            .corner_radius(6)
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE())),
    );
    response.widget_info(|| nav_widget_info("Upload file", enabled));
    let response = response.on_hover_text_at_pointer("Choose a local file to upload to this remote host page");
    if response.clicked() {
        let _ = browser.request_remote_host_file_chooser();
        return true;
    }
    false
}

fn backend_picker(
    ui: &mut Ui,
    panel_id: horizon_core::PanelId,
    browser: &mut BrowserPanelState,
    interactive: bool,
) -> bool {
    // Remote panels show the family and disclosure on the identity header.
    // A picker on that row would be a second fixed control.
    if browser.is_remote() || browser.is_sync_mirror() {
        return false;
    }
    // The engine of a page of a browser host is fixed by the profile of that
    // host, so the picker shows the host instead of offering another engine.
    if browser.is_remote_host() {
        remote_host_label(ui, browser);
        return false;
    }
    let previous = browser.backend();
    let mut selected = previous;
    let selected_text = browser.active_backend_capabilities().map_or_else(
        || previous.display_name().to_string(),
        |active| {
            if active.backend == BackendKind::SafariWebDriver && active.bidi {
                "Safari + BiDi".to_string()
            } else {
                previous.display_name().to_string()
            }
        },
    );
    let enabled = picker_enabled(browser, interactive);
    let picker = ui.add_enabled_ui(enabled, |ui| {
        egui::ComboBox::from_id_salt(("browser-backend", panel_id))
            .selected_text(selected_text)
            .width(72.0)
            .show_ui(ui, |ui| {
                for backend in [
                    BackendKind::ChromiumCdp,
                    BackendKind::FirefoxBidi,
                    BackendKind::SafariWebDriver,
                ] {
                    match backend.availability() {
                        BackendAvailability::Available => {
                            ui.selectable_value(&mut selected, backend, backend.display_name());
                        }
                        BackendAvailability::UnsupportedPlatform(reason) => {
                            ui.add_enabled_ui(false, |ui| {
                                ui.selectable_value(&mut selected, backend, backend.display_name())
                            })
                            .inner
                            .on_hover_text(reason);
                        }
                    }
                }
            })
    });
    if let Some(status) = browser
        .active_backend_capabilities()
        .map(|active| active.automation_disclosure.as_str())
    {
        // The button owns hover input; the enclosing enabled scope does not.
        picker.inner.response.on_hover_text(status);
    }
    if selected == previous {
        return false;
    }
    browser.switch_backend(selected);
    true
}

fn video_controls(ui: &mut Ui, browser: &mut BrowserPanelState, interactive: bool) -> bool {
    let capture = browser.video_capture();
    let state = capture.as_ref().map(|capture| capture.state);
    if matches!(state, Some(BrowserVideoState::Recording | BrowserVideoState::Paused)) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }
    let mut clicked = false;
    match state {
        Some(BrowserVideoState::Recording) => {
            let elapsed = capture.as_ref().map_or(0, |capture| capture.elapsed_millis);
            ui.label(
                RichText::new(format_elapsed(elapsed))
                    .size(10.5)
                    .color(theme::PALETTE_RED()),
            );
            clicked |= video_button(
                ui,
                "⏸",
                "Pause recording",
                browser,
                BrowserVideoOperation::Pause,
                interactive,
            );
            clicked |= video_stop_button(ui, browser, interactive);
        }
        Some(BrowserVideoState::Paused) => {
            let elapsed = capture.as_ref().map_or(0, |capture| capture.elapsed_millis);
            ui.label(
                RichText::new(format!("{} paused", format_elapsed(elapsed)))
                    .size(10.5)
                    .color(theme::PALETTE_YELLOW()),
            );
            clicked |= video_button(
                ui,
                "▶",
                "Resume recording",
                browser,
                BrowserVideoOperation::Resume,
                interactive,
            );
            clicked |= video_stop_button(ui, browser, interactive);
        }
        Some(BrowserVideoState::Stopped) | None => {
            let hover = if let Some(error) = browser.video_error.as_deref() {
                format!("Record browser session to WebM ({error})")
            } else if capture.as_ref().is_some_and(|capture| capture.encoder_failed) {
                format!(
                    "Record browser session to WebM (encoder failed: {})",
                    capture.as_ref().map_or("-", |capture| capture.path.as_str())
                )
            } else {
                capture.as_ref().map_or_else(
                    || "Record browser session to WebM".to_string(),
                    |capture| format!("Record browser session to WebM (last: {})", capture.path),
                )
            };
            clicked |= video_start_button(ui, &hover, browser, interactive);
        }
    }
    clicked
}

fn video_start_button(ui: &mut Ui, hover: &str, browser: &mut BrowserPanelState, interactive: bool) -> bool {
    let can_record = interactive && browser.can_start_recording();
    let response = crate::icon_button::icon_button(ui, can_record, "Record", |painter, rect, _color| {
        crate::icon_button::paint_record(painter, rect, can_record);
    })
    .on_hover_text_at_pointer(hover);
    if response.clicked() {
        browser.video_error = None;
        if !browser.try_send(BrowserCommand::Video {
            operation: BrowserVideoOperation::Start,
            options: None,
        }) {
            browser.video_error = Some(VIDEO_QUEUE_REJECTED.to_string());
        }
        return true;
    }
    false
}

fn video_stop_button(ui: &mut Ui, browser: &mut BrowserPanelState, interactive: bool) -> bool {
    let label = browser.video_error.as_deref().map_or_else(
        || "Stop recording".to_string(),
        |error| format!("Stop recording ({error})"),
    );
    let response = crate::icon_button::icon_button(ui, interactive, "Stop recording", crate::icon_button::paint_stop)
        .on_hover_text_at_pointer(label);
    if response.clicked() {
        if !browser.try_send(BrowserCommand::Video {
            operation: BrowserVideoOperation::Stop,
            options: None,
        }) {
            browser.video_error = Some(VIDEO_QUEUE_REJECTED.to_string());
        }
        return true;
    }
    false
}

fn video_button(
    ui: &mut Ui,
    glyph: &str,
    label: &str,
    browser: &mut BrowserPanelState,
    operation: BrowserVideoOperation,
    interactive: bool,
) -> bool {
    let response = ui.add_enabled(
        interactive,
        egui::Button::new(RichText::new(glyph).size(13.0))
            .min_size(vec2(22.0, 22.0))
            .fill(theme::PANEL_BG_ALT())
            .corner_radius(6)
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE())),
    );
    let enabled = response.enabled();
    response.widget_info(|| nav_widget_info(label, enabled));
    let response = response.on_hover_text_at_pointer(label);
    if response.clicked() {
        if !browser.try_send(BrowserCommand::Video {
            operation,
            options: None,
        }) {
            browser.video_error = Some(VIDEO_QUEUE_REJECTED.to_string());
        }
        return true;
    }
    false
}

fn format_elapsed(millis: u64) -> String {
    let total_secs = millis / 1_000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

fn nav_button(
    ui: &mut Ui,
    glyph: &str,
    label: &str,
    browser: &BrowserPanelState,
    command: BrowserCommand,
    interactive: bool,
) -> bool {
    let response = ui.add_enabled(
        interactive,
        egui::Button::new(RichText::new(glyph).size(13.0))
            .min_size(vec2(22.0, 22.0))
            .fill(theme::PANEL_BG_ALT())
            .corner_radius(6)
            .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE())),
    );
    let enabled = response.enabled();
    response.widget_info(|| nav_widget_info(label, enabled));
    let response = response.on_hover_text_at_pointer(format!("{label} (browser)"));
    if response.clicked() {
        browser.send(command);
        return true;
    }
    false
}

/// Reload has a painted mark: the bundled fonts have no glyph for it.
fn reload_button(ui: &mut Ui, browser: &BrowserPanelState, interactive: bool) -> bool {
    let response = crate::icon_button::icon_button(ui, interactive, "Reload", crate::icon_button::paint_reload)
        .on_hover_text_at_pointer("Reload (browser)");
    if response.clicked() {
        browser.send(BrowserCommand::Reload);
        return true;
    }
    false
}

fn nav_widget_info(label: &str, enabled: bool) -> WidgetInfo {
    WidgetInfo::labeled(Role::Button, enabled, label)
}

fn url_bar(
    ui: &mut Ui,
    panel_id: horizon_core::PanelId,
    browser: &mut BrowserPanelState,
    state: &mut BrowserUiState,
    interactive: bool,
    max_width: f32,
) -> (bool, bool) {
    let id = ui.make_persistent_id(("browser-url-bar", panel_id));
    let was_focused = ui.memory(|memory| memory.focused() == Some(id));
    // Keep the buffer in sync with the live URL while unfocused.
    sync_url_buffer(&mut state.url_buffer, browser.display_url(), was_focused);
    let response = ui.add_enabled(
        interactive,
        TextEdit::singleline(&mut state.url_buffer)
            .id(id)
            .hint_text("Enter address")
            .desired_width(max_width)
            .min_size(vec2(if browser.is_remote() { URL_MIN_WIDTH } else { 0.0 }, 0.0))
            .font(egui::FontId::monospace(11.5)),
    );
    // Focusing selects the stable canonical URL without rewriting it. Page
    // interaction can move focus away from the field, and that transition
    // must not make scrolling look like navigation.
    if response.gained_focus() && !response.changed() {
        let mut edit_state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        edit_state.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::default(),
            CCursor::new(state.url_buffer.chars().count()),
        )));
        edit_state.store(ui.ctx(), id);
        ui.ctx().request_repaint();
    }
    // egui's singleline TextEdit consumes Enter and drops its own focus
    // (the default `return_key` shortcut), so "focus was lost on the same
    // frame as an Enter press" is the submit signal.
    let submitted = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if submitted {
        state.url_submit_enter_pending = !ui.input(|i| i.key_released(egui::Key::Enter));
        let url = state.url_buffer.trim().to_string();
        let target = normalize_navigation_target(&url);
        if !url.is_empty() && browser.display_url() != target {
            // A driver-less submission is retained as the relaunch target and
            // surfaced via navigation_error instead of being dropped. The
            // guard compares the displayed target (pending first), not the
            // committed URL: resubmitting the persisted URL while a newer
            // pending target is queued must replace it, not be skipped.
            browser.submit_navigation(&target);
        }
    }
    (response.has_focus() || submitted, response.clicked())
}

fn sync_url_buffer(url_buffer: &mut String, canonical_url: &str, was_focused: bool) -> bool {
    if was_focused || url_buffer == canonical_url {
        return false;
    }

    url_buffer.clear();
    url_buffer.push_str(canonical_url);
    true
}

/// The chip's label and color, or `None` when neither an agent owner nor a
/// pending handoff should be surfaced.
fn ownership_chip_label(browser: &BrowserPanelState) -> Option<(String, egui::Color32)> {
    chip_label(
        browser.handoff_reason.is_some(),
        browser.frame_slot.passkey_pending(),
        browser.owner.as_deref(),
    )
}

/// A handoff wait comes first; a passkey request waiting for the external
/// authenticator command comes before the owning agent's name.
fn chip_label(handoff: bool, passkey: bool, owner: Option<&str>) -> Option<(String, egui::Color32)> {
    if handoff {
        Some((String::from("waiting"), theme::PALETTE_YELLOW()))
    } else if passkey {
        Some((String::from("passkey request waiting"), theme::PALETTE_YELLOW()))
    } else {
        owner.map(|owner| (format!("agent: {owner}"), theme::PALETTE_GREEN()))
    }
}

fn handoff_banner(ui: &mut Ui, browser: &mut BrowserPanelState, interactive: bool) -> bool {
    let mut clicked = false;
    let reason = browser.handoff_reason.as_deref().unwrap_or_default();
    // A press on an old request must not release its replacement on mouse-up.
    ui.push_id(("browser-handoff", browser.handoff_token()), |ui| {
        ui.visuals_mut().override_text_color = Some(theme::PALETTE_YELLOW());
        if browser
            .sync_mirror_role()
            .is_some_and(|role| role != SyncDeviceRole::Full)
        {
            ui.add(egui::Label::new("Agent paused. Full access is required to hand back.").wrap());
            return;
        }
        // Single-line horizontal strip. Do not use a `right_to_left` row here:
        // under a plain top-down parent the truncated label's wrap width
        // collapses in egui 0.36, growing the banner to the full body height
        // and hiding the page frame behind it.
        ui.horizontal(|ui| {
            let button_label = if browser.handoff_resolution_pending {
                "Handing back…"
            } else {
                "Done — hand back to agent"
            };
            let button_width = ui
                .painter()
                .layout_no_wrap(
                    button_label.to_owned(),
                    egui::FontId::proportional(11.0),
                    egui::Color32::WHITE,
                )
                .size()
                .x
                + (ui.spacing().button_padding.x * 2.0);
            let label_width = (ui.available_width() - button_width - ui.spacing().item_spacing.x).max(0.0);
            if label_width > 0.0 {
                let text = if reason.is_empty() {
                    String::from("Agent paused")
                } else {
                    format!("Agent paused — {reason}")
                };
                ui.add_sized(
                    [label_width, 0.0],
                    egui::Label::new(RichText::new(&text).size(12.5)).wrap_mode(TextWrapMode::Truncate),
                )
                .on_hover_text(text);
            }
            clicked = ui
                .add_enabled(
                    interactive && !browser.handoff_resolution_pending,
                    egui::Button::new(RichText::new(button_label).size(11.0))
                        .fill(theme::blend(theme::PANEL_BG_ALT(), theme::PALETTE_YELLOW(), 0.2))
                        .corner_radius(6),
                )
                .clicked();
        });
        if let Some(error) = &browser.handoff_error {
            ui.label(
                RichText::new(format!("Could not hand back: {error}"))
                    .size(10.5)
                    .color(theme::PALETTE_RED()),
            );
        }
    });
    if clicked {
        browser.hand_back();
    }
    clicked
}

#[cfg(test)]
mod tests {
    use horizon_core::browser::{BackendKind, BrowserPanelState, BrowserStatus};

    use super::{backend_picker, nav_widget_info, picker_enabled, sync_url_buffer, upload_note_applies};
    use crate::test_egui::DiscardTextures;

    #[test]
    fn the_upload_advice_of_the_local_engine_stays_off_a_page_of_a_browser_host() {
        assert!(
            upload_note_applies(true, false, false),
            "a local page without a file dialog keeps the advice"
        );
        assert!(
            !upload_note_applies(true, false, true),
            "a page of a browser host takes its files on the machine of the host"
        );
        assert!(
            !upload_note_applies(true, true, false),
            "a page that takes files needs no advice"
        );
        assert!(
            !upload_note_applies(false, false, false),
            "a page that is not ready takes no files yet"
        );

        let mut local = BrowserPanelState::inert();
        local.status = BrowserStatus::Ready;
        let local_notes = notes_of(&mut local);
        assert!(
            local_notes
                .iter()
                .any(|note| note.contains("Manual upload selection is unavailable")),
            "a ready local page without file-dialog support renders the advice: {local_notes:?}"
        );

        let backend = horizon_core::browser::RemoteHostBackend::new("browser-vm", Some("mail".to_string()))
            .expect("one SSH name");
        let mut remote = BrowserPanelState::start_remote_host(
            "panel-upload-advice",
            &horizon_core::browser::BrowserConfig::default(),
            None,
            &backend,
        );
        remote.status = BrowserStatus::Ready;
        let remote_notes = notes_of(&mut remote);
        assert!(
            !remote_notes
                .iter()
                .any(|note| note.contains("Manual upload selection is unavailable")),
            "a ready browser host panel omits the local engine upload advice: {remote_notes:?}"
        );
        remote.stop();
    }

    #[test]
    fn fixed_and_pinned_browsers_display_fit_while_mcp_zoom_displays_its_percentage() {
        let remote = BrowserPanelState::inert_remote("target", "provider");
        let mut state = crate::browser_widget::BrowserUiState::default();
        state.zoom.select_ui(150);
        state.zoom.set_effective_percent(150);
        let ctx = egui::Context::default();
        let labels_for =
            |browser: &BrowserPanelState, state: &mut crate::browser_widget::BrowserUiState| -> Vec<String> {
                let output = ctx
                    .run_ui(egui::RawInput::default(), |ui| {
                        assert!(!super::zoom_picker(ui, browser, state, true));
                    })
                    .discard_textures();
                output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect()
            };

        let remote_labels = labels_for(&remote, &mut state);
        assert!(remote_labels.iter().any(|label| label == "Fit"));
        assert!(!remote_labels.iter().any(|label| label == "150%"));
        assert_eq!(state.zoom.requested_percent(), 150);

        let local = BrowserPanelState::inert();
        local
            .frame_slot
            .set_viewport_state_for_test(Some([390, 844]), 150, true);
        let pinned_labels = labels_for(&local, &mut state);
        assert!(pinned_labels.iter().any(|label| label == "Fit"));

        local
            .frame_slot
            .set_viewport_state_for_test(Some([256, 160]), 500, false);
        assert!(state.zoom.sync_from_slot(local.frame_slot.zoom_percent()));
        let mcp_labels = labels_for(&local, &mut state);
        assert!(mcp_labels.iter().any(|label| label == "500%"));
    }

    #[test]
    fn a_remote_panel_shows_session_state_without_changing_its_backend() {
        let mut remote = BrowserPanelState::restored_remote(
            "remote-picker",
            &horizon_core::browser::BrowserConfig {
                backend: BackendKind::SafariWebDriver,
                ..horizon_core::browser::BrowserConfig::default()
            },
            "ios_phone".to_string(),
            None,
        );
        assert!(!picker_enabled(&remote, true), "a remote target fixes the browser");
        assert_eq!(
            remote.backend(),
            BackendKind::SafariWebDriver,
            "the backend family is unchanged"
        );

        // The remote identity label leaves the backend unchanged.
        let ctx = egui::Context::default();
        let mut changed = None;
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                changed = Some(backend_picker(ui, horizon_core::PanelId(1), &mut remote, true));
            })
            .discard_textures();
        assert_eq!(changed, Some(false));
        assert_eq!(remote.backend(), BackendKind::SafariWebDriver);

        let local = BrowserPanelState::inert();
        assert!(picker_enabled(&local, true));
        assert!(!picker_enabled(&local, false), "a non-interactive view never picks");
    }

    #[test]
    fn disclosure_status_stays_visible_on_a_narrow_panel() {
        for width in [720.0, 280.0] {
            assert!(
                hover_shows_status(local_disclosure_panel(), "common_signals_minimized", width),
                "local picker hid common_signals_minimized at width {width}"
            );
            assert!(
                hover_shows_status(remote_disclosure_panel(), "unsupported_by_backend", width),
                "remote identity hid unsupported_by_backend at width {width}"
            );
        }
    }

    fn local_disclosure_panel() -> BrowserPanelState {
        let local = BrowserPanelState::inert();
        local
            .frame_slot
            .publish_backend_capabilities_for_tests(disclosure_capabilities(
                BackendKind::FirefoxBidi,
                true,
                browserctl_core::AutomationDisclosureStatus::CommonSignalsMinimized,
            ));
        local
    }

    fn remote_disclosure_panel() -> BrowserPanelState {
        let remote = BrowserPanelState::inert_remote("ios_phone", "browserstack");
        remote
            .frame_slot
            .publish_backend_capabilities_for_tests(disclosure_capabilities(
                BackendKind::ChromiumCdp,
                false,
                browserctl_core::AutomationDisclosureStatus::UnsupportedByBackend,
            ));
        remote
    }

    fn disclosure_capabilities(
        backend: BackendKind,
        bidi: bool,
        automation_disclosure: browserctl_core::AutomationDisclosureStatus,
    ) -> browserctl_core::ActiveBackendCapabilities {
        browserctl_core::ActiveBackendCapabilities {
            backend,
            capabilities: browserctl_core::BackendCapabilities::remote_session(),
            bidi,
            automation_disclosure,
        }
    }

    fn hover_shows_status(mut browser: BrowserPanelState, status: &str, width: f32) -> bool {
        let height = 220.0;
        for y in [4.0, 14.0, 24.0, 34.0, 44.0, 54.0] {
            let mut x = 4.0;
            while x < width {
                if status_inside(&mut browser, status, width, height, egui::pos2(x, y)) {
                    return true;
                }
                x += 12.0;
            }
        }
        false
    }

    fn status_inside(
        browser: &mut BrowserPanelState,
        status: &str,
        width: f32,
        height: f32,
        pointer: egui::Pos2,
    ) -> bool {
        let ctx = egui::Context::default();
        let mut pass = |time: f64, moved: bool| {
            ctx.run_ui(hover_input_size(pointer, time, width, height, moved), |ui| {
                let mut state = crate::browser_widget::BrowserUiState::default();
                super::show(
                    ui,
                    horizon_core::PanelId(2),
                    browser,
                    &mut state,
                    &horizon_core::browser::route::BrowserRoutes::default(),
                    true,
                );
            })
            .discard_textures()
        };
        let _ = pass(0.0, true);
        let _ = pass(0.1, false);
        let _ = pass(1.0, false);
        shape_has_status(&pass(1.1, false), status, width, height)
    }

    fn shape_has_status(output: &egui::FullOutput, status: &str, width: f32, height: f32) -> bool {
        fn walk(shape: &egui::Shape, status: &str, width: f32, height: f32) -> bool {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text.contains(status) => {
                    let bounds = text.visual_bounding_rect();
                    bounds.width() > 0.0
                        && bounds.left() >= -1.0
                        && bounds.right() <= width + 1.0
                        && bounds.top() >= -1.0
                        && bounds.bottom() <= height + 1.0
                }
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| walk(shape, status, width, height)),
                _ => false,
            }
        }
        output
            .shapes
            .iter()
            .any(|shape| walk(&shape.shape, status, width, height))
    }

    #[test]
    fn remote_identity_hover_shows_the_disclosure_status() {
        let remote = BrowserPanelState::inert_remote("ios_phone", "browserstack");
        remote
            .frame_slot
            .publish_backend_capabilities_for_tests(browserctl_core::ActiveBackendCapabilities {
                backend: BackendKind::ChromiumCdp,
                capabilities: browserctl_core::BackendCapabilities::remote_session(),
                bidi: false,
                automation_disclosure: browserctl_core::AutomationDisclosureStatus::UnsupportedByBackend,
            });
        assert!(
            hover_shows_status(remote, "unsupported_by_backend", 720.0),
            "remote identity hover must show the disclosure status"
        );
    }

    fn hover_input_size(pointer: egui::Pos2, time: f64, width: f32, height: f32, moved: bool) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height))),
            time: Some(time),
            events: if moved {
                vec![egui::Event::PointerMoved(pointer)]
            } else {
                Vec::new()
            },
            ..egui::RawInput::default()
        }
    }

    #[test]
    fn a_panel_of_a_browser_host_states_that_it_keeps_that_host() {
        let backend = horizon_core::browser::RemoteHostBackend::new("browser-vm", Some("mail".to_string()))
            .expect("one SSH name");
        let mut remote = BrowserPanelState::start_remote_host(
            "panel-kept-host",
            &horizon_core::browser::BrowserConfig::default(),
            None,
            &backend,
        );
        let notes = notes_of(&mut remote);
        assert!(
            notes.iter().any(|note| note == horizon_core::browser::KEPT_HOST_NOTE),
            "a panel of a browser host says that it keeps its host: {notes:?}"
        );
        assert!(
            notes.iter().any(|note| note == horizon_core::browser::HOST_INPUT_NOTE),
            "the pointer limit keeps its own line: {notes:?}"
        );
        remote.stop();

        let notes = notes_of(&mut BrowserPanelState::inert());
        assert!(
            !notes.iter().any(|note| note == horizon_core::browser::KEPT_HOST_NOTE),
            "a local panel shows no line about a browser host: {notes:?}"
        );
    }

    /// The text lines of one headless pass of the chrome.
    fn notes_of(browser: &mut BrowserPanelState) -> Vec<String> {
        fn walk(shape: &egui::Shape, into: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => into.push(text.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, into)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let mut state = crate::browser_widget::BrowserUiState::default();
        let output = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 220.0))),
                    ..egui::RawInput::default()
                },
                |ui| {
                    super::show(
                        ui,
                        horizon_core::PanelId(9),
                        browser,
                        &mut state,
                        &horizon_core::browser::route::BrowserRoutes::default(),
                        true,
                    );
                },
            )
            .discard_textures();
        let mut texts = Vec::new();
        output.shapes.iter().for_each(|shape| walk(&shape.shape, &mut texts));
        texts
    }

    fn handoff_meta(token: u64) -> horizon_core::sync::SyncBrowserPanelMeta {
        let mut meta = horizon_core::sync::SyncBrowserPanelMeta::default();
        meta.handoff.get_or_insert_default().token = token;
        meta
    }

    #[test]
    fn sync_handoff_chrome_shows_the_action_only_for_a_full_device() {
        use super::SyncDeviceRole;
        use crate::browser_widget::mirror_menu::tests::click_choice;

        let label = "Done — hand back to agent";
        let meta = handoff_meta(33);
        let (mut full, link) = BrowserPanelState::synced_mirror("full", None, SyncDeviceRole::Full);
        assert!(!notes_of(&mut full).iter().any(|text| text == label));
        link.apply_meta(meta.clone());
        full.drain_events();
        assert!(notes_of(&mut full).iter().any(|text| text == label));
        let (tx, rx) = std::sync::mpsc::channel();
        link.set_action_sink(Some(std::sync::Arc::new(move |action| tx.send(action).is_ok())));
        assert!(click_choice(label, |ui| {
            ui.set_width(320.0);
            super::handoff_banner(ui, &mut full, true)
        }));
        assert!(matches!(
            rx.try_recv().expect("hand back").action,
            Some(horizon_core::sync::SyncBrowserActionKind::HandBack(33))
        ));
        assert!(rx.try_recv().is_err());
        assert!(notes_of(&mut full).iter().any(|text| text == label));
        link.apply_meta(horizon_core::sync::SyncBrowserPanelMeta::default());
        full.drain_events();
        assert!(!notes_of(&mut full).iter().any(|text| text == label));

        let (mut view, _) = BrowserPanelState::synced_mirror("view", Some(&meta), SyncDeviceRole::ViewAndApprove);
        let notes = notes_of(&mut view);
        assert!(notes.iter().any(|text| text.contains("Full access is required")));
        assert!(!notes.iter().any(|text| text == label));
    }

    #[test]
    fn sync_handoff_mouse_press_cannot_return_a_replacement_request() {
        use crate::browser_widget::mirror_menu::tests::click_choice;

        let (mut mirror, link) =
            BrowserPanelState::synced_mirror("full", Some(&handoff_meta(33)), super::SyncDeviceRole::Full);
        link.set_action_sink(Some(std::sync::Arc::new(|_| {
            panic!("the person pressed a different button")
        })));
        let mut replaced = false;
        assert!(!click_choice("Done — hand back to agent", |ui| {
            if ui.input(|input| input.pointer.primary_released()) {
                link.apply_meta(handoff_meta(34));
                mirror.drain_events();
                replaced = true;
            }
            super::handoff_banner(ui, &mut mirror, true)
        }));
        assert!(replaced);
    }

    #[test]
    fn long_remote_identity_is_single_line_truncated_with_room_for_the_url() {
        let mut remote = BrowserPanelState::inert_remote("target", "provider");
        remote.apply_remote_session_event_for_tests(browserctl_core::RemoteSessionEvent::DeviceIdentity {
            label: "target".into(),
            identity: browserctl_core::RemoteDeviceIdentity {
                browser_name: Some("safari".into()),
                model: Some("iPhone 16 Pro Max with a very long provider-reported device name".into()),
                os_name: Some("iOS".into()),
                os_version: Some("18.5".into()),
                ..browserctl_core::RemoteDeviceIdentity::default()
            },
        });
        remote.owner = Some("Test owner".into());
        for width in [320.0, 360.0, 500.0] {
            let ctx = egui::Context::default();
            let mut state = crate::browser_widget::BrowserUiState::default();
            let output = ctx
                .run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 180.0))),
                        ..egui::RawInput::default()
                    },
                    |ui| {
                        super::show(
                            ui,
                            horizon_core::PanelId(1),
                            &mut remote,
                            &mut state,
                            &horizon_core::browser::route::BrowserRoutes::default(),
                            true,
                        );
                        assert!(ui.min_rect().right() <= width);
                    },
                )
                .discard_textures();
            let text = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text.starts_with("Remote browser") => Some(text),
                    _ => None,
                })
                .expect("identity text");
            assert_eq!(text.galley.rows.len(), 1);
            assert!(text.galley.elided, "long identity must elide at width {width}");
            assert!(text.galley.size().x > 200.0, "identity remains readable and hoverable");
            let bounds = text.visual_bounding_rect();
            assert!(
                bounds.left() >= 0.0 && bounds.right() <= width,
                "width={width}, bounds={bounds:?}"
            );
        }
    }

    #[test]
    fn address_bar_focus_transition_preserves_the_displayed_url() {
        let mut buffer = String::new();
        let original = "https://example.com/path?q=1#result";

        assert!(sync_url_buffer(&mut buffer, original, false));
        assert_eq!(buffer, original);
        assert!(!sync_url_buffer(&mut buffer, original, true));
        assert!(!sync_url_buffer(&mut buffer, original, false));
        assert_eq!(buffer, original);

        let navigated = "https://example.com/next";
        assert!(sync_url_buffer(&mut buffer, navigated, false));
        assert_eq!(buffer, navigated);
    }

    #[test]
    fn navigation_widget_info_names_glyph_only_controls() {
        for label in ["Back", "Forward", "Reload"] {
            let info = nav_widget_info(label, true);
            assert_eq!(info.role, egui::Role::Button);
            assert!(info.enabled);
            assert_eq!(info.label.as_deref(), Some(label));
        }

        assert!(!nav_widget_info("Back", false).enabled);
    }

    fn disabled_label(labels: &[(String, bool)], name: &str) -> bool {
        labels
            .iter()
            .find(|(label, _)| label == name)
            .map_or_else(|| panic!("missing {name} in {labels:?}"), |(_, disabled)| *disabled)
    }

    #[test]
    fn record_and_camera_icons_keep_accessibility_labels() {
        let idle = |interactive| {
            let mut browser = BrowserPanelState::inert();
            let mut state = crate::browser_widget::BrowserUiState::default();
            crate::test_egui::accesskit_labels(|ui| {
                super::show(
                    ui,
                    horizon_core::PanelId(1),
                    &mut browser,
                    &mut state,
                    &horizon_core::browser::route::BrowserRoutes::default(),
                    interactive,
                );
            })
        };

        let stopped = idle(true);
        assert!(
            disabled_label(&stopped, "Record"),
            "a stopped browser cannot accept a recording command"
        );
        assert!(
            disabled_label(&stopped, "Copy screenshot"),
            "the camera stays disabled until a browser frame exists"
        );

        for status in [BrowserStatus::Ready, BrowserStatus::Starting] {
            let mut browser = BrowserPanelState::inert();
            let name = format!("{status:?}");
            browser.status = status;
            let mut state = crate::browser_widget::BrowserUiState::default();
            let labels = crate::test_egui::accesskit_labels(|ui| {
                super::show(
                    ui,
                    horizon_core::PanelId(1),
                    &mut browser,
                    &mut state,
                    &horizon_core::browser::route::BrowserRoutes::default(),
                    true,
                );
            });
            assert!(
                disabled_label(&labels, "Record"),
                "{name} without a command channel cannot record"
            );
            assert!(disabled_label(&labels, "Copy screenshot"));
        }

        let inactive = idle(false);
        assert!(disabled_label(&inactive, "Record"));
        assert!(disabled_label(&inactive, "Copy screenshot"));

        let mut browser = BrowserPanelState::inert();
        let enabled_stop = crate::test_egui::accesskit_labels(|ui| {
            assert!(!super::video_stop_button(ui, &mut browser, true));
        });
        assert!(!disabled_label(&enabled_stop, "Stop recording"));
        let disabled_stop = crate::test_egui::accesskit_labels(|ui| {
            assert!(!super::video_stop_button(ui, &mut browser, false));
        });
        assert!(disabled_label(&disabled_stop, "Stop recording"));
    }

    #[test]
    fn a_waiting_passkey_request_shows_before_the_owner_but_after_a_handoff() {
        let label = |handoff, passkey, owner| super::chip_label(handoff, passkey, owner).map(|(label, _)| label);
        assert_eq!(label(true, true, Some("codex")).as_deref(), Some("waiting"));
        assert_eq!(
            label(false, true, Some("codex")).as_deref(),
            Some("passkey request waiting")
        );
        assert_eq!(label(false, false, Some("codex")).as_deref(), Some("agent: codex"));
        assert_eq!(label(false, false, None), None);
    }

    #[test]
    fn remote_host_upload_button_appears_only_on_remote_host_panels() {
        let mut local = BrowserPanelState::inert();
        local.status = BrowserStatus::Ready;
        let mut state = crate::browser_widget::BrowserUiState::default();
        let local_labels = crate::test_egui::accesskit_labels(|ui| {
            super::show(
                ui,
                horizon_core::PanelId(1),
                &mut local,
                &mut state,
                &horizon_core::browser::route::BrowserRoutes::default(),
                true,
            );
        });
        assert!(
            !local_labels.iter().any(|(label, _)| label == "Upload file"),
            "a local panel does not render the remote host Upload button: {local_labels:?}"
        );

        let backend = horizon_core::browser::RemoteHostBackend::new("browser-vm", Some("mail".to_string()))
            .expect("one SSH name");
        let mut remote = BrowserPanelState::start_remote_host(
            "panel-upload-button",
            &horizon_core::browser::BrowserConfig::default(),
            None,
            &backend,
        );
        remote.status = BrowserStatus::Ready;
        let remote_labels = crate::test_egui::accesskit_labels(|ui| {
            super::show(
                ui,
                horizon_core::PanelId(2),
                &mut remote,
                &mut state,
                &horizon_core::browser::route::BrowserRoutes::default(),
                true,
            );
        });
        assert!(
            remote_labels.iter().any(|(label, _)| label == "Upload file"),
            "a remote host panel renders the Upload button: {remote_labels:?}"
        );
        remote.stop();
    }

    #[test]
    fn isolated_profile_badge_appears_only_for_non_persistent_local_panels() {
        let mut default_panel =
            BrowserPanelState::inert_shared_session("p-default", horizon_core::browser::DEFAULT_BROWSER_PROFILE_ID);
        assert!(
            !super::is_isolated_local_panel(&default_panel),
            "default persistent profile must not show the Isolated indicator"
        );
        assert!(
            !notes_of(&mut default_panel)
                .iter()
                .any(|note| note == super::ISOLATED_BADGE_LABEL),
            "default profile chrome must stay uncluttered"
        );

        let mut isolated_panel = BrowserPanelState::inert_shared_session("p-iso", "p-iso");
        assert!(
            super::is_isolated_local_panel(&isolated_panel),
            "non-persistent local panel must show the Isolated indicator"
        );
        assert!(
            notes_of(&mut isolated_panel)
                .iter()
                .any(|note| note == super::ISOLATED_BADGE_LABEL),
            "isolated profile chrome must render the Isolated pill"
        );
        assert!(
            hover_shows_status(isolated_panel, "isolated to this panel", 720.0),
            "hovering the Isolated pill must show its explanatory tooltip"
        );

        let plain_inert = BrowserPanelState::inert();
        assert!(!super::is_isolated_local_panel(&plain_inert));

        let mut remote = BrowserPanelState::inert_remote("ios_phone", "browserstack");
        assert!(!super::is_isolated_local_panel(&remote));
        assert!(
            !notes_of(&mut remote)
                .iter()
                .any(|note| note == super::ISOLATED_BADGE_LABEL)
        );

        let backend = horizon_core::browser::RemoteHostBackend::new("browser-vm", Some("mail".to_string()))
            .expect("one SSH name");
        let mut remote_host = BrowserPanelState::start_remote_host(
            "panel-iso-remote-host",
            &horizon_core::browser::BrowserConfig::default(),
            None,
            &backend,
        );
        assert!(!super::is_isolated_local_panel(&remote_host));
        assert!(
            !notes_of(&mut remote_host)
                .iter()
                .any(|note| note == super::ISOLATED_BADGE_LABEL)
        );
        remote_host.stop();

        let (mut mirror, _link) = BrowserPanelState::synced_mirror("mirror-iso", None, super::SyncDeviceRole::Full);
        assert!(!super::is_isolated_local_panel(&mirror));
        assert!(
            !notes_of(&mut mirror)
                .iter()
                .any(|note| note == super::ISOLATED_BADGE_LABEL)
        );
    }

    #[test]
    fn sync_mirror_offline_notice_shows_and_disables_remote_actions_until_home_reconnects() {
        use crate::browser_widget::mirror_menu::tests::click_choice;

        let handoff_button = "Done — hand back to agent";
        let (mut mirror, link) =
            BrowserPanelState::synced_mirror("full", Some(&handoff_meta(55)), super::SyncDeviceRole::Full);
        let (tx, rx) = std::sync::mpsc::channel();
        link.set_action_sink(Some(std::sync::Arc::new(move |action| tx.send(action).is_ok())));

        // Online: no offline notice, navigation buttons are enabled.
        assert!(
            !notes_of(&mut mirror)
                .iter()
                .any(|note| note == super::MIRROR_OFFLINE_NOTICE)
        );

        // Offline: connection-lost notice renders, navigation and hand-back are disabled.
        link.set_home_online(false);
        mirror.drain_events();
        assert!(
            notes_of(&mut mirror)
                .iter()
                .any(|note| note == super::MIRROR_OFFLINE_NOTICE),
            "offline mirror must display connection-lost notice"
        );
        let mut state = crate::browser_widget::BrowserUiState::default();
        let offline_labels = crate::test_egui::accesskit_labels(|ui| {
            super::show(
                ui,
                horizon_core::PanelId(12),
                &mut mirror,
                &mut state,
                &horizon_core::browser::route::BrowserRoutes::default(),
                true,
            );
        });
        for nav in ["Back", "Forward", "Reload"] {
            assert!(
                disabled_label(&offline_labels, nav),
                "{nav} must be disabled while home is offline: {offline_labels:?}"
            );
        }
        assert!(!click_choice(handoff_button, |ui| {
            ui.set_width(320.0);
            let online = mirror.is_sync_mirror_online();
            super::handoff_banner(ui, &mut mirror, online)
        }));
        assert!(rx.try_recv().is_err());

        // Reconnect: offline notice disappears and hand-back works again.
        link.set_home_online(true);
        mirror.drain_events();
        assert!(
            !notes_of(&mut mirror)
                .iter()
                .any(|note| note == super::MIRROR_OFFLINE_NOTICE)
        );
        assert!(click_choice(handoff_button, |ui| {
            ui.set_width(320.0);
            let online = mirror.is_sync_mirror_online();
            super::handoff_banner(ui, &mut mirror, online)
        }));
        assert!(matches!(
            rx.try_recv().expect("hand back after reconnect").action,
            Some(horizon_core::sync::SyncBrowserActionKind::HandBack(55))
        ));
    }
}
