//! Pure automatic-save decision state for away-side conversation sent files.
//!
//! Performs zero file or network I/O. Tracks per-panel automatic-save counts and byte totals
//! for the current run of the app, and per-(panel, `stream_epoch`) deduplication of
//! `(asset_text, size_text)` pairs.
//!
//! Bounded storage:
//! - At most [`MAX_AUTO_SAVE_TRACKED_PANELS`] (256) panels are tracked; when full, the
//!   least-recently-used panel (oldest `last_touched` timestamp from the injected clock)
//!   is evicted first.
//! - At most [`MAX_AUTO_SAVE_DEDUPE_PER_PANEL`] (64) `(asset_text, size_text)` pairs are
//!   retained per panel for its current `stream_epoch`; when full, the oldest pair (FIFO)
//!   is evicted first.

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

pub use horizon_sync_protocol::CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES;
use horizon_sync_protocol::MAX_CONVERSATION_FILE_BYTES;

/// Maximum automatic sent-file saves per mirrored panel in one run of the app.
pub const MAX_AUTO_SAVES_PER_PANEL: usize = 20;

/// Maximum cumulative automatic sent-file bytes per mirrored panel in one run of the app (256 MiB).
pub const MAX_AUTO_SAVE_BYTES_PER_PANEL: u64 = MAX_CONVERSATION_FILE_BYTES;

/// Maximum distinct mirrored panels tracked by [`ConversationFileAutoSaveState`].
pub const MAX_AUTO_SAVE_TRACKED_PANELS: usize = 256;

/// Maximum `(asset_text, size_text)` deduplication entries retained per panel in one stream epoch.
pub const MAX_AUTO_SAVE_DEDUPE_PER_PANEL: usize = 64;

/// Decision for one conversation embed row on the away desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoSaveDecision {
    /// Automatically request and save the file (up to [`CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES`]).
    SaveAutomatically,
    /// Do not save automatically; offer a manual `Download` control instead.
    OfferDownload,
    /// Conversation sent-file download does not apply to this row or panel.
    NoSupport,
}

/// Stable identifier of one mirrored panel across revisions and stream epochs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AutoSavePanelKey {
    pub node_id: String,
    pub panel_id: String,
}

impl AutoSavePanelKey {
    #[must_use]
    pub fn new(node_id: impl Into<String>, panel_id: impl Into<String>) -> Self {
        Self {
            node_id: node_id.into(),
            panel_id: panel_id.into(),
        }
    }
}

/// Inputs required to decide whether one embed saves automatically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoSaveInput<'a> {
    /// Current value of the away-device automatic-save setting (`features.conversation_auto_save_files`).
    pub auto_save_enabled: bool,
    /// `true` when the panel is a mirrored panel from a home workstation.
    pub is_mirrored_panel: bool,
    /// Combined capability + Full access check (`SyncSubscriber::supports_conversation_files`).
    pub supports_conversation_files: bool,
    /// `true` when the embed is a sent-file row and not a picture.
    pub is_sent_file_non_picture: bool,
    /// `true` when this embed came in the first document after a subscribe, resync, reconnect,
    /// or new stream epoch ("older rows").
    pub in_initial_document: bool,
    /// `true` when the Conversation view of this panel was shown when the revision arrived.
    pub conversation_view_shown: bool,
    /// Current stream epoch of the panel's conversation stream.
    pub stream_epoch: u64,
    /// Untrusted asset text of the embed (used for deduplication with `size_text`).
    pub asset_text: &'a str,
    /// Size label text of the embed (used for deduplication with `asset_text`).
    pub size_text: &'a str,
}

struct PanelAutoSaveState {
    stream_epoch: u64,
    saved_in_epoch: VecDeque<(String, String)>,
    auto_save_count: usize,
    auto_save_bytes: u64,
    last_touched: Instant,
}

impl PanelAutoSaveState {
    fn new(stream_epoch: u64, now: Instant) -> Self {
        Self {
            stream_epoch,
            saved_in_epoch: VecDeque::new(),
            auto_save_count: 0,
            auto_save_bytes: 0,
            last_touched: now,
        }
    }

    fn sync_epoch(&mut self, stream_epoch: u64, now: Instant) {
        self.last_touched = now;
        if self.stream_epoch != stream_epoch {
            self.stream_epoch = stream_epoch;
            self.saved_in_epoch.clear();
        }
    }

