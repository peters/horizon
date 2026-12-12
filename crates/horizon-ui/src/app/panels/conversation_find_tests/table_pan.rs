//! Find in a wide table: the table pans so that the whole current match is in view, and a match
//! that is already in view does not move the table.

use std::collections::HashMap;

use egui::{Pos2, Rect, Vec2};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};
use horizon_core::FindQuery;

use crate::app::bootstrap::configure_fonts;
use crate::conversation_view::find::{FindGalleyCache, FindMatchTarget, FindPaint, FindScope, Occurrence};
use crate::conversation_view::find_tool_badge::ToolBadgeCache;
use crate::conversation_view::{ConversationView, ConversationViewOptions, PlaceholderEmbedPainter};

const TABLE_BLOCK: BlockId = BlockId::new(7);
/// The smallest clear distance that the test accepts between a revealed match and the table edge.
const MIN_MARGIN: f32 = 8.0;

fn cell(text: &str) -> Vec<Inline> {
    vec![Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }]
}

fn row(cells: &[&str]) -> Vec<Vec<Inline>> {
    cells.iter().map(|text| cell(text)).collect()
}

fn wide_table_document() -> ConversationDocument {
    let head = row(&[
        "Point", "Temp", "North", "East", "Wind", "Tide", "West", "South", "Depth", "Salinity", "Clarity", "Last",
    ]);
    let rows = vec![
        row(&[
            "Tidal marsh",
            "15 C",
            "N-A",
            "E-A",
            "Low",
            "Rising",
            "W-A",
            "S-A",
            "6.2",
            "31 ppt",
            "Clear",
            "ALPHA",
        ]),
        row(&[
            "Middle basin",
            "19 C",
            "N-B",
            "E-B",
            "High",
            "Falling",
            "W-B",
            "S-B",
            "7.4",
            "33 ppt",
            "Hazy",
            "BRAVO",
        ]),
    ];
    ConversationDocument {
        has_conversation_form: true,
        revision: 1,
        blocks: vec![Block {
            id: TABLE_BLOCK,
            body: BlockBody::Agent(vec![Node::Table { head, rows }]),
        }],
        status: None,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    }
}

struct Rig {
    ctx: egui::Context,
    view: ConversationView,
    doc: ConversationDocument,
    galley_cache: FindGalleyCache,
    painted_counts: HashMap<BlockId, u16>,
    tool_badges: ToolBadgeCache,
    request_nr: u64,
}

/// Current match and the clip rect of its table, as painted in one frame.
#[derive(Clone, Copy, Debug)]
struct Painted {
    rect: Rect,
    clip: Rect,
}

impl Painted {
    fn fully_in_view(self) -> bool {
        self.rect.min.x >= self.clip.min.x && self.rect.max.x <= self.clip.max.x
    }

    fn margin(self) -> f32 {
        (self.rect.min.x - self.clip.min.x).min(self.clip.max.x - self.rect.max.x)
    }
}

impl Rig {
    fn new() -> Self {
        let ctx = egui::Context::default();
        ctx.set_fonts(configure_fonts());
        Self {
            ctx,
            view: ConversationView::new(4),
            doc: wide_table_document(),
            galley_cache: FindGalleyCache::default(),
            painted_counts: HashMap::new(),
            tool_badges: ToolBadgeCache::default(),
            request_nr: 0,
        }
    }

    /// One frame with `needle` as the current match and the reveal step active.
    fn frame(&mut self, needle: &str) -> Painted {
        let query = FindQuery::new(needle, false).expect("valid query");
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 500.0));
        let mut painted = None;
        let mut out = self.ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(viewport), |ui| {
                let mut find = FindPaint::new(
                    &query,
                    FindScope::All,
                    self.request_nr,
                    Some(FindMatchTarget {
                        block_id: TABLE_BLOCK,
                        occurrence: Occurrence::Index(0),
                    }),
                    true,
                    &mut self.galley_cache,
                    &mut self.painted_counts,
                    &mut self.tool_badges,
                    None,
                    viewport,
                    14.0,
                );
                let _ = self.view.show_with_embeds_and_find(
                    ui,
                    &self.doc,
                    ConversationViewOptions::default(),
                    &mut PlaceholderEmbedPainter,
                    Some(&mut find),
                    None,
                );
                painted = find
                    .current_match_rect
                    .zip(find.current_match_clip_rect)
                    .map(|(rect, clip)| Painted { rect, clip });
            });
        });
        out.textures_delta.clear();
        painted.unwrap_or_else(|| panic!("the current match for {needle:?} must be painted"))
    }

    /// Select `needle` (Enter in the find bar) and run the reveal frames.
    fn reveal(&mut self, needle: &str) -> (Painted, Painted) {
        self.request_nr += 1;
        let first = self.frame(needle);
        let mut last = first;
        for _ in 0..4 {
            last = self.frame(needle);
        }
        (first, last)
    }
}

#[test]
fn find_pans_wide_table_until_whole_match_is_in_view_with_margin() {
    let mut rig = Rig::new();

    let (first, last) = rig.reveal("BRAVO");
    assert!(
        !first.fully_in_view(),
        "the fixture must start with the last column out of view: {first:?}"
    );
    assert!(
        last.fully_in_view() && last.margin() >= MIN_MARGIN,
        "Find must pan the table to the whole match in the last column: {last:?}"
    );
    assert!(
        (first.rect.min.y - last.rect.min.y).abs() < 0.5,
        "the pan must not move the conversation vertically: first={first:?}, last={last:?}"
    );

    // The table is now at the right. A match in the first column needs a pan to the left.
    let (first, last) = rig.reveal("marsh");
    assert!(
        !first.fully_in_view(),
        "the first column must be out of view after the pan to the right: {first:?}"
    );
    assert!(
        last.fully_in_view() && last.margin() >= MIN_MARGIN,
        "Find must pan the table back to the whole match in the first column: {last:?}"
    );
}

#[test]
fn find_does_not_pan_table_when_match_is_already_in_view() {
    let mut rig = Rig::new();

    let (first, last) = rig.reveal("15 C");
    assert!(first.fully_in_view(), "the second column starts in view: {first:?}");
    assert!(
        (first.rect.min.x - last.rect.min.x).abs() < 0.5,
        "a match in view must not move the table: first={first:?}, last={last:?}"
    );

    let _ = rig.reveal("BRAVO");
    let (first, last) = rig.reveal("Hazy");
    assert!(
        first.fully_in_view(),
        "the column beside the last column is in view after the pan: {first:?}"
    );
    assert!(
        (first.rect.min.x - last.rect.min.x).abs() < 0.5,
        "a match in view must not move the panned table: first={first:?}, last={last:?}"
    );
}
