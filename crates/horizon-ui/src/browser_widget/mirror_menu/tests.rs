use std::time::{Duration, Instant};

use egui::{Popup, Pos2};
use horizon_core::browser::{BackendKind, BrowserPanelState, MirrorEngineOffer};
use horizon_core::sync::{
    AwayBrowserPicture, AwayJpegReason, MirrorPictureQuality, SyncBrowserEngine, SyncBrowserPanelMeta, SyncDeviceRole,
    SyncInputOutcome,
};

use super::{
    CONFIRMED_SWITCH_GRACE, ENGINE_BROWSER_HOST, ENGINE_NOT_PUBLISHED, EngineSection, MirrorViewState, ROLLBACK_WATCH,
    TAKEN_BACK_NOTICE_TIME, UNANSWERED_SWITCH_LIMIT, button_text, engine_rows, engine_section, menu_id, quality_rows,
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
    view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 7, Instant::now());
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
    waiting.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 3, Instant::now());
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
    assert!(click_choice("Sharp", |ui| quality_rows(ui, &mut view, None)));
    assert_eq!(view.picture_quality(), MirrorPictureQuality::Sharp);
    assert!(click_choice("Data saver", |ui| quality_rows(ui, &mut view, None)));
    assert_eq!(view.picture_quality(), MirrorPictureQuality::DataSaver);
    assert!(
        !click_choice("Data saver", |ui| quality_rows(ui, &mut view, None)),
        "a click on the selected preset changes nothing"
    );
}

#[test]
fn a_confirmed_switch_waits_for_the_published_engine_and_then_ends() {
    let start = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 11, start);
    assert_eq!(view.unsettled_engine_seq(), Some(11));

    view.settle_engine_switch(SyncInputOutcome::Delivered, "", start);
    assert_eq!(view.unsettled_engine_seq(), None, "a confirmed switch needs no outcome");
    assert_eq!(view.switching_to(), Some(BackendKind::FirefoxBidi));
    assert!(
        view.advance_engine_state(Some(BackendKind::ChromiumCdp), start + Duration::from_secs(1))
            .is_some(),
        "the home did not publish the new engine yet"
    );

    let reached = start + Duration::from_secs(2);
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::FirefoxBidi), reached),
        Some(ROLLBACK_WATCH)
    );
    assert_eq!(view.switching_to(), None);
    assert_eq!(view.engine_error(), None);
    assert!(!view.has_engine_work());

    assert_eq!(
        view.advance_engine_state(Some(BackendKind::FirefoxBidi), reached + ROLLBACK_WATCH),
        None
    );
    assert_eq!(view.engine_error(), None);
}

#[test]
fn an_engine_that_the_home_takes_back_shows_the_rollback_notice_and_allows_retry() {
    // The home starts the new engine, cannot keep it, and goes back to the
    // engine that the panel had.
    let start = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 11, start);
    view.settle_engine_switch(SyncInputOutcome::Delivered, "", start);

    assert_eq!(
        view.advance_engine_state(Some(BackendKind::FirefoxBidi), start),
        Some(ROLLBACK_WATCH)
    );
    let back = start + Duration::from_secs(2);
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::ChromiumCdp), back),
        Some(TAKEN_BACK_NOTICE_TIME)
    );
    let expected = "Firefox could not start on the home. This page is on Chromium again.";
    assert_eq!(view.switching_to(), None, "the menu waits for no engine");
    assert_eq!(view.engine_error(), Some(expected));
    assert_eq!(view.taken_back_notice(), Some(expected));
    assert!(!view.has_engine_work());

    view.request_engine(BackendKind::FirefoxBidi);
    assert_eq!(view.engine_error(), None, "a new choice clears the notice");
    assert_eq!(view.taken_back_notice(), None);
    assert_eq!(
        view.take_engine_request(),
        Some(BackendKind::FirefoxBidi),
        "the user can choose the engine again"
    );
}

