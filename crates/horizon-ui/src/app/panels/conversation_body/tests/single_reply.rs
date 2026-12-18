use horizon_core::sync::{SyncDeviceRole, SyncPanelKind};
use horizon_core::{PanelId, Terminal};
use tempfile::TempDir;

use super::start_home_with_live_agent;
use crate::app::HorizonApp;
use crate::app::test_support::{drawn_texts, raw_input};
use crate::test_egui::DiscardTextures;

mod zoom;

fn single_reply_fixture(
    ctx: &egui::Context,
    kind: SyncPanelKind,
    replay: &[u8],
    role: SyncDeviceRole,
) -> (
    TempDir,
    horizon_core::sync::SyncHomeService,
    Terminal,
    HorizonApp,
    PanelId,
    horizon_core::sync::SyncBoardSummary,
) {
    use horizon_core::sync::SyncAttention;
    let (tmp, mut app) = crate::app::test_support::test_app();
    app.template_config.features.conversation_view = true;
    let (home, sub, term) = start_home_with_live_agent(&tmp, replay, kind, role);
    let mut summary = sub.board_summary().expect("board with the subscribed panel");
    let remote = &mut summary.panels[0];
    remote.active_prompt_id = "question:1".into();
    remote.active_prompt_label = horizon_core::SYNC_PROMPT_LABEL_QUESTION.into();
    remote.attention = SyncAttention::NeedsYou as i32;
    (remote.position_x, remote.position_y, remote.width, remote.height) = (40.0, 40.0, 840.0, 600.0);
    app.sync.set_test_subscriber(sub);
    app.reconcile_summary_for_test(ctx, "dev-away", &summary);
    let id = app
        .board
        .panels
        .iter()
        .find(|p| app.sync.is_mirror_panel(p.id))
        .expect("mirror")
        .id;
    app.board
        .panel_mut(id)
        .expect("panel")
        .set_view(horizon_core::PanelView::Conversation);
    app.board.focus(id);
    app.canvas_view = horizon_core::CanvasViewState::default();
    app.panel_render_caches
        .conversation_composers
        .entry(id)
        .or_default()
        .draft
        .text = "garden-composer".into();
    *app.sync.prompt_reply_draft_mut(id) = "garden-reply".into();
    (tmp, home, term, app, id, summary)
}

fn single_reply_frame(ctx: &egui::Context, app: &mut HorizonApp, full_screen: bool) -> Vec<String> {
    let mut texts = Vec::new();
    for _ in 0..3 {
        let output = ctx
            .run_ui(raw_input([1280.0, 820.0], None), |ui| {
                if full_screen {
                    app.render_fullscreen_panel(ui, false);
                } else {
                    app.render_panels(ui.ctx());
                }
            })
            .discard_textures();
        texts = drawn_texts(&output).into_iter().map(|t| t.text).collect();
    }
    texts
}

