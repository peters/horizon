use std::time::{Duration, Instant};

use egui::{Popup, Pos2};
use horizon_core::browser::{BackendKind, BrowserPanelState, MirrorEngineOffer};
use horizon_core::sync::{
    MirrorPictureQuality, SyncBrowserEngine, SyncBrowserPanelMeta, SyncDeviceRole, SyncInputOutcome,
};

use super::{
    CONFIRMED_SWITCH_GRACE, ENGINE_BROWSER_HOST, ENGINE_NOT_PUBLISHED, EngineSection, MirrorViewState,
    UNANSWERED_SWITCH_LIMIT, button_text, engine_rows, engine_section, menu_id, quality_rows,
};
use crate::browser_widget::BrowserUiState;
use crate::test_egui::DiscardTextures;

const BOTH: MirrorEngineOffer = MirrorEngineOffer::Engines {
    current: BackendKind::ChromiumCdp,
    chromium: true,
    firefox: true,
};

fn meta(engine: SyncBrowserEngine, available: &[SyncBrowserEngine]) -> SyncBrowserPanelMeta {
    SyncBrowserPanelMeta {
        url: "https://example.test/page".into(),
        engine: engine as i32,
        available_engines: available.iter().map(|&engine| engine as i32).collect(),
        ..SyncBrowserPanelMeta::default()
    }
}

fn mirror(role: SyncDeviceRole) -> BrowserPanelState {
    let meta = meta(
        SyncBrowserEngine::Chromium,
        &[SyncBrowserEngine::Chromium, SyncBrowserEngine::Firefox],
    );
    BrowserPanelState::synced_mirror("mirror-1", Some(&meta), role).0
}

pub(in crate::browser_widget) fn screen() -> egui::Rect {
    egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(720.0, 640.0))
}

/// The centre of the first painted text that is exactly `text`.
fn text_center(output: &egui::FullOutput, text: &str) -> Option<Pos2> {
    output.shapes.iter().find_map(|clipped| match &clipped.shape {
        egui::Shape::Text(shape) if shape.galley.job.text == text => Some(shape.pos + shape.galley.size() / 2.0),
        _ => None,
    })
}

pub(in crate::browser_widget) fn painted_texts(output: &egui::FullOutput) -> Vec<String> {
    output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(shape) => Some(shape.galley.job.text.clone()),
            _ => None,
        })
        .collect()
}

/// Draw `rows` over several passes and click the choice with the label `target`.
/// Returns whether a pass reported a click.
pub(in crate::browser_widget) fn click_choice(target: &str, mut rows: impl FnMut(&mut egui::Ui) -> bool) -> bool {
    let ctx = egui::Context::default();
    let mut position = None;
    let mut clicked = false;
    for step in 0..5 {
        let mut events = Vec::new();
        if let Some(pos) = position.filter(|_| step >= 2) {
            events.push(egui::Event::PointerMoved(pos));
            if step == 2 || step == 3 {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: step == 2,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        let output = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(screen()),
                    events,
                    ..egui::RawInput::default()
                },
                |ui| clicked |= rows(ui),
            )
            .discard_textures();
        if position.is_none() {
            position = text_center(&output, target);
        }
    }
    assert!(position.is_some(), "the choice {target} is painted");
    clicked
}

fn choice(offer: MirrorEngineOffer, can_switch: bool) -> EngineSection {
    EngineSection::Choice {
        current: BackendKind::ChromiumCdp,
        offer,
        can_switch,
    }
}

#[test]
fn the_toolbar_button_names_the_engine_and_the_quality_in_words() {
    let mut view = MirrorViewState::default();
    assert_eq!(button_text(&view, BOTH), "Chromium \u{b7} Balanced  \u{25be}");
    view.set_picture_quality(MirrorPictureQuality::Sharp);
    assert_eq!(
        button_text(&view, MirrorEngineOffer::NotPublished),
        "Sharp  \u{25be}",
        "a home without an engine choice shows only the quality"
    );
    view.engine_request_sent(BackendKind::FirefoxBidi, 7, Instant::now());
    assert_eq!(button_text(&view, BOTH), "Switching to Firefox\u{2026}  \u{25be}");
}

