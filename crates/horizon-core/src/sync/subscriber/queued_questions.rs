//! Fixed, short-lived opening key for the waiting card (CONV-127).
//! Keep the ordinary input outbox and sequence. A cached document alone
//! cannot authorize a key after a disconnect or a stream gap.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use horizon_conversation::{BlockBody, BlockId, ConversationDocument, QuestionCardForm, QuestionTab};
use horizon_sync_protocol::{Attention, ClientInputPayload, DeviceRole, PanelKind};

use super::{PanelKey, SharedSub, StagedInput, SubscriberMem, SyncSubscriber, enqueue_locked, expire_records, now_ms};
use crate::panel::conversation::composer::OPEN_QUEUED_QUESTIONS;
use crate::sync::{RemoteConversationState, RemoteConversationStatus};

const OPEN_TTL_MS: u32 = 500;

/// A countdown keeps the group. Replacements, gaps and reconnects do not.
pub(super) struct WaitingGroup {
    generation: u64,
    block: BlockId,
    tabs: Vec<QuestionTab>,
}

pub(super) fn observe(
    groups: &mut HashMap<PanelKey, WaitingGroup>,
    key: &PanelKey,
    state: &RemoteConversationState,
    old_epoch: u64,
) {
    static NEXT_GROUP: AtomicU64 = AtomicU64::new(1);
    let doc = state.document();
    if let Some(block) = doc.as_ref().and_then(|d| d.blocks.last())
        && let BlockBody::Question(q) = &block.body
        && QuestionCardForm::from_question(q) == QuestionCardForm::Queued
    {
        if old_epoch != state.stream_epoch()
            || !groups
                .get(key)
                .is_some_and(|group| group.block == block.id && group.tabs == q.tabs)
        {
            groups.insert(
                key.clone(),
                WaitingGroup {
                    generation: NEXT_GROUP.fetch_add(1, Ordering::Relaxed),
                    block: block.id,
                    tabs: q.tabs.clone(),
                },
            );
        }
    } else {
        groups.remove(key);
    }
}

// The worker owns one connection from flush through send. Check the
// group or connection again in case the click was staged before a gap.
pub(super) fn check_dispatch(sh: &SharedSub, fresh: &mut Vec<StagedInput>) {
    fresh.retain(|item| item.live_generation.is_some());
    if !fresh.is_empty() {
        let mem = sh.lock();
        fresh.retain(|item| {
            let input = &item.input;
            let node = &input.target_node_id;
            let panel = &input.target_panel_id;
            match &input.payload {
                Some(ClientInputPayload::PromptAction(action)) => {
                    mem.screen_prompt_connection(node, panel, &action.prompt_id) == item.live_generation
                }
                Some(ClientInputPayload::RawBytes(_)) => {
                    mem.granted_role == Some(DeviceRole::Full)
                        && current_group(&mem, node, panel, None) == item.live_generation
                }
                _ => false,
            }
        });
    }
}

fn current_group(mem: &SubscriberMem, node: &str, panel: &str, doc: Option<&ConversationDocument>) -> Option<u64> {
    let board = mem.core.3.as_ref()?;
    if !mem.core.0
        || !mem.conversation.hub_supported()
        || !board.nodes.iter().any(|n| n.node_id == node && n.online)
        || !board.panels.iter().any(|p| {
            p.node_id == node
                && p.panel_id == panel
                && p.kind == PanelKind::Codex as i32
                && p.attention != Attention::Exited as i32
        })
    {
        return None;
    }
    let snapshot = mem.conversation.snapshot(node, panel)?;
    if snapshot.needs_resync
        || snapshot.stream_epoch == 0
        || !matches!(snapshot.status, RemoteConversationStatus::Document(d) if doc.is_none_or(|expected| std::ptr::eq(d.as_ref(), expected)))
    {
        return None;
    }
    mem.conversation
        .waiting_groups
        .get(&(node.to_owned(), panel.to_owned()))
        .map(|group| group.generation)
}

impl SyncSubscriber {
    /// Local identity of the waiting group confirmed on this connection.
    #[must_use]
    pub fn queued_question_generation(&self, node: &str, panel: &str, doc: &ConversationDocument) -> Option<u64> {
        current_group(&self.0.lock(), node, panel, Some(doc))
    }

