use std::fmt::Write as _;
use std::time::{Duration, Instant};

use egui::Event;
use horizon_core::{PanelId, PanelKind};

use super::{
    HorizonApp, IDLE_CLAUDE_TRANSCRIPT, QUESTION_SINGLE_FIXTURE, VIEWPORT, add_capturing_panel, app_with_flag, frame,
    raw_input, run_app_frame_with_input, wait_for_conversation, wait_for_doc,
};
use crate::app::frame_stats::FrameStats;

/// Pump frames until background startup probes (`remote_browser_credentials`,
/// `named_secrets`, `browser_create_host`, `session_pickup`) have finished and,
/// when `panel_id` is provided, the panel has a built conversation document
/// with no throttled or in-flight worker rebuilds remaining (for example after
/// the initial terminal viewport resize bumps `content_generation`).
fn wait_for_idle_settled(ctx: &egui::Context, app: &mut HorizonApp, panel_id: Option<PanelId>) {
    if let Some(id) = panel_id {
        let _ = wait_for_doc(ctx, app, id);
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let _ = frame(ctx, app, Vec::new());
        let conversation_settled = panel_id.is_none_or(|id| {
            app.board
                .panel(id)
                .is_some_and(|panel| panel.conversation().current().is_some() && panel.conversation_is_settled())
        });
        let background_settled = !app.remote_browser_credentials.is_busy()
            && !app.named_secrets.is_busy()
            && !app.browser_create_host.io.busy()
            && !app.session_pickup.is_pending();
        if conversation_settled && background_settled {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for idle startup to settle"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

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

    // Drain any coordination jobs queued during warmup and clear wall-clock
    // backoff/frame-stats timers so the simulated 10 s window measures
    // steady-state idle repaints without wall-clock jitter.
    app.settle_browser_host_io();
    app.last_panel_output_at = None;
    app.frame_stats = FrameStats::default();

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
    // Disable the wall-clock OS window-geometry stabilizer so synthetic idle
    // frames do not count its 48 ms startup polling as immediate repaints.
    app.root_viewport_stabilizer = None;
    let (panel_id, _) = add_capturing_panel(&mut app, PanelKind::Claude, transcript, [40.0, 40.0], [760.0, 560.0]);
    let tracked_panel = flag.then_some(panel_id);
    wait_for_idle_settled(&ctx, &mut app, tracked_panel);
    prepare(&temp, &ctx, &mut app, panel_id);
    wait_for_idle_settled(&ctx, &mut app, tracked_panel);
    // Advance past whatever real wall-clock time egui recorded during setup so
    // `RawInput::time` never jumps backwards and traps egui animations.
    let start_time = ctx.input(|i| i.time) + 1.0;
    count_idle_repaints_over(&ctx, &mut app, start_time, 10.0)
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

#[test]
fn idle_slash_popup_matches_baseline() {
    let (baseline_frames, baseline_imm) = measure_idle_case(false, IDLE_CLAUDE_TRANSCRIPT, |_, _, _, _| {});
    let (focused_slash_frames, focused_slash_imm) =
        measure_idle_case(true, IDLE_CLAUDE_TRANSCRIPT, |_, ctx, app, _| {
            let _ = frame(ctx, app, vec![Event::Text("/".to_owned())]);
        });
    let (unfocused_slash_frames, unfocused_slash_imm) =
        measure_idle_case(true, IDLE_CLAUDE_TRANSCRIPT, |_, ctx, app, panel_id| {
            let _ = frame(ctx, app, vec![Event::Text("/".to_owned())]);
            if let Some(composer) = app.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                composer.release_focus(ctx);
            }
        });

    eprintln!(
        "10s slash-popup idle repaints: baseline={baseline_frames} (imm={baseline_imm}), \
         focused_slash={focused_slash_frames} (imm={focused_slash_imm}), \
         unfocused_slash={unfocused_slash_frames} (imm={unfocused_slash_imm})"
    );

    let max_imm = baseline_imm.saturating_add(4);
    assert!(
        focused_slash_imm <= max_imm,
        "focused slash popup spun immediate repaints: {focused_slash_imm} > {max_imm}"
    );
    assert!(
        unfocused_slash_imm <= max_imm,
        "unfocused slash popup spun immediate repaints: {unfocused_slash_imm} > {max_imm}"
    );
    assert!(
        unfocused_slash_frames <= baseline_frames + 4,
        "unfocused slash popup ({unfocused_slash_frames}) must match flag-off baseline ({baseline_frames})"
    );
    let max_focused = baseline_frames + 22;
    assert!(
        focused_slash_frames <= max_focused,
        "focused slash popup ({focused_slash_frames}) must match baseline + caret blink ({max_focused})"
    );
}

#[test]
fn slash_command_and_model_control_emit_exact_pty_bytes() {
    use std::time::Instant;

    use egui::{Key, Modifiers};
    use horizon_conversation::{ComposerAction, ModelInfo, PROMPT_SUBMIT_ENTER_DELAY};
    use horizon_core::PanelAgentState;

    const CLAUDE_WITH_MODEL: &[u8] = concat!(
        "\x1b[?2004h\r\n",
        " ▐▛███▛█   Claude Code v2.1.337\r\n",
        "▝▜██████▀  Opus 5.5 with medium effort · Claude Ultra\r\n",
        " ▝▝   ▝▝   /home/demo/claude\r\n\r\n",
        "\u{276f} Check harbour status.\r\n\r\n",
        "\u{23fa} All clear.\r\n\r\n",
        "────────────────────────────────────────────────────\r\n",
        "❯ \r\n",
        "────────────────────────────────────────────────────\r\n",
        "  ⏵⏵ auto mode on (shift+tab to cycle)\r\n",
    )
    .as_bytes();

    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, captured) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_WITH_MODEL,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    for _ in 0..3 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    assert_eq!(
        app.board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .model_info()
            .map(ModelInfo::display_label),
        Some("Opus 5.5 · medium".to_owned())
    );

    // Type "/st" -> popup filters to "/status", first Enter picks, second Enter submits.
    let _ = frame(&ctx, &mut app, vec![Event::Text("/st".to_owned())]);
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let _ = frame(&ctx, &mut app, vec![enter.clone()]);
    assert_eq!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .expect("composer")
            .draft
            .text,
        "/status"
    );
    assert!(
        captured.lock().expect("lock").is_empty(),
        "picking from popup must write zero PTY bytes"
    );

    let _ = frame(&ctx, &mut app, vec![enter]);
    app.poll_delayed_composer_writes_at(
        &ctx,
        Instant::now() + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(50),
    );
    assert_eq!(
        *captured.lock().expect("lock"),
        vec![b"\x1b[200~/status\x1b[201~".to_vec(), b"\r".to_vec()],
        "picked slash command must send exact bracketed paste + delayed Enter"
    );

    // Trigger OpenModelPicker -> sends exact `/model` bytes + delayed Enter.
    captured.lock().expect("lock").clear();
    app.execute_composer_actions(
        &ctx,
        panel_id,
        vec![ComposerAction::OpenModelPicker],
        PanelAgentState::WaitingForInput,
    );
    app.poll_delayed_composer_writes_at(
        &ctx,
        Instant::now() + PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(50),
    );
    assert_eq!(
        *captured.lock().expect("lock"),
        vec![b"\x1b[200~/model\x1b[201~".to_vec(), b"\r".to_vec()],
        "model control must send exact /model bracketed paste + delayed Enter"
    );
}

