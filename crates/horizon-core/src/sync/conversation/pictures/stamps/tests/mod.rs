//! Tests of the picture stamp model: the transition table, the one comparison with "current",
//! the observation schedule, and a model-based property test over arbitrary schedules.

mod model;
mod table;

use std::path::PathBuf;
use std::sync::Arc;

use horizon_conversation::{AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, EmbedKind, Node};

use crate::conversation_assets::ConversationAssetRoots;

fn image_embed(asset: &str) -> Node {
    Node::Embed(Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new(asset),
        width: 0,
        height: 0,
        fallback: asset.to_owned(),
    })
}

/// A worker document with one agent block for each asset, as the parser gives it: no dimensions.
fn document_with_pictures(revision: u64, assets: &[String]) -> Arc<ConversationDocument> {
    let blocks = assets
        .iter()
        .zip(1u64..)
        .map(|(asset, line)| Block {
            id: BlockId::new(line * 10),
            body: BlockBody::Agent(vec![image_embed(asset)]),
        })
        .collect();
    Arc::new(ConversationDocument {
        has_conversation_form: true,
        blocks,
        revision,
        ..ConversationDocument::default()
    })
}

/// Dimensions of the first embed of each block of `doc`, in block order.
fn embed_dims(doc: &ConversationDocument) -> Vec<[u32; 2]> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => nodes.iter().find_map(|node| match node {
                Node::Embed(embed) => Some([embed.width, embed.height]),
                Node::Paragraph(_)
                | Node::Heading { .. }
                | Node::List { .. }
                | Node::Quote(_)
                | Node::Code { .. }
                | Node::Table { .. } => None,
            }),
            BlockBody::ToolRun(_) | BlockBody::Question(_) | BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => {
                None
            }
        })
        .collect()
}

/// Synthetic allowed roots. Two different `variant` values give roots that are not equal.
fn roots_variant(variant: usize) -> ConversationAssetRoots {
    ConversationAssetRoots::for_panel(Some(PathBuf::from(format!("/home/demo/tide-pool-{variant}"))))
}
