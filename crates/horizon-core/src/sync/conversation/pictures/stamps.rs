//! Dimension stamps for the picture embeds of one panel (`conversation-pictures-v1`).
//!
//! A stamp is the `(width, height)` that the home writes into an image embed of a published
//! conversation document. With a stamp, an away device can reserve the picture box before the
//! picture bytes arrive. An embed with `(0, 0)` has no stamp.
//!
//! This module holds the stamps of one panel. It reads no file and starts no thread:
//! [`PanelPictureStamps`] is plain data and [`transition`] is a pure function.
//!
//! # Model
//!
//! - **Entry.** Each different image asset of the newest worker document of the panel has one
//!   entry. A panel has at most [`MAX_STAMPED_PICTURES_PER_PANEL`] entries. A picture that is not
//!   in the newest worker document has no entry and no stored state.
//! - **Job.** Only a job on the one picture worker thread (`horizon-sync-convo-pic`) reads a
//!   picture file. An *observation job* opens the file through the confined resolver and reads the
//!   picture header. A *bytes job* decodes the picture for an away device. The publisher thread
//!   reads no picture file.
//! - **Sequence number.** The picture service gives each job a sequence number when it puts the
//!   job in the queue. The numbers increase. The worker runs the jobs one at a time in queue
//!   order, so a job with a higher number looked at the file later.
//! - **Result.** An observation job gives `Picture(dimensions)` or `NoPicture`. `NoPicture` means
//!   that the job could not open the file as an allowed regular file or could not read picture
//!   dimensions in the permitted range from it, for any cause. A bytes job that decoded the
//!   picture under the roots of the stamps gives `Picture(original dimensions)`. A bytes job that
//!   failed, was cancelled, or used other roots gives no result to this module.
//! - **Owner.** `PanelConversationState` owns the stamps of its panel together with the published
//!   revisions. When the panel state goes away, the stamps go away with it. The publisher holds
//!   the panel state for a limited time after the last unsubscribe, and the stamps with it.
//!
//! # Guarantees
//!
//! 1. A published stamp is a value that a job read from the file that the asset named under
//!    allowed roots `R`. `R` were the roots of the stamps from the time the job was put in the
//!    queue to the time its result was applied.
//! 2. An entry changes from a state with a stamp to `Unstamped` only after two observation jobs
//!    gave `NoPicture`, and the second job was put in the queue [`PICTURE_SETTLE_WINDOW`] or more
//!    after the first result was applied. An entry goes away only when its picture is not in a
//!    new worker document, when the terminal of the panel is replaced, or when the panel state
//!    goes away.
//! 3. A result that does not change the dimensions to publish makes no new revision.
//! 4. An entry has at most one observation job in the queue or in work at a time. An entry that
//!    is due for an observation stays due until the service accepts its job.
//!
//! # What is compared with "current"
//!
//! [`PanelPictureStamps::apply`] is the only place that accepts or drops a result. It accepts a
//! result only if the panel has an entry for the asset and
//! `result.seq > entry.applied_seq`. Each event that can make a result stale moves `applied_seq`
//! to the highest sequence number that the service gave out up to then:
//!
//! | The result was computed against | It is stale when | What makes `apply` drop it |
//! |---|---|---|
//! | An earlier look at the same file | A later job was applied | `applied_seq` is the number of the later job |
//! | Other allowed roots | [`PanelPictureStamps::sync_roots`] gets different roots | Each entry gets `applied_seq = issued_seq` |
//! | A picture that left the document and came back | [`PanelPictureStamps::sync_document`] removed the entry | The new entry starts at `applied_seq = issued_seq` |
//! | A panel that closed, or a terminal that was replaced under the same panel key | The panel state was removed or reset | No entry, or a new entry that starts at `issued_seq` |
//! | A look before the last unsubscribe of the panel | A client comes back to the held panel state | [`PanelPictureStamps::restart_jobs`] gives each entry `applied_seq = issued_seq` |
//! | The roots of an older revision (bytes request) | The roots of that revision are not the roots of the stamps | The publisher gives the bytes job no sequence number, so the job gives no result |
//!
//! The publisher calls `sync_roots` at the start of each step, before it applies results, and
//! when it accepts a worker document. The roots are compared as full values, not as a hash.
//!
//! These values are not compared, because a stamp does not depend on them:
//!
//! - **Stream epoch and document revision.** A stamp is a fact about the file that an asset names
//!   under the allowed roots. The publisher writes the stamps of the current entries into the
//!   current document when it publishes. A picture request is examined against the stream epoch
//!   and the revision before it becomes a job.
//! - **Subscriber.** Stamps are the same for all subscribers of a panel.
//! - **File identity, size and modification time.** Each observation job opens the file again and
//!   reads the header again. No stored path, size or time decides if a file changed.
//!
//! # Transitions
//!
//! `now` is the publisher time when the result is applied. `queued_at` is the publisher time when
//! the observation job was put in the queue. `SETTLE` is [`PICTURE_SETTLE_WINDOW`].
//!
//! | State | `Picture(d)` | `NoPicture { queued_at }` |
//! |---|---|---|
//! | `Unstamped { since }` | `Stamped { d }` | `Unstamped { since }`, retry at the next retry time |
//! | `Stamped { dims }` | `Stamped { d }` | `Doubted { dims, since: now }`, observe again at `now + SETTLE` |
//! | `Doubted { dims, since }` | `Stamped { d }` | If `queued_at >= since + SETTLE`: `Unstamped { since: now }`. If not: no change, observe again at `since + SETTLE` |
//!
//! The published stamp is `d` in `Stamped` and `dims` in `Doubted`. It is `(0, 0)` in `Unstamped`.
//!
//! # When an entry is observed
//!
//! An entry becomes due for an observation:
//!
//! - When the entry is made.
//! - When the allowed roots change.
//! - When a client comes back to the held panel state. The retry times of an entry without a
//!   stamp start again.
//! - On each new worker document, if the entry is one of the [`MAX_RECHECKS_PER_DOCUMENT`]
//!   entries without an observation job whose last accepted result is the oldest. An entry that
//!   stays in the document is thus due again in not more than
//!   `ceil(entries / MAX_RECHECKS_PER_DOCUMENT)` worker documents.
//! - `Doubted`: at `since + SETTLE`.
//! - `Unstamped`: at each offset of [`UNSTAMPED_RETRY_OFFSETS`] after `since`. After the last
//!   offset, only the other triggers make the entry due.
//!
//! An entry that is due gets its job in the first publisher step in which it has no other
//! observation job and the service accepts the job. A bytes job that decoded the picture under
//! the roots of the stamps also gives a result, but the stamps do not start bytes jobs.
//!
//! # Limits
//!
//! - **New picture.** A new entry has no stamp until its first result is applied. This is so for
//!   a new picture, for a picture that left the newest worker document and came back, for a new
//!   panel state, and for a new terminal under the same panel key.
//! - **Quiet change.** If no worker document arrives, the roots do not change and no bytes job
//!   decodes the picture, a `Stamped` entry is not observed again. A file that changes in that
//!   time keeps its old stamp, with no time limit.
//! - **Retry end.** After the last offset of [`UNSTAMPED_RETRY_OFFSETS`], a picture without a
//!   stamp is observed again only by a worker document, a roots change or a bytes job.
//! - **Header only.** A stamp tells that the header of the file gave these dimensions. It does
//!   not tell that the full file can be decoded.
//! - **No file lock.** The header is read without a lock on the file. If a writer changes the
//!   file during the read, the result can be wrong. A wrong `NoPicture` removes no stamp. A wrong
//!   `Picture` stays until the next observation of the entry.
//! - **No picture for longer than the window.** A file that gives `NoPicture` two times, as
//!   guarantee 2 tells, loses its stamp. The cause can be temporary, for example an I/O error.
//!   The stamp comes back with the next `Picture` result.
//! - **Roots change.** After a roots change, the stamp from the old roots stays published until
//!   a result under the new roots changes it. In that time the stamp can be for a file that the
//!   new roots do not allow, or for another file than the new roots name. A result is accepted
//!   only if the roots did not change between the time its job was put in the queue and the time
//!   the result is applied. While the roots change again and again, no result is accepted.
//! - **Capacity.** The document builder permits at most [`MAX_STAMPED_PICTURES_PER_PANEL`]
//!   embeds in a document, so each picture of a built document has an entry. In a document with
//!   more different pictures, only the first ones in document order get a stamp.
//! - **Queue.** All jobs of all panels use one worker thread. A result arrives after the jobs
//!   that are in the queue before it. This module gives no time limit for that. If the worker
//!   thread cannot start or stops, no result arrives and no stamp changes.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{AssetRef, BlockBody, ConversationDocument, DocumentLimits, EmbedKind, Node};

