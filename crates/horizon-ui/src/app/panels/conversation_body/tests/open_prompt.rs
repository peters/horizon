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
    Bash command\r\n\r\n  sleep 14\r\n  Wait for the tide\r\n\r\n\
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

    /// Opens a panel whose focused field is empty, then opens an approval at home.
    fn with_an_open_approval() -> Self {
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
            .set_test_subscriber_with_fp(sub, app.template_config.sync.fingerprint());
        let id = wait_for_live_mirror(&ctx, &mut app);
        let approval = spawn_home_terminal(APPROVAL.as_bytes());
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

        publish_panel_lifecycle(&away.home, &approval, SyncPanelKind::Claude, SyncAttention::Unspecified);
        away.home_terminals.push(approval);
        wait_for_mirror_status(&away.app, |status| {
            matches!(status, RemoteConversationStatus::Fallback(_))
        });
        let snapshot = away.app.sync.subscriber().expect("subscriber");
        let snapshot = snapshot.remote_conversation("home-node", "remote-claude-1");
        assert!(snapshot.is_some_and(|snapshot| snapshot.approval_open));
        away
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
    let _ = away.frame(vec![Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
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
