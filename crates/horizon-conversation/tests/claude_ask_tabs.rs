//! Claude Code 2.1.351 still shows a question form with its tab row.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody};

const FORM: &str = include_str!("fixtures/claude-ask-tabs-2-1-351.txt");

#[test]
fn claude_2_1_351_question_form_keeps_its_tabs() {
    let doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, FORM.lines()), None);
    assert_eq!(doc.validate(), Ok(()));
    assert!(doc.permission_prompt.is_none());
    let Some(BlockBody::Question(question)) = doc.blocks.last().map(|b| &b.body) else {
        panic!("expected a question in {doc:?}");
    };
    assert_eq!(question.title, "Which color?");
    let tabs: Vec<_> = question
        .tabs
        .iter()
        .map(|tab| (tab.title.as_str(), tab.answered))
        .collect();
    assert_eq!(tabs, [("Color", false), ("Shape", false)]);
    let labels: Vec<_> = question.options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(labels, ["Blue", "Gold"]);
    assert!(question.options[0].selected);
    assert!(question.allow_free_text && !question.multi_select);
}