use crate::conversation_assets::ConversationAssetRoots;

/// Maximum number of pictures with a stamp entry in one panel.
///
/// Equal to the embed limit of a wire document, so each image embed of a document that
/// `conversation-v1` can send has an entry.
pub(crate) const MAX_STAMPED_PICTURES_PER_PANEL: usize = DocumentLimits::MAX_EMBEDS_PER_DOCUMENT;

/// Maximum number of entries that one new worker document marks for a new observation.
pub(crate) const MAX_RECHECKS_PER_DOCUMENT: usize = 64;

/// Minimum publisher time between the first `NoPicture` result of a stamped picture and the
/// queue time of the observation job that can remove the stamp.
pub(crate) const PICTURE_SETTLE_WINDOW: Duration = Duration::from_millis(250);

/// Times after `Unstamped::since` at which the publisher observes a picture without a stamp
/// again, with no new worker document.
pub(crate) const UNSTAMPED_RETRY_OFFSETS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(7),
    Duration::from_secs(15),
    Duration::from_secs(31),
];

/// Stamp state of one picture of one panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StampState {
    /// No stamp. `since` is the publisher time when the entry was made or lost its stamp, or when
    /// a client came back to the held panel state.
    Unstamped { since: Instant },
    /// The last accepted result gave these dimensions.
    Stamped { dims: [u32; 2] },
    /// The stamp is kept, but one observation job found no picture at publisher time `since`.
    Doubted { dims: [u32; 2], since: Instant },
}

