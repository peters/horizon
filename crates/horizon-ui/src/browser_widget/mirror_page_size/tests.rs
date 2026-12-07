use std::sync::{Arc, Mutex, PoisonError};

use horizon_core::browser::BrowserPanelState;
use horizon_core::sync::{
    DESKTOP_PAGE_SIZE, MirrorPageSize, PHONE_PAGE_SIZE, PageSize, SyncBrowserAction, SyncBrowserActionKind,
    SyncBrowserMirrorHandle, SyncBrowserPanelMeta, SyncBrowserViewportControl, SyncDeviceRole,
};

use super::{MirrorPageView, NOT_PUBLISHED, PanelUse, READ_ONLY, UNREPORTED, drive, rows, takeover_line};
use crate::browser_widget::mirror_menu::tests::{click_choice, painted_texts, screen};
use crate::test_egui::DiscardTextures;

const BODY: PageSize = (1_200, 700);
const RESIZABLE: SyncBrowserViewportControl = SyncBrowserViewportControl::Resizable;
const NO_REQUEST: [PageSize; 0] = [];
const NO_TEXT: [&str; 0] = [];

type Sent = Arc<Mutex<Vec<PageSize>>>;

fn home_meta(size: PageSize, control: SyncBrowserViewportControl) -> SyncBrowserPanelMeta {
    SyncBrowserPanelMeta {
        url: "https://example.test/page".into(),
        viewport_width: size.0,
        viewport_height: size.1,
        viewport_control: control as i32,
        ..SyncBrowserPanelMeta::default()
    }
}

/// A mirrored panel whose home shows a page of `home`, and the sizes that the
/// panel sends to that home.
fn mirror(role: SyncDeviceRole, home: PageSize) -> (BrowserPanelState, SyncBrowserMirrorHandle, Sent) {
    let (browser, handle) = BrowserPanelState::synced_mirror("mirror-1", Some(&home_meta(home, RESIZABLE)), role);
    let sent = Sent::default();
    let sink = Arc::clone(&sent);
    handle.set_action_sink(Some(Arc::new(move |action: SyncBrowserAction| {
        if let Some(SyncBrowserActionKind::Resize(resize)) = action.action {
            sink.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((resize.width, resize.height));
        }
        true
    })));
    (browser, handle, sent)
}

fn sent(sizes: &Sent) -> Vec<PageSize> {
    sizes.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

const IDLE: PanelUse = PanelUse {
    focused: false,
    clicked: false,
    recent_click: false,
    interactive: true,
};
/// A focus that a start or a reconnect gave back to the panel.
const RESTORED_FOCUS: PanelUse = PanelUse { focused: true, ..IDLE };
/// A focus after a click in the window, for example on the title bar.
const FOCUSED: PanelUse = PanelUse {
    focused: true,
    recent_click: true,
    ..IDLE
};
const CLICKED: PanelUse = PanelUse {
    clicked: true,
    ..FOCUSED
};

/// Run one frame that drives the page size of `browser` with a body of [`BODY`].
fn frame(browser: &BrowserPanelState, view: &mut MirrorPageView, panel_use: PanelUse) {
    let ctx = egui::Context::default();
    let _ = ctx
        .run_ui(
            egui::RawInput {
                screen_rect: Some(screen()),
                ..egui::RawInput::default()
            },
            |ui| drive(ui, browser, view, Some(BODY), panel_use),
        )
        .discard_textures();
}

fn texts_of(mut draw: impl FnMut(&mut egui::Ui)) -> Vec<String> {
    let ctx = egui::Context::default();
    let mut texts = Vec::new();
    for _ in 0..2 {
        let output = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(screen()),
                    ..egui::RawInput::default()
                },
                &mut draw,
            )
            .discard_textures();
        texts = painted_texts(&output);
    }
    texts
}

