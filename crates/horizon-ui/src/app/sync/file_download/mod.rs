//! Away-side download state for agent-sent files in mirrored Conversation panels.
//!
//! # Keying and bounds
//!
//! - **Row key:** `(panel_id, stream_epoch, asset_text, size_text)` ([`DownloadRowKey`]),
//!   never the block id (block ids can shift when history changes).
//! - **Per-panel bound:** at most [`MAX_ROWS_PER_PANEL`] (`64`) tracked rows per panel.
//! - **App-wide bound:** at most [`MAX_ROWS_TOTAL`] (`512`) tracked rows across all panels.
//! - **Eviction:** when inserting a new row would exceed either bound, the oldest row
//!   (lowest insertion sequence) that is neither `Waiting` nor `Saving` is dropped so it
//!   shows `Ready` again. Active `Waiting` and `Saving` rows are never evicted.
//! - **Lifecycle cleanup:** closing or unsubscribing a panel ([`ConversationFileDownloads::clear_panel`]),
//!   advancing a panel's stream epoch ([`ConversationFileDownloads::observe_panel_stream_epoch`]),
//!   or clearing mirrors cancels every running save for that panel and drops its rows.
//! - **Idle zero-work:** [`ConversationFileDownloads::has_live_rows`] answers in O(1) whether
//!   any row is `Waiting`, `Saving`, opening, or displaying a missing-file notice, and
//!   [`ConversationFileDownloads::advance_if_live`] returns immediately without allocating,
//!   reconciling, polling handles, or requesting repaints when nothing is live.

mod actions;
mod auto;
mod error;
mod handle;
mod painter;

#[cfg(test)]
mod auto_tests;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use horizon_conversation::{Embed, parse_sent_file_size_bytes};
use horizon_core::PanelId;
use horizon_core::sync::{
    AutoSavePanelKey, CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES, ConversationFileAutoSaveState,
    ConversationFileFetchRequest, ConversationFileSaveError, ConversationFileSaveEvent, ConversationFileSaveWake,
    MAX_CONVERSATION_FILE_BYTES,
};

use crate::conversation_view::{SentFileFailure, SentFileRowState};

pub(in crate::app) use self::actions::PendingSentFileAction;
pub(in crate::app) use self::auto::AutoSaveCandidate;
use self::auto::AutoSaveTracker;
#[cfg(test)]
pub(crate) use self::error::classify_fetch_error;
pub(crate) use self::error::{SaveErrorOutcome, classify_save_error};
pub(crate) use self::handle::{
    DownloadsFolderFn, OpenDispatcher, OpenOutcome, OpenRequest, SaveHandle, default_downloads_folder,
    default_open_dispatcher,
};
pub(in crate::app) use self::painter::{
    MirroredSentFilePainter, find_embed, find_sent_file_embed, mirrored_sent_files_supported,
};

/// Maximum tracked download rows per mirrored panel.
pub const MAX_ROWS_PER_PANEL: usize = 64;

/// Maximum tracked download rows across the entire application.
pub const MAX_ROWS_TOTAL: usize = 512;

/// Duration a `"The saved file is not there"` notice stays visible before reverting to Ready.
pub const MISSING_FILE_NOTICE_TTL: Duration = Duration::from_secs(4);

/// Stable identity of one sent-file row across history shifts.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct DownloadRowKey {
    pub(crate) panel_id: PanelId,
    pub(crate) stream_epoch: u64,
    pub(crate) asset: String,
    pub(crate) size_text: String,
}

impl DownloadRowKey {
    #[must_use]
    pub(crate) fn new(panel_id: PanelId, stream_epoch: u64, asset: &str, size_text: &str) -> Self {
        Self {
            panel_id,
            stream_epoch,
            asset: asset.to_owned(),
            size_text: size_text.to_owned(),
        }
    }
}

/// Current mirrored-panel status observed during per-frame reconciliation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelDownloadStatus {
    /// Panel is still subscribed and reports a known non-zero stream epoch.
    ActiveEpoch(u64),
    /// Panel is still subscribed, but its stream epoch is not yet known (`0`).
    EpochUnknown,
    /// Panel was closed, is no longer remote, or lost its conversation subscription.
    Inactive,
}