#[test]
fn a_target_that_stays_published_ends_the_watch_with_no_message() {
    let start = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 11, start);
    view.settle_engine_switch(SyncInputOutcome::Delivered, "", start);

    assert_eq!(
        view.advance_engine_state(Some(BackendKind::FirefoxBidi), start),
        Some(ROLLBACK_WATCH)
    );
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::FirefoxBidi), start + Duration::from_secs(10)),
        Some(ROLLBACK_WATCH.saturating_sub(Duration::from_secs(10)))
    );
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::FirefoxBidi), start + ROLLBACK_WATCH),
        None
    );
    assert_eq!(view.switching_to(), None);
    assert_eq!(view.engine_error(), None);
    assert_eq!(view.taken_back_notice(), None);
    assert!(!view.has_engine_work());
    assert_eq!(
        view.advance_engine_state(
            Some(BackendKind::FirefoxBidi),
            start + ROLLBACK_WATCH + Duration::from_secs(1)
        ),
        None
    );
}

#[test]
fn a_third_published_engine_or_none_ends_the_watch_without_a_message() {
    let start = Instant::now();
    for other in [None, Some(BackendKind::SafariWebDriver)] {
        let mut view = MirrorViewState::default();
        view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 11, start);
        view.settle_engine_switch(SyncInputOutcome::Delivered, "", start);
        assert_eq!(
            view.advance_engine_state(Some(BackendKind::FirefoxBidi), start),
            Some(ROLLBACK_WATCH)
        );
        assert_eq!(
            view.advance_engine_state(other, start + Duration::from_secs(2)),
            None,
            "an unrelated state {other:?} ends the watch quietly"
        );
        assert_eq!(view.engine_error(), None);
        assert_eq!(view.taken_back_notice(), None);
    }
}

#[test]
fn a_previous_engine_after_the_watch_ends_shows_no_message() {
    let start = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 11, start);
    view.settle_engine_switch(SyncInputOutcome::Delivered, "", start);
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::FirefoxBidi), start),
        Some(ROLLBACK_WATCH)
    );
    // Even without an intervening tick at the boundary, previous after the
    // watch ends is treated as a later change rather than a failed start.
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::ChromiumCdp), start + ROLLBACK_WATCH),
        None
    );
    assert_eq!(view.engine_error(), None);
    assert_eq!(view.taken_back_notice(), None);
}

#[test]
fn a_confirmed_switch_that_the_home_never_publishes_ends_after_the_grace_time() {
    let start = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 11, start);
    view.settle_engine_switch(SyncInputOutcome::Delivered, "", start);
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::ChromiumCdp), start + CONFIRMED_SWITCH_GRACE),
        Some(TAKEN_BACK_NOTICE_TIME)
    );
    let expected = "The home did not change to Firefox. This page is on Chromium.";
    assert_eq!(view.switching_to(), None);
    assert_eq!(view.engine_error(), Some(expected));
    assert_eq!(view.taken_back_notice(), Some(expected));

    let mut unpublished = MirrorViewState::default();
    unpublished.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 12, start);
    unpublished.settle_engine_switch(SyncInputOutcome::Delivered, "", start);
    assert_eq!(
        unpublished.advance_engine_state(None, start + CONFIRMED_SWITCH_GRACE),
        None
    );
    assert_eq!(unpublished.switching_to(), None);
    assert_eq!(unpublished.engine_error(), None);
    assert_eq!(unpublished.taken_back_notice(), None);
}