#[test]
fn model_switch_confirmation_and_panel_isolation_in_app() {
    use horizon_conversation::ModelInfo;

    const CLAUDE_WITH_BANNER: &[u8] = concat!(
        "\x1b[?2004h\r\n",
        " ▐▛███▛█   Claude Code v2.1.337\r\n",
        "▝▜██████▀  Opus 5.5 with medium effort · Claude Ultra\r\n",
        " ▝▝   ▝▝   /home/demo/claude\r\n\r\n",
        "\u{276f} Check harbour status.\r\n\r\n",
        "\u{23fa} All clear.\r\n\r\n",
        "────────────────────────────────────────────────────\r\n",
        "❯ \r\n",
        "────────────────────────────────────────────────────\r\n",
        "  ⏵⏵ auto mode on (shift+tab to cycle)\r\n",
    )
    .as_bytes();

    let wait_for_model = |ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, expected: Option<&str>| {
        let _ = wait_for_conversation(ctx, app, panel_id, &format!("model_info={expected:?}"), |conv| {
            conv.model_info().map(ModelInfo::display_label).as_deref() == expected
        });
    };

    let (_temp, ctx, mut app) = app_with_flag(true);
    let (panel_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_WITH_BANNER,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    wait_for_model(&ctx, &mut app, panel_id, Some("Opus 5.5 · medium"));

    // Unconfirmed `/model` command drops the chip to neutral (`None`).
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes("❯ /model sonnet\r\n".as_bytes());
    wait_for_model(&ctx, &mut app, panel_id, None);

    // Real recorded confirmation line updates the chip to `Sonnet 5.5` without stale effort.
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes("  ⎿  Set model to Sonnet 5.5 and saved as your default\r\n".as_bytes());
    wait_for_model(&ctx, &mut app, panel_id, Some("Sonnet 5.5"));

    // A second panel without a banner or confirmation does not inherit panel 1's model.
    let (other_id, _) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [820.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, other_id);
    wait_for_model(&ctx, &mut app, other_id, None);
    wait_for_model(&ctx, &mut app, panel_id, Some("Sonnet 5.5"));
}

#[test]
fn slash_popup_and_model_control_write_nothing_during_permission() {
    use horizon_conversation::{ComposerAction, PermissionPromptForm};
    use horizon_core::PanelAgentState;

    const CLAUDE_PERMISSION: &[u8] = concat!(
        "\x1b[?2004h\r\n",
        "\u{276f} Clean build_dir.\r\n\r\n",
        "  Bash command\r\n\r\n",
        "  rm -rf build_dir\r\n\r\n",
        "  Do you want to proceed?\r\n",
        "\u{276f} 1. Yes\r\n",
        "  2. Yes, and don't ask again for rm commands\r\n",
        "  3. No\r\n",
    )
    .as_bytes();

    let (_temp, ctx, mut app) = app_with_flag(true);
    let (perm_panel_id, perm_captured) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        CLAUDE_PERMISSION,
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, perm_panel_id);
    for _ in 0..3 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    let _ = frame(&ctx, &mut app, vec![Event::Text("/".to_owned())]);
    assert!(
        !app.panel_render_caches
            .conversation_composers
            .get(&perm_panel_id)
            .expect("composer")
            .slash_popup_open(),
        "slash popup must not open while a permission prompt is open"
    );
    app.execute_composer_actions(
        &ctx,
        perm_panel_id,
        vec![ComposerAction::OpenModelPicker],
        PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
            option_count: 3,
            has_default: true,
        }),
    );
    assert!(
        perm_captured.lock().expect("lock").is_empty(),
        "OpenModelPicker must write zero bytes while a permission prompt is open"
    );
}

