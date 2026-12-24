//! A picture that is only a guess from a tool call is published when its file is found.

use super::*;

fn guess_block(id: u64, assets: &[&str]) -> Block {
    let nodes = assets.iter().map(|asset| {
        Node::Embed(Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new(*asset).into_guess(),
            width: 0,
            height: 0,
            fallback: (*asset).to_owned(),
        })
    });
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(nodes.collect()),
    }
}

fn block_ids(doc: &ConversationDocument) -> Vec<u64> {
    doc.blocks.iter().map(|block| block.id.0).collect()
}

fn assets(doc: &ConversationDocument, id: u64) -> Vec<String> {
    let block = doc.blocks.iter().find(|block| block.id.0 == id).expect("block");
    let BlockBody::Agent(nodes) = &block.body else {
        panic!("agent block");
    };
    let names = nodes.iter().filter_map(|node| match node {
        Node::Embed(embed) => Some(embed.asset.as_str().to_owned()),
        _ => None,
    });
    names.collect()
}

#[test]
fn a_guess_without_a_file_is_never_published() {
    let mut home = Home::new();
    let mut away = RemoteConversationState::new();
    home.subscribe(SUBSCRIBER, 0, 0);
    let blocks = vec![
        text_block(10, "Look at the other computer"),
        guess_block(20, &["on-another-computer.png"]),
        image_block(30, "sent-but-missing.png"),
    ];
    home.worker_document(worker_doc(1, blocks));
    home.step_and_apply();
    home.wait_for_jobs();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    apply_for_subscriber(&out, SUBSCRIBER, &mut away);

    assert_eq!(
        block_ids(&home.doc()),
        [10, 30],
        "a picture that the agent sent keeps its card; a guess gets none"
    );
}

#[test]
fn a_guess_is_published_with_its_size_when_the_file_is_found() {
    let mut home = Home::new();
    home.write_png("found.png", 640, 360);
    let mut away = RemoteConversationState::new();
    home.subscribe(SUBSCRIBER, 0, 0);
    let blocks = || {
        vec![
            text_block(10, "Made a chart"),
            guess_block(20, &["on-another-computer.png", "found.png"]),
        ]
    };
    home.worker_document(worker_doc(1, blocks()));
    let out = home.step();
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);
    assert_eq!(block_ids(&home.doc()), [10], "no file is known yet");

    home.wait_for_jobs();
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);
    assert_eq!(block_ids(&home.doc()), [10, 20]);
    assert_eq!(assets(&home.doc(), 20), ["found.png"]);
    assert_eq!(home.dims(20), (640, 360));
    assert_eq!(away.document().as_deref(), Some(home.doc().as_ref()));

    // The next worker output has no sizes. The found guess stays published: it does not blink.
    let mut next = blocks();
    next.push(text_block(30, "Done"));
    home.worker_document(worker_doc(2, next));
    home.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    let out = home.step();
    assert_eq!(apply_for_subscriber(&out, SUBSCRIBER, &mut away), 1);
    assert_eq!(block_ids(&home.doc()), [10, 20, 30]);
    assert_eq!(assets(&home.doc(), 20), ["found.png"]);
    assert_eq!(away.document().as_deref(), Some(home.doc().as_ref()));
}
