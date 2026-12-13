//! Positions of sent files on older pages. A live revision never includes these blocks.
//! A position is usable only for the subscriber that received the page and while the
//! history worker still has the same sent file at that position.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use horizon_conversation::{AssetRef, Block, BlockBody, ConversationDocument, DocumentLimits, EmbedKind};
use horizon_sync_protocol::{find_block_embed_by_index, for_each_block_embed};

use super::super::{MAX_CONVERSATION_REVISION_HISTORY, SubscriberSendState};
use super::{ConversationSource, PanelConversationState, SourceFeed};

/// The page builder can also serve the history worker's tail before there is
/// a composed history view. Resolve embeds against that same document choice.
pub(super) fn loaded_document(source: &ConversationSource) -> Option<Arc<ConversationDocument>> {
    source
        .history_view()
        .map(|view| view.document)
        .or_else(|| source.current())
}

#[derive(Default)]
pub(super) struct SentHistory {
    positions: VecDeque<SentPosition>,
}

struct SentPosition {
    subscriber: u64,
    line: u64,
    index: u32,
    asset: AssetRef,
    kind: EmbedKind,
}

impl SentHistory {
    pub(super) fn clear(&mut self) {
        self.positions.clear();
    }

    pub(super) fn forget(&mut self, subscriber: u64) {
        self.positions.retain(|p| p.subscriber != subscriber);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    /// Only call after the entire page passed wire validation. A replacement page
    /// revokes the old positions in its range even if it has no sent files now.
    pub(super) fn record(&mut self, subscriber: u64, before: u64, blocks: &[Block], doc: &ConversationDocument) {
        let Some(first) = blocks.first() else {
            return;
        };
        let range = first.id.line()..before;
        self.positions
            .retain(|p| p.subscriber != subscriber || !range.contains(&p.line));
        if doc.agent_sent_files.is_empty() {
            return;
        }
        let sent: HashSet<_> = doc.agent_sent_files.iter().collect();
        for block in blocks {
            if !matches!(block.body, BlockBody::Agent(_)) {
                continue;
            }
            for_each_block_embed(block, |index, embed| {
                if sent.contains(&embed.asset) {
                    // One document's embed budget per panel, shared by every subscriber.
                    if self.positions.len() == DocumentLimits::MAX_EMBEDS_PER_DOCUMENT {
                        self.positions.pop_front();
                    }
                    self.positions.push_back(SentPosition {
                        subscriber,
                        line: block.id.line(),
                        index,
                        asset: embed.asset.clone(),
                        kind: embed.kind.clone(),
                    });
                }
            });
        }
    }

    fn matches(&self, subscriber: u64, line: u64, index: u32, doc: &ConversationDocument) -> bool {
        let Some(position) = self
            .positions
            .iter()
            .find(|p| p.subscriber == subscriber && p.line == line && p.index == index)
        else {
            return false;
        };
        let Ok(at) = doc.blocks.binary_search_by_key(&line, |block| block.id.line()) else {
            return false;
        };
        let block = &doc.blocks[at];
        matches!(block.body, BlockBody::Agent(_))
            && find_block_embed_by_index(block, index)
                .is_some_and(|embed| embed.asset == position.asset && embed.kind == position.kind)
            && doc.agent_sent_files.contains(&position.asset)
    }
}

impl SubscriberSendState {
    /// Remember the extent sent on the wire. Builds between two updates can be
    /// coalesced, so a lower revision number alone is not evidence of a send.
    pub(in super::super) fn record_history_base(&mut self, revision: u64) {
        if self.history_bases.back() == Some(&revision) {
            return;
        }
        if self.history_bases.len() == MAX_CONVERSATION_REVISION_HISTORY {
            self.history_bases.pop_front();
        }
        self.history_bases.push_back(revision);
    }
}

impl PanelConversationState {
    pub(in super::super) fn clear_history_access(&mut self) {
        self.older_history.clear_sent_files();
        for sub in self.subscribers.values_mut() {
            sub.history_bases.clear();
        }
    }

