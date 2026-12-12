//! Find in a divider: the label of a quiet divider is searchable text, and the painted count is
//! equal to the count of the document.

use std::collections::HashMap;

use egui::{Pos2, Rect, Vec2};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};
use horizon_core::{FindQuery, FindRole, count_matches};

use crate::app::bootstrap::configure_fonts;
use crate::conversation_view::find::{FindGalleyCache, FindMatchTarget, FindPaint, FindScope, Occurrence};
use crate::conversation_view::find_tool_badge::ToolBadgeCache;
use crate::conversation_view::{ConversationView, ConversationViewOptions, PlaceholderEmbedPainter};

const DIVIDER_BLOCK: BlockId = BlockId::new(2);

fn document() -> ConversationDocument {
    let reply = |id: u64, text: &str| Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])]),
    };
    ConversationDocument {
        has_conversation_form: true,
        revision: 1,
        blocks: vec![
            reply(1, "The first reply."),
            Block {
                id: DIVIDER_BLOCK,
                body: BlockBody::Divider("Conversation interrupted".to_owned()),
            },
            reply(3, "The second reply."),
        ],
        status: None,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    }
}

/// One frame with `needle` in `scope`. Returns the painted count of the divider and the
/// rectangle of the current match.
fn frame(needle: &str, scope: FindScope) -> (Option<u16>, Option<Rect>) {
    let ctx = egui::Context::default();
    ctx.set_fonts(configure_fonts());
    let mut view = ConversationView::new(4);
    let doc = document();
    let query = FindQuery::new(needle, false).expect("valid query");
    let mut galley_cache = FindGalleyCache::default();
    let mut painted_counts = HashMap::new();
    let mut tool_badges = ToolBadgeCache::default();
    let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 500.0));
    let mut current = None;
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.scope_builder(egui::UiBuilder::new().max_rect(viewport), |ui| {
            let mut find = FindPaint::new(
                &query,
                scope,
                1,
                Some(FindMatchTarget {
                    block_id: DIVIDER_BLOCK,
                    occurrence: Occurrence::Index(0),
                }),
                true,
                &mut galley_cache,
                &mut painted_counts,
                &mut tool_badges,
                None,
                viewport,
                14.0,
            );
            let _ = view.show_with_embeds_and_find(
                ui,
                &doc,
                ConversationViewOptions::default(),
                &mut PlaceholderEmbedPainter,
                Some(&mut find),
                None,
            );
            current = find.current_match_rect;
        });
    });
    out.textures_delta.clear();
    (painted_counts.get(&DIVIDER_BLOCK).copied(), current)
}

#[test]
fn find_paints_the_match_in_a_divider_label() {
    let doc = document();
    let query = FindQuery::new("interrupted", false).expect("valid query");
    let counts = count_matches(&doc, &query, true);
    assert_eq!(counts.by_role[FindRole::Agent as usize], 1);
    assert_eq!(counts.blocks.len(), 1);
    assert_eq!(counts.blocks[0].block_id, DIVIDER_BLOCK);

    let (painted, current) = frame("interrupted", FindScope::All);
    assert_eq!(painted, Some(1), "the painted count must be equal to the document count");
    assert!(current.is_some(), "the current match in the divider must be painted");
}

#[test]
fn divider_label_follows_the_scope_of_the_agent() {
    let (painted, current) = frame("interrupted", FindScope::Agent);
    assert_eq!(painted, Some(1));
    assert!(current.is_some());

    let (painted, current) = frame("interrupted", FindScope::Person);
    assert_ne!(painted, Some(1), "a divider is not text of the person");
    assert!(current.is_none());
}