/// Result of one per-frame [`ConversationFileDownloads::poll`] call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DownloadPollOutcome {
    pub(crate) request_repaint: bool,
    pub(crate) repaint_after: Option<Duration>,
}

impl DownloadPollOutcome {
    #[must_use]
    pub(crate) const fn idle() -> Self {
        Self {
            request_repaint: false,
            repaint_after: None,
        }
    }
}

enum RowPhase {
    BusyReady,
    ReadyKnownSize {
        total_size: u64,
    },
    Waiting {
        handle: Box<dyn SaveHandle>,
    },
    Saving {
        handle: Box<dyn SaveHandle>,
        received: u64,
        total: u64,
    },
    Saved {
        path: PathBuf,
        pending_open: Option<Receiver<OpenOutcome>>,
    },
    SavedMissing {
        shown_at: Instant,
    },
    Failed(SentFileFailure),
    TooLarge {
        total_size: u64,
    },
}

impl RowPhase {
    const fn is_active_save(&self) -> bool {
        matches!(self, Self::Waiting { .. } | Self::Saving { .. })
    }

    const fn has_pending_open(&self) -> bool {
        matches!(
            self,
            Self::Saved {
                pending_open: Some(_),
                ..
            }
        )
    }

    const fn is_missing_notice(&self) -> bool {
        matches!(self, Self::SavedMissing { .. })
    }

    const fn to_row_state(&self) -> SentFileRowState {
        match self {
            Self::BusyReady => SentFileRowState::Ready {
                busy: true,
                known_size: None,
            },
            Self::ReadyKnownSize { total_size } => SentFileRowState::Ready {
                busy: false,
                known_size: Some(*total_size),
            },
            Self::Waiting { .. } => SentFileRowState::Waiting,
            Self::Saving { received, total, .. } => SentFileRowState::Saving {
                received: *received,
                total: *total,
            },
            Self::Saved { .. } => SentFileRowState::Saved,
            Self::SavedMissing { .. } => SentFileRowState::SavedMissing,
            Self::Failed(failure) => SentFileRowState::Failed(*failure),
            Self::TooLarge { total_size } => SentFileRowState::TooLarge {
                total_size: *total_size,
            },
        }
    }

    fn cancel_if_active(&mut self) {
        match self {
            Self::Waiting { handle } | Self::Saving { handle, .. } => handle.cancel(),
            Self::BusyReady
            | Self::ReadyKnownSize { .. }
            | Self::Saved { .. }
            | Self::SavedMissing { .. }
            | Self::Failed(_)
            | Self::TooLarge { .. } => {}
        }
    }
}

struct RowEntry {
    seq: u64,
    auto_panel: Option<AutoSavePanelKey>,
    phase: RowPhase,
}

#[derive(Default)]
struct RowCounters {
    active_saves: usize,
    pending_opens: usize,
    missing_notices: usize,
}

impl RowCounters {
    const fn is_idle(&self) -> bool {
        self.active_saves == 0 && self.pending_opens == 0 && self.missing_notices == 0
    }

    fn increment(&mut self, phase: &RowPhase) {
        if phase.is_active_save() {
            self.active_saves = self.active_saves.saturating_add(1);
        }
        if phase.has_pending_open() {
            self.pending_opens = self.pending_opens.saturating_add(1);
        }
        if phase.is_missing_notice() {
            self.missing_notices = self.missing_notices.saturating_add(1);
        }
    }

    fn decrement(&mut self, phase: &RowPhase) {
        if phase.is_active_save() {
            self.active_saves = self.active_saves.saturating_sub(1);
        }
        if phase.has_pending_open() {
            self.pending_opens = self.pending_opens.saturating_sub(1);
        }
        if phase.is_missing_notice() {
            self.missing_notices = self.missing_notices.saturating_sub(1);
        }
    }

    fn clear(&mut self) {
        self.active_saves = 0;
        self.pending_opens = 0;
        self.missing_notices = 0;
    }
}

