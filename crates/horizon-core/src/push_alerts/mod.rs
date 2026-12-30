//! Durable away-device push alert scheduler with presence suppression, snooze,
//! rate-limited digest bundling, and separate silent clear/badge updates.

mod question;
mod quiet_hours;
pub mod relay;
pub mod runtime;
pub mod store;

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use self::question::{
    MAX_QUESTION_LABEL_CHARS, MAX_RECENT_QUESTIONS, PlainQuestion, PushSubject, QUESTION_ALERT_DELAY_SECS,
    QUESTION_REPEAT_SILENT_SECS, QUESTION_SETTLE_SECS, RecentQuestionAlert, StoredPlainQuestion,
    plain_question_asks_hash,
};
use self::question::{clean_question_text, clean_text_bounded, is_recent_question_repeat, record_recent_question};
pub use self::quiet_hours::QuietHours;

/// Wait after eligibility before sending an alert so quick desktop answers stay silent.
pub const ALERT_DELAY_SECS: u64 = 20;
/// Shortest wait after the owner goes away, longer than a usual reconnect.
pub const PRESENCE_SETTLE_SECS: u64 = 10;
/// Suppress alerts while the home recorded local keyboard/pointer input within this window.
pub const LOCAL_PRESENCE_SECS: u64 = 120;
/// Send sound on the first alert in this window; subsequent alerts arrive quietly.
pub const SOUND_WINDOW_SECS: u64 = 300;
/// Maximum alert pushes per hour per device before deferring into a digest summary.
pub const ALERTS_PER_HOUR: usize = 12;
/// Separate ceiling per hour for silent clear/badge updates (`remove = true`).
pub const REMOVES_PER_HOUR: usize = 60;
/// Sliding window duration in seconds for both alert and clear/badge ceilings.
pub const RATE_WINDOW_SECS: u64 = 3600;
/// Maximum duration of a single snooze request (30 days).
pub const MAX_SNOOZE_SECS: u64 = 30 * 24 * 3600;
/// Maximum single-line length (in Unicode scalar values) of panel/workspace labels.
pub const MAX_LABEL_CHARS: usize = 60;
/// Maximum length (in bytes) of identifiers stored in the scheduler.
pub const MAX_ID_BYTES: usize = 128;
/// Maximum number of simultaneously unhandled prompts retained durably.
pub const MAX_UNHANDLED: usize = 256;
/// Maximum number of active snooze entries retained durably.
pub const MAX_SNOOZES: usize = 256;
/// Maximum number of coalesced per-collapse-key clear updates retained when the clear ceiling is full.
pub const MAX_PENDING_CLEARS: usize = 256;
/// Fixed home-wide collapse key used for rate-limit summary digests so clears can remove them.
const DIGEST_COLLAPSE_KEY: &str = "digest:home";

/// Preset snooze durations exposed to callers alongside custom target timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SnoozePreset {
    Minutes15,
    Minutes30,
    Hour1,
    Hours4,
}

impl SnoozePreset {
    #[must_use]
    pub const fn duration_secs(self) -> u64 {
        match self {
            Self::Minutes15 => 15 * 60,
            Self::Minutes30 => 30 * 60,
            Self::Hour1 => 3600,
            Self::Hours4 => 4 * 3600,
        }
    }
}

/// Target scope of a snooze rule.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SnoozeScope {
    Prompt(String),
    Panel(String),
    Home,
}

/// Fixed category label carried in an outbound alert (no raw prompt text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptKindLabel {
    Question,
    Permission,
}

impl PromptKindLabel {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Question => "Question waiting",
            Self::Permission => "Permission needed",
        }
    }
}

/// Input describing a panel entering `NeedsYou` with a `prompt_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptInput {
    pub prompt_id: String,
    pub panel_id: String,
    pub panel_label: String,
    pub workspace_label: Option<String>,
    pub kind: PromptKindLabel,
    pub question: Option<PlainQuestion>,
}

/// Current user activity signals controlling presence deferral.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Presence {
    pub app_foreground_connected: bool,
    pub last_local_input_at: Option<u64>,
}

impl Presence {
    #[must_use]
    pub fn is_active(self, now: u64) -> bool {
        self.app_foreground_connected
            || self
                .last_local_input_at
                .is_some_and(|at| now.saturating_sub(at) < LOCAL_PRESENCE_SECS)
    }
}

