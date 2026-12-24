//! The Why summary of each panel, with what is above the reader input
//! (CONV-291).

use std::collections::HashMap;
use std::sync::Arc;

use horizon_conversation::reader::ReaderLimits;
use horizon_conversation::{AgentKind, ConversationDocument, WhyMemory, WhySummary, WhyTail};

use super::extract::ExtractedTerminalLines;
use crate::panel::PanelId;

/// One line stream of one agent program. A summary never crosses to another.
type Stream = (AgentKind, (u64, u64));

#[derive(Default)]
pub(super) struct WhySummaries(HashMap<PanelId, PanelWhy>);

struct PanelWhy {
    stream: Stream,
    memory: WhyMemory,
    document: Arc<ConversationDocument>,
    summary: Arc<WhySummary>,
}

impl WhySummaries {
    pub(super) fn summarize(
        &mut self,
        panel_id: PanelId,
        stream: Stream,
        extracted: &ExtractedTerminalLines,
        session_start: Option<u64>,
        document: &Arc<ConversationDocument>,
        agent_active: bool,
    ) -> Arc<WhySummary> {
        let line_at = |index: usize| extracted.lines.base_line.saturating_add(index as u64);
        let tail = WhyTail {
            start: line_at((extracted.lines.lines.len()).saturating_sub(ReaderLimits::MAX_PARSED_LINES)),
            settled_end: line_at(extracted.screen_start()),
            session_start,
        };
        let (mut memory, last) = match self.0.remove(&panel_id) {
            Some(why) if why.stream == stream => (why.memory, Some((why.document, why.summary))),
            _ => (WhyMemory::default(), None),
        };
        let previous = last.as_ref().map(|(document, _)| document.as_ref());
        let summary = memory.summarize(previous, document, tail, agent_active);
        let summary = match last {
            Some((_, last)) if *last == summary => last,
            _ => Arc::new(summary),
        };
        let why = PanelWhy {
            stream,
            memory,
            document: Arc::clone(document),
            summary: Arc::clone(&summary),
        };
        self.0.insert(panel_id, why);
        summary
    }

    pub(super) fn remove(&mut self, panel_id: PanelId) {
        self.0.remove(&panel_id);
    }

    #[cfg(test)]
    pub(super) fn contains(&self, panel_id: PanelId) -> bool {
        self.0.contains_key(&panel_id)
    }
}
