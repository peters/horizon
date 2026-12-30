//! A prompt that opens at home while a person writes on an away device
//! (CONV-102). A letter of a message must never choose an option.

use egui::{Event, Key, Modifiers, PointerButton};
use horizon_core::sync::{RemoteConversationStatus, SyncAttention, SyncDeviceRole, SyncHomeService, SyncPanelKind};
use horizon_core::{PanelId, StartupDecision, SyncMode, Terminal};
use tempfile::TempDir;

use super::{
    publish_panel_lifecycle, spawn_home_terminal, start_home_with_live_agent, wait_for_live_mirror,
    wait_for_mirror_status,
};
use crate::app::HorizonApp;
use crate::app::test_support::{
    drawn_texts, fixture_config, raw_input, run_app_frame_with_input, test_app_with_config_and_startup,
};

const REPLY: &str = "\u{276f} Wait for the tide.\r\n\r\n\u{23fa} I will wait for the tide.\r\n";
const APPROVAL: &str = "\u{276f} Wait for the tide.\r\n\r\n\u{23fa} I will wait for the tide.\r\n\r\n\
    ────────────────────────────────────────────────────\r\n\x20\
    Bash command\r\n\r\n  sleep 14\r\n  Wait for the tide\r\n\r\n\x20\
    Do you want to proceed?\r\n\u{276f} 1. Yes\r\n  2. Yes, and don't ask again for sleep\r\n  3. No\r\n\r\n\
    Esc to cancel";

struct Away {
    ctx: egui::Context,
    app: HorizonApp,
    id: PanelId,
    home: SyncHomeService,
    home_terminals: Vec<Terminal>,
    _dirs: (TempDir, TempDir),
}

impl Away {
    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let mut input = raw_input([1440.0, 960.0], None);
        input.events = events;
        run_app_frame_with_input(&self.ctx, &mut self.app, input)
    }

    fn draft(&self) -> &str {
        &self.app.panel_render_caches.conversation_composers[&self.id].draft.text
    }

    fn inputs(&self) -> usize {
        self.app.sync.test_input_record_count()
    }

    /// Opens a panel whose focused field is empty.
    fn with_a_focused_field() -> Self {
        let tmp = TempDir::new().expect("temp");
        let (home, sub, term) =
            start_home_with_live_agent(&tmp, REPLY.as_bytes(), SyncPanelKind::Claude, SyncDeviceRole::Full);
        let mut config = fixture_config();
        config.features.conversation_view = true;
        let (app_tmp, ctx, mut app) = test_app_with_config_and_startup(
            &config,
            StartupDecision::Ephemeral {
                runtime_state: Box::default(),
            },
        );
        app.template_config.sync.mode = SyncMode::Away;
        app.sync
            .set_test_subscriber_with_fp(sub, app.template_config.sync_runtime_fingerprint());
        let id = wait_for_live_mirror(&ctx, &mut app);
        let mut away = Self {
            ctx,
            app,
            id,
            home,
            home_terminals: vec![term],
            _dirs: (tmp, app_tmp),
        };
        let _ = away.frame(vec![]);
        let composers = &mut away.app.panel_render_caches.conversation_composers;
        composers.get_mut(&id).expect("composer").request_focus();
        for _ in 0..3 {
            let _ = away.frame(vec![]);
        }
        let composer = &away.app.panel_render_caches.conversation_composers[&id];
        assert!(composer.has_focus(&away.ctx), "the empty field has the keyboard");
        assert_eq!((away.draft(), away.inputs()), ("", 0));
        away
    }

    /// Opens an approval at home. The next frame is the first one that shows it.
    fn open_an_approval(&mut self) {
        let approval = spawn_home_terminal(APPROVAL.as_bytes());
        publish_panel_lifecycle(&self.home, &approval, SyncPanelKind::Claude, SyncAttention::Unspecified);
        self.home_terminals.push(approval);
        wait_for_mirror_status(&self.app, |status| {
            matches!(status, RemoteConversationStatus::Fallback(_))
        });
        let snapshot = self.app.sync.subscriber().expect("subscriber");
        let snapshot = snapshot.remote_conversation("home-node", "remote-claude-1");
        assert!(snapshot.is_some_and(|snapshot| snapshot.approval_open));
    }

    fn with_an_open_approval() -> Self {
        let mut away = Self::with_a_focused_field();
        away.open_an_approval();
        away
    }
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn a_message_typed_after_an_approval_opened_never_answers_it() {
    let mut away = Away::with_an_open_approval();
    for _ in 0..3 {
        let _ = away.frame(vec![]);
    }
    for letter in ["1", "y", "p"] {
        let _ = away.frame(vec![Event::Text(letter.into())]);
    }
    assert_eq!(away.inputs(), 0, "no letter reaches the approval");
    assert_eq!(away.draft(), "1yp");
}

#[test]
fn the_next_message_after_a_send_into_an_open_approval_stays_a_draft() {
    let mut away = Away::with_an_open_approval();
    let _ = away.frame(vec![Event::Text("first".into())]);
    let _ = away.frame(vec![key(Key::Enter)]);
    for _ in 0..3 {
        let _ = away.frame(vec![]);
    }
    let sent = away.inputs();
    for letter in ["1", "y", "p"] {
        let _ = away.frame(vec![Event::Text(letter.into())]);
    }
    assert_eq!(
        away.inputs(),
        sent,
        "no letter of the next message reaches the approval"
    );
    assert!(away.draft().ends_with("1yp"), "{:?}", away.draft());
}

#[test]
fn a_click_into_the_terminal_lets_the_person_answer_the_approval() {
    let mut away = Away::with_an_open_approval();
    let _ = away.frame(vec![]);
    let texts = drawn_texts(&away.frame(vec![]));
    assert!(
        texts.iter().any(|text| text
            .text
            .starts_with("The agent waits for an approval in the terminal.")),
        "{texts:?}"
    );
    let rect = away.app.panel_screen_rects[&away.id];
    let pos = rect.center();
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = away.frame(vec![Event::PointerMoved(pos), button(true)]);
    let _ = away.frame(vec![button(false)]);
    let before = away.inputs();
    let _ = away.frame(vec![Event::Text("1".into())]);
    assert_eq!(
        away.inputs(),
        before + 1,
        "the terminal has the keyboard after the click"
    );
    assert_eq!(away.draft(), "");
}

#[test]
fn text_of_one_slow_frame_keeps_its_order_when_an_approval_opens() {
    let mut away = Away::with_a_focused_field();
    let _ = away.frame(vec![
        key(Key::T),
        Event::Text("t".into()),
        key(Key::I),
        Event::Text("i".into()),
        key(Key::D),
        Event::Text("d".into()),
    ]);
    away.open_an_approval();
    for letter in ["e", "s"] {
        let _ = away.frame(vec![Event::Text(letter.into())]);
    }
    assert_eq!(away.draft(), "tides");
    assert_eq!(away.inputs(), 0);
}

#[test]
fn text_and_enter_of_one_frame_send_the_complete_message_from_the_docked_field() {
    let mut away = Away::with_an_open_approval();
    let _ = away.frame(vec![Event::Text("Check".into())]);
    let _ = away.frame(vec![Event::Text(" the tide".into()), key(Key::Enter)]);
    assert_eq!((away.draft(), away.inputs()), ("Check the tide", 0));
    let _ = away.frame(vec![]);
    assert!(away.inputs() > 0, "Enter sends the message on its own frame");
    assert_ne!(away.draft(), " the tide");
}
