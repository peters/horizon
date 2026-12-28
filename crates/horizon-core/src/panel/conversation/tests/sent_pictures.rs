use std::sync::Arc;
use std::time::Instant;

use horizon_conversation::{BlockBody, ConversationDocument, Node, SentPictures};

use super::super::{CONVERSATION_MIN_BUILD_INTERVAL, ConversationSource, ConversationWorker};
use super::{feed_lines, make_mirror_terminal, wait_until};
use crate::panel::{PanelId, PanelKind};

fn sent(messages: &[(&str, &str)]) -> Arc<SentPictures> {
    let mut sent = SentPictures::default();
    for (text, path) in messages {
        sent.push(text, vec![(*path).to_owned()]);
    }
    Arc::new(sent)
}

fn cards(document: &ConversationDocument) -> Vec<String> {
    let nodes = document.blocks.iter().flat_map(|block| match &block.body {
        BlockBody::Person(nodes) => nodes.as_slice(),
        _ => &[],
    });
    nodes
        .filter_map(|node| match node {
            Node::Embed(embed) => Some(embed.asset.as_str().to_owned()),
            _ => None,
        })
        .collect()
}

/// The log names the picture after the terminal shows the message, and the terminal does not
/// change then.
#[test]
fn a_picture_that_the_log_names_later_comes_without_new_terminal_output() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(24, 100, 256);
    let mut source = ConversationSource::new(PanelId(1), PanelKind::Claude);
    feed_lines(&terminal, &["", "❯ [Image #1] what is this?", "", "● A tide gauge."]);

    let mut now = Instant::now();
    source.update_at(&terminal, &worker, true, true, now);
    wait_until(
        || {
            source.poll();
            source.current().is_some()
        },
        "expected the first document",
    );
    let first = source.current().expect("document");
    assert_eq!(cards(&first), Vec::<String>::new());

    let pictures = sent(&[("[Image #1] what is this?", "/up/a.png")]);
    assert!(source.set_sent_pictures(Some(&pictures)));
    now += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, &worker, true, true, now);
    wait_until(
        || {
            source.poll();
            source
                .current()
                .is_some_and(|document| cards(&document) == ["/up/a.png"])
        },
        "expected the picture",
    );
    let second = source.current().expect("document");
    assert!(second.revision > first.revision);

    // The same pictures again are no change.
    assert!(!source.set_sent_pictures(Some(&sent(&[("[Image #1] what is this?", "/up/a.png")]))));

    // Another session of the agent has no such message, and a taken card is a new revision too.
    assert!(source.set_sent_pictures(None));
    now += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, &worker, true, true, now);
    wait_until(
        || {
            source.poll();
            source.current().is_some_and(|document| cards(&document).is_empty())
        },
        "expected no picture",
    );
    assert!(source.current().expect("document").revision > second.revision);
}
