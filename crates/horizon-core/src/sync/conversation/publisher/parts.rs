//! A large change goes to a client in parts (SYNC-203).
//!
//! On a slow link one large message holds back each smaller one, and an ended session starts it
//! again from its first byte. So the home divides a delta above [`PART_BYTES`] into ordinary
//! deltas. Each part has a revision of its own, and the last part gives the new document. A client
//! that comes back names the last part that it has and gets the next one.
//!
//! Between two parts the client shows the new document up to a line and the old document from that
//! line on. [`Division::allows`] has the rules that make each such document correct by itself.

use std::borrow::Cow;

use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockDelta, ConversationDocument, DocumentLimits, EmbedKind, StatusLine,
};
use horizon_sync_protocol::{
    ConversationBlock, ConversationDelta, ConversationRunNumbers, EnvelopePayload, conversation_block_from_model,
    conversation_delta_with_prompt_suggestion, for_each_block_embed,
};

use super::super::document_size::count_block_embeds;
use super::history::TailHistoryExtent;
use super::pieces::{PublishedDocument, changed};
use super::{PanelConversationState, blocks_are_strictly_ascending};

/// Size of a part, and the limit below which a change goes in one message. One block that is
/// larger goes alone in a larger part. A piece of a long tool run has calls up to this size too.
pub(super) const PART_BYTES: usize = 8 * 1024;

/// A change that went out in parts. The parts have consecutive revisions, and the last one is the
/// revision of the new document.
pub(super) struct DividedChange {
    base: PublishedDocument,
    first_revision: u64,
    /// For each part but the last one: the line from which the client still shows `base`.
    cuts: Vec<u64>,
}

impl DividedChange {
    /// `None` when the revisions of the epoch do not have enough numbers left.
    pub(super) fn after(published_revision: u64, base: PublishedDocument, cuts: Vec<u64>) -> Option<Self> {
        let first_revision = published_revision.checked_add(1)?;
        first_revision.checked_add(cuts.len() as u64)?;
        Some(Self {
            base,
            first_revision,
            cuts,
        })
    }

    pub(super) fn base(&self) -> &PublishedDocument {
        &self.base
    }

    pub(super) fn last_revision(&self) -> u64 {
        self.first_revision + self.cuts.len() as u64
    }

    /// The number of parts that a client at `revision` has. `None` when `revision` is not the base
    /// and not a part before the last one.
    pub(super) fn parts_until(&self, revision: u64) -> Option<usize> {
        if revision == self.base.revision {
            return Some(0);
        }
        let part = usize::try_from(revision.checked_sub(self.first_revision)?).ok()?;
        (part < self.cuts.len()).then(|| part + 1)
    }

    /// What a client at `revision` shows, while `new` is the document of the last part.
    pub(super) fn document_at(&self, revision: u64, new: &PublishedDocument) -> Option<PublishedDocument> {
        let Some(part) = self.parts_until(revision)?.checked_sub(1) else {
            return Some(self.base.clone());
        };
        let between = Between::new(&self.base, new);
        let cut = self.cuts[part];
        let document = ConversationDocument {
            blocks: between.blocks(cut).cloned().collect(),
            ..between.fields(cut, revision)
        };
        Some(PublishedDocument::between(document, &self.base, new, cut))
    }
}

/// The states that a client shows while the parts of the change from `old` to `new` arrive.
struct Between<'a> {
    old: &'a ConversationDocument,
    new: &'a ConversationDocument,
    /// The files of both documents, so each block that the client shows keeps its files.
    sent_files: Vec<AssetRef>,
    /// Line of the first message of the person that `old` does not have.
    new_person_line: Option<u64>,
}

impl<'a> Between<'a> {
    fn new(old: &'a ConversationDocument, new: &'a ConversationDocument) -> Self {
        let mut sent_files = new.agent_sent_files.clone();
        for file in &old.agent_sent_files {
            if !sent_files.contains(file) {
                sent_files.push(file.clone());
            }
        }
        let is_new_person = |block: &&Block| {
            matches!(block.body, BlockBody::Person(_))
                && !block_at(old, block.id.line()).is_some_and(|had| matches!(had.body, BlockBody::Person(_)))
        };
        Self {
            old,
            new,
            sent_files,
            new_person_line: new.blocks.iter().find(is_new_person).map(|block| block.id.line()),
        }
    }

