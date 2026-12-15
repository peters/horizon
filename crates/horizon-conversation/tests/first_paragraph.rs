//! The first marked row follows the same paragraph rules on both reader paths.

use horizon_conversation::AgentKind;
use horizon_conversation::reader::{RawBlockContent, ReaderLimits, TerminalLines, read};

const READERS: [(AgentKind, &str, &str); 2] = [(AgentKind::Claude, "❯ ", "⏺ "), (AgentKind::Codex, "› ", "• ")];

#[test]
fn first_pipe_row_is_bounded_in_a_reply_and_literal_in_a_prompt() {
    let full = format!("|{}", "a|".repeat(ReaderLimits::MAX_TABLE_COLUMNS));
    let wide = format!("{full}extra|");
    for (kind, person, reply) in READERS {
        let rows = [format!("{person}{wide}"), String::new(), format!("{reply}{wide}")];
        let input = TerminalLines::from_raw_lines(37, &rows);
        let doc = read(kind, &input);
        let [prompt, answer] = doc.blocks.as_slice() else {
            panic!("expected a prompt and reply from {kind:?}");
        };
        assert_eq!((prompt.id, answer.id), (37, 39));
        assert!(matches!(&prompt.content, RawBlockContent::Person { paragraphs } if paragraphs[0].text == wide));
        assert!(matches!(&answer.content, RawBlockContent::Agent { paragraphs, .. } if paragraphs[0].text == full));
    }
}

#[test]
fn repeated_code_marks_still_open_a_fence_on_the_first_row() {
    let opener = "\u{2063}\u{2063}   ~~~rs";
    for (kind, person, reply) in READERS {
        let rows = [
            format!("{person}Show code."),
            String::new(),
            format!("{reply}{opener}"),
            "      let x = true;".into(),
            "  ~~~".into(),
            "  Final".into(),
        ];
        let doc = read(kind, &TerminalLines::from_raw_lines(0, &rows));
        let RawBlockContent::Agent { paragraphs, .. } = &doc.blocks[1].content else {
            panic!("expected a reply from {kind:?}");
        };
        assert_eq!(paragraphs[0].text, format!("{opener}\n    let x = true;\n~~~"));
        assert_eq!(paragraphs[1].text, "Final");
    }
}
