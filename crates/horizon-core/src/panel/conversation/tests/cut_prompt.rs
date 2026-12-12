//! A Codex prompt that is longer than the first lines that the panel reads
//! stays text of the person (CONV-121).

use std::time::{Duration, Instant};

use horizon_conversation::{AgentKind, BlockBody, ConversationDocument};

use super::super::{ConversationSource, ConversationWorker, PageRequestStatus};
use super::paging::{assert_contiguous_matches_one_shot, settle, step_update_and_settle};
use super::{feed_lines, make_mirror_terminal};
use crate::panel::{PanelId, PanelKind};

const BAND: &str = "\x1b[48;2;53;56;64m";
const PROMPT_ROWS: usize = 505;

fn long_prompt_turn() -> Vec<String> {
    let mut rows = vec![
        format!("{BAND}\x1b[K"),
        format!("{BAND}\x1b[K\x1b[1;2m› \x1b[22mNote\x1b[K"),
    ];
    rows.extend((0..PROMPT_ROWS).map(|n| format!("{BAND}\x1b[K  sample-{n:03}\x1b[K")));
    rows.extend([
        format!("{BAND}\x1b[K"),
        String::new(),
        "\x1b[2m• \x1b[22mDone".to_owned(),
        String::new(),
        "\x1b[1m›\x1b[22m \x1b[2mAsk Codex to do anything\x1b[22m".to_owned(),
        String::new(),
        "  GPT-6-Luna medium · /home/demo/tide-pool".to_owned(),
    ]);
    rows
}

fn text_of(document: &ConversationDocument, person: bool) -> Vec<String> {
    document
        .blocks
        .iter()
        .filter(|block| match block.body {
            BlockBody::Person(_) => person,
            BlockBody::Agent(_) => !person,
            _ => false,
        })
        .map(|block| format!("{:?}", block.body))
        .collect()
}

fn shown(source: &ConversationSource) -> ConversationDocument {
    let Some(view) = source.history_view() else {
        panic!("the panel must show a conversation");
    };
    (*view.document).clone()
}

#[test]
fn prompt_longer_than_the_first_read_is_text_of_the_person_before_and_after_older_history_loads() {
    let worker = ConversationWorker::new();
    // 200 columns give the smallest first read (500 rows).
    let terminal = make_mirror_terminal(48, 200, 4_096);
    let mut source = ConversationSource::new(PanelId(8_301), PanelKind::Codex);
    let mut clock = Instant::now();

    let rows = long_prompt_turn();
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    feed_lines(&terminal, &refs);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);

    assert_eq!(source.fallback_reason(), None);
    let first = shown(&source);
    let person = text_of(&first, true);
    assert_eq!(person.len(), 1, "{:?}", first.blocks);
    assert!(person[0].contains("sample-504") && !person[0].contains("Note"));
    let agent = text_of(&first, false);
    assert!(agent.iter().all(|text| !text.contains("sample-")), "{agent:?}");
    assert!(agent.iter().any(|text| text.contains("Done")));

    assert!(source.has_more_history_above());
    while source.request_older_page(&terminal, &worker) == PageRequestStatus::Scheduled {
        settle(&mut source, &worker);
    }
    assert_contiguous_matches_one_shot("cut prompt", AgentKind::Codex, &terminal, &source);
    let whole = shown(&source);
    let person = text_of(&whole, true);
    assert_eq!(person.len(), 1, "{:?}", whole.blocks.len());
    assert!(person[0].contains("Note") && person[0].contains("sample-000") && person[0].contains("sample-504"));
    assert!(text_of(&whole, false).iter().all(|text| !text.contains("sample-")));
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}
