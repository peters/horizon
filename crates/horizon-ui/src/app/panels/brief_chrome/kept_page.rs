//! The page behind the prompt bar of an away mirror panel during a network break.

use horizon_core::{Panel, PanelId};

use super::super::conversation_body::current_conversation_doc;
use crate::app::HorizonApp;
use crate::conversation_view::ConversationView;

impl HorizonApp {
    /// Whether the panel shows a conversation page after a first read found no live document.
    ///
    /// The subscriber changes its state on its own thread. When the link returns after that first
    /// read, there is no kept page any more. The second read of the live document then finds it.
    pub(super) fn shows_page_after_a_miss(&self, panel: &Panel) -> bool {
        self.shows_kept_page(panel.id) || current_conversation_doc(panel, &self.sync, panel.id).is_some()
    }

    /// During a network break the body and its composer show the page that this device kept.
    fn shows_kept_page(&self, panel_id: PanelId) -> bool {
        let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id) else {
            return false;
        };
        let view = self.panel_render_caches.conversation_views.get(&panel_id);
        self.sync
            .subscriber()
            .and_then(|subscriber| ConversationView::remote_display(view, subscriber, &node_id, &remote_panel_id))
            .is_some_and(|display| !display.live)
    }
}
