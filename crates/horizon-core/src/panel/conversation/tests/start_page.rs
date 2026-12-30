//! The empty Conversation page of an agent without a message (CONV-343).

use std::time::{Duration, Instant};

use super::{feed_lines, make_mirror_terminal, wait_until};
use crate::panel::conversation::{AgentProcessLife, ConversationFallback, ConversationSource, ConversationWorker};
use crate::terminal::Terminal;
use crate::{PanelId, PanelKind};

const RULE: &str = "────────────────────────────────────────";
const CLEAR: &str = "\x1b[2J\x1b[3J\x1b[H";

struct Agent {
    terminal: Terminal,
    worker: ConversationWorker,
    source: ConversationSource,
    clock: Instant,
}

impl Agent {
    fn new(kind: PanelKind) -> Self {
        Self {
            terminal: make_mirror_terminal(24, 100, 256),
            worker: ConversationWorker::new(),
            source: ConversationSource::new(PanelId(1), kind),
            clock: Instant::now(),
        }
    }

    /// Replace the screen, and wait until the source has read it.
    fn show(&mut self, rows: &[&str]) -> Option<ConversationFallback> {
        let first = format!("{CLEAR}{}", rows.first().copied().unwrap_or_default());
        feed_lines(
            &self.terminal,
            &[&[first.as_str()], rows.get(1..).unwrap_or_default()].concat(),
        );
        wait_until(
            || {
                self.clock += Duration::from_secs(1);
                self.source
                    .update_at(&self.terminal, &self.worker, true, true, self.clock);
                self.source.is_settled(&self.terminal)
            },
            "the source reads the screen",
        );
        self.source.fallback_reason()
    }
}

fn field(text: &str) -> Vec<String> {
    let rows = [
        "  Claude Code v2.1.358",
        "",
        RULE,
        &format!("❯\u{a0}{text}"),
        RULE,
        "  ⏵⏵ auto mode on",
    ];
    rows.map(str::to_owned).to_vec()
}

fn show_field(agent: &mut Agent, text: &str) -> Option<ConversationFallback> {
    let rows = field(text);
    agent.show(&rows.iter().map(String::as_str).collect::<Vec<_>>())
}

const TERMINAL: Option<ConversationFallback> = Some(ConversationFallback::NoConversationForm);

#[test]
fn a_ready_agent_shows_an_empty_document_until_its_first_message() {
    let mut agent = Agent::new(PanelKind::Claude);
    assert_eq!(agent.show(&["  Claude Code v2.1.358"]), TERMINAL, "the program starts");
    assert_eq!(show_field(&mut agent, ""), None);
    assert!(agent.source.shows_start_page());
    let doc = agent.source.current().expect("an empty document");
    assert!(doc.blocks.is_empty() && !doc.has_conversation_form);

    assert_eq!(
        show_field(&mut agent, "Check the tide table"),
        None,
        "the first message is in the field"
    );
    assert_eq!(agent.show(&["❯ Check the tide table", "", RULE, "❯\u{a0}", RULE]), None);
    assert!(!agent.source.shows_start_page());
    assert!(!agent.source.current().expect("document").blocks.is_empty());
}

#[test]
fn a_question_or_a_sign_in_before_the_first_message_is_not_an_empty_page() {
    let mut agent = Agent::new(PanelKind::Claude);
    let trust = [
        " Do you trust the files in this folder?",
        "",
        " ❯ 1. Yes, proceed",
        "   2. No, exit",
    ];
    let sign_in = ["  Not logged in. Log in with /login", RULE, "❯\u{a0}", RULE];
    let _ = agent.show(&trust);
    assert!(!agent.source.shows_start_page());
    assert_eq!(show_field(&mut agent, "typed before the first read"), TERMINAL);
    assert_eq!(show_field(&mut agent, ""), None);
    let _ = agent.show(&trust);
    assert!(!agent.source.shows_start_page());
    assert_eq!(agent.show(&sign_in), TERMINAL);
    assert!(agent.source.current().is_none());
}

#[test]
fn an_agent_that_ended_shows_the_terminal() {
    let mut agent = Agent::new(PanelKind::Claude);
    assert_eq!(show_field(&mut agent, ""), None);
    agent.source.process_life = AgentProcessLife::Ended;
    assert_eq!(agent.source.fallback_reason(), TERMINAL);
}

#[test]
fn a_program_without_a_known_start_shows_the_terminal() {
    assert_eq!(show_field(&mut Agent::new(PanelKind::Grok), ""), TERMINAL);
    assert_eq!(show_field(&mut Agent::new(PanelKind::OpenCode), ""), TERMINAL);
}