#[test]
fn a_taken_back_notice_expires_by_itself_while_a_refusal_stays() {
    let start = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 11, start);
    view.settle_engine_switch(SyncInputOutcome::Delivered, "", start);
    let _ = view.advance_engine_state(Some(BackendKind::FirefoxBidi), start);
    let appeared = start + Duration::from_secs(3);
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::ChromiumCdp), appeared),
        Some(TAKEN_BACK_NOTICE_TIME)
    );
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::ChromiumCdp), appeared + Duration::from_secs(15)),
        Some(TAKEN_BACK_NOTICE_TIME.saturating_sub(Duration::from_secs(15)))
    );
    assert!(view.taken_back_notice().is_some());
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::ChromiumCdp), appeared + TAKEN_BACK_NOTICE_TIME),
        None
    );
    assert_eq!(view.engine_error(), None);
    assert_eq!(view.taken_back_notice(), None);

    let mut refused = MirrorViewState::default();
    refused.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 12, start);
    refused.settle_engine_switch(SyncInputOutcome::Refused, "busy", start);
    assert_eq!(refused.taken_back_notice(), None);
    assert_eq!(refused.engine_error(), Some("No switch to Firefox: busy"));
    assert_eq!(
        refused.advance_engine_state(
            Some(BackendKind::ChromiumCdp),
            start + TAKEN_BACK_NOTICE_TIME + Duration::from_secs(3_600)
        ),
        None
    );
    assert_eq!(refused.engine_error(), Some("No switch to Firefox: busy"));
}

#[test]
fn a_published_target_before_the_outcome_ignores_a_later_outcome() {
    let start = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 11, start);
    assert_eq!(view.unsettled_engine_seq(), Some(11));

    let reached = start + Duration::from_secs(1);
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::FirefoxBidi), reached),
        Some(ROLLBACK_WATCH)
    );
    assert_eq!(view.switching_to(), None);
    assert_eq!(view.unsettled_engine_seq(), None);
    assert!(!view.has_engine_work());

    // After the target is published, any late outcome is ignored and does not
    // disturb the rollback watch.
    view.settle_engine_switch(SyncInputOutcome::Delivered, "", reached + Duration::from_secs(1));
    view.settle_engine_switch(
        SyncInputOutcome::Refused,
        "late refusal",
        reached + Duration::from_secs(1),
    );
    assert_eq!(view.engine_error(), None);
    assert_eq!(
        view.advance_engine_state(Some(BackendKind::ChromiumCdp), reached + Duration::from_secs(2)),
        Some(TAKEN_BACK_NOTICE_TIME)
    );
    assert_eq!(
        view.taken_back_notice(),
        Some("Firefox could not start on the home. This page is on Chromium again.")
    );
}

#[test]
fn a_refused_switch_shows_the_detail_of_the_home() {
    let now = Instant::now();
    let mut view = MirrorViewState::default();
    view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 4, now);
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

    view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 5, now);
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
    view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 9, start);
    let wait = view
        .advance_engine_state(Some(BackendKind::ChromiumCdp), start + Duration::from_secs(5))
        .expect("the switch still waits");
    assert_eq!(wait, UNANSWERED_SWITCH_LIMIT.saturating_sub(Duration::from_secs(5)));

    assert_eq!(
        view.advance_engine_state(Some(BackendKind::ChromiumCdp), start + UNANSWERED_SWITCH_LIMIT),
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
        .engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 2, Instant::now());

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

fn chrome_label_values(browser: &mut BrowserPanelState, state: &mut BrowserUiState) -> Vec<String> {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let output = ctx
        .run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(720.0, 160.0))),
                ..egui::RawInput::default()
            },
            |ui| {
                crate::browser_widget::chrome::show(
                    ui,
                    horizon_core::PanelId(1),
                    browser,
                    state,
                    &horizon_core::browser::route::BrowserRoutes::default(),
                    true,
                );
            },
        )
        .discard_textures();
    let update = output.platform_output.accesskit_update.expect("accesskit tree");
    update
        .nodes
        .into_iter()
        .filter(|(_, node)| node.role() == egui::Role::Label)
        .filter_map(|(_, node)| node.value().map(str::to_owned))
        .collect()
}

