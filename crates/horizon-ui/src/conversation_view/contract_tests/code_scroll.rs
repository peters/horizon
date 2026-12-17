use super::*;

fn code_height(text: &str) -> f32 {
    let doc = doc_with_blocks(vec![Block {
        id: BlockId::new(1),
        body: BlockBody::Agent(vec![
            Node::Paragraph(vec![plain("Before")]),
            Node::Code {
                language: None,
                text: text.to_owned(),
                tokens: Vec::new(),
            },
            Node::Paragraph(vec![plain("After")]),
        ]),
    }]);
    let ctx = test_ctx();
    ctx.set_pixels_per_point(1.25);
    let mut view = ConversationView::new(109);
    let options = ConversationViewOptions {
        zoom: 0.8,
        ..ConversationViewOptions::default()
    };
    let mut measure = || {
        let frame = run_frame_with_events(&ctx, Vec2::new(328.0, 420.0), Vec::new(), &mut view, &doc, options);
        let before = find_text_rect(&frame.shapes, "Before").expect("text above the code");
        let after = find_text_rect(&frame.shapes, "After").expect("text below the code");
        after.top() - before.bottom()
    };
    let first = measure();
    for _ in 0..20 {
        let next = measure();
        assert!(
            (next - first).abs() <= 1.0,
            "code height changed from {first} to {next}"
        );
    }
    first
}

#[test]
fn code_reserves_scrollbar_height_only_for_wide_lines_from_the_first_frame() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let short = code_height("ok");
    let wide = code_height(&"x".repeat(200));
    assert!(wide > short + 5.0, "missing scrollbar space: {wide} vs {short}");
}
