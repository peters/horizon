//! Pictures that Horizon only guessed from the text of a tool call.
//!
//! A command can name a picture on another computer, or a file that does not exist. The row of
//! such a guess takes no space and paints nothing until the header of the file gave its size. The
//! row still asks for the header, so the picture appears when the file exists.

use horizon_conversation::Embed;

use super::super::EmbedPainter;
use super::super::unfound_guess::is_unfound_guess;
use super::{ConversationImageCache, VisibleRequest};

impl ConversationImageCache {
    /// Whether `embed` is a guess whose file is not found (yet).
    pub(super) fn is_unfound_guess(&self, embed: &Embed) -> bool {
        is_unfound_guess(embed, &|asset| self.known_image_size(asset))
    }

    /// Ask for the file of a guess that paints nothing. A request from a painted row of the same
    /// picture stays as it is.
    pub(super) fn request_unfound_guess(&mut self, embed: &Embed) {
        let asset = &embed.asset;
        if let Some(entry) = self.entries.get_mut(asset) {
            entry.last_used_frame = self.frame_counter;
        }
        if !self.visible_this_frame.contains_key(asset) {
            self.visible_order.push(asset.clone());
            self.visible_this_frame.insert(
                asset.clone(),
                VisibleRequest {
                    hint_size: None,
                    drawn_physical_max_side: 1,
                    painted_on_screen: false,
                    row_visible: false,
                },
            );
        }
    }
}
