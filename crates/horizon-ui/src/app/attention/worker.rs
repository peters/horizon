//! Off-UI-thread worker polling local agent `WorkStore` ledgers and live
//! Claude session files.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};

use horizon_core::PanelId;
use horizon_core::agent_work::{
    AgentBrief, PromptDetail, ReconciledPanelSession, SessionFactsCache, ThreadGitFacts, TurnLedger, WatchedAgentPanel,
    WatchedPanelGitTarget, WorkStore, poll_watched_agent_panels, user_home_for_horizon_root,
};
use horizon_core::thread_list::ExternalClaudeSession;

use super::{AttentionRead, INTERVAL, RestartSyncResult};

pub(super) enum AttentionJob {
    Watch {
        generation: u64,
        panels: Vec<WatchedAgentPanel>,
        git_targets: Vec<WatchedPanelGitTarget>,
        watch_external: bool,
        wake: egui::Context,
    },
    PrepareRestart {
        generation: u64,
        target_ids: Vec<PanelId>,
        panels: Vec<WatchedAgentPanel>,
        wake: egui::Context,
    },
    PollNow {
        generation: u64,
        confirm_seq: u64,
    },
    Forget(String),
    ResetCache,
}

pub(super) struct AttentionResult {
    pub generation: u64,
    pub confirm_seq: Option<u64>,
    pub entries: AttentionRead,
    pub sessions: Vec<ReconciledPanelSession>,
    pub foreign_claude_sessions: HashSet<String>,
    pub external_claude_sessions: Vec<ExternalClaudeSession>,
    pub git_facts: HashMap<String, ThreadGitFacts>,
    pub briefs: HashMap<String, AgentBrief>,
    pub prompt_details: HashMap<String, PromptDetail>,
}

pub(super) struct AttentionWorker {
    jobs: Sender<AttentionJob>,
    reads: Receiver<AttentionResult>,
    restarts: Receiver<RestartSyncResult>,
}

impl AttentionWorker {
    pub(super) fn start(home: &Path) -> Option<Self> {
        let store = WorkStore::new(home);
        let user_home = user_home_for_horizon_root(home);
        let (jobs, received) = channel::<AttentionJob>();
        let (reads, read) = channel::<AttentionResult>();
        let (restart_tx, restarts) = channel::<RestartSyncResult>();
        let spawned = std::thread::Builder::new()
            .name("agent-attention".into())
            .spawn(move || run_worker(&store, user_home.as_deref(), &received, &reads, &restart_tx));
        match spawned {
            Ok(_) => Some(Self {
                jobs,
                reads: read,
                restarts,
            }),
            Err(error) => {
                tracing::warn!(%error, "the attention read of the agent panels runs on no worker");
                None
            }
        }
    }

    pub(super) fn reset_cache(&self) {
        let _ = self.jobs.send(AttentionJob::ResetCache);
    }

    pub(super) fn watch(
        &self,
        generation: u64,
        panels: Vec<WatchedAgentPanel>,
        git_targets: Vec<WatchedPanelGitTarget>,
        watch_external: bool,
        wake: egui::Context,
    ) -> bool {
        self.jobs
            .send(AttentionJob::Watch {
                generation,
                panels,
                git_targets,
                watch_external,
                wake,
            })
            .is_ok()
    }

    pub(super) fn prepare_restart(
        &self,
        generation: u64,
        target_ids: Vec<PanelId>,
        panels: Vec<WatchedAgentPanel>,
        wake: egui::Context,
    ) -> bool {
        self.jobs
            .send(AttentionJob::PrepareRestart {
                generation,
                target_ids,
                panels,
                wake,
            })
            .is_ok()
    }

    pub(super) fn poll_now(&self, generation: u64, confirm_seq: u64) -> bool {
        self.jobs
            .send(AttentionJob::PollNow {
                generation,
                confirm_seq,
            })
            .is_ok()
    }

    pub(super) fn forget(&self, local_id: String) {
        let _ = self.jobs.send(AttentionJob::Forget(local_id));
    }