    fn blocks(&self, cut: u64) -> impl Iterator<Item = &'a Block> + use<'a> {
        let new = self.new.blocks.iter().take_while(move |block| block.id.line() < cut);
        let old = self.old.blocks.iter().skip_while(move |block| block.id.line() < cut);
        new.chain(old)
    }

    /// The document between two parts without its blocks.
    ///
    /// "The agent is done" and a suggestion for the next message come with the last part. A message
    /// of the person leaves the queue in the part that shows it.
    fn fields(&self, cut: u64, revision: u64) -> ConversationDocument {
        let works = self.new.status.as_ref().is_some_and(StatusLine::is_active_work);
        let still_queued = self.new_person_line.is_some_and(|line| cut <= line);
        ConversationDocument {
            has_conversation_form: self.new.has_conversation_form,
            blocks: Vec::new(),
            status: if works { &self.new.status } else { &self.old.status }.clone(),
            queued_previews: if still_queued { self.old } else { self.new }.queued_previews.clone(),
            revision,
            agent_sent_files: self.sent_files.clone(),
            permission_prompt: None,
        }
    }
}

/// What the delta messages of one panel for one subscriber have in common.
pub(super) struct DeltaFrame<'a> {
    node_id: &'a str,
    panel_id: &'a str,
    subscriber_id: u64,
    stream_epoch: u64,
    prompt_suggestion: Option<&'a str>,
    extent: TailHistoryExtent,
}

impl<'a> DeltaFrame<'a> {
    pub(super) fn new(
        node_id: &'a str,
        panel_id: &'a str,
        subscriber_id: u64,
        state: &'a PanelConversationState,
    ) -> Self {
        Self {
            node_id,
            panel_id,
            subscriber_id,
            stream_epoch: state.stream_epoch,
            prompt_suggestion: state.prompt_suggestion.as_deref(),
            extent: state.tail_extent,
        }
    }

    /// The delta from `base` to `doc` in one message. `None` when it cannot go as a delta.
    pub(super) fn whole(
        &self,
        base: &ConversationDocument,
        doc: &PublishedDocument,
        diff: &BlockDelta,
    ) -> Option<ConversationDelta> {
        self.message(
            base,
            doc,
            doc.runs(),
            diff,
            self.prompt_suggestion,
            doc.has_clear_divider(),
        )
    }

    fn message(
        &self,
        base: &ConversationDocument,
        doc: &ConversationDocument,
        runs: &ConversationRunNumbers,
        diff: &BlockDelta,
        prompt_suggestion: Option<&str>,
        has_clear_divider: bool,
    ) -> Option<ConversationDelta> {
        let mut delta = conversation_delta_with_prompt_suggestion(
            self.node_id,
            self.panel_id,
            self.subscriber_id,
            self.stream_epoch,
            base,
            doc,
            diff,
            runs,
            prompt_suggestion,
        )
        .ok()??;
        self.extent.effective(has_clear_divider).stamp_delta(&mut delta);
        Some(delta)
    }

    /// The parts of `change` to `new` that a client with `done` parts does not have.
    pub(super) fn parts(
        &self,
        change: &DividedChange,
        new: &PublishedDocument,
        done: usize,
    ) -> Option<Vec<EnvelopePayload>> {
        let between = Between::new(&change.base, new);
        let BlockDelta { upsert, remove } = changed(&change.base, new);
        let (mut upsert, mut remove) = (upsert.into_iter().peekable(), remove.into_iter().peekable());
        let mut previous = Cow::Borrowed(&*change.base);
        let mut messages = Vec::with_capacity(change.cuts.len() + 1 - done);
        for (part, revision) in (change.first_revision..=change.last_revision()).enumerate() {
            let cut = change.cuts.get(part).copied();
            let in_part = |line: u64| cut.is_none_or(|cut| line < cut);
            let diff = BlockDelta {
                upsert: std::iter::from_fn(|| upsert.next_if(|block| in_part(block.id.line()))).collect(),
                remove: std::iter::from_fn(|| remove.next_if(|id| in_part(id.line()))).collect(),
            };
            let document = cut.map_or(Cow::Borrowed(&**new), |cut| Cow::Owned(between.fields(cut, revision)));
            if part >= done {
                let message = if let Some(cut) = cut {
                    let has_clear_divider = between.blocks(cut).any(Block::is_clear_divider);
                    self.message(&previous, &document, new.runs(), &diff, None, has_clear_divider)
                } else {
                    self.whole(&previous, new, &diff)
                };
                messages.push(EnvelopePayload::ConversationDelta(message?));
            }
            previous = document;
        }
        Some(messages)
    }

