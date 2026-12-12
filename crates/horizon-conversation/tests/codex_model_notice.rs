//! A Codex model change notice is a status of the session. It does not start
//! a conversation, and it is not a reply before the first turn (CONV-73).

use horizon_conversation::document::build;
use horizon_conversation::reader::{TerminalLines, read};
use horizon_conversation::{AgentKind, BlockBody};

const NOTICE: &str = "\x1b[2m• \x1b[0mModel changed to gpt-6-luna medium for Plan mode.";

fn start_screen() -> Vec<String> {
    [
        "",
        "  >_ \x1b[1mOpenAI Codex\x1b[0;2m (v0.177.0)\x1b[0m",
        "     \x1b[2m/home/demo/tide-pool\x1b[0m",
        "",
        "  \x1b[1mTip:\x1b[0m Describe a task to start.",
        "",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn composer() -> Vec<String> {
    [
        "",
        "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m",
        "",
        "  GPT-6-Luna medium · /home/demo/tide-pool",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn lines(parts: &[Vec<String>]) -> TerminalLines {
    let raw: Vec<String> = parts.concat();
    TerminalLines::from_raw_lines(0, &raw)
}

#[test]
fn model_change_notice_alone_does_not_start_a_conversation() {
    let input = lines(&[start_screen(), vec![NOTICE.to_owned()], composer()]);
    let doc = read(AgentKind::Codex, &input);
    assert!(!doc.has_conversation_form, "a status notice is not a conversation");
    assert!(build(AgentKind::Codex, &input, None).blocks.is_empty());
}

#[test]
fn model_change_notice_before_the_first_turn_is_not_a_reply() {
    let turn = [
        "",
        "\x1b[1;2m› \x1b[0mName the three tide zones",
        "",
        "\x1b[2m• \x1b[0mThe zones are high, middle and low.",
    ]
    .map(str::to_owned)
    .to_vec();
    let input = lines(&[start_screen(), vec![NOTICE.to_owned()], turn, composer()]);
    let doc = build(AgentKind::Codex, &input, None);
    assert!(doc.has_conversation_form);
    assert!(
        matches!(doc.blocks.first().map(|block| &block.body), Some(BlockBody::Person(_))),
        "the first block is the first turn of the person: {:?}",
        doc.blocks.first()
    );
    let text = format!("{:?}", doc.blocks);
    assert!(
        !text.contains("Model changed to"),
        "the notice is not in the transcript"
    );
}

#[test]
fn model_change_notice_after_a_turn_stays_in_the_transcript() {
    let turn = [
        "",
        "\x1b[1;2m› \x1b[0mName the three tide zones",
        "",
        "\x1b[2m• \x1b[0mThe zones are high, middle and low.",
        "",
    ]
    .map(str::to_owned)
    .to_vec();
    let input = lines(&[start_screen(), turn, vec![NOTICE.to_owned()], composer()]);
    let doc = build(AgentKind::Codex, &input, None);
    assert!(format!("{:?}", doc.blocks).contains("Model changed to"));
}
