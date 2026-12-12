//! A fallback from Conversation view to Terminal view while the composer
//! holds a draft or keyboard focus (CONV-06).

use std::time::{Duration, Instant};

use egui::Event;
use horizon_core::{ConversationFallback, PanelId, PanelKind, PanelView};

use super::{
    CapturedWrites, HorizonApp, IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, frame, take_writes,
    wait_for_doc,
};

const ENTER_ALTERNATE_SCREEN: &[u8] = b"\x1b[?1049h\x1b[2J\x1b[Hfull-screen tide chart\r\n";
const LEAVE_ALTERNATE_SCREEN: &[u8] = b"\x1b[?1049l";

fn feed(app: &HorizonApp, panel_id: PanelId, bytes: &[u8]) {
    app.board
        .panel(panel_id)
        .and_then(|panel| panel.terminal())
        .expect("terminal panel")
        .feed_static_bytes(bytes);
}

fn draft_text(app: &HorizonApp, panel_id: PanelId) -> String {
    app.panel_render_caches.conversation_composers[&panel_id]
        .draft
        .text
        .clone()
}

/// Types one letter per frame without end and records each letter, so a test
/// can type before, during and after a switch that a worker thread decides.
#[derive(Default)]
struct Typist {
    typed: String,
}

impl Typist {
    fn type_one(&mut self, ctx: &egui::Context, app: &mut HorizonApp) {
        let letter = char::from(b'a' + u8::try_from(self.typed.len() % 26).expect("letter index"));
        self.typed.push(letter);
        let _ = frame(ctx, app, vec![Event::Text(letter.to_string())]);
    }

    fn type_many(&mut self, ctx: &egui::Context, app: &mut HorizonApp, count: usize) {
        for _ in 0..count {
            self.type_one(ctx, app);
        }
    }
}

/// Runs frames until the panel reports `fallback`. With a typist, each frame
/// carries one typed letter, so typing continues while the switch happens.
fn run_until_fallback(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    panel_id: PanelId,
    mut typist: Option<&mut Typist>,
    fallback: Option<ConversationFallback>,
) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for {fallback:?}");
        match typist.as_deref_mut() {
            Some(typist) => typist.type_one(ctx, app),
            None => {
                let _ = frame(ctx, app, Vec::new());
            }
        }
        if app
            .board
            .panel(panel_id)
            .is_some_and(|panel| panel.conversation().fallback_reason() == fallback)
        {
            return;
        }
        std::thread::yield_now();
    }
}

fn assert_no_agent_bytes(writes: &CapturedWrites, when: &str) {
    let written = take_writes(writes);
    assert!(
        written.is_empty(),
        "{when}: the agent must receive 0 bytes, received {written:?}"
    );
}

#[test]
fn fallback_mid_word_keeps_draft_and_writes_nothing_to_agent() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let _ = take_writes(&writes);

    let mut typist = Typist::default();
    typist.type_many(&ctx, &mut app, 4);
    assert_eq!(draft_text(&app, panel_id), "abcd");

    feed(&app, panel_id, ENTER_ALTERNATE_SCREEN);
    run_until_fallback(
        &ctx,
        &mut app,
        panel_id,
        Some(&mut typist),
        Some(ConversationFallback::AlternateScreen),
    );
    typist.type_many(&ctx, &mut app, 12);

    assert_no_agent_bytes(&writes, "typing through a fallback");
    assert_eq!(draft_text(&app, panel_id), typist.typed);
    assert!(
        app.panel_render_caches.conversation_composers[&panel_id].has_focus(&ctx),
        "the kept composer must hold keyboard focus during the fallback"
    );

    // Conversation view returns: the composer and the draft are still there.
    feed(&app, panel_id, LEAVE_ALTERNATE_SCREEN);
    run_until_fallback(&ctx, &mut app, panel_id, None, None);
    typist.type_many(&ctx, &mut app, 3);
    assert_no_agent_bytes(&writes, "typing after Conversation view returned");
    assert_eq!(draft_text(&app, panel_id), typist.typed);
}

#[test]
fn conversation_tab_after_a_terminal_tab_shows_the_hidden_composer_again() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let mut typist = Typist::default();
    typist.type_many(&ctx, &mut app, 3);
    feed(&app, panel_id, ENTER_ALTERNATE_SCREEN);
    run_until_fallback(
        &ctx,
        &mut app,
        panel_id,
        None,
        Some(ConversationFallback::AlternateScreen),
    );

    // The person clicks into the terminal, then uses the two tabs.
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .hide_in_fallback(&ctx);
    let _ = frame(&ctx, &mut app, Vec::new());
    app.set_panel_conversation_view(&ctx, panel_id, PanelView::Terminal);
    let _ = frame(&ctx, &mut app, Vec::new());
    app.set_panel_conversation_view(&ctx, panel_id, PanelView::Conversation);
    for _ in 0..3 {
        let _ = frame(&ctx, &mut app, Vec::new());
    }
    let _ = take_writes(&writes);

    typist.type_many(&ctx, &mut app, 4);
    assert_no_agent_bytes(&writes, "typing after the Conversation tab showed the composer again");
    assert_eq!(draft_text(&app, panel_id), typist.typed);
}

#[test]
fn first_key_in_the_fallback_frame_goes_to_the_empty_composer() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(app.panel_render_caches.conversation_composers[&panel_id].has_focus(&ctx));
    let _ = take_writes(&writes);

    feed(&app, panel_id, ENTER_ALTERNATE_SCREEN);
    let mut typist = Typist::default();
    run_until_fallback(
        &ctx,
        &mut app,
        panel_id,
        Some(&mut typist),
        Some(ConversationFallback::AlternateScreen),
    );
    typist.type_many(&ctx, &mut app, 12);

    assert_no_agent_bytes(&writes, "typing into an empty composer through a fallback");
    assert_eq!(draft_text(&app, panel_id), typist.typed);
}

#[test]
fn fallback_without_draft_or_typing_gives_the_keys_to_the_terminal() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let _ = take_writes(&writes);

    feed(&app, panel_id, ENTER_ALTERNATE_SCREEN);
    run_until_fallback(
        &ctx,
        &mut app,
        panel_id,
        None,
        Some(ConversationFallback::AlternateScreen),
    );
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = take_writes(&writes);

    let _ = frame(&ctx, &mut app, vec![Event::Text("q".to_owned())]);
    assert_eq!(take_writes(&writes), vec![b"q".to_vec()]);
    assert!(draft_text(&app, panel_id).is_empty());
}