    /// Check the displayed target and previous input under the same lock
    /// that assigns the sequence. A click supplies no arbitrary bytes.
    #[must_use]
    pub fn open_queued_questions(&self, node: &str, panel: &str, doc: &ConversationDocument, generation: u64) -> bool {
        let mut mem = self.0.lock();
        expire_records(&mut mem.outbox.2, now_ms());
        if mem.granted_role != Some(DeviceRole::Full)
            || current_group(&mem, node, panel, Some(doc)) != Some(generation)
            || mem.input_pending(node, panel)
        {
            return false;
        }
        let payload = ClientInputPayload::RawBytes(OPEN_QUEUED_QUESTIONS.to_vec());
        enqueue_locked(&self.0, mem, (node, panel), payload, OPEN_TTL_MS, Some(generation)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use horizon_conversation::AgentKind;
    use horizon_conversation::document::build;
    use horizon_conversation::reader::TerminalLines;
    use horizon_sync_protocol::{
        BoardSummary, CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_V1, ConversationDelta,
        DEFAULT_INPUT_TTL_MS, InputOutcome, NodeSummary, PanelRef, PanelSummary, RetentionPolicy, Welcome,
        conversation_full_chunks_from_document,
    };

    use super::super::{SyncSubscriberCache, enqueue_mem_raw_chunks};
    use super::*;
    use crate::terminal::MirrorInputKind;

    const NODE: &str = "home";
    const PANEL: &str = "badge";
    const DEVICE: &str = "desk";

    fn connect(mem: &mut SubscriberMem) {
        mem.core.0 = true;
        mem.granted_role = Some(DeviceRole::Full);
        mem.core.3 = Some(BoardSummary {
            nodes: vec![NodeSummary {
                node_id: NODE.into(),
                online: true,
                ..NodeSummary::default()
            }],
            panels: vec![PanelSummary {
                node_id: NODE.into(),
                panel_id: PANEL.into(),
                kind: PanelKind::Codex as i32,
                ..PanelSummary::default()
            }],
            ..BoardSummary::default()
        });
        mem.conversation.connected(
            true,
            &[
                CAPABILITY_CONVERSATION_V1.into(),
                CAPABILITY_CONVERSATION_EPOCH_V1.into(),
            ],
            false,
        );
        mem.conversation.set_desired(vec![PanelRef {
            node_id: NODE.into(),
            panel_id: PANEL.into(),
        }]);
        let _ = mem.conversation.take_outbound(Instant::now());
    }

    fn publish(sub: &SyncSubscriber, epoch: u64, revision: u64) -> Arc<ConversationDocument> {
        publish_text(sub, epoch, revision, "Which color?")
    }

    fn publish_text(sub: &SyncSubscriber, epoch: u64, revision: u64, title: &str) -> Arc<ConversationDocument> {
        let input = format!(
            "• A badge.\n\n? {title}\n\n• Queued follow-up inputs\n  ? 1 question\n    shift+← to answer\n─────────────────────\n›\n─────────────────────"
        );
        let mut doc = build(
            AgentKind::Codex,
            &TerminalLines::from_raw_lines(11, input.lines()),
            None,
        );
        doc.revision = revision;
        for chunk in conversation_full_chunks_from_document(NODE, PANEL, 0, epoch, &doc).expect("queue chunks") {
            sub.0.lock().conversation.apply_full(chunk, Instant::now());
        }
        let RemoteConversationStatus::Document(current) =
            sub.remote_conversation(NODE, PANEL).expect("snapshot").status
        else {
            panic!("missing waiting group");
        };
        current
    }

    fn waiting() -> (SyncSubscriber, Arc<ConversationDocument>, u64) {
        let mut mem = SubscriberMem::default();
        connect(&mut mem);
        let sub = SyncSubscriber(
            Arc::new(SharedSub::new(
                (DEVICE.into(), DeviceRole::Full, RetentionPolicy::default()),
                mem,
            )),
            None,
        );
        let doc = publish(&sub, 7, 1);
        let generation = sub.queued_question_generation(NODE, PANEL, &doc).expect("active queue");
        (sub, doc, generation)
    }

    #[test]
    fn sync_queued_question_requires_the_live_document_and_a_clear_panel() {
        let (sub, old, first) = waiting();
        assert!(!sub.open_queued_questions(NODE, "other", &old, first));
        assert!(!sub.open_queued_questions("elsewhere", PANEL, &old, first));
        sub.0.lock().granted_role = Some(DeviceRole::ViewAndApprove);
        assert!(!sub.open_queued_questions(NODE, PANEL, &old, first));
        sub.0.lock().granted_role = Some(DeviceRole::Full);
        let doc = publish(&sub, 8, 2);
        let group = sub.queued_question_generation(NODE, PANEL, &doc).expect("new stream");
        assert_ne!(first, group);
        assert!(!sub.open_queued_questions(NODE, PANEL, &old, group));
        assert!(!sub.open_queued_questions(NODE, PANEL, &doc, first));
        sub.0.lock().conversation.apply_delta(
            ConversationDelta {
                node_id: NODE.into(),
                panel_id: PANEL.into(),
                stream_epoch: 8,
                base_revision: 10,
                revision: 11,
                ..ConversationDelta::default()
            },
            Instant::now(),
        );
        assert!(!sub.open_queued_questions(NODE, PANEL, &doc, group));
        assert_eq!(sub.input_records(), []);
        let doc = publish(&sub, 8, 12);
        let group = sub.queued_question_generation(NODE, PANEL, &doc).expect("fresh group");
        enqueue_mem_raw_chunks(
            &sub.0,
            (NODE, PANEL),
            b"prior",
            DEFAULT_INPUT_TTL_MS,
            MirrorInputKind::Classified,
        )
        .expect("ordinary input");
        assert!(!sub.open_queued_questions(NODE, PANEL, &doc, group));
        let mem = sub.0.lock();
        assert_eq!(mem.outbox.1.len(), 1);
        assert_eq!(
            mem.outbox.1[0].input.payload,
            Some(ClientInputPayload::RawBytes(b"prior".to_vec()))
        );
        assert_eq!(mem.outbox.1[0].input.ttl_ms, DEFAULT_INPUT_TTL_MS);
    }

    #[test]
    fn sync_queued_question_can_retry_an_expired_opener_on_the_same_connection() {
        let (sub, doc, group) = waiting();
        assert!(sub.open_queued_questions(NODE, PANEL, &doc, group));
        let mut sent = sub.0.lock().outbox.1.pop_front().expect("first opener");
        let past = now_ms() - u64::from(OPEN_TTL_MS) - 1;
        sent.input.created_at_ms = past;
        sub.0.lock().outbox.2[0].created_at_ms = past;
        let dir = tempfile::tempdir().expect("cache directory");
        let mut cache = SyncSubscriberCache::open(&dir.path().join("away.sqlite"), DEVICE, RetentionPolicy::default())
            .expect("cache");
        cache.persist_inputs(&[sent], past).expect("first send");
        assert!(sub.open_queued_questions(NODE, PANEL, &doc, group));
        let next = sub.0.lock().outbox.1.pop_front().expect("explicit retry");
        let now = next.input.created_at_ms;
        assert_eq!(next.input.input_seq, 2);
        let mut batch = vec![next];
        cache.persist_inputs(&batch, now).expect("retry");
        check_dispatch(&sub.0, &mut batch);
        let inputs = cache.collect_unacked_replay(now, &batch).expect("current opener only");
        assert_eq!(inputs, [batch[0].input.clone()]);
        let (seq, records) = cache.outbox_view().expect("records");
        assert_eq!(seq, 3);
        assert_eq!(records[0].outcome, Some(InputOutcome::Expired));
        assert_eq!(records[1].outcome, None);
        // Delivery was acknowledged but has no final status. Never overtake it.
        {
            let mut mem = sub.0.lock();
            mem.outbox.2[1].created_at_ms = past;
            mem.outbox.2[1].acked = true;
        }
        assert!(!sub.open_queued_questions(NODE, PANEL, &doc, group));
        assert!(sub.0.lock().outbox.1.is_empty());
    }

    #[test]
    fn sync_queued_question_expires_on_reconnect_without_losing_other_input() {
        let (sub, doc, group) = waiting();
        let other = (NODE, "other");
        enqueue_mem_raw_chunks(
            &sub.0,
            other,
            b"before",
            DEFAULT_INPUT_TTL_MS,
            MirrorInputKind::Classified,
        )
        .expect("ordinary input");
        assert!(sub.open_queued_questions(NODE, PANEL, &doc, group));
        assert!(!sub.open_queued_questions(NODE, PANEL, &doc, group));
        enqueue_mem_raw_chunks(
            &sub.0,
            other,
            b"after",
            DEFAULT_INPUT_TTL_MS,
            MirrorInputKind::Classified,
        )
        .expect("ordinary input");
        enqueue_mem_raw_chunks(
            &sub.0,
            other,
            OPEN_QUEUED_QUESTIONS,
            OPEN_TTL_MS,
            MirrorInputKind::Classified,
        )
        .expect("direct key");
        let mut batch: Vec<_> = sub.0.lock().outbox.1.drain(..).collect();
        let inputs: Vec<_> = batch.iter().map(|item| item.input.clone()).collect();
        assert_eq!(inputs.len(), 4);
        assert_eq!(inputs[1].ttl_ms, 500);
        assert_eq!(
            inputs[1].payload,
            Some(ClientInputPayload::RawBytes(b"\x1b[1;2D".to_vec()))
        );
        let start = inputs[1].created_at_ms;
        let dir = tempfile::tempdir().expect("cache directory");
        let db = dir.path().join("away.sqlite");
        let open = || SyncSubscriberCache::open(&db, DEVICE, RetentionPolicy::default()).expect("open cache");
        let welcome = Welcome {
            store_id: "same-store".into(),
            ..Welcome::default()
        };
        let mut cache = open();
        cache.apply_welcome(&welcome).expect("first welcome");
        cache.persist_inputs(&batch, start).expect("persist");
        check_dispatch(&sub.0, &mut batch);
        assert_eq!(
            cache.collect_unacked_replay(start + 1, &batch).expect("first dispatch"),
            inputs
        );
        drop(cache);
        sub.0.lock().conversation.disconnected();
        connect(&mut sub.0.lock());
        assert!(!sub.open_queued_questions(NODE, PANEL, &doc, group));
        let next = publish(&sub, 7, 2);
        assert_ne!(sub.queued_question_generation(NODE, PANEL, &next), Some(group));
        // Also cover a reconnect winning the race before the first dispatch.
        check_dispatch(&sub.0, &mut batch);
        assert_eq!(batch.len(), 0);
        let mut cache = open();
        cache.apply_welcome(&welcome).expect("reconnect");
        let replay = cache.collect_unacked_replay(start + 300, &[]).expect("fast reconnect");
        assert_eq!(replay, [inputs[0].clone(), inputs[2].clone(), inputs[3].clone()]);
        let (seq, records) = cache.outbox_view().expect("input records");
        assert_eq!(seq, 5);
        assert_eq!(records[1].outcome, Some(InputOutcome::Expired));
        assert!(!records[0].acked && !records[2].acked);
    }

    #[test]
    fn sync_queued_question_drops_a_late_or_replaced_first_dispatch() {
        let (sub, doc, group) = waiting();
        assert!(sub.open_queued_questions(NODE, PANEL, &doc, group));
        let mut batch: Vec<_> = sub.0.lock().outbox.1.drain(..).collect();
        let start = batch[0].input.created_at_ms;
        let dir = tempfile::tempdir().expect("cache directory");
        let mut cache = SyncSubscriberCache::open(&dir.path().join("cache"), DEVICE, RetentionPolicy::default())
            .expect("open cache");
        cache.persist_inputs(&batch, start).expect("persist");
        assert_eq!(
            cache
                .collect_unacked_replay(start + 499, &batch)
                .expect("before expiry")
                .len(),
            1
        );
        assert_eq!(
            cache
                .collect_unacked_replay(start + 501, &batch)
                .expect("expired")
                .len(),
            0
        );
        let _ = publish_text(&sub, 7, 2, "Which shape?");
        check_dispatch(&sub.0, &mut batch);
        assert_eq!(batch.len(), 0);
    }

    #[test]
    fn sync_screen_decisions_require_a_live_role_panel_and_connection() {
        use crate::SYNC_PROMPT_LABEL_PERMISSION;
        use horizon_sync_protocol::PromptAction;

        let (sub, doc, group) = waiting();
        let id = "screen:badge";
        let approve = || PromptAction::approve(id);
        let key = || sub.screen_prompt_connection(NODE, PANEL, id);
        {
            let mut mem = sub.0.lock();
            let panel = &mut mem.core.3.as_mut().expect("board").panels[0];
            panel.active_prompt_label = SYNC_PROMPT_LABEL_PERMISSION.into();
            panel.active_prompt_id = id.into();
            panel.attention = Attention::NeedsYou as i32;
        }
        assert_eq!(key(), None, "cached board");
        assert!(sub.send_prompt_action(NODE, PANEL, approve()).is_err());
        assert!(
            sub.enqueue_input(
                NODE,
                PANEL,
                ClientInputPayload::PromptAction(approve()),
                DEFAULT_INPUT_TTL_MS
            )
            .is_err()
        );
        sub.0.lock().note_live_board();
        let conn = key().expect("fresh online board");
        assert_eq!(sub.screen_prompt_connection(NODE, PANEL, "screen:other"), None);
        sub.0.lock().granted_role = None;
        assert!(sub.send_screen_decision(NODE, PANEL, approve(), conn).is_err());
        sub.0.lock().granted_role = Some(DeviceRole::ViewAndApprove);
        assert_eq!(key(), Some(conn));
        assert!(!sub.open_queued_questions(NODE, PANEL, &doc, group));
        assert!(
            sub.send_screen_decision(NODE, PANEL, PromptAction::reply_text(id, "1"), conn)
                .is_err()
        );
        assert!(sub.send_screen_decision(NODE, "other", approve(), conn).is_err());
        assert_eq!(
            sub.send_screen_decision(NODE, PANEL, approve(), conn)
                .expect("decision"),
            1
        );
        assert!(sub.send_screen_decision(NODE, PANEL, approve(), conn).is_err());
        let mut batch: Vec<_> = sub.0.lock().outbox.1.drain(..).collect();
        let first = batch[0].input.clone();
        assert_eq!(first.ttl_ms, 500);
        assert_eq!(first.payload, Some(ClientInputPayload::PromptAction(approve())));
        let start = first.created_at_ms;
        let dir = tempfile::tempdir().expect("cache directory");
        let mut cache = SyncSubscriberCache::open(&dir.path().join("away.sqlite"), DEVICE, RetentionPolicy::default())
            .expect("cache");
        cache.persist_inputs(&batch, start).expect("persist");
        check_dispatch(&sub.0, &mut batch);
        assert_eq!(
            cache.collect_unacked_replay(start + 1, &batch).expect("first dispatch"),
            [first]
        );
        {
            let mut mem = sub.0.lock();
            mem.live_board_session = None;
            mem.note_live_board();
        }
        assert_ne!(key(), Some(conn));
        check_dispatch(&sub.0, &mut batch);
        assert_eq!(batch.len(), 0, "old click survived a reconnect");
        let replay = cache.collect_unacked_replay(start + 2, &batch).expect("replay");
        assert_eq!(replay.len(), 0);
        sub.0.lock().outbox.2.clear();
        assert!(sub.send_screen_decision(NODE, PANEL, approve(), conn).is_err());
        assert!(
            enqueue_mem_raw_chunks(
                &sub.0,
                (NODE, PANEL),
                b"prior",
                DEFAULT_INPUT_TTL_MS,
                MirrorInputKind::Classified
            )
            .is_err()
        );
        sub.0.lock().granted_role = Some(DeviceRole::Full);
        enqueue_mem_raw_chunks(
            &sub.0,
            (NODE, PANEL),
            b"prior",
            DEFAULT_INPUT_TTL_MS,
            MirrorInputKind::Classified,
        )
        .expect("earlier input");
        assert!(
            sub.send_screen_decision(NODE, PANEL, approve(), key().expect("online"))
                .is_err()
        );
    }
}
