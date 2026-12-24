//! A picture that Horizon only guessed from the text of a tool call, and whose file is not found.
//!
//! Such a picture takes no space and paints nothing. See `CONV-194`.

use horizon_conversation::{AssetRef, BlockBody, Embed, Node};
use horizon_core::picture::valid_picture_dims;

/// `known_image_size` gives the size that the row of a picture uses, so the estimate, the measured
/// height and the painted row always agree.
pub(super) fn is_unfound_guess(embed: &Embed, known_image_size: &impl Fn(&AssetRef) -> Option<[u32; 2]>) -> bool {
    embed.asset.is_guess()
        && valid_picture_dims(embed.width, embed.height).is_none()
        && known_image_size(&embed.asset).is_none()
}

pub(super) fn is_unfound_guess_node(node: &Node, known_image_size: &impl Fn(&AssetRef) -> Option<[u32; 2]>) -> bool {
    matches!(node, Node::Embed(embed) if is_unfound_guess(embed, known_image_size))
}

/// The nodes of a block that holds only unfound guesses. The row of such a block has no height,
/// thus the caller must not lay out a row for it: an empty row is not 0 pt high in egui.
pub(super) fn only_unfound_guesses<'a>(
    body: &'a BlockBody,
    known_image_size: &impl Fn(&AssetRef) -> Option<[u32; 2]>,
) -> Option<&'a [Node]> {
    match body {
        BlockBody::Agent(nodes)
            if !nodes.is_empty() && nodes.iter().all(|node| is_unfound_guess_node(node, known_image_size)) =>
        {
            Some(nodes)
        }
        _ => None,
    }
}