#[test]
fn idle_permission_card_matches_baseline() {
    const PERMISSION_CLAUDE_TRANSCRIPT: &[u8] = concat!(
        "\x1b[?2004h\r\n",
        "\u{276f} Clean build_dir.\r\n\r\n",
        "\u{25cf} Checking.\r\n\r\n",
        "────────────────────────────────────────────────────\r\n",
        "Bash command\r\n\r\n",
        "  rm -rf build_dir\r\n",
        "\x1b[2m  Remove stale build output\x1b[0m\r\n\r\n",
        "Do you want to proceed?\r\n",
        "\u{276f} 1. Yes\r\n",
        "  2. No\r\n\r\n",
        "Esc to cancel\r\n",
    )
    .as_bytes();

    let (baseline_frames, baseline_imm) = measure_idle_case(false, IDLE_CLAUDE_TRANSCRIPT, |_, _, _, _| {});
    let (focused_prompt_frames, focused_prompt_imm) =
        measure_idle_case(true, PERMISSION_CLAUDE_TRANSCRIPT, |_, _, _, _| {});
    let (unfocused_prompt_frames, unfocused_prompt_imm) =
        measure_idle_case(true, PERMISSION_CLAUDE_TRANSCRIPT, |_, ctx, app, panel_id| {
            if let Some(composer) = app.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                composer.release_focus(ctx);
            }
        });
    eprintln!(
        "10s idle permission card: baseline={baseline_frames} (imm={baseline_imm}), \
         focused={focused_prompt_frames} (imm={focused_prompt_imm}), \
         unfocused={unfocused_prompt_frames} (imm={unfocused_prompt_imm})"
    );

    assert!(
        focused_prompt_imm <= baseline_imm.saturating_add(2),
        "focused permission card spun immediate repaints: {focused_prompt_imm} > {} (baseline={baseline_imm})",
        baseline_imm.saturating_add(2)
    );
    assert!(
        unfocused_prompt_imm <= baseline_imm.saturating_add(2),
        "unfocused permission card spun immediate repaints: {unfocused_prompt_imm} > {} (baseline={baseline_imm})",
        baseline_imm.saturating_add(2)
    );
    assert!(
        unfocused_prompt_frames <= baseline_frames + 4,
        "unfocused permission card idle frames ({unfocused_prompt_frames}) must match baseline ({baseline_frames})"
    );
    let max_focused = baseline_frames + 22;
    assert!(
        focused_prompt_frames <= max_focused,
        "focused permission card idle frames ({focused_prompt_frames}) must match baseline + caret blink ({max_focused})"
    );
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

    let prev_rev = app.board.panel(panel_id).expect("panel").conversation().revision();
    let q_bytes = QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n");
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(q_bytes.as_bytes());
    let _ = wait_for_conversation(
        &ctx,
        &mut app,
        panel_id,
        "conversation document with question card",
        |conv| conv.current().is_some() && conv.revision() > prev_rev,
    );
    assert!(
        horizon_core::active_question(
            app.board
                .panel(panel_id)
                .expect("panel")
                .conversation()
                .current()
                .as_deref()
        )
        .is_some(),
        "question card must be active after feeding question fixture"
    );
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

    let prev_rev = app.board.panel(panel_id).expect("panel").conversation().revision();
    let q_bytes = QUESTION_SINGLE_FIXTURE.replace('\n', "\r\n");
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(q_bytes.as_bytes());
    let _ = wait_for_conversation(
        &ctx,
        &mut app,
        panel_id,
        "conversation document with question card",
        |conv| conv.current().is_some() && conv.revision() > prev_rev,
    );
    assert!(
        horizon_core::active_question(
            app.board
                .panel(panel_id)
                .expect("panel")
                .conversation()
                .current()
                .as_deref()
        )
        .is_some(),
        "question card must be active after feeding question fixture"
    );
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