#[test]
fn a_focus_that_the_person_gives_asks_the_home_once_for_the_panel_size() {
    let (browser, handle, sizes) = mirror(SyncDeviceRole::Full, PHONE_PAGE_SIZE);
    let mut view = MirrorPageView::default();
    frame(&browser, &mut view, RESTORED_FOCUS);
    frame(&browser, &mut view, IDLE);
    frame(&browser, &mut view, RESTORED_FOCUS);
    assert_eq!(
        sent(&sizes),
        NO_REQUEST,
        "a focus that a start or a reconnect restores is not a use of the panel"
    );
    assert!(view.offers_takeover());
    frame(&browser, &mut view, IDLE);
    frame(&browser, &mut view, FOCUSED);
    assert_eq!(sent(&sizes), [BODY]);
    assert!(!view.offers_takeover(), "the line goes away while the home answers");
    frame(&browser, &mut view, FOCUSED);
    handle.apply_meta(home_meta(BODY, RESIZABLE));
    frame(&browser, &mut view, FOCUSED);
    assert_eq!(sent(&sizes), [BODY], "one request for one size");

    // Another device sets its size. This device does not take it back.
    handle.apply_meta(home_meta(PHONE_PAGE_SIZE, RESIZABLE));
    for _ in 0..4 {
        frame(&browser, &mut view, FOCUSED);
    }
    assert_eq!(sent(&sizes), [BODY]);
    assert!(view.offers_takeover());
    frame(&browser, &mut view, CLICKED);
    assert_eq!(sent(&sizes), [BODY, BODY], "a click in the page takes the size again");
}

#[test]
fn a_view_that_is_not_interactive_and_a_read_only_device_send_nothing() {
    let (browser, _handle, sizes) = mirror(SyncDeviceRole::Full, PHONE_PAGE_SIZE);
    let mut view = MirrorPageView::default();
    frame(
        &browser,
        &mut view,
        PanelUse {
            interactive: false,
            ..CLICKED
        },
    );
    assert_eq!(sent(&sizes), NO_REQUEST);

    let (browser, _handle, sizes) = mirror(SyncDeviceRole::ViewAndApprove, PHONE_PAGE_SIZE);
    let mut view = MirrorPageView::default();
    frame(&browser, &mut view, IDLE);
    frame(&browser, &mut view, CLICKED);
    assert_eq!(sent(&sizes), NO_REQUEST);
    assert!(
        !view.offers_takeover(),
        "a device that cannot change the size gets no offer"
    );
    assert!(
        !click_choice("Desktop", |ui| rows(ui, &mut view)),
        "the choices of a read-only device are off"
    );
    let texts = texts_of(|ui| {
        rows(ui, &mut view);
    });
    assert!(texts.iter().any(|text| text == READ_ONLY), "{texts:?}");
    assert!(
        texts.iter().any(|text| text == "The page is 390 \u{d7} 844."),
        "{texts:?}"
    );
}

#[test]
fn a_choice_in_the_menu_asks_the_home_for_that_size() {
    let (browser, handle, sizes) = mirror(SyncDeviceRole::Full, PHONE_PAGE_SIZE);
    let mut view = MirrorPageView::default();
    frame(&browser, &mut view, IDLE);
    assert!(click_choice("Desktop", |ui| rows(ui, &mut view)));
    assert_eq!(view.choice(), MirrorPageSize::Desktop);
    frame(&browser, &mut view, IDLE);
    assert_eq!(sent(&sizes), [DESKTOP_PAGE_SIZE]);
    let texts = texts_of(|ui| {
        rows(ui, &mut view);
    });
    assert!(
        texts
            .iter()
            .any(|text| text == "Asking the home for 1280 \u{d7} 800\u{2026}"),
        "{texts:?}"
    );
    handle.apply_meta(home_meta(DESKTOP_PAGE_SIZE, RESIZABLE));
    frame(&browser, &mut view, IDLE);
    assert!(
        !click_choice("Desktop", |ui| rows(ui, &mut view)),
        "a click on the size in effect changes nothing"
    );
    assert_eq!(sent(&sizes), [DESKTOP_PAGE_SIZE]);
}

