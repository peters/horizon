//! State of a panel that is off the screen of an away device.

use super::RemoteConversationState;
use crate::sync::conversation::document_size::document_bytes;

impl RemoteConversationState {
    /// Prepare the state of a panel that leaves the screen and return its size in memory. `None`
    /// when it has no document that the home can continue.
    ///
    /// The document stays unconfirmed (`needs_resync`) until the home answers the subscription
    /// that brings the panel back.
    pub(in crate::sync) fn prepare_to_hold(&mut self) -> Option<usize> {
        self.stream_epoch?;
        // A tail with a tool run in pieces has a second copy, with the runs joined.
        let joined = self.run_pieces.joined().map_or(0, |tail| document_bytes(tail));
        let tail = document_bytes(self.document()?.as_ref()) + joined;
        self.reset_connection();
        self.needs_resync = true;
        self.returned = true;
        // The composed document holds a copy of each older page, so it also limits their size.
        let older = self
            .composed_doc
            .as_ref()
            .map_or(0, |composed| 2 * document_bytes(&composed.document));
        Some(size_of::<Self>() + tail + older)
    }
}