#[test]
fn the_engine_section_offers_a_choice_only_when_the_home_published_engines() {
    assert_eq!(
        engine_section(MirrorEngineOffer::NotPublished, Some(SyncDeviceRole::Full)),
        EngineSection::Note(ENGINE_NOT_PUBLISHED)
    );
    assert_eq!(
        engine_section(MirrorEngineOffer::FixedByBrowserHost, Some(SyncDeviceRole::Full)),
        EngineSection::Note(ENGINE_BROWSER_HOST)
    );
    assert_eq!(engine_section(BOTH, Some(SyncDeviceRole::Full)), choice(BOTH, true));
    assert_eq!(
        engine_section(BOTH, Some(SyncDeviceRole::ViewAndApprove)),
        choice(BOTH, false),
        "a read-only device sees the engine and cannot change it"
    );
}

#[test]
fn a_click_on_the_other_engine_records_one_request_for_the_app() {
    let mut view = MirrorViewState::default();
    assert!(click_choice("Firefox", |ui| engine_rows(
        ui,
        &mut view,
        choice(BOTH, true)
    )));
    assert!(view.has_engine_work());
    assert_eq!(view.take_engine_request(), Some(BackendKind::FirefoxBidi));
    assert_eq!(view.take_engine_request(), None);
}

#[test]
fn a_click_on_the_engine_in_use_requests_nothing() {
    let mut view = MirrorViewState::default();
    assert!(!click_choice("Chromium", |ui| engine_rows(
        ui,
        &mut view,
        choice(BOTH, true)
    )));
    assert!(!view.has_engine_work());
}

#[test]
fn a_read_only_device_and_a_switch_in_flight_do_not_take_an_engine_click() {
    let mut read_only = MirrorViewState::default();
    assert!(!click_choice("Firefox", |ui| engine_rows(
        ui,
        &mut read_only,
        choice(BOTH, false)
    )));
    assert!(!read_only.has_engine_work());

    let mut waiting = MirrorViewState::default();
    waiting.engine_request_sent(BackendKind::FirefoxBidi, 3, Instant::now());
    assert!(!click_choice("Chromium", |ui| engine_rows(
        ui,
        &mut waiting,
        EngineSection::Choice {
            current: BackendKind::FirefoxBidi,
            offer: BOTH,
            can_switch: true,
        }
    )));
    assert_eq!(waiting.take_engine_request(), None);
}

#[test]
fn the_engine_section_lists_only_the_engines_of_the_home() {
    let chromium_only = MirrorEngineOffer::Engines {
        current: BackendKind::ChromiumCdp,
        chromium: true,
        firefox: false,
    };
    let ctx = egui::Context::default();
    let mut view = MirrorViewState::default();
    let mut texts = Vec::new();
    for _ in 0..2 {
        let output = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(screen()),
                    ..egui::RawInput::default()
                },
                |ui| {
                    engine_rows(ui, &mut view, choice(chromium_only, true));
                },
            )
            .discard_textures();
        texts = painted_texts(&output);
    }
    assert!(texts.iter().any(|text| text == "Chromium"), "{texts:?}");
    assert!(!texts.iter().any(|text| text == "Firefox"), "{texts:?}");
    assert!(texts.iter().any(|text| text == super::ENGINE_SINGLE_HINT), "{texts:?}");
}

#[test]
fn a_click_on_a_quality_preset_selects_it() {
    let mut view = MirrorViewState::default();
    assert!(click_choice("Sharp", |ui| quality_rows(ui, &mut view)));
    assert_eq!(view.picture_quality(), MirrorPictureQuality::Sharp);
    assert!(click_choice("Data saver", |ui| quality_rows(ui, &mut view)));
    assert_eq!(view.picture_quality(), MirrorPictureQuality::DataSaver);
    assert!(
        !click_choice("Data saver", |ui| quality_rows(ui, &mut view)),
        "a click on the selected preset changes nothing"
    );
}

