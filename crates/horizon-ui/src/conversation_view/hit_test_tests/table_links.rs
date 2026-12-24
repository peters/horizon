//! Links in the cells of a table.

use super::*;

#[test]
fn local_address_in_a_table_cell_opens_like_in_a_paragraph() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let url = "http://demo-hub:8080/status";
    let table = Node::Table {
        head: vec![vec![plain("Page")]],
        rows: vec![vec![vec![plain(url)]]],
    };
    for (label, body, opens) in [
        (
            "paragraph",
            BlockBody::Agent(vec![Node::Paragraph(vec![plain(url)])]),
            true,
        ),
        ("table cell", BlockBody::Agent(vec![table.clone()]), true),
        ("table of the person", BlockBody::Person(vec![table]), false),
    ] {
        let ctx = test_ctx();
        let mut view = ConversationView::new(930);
        let doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(1),
                body,
            }],
            revision: 1,
            ..ConversationDocument::default()
        };
        let mut h = HitHarness {
            ctx: &ctx,
            size: Vec2::new(900.0, 400.0),
            view: &mut view,
            doc: &doc,
            options: ConversationViewOptions::default(),
        };
        let frame = h.frame(Vec::new());
        let at = find_text_rect(&frame.shapes, url).expect("address").center();
        if opens {
            h.assert_hits_link(at, url, label);
        } else {
            h.assert_misses_link(at, label);
        }
    }
}