#[test]
fn a_taken_back_notice_appears_under_the_toolbar_and_in_the_menu_on_a_mirror_only() {
    let notice = "Firefox could not start on the home. This page is on Chromium again.";
    let now = Instant::now();
    let make_notice = |view: &mut MirrorViewState| {
        view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 1, now);
        view.settle_engine_switch(SyncInputOutcome::Delivered, "", now);
        let _ = view.advance_engine_state(Some(BackendKind::FirefoxBidi), now);
        let _ = view.advance_engine_state(Some(BackendKind::ChromiumCdp), now + Duration::from_secs(1));
    };

    // Mirrored panel with notice, menu closed: chrome shows the notice label.
    let mut mirrored = mirror(SyncDeviceRole::Full);
    let mut state = BrowserUiState::default();
    make_notice(&mut state.mirror);
    let labels = chrome_label_values(&mut mirrored, &mut state);
    assert!(
        labels.iter().any(|label| label == notice),
        "expected taken-back notice under toolbar: {labels:?}"
    );

    // Mirrored panel with notice, menu open: menu also shows the notice.
    let panel_id = horizon_core::PanelId(1);
    let ctx = egui::Context::default();
    let mut menu_texts = Vec::new();
    for _ in 0..4 {
        let output = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(screen()),
                    ..egui::RawInput::default()
                },
                |ui| {
                    Popup::open_id(ui.ctx(), menu_id(panel_id));
                    super::show(ui, panel_id, &mirrored, &mut state.mirror, true);
                },
            )
            .discard_textures();
        menu_texts = painted_texts(&output);
    }
    assert!(
        menu_texts.iter().any(|text| text == notice),
        "expected taken-back notice in open menu: {menu_texts:?}"
    );

    // Mirrored panel without notice: chrome shows no notice line.
    let mut clean_state = BrowserUiState::default();
    let clean_labels = chrome_label_values(&mut mirrored, &mut clean_state);
    assert!(
        !clean_labels.iter().any(|label| label == notice),
        "unexpected notice on clean mirror: {clean_labels:?}"
    );

    // Mirrored panel with a refusal error (not a taken-back notice): chrome shows no line.
    let mut refused_state = BrowserUiState::default();
    refused_state
        .mirror
        .engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 2, now);
    refused_state
        .mirror
        .settle_engine_switch(SyncInputOutcome::Refused, "busy", now);
    let refused_labels = chrome_label_values(&mut mirrored, &mut refused_state);
    assert!(
        !refused_labels
            .iter()
            .any(|label| label.contains("No switch to Firefox")),
        "a refusal stays in the menu only: {refused_labels:?}"
    );

    // Local panel: never shows the notice line even if mirror state has one.
    let mut local = BrowserPanelState::inert();
    let mut local_state = BrowserUiState::default();
    make_notice(&mut local_state.mirror);
    let local_labels = chrome_label_values(&mut local, &mut local_state);
    assert!(
        !local_labels.iter().any(|label| label == notice),
        "a local panel must never show a mirror notice: {local_labels:?}"
    );
}

fn render_open_menu(browser: &BrowserPanelState, view: &mut MirrorViewState) -> egui::FullOutput {
    let panel_id = horizon_core::PanelId(7);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut last = None;
    for _ in 0..4 {
        let output = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(screen()),
                    ..egui::RawInput::default()
                },
                |ui| {
                    Popup::open_id(ui.ctx(), menu_id(panel_id));
                    super::show(ui, panel_id, browser, view, true);
                },
            )
            .discard_textures();
        last = Some(output);
    }
    last.expect("menu pass")
}