    /// Where to divide the change from `old` to `new`, whose one message is `whole`. Empty when
    /// the change goes in that one message: it is small, or no line of it is safe to divide at.
    pub(super) fn cuts(
        &self,
        old: &PublishedDocument,
        new: &PublishedDocument,
        diff: &BlockDelta,
        whole: &ConversationDelta,
    ) -> Vec<u64> {
        let Some(division) = Division::new(old, new, diff, whole) else {
            return Vec::new();
        };
        let Some(fields) = self.largest_fields(old, new) else {
            return Vec::new();
        };
        // Each part repeats the status and the queue. When they need most of a part, the parts
        // together would be much larger than the one message.
        if fields > PART_BYTES / 2 {
            return Vec::new();
        }
        division.cuts(PART_BYTES - fields)
    }

    /// Upper limit for the size of a part without its blocks.
    fn largest_fields(&self, old: &ConversationDocument, new: &ConversationDocument) -> Option<usize> {
        let status_bytes = |doc: &&ConversationDocument| doc.status.as_ref().map_or(0, |status| status.text.len());
        let queue_bytes = |doc: &&ConversationDocument| doc.queued_previews.iter().map(String::len).sum::<usize>();
        let [status, queue] = [
            [old, new].into_iter().max_by_key(status_bytes)?,
            [old, new].into_iter().max_by_key(queue_bytes)?,
        ];
        let base = ConversationDocument {
            revision: u64::MAX - 1,
            ..ConversationDocument::default()
        };
        let largest = ConversationDocument {
            status: status.status.clone(),
            queued_previews: queue.queued_previews.clone(),
            revision: u64::MAX,
            agent_sent_files: if old.agent_sent_files == new.agent_sent_files {
                Vec::new()
            } else {
                Between::new(old, new).sent_files
            },
            ..ConversationDocument::default()
        };
        let message = self.message(
            &base,
            &largest,
            &ConversationRunNumbers::new(),
            &BlockDelta::default(),
            self.prompt_suggestion,
            false,
        )?;
        Some(EnvelopePayload::ConversationDelta(message).encoded_len())
    }
}

/// The search for the lines at which one change can be divided.
struct Division<'a> {
    old: &'a PublishedDocument,
    new: &'a PublishedDocument,
    /// Line and message bytes of each changed block, with the removed blocks that go with it.
    steps: Vec<(u64, usize)>,
    /// Message bytes that must be there before the last block of `old` is covered.
    old_end_bytes: usize,
    /// No cut before this line: the first part has each new file that the agent sent.
    first_cut: u64,
}

impl<'a> Division<'a> {
    fn new(
        old: &'a PublishedDocument,
        new: &'a PublishedDocument,
        diff: &BlockDelta,
        whole: &ConversationDelta,
    ) -> Option<Self> {
        let embeds: usize = old.blocks.iter().chain(&new.blocks).map(count_block_embeds).sum();
        if diff.upsert.len() < 2
            || !blocks_are_strictly_ascending(old)
            || old.blocks.len() + new.blocks.len() > DocumentLimits::MAX_BLOCKS
            || embeds > DocumentLimits::MAX_EMBEDS_PER_DOCUMENT
        {
            return None;
        }
        let mut removed = diff.remove.iter().map(|id| id.line()).peekable();
        let mut steps: Vec<(u64, usize)> = Vec::with_capacity(diff.upsert.len());
        for (at, (block, sent)) in diff.upsert.iter().zip(&whole.upsert_blocks).enumerate() {
            let next = diff.upsert.get(at + 1).map(|block| block.id.line());
            let mut bytes = upsert_bytes(sent.clone());
            while let Some(line) = removed.next_if(|line| next.is_none_or(|next| *line < next)) {
                bytes += varint_bytes(line);
            }
            steps.push((block.id.line(), bytes));
        }
        let old_end = old.blocks.last();
        let old_end_stays = old_end.is_some_and(|end| block_at(new, end.id.line()) == Some(end));
        let old_end_bytes = old_end.filter(|_| !old_end_stays).map_or(0, |end| {
            upsert_bytes(ConversationBlock {
                run: old.runs().get(&end.id.line()).copied().unwrap_or_default(),
                ..conversation_block_from_model(end)
            })
        });
        Some(Self {
            old,
            new,
            steps,
            old_end_bytes,
            first_cut: line_after_new_files(old, new),
        })
    }

