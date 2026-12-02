use std::collections::HashSet;

use serde::{Deserialize, Deserializer, Serialize};

use crate::panel::{Panel, PanelKind};

pub const MAX_THREAD_MARKS: usize = 256;
const MAX_MARK_ID_BYTES: usize = 128;

/// Operator-assigned grouping override for a thread in the sidebar Threads view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThreadMark {
    Pinned,
    Resolved,
}

/// Stable persisted identity for a pinned or resolved thread across restarts
/// and panel-close / session-resume transitions.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum ThreadMarkKey {
    Session { kind: PanelKind, session_id: String },
    Panel { local_id: String },
}

impl ThreadMarkKey {
    #[must_use]
    pub fn session(kind: PanelKind, session_id: impl Into<String>) -> Self {
        Self::Session {
            kind,
            session_id: session_id.into(),
        }
    }

    #[must_use]
    pub fn panel(local_id: impl Into<String>) -> Self {
        Self::Panel {
            local_id: local_id.into(),
        }
    }

    #[must_use]
    pub fn for_open(kind: PanelKind, local_id: &str, session_id: Option<&str>) -> Self {
        if let Some(sid) = session_id.filter(|s| valid_session_mark_id(s))
            && kind.is_agent()
        {
            Self::session(kind, sid)
        } else {
            Self::panel(local_id)
        }
    }

    #[must_use]
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Session { kind, session_id } => kind.is_agent() && valid_session_mark_id(session_id),
            Self::Panel { local_id } => valid_panel_mark_id(local_id),
        }
    }
}

fn valid_session_mark_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_MARK_ID_BYTES && value.bytes().all(|b| b.is_ascii_graphic())
}

fn valid_panel_mark_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_MARK_ID_BYTES
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Persisted `Pinned` and `Resolved` thread sets stored on [`crate::Board`] and
/// [`crate::RuntimeState`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct ThreadMarks {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pinned: Vec<ThreadMarkKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resolved: Vec<ThreadMarkKey>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawThreadMarks {
    pinned: Vec<serde_json::Value>,
    resolved: Vec<serde_json::Value>,
}

impl<'de> Deserialize<'de> for ThreadMarks {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawThreadMarks::deserialize(deserializer)?;
        let mut seen = HashSet::new();
        let mut pinned = Vec::new();
        let mut resolved = Vec::new();
        for value in raw.pinned {
            if pinned.len() >= MAX_THREAD_MARKS {
                break;
            }
            if let Ok(key) = serde_json::from_value::<ThreadMarkKey>(value)
                && key.is_valid()
                && seen.insert(key.clone())
            {
                pinned.push(key);
            }
        }
        for value in raw.resolved {
            if pinned.len() + resolved.len() >= MAX_THREAD_MARKS {
                break;
            }
            if let Ok(key) = serde_json::from_value::<ThreadMarkKey>(value)
                && key.is_valid()
                && seen.insert(key.clone())
            {
                resolved.push(key);
            }
        }
        Ok(Self { pinned, resolved })
    }
}

