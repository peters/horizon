//! A picture that is only a guess from a tool call has no row until its file is found.

use super::reserved_box::{BELOW, Rig, header_payload};
use super::*;

const ABOVE: &str = "ABOVE_PICTURE_ANCHOR_LINE";

fn doc_with(pictures: Vec<Embed>) -> ConversationDocument {
    let text = |text: &str| Node::Paragraph(vec![plain(text)]);
    let mut blocks = vec![(1, vec![text(ABOVE)])];
    if !pictures.is_empty() {
        blocks.push((2, pictures.into_iter().map(Node::Embed).collect()));
    }
    blocks.push((3, vec![text(BELOW)]));
    ConversationDocument {
        has_conversation_form: true,
        blocks: blocks
            .into_iter()
            .map(|(id, nodes)| Block {
                id: BlockId(id),
                body: BlockBody::Agent(nodes),
            })
            .collect(),
        revision: 1,
        ..ConversationDocument::default()
    }
}

fn guess(asset: &str) -> Embed {
    let mut embed = image_embed(asset, 0, 0);
    embed.asset = embed.asset.into_guess();
    embed
}

#[test]
fn a_guess_without_a_file_takes_no_space_and_paints_nothing() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let without_y = Rig::new(921).below_y(&doc_with(Vec::new()), "no picture");

    let mut rig = Rig::new(922);
    let doc = doc_with(vec![guess("remote-a.png"), guess("remote-b.png")]);
    assert_eq!(rig.below_y(&doc, "not looked up"), without_y);
    for asset in ["remote-a.png", "remote-b.png"] {
        push_outcome(&rig.script, asset, Err(ImageLoadFailure::Missing));
    }
    for _ in 0..3 {
        rig.advance(Duration::from_millis(400));
        let (y, texts) = rig.frame(&doc, BELOW);
        assert_eq!(y, Some(without_y));
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("remote") || text.contains("unavailable")),
            "a guess without a file paints no card (texts={texts:?})"
        );
    }
}

#[test]
fn a_guess_gets_its_row_when_the_file_is_found() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut rig = Rig::new(923);
    let doc = doc_with(vec![guess("remote.png"), guess("chart.png")]);
    let hidden_y = rig.below_y(&doc, "not looked up");
    push_outcome(&rig.script, "remote.png", Err(ImageLoadFailure::Missing));
    push_outcome(&rig.script, "chart.png", Ok(header_payload([1200, 800])));
    rig.below_y(&doc, "header arrived");
    let shown_y = rig.below_y(&doc, "shown");

    let mut alone = Rig::new(924);
    let sized = doc_with(vec![image_embed("chart.png", 1200, 800)]);
    let sized_y = alone.below_y(&sized, "known size");
    assert!(shown_y > hidden_y + 100.0, "the row appears ({hidden_y} -> {shown_y})");
    assert!(
        (shown_y - sized_y).abs() < 0.5,
        "the hidden guess in the same block adds no gap ({shown_y} != {sized_y})"
    );
}
