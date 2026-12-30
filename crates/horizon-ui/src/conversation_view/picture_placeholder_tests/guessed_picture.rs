//! A picture that is only a guess from a tool call has no row until its file is found.

use super::super::embed::{EmbedOpenPolicy, PlaceholderEmbedPainter, UnavailableEmbedPainter};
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

/// The y of the line below the pictures, the painted texts and the time to the next frame, for a painter that has no picture cache.
fn settled_frame(
    view_id: u64,
    doc: &ConversationDocument,
    painter: &mut dyn EmbedPainter,
) -> (Option<f32>, Vec<String>, Duration) {
    let ctx = Context::default();
    let mut view = ConversationView::new(view_id);
    let mut shapes = Vec::new();
    let mut next_frame = Duration::ZERO;
    for frame in 0..4 {
        (shapes, next_frame) = run_view_frame(
            &ctx,
            &mut view,
            doc,
            painter,
            Vec2::new(760.0, 900.0),
            1.0,
            1.0 + 0.016 * f64::from(frame),
        );
    }
    let texts = collect_texts_with_colors(&shapes)
        .into_iter()
        .map(|(text, _, _)| text)
        .collect();
    (find_text_y(&shapes, BELOW), texts, next_frame)
}

#[test]
fn a_guess_takes_no_space_and_paints_nothing_when_pictures_cannot_load() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let unavailable = |reason| UnavailableEmbedPainter::new(reason, EmbedOpenPolicy::RemoteHomeOnly);
    let mut painters: [(&str, Box<dyn EmbedPainter>); 3] = [
        ("placeholder", Box::new(PlaceholderEmbedPainter)),
        (
            "unsupported",
            Box::new(unavailable(ImageLoadFailure::UnsupportedByHome)),
        ),
        ("not ready", Box::new(unavailable(ImageLoadFailure::StreamNotReady))),
    ];
    for (name, painter) in &mut painters {
        let (without_y, _, _) = settled_frame(931, &doc_with(Vec::new()), painter.as_mut());
        let guesses = doc_with(vec![guess("remote-a.png"), guess("remote-b.png")]);
        let (guess_y, texts, next_frame) = settled_frame(932, &guesses, painter.as_mut());
        assert!(without_y.is_some(), "{name}: the line below is painted");
        assert_eq!(guess_y, without_y, "{name}: a guess moves no text (texts={texts:?})");
        assert!(
            next_frame > Duration::from_secs(1),
            "{name}: a guess asks for no frame at rest ({next_frame:?})"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("remote") || text.contains("not loaded")),
            "{name}: a guess paints no card (texts={texts:?})"
        );

        let sent = doc_with(vec![image_embed("sent.png", 1200, 800)]);
        let (sent_y, _, _) = settled_frame(933, &sent, painter.as_mut());
        assert!(
            sent_y > without_y.map(|y| y + 100.0),
            "{name}: a sent picture keeps its card"
        );
    }
}
