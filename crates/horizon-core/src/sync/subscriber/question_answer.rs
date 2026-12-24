//! The digit of a question card, with the name of its question (SYNC-190).
//!
//! The screen of the home can change before the digit arrives. With the name the home can tell a late digit from an
//! answer to the question that it shows then. A home without the field reads the digit as an ordinary key.

use horizon_conversation::Question;
use horizon_sync_protocol::{DEFAULT_INPUT_TTL_MS, QuestionAnswer};

use super::SyncSubscriber;
use super::input_receipt::{SyncInputDispatch, enqueue_marked_chunks};

impl SyncSubscriber {
    /// Queue `keys`, which choose `option` of `question`, and name both. `false`: nothing was queued.
    #[must_use]
    pub fn answer_question(&self, node: &str, panel: &str, question: &Question, option: usize, keys: &[u8]) -> bool {
        let Some(name) = name_of(question, option) else {
            return false;
        };
        let queued = enqueue_marked_chunks(&self.0, (node, panel), keys, DEFAULT_INPUT_TTL_MS, |input| {
            input.question_answer = Some(name.clone());
        });
        matches!(queued, Ok(SyncInputDispatch::Tracked(_)))
    }
}

/// The question and its option in the words that the home compares with its own screen.
fn name_of(question: &Question, option: usize) -> Option<QuestionAnswer> {
    Some(QuestionAnswer {
        title: question.title.clone(),
        active_tab: question.active_tab.and_then(|tab| u32::try_from(tab).ok()),
        option_label: Some(question.options.get(option)?.label.clone()),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use horizon_conversation::document::build;
    use horizon_conversation::reader::TerminalLines;
    use horizon_conversation::{AgentKind, BlockBody, DocumentLimits};
    use horizon_sync_protocol::{
        ClientInput, ClientInputPayload, ConversationQuestion, DeviceRole, RetentionPolicy,
        conversation_block_from_model, conversation_block_into_model,
    };

    use super::super::{SharedSub, SubscriberMem, SyncSubscriberCache};
    use super::*;

    macro_rules! screen {
        ($name:literal) => {
            include_str!(concat!(
                "../../../../horizon-conversation/tests/fixtures/",
                $name,
                ".txt"
            ))
        };
    }

    const CLAUDE_QUESTION: &str = screen!("terminal/q1-single-two-options");
    const CLAUDE_TWO_QUESTIONS: &str = screen!("claude-2-1-355-tabs-open");

    fn subscriber() -> SyncSubscriber {
        let policy = ("desk".to_string(), DeviceRole::Full, RetentionPolicy::default());
        SyncSubscriber(Arc::new(SharedSub::new(policy, SubscriberMem::default())), None)
    }

    /// The question of a recorded screen, as the home publishes it and as the mirror shows it.
    fn question(kind: AgentKind, screen: &str) -> (ConversationQuestion, Question) {
        let document = build(kind, &TerminalLines::from_raw_lines(0, screen.lines()), None);
        let published = conversation_block_from_model(document.blocks.last().expect("a block"));
        let mirrored = conversation_block_into_model(published.clone()).expect("a block of the home");
        let BlockBody::Question(question) = mirrored.body else {
            panic!("no question at the end of {screen}");
        };
        (published.question.expect("a question"), question)
    }

    fn take_input(sub: &SyncSubscriber) -> Option<ClientInput> {
        sub.0.lock().outbox.1.pop_front().map(|staged| staged.input)
    }

    #[test]
    fn sync_card_answer_names_its_question_and_its_option() {
        let sub = subscriber();
        let mut tabs = Vec::new();
        for (kind, screen) in [
            (AgentKind::Claude, CLAUDE_QUESTION),
            (AgentKind::Claude, CLAUDE_TWO_QUESTIONS),
            (AgentKind::Claude, screen!("claude-2-1-355-tabs-second")),
            (AgentKind::Claude, screen!("claude-2-1-355-tabs-review")),
            (AgentKind::Codex, screen!("codex-0-179-0-form")),
            (AgentKind::Codex, screen!("codex-0-179-0-form-last-of-two")),
            (AgentKind::Agy, screen!("agy-1-6-2-question")),
            (AgentKind::Agy, screen!("agy-1-6-2-two-multi-select")),
        ] {
            let (published, mirrored) = question(kind, screen);
            assert!(mirrored.options.len() > 1, "{screen}");
            for (option, shown) in published.options.iter().enumerate() {
                let digit = [b"123456789"[option]];
                assert!(sub.answer_question("home", "panel", &mirrored, option, &digit));
                let input = take_input(&sub).expect("the answer");
                assert_eq!(input.payload, Some(ClientInputPayload::RawBytes(digit.to_vec())));
                assert_eq!((&*input.target_node_id, &*input.target_panel_id), ("home", "panel"));
                assert_eq!(input.ttl_ms, DEFAULT_INPUT_TTL_MS);
                assert!(!input.direct_terminal_input && !input.submit);
                let name = QuestionAnswer {
                    title: published.title.clone(),
                    active_tab: published.active_tab,
                    option_label: Some(shown.label.clone()),
                };
                assert_eq!(input.question_answer, Some(name), "{screen}");
            }
            tabs.push(published.active_tab);
        }
        // The first question of a call has the tab 0, and the review page comes after the last question.
        assert_eq!(tabs[..5], [None, Some(0), Some(1), Some(2), None]);
    }

    #[test]
    fn sync_answer_keeps_its_name_in_the_cache_and_when_it_is_sent_again() {
        let longest = "q".repeat(DocumentLimits::MAX_TEXT_BYTES);
        let (_, mut question) = question(AgentKind::Claude, CLAUDE_TWO_QUESTIONS);
        let dir = tempfile::tempdir().expect("cache directory");
        let mut cache = SyncSubscriberCache::open(&dir.path().join("away.sqlite"), "desk", RetentionPolicy::default())
            .expect("cache");
        let sub = subscriber();
        assert!(sub.answer_question("home", "panel", &question, 1, b"2"));
        // The longest question that a mirror takes has a name that the home takes.
        question.title.clone_from(&longest);
        question.options[0].label = longest;
        assert!(sub.answer_question("home", "panel", &question, 0, b"\x1b[A1"));
        let staged: Vec<_> = sub.0.lock().outbox.1.drain(..).collect();
        let now = staged[0].input.created_at_ms;
        cache.persist_inputs(&staged, now).expect("store the answers");
        let again = cache.collect_unacked_replay(now, &[]).expect("read the answers");
        assert_eq!(again.len(), 2);
        for (sent, stored) in again.iter().zip(&staged) {
            assert!(sent.question_answer.is_some());
            assert_eq!(*sent, stored.input);
        }
    }

    #[test]
    fn sync_card_answer_is_not_queued_without_a_name_or_a_right_to_write() {
        let sub = subscriber();
        let (_, question) = question(AgentKind::Claude, CLAUDE_QUESTION);
        assert!(!sub.answer_question("home", "panel", &question, question.options.len(), b"9"));
        assert!(!sub.answer_question("home", "panel", &question, 0, b""));
        sub.0.lock().granted_role = Some(DeviceRole::ViewAndApprove);
        assert!(!sub.answer_question("home", "panel", &question, 0, b"1"));
        assert_eq!(take_input(&sub), None);
        assert_eq!(sub.input_records(), []);
    }
}
