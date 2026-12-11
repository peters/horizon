use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Color32, ColorImage, Event, Pos2, RawInput, vec2};
use horizon_conversation::{ComposerAction, ComposerLimits, DocumentLimits, ImageAttachmentData};

use super::{
    ComposerDropRefusal, ComposerProps, ComposerWidgetState, DroppedFileOffer, paint, run_frame, run_two_composers,
    sample_attachment,
};

#[derive(Debug)]
struct NoIoDroppedFile(PathBuf);

impl egui::DroppedFile for NoIoDroppedFile {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        Err("widget must not read dropped file bytes on the UI thread".to_owned())
    }
}

#[test]
fn host_drop_attaches_without_egui_pointer_and_paste_attaches_when_focused() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    assert_eq!(state.last_drop_rect(), None);

    // Frame 1 establishes the composer drop rect in viewport egui points and claims focus.
    let layout = run_frame(
        &ctx,
        RawInput::default(),
        &mut state,
        &ComposerProps::new("panel-attach"),
    );
    let drop_rect = state.last_drop_rect().expect("last drop rect");
    assert_eq!(layout.drop_rect, Some(drop_rect));

    // Simulate an external X11/Wayland drag: egui receives PointerGone (no pointer position)
    // and raw dropped_files, which the widget must NOT read or consume.
    let mut props = ComposerProps::new("panel-attach");
    props.pasted_image = Some(ImageAttachmentData::Rgba {
        width: 2,
        height: 2,
        pixels: vec![255; 16],
    });
    props.file_drop_hovered = true;
    let raw = RawInput {
        events: vec![Event::PointerGone],
        dropped_files: vec![Arc::new(NoIoDroppedFile(PathBuf::from("/home/demo/from-egui.png")))],
        ..RawInput::default()
    };
    let out = run_frame(&ctx, raw, &mut state, &props);
    assert_eq!(
        out.actions,
        vec![ComposerAction::AttachImage(ImageAttachmentData::Rgba {
            width: 2,
            height: 2,
            pixels: vec![255; 16],
        })],
        "widget must handle clipboard paste when focused and ignore egui raw.dropped_files"
    );
    assert!(
        ctx.input(|input| input.pointer.hover_pos().is_none() && input.pointer.interact_pos().is_none()),
        "regression precondition: egui has no pointer position"
    );

    // Host resolves the real drop position (from X11/Wayland/macOS) inside last_drop_rect
    // and offers the dropped file directly to the composer state without any egui pointer.
    let host_resolved_pos = drop_rect.center();
    assert!(
        state
            .last_drop_rect()
            .is_some_and(|rect| rect.contains(host_resolved_pos))
    );
    let offered = state
        .offer_dropped_files(&[DroppedFileOffer::with_size("/home/demo/chart.png", 4096)])
        .expect("host drop within limits");
    assert_eq!(
        offered,
        vec![ComposerAction::AttachImage(ImageAttachmentData::DroppedPath {
            path: "/home/demo/chart.png".to_owned(),
        })]
    );

    // Host-driven hover flag updates border stroke and fill color without egui pointer state.
    assert_ne!(
        paint::composer_border_stroke(false, true, true),
        paint::composer_border_stroke(false, true, false)
    );
    assert_ne!(
        paint::composer_fill_color(true, true),
        paint::composer_fill_color(true, false)
    );
    assert_eq!(paint::tile_size(), vec2(56.0, 56.0));
}