fn spawn_focus_logging_panel(app: &mut HorizonApp, temp: &tempfile::TempDir) -> (PanelId, std::path::PathBuf) {
    let transcript_path = temp.path().join("transcript.bin");
    let log_path = temp.path().join("pty-focus.bin");
    let mut transcript = Vec::from(IDLE_CLAUDE_TRANSCRIPT);
    // Enable DECSET 1004 (FOCUS_IN_OUT) just like real Claude Code and Codex do.
    transcript.extend_from_slice(b"\x1b[?1004h");
    std::fs::write(&transcript_path, &transcript).expect("write transcript");

    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let script = format!(
        "stty raw -echo; cat '{}'; exec cat > '{}'",
        transcript_path.display(),
        log_path.display()
    );
    let terminal = horizon_core::Terminal::spawn(horizon_core::TerminalSpawnOptions {
        program: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), script],
        cwd: None,
        rows: 40,
        cols: 120,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 2000,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn live PTY terminal");
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
    let panel_id = PanelId(next_id);
    let mut panel = horizon_core::Panel::from_content(
        panel_id,
        ws,
        PanelKind::Claude,
        horizon_core::PanelContent::Terminal(terminal),
    );
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = [760.0, 560.0];
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    (panel_id, log_path)
}

fn wait_for_log_growth(log_path: &std::path::Path, prev_len: usize) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let bytes = std::fs::read(log_path).unwrap_or_default();
        if bytes.len() > prev_len || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(20));
    std::fs::read(log_path).unwrap_or_default()
}

