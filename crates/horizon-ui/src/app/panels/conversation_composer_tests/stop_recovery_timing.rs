//! Deterministic frame-count and worker-poll regression tests for Stop
//! restored-prompt recovery in `HorizonApp`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_conversation::AgentInputField;
use horizon_core::{PanelKind, STOP_CLEAR_BYTE, STOP_CLEAR_OBSERVE_STEP};

use super::stop_recovery::{
    CLAUDE_STOP_A_FIXTURE, TestClock, empty_claude_screen, feed_screen, restored_fixture_bytes,
    submit_current_draft_and_enter_working,
};
use super::{add_capturing_panel, app_with_flag, frame, key_press, take_writes, wait_for_conversation, wait_for_doc};

#[test]
fn desktop_stop_recovery_clears_once_across_variable_frames_before_restore() {
    let prompt = "Write a 50-line essay about coastal kelp forests.";
    let restored = restored_fixture_bytes(CLAUDE_STOP_A_FIXTURE);

    for idle_frames in [1usize, 2, 3, 10] {
        let (_tmp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            empty_claude_screen(),
            [40.0, 40.0],
            [900.0, 700.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, panel_id);

        let _ = frame(&ctx, &mut app, vec![Event::Text(prompt.to_owned())]);
        submit_current_draft_and_enter_working(&ctx, &mut app, &mut clock, panel_id, &writes);

        let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
        assert_eq!(take_writes(&writes), vec![b"\x1b".to_vec()]);

        for _ in 0..idle_frames {
            let _ = clock.advance(Duration::from_millis(10));
            let _ = frame(&ctx, &mut app, Vec::new());
        }
        assert!(
            take_writes(&writes).is_empty(),
            "idle_frames={idle_frames}: must not clear before restored prompt appears"
        );

        let t_obs = clock.advance(Duration::from_millis(10));
        feed_screen(&app, panel_id, &restored);
        let _ = wait_for_conversation(&ctx, &mut app, panel_id, "restored input field", |conv| {
            conv.input_field().is_non_empty()
        });
        for offset_ms in [0u64, 20, 79] {
            clock.set(t_obs + Duration::from_millis(offset_ms));
            let _ = frame(&ctx, &mut app, Vec::new());
        }
        assert_eq!(
            take_writes(&writes),
            vec![vec![STOP_CLEAR_BYTE; 2]],
            "idle_frames={idle_frames}: one Stop must write the clear batch exactly once before retry step"
        );

        feed_screen(&app, panel_id, empty_claude_screen());
        let _ = wait_for_conversation(&ctx, &mut app, panel_id, "empty input field", |conv| {
            *conv.input_field() == AgentInputField::Empty
        });
        clock.set(t_obs + STOP_CLEAR_OBSERVE_STEP);
        let _ = frame(&ctx, &mut app, Vec::new());
        assert!(
            take_writes(&writes).is_empty(),
            "idle_frames={idle_frames}: no extra clear write after empty screen confirms"
        );
    }
}

#[test]
fn desktop_stop_recovery_polls_finished_empty_screen_before_retrying_clear_at_step_boundary() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    let mut clock = TestClock::new(&ctx);
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        empty_claude_screen(),
        [40.0, 40.0],
        [900.0, 700.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);

    let prompt = "Write a 50-line essay about coastal kelp forests.";
    let _ = frame(&ctx, &mut app, vec![Event::Text(prompt.to_owned())]);
    submit_current_draft_and_enter_working(&ctx, &mut app, &mut clock, panel_id, &writes);
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert_eq!(take_writes(&writes), vec![b"\x1b".to_vec()]);

    let t_obs = clock.advance(Duration::from_millis(40));
    feed_screen(&app, panel_id, &restored_fixture_bytes(CLAUDE_STOP_A_FIXTURE));
    let _ = wait_for_conversation(&ctx, &mut app, panel_id, "restored input field", |conv| {
        conv.input_field().is_non_empty()
    });
    assert_eq!(take_writes(&writes), vec![vec![STOP_CLEAR_BYTE; 2]]);

    // Queue the post-clear empty screen on the background worker and wait for the
    // worker's repaint hook without polling `ConversationSource` on the UI thread yet.
    let delivered = Arc::new(AtomicBool::new(false));
    let delivered_flag = Arc::clone(&delivered);
    feed_screen(&app, panel_id, empty_claude_screen());
    {
        let panel = app.board.panel_mut(panel_id).expect("panel");
        panel.conversation_mut().set_repaint_hook(Some(Arc::new(move || {
            delivered_flag.store(true, Ordering::Release);
        })));
        let mut submit_at = Instant::now() + Duration::from_secs(10);
        panel.update_conversation_at(&app.conversation_worker, true, true, submit_at);
        while let Some(delay) = panel.conversation().next_rebuild_delay(submit_at) {
            submit_at += delay.max(Duration::from_millis(1));
            panel.update_conversation_at(&app.conversation_worker, true, true, submit_at);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while !delivered.load(Ordering::Acquire) {
        assert!(
            Instant::now() < deadline,
            "worker did not deliver empty post-clear screen"
        );
        std::thread::yield_now();
    }
    assert!(
        app.board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .input_field()
            .is_non_empty(),
        "precondition: finished worker outcome sits unread before the frame runs"
    );

    // At the exact retry deadline, the next frame must drain the ready worker outcome
    // before calling StopPromptRecovery::observe, writing zero duplicate Ctrl-U bytes.
    clock.set(t_obs + STOP_CLEAR_OBSERVE_STEP);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(
        take_writes(&writes).is_empty(),
        "finished empty screen must complete recovery without writing a duplicate Ctrl-U batch"
    );
    assert!(
        !app.stop_prompt_recoveries
            .get(&panel_id)
            .is_some_and(horizon_core::StopPromptRecovery::is_active),
        "recovery must be inactive once the empty screen is drained"
    );
    assert_eq!(
        *app.board.panel(panel_id).expect("panel").conversation().input_field(),
        AgentInputField::Empty
    );
}