#[test]
fn two_composers_host_offers_drop_to_one_only() {
    let ctx = egui::Context::default();
    let mut state_a = ComposerWidgetState::new();
    let mut state_b = ComposerWidgetState::new();
    let props_a = ComposerProps::new("panel-a");
    let mut props_b = ComposerProps::new("panel-b");
    props_b.active = true;
    state_b.wants_initial_focus = false;

    let (init_a, init_b) = run_two_composers(
        &ctx,
        RawInput::default(),
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert!(init_a.has_focus);
    assert!(!init_b.has_focus);
    let rect_a = state_a.last_drop_rect().expect("rect A");
    let rect_b = state_b.last_drop_rect().expect("rect B");
    assert!(!rect_a.intersects(rect_b));

    // Even when egui has PointerGone and raw.dropped_files, neither composer reads them.
    let (frame_a, frame_b) = run_two_composers(
        &ctx,
        RawInput {
            events: vec![Event::PointerGone],
            dropped_files: vec![Arc::new(NoIoDroppedFile(PathBuf::from("/home/demo/ignored.png")))],
            ..RawInput::default()
        },
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert!(frame_a.actions.is_empty());
    assert!(frame_b.actions.is_empty());

    // Simulate host router hit-testing last_drop_rect() with its resolved position:
    // 1. Position over composer A -> only A receives the offered drop.
    let host_route = |pos: Pos2,
                      a: &mut ComposerWidgetState,
                      b: &mut ComposerWidgetState,
                      files: &[DroppedFileOffer]|
     -> (Vec<ComposerAction>, Vec<ComposerAction>) {
        if a.last_drop_rect().is_some_and(|rect| rect.contains(pos)) {
            (a.offer_dropped_files(files).expect("accepted by A"), Vec::new())
        } else if b.last_drop_rect().is_some_and(|rect| rect.contains(pos)) {
            (Vec::new(), b.offer_dropped_files(files).expect("accepted by B"))
        } else {
            (Vec::new(), Vec::new())
        }
    };

    let (left_drop, right_drop) = host_route(
        rect_a.center(),
        &mut state_a,
        &mut state_b,
        &[DroppedFileOffer::from_path("/home/demo/on-a.png")],
    );
    assert_eq!(
        left_drop,
        vec![ComposerAction::AttachImage(ImageAttachmentData::DroppedPath {
            path: "/home/demo/on-a.png".to_owned(),
        })]
    );
    assert!(right_drop.is_empty());

    // 2. Position over composer B (even though A has keyboard focus) -> only B receives it.
    let (left_drop, right_drop) = host_route(
        rect_b.center(),
        &mut state_a,
        &mut state_b,
        &[DroppedFileOffer::from_path("/home/demo/on-b.pdf")],
    );
    assert!(left_drop.is_empty());
    assert_eq!(
        right_drop,
        vec![ComposerAction::AttachImage(ImageAttachmentData::DroppedPath {
            path: "/home/demo/on-b.pdf".to_owned(),
        })]
    );

    // 3. Position outside both composers -> neither receives anything.
    let outside_pos = Pos2::new(450.0, 560.0);
    assert!(!rect_a.contains(outside_pos));
    assert!(!rect_b.contains(outside_pos));
    let (left_drop, right_drop) = host_route(
        outside_pos,
        &mut state_a,
        &mut state_b,
        &[DroppedFileOffer::from_path("/home/demo/outside.png")],
    );
    assert!(left_drop.is_empty());
    assert!(right_drop.is_empty());
}

#[test]
fn host_drop_refusals_over_limits_keep_draft() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let props = ComposerProps::new("panel-drop-limits");
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &props);

    state.draft.set_text("keep this draft").expect("valid");
    for i in 0..(ComposerLimits::MAX_ATTACHMENTS - 1) {
        state
            .draft
            .push_attachment(sample_attachment(&format!("att{i}.png")))
            .expect("within limit");
    }
    let expected_attachments = state.draft.attachments.clone();

    // Offering 2 files when 9 are staged exceeds MAX_ATTACHMENTS (10) -> typed refusal, draft intact.
    let too_many = state.offer_dropped_files(&[
        DroppedFileOffer::from_path("/home/demo/a.png"),
        DroppedFileOffer::from_path("/home/demo/b.png"),
    ]);
    assert_eq!(
        too_many,
        Err(ComposerDropRefusal::TooManyAttachments {
            count: ComposerLimits::MAX_ATTACHMENTS + 1,
            max: ComposerLimits::MAX_ATTACHMENTS,
        })
    );
    assert_eq!(state.draft.text, "keep this draft");
    assert_eq!(state.draft.attachments, expected_attachments);
    assert!(state.submit_error().is_some_and(|msg| msg.contains("attachment count")));

    // Offering a single file larger than MAX_ATTACHMENT_BYTES -> typed refusal, draft intact.
    let oversized_len = ComposerLimits::MAX_ATTACHMENT_BYTES + 1;
    let too_large = state.offer_dropped_files(&[DroppedFileOffer::with_size("/home/demo/huge.png", oversized_len)]);
    assert_eq!(
        too_large,
        Err(ComposerDropRefusal::AttachmentTooLarge {
            path: PathBuf::from("/home/demo/huge.png"),
            len: oversized_len,
            max: ComposerLimits::MAX_ATTACHMENT_BYTES,
        })
    );
    assert_eq!(state.draft.text, "keep this draft");
    assert_eq!(state.draft.attachments, expected_attachments);
    let next_frame = run_frame(&ctx, RawInput::default(), &mut state, &props);
    assert!(
        next_frame
            .submit_error
            .as_deref()
            .is_some_and(|msg| msg.contains("exceeds limit"))
    );

    // Offering an empty path or over-long path -> typed refusal, draft intact.
    assert_eq!(
        state.offer_dropped_files(&[DroppedFileOffer::from_path("")]),
        Err(ComposerDropRefusal::EmptyPath)
    );
    let long_path = "a".repeat(DocumentLimits::MAX_ASSET_REF_BYTES + 1);
    assert_eq!(
        state.offer_dropped_files(&[DroppedFileOffer::from_path(long_path.clone())]),
        Err(ComposerDropRefusal::InvalidAttachmentRef {
            path: PathBuf::from(long_path),
            len: DocumentLimits::MAX_ASSET_REF_BYTES + 1,
            max: DocumentLimits::MAX_ASSET_REF_BYTES,
        })
    );
    assert_eq!(state.draft.text, "keep this draft");
    assert_eq!(state.draft.attachments, expected_attachments);

    // Empty offer slice is a no-op.
    assert_eq!(state.offer_dropped_files(&[]), Ok(Vec::new()));

    // Disabled composer refuses drops and keeps draft intact.
    let mut ended = ComposerProps::new("panel-drop-limits");
    ended.process_life = horizon_core::AgentProcessLife::Ended;
    let _ = run_frame(&ctx, RawInput::default(), &mut state, &ended);
    assert_eq!(
        state.offer_dropped_files(&[DroppedFileOffer::from_path("/home/demo/ok.png")]),
        Err(ComposerDropRefusal::Disabled)
    );
    assert_eq!(state.draft.text, "keep this draft");
    assert_eq!(state.draft.attachments, expected_attachments);
}

