//! Claude Code helper discovery, incremental scanning, and running-state classification.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

use super::super::repository::MAX_JSONL_SCAN_BYTES;
use super::scan::{
    CachedHelperMeta, DiscoveredHelperFile, HelperFileScanState, TranscriptWorkState, current_uid, list_subagent_files,
};
use super::{
    HelperState, SessionHelper, SessionHelpers, build_session_helpers, pick_helper_name, sanitize_helper_name,
};

/// Minimum interval between `subagents/` directory walks for one session.
pub(super) const FOLDER_LIST_INTERVAL: Duration = Duration::from_secs(10);

/// Window during which an open Claude Code helper without `finished: true` counts as running.
pub(super) const CLAUDE_RUNNING_WINDOW_MS: u64 = 60 * 60 * 1000;

/// Per-session in-memory cache of Claude Code subagent folder listings and incremental file states.
#[derive(Default)]
pub(super) struct ClaudeSessionState {
    last_listed_at: Option<Instant>,
    discovered: Vec<DiscoveredHelperFile>,
    listing_truncated: bool,
    files: HashMap<PathBuf, HelperFileScanState>,
    metas: HashMap<PathBuf, CachedHelperMeta>,
}

/// Worker-side cache of Claude Code session helpers keyed by parent transcript path.
#[derive(Default)]
pub(super) struct ClaudeHelpersCache {
    sessions: HashMap<PathBuf, ClaudeSessionState>,
}

/// Parameters for one incremental pass over a Claude Code `subagents/` directory.
#[derive(Clone, Copy)]
pub(super) struct ClaudeScanContext<'a> {
    pub(super) expected_uid: u32,
    pub(super) parent_lives: bool,
    pub(super) now_ms: u64,
    pub(super) now: Instant,
    pub(super) session_scan_budget: u64,
    #[cfg(test)]
    pub(super) open_count: Option<&'a AtomicUsize>,
    #[cfg(not(test))]
    pub(super) _marker: std::marker::PhantomData<&'a ()>,
}

impl ClaudeHelpersCache {
    pub(super) fn resolve(
        &mut self,
        transcript_path: &Path,
        parent_lives: bool,
        now_ms: u64,
        now: Instant,
    ) -> SessionHelpers {
        let Some(subagents_dir) = subagents_dir_for_transcript(transcript_path) else {
            return SessionHelpers {
                complete: true,
                ..SessionHelpers::default()
            };
        };
        let state = self.sessions.entry(transcript_path.to_path_buf()).or_default();
        state.resolve_dir(
            &subagents_dir,
            ClaudeScanContext {
                expected_uid: current_uid(),
                parent_lives,
                now_ms,
                now,
                session_scan_budget: MAX_JSONL_SCAN_BYTES,
                #[cfg(test)]
                open_count: None,
                #[cfg(not(test))]
                _marker: std::marker::PhantomData,
            },
        )
    }

    pub(super) fn retain(&mut self, active_transcripts: &HashSet<&Path>) {
        self.sessions
            .retain(|path, _| active_transcripts.contains(path.as_path()));
    }
}

impl ClaudeSessionState {
    pub(super) fn resolve_dir(&mut self, subagents_dir: &Path, ctx: ClaudeScanContext<'_>) -> SessionHelpers {
        let needs_list = self
            .last_listed_at
            .is_none_or(|listed_at| ctx.now.saturating_duration_since(listed_at) >= FOLDER_LIST_INTERVAL);
        if needs_list {
            let listing = list_subagent_files(subagents_dir, ctx.expected_uid);
            self.discovered = listing.files;
            self.listing_truncated = listing.truncated;
            self.last_listed_at = Some(ctx.now);
            let live_jsonl: HashSet<&Path> = self.discovered.iter().map(|d| d.jsonl_path.as_path()).collect();
            let live_meta: HashSet<&Path> = self.discovered.iter().map(|d| d.meta_path.as_path()).collect();
            self.files.retain(|path, _| live_jsonl.contains(path.as_path()));
            self.metas.retain(|path, _| live_meta.contains(path.as_path()));
        }

        let mut remaining_budget = ctx.session_scan_budget;
        let mut all_caught_up = !self.listing_truncated;
        let mut helpers = Vec::with_capacity(self.discovered.len());

        for entry in &self.discovered {
            let scan_state = self.files.entry(entry.jsonl_path.clone()).or_default();
            #[cfg(test)]
            let scanned = scan_state.scan(
                &entry.jsonl_path,
                ctx.expected_uid,
                &mut remaining_budget,
                ctx.open_count,
            );
            #[cfg(not(test))]
            let scanned = scan_state.scan(&entry.jsonl_path, ctx.expected_uid, &mut remaining_budget);

            let Some(caught_up) = scanned else {
                continue;
            };
            if !caught_up {
                all_caught_up = false;
            }
            // The start of a transcript does not tell whether the helper gave its answer later in the file.
            if !scan_state.read_to_end {
                continue;
            }

            let meta_cache = self.metas.entry(entry.meta_path.clone()).or_default();
            #[cfg(test)]
            let meta = meta_cache.read(&entry.meta_path, ctx.expected_uid, ctx.open_count);
            #[cfg(not(test))]
            let meta = meta_cache.read(&entry.meta_path, ctx.expected_uid);

            let state = classify_claude_helper(
                ctx.parent_lives,
                meta.finished,
                scan_state.work_state,
                scan_state.last_activity_ms,
                ctx.now_ms,
            );
            let id = sanitize_helper_name(&entry.id);
            let name = pick_helper_name(
                &[
                    meta.name.as_deref(),
                    meta.description.as_deref(),
                    meta.agent_type.as_deref(),
                ],
                &id,
            );
            let kind = meta.agent_type.as_deref().map(sanitize_helper_name).unwrap_or_default();
            let model = meta.model.clone().or_else(|| scan_state.model.clone());

            helpers.push(SessionHelper {
                id,
                name,
                kind,
                model,
                state,
                started_at_ms: scan_state.started_at_ms,
                last_activity_ms: scan_state.last_activity_ms,
                tokens: scan_state.tokens(),
            });
        }

        build_session_helpers(helpers, all_caught_up)
    }
}

pub(super) fn classify_claude_helper(
    parent_lives: bool,
    meta_finished: bool,
    work_state: TranscriptWorkState,
    last_activity_ms: u64,
    now_ms: u64,
) -> HelperState {
    if meta_finished || !parent_lives || work_state == TranscriptWorkState::Answered {
        HelperState::Ended
    } else if now_ms.saturating_sub(last_activity_ms) <= CLAUDE_RUNNING_WINDOW_MS {
        HelperState::Running
    } else {
        HelperState::Unknown
    }
}

pub(super) fn subagents_dir_for_transcript(transcript_path: &Path) -> Option<PathBuf> {
    let parent = transcript_path.parent()?;
    let stem = transcript_path.file_stem()?;
    if stem.is_empty() {
        return None;
    }
    Some(parent.join(stem).join("subagents"))
}