/// Errors returned when validating untrusted prompt or snooze inputs.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PushAlertError {
    #[error("identifier is empty or exceeds {MAX_ID_BYTES} bytes")]
    InvalidId,
    #[error("unhandled queue is full ({MAX_UNHANDLED} items)")]
    QueueFull,
    #[error("snooze table is full ({MAX_SNOOZES} entries)")]
    SnoozeLimitReached,
    #[error("snooze target must be in the future and at most {MAX_SNOOZE_SECS} seconds ahead")]
    InvalidSnoozeTime,
    #[error("quiet hours must use distinct minutes in 0..1440 and a valid IANA timezone")]
    InvalidQuietHours,
}

/// Persisted record for an open, unhandled prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnhandledPrompt {
    pub prompt_id: String,
    pub panel_id: String,
    pub panel_label: String,
    pub workspace_label: Option<String>,
    pub kind: PromptKindLabel,
    pub opened_at: u64,
    /// Earliest time the current alert generation becomes eligible after settle delay.
    pub eligible_at: Option<u64>,
    /// Increments on each snooze wake-up so every generation notifies at most once.
    pub alert_generation: u32,
    /// Highest generation already delivered (or folded into a digest).
    pub notified_generation: Option<u32>,
    /// Whether this prompt has been delivered in an individual panel alert.
    pub notified_single: bool,
    /// Whether this prompt has been folded into a home-wide digest alert.
    pub notified_digest: bool,
    /// Whether this prompt is currently waiting for a rate-limit slot or digest.
    pub deferred_by_rate: bool,
    /// Whether this prompt is currently held back by quiet hours.
    #[serde(default)]
    pub deferred_by_quiet: bool,
    /// Metadata when this prompt came from a plain-text agent question (text is never stored).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plain_question: Option<StoredPlainQuestion>,
}

impl UnhandledPrompt {
    #[must_use]
    pub const fn is_plain_question(&self) -> bool {
        self.plain_question.is_some()
    }

    #[must_use]
    pub const fn alert_delay_secs(&self) -> u64 {
        if self.is_plain_question() {
            QUESTION_ALERT_DELAY_SECS
        } else {
            ALERT_DELAY_SECS
        }
    }
}

/// Wire-ready Ed25519 signing identity advertised by a home in `PushAlertState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushHomeIdentity<'a> {
    pub home_key_id: &'a str,
    pub home_signing_public_key: &'a str,
}

/// Sanitized outbound push descriptor ready for sealing by the relay transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundPush {
    /// Deterministic idempotency key (`16` bytes, suitable for `b64u` encoding).
    pub push_id: [u8; 16],
    /// Deterministic panel or digest collapse key (`16` bytes); `None` for silent badge-only updates.
    pub panel_collapse_id: Option<[u8; 16]>,
    pub panel_label: String,
    pub workspace_label: Option<String>,
    pub prompt_label: Cow<'static, str>,
    pub subject: Option<PushSubject>,
    pub panel_unhandled_count: u32,
    pub badge: u32,
    pub sound: bool,
    pub remove: bool,
    /// Number of distinct prompts folded into this alert when > 1.
    pub digest_count: u32,
}

/// One persisted snooze entry (stored as a list so JSON serialization stays simple).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnoozeEntry {
    pub scope: SnoozeScope,
    pub until: u64,
}

/// One coalesced silent clear waiting for a slot under the 60/hour clear ceiling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PendingClear {
    collapse_key: String,
    panel_id: String,
    seq: u64,
    #[serde(default)]
    badge_only: bool,
}

/// Serializable state preserved across home restarts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushAlertSnapshot {
    unhandled: BTreeMap<String, UnhandledPrompt>,
    snoozes: Vec<SnoozeEntry>,
    alert_times: Vec<u64>,
    remove_times: Vec<u64>,
    last_sound_at: Option<u64>,
    remove_seq: u64,
    pending_clears: Vec<PendingClear>,
    #[serde(default)]
    quiet_hours: Option<QuietHours>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recent_questions: Vec<RecentQuestionAlert>,
}

