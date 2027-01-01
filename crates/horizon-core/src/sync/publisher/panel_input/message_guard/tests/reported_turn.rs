//! A message from a device to an agent that draws its own full screen and reports its turn (SYNC-252).
use super::submit::{Ended, delivered, ended, message, paste};
use super::*;
use crate::{ReportedTurn, TurnReport, current_unix_millis};

const ASKS: &str = "the agent waits for an answer; answer it first";
const NO_FIELD: &str = "the home cannot read a message in the input field of this program; nothing was typed";

impl Home {
    fn on_full_screen(kind: PanelKind) -> Self {
        let home = Self::new(kind, "");
        home.terminal
            .feed_test_bytes(b"\x1b[?2004h\x1b[?1049h\x1b[2J\x1b[HA screen that Horizon does not read");
        home
    }

    fn reports(&self, turn: ReportedTurn) {
        self.terminal.note_turn_report(Some(TurnReport {
            turn,
            updated_at_millis: current_unix_millis(),
        }));
    }
}

/// The home types nothing, and the device sends the text and the Enter as two inputs.
fn sends_two_inputs() -> Ended {
    ended(InputOutcome::SubmitUnsupported, NO_FIELD)
}

#[test]
fn sync_message_to_a_full_screen_agent_waits_on_the_home_while_its_reported_turn_is_open() {
    for kind in [PanelKind::Grok, PanelKind::Pi] {
        let mut home = Home::on_full_screen(kind);
        assert_eq!(home.submit(&message("No report")), Some(sends_two_inputs()), "{kind:?}");

        home.reports(ReportedTurn::Works);
        assert_eq!(home.submit(&message("First")), Some(delivered()), "{kind:?}");
        assert_eq!(
            home.submit(&message("/compact")),
            Some(ended(
                InputOutcome::Refused,
                "Wait for the agent to finish before running a command.",
            )),
            "{kind:?}"
        );

        home.reports(ReportedTurn::Asks);
        assert_eq!(
            home.submit(&message("Second")),
            Some(ended(InputOutcome::Refused, ASKS)),
            "{kind:?}"
        );
        let typed = ClientInput {
            direct_terminal_input: true,
            ..message("An answer in words")
        };
        assert_eq!(
            home.submit(&typed),
            Some(sends_two_inputs()),
            "{kind:?}: the person answers"
        );

        home.reports(ReportedTurn::Rests);
        assert_eq!(home.submit(&message("Third")), Some(delivered()), "{kind:?}: behind it");
        assert_eq!(home.terminal.message_queue().previews(), ["First", "Third"], "{kind:?}");
        assert!(home.writes().is_empty(), "{kind:?}");
    }
}

#[test]
fn sync_two_inputs_still_reach_a_full_screen_agent_at_rest_and_start_its_turn() {
    for kind in [PanelKind::Grok, PanelKind::Pi] {
        let mut home = Home::on_full_screen(kind);
        home.reports(ReportedTurn::Rests);
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(home.submit(&message("Go")), Some(sends_two_inputs()), "{kind:?}");
        assert_eq!(home.send(&paste("Go")), Ok(()), "{kind:?}");
        assert_eq!(home.terminal.reported_turn(), Some(ReportedTurn::Rests), "{kind:?}");
        assert!(home.terminal.agent_field_has_text(), "{kind:?}");
        assert_eq!(home.send(b"\r"), Ok(()), "{kind:?}");
        assert_eq!(home.terminal.reported_turn(), Some(ReportedTurn::Works), "{kind:?}");
        assert!(!home.terminal.agent_field_has_text(), "{kind:?}");
        assert_eq!(
            home.submit(&message("Next")),
            Some(delivered()),
            "{kind:?}: no hook ran yet"
        );
    }
}

#[test]
fn sync_only_the_stop_key_of_a_full_screen_agent_keeps_its_messages() {
    for (kind, stop, other) in [
        (PanelKind::Grok, b"\x03".as_slice(), b"\x1b".as_slice()),
        (PanelKind::Pi, b"\x1b", b"\x03"),
    ] {
        let mut home = Home::on_full_screen(kind);
        home.reports(ReportedTurn::Works);
        assert_eq!(home.submit(&message("First")), Some(delivered()), "{kind:?}");
        assert_eq!(home.send(other), Ok(()), "{kind:?}");
        assert!(home.terminal.message_queue().has_waiting(), "{kind:?}: another command");
        assert_eq!(home.send(stop), Ok(()), "{kind:?}");
        assert_eq!(home.terminal.message_queue().len(), 1, "{kind:?}");
        assert!(!home.terminal.message_queue().has_waiting(), "{kind:?}: kept");
    }
}