impl ThreadMarks {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pinned.is_empty() && self.resolved.is_empty()
    }

    #[must_use]
    pub fn pinned(&self) -> &[ThreadMarkKey] {
        &self.pinned
    }

    #[must_use]
    pub fn resolved(&self) -> &[ThreadMarkKey] {
        &self.resolved
    }

    #[must_use]
    pub fn get(&self, key: &ThreadMarkKey) -> Option<ThreadMark> {
        if self.pinned.contains(key) {
            Some(ThreadMark::Pinned)
        } else if self.resolved.contains(key) {
            Some(ThreadMark::Resolved)
        } else {
            None
        }
    }

    /// Resolves the mark of an open panel, matching either its bound session ID
    /// or its fallback panel `local_id`.
    #[must_use]
    pub fn mark_for_open(&self, kind: PanelKind, local_id: &str, session_id: Option<&str>) -> Option<ThreadMark> {
        if let Some(sid) = session_id.filter(|s| valid_session_mark_id(s))
            && kind.is_agent()
        {
            let session_key = ThreadMarkKey::Session {
                kind,
                session_id: sid.to_owned(),
            };
            if let Some(mark) = self.get(&session_key) {
                return Some(mark);
            }
        }
        self.get(&ThreadMarkKey::Panel {
            local_id: local_id.to_owned(),
        })
    }

    /// Resolves the mark of a `Not open` session row.
    #[must_use]
    pub fn mark_for_session(&self, kind: PanelKind, session_id: &str) -> Option<ThreadMark> {
        self.get(&ThreadMarkKey::Session {
            kind,
            session_id: session_id.to_owned(),
        })
    }

    /// Sets or clears the mark for an open panel, canonicalizing to its session
    /// key when bound and removing any stale `Panel(local_id)` duplicate.
    pub fn set_for_open(
        &mut self,
        kind: PanelKind,
        local_id: &str,
        session_id: Option<&str>,
        mark: Option<ThreadMark>,
    ) -> bool {
        let before_pinned = self.pinned.len();
        let before_resolved = self.resolved.len();
        let panel_key = ThreadMarkKey::panel(local_id);
        let canonical = ThreadMarkKey::for_open(kind, local_id, session_id);
        let had = self.mark_for_open(kind, local_id, session_id);
        self.remove_exact(&panel_key);
        if canonical != panel_key {
            self.remove_exact(&canonical);
        }
        if let Some(target_mark) = mark
            && canonical.is_valid()
        {
            self.insert_bounded(canonical, target_mark);
            had != Some(target_mark) || self.pinned.len() != before_pinned || self.resolved.len() != before_resolved
        } else {
            had.is_some()
        }
    }

    /// Sets or clears the mark for a `Not open` session.
    pub fn set_for_session(&mut self, kind: PanelKind, session_id: &str, mark: Option<ThreadMark>) -> bool {
        let key = ThreadMarkKey::session(kind, session_id);
        let had = self.get(&key);
        self.remove_exact(&key);
        if let Some(target_mark) = mark
            && key.is_valid()
        {
            self.insert_bounded(key, target_mark);
            had != Some(target_mark)
        } else {
            had.is_some()
        }
    }

    /// Sets or clears the mark for a [`super::ThreadRow`], canonicalizing open
    /// bound panels to their session ID.
    pub fn set_for_row(&mut self, row: &super::ThreadRow, mark: Option<ThreadMark>) -> bool {
        match &row.target {
            super::ThreadTarget::OpenPanel(panel) => {
                self.set_for_open(row.kind, &panel.local_id, panel.session_id.as_deref(), mark)
            }
            super::ThreadTarget::ExternalSession(external) => {
                self.set_for_session(row.kind, &external.session_id, mark)
            }
            super::ThreadTarget::NotOpenSession(session) => {
                self.set_for_session(row.kind, &session.row.session_id, mark)
            }
        }
    }

    /// Upgrades any `Panel { local_id }` mark to `Session { kind, session_id }`
    /// once a live panel's session ID becomes known.
    pub fn upgrade_panel_binding(&mut self, kind: PanelKind, local_id: &str, session_id: &str) -> bool {
        if !kind.is_agent() || !valid_session_mark_id(session_id) {
            return false;
        }
        let panel_key = ThreadMarkKey::panel(local_id);
        let Some(existing) = self.get(&panel_key) else {
            return false;
        };
        let session_key = ThreadMarkKey::session(kind, session_id);
        self.remove_exact(&panel_key);
        if self.get(&session_key).is_none() {
            self.insert_bounded(session_key, existing);
        }
        true
    }

    /// Upgrades any session binding on a closing panel and drops any remaining
    /// `Panel { local_id }` mark so closed unbound panels never accumulate.
    pub fn retire_closed_panel(&mut self, kind: PanelKind, local_id: &str, session_id: Option<&str>) {
        if let Some(sid) = session_id {
            let _ = self.upgrade_panel_binding(kind, local_id, sid);
        }
        self.remove_exact(&ThreadMarkKey::panel(local_id));
    }

    /// Upgrades bound panel marks and drops `Panel { local_id }` marks for
    /// panels no longer present on `panels`.
    #[must_use]
    pub fn pruned_for_panels(&self, panels: &[Panel]) -> Self {
        let mut next = self.clone();
        let mut live_ids = HashSet::with_capacity(panels.len());
        for panel in panels {
            live_ids.insert(panel.local_id.as_str());
            if let Some(sid) = panel.session_id() {
                let _ = next.upgrade_panel_binding(panel.kind, &panel.local_id, sid);
            }
        }
        next.pinned.retain(|key| match key {
            ThreadMarkKey::Session { .. } => true,
            ThreadMarkKey::Panel { local_id } => live_ids.contains(local_id.as_str()),
        });
        next.resolved.retain(|key| match key {
            ThreadMarkKey::Session { .. } => true,
            ThreadMarkKey::Panel { local_id } => live_ids.contains(local_id.as_str()),
        });
        next
    }

    fn remove_exact(&mut self, key: &ThreadMarkKey) {
        self.pinned.retain(|k| k != key);
        self.resolved.retain(|k| k != key);
    }

    fn insert_bounded(&mut self, key: ThreadMarkKey, mark: ThreadMark) {
        while self.pinned.len() + self.resolved.len() >= MAX_THREAD_MARKS {
            if !self.resolved.is_empty() {
                self.resolved.remove(0);
            } else if !self.pinned.is_empty() {
                self.pinned.remove(0);
            } else {
                break;
            }
        }
        match mark {
            ThreadMark::Pinned => self.pinned.push(key),
            ThreadMark::Resolved => self.resolved.push(key),
        }
    }
}