#[test]
fn focused_composer_emits_zero_pty_focus_chatter_across_frames() {
    let (temp, ctx, mut app) = app_with_flag(true);
    app.root_viewport_stabilizer = None;
    let (panel_id, log_path) = spawn_focus_logging_panel(&mut app, &temp);

    let pty_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = app.board.process_output();
        if app
            .board
            .panel(panel_id)
            .expect("panel")
            .terminal()
            .expect("terminal")
            .mode()
            .contains(alacritty_terminal::term::TermMode::FOCUS_IN_OUT)
        {
            break;
        }
        assert!(
            Instant::now() < pty_deadline,
            "timed out waiting for live PTY FOCUS_IN_OUT"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let _ = wait_for_conversation(
        &ctx,
        &mut app,
        panel_id,
        "idle conversation with focus reporting enabled",
        |conv| conv.current().is_some(),
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while !app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .is_some_and(|c| c.has_focus(&ctx))
    {
        let _ = frame(&ctx, &mut app, Vec::new());
        assert!(Instant::now() < deadline, "timed out waiting for composer focus");
        std::thread::sleep(Duration::from_millis(10));
    }

    std::thread::sleep(Duration::from_millis(30));
    let baseline = std::fs::read(&log_path).unwrap_or_default();
    for _ in 0..20 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    std::thread::sleep(Duration::from_millis(30));
    let after_steady = std::fs::read(&log_path).unwrap_or_default();
    assert_eq!(
        &after_steady[baseline.len()..],
        b"",
        "focused composer must write zero focus bytes after initial focus-in"
    );

    for _ in 0..5 {
        let mut raw = super::raw_input(super::VIEWPORT, None);
        raw.focused = false;
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(false);
        let _ = super::run_app_frame_with_input(&ctx, &mut app, raw);
    }
    let after_blur = wait_for_log_growth(&log_path, after_steady.len());
    assert_eq!(
        &after_blur[after_steady.len()..],
        b"\x1b[O",
        "window blur must emit focus-out exactly once"
    );

    for _ in 0..5 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    let after_regain = wait_for_log_growth(&log_path, after_blur.len());
    assert_eq!(
        &after_regain[after_blur.len()..],
        b"\x1b[I",
        "window focus regain must emit focus-in exactly once"
    );
}

fn pointer_step(pos: egui::Pos2, pressed: bool) -> Vec<Event> {
    let button = egui::PointerButton::Primary;
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

fn set_composer_state(ctx: &egui::Context, app: &mut HorizonApp, id: PanelId, text: &str, focused: bool) {
    let comp = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&id)
        .expect("composer");
    comp.draft.set_text(text).expect("valid");
    if focused {
        comp.request_focus();
    } else {
        comp.release_focus(ctx);
    }
}

fn assert_button_stable_across_click(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    id: PanelId,
    label: &str,
    get_rect: impl Fn(&crate::conversation_composer::ComposerWidgetState) -> Option<egui::Rect>,
) {
    let rect_now = |app: &HorizonApp| get_rect(&app.panel_render_caches.conversation_composers[&id]).expect("btn");
    let before = rect_now(app);
    let pos = before.center();
    for (phase, pressed) in [("press", true), ("release", false)] {
        let _ = frame(ctx, app, pointer_step(pos, pressed));
        let now = rect_now(app);
        assert!(
            (now.min.y - before.min.y).abs() < 0.5 && (now.max.y - before.max.y).abs() < 0.5,
            "{label}: moved on {phase} {before:?} -> {now:?}"
        );
    }
}

#[test]
fn horizon_app_focus_height_short_panel_and_press_release_stability() {
    use crate::conversation_composer::ComposerWidgetState;

    use super::{WORKING_CLAUDE_TRANSCRIPT, find_text_rect, take_writes};

    let transcript = long_claude_transcript();
    let (_temp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        transcript.as_bytes(),
        [40.0, 40.0],
        [760.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    // 1. Rest height -> click field grows immediately and keeps last row visible.
    set_composer_state(&ctx, &mut app, panel_id, "", false);
    let rest_out = frame(&ctx, &mut app, Vec::new());
    let rest_rect = app.panel_render_caches.conversation_composers[&panel_id]
        .last_drop_rect()
        .expect("rest");
    let click_pos = find_text_rect(&rest_out, "Message the agent")
        .expect("placeholder")
        .center();
    let mut click = pointer_step(click_pos, true);
    click.extend(pointer_step(click_pos, false));
    let focus_out = frame(&ctx, &mut app, click);
    let focused_rect = app.panel_render_caches.conversation_composers[&panel_id]
        .last_drop_rect()
        .expect("focused");
    assert!(focused_rect.height() > rest_rect.height() + 30.0);
    assert_list_above_composer(&app, panel_id, "after focus click");
    let last_row = find_text_rect(&focus_out, "Turn 12 verified").expect("last row visible");
    let placeholder = find_text_rect(&focus_out, "Message the agent").expect("focused placeholder");
    assert!(last_row.max.y <= placeholder.min.y);

    // 2. Send press-release keeps Send rect fixed (focused and unfocused) and submits.
    for focused in [true, false] {
        set_composer_state(&ctx, &mut app, panel_id, "Inspect harbour status", focused);
        let _ = frame(&ctx, &mut app, Vec::new());
        let _ = take_writes(&writes);
        assert_button_stable_across_click(
            &ctx,
            &mut app,
            panel_id,
            "Send",
            ComposerWidgetState::last_send_button_screen_rect,
        );
        assert!(!take_writes(&writes).is_empty());
    }

    // 3. Very short working panel (250 pt outer -> ~168 pt body): clamps focused height below 3 lines,
    //    leaves both status line and transcript visible, and keeps Stop fixed across press and release.
    let (short_id, short_writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        WORKING_CLAUDE_TRANSCRIPT,
        [40.0, -280.0],
        [420.0, 250.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, short_id);
    for focused in [true, false] {
        app.board.panel_mut(short_id).expect("panel").stop_guard_mut().reset();
        set_composer_state(&ctx, &mut app, short_id, "", focused);
        let _ = frame(&ctx, &mut app, Vec::new());
        let _ = frame(&ctx, &mut app, Vec::new());
        assert_list_above_composer(&app, short_id, "very short panel");
        let short_rect = app.panel_render_caches.conversation_composers[&short_id]
            .last_drop_rect()
            .expect("short");
        if focused {
            assert!(short_rect.height() < focused_rect.height());
        }
        assert!(
            app.panel_render_caches.conversation_views[&short_id]
                .last_scroll_rect()
                .height()
                > 0.0
        );
        let _ = take_writes(&short_writes);
        assert_button_stable_across_click(
            &ctx,
            &mut app,
            short_id,
            "Stop",
            ComposerWidgetState::last_stop_button_screen_rect,
        );
        assert_eq!(take_writes(&short_writes), vec![b"\x1b".to_vec()]);
    }
}