#[test]
fn the_section_names_a_size_from_another_device_and_has_no_choice_for_a_fixed_page() {
    let (browser, handle, _sizes) = mirror(SyncDeviceRole::Full, PHONE_PAGE_SIZE);
    let mut view = MirrorPageView::default();
    let texts = texts_of(|ui| {
        rows(ui, &mut view);
    });
    assert!(texts.iter().any(|text| text == NOT_PUBLISHED), "{texts:?}");

    frame(&browser, &mut view, IDLE);
    let texts = texts_of(|ui| {
        rows(ui, &mut view);
    });
    for expected in [
        "PAGE SIZE",
        "Fit this panel",
        "Phone",
        "Desktop",
        "Phone size (390 \u{d7} 844), set on another device",
        MirrorPageSize::FitPanel.hint(),
    ] {
        assert!(
            texts.iter().any(|text| text == expected),
            "missing {expected:?} in {texts:?}"
        );
    }

    handle.apply_meta(home_meta(PHONE_PAGE_SIZE, SyncBrowserViewportControl::Fixed));
    frame(&browser, &mut view, CLICKED);
    let texts = texts_of(|ui| {
        rows(ui, &mut view);
    });
    assert!(
        texts
            .iter()
            .any(|text| text.starts_with("The home keeps this page at 390 \u{d7} 844.")),
        "{texts:?}"
    );
    assert!(
        !texts.iter().any(|text| text == "Desktop"),
        "no dead choices: {texts:?}"
    );
    assert!(!view.offers_takeover());
}

#[test]
fn the_line_under_the_toolbar_takes_the_size_back_with_one_click() {
    let (browser, _handle, sizes) = mirror(SyncDeviceRole::Full, PHONE_PAGE_SIZE);
    let mut view = MirrorPageView::default();
    let texts = texts_of(|ui| {
        takeover_line(ui, &mut view, true);
    });
    assert_eq!(texts, NO_TEXT, "no line before the home published a size");
    frame(&browser, &mut view, IDLE);
    let texts = texts_of(|ui| {
        takeover_line(ui, &mut view, true);
    });
    assert_eq!(
        texts,
        ["Phone size (390 \u{d7} 844), set on another device", "Fit this panel"]
    );
    assert!(click_choice("Fit this panel", |ui| takeover_line(ui, &mut view, true)));
    frame(&browser, &mut view, IDLE);
    let requests = sent(&sizes);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0, BODY.0);
    assert!(
        requests[0].1 > BODY.1,
        "the body gets the height of the line back: {requests:?}"
    );
    let texts = texts_of(|ui| {
        takeover_line(ui, &mut view, true);
    });
    assert_eq!(texts, NO_TEXT, "the line goes away after the click");
}

#[test]
fn a_home_that_does_not_report_its_size_still_gets_the_size_of_the_panel() {
    let (browser, handle, sizes) = mirror(SyncDeviceRole::Full, PHONE_PAGE_SIZE);
    handle.apply_meta(home_meta((1_280, 800), SyncBrowserViewportControl::Unspecified));
    let mut view = MirrorPageView::default();
    frame(&browser, &mut view, IDLE);
    assert!(!view.offers_takeover(), "an old size is not named");
    frame(&browser, &mut view, CLICKED);
    frame(&browser, &mut view, FOCUSED);
    assert_eq!(sent(&sizes), [BODY]);
    let texts = texts_of(|ui| {
        rows(ui, &mut view);
    });
    assert!(texts.iter().any(|text| text == UNREPORTED), "{texts:?}");
    assert!(click_choice("Phone", |ui| rows(ui, &mut view)));
    frame(&browser, &mut view, FOCUSED);
    assert_eq!(sent(&sizes), [BODY, PHONE_PAGE_SIZE]);
}

