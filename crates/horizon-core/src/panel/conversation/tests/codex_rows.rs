//! State of a Codex panel while rows with other words stand below its shaded input box (CONV-339).

use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, document};

use super::super::composer::derive_agent_state;
use crate::{AgentProcessLife, PanelAgentState};

const HINTS: [&str; 6] = [
    "",
    "  tab to queue message",
    "                                                      Persistent (34s)",
    "                                                          ∞ Persistent",
    "                                                             ⚠ 4 · f2",
    "                                                   Pursuing goal (12m)",
];
const WORKING: &str = "\x1b[2m•\x1b[0m \x1b[1mWorking\x1b[0m \x1b[2m(34s • esc to interrupt)\x1b[0m\n\n";
const DONE: &str = "\x1b[2m  Worked for 34s\x1b[0m\n\n";
const APPROVAL: &str = "  Would you like to run the following command?\n  $ parcel --check\n  › 1. Yes, proceed (y)\n    \
                        2. No (esc)\n  Press enter to confirm or esc to cancel\n";
const MODELS: &str = "  Select Model and Effort\n  › 1. Sample-Model (current)\n    2. Sample-Model small\n  enter \
                      select · esc back\n";

fn shaded(text: &str) -> String {
    const COLORS: &str = "38;2;224;230;241;48;2;43;47;55m";
    format!("\x1b[0;{COLORS}{text:<80}\x1b[0m\n").replace('›', &format!("\x1b[0;1;{COLORS}›\x1b[0;{COLORS}"))
}

fn state(above: &str, draft: &str, below: &str) -> PanelAgentState {
    let (edge, draft) = (shaded(""), shaded(&format!("› {draft}")));
    let screen = format!("› Check the parcel\n\n• The parcel is ready.\n\n{above}{edge}{draft}{edge}{below}");
    let lines = TerminalLines::from_raw_lines(0, screen.lines());
    let doc = document::build(AgentKind::Codex, &lines, None);
    derive_agent_state(Some(&doc), AgentProcessLife::Alive, false)
}

#[test]
fn codex_state_does_not_depend_on_the_words_below_the_box() {
    for hint in HINTS {
        for draft in ["", "Read the list"] {
            for status in ["", "  Sample-Model persistent fast · Context 39% left\n"] {
                let below = format!("{status}{hint}");
                let name = format!("{draft:?}, {below:?}");
                assert_eq!(state(WORKING, draft, &below), PanelAgentState::Working, "{name}");
                assert_eq!(state("", draft, &below), PanelAgentState::WaitingForInput, "{name}");
                assert_eq!(state(DONE, draft, &below), PanelAgentState::WaitingForInput, "{name}");
            }
        }
    }
}

#[test]
fn codex_question_or_list_stays_open_below_the_box() {
    for draft in ["", "Read the list"] {
        for above in ["", WORKING] {
            let approval = state(above, draft, APPROVAL);
            assert!(matches!(approval, PanelAgentState::PermissionOpen(_)), "{approval:?}");
            assert_eq!(state(above, draft, MODELS), PanelAgentState::OverlayOpen);
        }
    }
}