/// Deterministic scheduler managing durable unhandled prompts, snooze, and pacing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushAlertScheduler {
    state: PushAlertSnapshot,
    /// In-memory cleaned text for open plain-text questions; never persisted.
    question_texts: BTreeMap<String, String>,
}

impl PushAlertScheduler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn from_snapshot(state: PushAlertSnapshot) -> Self {
        Self {
            state,
            question_texts: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn snapshot(&self) -> PushAlertSnapshot {
        self.state.clone()
    }

    #[must_use]
    pub fn unhandled_count(&self) -> usize {
        self.state.unhandled.len()
    }

    #[must_use]
    pub fn unhandled_items(&self) -> Vec<&UnhandledPrompt> {
        self.state.unhandled.values().collect()
    }

    /// Converts current scheduler state into the `push-target-v1` wire snapshot.
    #[must_use]
    pub fn to_wire_state(
        &self,
        node_id: &str,
        target_configured: bool,
        handled_open_prompt_ids: &[String],
        home_identity: Option<PushHomeIdentity<'_>>,
        acked_request_ids: &[String],
    ) -> horizon_sync_protocol::PushAlertState {
        use horizon_sync_protocol::{
            MAX_PUSH_STATE_ITEMS, PushAlertSnoozeEntry, PushAlertState, PushAlertUnhandledEntry, PushSnoozeScopeKind,
            QuietHours as WireQuietHours,
        };
        let unhandled = self
            .state
            .unhandled
            .values()
            .map(|item| PushAlertUnhandledEntry {
                prompt_id: item.prompt_id.clone(),
                panel_id: item.panel_id.clone(),
                alert_generation: item.alert_generation,
            })
            .collect();
        let snoozes = self
            .state
            .snoozes
            .iter()
            .map(|entry| {
                let (scope_kind, scope_id) = match &entry.scope {
                    SnoozeScope::Prompt(id) => (PushSnoozeScopeKind::Prompt, id.clone()),
                    SnoozeScope::Panel(id) => (PushSnoozeScopeKind::Panel, id.clone()),
                    SnoozeScope::Home => (PushSnoozeScopeKind::Home, String::new()),
                };
                PushAlertSnoozeEntry {
                    scope_kind: scope_kind as i32,
                    scope_id,
                    until_unix_secs: entry.until,
                }
            })
            .collect();
        let quiet_hours = self.state.quiet_hours.as_ref().map(|qh| WireQuietHours {
            enabled: qh.enabled,
            start_minute: u32::from(qh.start_minute),
            end_minute: u32::from(qh.end_minute),
            timezone: qh.timezone.clone(),
        });
        let handled_start = handled_open_prompt_ids.len().saturating_sub(MAX_PUSH_STATE_ITEMS);
        let acked_start = acked_request_ids.len().saturating_sub(MAX_PUSH_STATE_ITEMS);
        let (home_key_id, home_signing_public_key) = home_identity.map_or_else(
            || (String::new(), String::new()),
            |id| (id.home_key_id.to_owned(), id.home_signing_public_key.to_owned()),
        );
        PushAlertState {
            node_id: node_id.to_owned(),
            unhandled,
            snoozes,
            handled_open_prompt_ids: handled_open_prompt_ids[handled_start..].to_vec(),
            quiet_hours,
            target_configured,
            home_key_id,
            home_signing_public_key,
            acked_request_ids: acked_request_ids[acked_start..].to_vec(),
        }
    }

    #[must_use]
    pub fn quiet_hours(&self) -> Option<&QuietHours> {
        self.state.quiet_hours.as_ref()
    }

    /// Replace or clear the per-home quiet-hours schedule.
    ///
    /// # Errors
    ///
    /// Returns [`PushAlertError::InvalidQuietHours`] when enabled with invalid
    /// minutes or an unknown/oversized IANA timezone name.
    pub fn set_quiet_hours(&mut self, quiet_hours: Option<QuietHours>) -> Result<(), PushAlertError> {
        if let Some(qh) = &quiet_hours {
            qh.validate()?;
        }
        self.state.quiet_hours = quiet_hours;
        Ok(())
    }

    /// Record a prompt entering `NeedsYou`. Re-recording an existing `prompt_id`
    /// is idempotent and never creates a duplicate alert.
    ///
    /// # Errors
    ///
    /// Returns [`PushAlertError::InvalidId`] for empty or oversized IDs, or
    /// [`PushAlertError::QueueFull`] when `MAX_UNHANDLED` items are already open.
    pub fn record_prompt(&mut self, input: PromptInput, now: u64, presence: Presence) -> Result<bool, PushAlertError> {
        validate_id(&input.prompt_id)?;
        validate_id(&input.panel_id)?;
        if let Some(existing) = self.state.unhandled.get_mut(&input.prompt_id) {
            if let Some(q) = input.question {
                let text = clean_question_text(&q.text);
                if !text.is_empty() {
                    self.question_texts.insert(input.prompt_id.clone(), text);
                }
                if let Some(pq) = existing.plain_question.as_mut()
                    && pq.asks != q.asks
                {
                    pq.asks = q.asks;
                    pq.silent_repeat =
                        is_recent_question_repeat(&self.state.recent_questions, &input.prompt_id, q.asks, now);
                }
            }
            return Ok(false);
        }
        if self.state.unhandled.len() >= MAX_UNHANDLED {
            return Err(PushAlertError::QueueFull);
        }
        let plain_question = if let Some(q) = input.question {
            let text = clean_question_text(&q.text);
            if !text.is_empty() {
                self.question_texts.insert(input.prompt_id.clone(), text);
            }
            let silent_repeat = is_recent_question_repeat(&self.state.recent_questions, &input.prompt_id, q.asks, now);
            Some(StoredPlainQuestion {
                question_id: q.id,
                asks: q.asks,
                silent_repeat,
            })
        } else {
            None
        };
        let delay = if plain_question.is_some() {
            QUESTION_ALERT_DELAY_SECS
        } else {
            ALERT_DELAY_SECS
        };
        let snoozed = self.is_snoozed_at(&input.prompt_id, &input.panel_id, now);
        let active = presence.is_active(now);
        let quiet = self.is_quiet_at(now);
        let eligible_at = (!active && !snoozed && !quiet).then(|| now.saturating_add(delay));
        let item = UnhandledPrompt {
            prompt_id: input.prompt_id.clone(),
            panel_id: input.panel_id,
            panel_label: clean_label(&input.panel_label),
            workspace_label: input
                .workspace_label
                .as_deref()
                .map(clean_label)
                .filter(|s| !s.is_empty()),
            kind: input.kind,
            opened_at: now,
            eligible_at,
            alert_generation: 1,
            notified_generation: None,
            notified_single: false,
            notified_digest: false,
            deferred_by_rate: false,
            deferred_by_quiet: quiet && !active && !snoozed,
            plain_question,
        };
        self.state.unhandled.insert(input.prompt_id, item);
        Ok(true)
    }

    /// Remove a prompt once answered or closed on any device.
    pub fn resolve_prompt(&mut self, prompt_id: &str, now: u64) -> Vec<OutboundPush> {
        self.clear_prompt(prompt_id, now)
    }

    /// Explicitly mark a prompt handled from the app UI.
    pub fn mark_handled(&mut self, prompt_id: &str, now: u64) -> Vec<OutboundPush> {
        self.clear_prompt(prompt_id, now)
    }

    /// Apply a preset snooze duration.
    ///
    /// # Errors
    ///
    /// Returns [`PushAlertError`] if the scope identifier is invalid, the
    /// snooze table is full, or the computed deadline overflows bounds.
    pub fn snooze_preset(
        &mut self,
        scope: &SnoozeScope,
        preset: SnoozePreset,
        now: u64,
    ) -> Result<u64, PushAlertError> {
        let until = now.saturating_add(preset.duration_secs());
        self.snooze_until(scope, until, now)?;
        Ok(until)
    }

    /// Snooze a prompt, panel, or whole home until `until` (Unix seconds).
    ///
    /// # Errors
    ///
    /// Returns [`PushAlertError::InvalidId`] for invalid identifiers,
    /// [`PushAlertError::InvalidSnoozeTime`] when `until` is not strictly ahead
    /// of `now` or exceeds `MAX_SNOOZE_SECS`, or
    /// [`PushAlertError::SnoozeLimitReached`] when `MAX_SNOOZES` entries exist.
    pub fn snooze_until(&mut self, scope: &SnoozeScope, until: u64, now: u64) -> Result<(), PushAlertError> {
        match scope {
            SnoozeScope::Prompt(id) | SnoozeScope::Panel(id) => validate_id(id)?,
            SnoozeScope::Home => {}
        }
        if until <= now || until.saturating_sub(now) > MAX_SNOOZE_SECS {
            return Err(PushAlertError::InvalidSnoozeTime);
        }
        if let Some(entry) = self.state.snoozes.iter_mut().find(|entry| &entry.scope == scope) {
            entry.until = until;
        } else {
            if self.state.snoozes.len() >= MAX_SNOOZES {
                return Err(PushAlertError::SnoozeLimitReached);
            }
            self.state.snoozes.push(SnoozeEntry {
                scope: scope.clone(),
                until,
            });
        }
        for item in self.state.unhandled.values_mut() {
            if scope_matches(scope, &item.prompt_id, &item.panel_id) {
                item.eligible_at = None;
                item.deferred_by_rate = false;
                item.deferred_by_quiet = false;
            }
        }
        Ok(())
    }

    /// Cancel a snooze immediately so any still-open matching prompts re-enter scheduling.
    pub fn wake(&mut self, scope: &SnoozeScope, now: u64) -> bool {
        let before = self.state.snoozes.len();
        self.state.snoozes.retain(|entry| &entry.scope != scope);
        let removed = self.state.snoozes.len() < before;
        if removed {
            let matching_ids: Vec<(String, String)> = self
                .state
                .unhandled
                .values()
                .filter(|item| scope_matches(scope, &item.prompt_id, &item.panel_id))
                .map(|item| (item.prompt_id.clone(), item.panel_id.clone()))
                .collect();
            for (pid, panel_id) in matching_ids {
                if self.is_snoozed_at(&pid, &panel_id, now) {
                    continue;
                }
                if let Some(item) = self.state.unhandled.get_mut(&pid) {
                    if item.notified_generation == Some(item.alert_generation) {
                        item.alert_generation = item.alert_generation.saturating_add(1);
                    }
                    item.eligible_at = Some(now);
                    item.deferred_by_rate = false;
                }
            }
        }
        removed
    }

    /// Advance the clock, expire snoozes, honor presence and quiet-hours deferral,
    /// apply the 12/hour alert cap with summary digest bundling, and emit due pushes.
    pub fn poll(&mut self, now: u64, presence: Presence) -> Vec<OutboundPush> {
        self.prune_rate_windows(now);
        self.expire_snoozes(now);
        let quiet = self.is_quiet_at(now);
        self.reconcile_presence(now, presence, quiet);

        let mut out = self.drain_pending_clears(now);
        if presence.is_active(now) {
            return out;
        }
        if quiet {
            let snoozes = &self.state.snoozes;
            for item in self.state.unhandled.values_mut() {
                if item.notified_generation != Some(item.alert_generation)
                    && !is_snoozed_in(snoozes, &item.prompt_id, &item.panel_id, now)
                {
                    item.eligible_at = None;
                    item.deferred_by_quiet = true;
                }
            }
            return out;
        }

        let due_ids: Vec<String> = self
            .state
            .unhandled
            .values()
            .filter(|item| {
                self.has_sendable_content(item)
                    && !self.is_snoozed_at(&item.prompt_id, &item.panel_id, now)
                    && item.notified_generation != Some(item.alert_generation)
                    && (item.deferred_by_quiet || item.eligible_at.is_some_and(|at| at <= now))
            })
            .map(|item| item.prompt_id.clone())
            .collect();
        if due_ids.is_empty() {
            return out;
        }

        if self.state.alert_times.len() >= ALERTS_PER_HOUR {
            for id in due_ids {
                if let Some(item) = self.state.unhandled.get_mut(&id) {
                    item.deferred_by_rate = true;
                    item.deferred_by_quiet = false;
                }
            }
            return out;
        }

        let should_digest = due_ids.iter().any(|id| {
            self.state
                .unhandled
                .get(id)
                .is_some_and(|item| item.deferred_by_rate || item.deferred_by_quiet)
        });
        if should_digest && due_ids.len() > 1 {
            if let Some(digest) = self.emit_digest(&due_ids, now) {
                out.push(digest);
            }
            return out;
        }

        for id in due_ids {
            if self.state.alert_times.len() >= ALERTS_PER_HOUR {
                if let Some(item) = self.state.unhandled.get_mut(&id) {
                    item.deferred_by_rate = true;
                }
                continue;
            }
            if let Some(push) = self.emit_single(&id, now) {
                out.push(push);
            }
        }
        out
    }

    fn clear_prompt(&mut self, prompt_id: &str, now: u64) -> Vec<OutboundPush> {
        self.question_texts.remove(prompt_id);
        let Some(removed) = self.state.unhandled.remove(prompt_id) else {
            return Vec::new();
        };
        let prompt_scope = SnoozeScope::Prompt(prompt_id.to_owned());
        self.state.snoozes.retain(|entry| entry.scope != prompt_scope);
        if removed.notified_generation.is_none() {
            return Vec::new();
        }
        let other_panel_single = self
            .state
            .unhandled
            .values()
            .any(|item| item.panel_id == removed.panel_id && item.notified_single);
        let clears_digest = removed.notified_digest && !self.state.unhandled.values().any(|item| item.notified_digest);
        let mut targets: Vec<(String, String, bool)> = Vec::new();
        if removed.notified_single && !other_panel_single {
            targets.push((format!("panel:{}", removed.panel_id), removed.panel_id, false));
        } else if !clears_digest {
            targets.push((format!("badge:{}", removed.panel_id), removed.panel_id, true));
        }
        if clears_digest {
            targets.push((DIGEST_COLLAPSE_KEY.to_owned(), String::new(), false));
        }
        self.prune_rate_windows(now);
        let mut out = Vec::new();
        for (collapse_key, panel_id, badge_only) in targets {
            self.state.remove_seq = self.state.remove_seq.saturating_add(1);
            let seq = self.state.remove_seq;
            if self.state.remove_times.len() >= REMOVES_PER_HOUR {
                if let Some(entry) = self
                    .state
                    .pending_clears
                    .iter_mut()
                    .find(|entry| entry.collapse_key == collapse_key)
                {
                    entry.panel_id = panel_id;
                    entry.seq = seq;
                    entry.badge_only = badge_only;
                } else if self.state.pending_clears.len() < MAX_PENDING_CLEARS {
                    self.state.pending_clears.push(PendingClear {
                        collapse_key,
                        panel_id,
                        seq,
                        badge_only,
                    });
                }
                continue;
            }
            self.state.remove_times.push(now);
            out.push(self.build_clear(&collapse_key, &panel_id, seq, badge_only));
        }
        out
    }

    fn drain_pending_clears(&mut self, now: u64) -> Vec<OutboundPush> {
        let mut out = Vec::new();
        while self.state.remove_times.len() < REMOVES_PER_HOUR && !self.state.pending_clears.is_empty() {
            let pending = self.state.pending_clears.remove(0);
            self.state.remove_times.push(now);
            out.push(self.build_clear(
                &pending.collapse_key,
                &pending.panel_id,
                pending.seq,
                pending.badge_only,
            ));
        }
        out
    }

    fn build_clear(&self, collapse_key: &str, panel_id: &str, seq: u64, badge_only: bool) -> OutboundPush {
        let panel_unhandled_count = if collapse_key == DIGEST_COLLAPSE_KEY {
            0
        } else {
            self.notified_panel_unhandled_count(panel_id)
        };
        OutboundPush {
            push_id: hash16(&format!("clear:{collapse_key}:{seq}")),
            panel_collapse_id: (!badge_only).then(|| hash16(collapse_key)),
            panel_label: String::new(),
            workspace_label: None,
            prompt_label: Cow::Borrowed(""),
            subject: None,
            panel_unhandled_count,
            badge: self.notified_badge_count(),
            sound: false,
            remove: true,
            digest_count: 0,
        }
    }

    fn emit_single(&mut self, prompt_id: &str, now: u64) -> Option<OutboundPush> {
        let (
            panel_id,
            panel_label,
            workspace_label,
            prompt_label,
            subject,
            opened_at,
            alert_generation,
            plain_question,
        ) = {
            let item = self.state.unhandled.get_mut(prompt_id)?;
            let question_text = if item.is_plain_question() {
                Some(self.question_texts.get(prompt_id)?.clone())
            } else {
                None
            };
            item.notified_generation = Some(item.alert_generation);
            item.notified_single = true;
            item.deferred_by_rate = false;
            item.deferred_by_quiet = false;
            let (prompt_label, subject) = match (question_text, item.plain_question.as_ref()) {
                (Some(text), Some(pq)) => (
                    Cow::Owned(text),
                    Some(PushSubject::Question {
                        question_id: pq.question_id.clone(),
                        panel_id: item.panel_id.clone(),
                    }),
                ),
                _ => (Cow::Borrowed(item.kind.as_str()), None),
            };
            (
                item.panel_id.clone(),
                item.panel_label.clone(),
                item.workspace_label.clone(),
                prompt_label,
                subject,
                item.opened_at,
                item.alert_generation,
                item.plain_question.clone(),
            )
        };
        let panel_key = format!("panel:{panel_id}");
        self.state
            .pending_clears
            .retain(|entry| entry.collapse_key != panel_key);
        let badge = self.notified_badge_count();
        let panel_unhandled_count = self.notified_panel_unhandled_count(&panel_id);
        let silent_repeat = alert_generation == 1 && plain_question.as_ref().is_some_and(|pq| pq.silent_repeat);
        let sound = if silent_repeat { false } else { self.take_sound(now) };
        if let Some(pq) = plain_question.as_ref()
            && !silent_repeat
        {
            record_recent_question(&mut self.state.recent_questions, prompt_id, pq.asks, now);
        }
        self.state.alert_times.push(now);
        let push_id = if plain_question.is_some() {
            hash16(&format!("alert:{prompt_id}:{opened_at}:{alert_generation}"))
        } else {
            hash16(&format!("alert:{prompt_id}:{alert_generation}"))
        };
        Some(OutboundPush {
            push_id,
            panel_collapse_id: Some(hash16(&panel_key)),
            panel_label,
            workspace_label,
            prompt_label,
            subject,
            panel_unhandled_count,
            badge,
            sound,
            remove: false,
            digest_count: 1,
        })
    }

    fn emit_digest(&mut self, due_ids: &[String], now: u64) -> Option<OutboundPush> {
        let first = self.state.unhandled.get(due_ids.first()?)?.clone();
        let count = u32::try_from(due_ids.len()).unwrap_or(u32::MAX);
        let mut digest_key = String::from("digest:");
        let mut recent_records = Vec::new();
        for id in due_ids {
            if let Some(item) = self.state.unhandled.get_mut(id) {
                item.notified_generation = Some(item.alert_generation);
                item.notified_digest = true;
                item.deferred_by_rate = false;
                item.deferred_by_quiet = false;
                digest_key.push_str(id);
                digest_key.push(':');
                if let Some(pq) = item.plain_question.as_ref() {
                    digest_key.push_str(&item.opened_at.to_string());
                    digest_key.push(':');
                    if !pq.silent_repeat || item.alert_generation > 1 {
                        recent_records.push((id.clone(), pq.asks));
                    }
                }
                digest_key.push_str(&item.alert_generation.to_string());
                digest_key.push(',');
            }
        }
        for (id, asks) in recent_records {
            record_recent_question(&mut self.state.recent_questions, &id, asks, now);
        }
        self.state
            .pending_clears
            .retain(|entry| entry.collapse_key != DIGEST_COLLAPSE_KEY);
        let badge = self.notified_badge_count();
        let panel_unhandled_count = self.notified_panel_unhandled_count(&first.panel_id);
        let sound = self.take_sound(now);
        self.state.alert_times.push(now);
        Some(OutboundPush {
            push_id: hash16(&digest_key),
            panel_collapse_id: Some(hash16(DIGEST_COLLAPSE_KEY)),
            panel_label: first.panel_label,
            workspace_label: first.workspace_label,
            prompt_label: Cow::Borrowed("Multiple prompts waiting"),
            subject: None,
            panel_unhandled_count,
            badge,
            sound,
            remove: false,
            digest_count: count,
        })
    }

    fn take_sound(&mut self, now: u64) -> bool {
        let quiet = self
            .state
            .last_sound_at
            .is_some_and(|at| now.saturating_sub(at) < SOUND_WINDOW_SECS);
        if quiet {
            false
        } else {
            self.state.last_sound_at = Some(now);
            true
        }
    }

    fn prune_rate_windows(&mut self, now: u64) {
        let cutoff = now.saturating_sub(RATE_WINDOW_SECS);
        self.state.alert_times.retain(|&t| t > cutoff);
        self.state.remove_times.retain(|&t| t > cutoff);
    }

    fn expire_snoozes(&mut self, now: u64) {
        let expired: Vec<SnoozeScope> = self
            .state
            .snoozes
            .iter()
            .filter(|entry| entry.until <= now)
            .map(|entry| entry.scope.clone())
            .collect();
        if expired.is_empty() {
            return;
        }
        self.state.snoozes.retain(|entry| entry.until > now);
        let snoozes = &self.state.snoozes;
        for item in self.state.unhandled.values_mut() {
            if expired
                .iter()
                .any(|scope| scope_matches(scope, &item.prompt_id, &item.panel_id))
                && !is_snoozed_in(snoozes, &item.prompt_id, &item.panel_id, now)
            {
                if item.notified_generation == Some(item.alert_generation) {
                    item.alert_generation = item.alert_generation.saturating_add(1);
                }
                item.eligible_at = Some(now);
                item.deferred_by_rate = false;
            }
        }
    }

    fn reconcile_presence(&mut self, now: u64, presence: Presence, quiet: bool) {
        let active = presence.is_active(now);
        let snoozes = &self.state.snoozes;
        for item in self.state.unhandled.values_mut() {
            if active {
                if item.notified_generation != Some(item.alert_generation) {
                    item.eligible_at = None;
                    item.deferred_by_quiet = false;
                }
            } else if !quiet
                && !item.deferred_by_quiet
                && item.eligible_at.is_none()
                && item.notified_generation != Some(item.alert_generation)
                && !is_snoozed_in(snoozes, &item.prompt_id, &item.panel_id, now)
            {
                let earliest = item.opened_at.saturating_add(item.alert_delay_secs());
                item.eligible_at = Some(earliest.max(now.saturating_add(PRESENCE_SETTLE_SECS)));
            }
        }
    }

    fn has_sendable_content(&self, item: &UnhandledPrompt) -> bool {
        !item.is_plain_question() || self.question_texts.contains_key(&item.prompt_id)
    }

    fn is_quiet_at(&self, now: u64) -> bool {
        self.state.quiet_hours.as_ref().is_some_and(|qh| qh.is_active(now))
    }

    fn is_snoozed_at(&self, prompt_id: &str, panel_id: &str, now: u64) -> bool {
        is_snoozed_in(&self.state.snoozes, prompt_id, panel_id, now)
    }

    fn notified_panel_unhandled_count(&self, panel_id: &str) -> u32 {
        let count = self
            .state
            .unhandled
            .values()
            .filter(|item| item.panel_id == panel_id && item.notified_generation.is_some())
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    fn notified_badge_count(&self) -> u32 {
        let count = self
            .state
            .unhandled
            .values()
            .filter(|item| item.notified_generation.is_some())
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }
}

fn is_snoozed_in(snoozes: &[SnoozeEntry], prompt_id: &str, panel_id: &str, now: u64) -> bool {
    snoozes
        .iter()
        .any(|entry| entry.until > now && scope_matches(&entry.scope, prompt_id, panel_id))
}

fn scope_matches(scope: &SnoozeScope, prompt_id: &str, panel_id: &str) -> bool {
    match scope {
        SnoozeScope::Prompt(id) => id == prompt_id,
        SnoozeScope::Panel(id) => id == panel_id,
        SnoozeScope::Home => true,
    }
}

fn validate_id(id: &str) -> Result<(), PushAlertError> {
    if id.is_empty() || id.len() > MAX_ID_BYTES {
        Err(PushAlertError::InvalidId)
    } else {
        Ok(())
    }
}

fn clean_label(raw: &str) -> String {
    clean_text_bounded(raw, MAX_LABEL_CHARS)
}

fn hash16(input: &str) -> [u8; 16] {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

#[cfg(test)]
mod question_tests;
#[cfg(test)]
mod tests;
