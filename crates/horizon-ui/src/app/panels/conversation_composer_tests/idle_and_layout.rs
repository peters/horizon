use std::fmt::Write as _;
use std::time::Duration;

use egui::Event;
use horizon_core::{PanelId, PanelKind};

use super::{
    HorizonApp, IDLE_CLAUDE_TRANSCRIPT, QUESTION_SINGLE_FIXTURE, VIEWPORT, add_capturing_panel, app_with_flag, frame,
    raw_input, run_app_frame_with_input, wait_for_doc,
};

/// Simulate `window_secs` of idle time by advancing `RawInput::time` to each
/// scheduled `repaint_delay`, returning `(frame_count, immediate_repaints)`.
fn count_idle_repaints_over(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    start_time: f64,
    window_secs: f64,
) -> (usize, usize) {
    let mut t = start_time;
    for _ in 0..8 {
        let mut input = raw_input(VIEWPORT, None);
        input.time = Some(t);
        input.focused = true;
        let _ = run_app_frame_with_input(ctx, app, input);
        t += 0.05;
    }

    let window_end = t + window_secs;
    let mut frames = 0usize;
    let mut immediate = 0usize;
    while t < window_end && frames < 1000 {
        let mut input = raw_input(VIEWPORT, None);
        input.time = Some(t);
        input.focused = true;
        let output = run_app_frame_with_input(ctx, app, input);
        frames += 1;
        let delay = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |vp| vp.repaint_delay);
        if delay < Duration::from_millis(20) {
            immediate += 1;
            t += 0.016;
        } else {
            let step = delay.as_secs_f64();
            if !step.is_finite() || t + step >= window_end {
                break;
            }
            t += (step - 0.0167).max(0.016);
        }
    }
    (frames, immediate)
}

fn measure_idle_case(
    flag: bool,
    transcript: &[u8],
    prepare: impl FnOnce(&tempfile::TempDir, &egui::Context, &mut HorizonApp, PanelId),
) -> (usize, usize) {
    let (temp, ctx, mut app) = app_with_flag(flag);
    let (panel_id, _) = add_capturing_panel(&mut app, PanelKind::Claude, transcript, [40.0, 40.0], [760.0, 560.0]);
    if flag {
        let _ = wait_for_doc(&ctx, &mut app, panel_id);
    }
    prepare(&temp, &ctx, &mut app, panel_id);
    count_idle_repaints_over(&ctx, &mut app, 1.0, 10.0)
}

#[test]
fn idle_composer_repaint_counts_match_baseline_plus_caret_blink() {
    let (baseline_frames, baseline_imm) = measure_idle_case(false, IDLE_CLAUDE_TRANSCRIPT, |_, _, _, _| {});
    let (focused_empty_frames, focused_empty_imm) = measure_idle_case(true, IDLE_CLAUDE_TRANSCRIPT, |_, _, _, _| {});
    let (focused_draft_frames, focused_draft_imm) =
        measure_idle_case(true, IDLE_CLAUDE_TRANSCRIPT, |_, ctx, app, _| {
            let _ = frame(ctx, app, vec![Event::Text("Draft line one\nDraft line two".to_owned())]);
        });
    let (unfocused_frames, unfocused_imm) = measure_idle_case(true, IDLE_CLAUDE_TRANSCRIPT, |_, ctx, app, panel_id| {
        if let Some(composer) = app.panel_render_caches.conversation_composers.get_mut(&panel_id) {
            composer.release_focus(ctx);
        }
    });
    let q_bytes = QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n");
    let (question_frames, question_imm) = measure_idle_case(true, q_bytes.as_bytes(), |_, _, _, _| {});
    let (attach_frames, attach_imm) = measure_idle_case(true, IDLE_CLAUDE_TRANSCRIPT, |temp, _, app, panel_id| {
        let file_path = temp.path().join("tide-notes.txt");
        std::fs::write(&file_path, "tide data").expect("write");
        let composer = app
            .panel_render_caches
            .conversation_composers
            .entry(panel_id)
            .or_default();
        let _ = crate::app::conversation_composer::stage_ready_attachment(composer, &file_path, 9);
    });

    eprintln!(
        "10s idle repaints: baseline={baseline_frames} (imm={baseline_imm}), \
         focused_empty={focused_empty_frames} (imm={focused_empty_imm}), \
         focused_draft={focused_draft_frames} (imm={focused_draft_imm}), \
         unfocused={unfocused_frames} (imm={unfocused_imm}), \
         question={question_frames} (imm={question_imm}), \
         attachments={attach_frames} (imm={attach_imm})"
    );

    let max_imm = baseline_imm.saturating_add(4);
    for (name, imm) in [
        ("focused_empty", focused_empty_imm),
        ("focused_draft", focused_draft_imm),
        ("unfocused", unfocused_imm),
        ("question", question_imm),
        ("attachments", attach_imm),
    ] {
        assert!(
            imm <= max_imm,
            "{name} spun immediate repaints: {imm} > {max_imm} (baseline_imm={baseline_imm})"
        );
    }
    assert!(
        unfocused_frames <= baseline_frames + 4,
        "unfocused ({unfocused_frames}) must match flag-off baseline ({baseline_frames})"
    );
    let max_focused = baseline_frames + 22;
    for (name, count) in [
        ("focused_empty", focused_empty_frames),
        ("focused_draft", focused_draft_frames),
        ("question", question_frames),
        ("attachments", attach_frames),
    ] {
        assert!(count <= max_focused, "{name} {count} > {max_focused}");
    }
}