fn assert_single_reply(role: SyncDeviceRole) {
    use horizon_core::{PanelView, SYNC_PROMPT_LABEL_INPUT, SYNC_PROMPT_LABEL_PERMISSION};
    let ctx = egui::Context::default();
    let replay = "❯ What colour?\r\n\r\n⏺ Pick a colour.\r\n";
    let (_tmp, _home, _term, mut app, id, mut summary) =
        single_reply_fixture(&ctx, SyncPanelKind::Claude, replay.as_bytes(), role);
    let full = role == SyncDeviceRole::Full;
    for full_screen in [false, true] {
        app.fullscreen_panel = full_screen.then_some(id);
        if full_screen {
            summary.board_rev += 1;
            summary.panels[0].active_prompt_label = SYNC_PROMPT_LABEL_INPUT.into();
            summary.panels[0].prompt_detail = "Choose one\n1. Blue\n2. Yellow".into();
            app.reconcile_summary_for_test(&ctx, "dev-away", &summary);
        }
        let texts = single_reply_frame(&ctx, &mut app, full_screen);
        assert!(texts.iter().any(|t| t.contains("Pick a colour")), "{texts:?}");
        assert_eq!(texts.iter().any(|t| t == "garden-composer"), full, "{texts:?}");
        assert_eq!(texts.iter().any(|t| t == "garden-reply"), !full, "{texts:?}");
        assert_eq!(texts.iter().any(|t| t == "Send"), !full, "{texts:?}");
        if full_screen {
            assert!(texts.iter().any(|t| t == "Choose one"), "{texts:?}");
        }
        app.board.panel_mut(id).expect("panel").set_view(PanelView::Terminal);
        let texts = single_reply_frame(&ctx, &mut app, full_screen);
        assert!(texts.iter().any(|t| t == "garden-reply"), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "garden-composer"));
        app.board
            .panel_mut(id)
            .expect("panel")
            .set_view(PanelView::Conversation);
        if full && !full_screen {
            let reply_id = egui::Id::unique(("sync_prompt_reply", id.0));
            ctx.memory_mut(|mem| mem.request_focus(reply_id));
            let mut raw = raw_input([1280.0, 820.0], None);
            raw.events.push(egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: Some(egui::Key::Enter),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let _ = ctx
                .run_ui(raw, |ui| {
                    let events = ui.input(|input| input.events.clone());
                    app.terminal_keyboard_events = app.terminal_events_for_viewport(ui.ctx(), &events);
                    app.render_panels(ui.ctx());
                })
                .discard_textures();
            assert_eq!(app.sync.test_input_record_count(), 0);
            assert!(!ctx.memory(|mem| mem.has_focus(reply_id)));
        }
    }
    summary.board_rev += 1;
    summary.panels[0].active_prompt_id = "permission:2".into();
    summary.panels[0].active_prompt_label = SYNC_PROMPT_LABEL_PERMISSION.into();
    app.reconcile_summary_for_test(&ctx, "dev-away", &summary);
    let texts = single_reply_frame(&ctx, &mut app, true);
    for button in ["Deny", "Allow"] {
        assert!(texts.iter().any(|t| t == button), "{texts:?}");
    }
    assert!(texts.iter().any(|t| t == "garden-composer"));
    assert_eq!(app.sync.prompt_reply_draft_mut(id).as_str(), "");
    assert_eq!(app.sync.test_input_record_count(), 0);
}

#[test]
fn single_reply_in_full_conversation() {
    assert_single_reply(SyncDeviceRole::Full);
}

#[test]
fn single_reply_in_restricted_conversation() {
    assert_single_reply(SyncDeviceRole::ViewAndApprove);
}

#[test]
fn single_reply_keeps_the_waiting_card_and_restores_the_draft() {
    let queue = include_str!("../../../../../../horizon-conversation/tests/fixtures/codex-queued.pty")
        .split_inclusive("\x1b[?2026l")
        .next()
        .expect("waiting");
    for role in [SyncDeviceRole::Full, SyncDeviceRole::ViewAndApprove] {
        let ctx = egui::Context::default();
        let (_tmp, _home, _term, mut app, id, mut summary) =
            single_reply_fixture(&ctx, SyncPanelKind::Codex, queue.as_bytes(), role);
        let full = role == SyncDeviceRole::Full;
        let texts = single_reply_frame(&ctx, &mut app, false);
        for label in ["Which color?", "Which shape?", "Answer"] {
            assert_eq!(texts.iter().filter(|t| *t == label).count(), 1, "{texts:?}");
        }
        assert_eq!(texts.iter().any(|t| t == "garden-composer"), full);
        assert_eq!(texts.iter().any(|t| t == "garden-reply"), !full);
        assert!(!texts.iter().any(|t| t.contains("Make the panel taller")));
        assert_eq!(
            app.panel_render_caches.conversation_composers[&id]
                .last_drop_rect()
                .is_some(),
            full
        );

        summary.board_rev += 1;
        summary.panels[0].active_prompt_id.clear();
        app.reconcile_summary_for_test(&ctx, "dev-away", &summary);
        let texts = single_reply_frame(&ctx, &mut app, false);
        assert!(texts.iter().any(|t| t == "garden-composer"));
        assert!(!texts.iter().any(|t| t == "garden-reply"));
        assert_eq!(app.sync.prompt_reply_draft_mut(id).as_str(), "");
        assert_eq!(app.sync.test_input_record_count(), 0);
    }
}

