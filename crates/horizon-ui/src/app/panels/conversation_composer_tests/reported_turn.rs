//! Grok and Pi draw their own full screen, and their hooks say what they do (`SYNC-252`). The home keeps and sends the
//! messages to them as for the other agents.

use std::time::{Duration, Instant};

use horizon_conversation::{ComposerAction, PROMPT_SUBMIT_ENTER_DELAY};
use horizon_core::agent_work::{HookEvent, TurnLedger};
use horizon_core::{PanelAgentState, PanelId, PanelKind, ReportedTurn, current_unix_millis};

use crate::terminal_widget::set_test_stop_guard_now;

use super::{CapturedWrites, HorizonApp, add_capturing_panel, app_with_flag, take_writes};

const FULL_SCREEN: &[u8] = b"\x1b[?2004h\x1b[?1049h\x1b[2J\x1b[HA screen that Horizon does not read";
const BOTH: &[u8] = b"\x1b[200~Use blue\n\nOnly the locks\x1b[201~";
const NOTHING: [Vec<u8>; 0] = [];
const KINDS: [(PanelKind, &[u8]); 2] = [(PanelKind::Grok, b"\x03"), (PanelKind::Pi, b"\x1b")];

pub(super) struct FullScreen {
    _temp: tempfile::TempDir,
    pub(super) ctx: egui::Context,
    pub(super) app: HorizonApp,
    now: Instant,
    pub(super) id: PanelId,
    pub(super) writes: CapturedWrites,
    ledger: TurnLedger,
    turns: u32,
}

impl FullScreen {
    pub(super) fn new(kind: PanelKind) -> Self {
        let (temp, ctx, mut app) = app_with_flag(true);
        let now = Instant::now();
        set_test_stop_guard_now(&ctx, Some(now));
        let (id, writes) = add_capturing_panel(&mut app, kind, FULL_SCREEN, [40.0, 40.0], [820.0, 560.0]);
        Self {
            _temp: temp,
            ctx,
            app,
            now,
            id,
            writes,
            ledger: TurnLedger::default(),
            turns: 0,
        }
    }

    fn terminal(&self) -> &horizon_core::Terminal {
        self.app
            .board
            .panel(self.id)
            .and_then(horizon_core::Panel::terminal)
            .expect("terminal")
    }

    /// The hooks of the agent report `turn` now.
    pub(super) fn reports(&mut self, turn: ReportedTurn) {
        self.turns += 1;
        let prompt_id = Some(format!("turn-{}", self.turns));
        let after = match turn {
            ReportedTurn::Works => None,
            ReportedTurn::Asks => Some("PermissionRequest"),
            ReportedTurn::Rests => Some("Stop"),
        };
        let now = current_unix_millis();
        for name in ["UserPromptSubmit"].into_iter().chain(after) {
            let event = HookEvent {
                session_id: "session".into(),
                prompt_id: prompt_id.clone(),
                hook_event_name: name.into(),
                ..HookEvent::default()
            };
            self.ledger.apply(&event, now);
        }
        let panel = self.app.board.panel(self.id).expect("panel");
        let states = self.app.attention.board_mut_for_test();
        states.observe_ledger(&panel.local_id, &self.ledger, now);
        let report = states.turn_report(&panel.local_id);
        assert_eq!(report.map(|report| report.turn), Some(turn));
        self.terminal().note_turn_report(report);
    }

    fn state(&self) -> Option<PanelAgentState> {
        self.app.live_panel_agent_state(self.id, self.now)
    }

    pub(super) fn submit(&mut self, text: &str) {
        let action = ComposerAction::Submit {
            text: text.to_owned(),
            attachments: Vec::new(),
        };
        let state = self.state().expect("state");
        self.app
            .execute_composer_actions(&self.ctx, self.id, vec![action], state);
    }

    pub(super) fn two_wait_while_it_works(&mut self) {
        self.reports(ReportedTurn::Works);
        assert_eq!(self.state(), Some(PanelAgentState::Working));
        self.submit("Use blue");
        self.submit("Only the locks");
        assert_eq!(self.after(Duration::ZERO), NOTHING);
        assert_eq!(self.waiting(), [false, false]);
    }

    /// Let `time` pass, and return what went to the agent.
    fn after(&mut self, time: Duration) -> Vec<Vec<u8>> {
        self.now += time;
        set_test_stop_guard_now(&self.ctx, Some(self.now));
        self.app.poll_delayed_composer_writes_at(&self.ctx, self.now);
        take_writes(&self.writes)
    }