#[test]
fn a_panel_that_comes_into_view_with_focus_after_a_click_takes_the_size() {
    let (browser, _handle, sizes) = mirror(SyncDeviceRole::Full, PHONE_PAGE_SIZE);
    let mut view = MirrorPageView::default();
    frame(&browser, &mut view, FOCUSED);
    assert_eq!(
        sent(&sizes),
        [BODY],
        "a click on a workspace shows and focuses the panel"
    );
}

#[test]
fn the_fit_size_stays_the_same_when_the_engine_notice_appears_and_goes_away() {
    use std::time::{Duration, Instant};

    use horizon_core::browser::BackendKind;
    use horizon_core::sync::SyncInputOutcome;

    use crate::browser_widget::mirror_menu::{MirrorViewState, engine_notice_line};

    let (browser, handle, sizes) = mirror(SyncDeviceRole::Full, PHONE_PAGE_SIZE);
    let mut mirror_view = MirrorViewState::default();
    let ctx = egui::Context::default();
    let canvas_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1_400.0, 900.0));

    let run_frame = |view: &mut MirrorViewState, panel_use: PanelUse| -> PageSize {
        let mut measured_body = (0, 0);
        let _ = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(canvas_rect),
                    ..egui::RawInput::default()
                },
                |ui| {
                    ui.allocate_ui(egui::vec2(1_200.0, 700.0), |ui| {
                        engine_notice_line(ui, view);
                        let remaining_h = super::rounded_height(ui.available_height());
                        measured_body = (BODY.0, remaining_h);
                        drive(ui, &browser, &mut view.page, Some(measured_body), panel_use);
                    });
                },
            )
            .discard_textures();
        measured_body
    };

    // Initial fit without a notice line.
    let body_without_notice = run_frame(&mut mirror_view, FOCUSED);
    assert_eq!(sent(&sizes), [BODY]);
    handle.apply_meta(home_meta(BODY, RESIZABLE));
    run_frame(&mut mirror_view, FOCUSED);

    // Show a taken-back notice under the toolbar: body height shrinks, but the
    // fit size stays identical so the home gets no resize request.
    let now = Instant::now();
    mirror_view.engine_request_sent(BackendKind::ChromiumCdp, BackendKind::FirefoxBidi, 1, now);
    mirror_view.settle_engine_switch(SyncInputOutcome::Delivered, "", now);
    let _ = mirror_view.advance_engine_state(Some(BackendKind::FirefoxBidi), now);
    let _ = mirror_view.advance_engine_state(Some(BackendKind::ChromiumCdp), now + Duration::from_secs(1));
    assert!(mirror_view.taken_back_notice().is_some());

    let body_with_notice = run_frame(&mut mirror_view, FOCUSED);
    assert!(
        body_with_notice.1 < body_without_notice.1,
        "the notice line takes vertical space from the body: {body_with_notice:?} vs {body_without_notice:?}"
    );
    assert_eq!(
        sent(&sizes),
        [BODY],
        "showing the notice line does not ask the home to resize"
    );

    // Even a new click while the notice is visible asks for the same full size.
    handle.apply_meta(home_meta(PHONE_PAGE_SIZE, RESIZABLE));
    run_frame(&mut mirror_view, FOCUSED);
    run_frame(&mut mirror_view, CLICKED);
    assert_eq!(
        sent(&sizes),
        [BODY, BODY],
        "fit size with the notice line visible matches the full panel size"
    );
    handle.apply_meta(home_meta(BODY, RESIZABLE));
    run_frame(&mut mirror_view, FOCUSED);

    // Clear the notice: body height returns, and the home still gets no resize.
    mirror_view.request_engine(BackendKind::FirefoxBidi);
    assert!(mirror_view.taken_back_notice().is_none());
    let body_after_notice = run_frame(&mut mirror_view, FOCUSED);
    assert_eq!(body_after_notice, body_without_notice);
    assert_eq!(
        sent(&sizes),
        [BODY, BODY],
        "hiding the notice line does not ask the home to resize"
    );
}