    /// Fill each part up to `budget` bytes. A block that is larger goes with as little as possible.
    fn cuts(&self, budget: usize) -> Vec<u64> {
        let mut cuts = Vec::new();
        let old_end = self.old.blocks.last().map(|block| block.id.line());
        let (mut bytes, mut after_old_end) = (0, 0);
        // The last line before which this part can end, with the bytes that it then has.
        let mut possible: Option<(u64, usize)> = None;
        for &(line, step) in &self.steps {
            if bytes > 0 && self.allows(line, after_old_end) {
                possible = Some((line, bytes));
            }
            if bytes + step > budget
                && let Some((cut, part_bytes)) = possible.take()
            {
                cuts.push(cut);
                bytes -= part_bytes;
            }
            bytes += step;
            if old_end.is_some_and(|end| line >= end) {
                after_old_end += step;
            }
        }
        cuts
    }

    /// Whether a client can show `new` before the line `cut` and `old` from it on.
    ///
    /// `after_old_end` is the size of the changed blocks from the last block of `old` up to `cut`.
    fn allows(&self, cut: u64, after_old_end: usize) -> bool {
        if cut < self.first_cut {
            return false;
        }
        let old_end = self.old.blocks.last();
        let end = if old_end.is_some_and(|end| end.id.line() >= cut) {
            // A block is a range of rows from its line on. Both documents must have a block that
            // starts at the cut, or some rows would be there two times or not at all. The line of a
            // piece is its first call and not its rows, so a run that starts before the cut must
            // continue with the same piece in both documents.
            if block_at(self.old, cut).is_none() || self.old.open_run(cut) != self.new.open_run(cut) {
                return false;
            }
            old_end
        } else {
            // The new blocks replace the end of the old document. They must have grown over it, or
            // text would go away until the next part.
            if after_old_end < self.old_end_bytes {
                return false;
            }
            let before = self.new.blocks.partition_point(|block| block.id.line() < cut);
            before.checked_sub(1).and_then(|at| self.new.blocks.get(at))
        };
        // The last block of a document is an open question. Here it would be one that already has
        // its answer, or one without the rows after it.
        !end.is_some_and(|block| matches!(block.body, BlockBody::Question(_) | BlockBody::QuestionsWaiting(_)))
    }
}

fn block_at(doc: &ConversationDocument, line: u64) -> Option<&Block> {
    let at = doc.blocks.binary_search_by_key(&line, |block| block.id.line()).ok()?;
    doc.blocks.get(at)
}

/// The line after the last new file that the agent sent. A device that saves new files compares
/// with the files of the first message after it came back (SYNC-159).
fn line_after_new_files(old: &ConversationDocument, new: &ConversationDocument) -> u64 {
    let last_line = |doc: &ConversationDocument, wanted: &dyn Fn(&AssetRef) -> bool| {
        doc.blocks.iter().rev().find_map(|block| {
            let mut found = false;
            for_each_block_embed(block, |_, embed| {
                found |= embed.kind != EmbedKind::Image && wanted(&embed.asset);
            });
            found.then(|| block.id.line())
        })
    };
    let is_new = |file: &AssetRef| {
        new.agent_sent_files.contains(file)
            && !(old.agent_sent_files.contains(file) && last_line(old, &|other| other == file).is_some())
    };
    last_line(new, &is_new).map_or(0, |line| line + 1)
}

fn upsert_bytes(block: ConversationBlock) -> usize {
    EnvelopePayload::ConversationDelta(ConversationDelta {
        upsert_blocks: vec![block],
        ..ConversationDelta::default()
    })
    .encoded_len()
}

pub(super) fn varint_bytes(value: u64) -> usize {
    (value.max(1).ilog2() / 7 + 1) as usize
}