#[test]
fn two_composers_route_clipboard_image_paste_to_focused_only() {
    let ctx = egui::Context::default();
    let mut state_a = ComposerWidgetState::new();
    let mut state_b = ComposerWidgetState::new();
    let props_a = ComposerProps::new("panel-paste-a");
    let props_b = ComposerProps::new("panel-paste-b");
    state_b.wants_initial_focus = false;

    let (init_a, init_b) = run_two_composers(
        &ctx,
        RawInput::default(),
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert!(init_a.has_focus);
    assert!(!init_b.has_focus);

    // Clipboard image paste passed to both -> only the focused composer (A) receives it.
    let img = ImageAttachmentData::Rgba {
        width: 1,
        height: 1,
        pixels: vec![10, 20, 30, 255],
    };
    let mut left_props = ComposerProps::new("panel-paste-a");
    left_props.pasted_image = Some(img.clone());
    let mut right_props = ComposerProps::new("panel-paste-b");
    right_props.pasted_image = Some(img.clone());
    let (left_paste, right_paste) = run_two_composers(
        &ctx,
        RawInput::default(),
        &mut state_a,
        &left_props,
        &mut state_b,
        &right_props,
    );
    assert_eq!(left_paste.actions, vec![ComposerAction::AttachImage(img)]);
    assert!(right_paste.actions.is_empty());

    // Real Event::PasteImage from egui-winit also goes only to the focused composer (A).
    let event_img = Arc::new(ColorImage::new(
        [1, 1],
        vec![Color32::from_rgba_unmultiplied(1, 2, 3, 255)],
    ));
    let (left_ev_paste, right_ev_paste) = run_two_composers(
        &ctx,
        RawInput {
            events: vec![Event::PasteImage(event_img)],
            ..RawInput::default()
        },
        &mut state_a,
        &props_a,
        &mut state_b,
        &props_b,
    );
    assert_eq!(
        left_ev_paste.actions,
        vec![ComposerAction::AttachImage(ImageAttachmentData::Rgba {
            width: 1,
            height: 1,
            pixels: vec![1, 2, 3, 255],
        })]
    );
    assert!(right_ev_paste.actions.is_empty());
}