impl StampState {
    /// Dimensions to publish for the embed: the stamp, or `[0, 0]` when there is none.
    pub(crate) const fn published_dims(self) -> [u32; 2] {
        match self {
            Self::Unstamped { .. } => [0, 0],
            Self::Stamped { dims } | Self::Doubted { dims, .. } => dims,
        }
    }
}

/// Result of one job that looked at a picture file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StampEvent {
    /// The job read these pixel dimensions from the file.
    Picture([u32; 2]),
    /// An observation job that the publisher put in the queue at `queued_at` found no picture.
    NoPicture { queued_at: Instant },
}

/// The only function that changes a [`StampState`].
///
/// Returns the new state and the publisher time of the next observation that needs no new
/// worker document, if there is one. `now` is the publisher time when the result is applied.
pub(crate) fn transition(state: StampState, event: StampEvent, now: Instant) -> (StampState, Option<Instant>) {
    match (state, event) {
        (
            StampState::Unstamped { .. } | StampState::Stamped { .. } | StampState::Doubted { .. },
            StampEvent::Picture(dims),
        ) => (StampState::Stamped { dims }, None),
        (StampState::Unstamped { since }, StampEvent::NoPicture { queued_at }) => {
            (StampState::Unstamped { since }, unstamped_retry_after(since, queued_at))
        }
        (StampState::Stamped { dims }, StampEvent::NoPicture { .. }) => (
            StampState::Doubted { dims, since: now },
            Some(now + PICTURE_SETTLE_WINDOW),
        ),
        (StampState::Doubted { dims, since }, StampEvent::NoPicture { queued_at }) => {
            let confirm_from = since + PICTURE_SETTLE_WINDOW;
            if queued_at >= confirm_from {
                (
                    StampState::Unstamped { since: now },
                    unstamped_retry_after(now, queued_at),
                )
            } else {
                (StampState::Doubted { dims, since }, Some(confirm_from))
            }
        }
    }
}

/// First retry time of an unstamped picture that is later than `queued_at`.
fn unstamped_retry_after(since: Instant, queued_at: Instant) -> Option<Instant> {
    UNSTAMPED_RETRY_OFFSETS
        .iter()
        .map(|offset| since + *offset)
        .find(|retry_at| *retry_at > queued_at)
}

struct Entry {
    state: StampState,
    /// Publisher time from which the entry is due for a new observation job. Only
    /// [`PanelPictureStamps::queue_due`] clears it, when the service accepts the job.
    observe_at: Option<Instant>,
    /// Sequence number of the observation job of this entry that is in the queue or runs. Only
    /// the result of that job or [`PanelPictureStamps::restart_jobs`] clears it.
    in_flight: Option<u64>,
    /// Results with a sequence number at or below this value are stale.
    applied_seq: u64,
}

impl Entry {
    const fn new(issued_seq: u64, now: Instant) -> Self {
        Self {
            state: StampState::Unstamped { since: now },
            observe_at: Some(now),
            in_flight: None,
            applied_seq: issued_seq,
        }
    }

    /// Make the entry due for an observation job from `at`. An earlier due time stays.
    fn observe_from(&mut self, at: Instant) {
        self.observe_at = Some(self.observe_at.map_or(at, |due| due.min(at)));
    }
}