/// Application-wide state for mirrored conversation sent-file downloads.
pub(in crate::app) struct ConversationFileDownloads {
    rows: HashMap<DownloadRowKey, RowEntry>,
    next_seq: u64,
    counters: RowCounters,
    downloads_folder: DownloadsFolderFn,
    opener: OpenDispatcher,
    auto_save_state: ConversationFileAutoSaveState,
    auto_tracker: AutoSaveTracker,
}

impl Default for ConversationFileDownloads {
    fn default() -> Self {
        Self {
            rows: HashMap::new(),
            next_seq: 0,
            counters: RowCounters::default(),
            downloads_folder: default_downloads_folder(),
            opener: default_open_dispatcher(),
            auto_save_state: ConversationFileAutoSaveState::new(),
            auto_tracker: AutoSaveTracker::default(),
        }
    }
}

impl ConversationFileDownloads {
    #[cfg(test)]
    pub(crate) fn with_seams(downloads_folder: DownloadsFolderFn, opener: OpenDispatcher) -> Self {
        Self {
            downloads_folder,
            opener,
            ..Self::default()
        }
    }

    /// O(1) check whether any row is `Waiting`, `Saving`, has a pending open check, or
    /// holds an expiring `SavedMissing` notice.
    #[must_use]
    pub(crate) const fn has_live_rows(&self) -> bool {
        !self.counters.is_idle()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    #[must_use]
    pub(crate) fn has_row(&self, key: &DownloadRowKey) -> bool {
        self.rows.contains_key(key)
    }

    #[must_use]
    pub(crate) fn tracked_panels(&self) -> Vec<PanelId> {
        let mut seen = HashSet::new();
        for key in self.rows.keys() {
            seen.insert(key.panel_id);
        }
        seen.into_iter().collect()
    }

    /// Pure read-only lookup of the display state for `embed` on `(panel_id, stream_epoch)`.
    #[must_use]
    pub(crate) fn row_state(&self, panel_id: PanelId, stream_epoch: u64, embed: &Embed) -> SentFileRowState {
        let key = DownloadRowKey::new(panel_id, stream_epoch, embed.asset.as_str(), &embed.fallback);
        if let Some(entry) = self.rows.get(&key) {
            return entry.phase.to_row_state();
        }
        if let Some(bytes) = parse_sent_file_size_bytes(&embed.fallback)
            && bytes > MAX_CONVERSATION_FILE_BYTES
        {
            return SentFileRowState::TooLarge { total_size: bytes };
        }
        SentFileRowState::Ready {
            busy: false,
            known_size: None,
        }
    }

    /// Start a manual download for `key`, enforcing the hard size limit and map bounds.
    ///
    /// Returns `true` when the row state changed and needs a repaint.
    pub(crate) fn start_download<F>(
        &mut self,
        key: DownloadRowKey,
        request: ConversationFileFetchRequest,
        wake: ConversationFileSaveWake,
        starter: F,
    ) -> bool
    where
        F: FnOnce(
            ConversationFileFetchRequest,
            PathBuf,
            &str,
            ConversationFileSaveWake,
        ) -> Result<Box<dyn SaveHandle>, ConversationFileSaveError>,
    {
        self.start_download_inner(key, None, request, wake, starter)
    }

    /// Start an automatic download for `key`, enforcing the automatic size limit and quiet failure.
    pub(crate) fn start_automatic_download<F>(
        &mut self,
        key: DownloadRowKey,
        auto_panel: AutoSavePanelKey,
        request: ConversationFileFetchRequest,
        wake: ConversationFileSaveWake,
        starter: F,
    ) -> bool
    where
        F: FnOnce(
            ConversationFileFetchRequest,
            PathBuf,
            &str,
            ConversationFileSaveWake,
        ) -> Result<Box<dyn SaveHandle>, ConversationFileSaveError>,
    {
        self.start_download_inner(key, Some(auto_panel), request, wake, starter)
    }

    fn start_download_inner<F>(
        &mut self,
        key: DownloadRowKey,
        auto_panel: Option<AutoSavePanelKey>,
        request: ConversationFileFetchRequest,
        wake: ConversationFileSaveWake,
        starter: F,
    ) -> bool
    where
        F: FnOnce(
            ConversationFileFetchRequest,
            PathBuf,
            &str,
            ConversationFileSaveWake,
        ) -> Result<Box<dyn SaveHandle>, ConversationFileSaveError>,
    {
        let automatic = auto_panel.is_some();
        let size_limit = if automatic {
            CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES
        } else {
            MAX_CONVERSATION_FILE_BYTES
        };
        if let Some(bytes) = parse_sent_file_size_bytes(&key.size_text)
            && bytes > size_limit
        {
            return false;
        }
        if automatic {
            if self.rows.contains_key(&key) {
                return false;
            }
        } else if let Some(existing) = self.rows.get(&key)
            && (existing.phase.is_active_save() || matches!(existing.phase, RowPhase::TooLarge { .. }))
        {
            return false;
        }
        self.observe_panel_stream_epoch(key.panel_id, key.stream_epoch);
        let Some(target_dir) = (self.downloads_folder)() else {
            if automatic {
                return false;
            }
            self.insert_row(key, None, RowPhase::Failed(SentFileFailure::CouldNotSave));
            return true;
        };
        let asset_text = key.asset.clone();
        match starter(request, target_dir, &asset_text, wake) {
            Ok(handle) => {
                self.insert_row(key, auto_panel, RowPhase::Waiting { handle });
                true
            }
            Err(error) => self.apply_error_outcome(key, auto_panel, classify_save_error(error)),
        }
    }

    /// Cancel an active download or dismiss a missing-file notice, returning the row to Ready.
    pub(crate) fn cancel_or_dismiss(&mut self, key: &DownloadRowKey) -> bool {
        let Some(mut removed) = self.rows.remove(key) else {
            return false;
        };
        removed.phase.cancel_if_active();
        self.counters.decrement(&removed.phase);
        true
    }

    /// Open a saved file off the UI thread, checking first that it still exists on disk.
    pub(crate) fn open_saved_file(&mut self, key: &DownloadRowKey, wake: ConversationFileSaveWake) {
        let Some(entry) = self.rows.get_mut(key) else {
            return;
        };
        let RowPhase::Saved { path, pending_open } = &mut entry.phase else {
            return;
        };
        if pending_open.is_some() {
            return;
        }
        let rx = (self.opener)(OpenRequest::File(path.clone()), wake);
        *pending_open = Some(rx);
        self.counters.pending_opens = self.counters.pending_opens.saturating_add(1);
    }

    /// Open the saved file's folder (`Downloads/Horizon`) off the UI thread.
    pub(crate) fn show_in_folder(&mut self, key: &DownloadRowKey, wake: ConversationFileSaveWake) {
        let folder = match self.rows.get(key) {
            Some(entry) => match &entry.phase {
                RowPhase::Saved { path, .. } => path.parent().map(PathBuf::from).or_else(|| (self.downloads_folder)()),
                _ => return,
            },
            None => return,
        };
        let Some(folder) = folder else {
            return;
        };
        let _ = (self.opener)(OpenRequest::Folder(folder), wake);
    }

    /// Reconcile tracked panels and poll active handles only while at least one row is live.
    ///
    /// Returns `(false, DownloadPollOutcome::idle())` before any allocation, panel lookup,
    /// handle call, or repaint request when only passive rows exist.
    pub(crate) fn advance_if_live<F>(&mut self, now: Instant, mut panel_status: F) -> (bool, DownloadPollOutcome)
    where
        F: FnMut(PanelId) -> PanelDownloadStatus,
    {
        if !self.has_live_rows() {
            return (false, DownloadPollOutcome::idle());
        }
        for panel_id in self.tracked_panels() {
            match panel_status(panel_id) {
                PanelDownloadStatus::ActiveEpoch(epoch) => self.observe_panel_stream_epoch(panel_id, epoch),
                PanelDownloadStatus::EpochUnknown => {}
                PanelDownloadStatus::Inactive => self.clear_panel(panel_id),
            }
        }
        (true, self.poll(now))
    }

    /// Poll active save handles, pending off-UI-thread open checks, and expiring missing-file notices.
    ///
    /// Makes zero handle calls and requests zero repaints when idle.
    pub(crate) fn poll(&mut self, now: Instant) -> DownloadPollOutcome {
        if self.counters.is_idle() {
            return DownloadPollOutcome::idle();
        }
        let mut outcome = DownloadPollOutcome::idle();
        let mut transitions: Vec<(DownloadRowKey, PollTransition)> = Vec::new();

        for (key, entry) in &mut self.rows {
            match &mut entry.phase {
                RowPhase::Waiting { handle } => {
                    if let Some(next) = poll_waiting_handle(handle.as_ref(), &mut outcome) {
                        transitions.push((key.clone(), next.into_transition(entry.auto_panel.is_some())));
                    }
                }
                RowPhase::Saving {
                    handle,
                    received,
                    total,
                } => {
                    if let Some(term) = poll_saving_handle(handle.as_ref(), received, total, &mut outcome) {
                        transitions.push((key.clone(), term.into_transition(entry.auto_panel.is_some())));
                    }
                }
                RowPhase::Saved { pending_open, .. } => {
                    if let Some(rx) = pending_open {
                        match rx.try_recv() {
                            Ok(OpenOutcome::FileMissing) => {
                                *pending_open = None;
                                self.counters.pending_opens = self.counters.pending_opens.saturating_sub(1);
                                transitions.push((
                                    key.clone(),
                                    PollTransition::Replace(RowPhase::SavedMissing { shown_at: now }),
                                ));
                                outcome.request_repaint = true;
                            }
                            Ok(OpenOutcome::Opened | OpenOutcome::Failed) | Err(TryRecvError::Disconnected) => {
                                *pending_open = None;
                                self.counters.pending_opens = self.counters.pending_opens.saturating_sub(1);
                            }
                            Err(TryRecvError::Empty) => {}
                        }
                    }
                }
                RowPhase::SavedMissing { shown_at } => {
                    let elapsed = now.saturating_duration_since(*shown_at);
                    if elapsed >= MISSING_FILE_NOTICE_TTL {
                        transitions.push((key.clone(), PollTransition::Remove));
                        outcome.request_repaint = true;
                    } else {
                        let remaining = MISSING_FILE_NOTICE_TTL.saturating_sub(elapsed);
                        outcome.repaint_after = Some(match outcome.repaint_after {
                            Some(prev) => prev.min(remaining),
                            None => remaining,
                        });
                    }
                }
                RowPhase::BusyReady
                | RowPhase::ReadyKnownSize { .. }
                | RowPhase::Failed(_)
                | RowPhase::TooLarge { .. } => {}
            }
        }

        self.apply_poll_transitions(transitions, now);
        outcome
    }

    fn apply_poll_transitions(&mut self, transitions: Vec<(DownloadRowKey, PollTransition)>, now: Instant) {
        for (key, transition) in transitions {
            match transition {
                PollTransition::ToSaving { received, total } => {
                    if let Some(entry) = self.rows.get_mut(&key) {
                        let old = std::mem::replace(&mut entry.phase, RowPhase::BusyReady);
                        if let RowPhase::Waiting { handle } = old {
                            entry.phase = RowPhase::Saving {
                                handle,
                                received,
                                total,
                            };
                        } else {
                            entry.phase = old;
                        }
                    }
                }
                PollTransition::Saved { path, total_size } => {
                    if let Some(entry) = self.rows.get_mut(&key) {
                        if let Some(panel_key) = entry.auto_panel.as_ref() {
                            self.auto_save_state.record_auto_save_bytes(panel_key, total_size, now);
                        }
                        let next_phase = RowPhase::Saved {
                            path,
                            pending_open: None,
                        };
                        self.counters.decrement(&entry.phase);
                        self.counters.increment(&next_phase);
                        entry.phase = next_phase;
                    }
                }
                PollTransition::Replace(next_phase) => {
                    if let Some(entry) = self.rows.get_mut(&key) {
                        self.counters.decrement(&entry.phase);
                        self.counters.increment(&next_phase);
                        entry.phase = next_phase;
                    }
                }
                PollTransition::Remove => {
                    if let Some(removed) = self.rows.remove(&key) {
                        self.counters.decrement(&removed.phase);
                    }
                }
            }
        }
    }

    /// Cancel all running saves for `panel_id`, drop its rows, and drop its auto-save watch.
    pub(crate) fn clear_panel(&mut self, panel_id: PanelId) {
        self.drop_matching(|key| key.panel_id == panel_id);
        self.auto_tracker.clear_panel(panel_id);
    }

    /// When a panel advances to a new `stream_epoch`, cancel running saves from older epochs
    /// and drop their rows.
    pub(crate) fn observe_panel_stream_epoch(&mut self, panel_id: PanelId, stream_epoch: u64) {
        if self.rows.is_empty() {
            return;
        }
        let has_stale = self
            .rows
            .keys()
            .any(|key| key.panel_id == panel_id && key.stream_epoch != stream_epoch);
        if has_stale {
            self.drop_matching(|key| key.panel_id == panel_id && key.stream_epoch != stream_epoch);
        }
    }

    /// Cancel every running save across the app, drop all rows, and clear all auto-save watches.
    pub(crate) fn clear_all(&mut self) {
        for entry in self.rows.values_mut() {
            entry.phase.cancel_if_active();
        }
        self.rows.clear();
        self.counters.clear();
        self.auto_tracker.clear_all();
    }

    fn apply_error_outcome(
        &mut self,
        key: DownloadRowKey,
        auto_panel: Option<AutoSavePanelKey>,
        outcome: SaveErrorOutcome,
    ) -> bool {
        if auto_panel.is_some() {
            if let SaveErrorOutcome::TooLarge { total_size } = outcome
                && total_size > 0
            {
                self.insert_row(key, auto_panel, RowPhase::ReadyKnownSize { total_size });
                return true;
            }
            return self.cancel_or_dismiss(&key);
        }
        match outcome {
            SaveErrorOutcome::Busy => self.insert_row(key, None, RowPhase::BusyReady),
            SaveErrorOutcome::TooLarge { total_size } => {
                self.insert_row(key, None, RowPhase::TooLarge { total_size });
            }
            SaveErrorOutcome::Cancelled => {
                let _ = self.cancel_or_dismiss(&key);
            }
            SaveErrorOutcome::Failed(failure) => self.insert_row(key, None, RowPhase::Failed(failure)),
        }
        true
    }

    fn insert_row(&mut self, key: DownloadRowKey, auto_panel: Option<AutoSavePanelKey>, mut phase: RowPhase) {
        if let Some(existing) = self.rows.get_mut(&key) {
            existing.phase.cancel_if_active();
            self.counters.decrement(&existing.phase);
            self.counters.increment(&phase);
            self.next_seq = self.next_seq.saturating_add(1);
            existing.seq = self.next_seq;
            existing.auto_panel = auto_panel;
            existing.phase = phase;
            return;
        }
        if !self.evict_if_full(key.panel_id) {
            phase.cancel_if_active();
            return;
        }
        self.counters.increment(&phase);
        self.next_seq = self.next_seq.saturating_add(1);
        self.rows.insert(
            key,
            RowEntry {
                seq: self.next_seq,
                auto_panel,
                phase,
            },
        );
    }

    fn evict_if_full(&mut self, panel_id: PanelId) -> bool {
        let panel_count = self.rows.keys().filter(|k| k.panel_id == panel_id).count();
        if panel_count >= MAX_ROWS_PER_PANEL {
            let victim = self
                .rows
                .iter()
                .filter(|(k, v)| k.panel_id == panel_id && !v.phase.is_active_save())
                .min_by_key(|(_, v)| v.seq)
                .map(|(k, _)| k.clone());
            let Some(victim_key) = victim else {
                return false;
            };
            if let Some(removed) = self.rows.remove(&victim_key) {
                self.counters.decrement(&removed.phase);
            }
        }
        if self.rows.len() >= MAX_ROWS_TOTAL {
            let victim = self
                .rows
                .iter()
                .filter(|(_, v)| !v.phase.is_active_save())
                .min_by_key(|(_, v)| v.seq)
                .map(|(k, _)| k.clone());
            let Some(victim_key) = victim else {
                return false;
            };
            if let Some(removed) = self.rows.remove(&victim_key) {
                self.counters.decrement(&removed.phase);
            }
        }
        true
    }

    fn drop_matching<P: Fn(&DownloadRowKey) -> bool>(&mut self, predicate: P) {
        let keys: Vec<DownloadRowKey> = self.rows.keys().filter(|k| predicate(k)).cloned().collect();
        for key in keys {
            if let Some(mut removed) = self.rows.remove(&key) {
                removed.phase.cancel_if_active();
                self.counters.decrement(&removed.phase);
            }
        }
    }
}

enum PollTransition {
    ToSaving { received: u64, total: u64 },
    Saved { path: PathBuf, total_size: u64 },
    Replace(RowPhase),
    Remove,
}

enum NextFromActive {
    Saving { received: u64, total: u64 },
    Saved { path: PathBuf, total_size: u64 },
    Error(SaveErrorOutcome),
}

impl NextFromActive {
    fn into_transition(self, automatic: bool) -> PollTransition {
        match self {
            Self::Saving { received, total } => PollTransition::ToSaving { received, total },
            Self::Saved { path, total_size } => PollTransition::Saved { path, total_size },
            Self::Error(err_outcome) => {
                if automatic {
                    if let SaveErrorOutcome::TooLarge { total_size } = err_outcome
                        && total_size > 0
                    {
                        return PollTransition::Replace(RowPhase::ReadyKnownSize { total_size });
                    }
                    return PollTransition::Remove;
                }
                match err_outcome {
                    SaveErrorOutcome::Cancelled => PollTransition::Remove,
                    SaveErrorOutcome::Busy => PollTransition::Replace(RowPhase::BusyReady),
                    SaveErrorOutcome::TooLarge { total_size } => {
                        PollTransition::Replace(RowPhase::TooLarge { total_size })
                    }
                    SaveErrorOutcome::Failed(failure) => PollTransition::Replace(RowPhase::Failed(failure)),
                }
            }
        }
    }
}

fn poll_waiting_handle(handle: &dyn SaveHandle, outcome: &mut DownloadPollOutcome) -> Option<NextFromActive> {
    let mut next_phase = None;
    while let Some(event) = handle.try_recv() {
        outcome.request_repaint = true;
        match event {
            ConversationFileSaveEvent::Started { total_size } => {
                let (received, total) = handle.progress();
                next_phase = Some(NextFromActive::Saving {
                    received,
                    total: total.max(total_size),
                });
            }
            ConversationFileSaveEvent::Saved { path, total_size } => {
                next_phase = Some(NextFromActive::Saved { path, total_size });
                break;
            }
            ConversationFileSaveEvent::Failed(error) => {
                next_phase = Some(NextFromActive::Error(classify_save_error(error)));
                break;
            }
        }
    }
    next_phase
}

fn poll_saving_handle(
    handle: &dyn SaveHandle,
    received: &mut u64,
    total: &mut u64,
    outcome: &mut DownloadPollOutcome,
) -> Option<NextFromActive> {
    let mut terminal = None;
    while let Some(event) = handle.try_recv() {
        outcome.request_repaint = true;
        match event {
            ConversationFileSaveEvent::Started { total_size } => {
                *total = (*total).max(total_size);
            }
            ConversationFileSaveEvent::Saved { path, total_size } => {
                terminal = Some(NextFromActive::Saved { path, total_size });
                break;
            }
            ConversationFileSaveEvent::Failed(error) => {
                terminal = Some(NextFromActive::Error(classify_save_error(error)));
                break;
            }
        }
    }
    if terminal.is_none() {
        let (new_received, new_total) = handle.progress();
        let updated_total = new_total.max(*total);
        if new_received != *received || updated_total != *total {
            *received = new_received;
            *total = updated_total;
            outcome.request_repaint = true;
        }
    }
    terminal
}
