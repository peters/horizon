//! Grok keeps a numeric context snapshot beside the indexed session history.

use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::time::SystemTime;

use serde::Deserialize;

use super::{CachedTranscriptPath, PanelKind, RawSessionGitFacts, ScannedSessionFacts, SessionFactsCache};
use crate::agent_work::AgentContextUse;
use crate::agent_work::repository::{FileIdentity, file_identity};

const MAX_SIGNAL_BYTES: u64 = 16 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Stamp {
    file: FileIdentity,
    size: u64,
    modified: SystemTime,
}

impl Stamp {
    fn new(metadata: &fs::Metadata) -> Option<Self> {
        if !metadata.is_file() || metadata.len() > MAX_SIGNAL_BYTES {
            return None;
        }
        Some(Self {
            file: file_identity(metadata),
            size: metadata.len(),
            modified: metadata.modified().ok()?,
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct CachedSignals {
    stamp: Stamp,
    context: Option<AgentContextUse>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Signals {
    assistant_message_count: u64,
    context_tokens_used: u64,
    context_window_tokens: u64,
}

fn read_signals(path: &Path, stamp: &Stamp) -> Option<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if &Stamp::new(&file.metadata().ok()?)? != stamp {
        return None;
    }
    let mut buffer = Vec::new();
    (&file).take(MAX_SIGNAL_BYTES + 1).read_to_end(&mut buffer).ok()?;
    if buffer.len() as u64 != stamp.size || &Stamp::new(&file.metadata().ok()?)? != stamp {
        return None;
    }
    Some(buffer)
}

fn parse_signals(buffer: &[u8]) -> Option<AgentContextUse> {
    let signals: Signals = serde_json::from_slice(buffer).ok()?;
    if signals.assistant_message_count == 0 || signals.context_tokens_used > signals.context_window_tokens {
        return None;
    }
    AgentContextUse::without_cache_time(signals.context_tokens_used)
}

fn latest(history: &Path, cached: &mut Option<CachedSignals>) -> Option<AgentContextUse> {
    let path = history.with_file_name("signals.json");
    let stamp = Stamp::new(&path.symlink_metadata().ok()?)?;
    let history_meta = history.symlink_metadata().ok()?;
    if !history_meta.is_file() || stamp.modified < history_meta.modified().ok()? {
        return None;
    }
    if let Some(previous) = cached
        && previous.stamp == stamp
    {
        return previous.context;
    }
    let context = parse_signals(&read_signals(&path, &stamp)?);
    *cached = Some(CachedSignals { stamp, context });
    context
}

impl SessionFactsCache {
    pub(super) fn indexed_grok_facts(&mut self, sid: &str, scanned: ScannedSessionFacts) -> ScannedSessionFacts {
        // Only the session index can select a sibling file. A hook path cannot.
        let key = (PanelKind::Grok, sid.to_owned());
        let context_use = match self.session_paths.get_mut(&key) {
            Some(CachedTranscriptPath::Found(history, signals)) if scanned.facts.model_in_use.is_some() => {
                latest(history, signals)
            }
            _ => None,
        };
        ScannedSessionFacts {
            linked_pull_requests: scanned.linked_pull_requests,
            facts: RawSessionGitFacts {
                pull_request: scanned.facts.pull_request,
                model_in_use: scanned.facts.model_in_use,
                context_use,
                ..RawSessionGitFacts::default()
            },
            ..ScannedSessionFacts::default()
        }
    }
}
