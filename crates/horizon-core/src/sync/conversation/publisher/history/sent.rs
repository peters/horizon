//! File and picture positions on older pages. Require the same subscriber and
//! the same author, embed and asset in the current history worker.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use horizon_conversation::{AssetRef, Block, BlockBody, ConversationDocument, DocumentLimits, Embed, EmbedKind};
use horizon_sync_protocol::{find_block_embed_by_index, for_each_block_embed};

use super::super::{MAX_CONVERSATION_REVISION_HISTORY, SubscriberSendState};
use super::{ConversationSource, PanelConversationState, SourceFeed};
use crate::conversation_assets::{ConversationAssetRoots, PanelConversationAssetSource};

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
    origin: PageOrigin,
}

enum PageOrigin {
    SentFile(EmbedKind),
    PersonPicture,
    /// The page came from the published live document, which gives the access.
    LiveTail,
}

/// A position on an older person block can only request a preview under
/// the panel's current attachments or its own private uploads.
pub(in super::super) struct EmbedDocument {
    pub(in super::super) document: Arc<ConversationDocument>,
    attachment_only: bool,
}

impl EmbedDocument {
    pub(in super::super) fn for_file(self) -> Option<Arc<ConversationDocument>> {
        (!self.attachment_only).then_some(self.document)
    }

    pub(in super::super) fn picture_roots(&self, source: &PanelConversationAssetSource) -> ConversationAssetRoots {
        let roots = source.roots_for_document(&self.document);
        if self.attachment_only {
            return ConversationAssetRoots {
                attached_files: roots.attached_files,
                panel_upload: roots.panel_upload,
                max_bytes: roots.max_bytes,
                ..ConversationAssetRoots::default()
            };
        }
        roots
    }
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
        let sent: HashSet<_> = doc.agent_sent_files.iter().collect();
        self.record_positions(subscriber, before, blocks, |block, embed| match &block.body {
            BlockBody::Agent(_) if sent.contains(&embed.asset) => Some(PageOrigin::SentFile(embed.kind.clone())),
            BlockBody::Person(_) if embed.kind == EmbedKind::Image => Some(PageOrigin::PersonPicture),
            _ => None,
        });
    }

    /// As [`Self::record`], for a page with blocks of the published live document.
    pub(super) fn record_live(&mut self, subscriber: u64, before: u64, blocks: &[Block]) {
        self.record_positions(subscriber, before, blocks, |_, _| Some(PageOrigin::LiveTail));
    }

    fn record_positions(
        &mut self,
        subscriber: u64,
        before: u64,
        blocks: &[Block],
        origin_of: impl Fn(&Block, &Embed) -> Option<PageOrigin>,
    ) {
        let Some(first) = blocks.first() else {
            return;
        };
        let range = first.id.line()..before;
        self.positions
            .retain(|p| p.subscriber != subscriber || !range.contains(&p.line));
        for block in blocks {
            for_each_block_embed(block, |index, embed| {
                let Some(origin) = origin_of(block, embed) else {
                    return;
                };
                // One document's embed budget per panel, shared by every subscriber.
                if self.positions.len() == DocumentLimits::MAX_EMBEDS_PER_DOCUMENT {
                    self.positions.pop_front();
                }
                self.positions.push_back(SentPosition {
                    subscriber,
                    line: block.id.line(),
                    index,
                    asset: embed.asset.clone(),
                    origin,
                });
            });
        }
    }

    /// Whether the subscriber got this position on a page, and the live `block` still has the same
    /// file there. The device gets no change of a block above its window.
    fn has_live(&self, subscriber: u64, index: u32, block: &Block) -> bool {
        let sent = (self.positions.iter())
            .find(|p| p.subscriber == subscriber && p.line == block.id.line() && p.index == index);
        find_block_embed_by_index(block, index).is_some_and(|embed| sent.is_some_and(|sent| sent.asset == embed.asset))
    }

    fn lookup(&self, subscriber: u64, line: u64, index: u32, doc: &ConversationDocument) -> Option<&PageOrigin> {
        let position = self
            .positions
            .iter()
            .find(|p| p.subscriber == subscriber && p.line == line && p.index == index)?;
        let at = doc.blocks.binary_search_by_key(&line, |block| block.id.line()).ok()?;
        let block = &doc.blocks[at];
        let embed = find_block_embed_by_index(block, index)?;
        if embed.asset != position.asset {
            return None;
        }
        match (&position.origin, &block.body) {
            (PageOrigin::SentFile(kind), BlockBody::Agent(_))
                if embed.kind == *kind && doc.agent_sent_files.contains(&position.asset) =>
            {
                Some(&position.origin)
            }
            (PageOrigin::PersonPicture, BlockBody::Person(_)) if embed.kind == EmbedKind::Image => {
                Some(&position.origin)
            }
            _ => None,
        }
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
    /// Whether a subscriber can hold pages: rows are above the live tail, or it gets only the end.
    pub(in super::super) fn has_older_pages(&self) -> bool {
        self.tail_extent.has_more_above || self.subscribers.values().any(|sub| sub.window.first_line() > 0)
    }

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
    ) -> Option<EmbedDocument> {
        let revision_doc = self
            .current_doc
            .as_ref()
            .filter(|d| d.revision == revision)
            .cloned()
            .or_else(|| self.history.find(revision))?;
        let revision_doc = Arc::clone(revision_doc.document());
        if revision_doc.blocks.first().is_none_or(|first| line >= first.id.line()) {
            let window = self.subscribers.get(&subscriber).map(|sub| sub.window);
            if window.is_some_and(|window| line < window.first_line()) {
                let at = (revision_doc.blocks.binary_search_by_key(&line, |block| block.id.line())).ok()?;
                let sent = &self.older_history.sent;
                if !sent.has_live(subscriber, index, &revision_doc.blocks[at]) {
                    return None;
                }
            }
            return Some(EmbedDocument {
                document: revision_doc,
                attachment_only: false,
            });
        }
        let sub = self.subscribers.get(&subscriber)?;
        if !sub.history_bases.contains(&self.history.end_of_change(revision))
            || sub.last_sent_fallback.is_some()
            || !self.tail_extent.has_more_above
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
        let origin = history.sent.lookup(subscriber, line, index, &doc)?;
        Some(EmbedDocument {
            document: doc,
            attachment_only: matches!(origin, PageOrigin::PersonPicture),
        })
    }
}