    fn already_saved_in_epoch(&self, asset_text: &str, size_text: &str) -> bool {
        self.saved_in_epoch
            .iter()
            .any(|(asset, size)| asset == asset_text && size == size_text)
    }

    fn record_saved_in_epoch(&mut self, asset_text: &str, size_text: &str) {
        if self.saved_in_epoch.len() >= MAX_AUTO_SAVE_DEDUPE_PER_PANEL {
            self.saved_in_epoch.pop_front();
        }
        self.saved_in_epoch
            .push_back((asset_text.to_owned(), size_text.to_owned()));
    }
}

/// Pure per-panel automatic-save decision state for the current run of the app.
#[derive(Default)]
pub struct ConversationFileAutoSaveState {
    panels: HashMap<AutoSavePanelKey, PanelAutoSaveState>,
}

impl ConversationFileAutoSaveState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn tracked_panel_count(&self) -> usize {
        self.panels.len()
    }

    /// Evaluate whether `input` should save automatically, offer `Download`, or show no support.
    ///
    /// When this returns [`AutoSaveDecision::SaveAutomatically`], the `(asset_text, size_text)`
    /// pair is recorded for `(panel, stream_epoch)` and the panel's per-run automatic-save count
    /// is incremented immediately. Call [`Self::record_auto_save_bytes`] once the transfer's
    /// byte size is known.
    ///
    /// This decision does not know the size of the file. The caller sends the automatic request
    /// with `max_bytes` = [`CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES`], so the home refuses a larger
    /// file. The byte total counts a file when its save finishes: saves that already run can take
    /// the total above [`MAX_AUTO_SAVE_BYTES_PER_PANEL`], and the count bound keeps one panel below
    /// [`MAX_AUTO_SAVES_PER_PANEL`] files of at most that request size in one run.
    pub fn decide(&mut self, panel: &AutoSavePanelKey, input: &AutoSaveInput<'_>, now: Instant) -> AutoSaveDecision {
        if !input.is_mirrored_panel || !input.supports_conversation_files || !input.is_sent_file_non_picture {
            return AutoSaveDecision::NoSupport;
        }

        // Update epoch tracking even when we refuse an automatic save (for example, on the
        // initial document of a new stream epoch), without evicting anything if not needed.
        if let Some(state) = self.panels.get_mut(panel) {
            state.sync_epoch(input.stream_epoch, now);
        }

        if !input.auto_save_enabled || input.in_initial_document || !input.conversation_view_shown {
            return AutoSaveDecision::OfferDownload;
        }

        if let Some(state) = self.panels.get(panel)
            && (state.auto_save_count >= MAX_AUTO_SAVES_PER_PANEL
                || state.auto_save_bytes >= MAX_AUTO_SAVE_BYTES_PER_PANEL
                || state.already_saved_in_epoch(input.asset_text, input.size_text))
        {
            return AutoSaveDecision::OfferDownload;
        }

        let state = self.get_or_insert_panel(panel, input.stream_epoch, now);
        state.sync_epoch(input.stream_epoch, now);
        state.record_saved_in_epoch(input.asset_text, input.size_text);
        state.auto_save_count = state.auto_save_count.saturating_add(1);
        AutoSaveDecision::SaveAutomatically
    }

    /// Add `bytes` to the per-run automatic-save byte total of `panel`.
    pub fn record_auto_save_bytes(&mut self, panel: &AutoSavePanelKey, bytes: u64, now: Instant) {
        if let Some(state) = self.panels.get_mut(panel) {
            state.last_touched = now;
            state.auto_save_bytes = state.auto_save_bytes.saturating_add(bytes);
        }
    }

    fn get_or_insert_panel(
        &mut self,
        panel: &AutoSavePanelKey,
        stream_epoch: u64,
        now: Instant,
    ) -> &mut PanelAutoSaveState {
        if !self.panels.contains_key(panel) && self.panels.len() >= MAX_AUTO_SAVE_TRACKED_PANELS {
            self.evict_least_recently_used();
        }
        self.panels
            .entry(panel.clone())
            .or_insert_with(|| PanelAutoSaveState::new(stream_epoch, now))
    }

    fn evict_least_recently_used(&mut self) {
        let oldest = self
            .panels
            .iter()
            .min_by_key(|(_, state)| state.last_touched)
            .map(|(key, _)| key.clone());
        if let Some(key) = oldest {
            self.panels.remove(&key);
        }
    }
}