#[test]
fn a_confirmed_switch_waits_for_the_published_engine_and_then_ends() {
    let start = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::FirefoxBidi, 11, start);
    assert_eq!(view.unsettled_engine_seq(), Some(11));

    view.settle_engine_switch(SyncInputOutcome::Delivered, "", start);
    assert_eq!(view.unsettled_engine_seq(), None, "a confirmed switch needs no outcome");
    assert_eq!(view.switching_to(), Some(BackendKind::FirefoxBidi));
    assert!(
        view.expire_engine_switch(Some(BackendKind::ChromiumCdp), start + Duration::from_secs(1))
            .is_some(),
        "the home did not publish the new engine yet"
    );

    assert_eq!(view.expire_engine_switch(Some(BackendKind::FirefoxBidi), start), None);
    assert_eq!(view.switching_to(), None);
    assert_eq!(view.engine_error(), None);
    assert!(!view.has_engine_work());
}

#[test]
fn an_engine_that_the_home_takes_back_leaves_the_menu_on_the_published_engine() {
    // The home starts the new engine, cannot keep it, and goes back to the
    // engine that the panel had.
    let start = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::FirefoxBidi, 11, start);
    view.settle_engine_switch(SyncInputOutcome::Delivered, "", start);

    assert_eq!(view.expire_engine_switch(Some(BackendKind::FirefoxBidi), start), None);
    let back = start + Duration::from_secs(2);
    assert_eq!(view.expire_engine_switch(Some(BackendKind::ChromiumCdp), back), None);
    assert_eq!(view.switching_to(), None, "the menu waits for no engine");
    assert_eq!(view.engine_error(), None);
    assert!(!view.has_engine_work());

    view.request_engine(BackendKind::FirefoxBidi);
    assert_eq!(
        view.take_engine_request(),
        Some(BackendKind::FirefoxBidi),
        "the user can choose the engine again"
    );
}

#[test]
fn a_confirmed_switch_that_the_home_never_publishes_ends_after_the_grace_time() {
    let start = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::FirefoxBidi, 11, start);
    view.settle_engine_switch(SyncInputOutcome::Delivered, "", start);
    assert_eq!(
        view.expire_engine_switch(Some(BackendKind::ChromiumCdp), start + CONFIRMED_SWITCH_GRACE),
        None
    );
    assert_eq!(view.switching_to(), None);
    assert_eq!(view.engine_error(), None);
}

#[test]
fn a_refused_switch_shows_the_detail_of_the_home() {
    let now = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::FirefoxBidi, 4, now);
    view.settle_engine_switch(
        SyncInputOutcome::Refused,
        " Firefox browser engine is not available on this home ",
        now,
    );
    assert_eq!(view.switching_to(), None);
    assert_eq!(
        view.engine_error(),
        Some("No switch to Firefox: Firefox browser engine is not available on this home")
    );

    view.engine_request_sent(BackendKind::FirefoxBidi, 5, now);
    assert_eq!(view.engine_error(), None, "a new request clears the old reason");
    view.settle_engine_switch(SyncInputOutcome::TargetMissing, "", now);
    assert_eq!(
        view.engine_error(),
        Some("No switch to Firefox: the panel is closed on the home")
    );
}

#[test]
fn a_switch_without_an_outcome_fails_after_the_limit() {
    let start = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::FirefoxBidi, 9, start);
    let wait = view
        .expire_engine_switch(Some(BackendKind::ChromiumCdp), start + Duration::from_secs(5))
        .expect("the switch still waits");
    assert_eq!(wait, UNANSWERED_SWITCH_LIMIT.saturating_sub(Duration::from_secs(5)));

    assert_eq!(
        view.expire_engine_switch(Some(BackendKind::ChromiumCdp), start + UNANSWERED_SWITCH_LIMIT),
        None
    );
    assert_eq!(view.switching_to(), None);
    assert_eq!(
        view.engine_error(),
        Some("No switch to Firefox: the home did not answer in time")
    );
}

