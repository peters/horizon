//! Gives each panel the pictures that the session log of its agent names.

use std::collections::HashMap;
use std::sync::Arc;

use horizon_conversation::SentPictures;

use crate::app::HorizonApp;

impl HorizonApp {
    /// A panel that is not in `sent` has no picture in its log now.
    pub(super) fn apply_sent_pictures(&mut self, sent: &HashMap<String, Arc<SentPictures>>, ctx: &egui::Context) {
        let mut changed = false;
        for panel in &mut self.board.panels {
            changed |= panel.set_sent_pictures(sent.get(&panel.local_id));
        }
        if changed {
            self.sync.invalidate_catalog();
            ctx.request_repaint();
        }
    }
}