#[test]
fn the_view_menu_shows_h264_format_without_a_reason_line() {
    let meta = meta(
        SyncBrowserEngine::Chromium,
        &[SyncBrowserEngine::Chromium, SyncBrowserEngine::Firefox],
    );
    let (browser, handle) = BrowserPanelState::synced_mirror("mirror-h264", Some(&meta), SyncDeviceRole::Full);
    handle.set_picture_for_tests(Some(AwayBrowserPicture::h264()));
    let mut view = MirrorViewState::default();

    let output = render_open_menu(&browser, &mut view);
    let texts = painted_texts(&output);
    assert!(texts.iter().any(|text| text == "Format: H.264"), "{texts:?}");
    assert!(!texts.iter().any(|text| text == "Format: JPEG"), "{texts:?}");
    for reason in [
        AwayJpegReason::CodecSetting,
        AwayJpegReason::LibraryLoading,
        AwayJpegReason::LibraryFailed,
        AwayJpegReason::LibraryUnsupported,
        AwayJpegReason::HomeHasNoH264,
        AwayJpegReason::HomeSendsJpeg,
    ] {
        let line = format!("{}.", reason.description());
        assert!(!texts.iter().any(|text| text == &line), "unexpected reason: {texts:?}");
    }
    let update = output.platform_output.accesskit_update.expect("accesskit tree");
    let has_label = update
        .nodes
        .iter()
        .any(|(_, node)| node.role() == egui::Role::Label && node.value() == Some("Format: H.264"));
    assert!(has_label, "expected Format: H.264 as an accessible label");
}

#[test]
fn the_view_menu_shows_jpeg_format_and_reason_and_hides_when_none() {
    let meta = meta(
        SyncBrowserEngine::Chromium,
        &[SyncBrowserEngine::Chromium, SyncBrowserEngine::Firefox],
    );
    let (browser, handle) = BrowserPanelState::synced_mirror("mirror-jpeg", Some(&meta), SyncDeviceRole::Full);
    let mut view = MirrorViewState::default();

    // None: no format line at all.
    let none_output = render_open_menu(&browser, &mut view);
    let none_texts = painted_texts(&none_output);
    assert!(
        !none_texts.iter().any(|text| text.starts_with("Format:")),
        "unexpected format line when picture is None: {none_texts:?}"
    );

    // JPEG with multiple reasons: shows Format: JPEG and the core reason description with a period.
    for reason in [
        AwayJpegReason::CodecSetting,
        AwayJpegReason::HomeSendsJpeg,
        AwayJpegReason::LibraryFailed,
    ] {
        handle.set_picture_for_tests(Some(AwayBrowserPicture::jpeg(reason)));
        let output = render_open_menu(&browser, &mut view);
        let texts = painted_texts(&output);
        let expected_reason = format!("{}.", reason.description());
        assert!(texts.iter().any(|text| text == "Format: JPEG"), "{texts:?}");
        assert!(texts.iter().any(|text| text == &expected_reason), "{texts:?}");

        let update = output.platform_output.accesskit_update.expect("accesskit tree");
        let has_reason_label = update
            .nodes
            .iter()
            .any(|(_, node)| node.role() == egui::Role::Label && node.value() == Some(expected_reason.as_str()));
        assert!(
            has_reason_label,
            "expected reason as accessible label: {expected_reason}"
        );
    }
}

#[test]
fn the_view_menu_fits_within_menu_width_with_the_longest_jpeg_reason() {
    let meta = meta(
        SyncBrowserEngine::Chromium,
        &[SyncBrowserEngine::Chromium, SyncBrowserEngine::Firefox],
    );
    let (browser, handle) = BrowserPanelState::synced_mirror("mirror-width", Some(&meta), SyncDeviceRole::Full);
    let longest_reason = AwayJpegReason::LibraryUnsupported;
    handle.set_picture_for_tests(Some(AwayBrowserPicture::jpeg(longest_reason)));
    let mut view = MirrorViewState::default();

    let output = render_open_menu(&browser, &mut view);
    let expected_reason = format!("{}.", longest_reason.description());
    let mut found_reason = false;
    for clipped in &output.shapes {
        if let egui::Shape::Text(shape) = &clipped.shape {
            let text_width = shape.galley.size().x;
            assert!(
                text_width <= super::MENU_WIDTH,
                "painted text {:?} exceeded MENU_WIDTH ({} > {})",
                shape.galley.job.text,
                text_width,
                super::MENU_WIDTH
            );
            if shape.galley.job.text == expected_reason {
                found_reason = true;
            }
        }
    }
    assert!(found_reason, "expected longest reason to be painted: {expected_reason}");
}
