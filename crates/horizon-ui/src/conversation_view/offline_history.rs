//! A weak reference lets the view recognize the very same document, without
//! holding on to its text after the subscriber releases or replaces it.

use std::sync::{Arc, Weak};

use horizon_conversation::ConversationDocument;
use horizon_core::active_permission;
use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus, SyncDeviceRole, SyncSubscriber};

use super::ConversationView;

pub(super) struct PaintedHistory {
    session: u64,
    role: SyncDeviceRole,
    document: Weak<ConversationDocument>,
}

/// The document a mirror paints: the loaded older pages with the tail, or the tail alone.
fn shown_document(snap: &RemoteConversationSnapshot) -> Option<&Arc<ConversationDocument>> {
    let RemoteConversationStatus::Document(tail) = &snap.status else {
        return None;
    };
    Some(snap.history_document.as_ref().unwrap_or(tail))
}

/// Only a live display may drive subscriber actions.
pub(crate) struct RemoteDisplay {
    pub(crate) snapshot: Option<RemoteConversationSnapshot>,
    pub(crate) live: bool,
}

impl ConversationView {
    /// Select the same source for the tabs, summary and body. An older home
    /// keeps using the terminal mirror, even if a document is still cached.
    pub(crate) fn remote_display(
        view: Option<&Self>,
        subscriber: &SyncSubscriber,
        node: &str,
        panel: &str,
    ) -> Option<RemoteDisplay> {
        if subscriber.hub_supports_conversation() {
            return Some(RemoteDisplay {
                snapshot: subscriber.remote_conversation(node, panel),
                live: true,
            });
        }
        let page = view?.disconnected_history(subscriber, node, panel)?;
        Some(RemoteDisplay {
            snapshot: Some(page),
            live: false,
        })
    }

    pub(crate) fn note_painted_history(
        &mut self,
        subscriber: &SyncSubscriber,
        snapshot: Option<&RemoteConversationSnapshot>,
        rendered: &Arc<ConversationDocument>,
    ) {
        if self
            .painted_history
            .as_ref()
            .is_some_and(|painted| std::ptr::eq(painted.document.as_ptr(), Arc::as_ptr(rendered)))
        {
            // A new connection cannot reassign the previous connection's document to itself.
            return;
        }
        self.painted_history = snapshot
            .and_then(shown_document)
            .filter(|shown| Arc::ptr_eq(shown, rendered))
            .and_then(|shown| {
                let (session, role) = subscriber.live_history_session()?;
                Some(PaintedHistory {
                    session,
                    role,
                    document: Arc::downgrade(shown),
                })
            });
    }

    pub(crate) fn disconnected_history(
        &self,
        subscriber: &SyncSubscriber,
        node: &str,
        panel: &str,
    ) -> Option<RemoteConversationSnapshot> {
        let painted = self.painted_history.as_ref()?;
        let snap = subscriber.offline_conversation_history(node, panel, painted.session, painted.role)?;
        let RemoteConversationStatus::Document(tail) = &snap.status else {
            return None;
        };
        if !Arc::ptr_eq(&painted.document.upgrade()?, shown_document(&snap)?) || active_permission(Some(tail)).is_some()
        {
            return None;
        }
        Some(snap)
    }
}