    /// The caller checks the node, subscription and epoch. Never fall through from
    /// a block in a live revision to a different embed at the same position.
    pub(in super::super) fn document_for_embed(
        &mut self,
        subscriber: u64,
        revision: u64,
        line: u64,
        index: u32,
    ) -> Option<Arc<ConversationDocument>> {
        let revision_doc = self
            .current_doc
            .as_ref()
            .filter(|d| d.revision == revision)
            .or_else(|| self.find_history(revision))?;
        if revision_doc.blocks.first().is_none_or(|first| line >= first.id.line()) {
            return Some(Arc::clone(revision_doc));
        }
        let sub = self.subscribers.get(&subscriber)?;
        if !sub.history_bases.contains(&revision)
            || sub.last_sent_fallback.is_some()
            || !self.tail_extent.effective_for_doc(revision_doc).has_more_above
            || self.older_history.feed != SourceFeed::Live
        {
            return None;
        }
        let history = &mut self.older_history;
        let source = history.source.as_mut()?;
        let _ = source.poll();
        if source.is_awaiting_post_reset_tail() {
            return None;
        }
        let doc = loaded_document(source)?;
        history.sent.matches(subscriber, line, index, &doc).then_some(doc)
    }
}

#[cfg(test)]
mod tests {
    use horizon_conversation::{BlockId, Embed, Node};

    use super::*;

    fn page(line: u64, name: &str, kind: EmbedKind) -> ConversationDocument {
        let asset = AssetRef::new(name);
        let embed = Embed {
            asset: asset.clone(),
            kind,
            width: 0,
            height: 0,
            fallback: String::new(),
        };
        ConversationDocument {
            revision: 1,
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(line),
                body: BlockBody::Agent(vec![Node::Embed(embed)]),
            }],
            status: None,
            permission_prompt: None,
            agent_sent_files: vec![asset],
        }
    }

    #[test]
    fn sync_history_sent_file_rechecks_the_loaded_block_and_membership() {
        let mut sent = SentHistory::default();
        let original = page(0, "sky.png", EmbedKind::Image);
        sent.record(1, 8, &original.blocks, &original);
        assert!(sent.matches(1, 0, 0, &original));
        assert!(!sent.matches(2, 0, 0, &original));
        assert!(!sent.matches(1, 0, 1, &original));
        assert!(!sent.matches(1, 0, 0, &page(1, "sky.png", EmbedKind::Image)));
        assert!(!sent.matches(1, 0, 0, &page(0, "sea.png", EmbedKind::Image)));
        assert!(!sent.matches(1, 0, 0, &page(0, "sky.png", EmbedKind::Other("file".into()))));
        let mut unlisted = original.clone();
        unlisted.agent_sent_files.clear();
        let mut quoted = original.clone();
        let BlockBody::Agent(nodes) = &original.blocks[0].body else {
            unreachable!()
        };
        quoted.blocks[0].body = BlockBody::Person(nodes.clone());
        for excluded in [unlisted, quoted] {
            assert!(!sent.matches(1, 0, 0, &excluded));
            sent.record(2, 8, &excluded.blocks, &excluded);
            assert!(!sent.matches(2, 0, 0, &original));
        }
    }

    #[test]
    fn sync_history_sent_file_replacement_forgets_only_the_replaced_range_and_reader() {
        let mut sent = SentHistory::default();
        let first = page(0, "sky.png", EmbedKind::Image);
        let next = page(8, "sea.png", EmbedKind::Image);
        for id in [1, 2] {
            sent.record(id, 12, &next.blocks, &next);
            sent.record(id, 8, &first.blocks, &first);
        }
        let mut revised = first.clone();
        revised.agent_sent_files.clear();
        sent.record(1, 8, &revised.blocks, &revised);
        assert!(!sent.matches(1, 0, 0, &first));
        assert!(sent.matches(1, 8, 0, &next));
        assert!(sent.matches(2, 0, 0, &first));
        sent.forget(2);
        assert!(!sent.matches(2, 0, 0, &first));
        assert!(!sent.matches(2, 8, 0, &next));
        assert!(sent.matches(1, 8, 0, &next));
        sent.clear();
        assert!(sent.is_empty());
    }

    #[test]
    fn sync_history_sent_file_cap_evicts_the_oldest_position_across_readers() {
        let mut sent = SentHistory::default();
        let first = page(0, "first.png", EmbedKind::Image);
        sent.record(1, 1, &first.blocks, &first);
        let cap = DocumentLimits::MAX_EMBEDS_PER_DOCUMENT;
        let last = u64::try_from(cap).expect("document embed cap");
        for line in 1..=last {
            let item = page(line, "next.png", EmbedKind::Image);
            sent.record(2, line + 1, &item.blocks, &item);
        }
        assert_eq!(sent.positions.len(), cap);
        assert!(!sent.matches(1, 0, 0, &first));
        assert!(sent.matches(2, last, 0, &page(last, "next.png", EmbedKind::Image)));
    }
}