#[test]
fn the_view_choices_stay_when_the_engine_of_the_panel_changes() {
    let mut state = BrowserUiState::default();
    state.mirror.set_picture_quality(MirrorPictureQuality::Sharp);
    state
        .mirror
        .engine_request_sent(BackendKind::FirefoxBidi, 2, Instant::now());

    assert!(state.synchronize_backend(BackendKind::ChromiumCdp));
    assert!(state.synchronize_backend(BackendKind::FirefoxBidi));
    assert_eq!(state.mirror.picture_quality(), MirrorPictureQuality::Sharp);
    assert_eq!(state.mirror.switching_to(), Some(BackendKind::FirefoxBidi));

    state.reset_rendering();
    state.invalidate_theme();
    assert_eq!(state.mirror.picture_quality(), MirrorPictureQuality::Sharp);
    assert_eq!(state.mirror.switching_to(), Some(BackendKind::FirefoxBidi));
}

fn toolbar_labels(browser: &mut BrowserPanelState, state: &mut BrowserUiState) -> Vec<(String, bool)> {
    crate::test_egui::accesskit_labels(|ui| {
        crate::browser_widget::chrome::show(
            ui,
            horizon_core::PanelId(1),
            browser,
            state,
            &horizon_core::browser::route::BrowserRoutes::default(),
            true,
        );
    })
}

#[test]
fn a_mirrored_panel_shows_the_view_menu_in_place_of_record_and_zoom() {
    let mut browser = mirror(SyncDeviceRole::Full);
    let mut state = BrowserUiState::default();
    let labels = toolbar_labels(&mut browser, &mut state);
    let names: Vec<&str> = labels.iter().map(|(label, _)| label.as_str()).collect();
    for expected in [
        "Back",
        "Forward",
        "Reload",
        "Copy screenshot",
        "Browser engine, page size and picture quality",
    ] {
        assert!(names.contains(&expected), "missing {expected} in {names:?}");
    }
    assert!(!names.contains(&"Record"), "a mirror cannot record: {names:?}");
    let menu = labels
        .iter()
        .find(|(label, _)| label == "Browser engine, page size and picture quality")
        .expect("the view menu button");
    assert!(!menu.1, "the view menu is enabled on a mirror");
}

#[test]
fn a_local_panel_keeps_record_and_has_no_view_menu() {
    let mut browser = BrowserPanelState::inert();
    let mut state = BrowserUiState::default();
    let labels = toolbar_labels(&mut browser, &mut state);
    let names: Vec<&str> = labels.iter().map(|(label, _)| label.as_str()).collect();
    assert!(names.contains(&"Record") && names.contains(&"Reload"), "{names:?}");
    assert!(
        !names.contains(&"Browser engine, page size and picture quality"),
        "{names:?}"
    );
}

#[test]
fn the_open_menu_shows_its_sections_with_their_hints() {
    let panel_id = horizon_core::PanelId(1);
    let browser = mirror(SyncDeviceRole::Full);
    let mut view = MirrorViewState::default();
    let ctx = egui::Context::default();
    let mut texts = Vec::new();
    for _ in 0..4 {
        let output = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(screen()),
                    ..egui::RawInput::default()
                },
                |ui| {
                    Popup::open_id(ui.ctx(), menu_id(panel_id));
                    super::show(ui, panel_id, &browser, &mut view, true);
                },
            )
            .discard_textures();
        texts = painted_texts(&output);
    }
    for expected in [
        "Chromium \u{b7} Balanced  \u{25be}",
        "BROWSER ENGINE",
        "Chromium",
        "Firefox",
        super::ENGINE_SWITCH_HINT,
        "PAGE SIZE",
        "PICTURE QUALITY",
        "Data saver",
        "Balanced",
        "Sharp",
        MirrorPictureQuality::Balanced.hint(),
        super::QUALITY_SCOPE_HINT,
    ] {
        assert!(
            texts.iter().any(|text| text == expected),
            "missing {expected:?} in {texts:?}"
        );
    }
}