/// Stamps of the pictures in the newest worker document of one panel.
#[derive(Default)]
pub(crate) struct PanelPictureStamps {
    /// Allowed roots that observation jobs of this panel use.
    roots: Option<Arc<ConversationAssetRoots>>,
    /// Image assets of the newest worker document, in document order, each one time.
    order: Vec<AssetRef>,
    entries: HashMap<AssetRef, Entry>,
}

impl PanelPictureStamps {
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `true` if a job that resolves an asset under `roots` looks at the same file as the
    /// observation jobs of this panel.
    pub(crate) fn observes_under(&self, roots: &ConversationAssetRoots) -> bool {
        self.roots.as_deref() == Some(roots)
    }

    /// Set the allowed roots of the panel.
    ///
    /// When the roots change, each stamp stays, each result of an earlier job becomes stale, and
    /// each entry is due for an observation under the new roots. An entry whose observation job
    /// is in the queue or runs gets its next job when the stale result of that job arrives.
    /// `issued_seq` is the highest job sequence number that the picture service gave out up to
    /// now.
    pub(crate) fn sync_roots(&mut self, roots: ConversationAssetRoots, issued_seq: u64, now: Instant) {
        if self.observes_under(&roots) {
            return;
        }
        self.roots = Some(Arc::new(roots));
        for entry in self.entries.values_mut() {
            entry.applied_seq = issued_seq;
            entry.observe_from(now);
        }
    }

    /// Continue after a time with no subscriber, when the results of the earlier jobs had no
    /// panel state to go to. Each stamp stays, each earlier job is stale, and each entry is due
    /// for an observation. The retry times of an entry without a stamp start again.
    pub(crate) fn restart_jobs(&mut self, issued_seq: u64, now: Instant) {
        for entry in self.entries.values_mut() {
            if matches!(entry.state, StampState::Unstamped { .. }) {
                entry.state = StampState::Unstamped { since: now };
            }
            entry.in_flight = None;
            entry.applied_seq = issued_seq;
            entry.observe_from(now);
        }
    }

    /// Make the entries equal to the image assets of a new worker document.
    ///
    /// Keeps the entry of each picture that stays, drops the entry of each picture that left,
    /// and makes an entry without a stamp for each new picture. Then marks the entries with the
    /// oldest accepted result for a new observation.
    pub(crate) fn sync_document(&mut self, doc: &ConversationDocument, issued_seq: u64, now: Instant) {
        let order = unique_image_assets(doc);
        let mut entries = HashMap::with_capacity(order.len());
        for asset in &order {
            let entry = self
                .entries
                .remove(asset)
                .unwrap_or_else(|| Entry::new(issued_seq, now));
            entries.insert(asset.clone(), entry);
        }
        self.entries = entries;
        self.order = order;
        self.mark_oldest_for_recheck(now);
    }

    fn mark_oldest_for_recheck(&mut self, now: Instant) {
        let mut idle: Vec<(u64, &AssetRef)> = self
            .order
            .iter()
            .filter_map(|asset| {
                let entry = self.entries.get(asset)?;
                entry.in_flight.is_none().then_some((entry.applied_seq, asset))
            })
            .collect();
        // Stable sort: entries with an equal sequence number keep document order.
        idle.sort_by_key(|(applied_seq, _)| *applied_seq);
        for (_, asset) in idle.into_iter().take(MAX_RECHECKS_PER_DOCUMENT) {
            if let Some(entry) = self.entries.get_mut(asset) {
                entry.observe_from(now);
            }
        }
    }

    /// Put an observation job in the queue for each entry that is due and has none.
    ///
    /// `queue` returns the sequence number of the new job, or `None` when the service accepts no
    /// more observation jobs at this time. An entry that is not accepted stays due. Returns the
    /// earliest future time at which an entry without an observation job becomes due.
    pub(crate) fn queue_due(
        &mut self,
        now: Instant,
        mut queue: impl FnMut(&AssetRef, &Arc<ConversationAssetRoots>) -> Option<u64>,
    ) -> Option<Instant> {
        let roots = self.roots.as_ref()?;
        let mut next_due: Option<Instant> = None;
        let mut queue_open = true;
        for asset in &self.order {
            let Some(entry) = self.entries.get_mut(asset) else {
                continue;
            };
            let Some(observe_at) = entry.observe_at else {
                continue;
            };
            if entry.in_flight.is_some() {
                continue;
            }
            if observe_at > now {
                next_due = Some(next_due.map_or(observe_at, |prev| prev.min(observe_at)));
                continue;
            }
            if !queue_open {
                continue;
            }
            match queue(asset, roots) {
                Some(seq) => {
                    entry.in_flight = Some(seq);
                    entry.observe_at = None;
                }
                None => queue_open = false,
            }
        }
        next_due
    }