#[cfg(test)]
mod tests {
    use horizon_conversation::{BlockId, Node};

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
            agent_sent_files: vec![asset],
            ..ConversationDocument::default()
        }
    }

    #[test]
    fn sync_history_sent_file_rechecks_the_loaded_block_and_membership() {
        let mut sent = SentHistory::default();
        let original = page(0, "sky.png", EmbedKind::Image);
        sent.record(1, 8, &original.blocks, &original);
        assert!(sent.lookup(1, 0, 0, &original).is_some());
        assert!(sent.lookup(2, 0, 0, &original).is_none());
        assert!(sent.lookup(1, 0, 1, &original).is_none());
        assert!(sent.lookup(1, 0, 0, &page(1, "sky.png", EmbedKind::Image)).is_none());
        assert!(sent.lookup(1, 0, 0, &page(0, "sea.png", EmbedKind::Image)).is_none());
        assert!(
            sent.lookup(1, 0, 0, &page(0, "sky.png", EmbedKind::Other("file".into())))
                .is_none()
        );
        let mut unlisted = original.clone();
        unlisted.agent_sent_files.clear();
        let mut quoted = original.clone();
        let BlockBody::Agent(nodes) = &original.blocks[0].body else {
            unreachable!()
        };
        quoted.blocks[0].body = BlockBody::Person(nodes.clone());
        for excluded in [unlisted, quoted] {
            assert!(sent.lookup(1, 0, 0, &excluded).is_none());
            sent.record(2, 8, &excluded.blocks, &excluded);
            assert!(sent.lookup(2, 0, 0, &original).is_none());
        }
    }

    #[test]
    fn sync_history_person_picture_does_not_inherit_file_rights() {
        let mut sent = SentHistory::default();
        let original = page(0, "sky.png", EmbedKind::Image);
        let mut person = original.clone();
        let BlockBody::Agent(nodes) = &original.blocks[0].body else {
            unreachable!()
        };
        person.blocks[0].body = BlockBody::Person(nodes.clone());
        // The same name is also on the list of files sent by the agent.
        sent.record(1, 8, &person.blocks, &person);
        assert!(matches!(sent.lookup(1, 0, 0, &person), Some(PageOrigin::PersonPicture)));
        assert!(sent.lookup(1, 0, 0, &original).is_none());
        let target = EmbedDocument {
            document: Arc::new(person.clone()),
            attachment_only: true,
        };
        let source = PanelConversationAssetSource::local(Some("work".into()), Vec::new());
        let roots = target.picture_roots(&source);
        assert_eq!(roots.agent_sent_files, Vec::<AssetRef>::new());
        assert_eq!(roots.panel_cwd, None);
        assert!(target.for_file().is_none());

        let mut replacement = person.clone();
        replacement.blocks[0].body = BlockBody::Person(Vec::new());
        sent.record(1, 8, &replacement.blocks, &replacement);
        assert!(sent.lookup(1, 0, 0, &person).is_none());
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
        assert!(sent.lookup(1, 0, 0, &first).is_none());
        assert!(sent.lookup(1, 8, 0, &next).is_some());
        assert!(sent.lookup(2, 0, 0, &first).is_some());
        sent.forget(2);
        assert!(sent.lookup(2, 0, 0, &first).is_none());
        assert!(sent.lookup(2, 8, 0, &next).is_none());
        assert!(sent.lookup(1, 8, 0, &next).is_some());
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
        assert!(sent.lookup(1, 0, 0, &first).is_none());
        assert!(
            sent.lookup(2, last, 0, &page(last, "next.png", EmbedKind::Image))
                .is_some()
        );
    }
}