#[test]
fn single_reply_yields_to_a_confirmed_exit_before_the_summary_refreshes() {
    use horizon_core::sync::{RemoteConversationStatus, SyncAttention, SyncConversationFallbackReason};

    let ctx = egui::Context::default();
    let replay = "❯ What colour?\r\n\r\n⏺ Pick a colour.\r\n";
    let (_tmp, home, term, mut app, id, _summary) = single_reply_fixture(
        &ctx,
        SyncPanelKind::Claude,
        replay.as_bytes(),
        SyncDeviceRole::ViewAndApprove,
    );
    let live = single_reply_frame(&ctx, &mut app, false);
    assert!(live.iter().any(|text| text == "garden-reply"));

    // The subscriber has a newer exit than the board summary used to draw Reply.
    super::publish_panel_lifecycle(&home, &term, SyncPanelKind::Claude, SyncAttention::Exited);
    super::wait_for_mirror_status(&app, |status| {
        matches!(
            status,
            RemoteConversationStatus::Fallback(SyncConversationFallbackReason::AgentExited)
        )
    });
    assert!(app.panel_prompt_state(id).is_none());
    let ended = single_reply_frame(&ctx, &mut app, false);
    assert!(ended.iter().any(|text| text == "This agent ended."));
    assert!(!ended.iter().any(|text| text == "garden-reply" || text == "Send"));
    assert_eq!(app.sync.test_input_record_count(), 0);
}

#[test]
fn short_mirror_shows_the_question_choice_and_keeps_quiet_during_resize() {
    fn shows_label(shape: &egui::Shape, clip: egui::Rect) -> bool {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == "SQLite (Recommended)" => {
                text.galley.rows.first().is_some_and(|row| {
                    let line = egui::Rect::from_min_size(text.pos + row.pos.to_vec2(), row.size);
                    clip.expand(0.5).contains_rect(line) && line.is_positive()
                })
            }
            egui::Shape::Vec(children) => children.iter().any(|child| shows_label(child, clip)),
            _ => false,
        }
    }

    let replay = include_str!("../../../../../../horizon-conversation/tests/fixtures/terminal/q4-two-questions.txt")
        .replace('\n', "\r\n");
    for role in [SyncDeviceRole::Full, SyncDeviceRole::ViewAndApprove] {
        let ctx = egui::Context::default();
        let (_tmp, _home, _term, mut app, id, _summary) =
            single_reply_fixture(&ctx, SyncPanelKind::Claude, replay.as_bytes(), role);
        app.template_config.features.zoom_text_boost = true;
        let small = [320.0, 220.0];
        // At half zoom the two header rows and a separate Reply field
        // take 213 points. Leave room for the first line below them.
        let half = if role == SyncDeviceRole::ViewAndApprove {
            [320.0, 288.0]
        } else {
            small
        };
        for (size, zoom) in [
            (small, 1.0),
            (half, 0.5),
            ([840.0, 600.0], 1.0),
            (small, 1.5),
            (small, 2.0),
            (small, 0.5),
            (small, 1.0),
        ] {
            app.canvas_view.zoom = zoom;
            app.board.panel_mut(id).expect("mirror").layout.size = size;
            let texts = single_reply_frame(&ctx, &mut app, false);
            let output = ctx
                .run_ui(raw_input([1280.0, 820.0], None), |ui| app.render_panels(ui.ctx()))
                .discard_textures();
            assert_eq!(app.sync.test_input_record_count(), 0);
            assert_eq!(
                app.panel_render_caches.conversation_composers[&id].draft.text,
                "garden-composer"
            );
            assert_eq!(
                texts.iter().any(|t| t == "garden-reply"),
                role == SyncDeviceRole::ViewAndApprove
            );
            if role == SyncDeviceRole::ViewAndApprove && size[1] < half[1] && zoom < 1.0 {
                // A seven-point strip cannot show a choice. Keep Reply
                // intact and recheck the question after zooming back in.
                continue;
            }
            assert!(
                output
                    .shapes
                    .iter()
                    .any(|clipped| shows_label(&clipped.shape, clipped.clip_rect)),
                "{role:?} {size:?} at {zoom} {texts:?}"
            );
            let painted = drawn_texts(&output);
            let title = painted
                .iter()
                .find(|label| label.text == "Which storage backend should we use for the local mirror cache?")
                .expect("full title retained");
            assert_eq!(title.cut, size[0] < 840.0, "{role:?} {title:?}");
            assert!(
                texts
                    .iter()
                    .any(|label| label.contains("Storage") && label.contains("Sync"))
            );
        }
    }
}