fn long_claude_transcript() -> String {
    let mut out = String::from("\x1b[?2004h");
    for idx in 1..=12 {
        let _ = write!(
            out,
            "\u{276f} Question turn {idx}: check the harbour tide table offset for Oslo.\r\n\r\n\
             \u{23fa} Turn {idx} verified: the Oslo tide table shifts by one hour on 25 October.\r\n\r\n"
        );
    }
    out.push_str(
        "────────────────────────────────────────────────────\r\n\
         ❯ \r\n\
         ────────────────────────────────────────────────────\r\n",
    );
    out
}

fn assert_list_above_composer(app: &HorizonApp, panel_id: PanelId, context: &str) {
    let conv = app
        .panel_render_caches
        .conversation_views
        .get(&panel_id)
        .expect("conv view");
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    let list_rect = conv.last_scroll_rect();
    let comp_rect = composer.last_drop_rect().expect("composer rect");
    assert!(
        list_rect.max.y <= comp_rect.min.y + 0.5,
        "{context}: conversation list ({list_rect:?}) must end above composer ({comp_rect:?})"
    );
}

#[test]
fn question_card_and_composer_growth_stay_at_tail_without_overlap() {
    let transcript = long_claude_transcript();
    let (temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        transcript.as_bytes(),
        [40.0, 40.0],
        [760.0, 520.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    for _ in 0..4 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }

    let _ = frame(
        &ctx,
        &mut app,
        vec![Event::Text("Line 1\nLine 2\nLine 3\nLine 4\nLine 5".to_owned())],
    );
    let file_path = temp.path().join("harbour.txt");
    std::fs::write(&file_path, "harbour data").expect("write");
    let composer = app
        .panel_render_caches
        .conversation_composers
        .entry(panel_id)
        .or_default();
    let _ = crate::app::conversation_composer::stage_ready_attachment(composer, &file_path, 12);
    for _ in 0..4 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    assert_list_above_composer(&app, panel_id, "composer growth");
    let conv = app
        .panel_render_caches
        .conversation_views
        .get(&panel_id)
        .expect("conv view");
    assert!(conv.is_following_tail(), "must stay at tail when composer grows");
    assert!(conv.last_jump_to_live_rect().is_none(), "no Jump to live pill");

    let q_bytes = QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n");
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(q_bytes.as_bytes());
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    for _ in 0..4 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    assert_list_above_composer(&app, panel_id, "question card open");
    let conv = app
        .panel_render_caches
        .conversation_views
        .get(&panel_id)
        .expect("conv view");
    assert!(conv.is_following_tail(), "must stay at tail when question card opens");
    assert!(
        conv.last_jump_to_live_rect().is_none(),
        "no Jump to live pill when question card opens at tail"
    );
}

#[test]
fn scrolled_up_conversation_does_not_jump_when_question_card_opens() {
    let transcript = long_claude_transcript();
    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        transcript.as_bytes(),
        [40.0, 40.0],
        [760.0, 520.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    for _ in 0..3 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("conv view")
        .set_scroll_offset_y(120.0);
    for _ in 0..4 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    let offset_before = {
        let conv = app
            .panel_render_caches
            .conversation_views
            .get(&panel_id)
            .expect("conv view");
        assert!(!conv.is_following_tail(), "scrolled-up view must not follow tail");
        conv.scroll_offset_y()
    };

    let q_bytes = QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n");
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(q_bytes.as_bytes());
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let _ = frame(&ctx, &mut app, vec![Event::Text("Line A\nLine B\nLine C".to_owned())]);
    for _ in 0..4 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    assert_list_above_composer(&app, panel_id, "scrolled up with question card");
    let conv = app
        .panel_render_caches
        .conversation_views
        .get(&panel_id)
        .expect("conv view");
    assert!(!conv.is_following_tail(), "scrolled-up state must persist");
    assert!(
        (conv.scroll_offset_y() - offset_before).abs() < 2.0,
        "visible content must not jump while scrolled up: before={offset_before} after={}",
        conv.scroll_offset_y()
    );
}