    fn send_now(&mut self) -> Result<(), &'static str> {
        self.app.send_home_queue_now(&self.ctx, self.id, self.now)
    }

    /// For each message on the home, whether it waits for the person after a Stop.
    pub(super) fn waiting(&self) -> Vec<bool> {
        let entries = self.terminal().message_queue().entries();
        entries.into_iter().map(|message| message.kept).collect()
    }
}

#[test]
fn messages_to_a_full_screen_agent_wait_for_the_end_of_its_turn_and_go_out_as_one_text() {
    for (kind, _) in KINDS {
        let mut home = FullScreen::new(kind);
        assert_eq!(
            home.state(),
            Some(PanelAgentState::AlternateScreen),
            "{kind:?}: no report"
        );
        home.two_wait_while_it_works();

        home.reports(ReportedTurn::Asks);
        assert_eq!(home.after(Duration::from_secs(5)), NOTHING, "{kind:?} asks");
        assert_eq!(home.send_now(), Err("the agent waits for an answer; answer it first"));
        assert_eq!(take_writes(&home.writes), NOTHING, "{kind:?}");

        home.reports(ReportedTurn::Rests);
        assert_eq!(home.after(Duration::ZERO), [BOTH.to_vec()], "{kind:?}");
        assert_eq!(home.after(PROMPT_SUBMIT_ENTER_DELAY), [b"\r".to_vec()], "{kind:?}");
        assert_eq!(home.waiting(), [] as [bool; 0], "{kind:?}");
        assert_eq!(home.after(Duration::from_secs(5)), NOTHING, "{kind:?}: one time");
    }
}

#[test]
fn a_text_in_the_field_of_a_full_screen_agent_keeps_the_messages_back() {
    for (kind, _) in KINDS {
        let mut home = FullScreen::new(kind);
        home.two_wait_while_it_works();
        home.terminal().note_static_input(b"half a tho", 1);
        home.reports(ReportedTurn::Rests);
        assert_eq!(home.after(Duration::from_secs(5)), NOTHING, "{kind:?}");
        assert_eq!(
            home.send_now(),
            Err("the message field of the agent has text; send or delete that text first")
        );

        home.terminal().note_static_input(b"\x15", 2);
        assert_eq!(
            home.after(Duration::ZERO),
            [BOTH.to_vec()],
            "{kind:?}: the field is empty"
        );
    }
}

#[test]
fn an_enter_in_a_full_screen_agent_closes_the_gap_before_its_report() {
    let mut home = FullScreen::new(PanelKind::Pi);
    home.reports(ReportedTurn::Rests);
    assert_eq!(home.state(), Some(PanelAgentState::WaitingForInput));
    std::thread::sleep(Duration::from_millis(2));
    home.terminal().note_static_input(b"go\r", 1);
    assert_eq!(home.state(), Some(PanelAgentState::Working), "no hook ran yet");
    home.submit("Use blue");
    assert_eq!(home.after(Duration::ZERO), NOTHING);
    assert_eq!(home.waiting(), [false]);
}

#[test]
fn stop_keeps_the_messages_of_a_full_screen_agent_and_send_now_stops_it_first() {
    for (kind, stop_key) in KINDS {
        let mut home = FullScreen::new(kind);
        home.two_wait_while_it_works();
        home.app.execute_composer_actions(
            &home.ctx,
            home.id,
            vec![ComposerAction::Interrupt],
            PanelAgentState::Working,
        );
        assert_eq!(take_writes(&home.writes), [stop_key.to_vec()], "{kind:?}");
        home.reports(ReportedTurn::Rests);
        assert_eq!(home.after(Duration::from_secs(5)), NOTHING, "{kind:?}");
        assert_eq!(home.waiting(), [true, true], "{kind:?}");
        home.submit("Count the gates");
        assert_eq!(
            home.after(Duration::ZERO),
            [b"\x1b[200~Count the gates\x1b[201~".to_vec()],
            "{kind:?}: a new message goes alone"
        );

        let mut home = FullScreen::new(kind);
        home.two_wait_while_it_works();
        assert_eq!(home.send_now(), Ok(()), "{kind:?}");
        assert_eq!(take_writes(&home.writes), [stop_key.to_vec()], "{kind:?}");
        assert_eq!(home.after(Duration::from_secs(30)), NOTHING, "{kind:?}: it still works");
        home.reports(ReportedTurn::Rests);
        assert_eq!(home.after(Duration::ZERO), [BOTH.to_vec()], "{kind:?}");
    }
}