    pub(super) fn take(&self) -> Result<Option<AttentionResult>, ()> {
        match self.reads.try_recv() {
            Ok(read) => Ok(Some(read)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(()),
        }
    }

    pub(super) fn take_restart(&self) -> Result<Option<RestartSyncResult>, ()> {
        match self.restarts.try_recv() {
            Ok(result) => Ok(Some(result)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(()),
        }
    }
}

struct WatchedBoard {
    generation: u64,
    panels: Vec<WatchedAgentPanel>,
    git_targets: Vec<WatchedPanelGitTarget>,
    watch_external: bool,
    wake: egui::Context,
}

impl WatchedBoard {
    fn has_targets(&self) -> bool {
        !self.panels.is_empty() || !self.git_targets.is_empty() || self.watch_external
    }
}

#[derive(Default)]
struct WorkerCache {
    ledgers: HashMap<String, Option<(String, TurnLedger)>>,
    session_ids: Vec<(String, String)>,
    foreign_claude_sessions: HashSet<String>,
    external_claude_sessions: Vec<ExternalClaudeSession>,
    session_facts: SessionFactsCache,
    git_facts: HashMap<String, ThreadGitFacts>,
    briefs: HashMap<String, AgentBrief>,
    prompt_details: HashMap<String, PromptDetail>,
}

fn poll_watched(
    store: &WorkStore,
    user_home: Option<&Path>,
    watched: &WatchedBoard,
    cache: &mut WorkerCache,
    reads: &Sender<AttentionResult>,
    force_reply: bool,
    confirm_seq: Option<u64>,
) -> bool {
    let poll = cache
        .session_facts
        .poll_watched(store, user_home, &watched.panels, watched.watch_external);
    let resolved = cache
        .session_facts
        .resolve_with_briefs(store, user_home, &watched.git_targets, &poll);
    let session_ids: Vec<(String, String)> = poll
        .sessions
        .iter()
        .map(|entry| (entry.local_id.clone(), entry.session_id.clone()))
        .collect();
    let differed = poll.raw_records.len() != cache.ledgers.len()
        || poll
            .raw_records
            .iter()
            .any(|(local_id, record)| cache.ledgers.get(local_id) != Some(record))
        || session_ids != cache.session_ids
        || poll.foreign_claude_sessions != cache.foreign_claude_sessions
        || poll.external_claude_sessions != cache.external_claude_sessions
        || resolved.git_facts != cache.git_facts
        || resolved.briefs != cache.briefs
        || resolved.prompt_details != cache.prompt_details;
    cache.ledgers.clear();
    for (local_id, record) in poll.raw_records {
        cache.ledgers.insert(local_id, record);
    }
    cache.session_ids = session_ids;
    cache.foreign_claude_sessions.clone_from(&poll.foreign_claude_sessions);
    cache
        .external_claude_sessions
        .clone_from(&poll.external_claude_sessions);
    cache.git_facts.clone_from(&resolved.git_facts);
    cache.briefs.clone_from(&resolved.briefs);
    cache.prompt_details.clone_from(&resolved.prompt_details);
    if differed || force_reply {
        if reads
            .send(AttentionResult {
                generation: watched.generation,
                confirm_seq,
                entries: poll.entries,
                sessions: poll.sessions,
                foreign_claude_sessions: poll.foreign_claude_sessions,
                external_claude_sessions: poll.external_claude_sessions,
                git_facts: resolved.git_facts,
                briefs: resolved.briefs,
                prompt_details: resolved.prompt_details,
            })
            .is_err()
        {
            return false;
        }
        if differed || confirm_seq.is_some() {
            watched.wake.request_repaint();
        }
    }
    true
}

fn handle_prepare_restart(
    store: &WorkStore,
    user_home: Option<&Path>,
    generation: u64,
    target_ids: Vec<PanelId>,
    panels: &[WatchedAgentPanel],
    wake: &egui::Context,
    restart_tx: &Sender<RestartSyncResult>,
) -> bool {
    let poll = poll_watched_agent_panels(store, user_home, panels);
    if restart_tx
        .send(RestartSyncResult {
            generation,
            target_ids,
            sessions: poll.sessions,
            foreign_claude_sessions: poll.foreign_claude_sessions,
        })
        .is_err()
    {
        return false;
    }
    wake.request_repaint();
    true
}

fn handle_forget(store: &WorkStore, local_id: &str, cache: &mut WorkerCache, watched: &mut Option<WatchedBoard>) {
    cache.ledgers.remove(local_id);
    cache.git_facts.remove(local_id);
    cache.session_ids.retain(|(id, _)| id != local_id);
    if let Some(board) = watched {
        board.panels.retain(|panel| panel.local_id != local_id);
        board.git_targets.retain(|target| target.local_id != local_id);
    }
    if let Err(error) = store.forget(local_id) {
        tracing::debug!(%error, "the work record of a closed panel stays");
    }
}

fn run_worker(
    store: &WorkStore,
    user_home: Option<&Path>,
    received: &Receiver<AttentionJob>,
    reads: &Sender<AttentionResult>,
    restart_tx: &Sender<RestartSyncResult>,
) {
    let user_home: Option<PathBuf> = user_home.map(Path::to_path_buf);
    let mut cache = WorkerCache::default();
    let mut watched: Option<WatchedBoard> = None;
    loop {
        let next_job = if watched.as_ref().is_some_and(WatchedBoard::has_targets) {
            match received.recv_timeout(INTERVAL) {
                Ok(job) => Some(job),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            let Ok(job) = received.recv() else {
                return;
            };
            Some(job)
        };

        match next_job {
            Some(AttentionJob::Watch {
                generation,
                panels,
                git_targets,
                watch_external,
                wake,
            }) => {
                let board = WatchedBoard {
                    generation,
                    panels,
                    git_targets,
                    watch_external,
                    wake,
                };
                if board.has_targets()
                    && !poll_watched(store, user_home.as_deref(), &board, &mut cache, reads, true, None)
                {
                    return;
                }
                if !board.has_targets() {
                    cache.git_facts.clear();
                    cache.external_claude_sessions.clear();
                }
                watched = Some(board);
            }
            Some(AttentionJob::PrepareRestart {
                generation,
                target_ids,
                panels,
                wake,
            }) => {
                if !handle_prepare_restart(
                    store,
                    user_home.as_deref(),
                    generation,
                    target_ids,
                    &panels,
                    &wake,
                    restart_tx,
                ) {
                    return;
                }
            }
            Some(AttentionJob::PollNow {
                generation,
                confirm_seq,
            }) => {
                if let Some(board) = &watched
                    && board.generation == generation
                    && board.has_targets()
                    && !poll_watched(
                        store,
                        user_home.as_deref(),
                        board,
                        &mut cache,
                        reads,
                        true,
                        Some(confirm_seq),
                    )
                {
                    return;
                }
            }
            Some(AttentionJob::Forget(local_id)) => {
                handle_forget(store, &local_id, &mut cache, &mut watched);
            }
            Some(AttentionJob::ResetCache) => {
                cache = WorkerCache::default();
                watched = None;
            }
            None => {
                if let Some(board) = &watched
                    && board.has_targets()
                    && !poll_watched(store, user_home.as_deref(), board, &mut cache, reads, false, None)
                {
                    return;
                }
            }
        }
    }
}