    /// Apply the result of the job with sequence number `seq` for `asset`.
    ///
    /// This is the only place that decides if a result is current. Returns `true` if the
    /// dimensions to publish for the picture changed.
    pub(crate) fn apply(&mut self, asset: &AssetRef, seq: u64, event: StampEvent, now: Instant) -> bool {
        let Some(entry) = self.entries.get_mut(asset) else {
            return false;
        };
        // The observation job of the entry is done, also when its result is stale.
        if entry.in_flight == Some(seq) {
            entry.in_flight = None;
        }
        if seq <= entry.applied_seq {
            return false;
        }
        entry.applied_seq = seq;
        let before = entry.state.published_dims();
        let (state, observe_at) = transition(entry.state, event, now);
        entry.state = state;
        if let Some(at) = observe_at {
            entry.observe_from(at);
        }
        state.published_dims() != before
    }

    /// Write the stamp of each image embed into `doc`: the stamp of its entry, or `(0, 0)` when
    /// the picture has no stamp or no entry. Embeds of other kinds are not changed.
    ///
    /// Copies the document only if a value changes. Returns `true` if a value changed.
    pub(crate) fn stamp_document(&self, doc: &mut Arc<ConversationDocument>) -> bool {
        let differs = doc.blocks.iter().any(|block| match &block.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => self.nodes_differ(nodes),
            BlockBody::ToolRun(_) | BlockBody::Question(_) | BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => {
                false
            }
        });
        if !differs {
            return false;
        }
        for block in &mut Arc::make_mut(doc).blocks {
            match &mut block.body {
                BlockBody::Person(nodes) | BlockBody::Agent(nodes) => self.stamp_nodes(nodes),
                BlockBody::ToolRun(_)
                | BlockBody::Question(_)
                | BlockBody::Divider(_)
                | BlockBody::QuestionsWaiting(_) => {}
            }
        }
        true
    }

    fn published_dims(&self, asset: &AssetRef) -> [u32; 2] {
        self.entries
            .get(asset)
            .map_or([0, 0], |entry| entry.state.published_dims())
    }

    fn nodes_differ(&self, nodes: &[Node]) -> bool {
        nodes.iter().any(|node| match node {
            Node::Embed(embed) => {
                embed.kind == EmbedKind::Image && [embed.width, embed.height] != self.published_dims(&embed.asset)
            }
            Node::Quote(children) => self.nodes_differ(children),
            Node::List { items, .. } => items.iter().any(|item| self.nodes_differ(&item.nodes)),
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => false,
        })
    }

    fn stamp_nodes(&self, nodes: &mut [Node]) {
        for node in nodes {
            match node {
                Node::Embed(embed) => {
                    if embed.kind == EmbedKind::Image {
                        [embed.width, embed.height] = self.published_dims(&embed.asset);
                    }
                }
                Node::Quote(children) => self.stamp_nodes(children),
                Node::List { items, .. } => {
                    for item in items {
                        self.stamp_nodes(&mut item.nodes);
                    }
                }
                Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
            }
        }
    }
}

/// Image assets of `doc` in document order, each one time, at most
/// [`MAX_STAMPED_PICTURES_PER_PANEL`].
fn unique_image_assets(doc: &ConversationDocument) -> Vec<AssetRef> {
    let mut assets: Vec<AssetRef> = Vec::new();
    let mut seen: HashSet<&AssetRef> = HashSet::new();
    for block in &doc.blocks {
        match &block.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => collect_image_assets(nodes, &mut assets, &mut seen),
            BlockBody::ToolRun(_) | BlockBody::Question(_) | BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => {
            }
        }
    }
    assets
}

fn collect_image_assets<'doc>(nodes: &'doc [Node], assets: &mut Vec<AssetRef>, seen: &mut HashSet<&'doc AssetRef>) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                if embed.kind == EmbedKind::Image
                    && assets.len() < MAX_STAMPED_PICTURES_PER_PANEL
                    && seen.insert(&embed.asset)
                {
                    assets.push(embed.asset.clone());
                }
            }
            Node::Quote(children) => collect_image_assets(children, assets, seen),
            Node::List { items, .. } => {
                for item in items {
                    collect_image_assets(&item.nodes, assets, seen);
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests;
