//! The first paint after a local document change must already have the correct tab.

use super::{
    ConversationFallback, Duration, FullOutput, HorizonApp, Instant, PanelId, PanelKind, PanelView, RuntimeState,
    SYNTHETIC_CLAUDE_TRANSCRIPT, StartupDecision, add_static_panel, collect_texts, fixture_config, frame,
    test_app_with_config_and_startup, wait_for_conversation_doc,
};

fn first_frame(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    id: PanelId,
    bytes: &[u8],
    target: Option<ConversationFallback>,
) -> FullOutput {
    let terminal = app.board.panel(id).expect("panel").terminal().expect("terminal");
    terminal.feed_static_bytes(bytes);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let output = frame(ctx, app, Vec::new());
        let panel = app.board.panel(id).expect("panel");
        assert_eq!(panel.effective_view(true), PanelView::Conversation);
        if panel.conversation().fallback_reason() == target {
            return output;
        }
        assert!(Instant::now() < deadline, "did not switch to {target:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn assert_tab(output: &FullOutput, name: &str, wide: bool) {
    let texts = collect_texts(output);
    let tab = texts.iter().find(|(t, _)| t == name).expect("tab").1;
    let selected = output.shapes.iter().any(|item| {
        let egui::Shape::Rect(shape) = &item.shape else {
            return false;
        };
        let rect = shape.rect;
        (rect.height() - 2.0).abs() < 0.1
            && (rect.center().x - tab.center().x).abs() < 3.0
            && (rect.width() - tab.width()).abs() < 5.0
            && (0.0..20.0).contains(&(tab.top() - rect.top()))
    });
    let has = |needle: &str| texts.iter().any(|(text, _)| text.contains(needle));
    let conversation = name == "Conversation";
    assert!(selected, "expected {name} to be selected on the first frame, {texts:?}");
    assert_eq!(has("Copy"), conversation, "only the document has a code block");
    if wide {
        assert_eq!(has("No conversation yet"), !conversation);
        assert_eq!(has("Auto"), conversation);
    }
}

#[test]
fn view_tab_matches_the_first_frame_of_each_local_fallback_and_return() {
    for (width, why) in [(936.0, true), (936.0, false), (380.0, true), (380.0, false)] {
        let mut config = fixture_config();
        config.features.conversation_view = true;
        config.features.conversation_why_strip = why;
        let (_temp, ctx, mut app) = test_app_with_config_and_startup(
            &config,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState::default()),
            },
        );
        let id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT);
        app.board.panel_mut(id).expect("panel").layout.size = [width, 620.0];
        let initial = wait_for_conversation_doc(&ctx, &mut app, id);
        let wide = width > 500.0;
        assert_tab(&initial, "Conversation", wide);

        let empty = first_frame(
            &ctx,
            &mut app,
            id,
            b"\x1b[2J\x1b[3J\x1b[HNo turns yet\r\n",
            Some(ConversationFallback::NoConversationForm),
        );
        assert_tab(&empty, "Terminal", wide);
        let restored = first_frame(&ctx, &mut app, id, SYNTHETIC_CLAUDE_TRANSCRIPT, None);
        assert_tab(&restored, "Conversation", wide);
    }
}

#[test]
fn first_document_waits_quietly_and_resets_when_the_reader_switches_tabs() {
    fn has_at(ctx: &egui::Context, app: &mut HorizonApp, elapsed: f64, expected: Option<&str>) {
        let mut input = super::raw_input(super::VIEWPORT, None);
        input.time = Some(elapsed);
        let output = super::run_app_frame_with_input(ctx, app, input);
        let labels = collect_texts(&output);
        let notice = labels
            .iter()
            .map(|(text, _)| text.as_str())
            .find(|label| label.contains("Loading conversation") || label.contains("Still waiting"));
        assert_eq!(notice, expected, "at {elapsed} s");
        assert!(labels.iter().all(|(label, _)| !label.contains("Starting…")));
    }

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    // Hold back the first result until a fresh worker can answer.
    app.conversation_worker.shutdown();
    let id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT);
    for (time, label) in [
        (0.0, None),
        (0.349, None),
        (0.35, Some("Loading conversation…")),
        (11.999, Some("Loading conversation…")),
        (12.0, Some("Still waiting for the conversation.")),
    ] {
        has_at(&ctx, &mut app, time, label);
    }

    assert!(app.board.panel_mut(id).expect("panel").set_view(PanelView::Terminal));
    has_at(&ctx, &mut app, 13.0, None);
    assert!(
        app.board
            .panel_mut(id)
            .expect("panel")
            .set_view(PanelView::Conversation)
    );
    has_at(&ctx, &mut app, 14.0, None);
    has_at(&ctx, &mut app, 14.4, Some("Loading conversation…"));
    app.conversation_worker = horizon_core::ConversationWorker::new();
    let output = wait_for_conversation_doc(&ctx, &mut app, id);
    assert_tab(&output, "Conversation", true);
    assert!(
        collect_texts(&output)
            .iter()
            .all(|(label, _)| !label.contains("Loading conversation"))
    );
}
