//! A large change goes to a device in parts (SYNC-203). Each document that the device shows between
//! two parts must be correct by itself.

mod tool_runs;

use horizon_conversation::{AssetRef, Embed, EmbedKind};
use horizon_sync_protocol::{ConversationDelta, MAX_CONVERSATION_MESSAGE_BYTES};

use super::property::Rng;
use super::*;
use crate::sync::conversation::receiver::DeltaApplyOutcome;

const PART_BYTES: usize = 8 * 1024;
const DEVICE: u64 = 7;

/// A home with one panel. Each step is one send interval after the step before.
struct Home {
    publisher: ConversationPublisher,
    panels: HashMap<String, SyntheticPanelState>,
    now: Instant,
}

impl Home {
    fn new(document: ConversationDocument) -> Self {
        let mut home = Self {
            publisher: ConversationPublisher::default(),
            panels: HashMap::new(),
            now: Instant::now(),
        };
        home.show(document);
        home
    }

    /// The agent wrote: the next step publishes `document`.
    fn show(&mut self, document: ConversationDocument) {
        self.panels
            .insert("p1".into(), SyntheticPanelState::Doc(Arc::new(document)));
    }

    fn step(&mut self) -> Vec<EnvelopePayload> {
        self.now += CONVERSATION_MIN_UPDATE_INTERVAL;
        self.publisher.step_synthetic(NODE_ID, &self.panels, self.now).0
    }

    fn subscribe(&mut self, device: u64, (stream_epoch, revision): (u64, u64)) {
        let answer = self
            .publisher
            .subscribe_synthetic(NODE_ID, "p1", device, stream_epoch, revision, true);
        assert!(answer.is_empty());
    }

    fn unsubscribe(&mut self, device: u64) {
        self.publisher.handle_unsubscribe(
            NODE_ID,
            &ConversationUnsubscribe {
                node_id: NODE_ID.into(),
                panel_id: "p1".into(),
                subscriber_id: device,
            },
        );
    }

    /// The device subscribes without a cursor and gets the full document.
    fn full(&mut self, device: u64) -> Vec<EnvelopePayload> {
        self.subscribe(device, (0, 0));
        let messages = self.step();
        assert!(matches!(messages.first(), Some(EnvelopePayload::ConversationFull(_))));
        messages
    }

    fn connect(&mut self, device: u64) -> RemoteConversationState {
        mirror_after(&self.full(device))
    }
}

/// A device that got `messages` and nothing before them.
fn mirror_after(messages: &[EnvelopePayload]) -> RemoteConversationState {
    let mut mirror = RemoteConversationState::new();
    apply(&mut mirror, messages.iter().cloned());
    mirror
}

fn apply(mirror: &mut RemoteConversationState, messages: impl IntoIterator<Item = EnvelopePayload>) {
    for message in messages {
        match message {
            EnvelopePayload::ConversationFull(full) => {
                mirror.apply_full(full).expect("a valid full document");
            }
            EnvelopePayload::ConversationDelta(delta) => {
                assert_eq!(
                    mirror.apply_delta(delta).expect("a valid delta"),
                    DeltaApplyOutcome::Applied
                );
            }
            other => panic!("not a document: {other:?}"),
        }
    }
}

fn cursor(mirror: &RemoteConversationState) -> (u64, u64) {
    (mirror.stream_epoch(), mirror.last_revision())
}

fn shown(mirror: &RemoteConversationState) -> Arc<ConversationDocument> {
    mirror.document().expect("a document")
}

fn delta(message: &EnvelopePayload) -> &ConversationDelta {
    let EnvelopePayload::ConversationDelta(delta) = message else {
        panic!("expected a delta, got {message:?}");
    };
    delta
}

/// The document with the number that the device has for it.
fn numbered(document: &ConversationDocument, revision: u64) -> ConversationDocument {
    ConversationDocument {
        revision,
        ..document.clone()
    }
}

fn document(revision: u64, blocks: Vec<Block>) -> ConversationDocument {
    ConversationDocument::clone(&doc_with(revision, blocks, Some("Working")))
}

fn block_of(id: u64, form: &str, bytes: usize) -> Block {
    text_block(id, &format!("{form} {}", "x".repeat(bytes)))
}

fn person(id: u64, bytes: usize) -> Block {
    let BlockBody::Agent(nodes) = block_of(id, "person", bytes).body else {
        unreachable!()
    };
    Block {
        id: BlockId::new(id),
        body: BlockBody::Person(nodes),
    }
}

fn questions(id: u64) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::QuestionsWaiting(1),
    }
}

fn clear_divider(id: u64) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Divider("Conversation cleared".to_owned()),
    }
}

fn file_block(id: u64, file: &str, bytes: usize) -> Block {
    let BlockBody::Agent(mut nodes) = block_of(id, "file", bytes).body else {
        unreachable!()
    };
    nodes.push(Node::Embed(Embed {
        kind: EmbedKind::Other("pdf".to_owned()),
        asset: AssetRef::new(file),
        width: 0,
        height: 0,
        fallback: String::new(),
    }));
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(nodes),
    }
}

/// `old` with its last block in a longer form, and 40 new blocks of about 1 KiB after it.
fn large_change() -> (ConversationDocument, ConversationDocument) {
    let old = document(1, vec![block_of(1, "first", 100), block_of(10, "short", 300)]);
    let mut blocks = vec![block_of(1, "first", 100), block_of(10, "long", 1_000)];
    blocks.extend((2..42).map(|at| block_of(10 * at, "new", 1_000)));
    let new = document(2, blocks);
    (old, new)
}

/// The rules for a document between two parts: `new` up to a line, `old` from that line on, no
/// open question, and no end of the work that the device did not show before.
fn assert_between(old: &ConversationDocument, new: &ConversationDocument, between: &ConversationDocument) {
    let lines: Vec<u64> = between.blocks.iter().map(|block| block.id.line()).collect();
    assert!(lines.is_sorted_by(|before, after| before < after), "{lines:?}");
    let from_new = between
        .blocks
        .iter()
        .zip(&new.blocks)
        .take_while(|(shown, new)| shown == new)
        .count();
    let divided_here = (0..=from_new).rev().any(|at| {
        let rest = &between.blocks[at..];
        old.blocks.ends_with(rest)
            // The next new block starts where the old rest starts, or after the whole old document.
            && new.blocks.get(at).is_some_and(|next| match rest.first() {
                Some(first) => first.id == next.id,
                None => old.blocks.last().is_none_or(|last| last.id < next.id),
            })
    });
    assert!(divided_here, "not a new start and an old end: {lines:?}");
    let last = between.blocks.last().expect("a block");
    assert!(
        !matches!(last.body, BlockBody::QuestionsWaiting(_)),
        "an open question between two parts"
    );
    let works = |document: &ConversationDocument| document.status.as_ref().is_some_and(StatusLine::is_active_work);
    assert!(works(between) || !works(old), "the work ended before the last part");
}

#[test]
fn sync_a_large_change_goes_in_parts_and_each_part_gives_a_correct_document() {
    let (old, new) = large_change();
    let mut home = Home::new(old.clone());
    let mut mirror = home.connect(DEVICE);
    home.show(new.clone());
    let parts = home.step();
    assert!(parts.len() >= 5, "{} parts", parts.len());
    for (at, part) in parts.iter().enumerate() {
        assert!(
            part.encoded_len() <= PART_BYTES,
            "part {at} has {} bytes",
            part.encoded_len()
        );
        // A part that is not full only costs messages.
        assert!(at + 1 == parts.len() || part.encoded_len() > PART_BYTES * 3 / 4);
        apply(&mut mirror, [part.clone()]);
        if at + 1 < parts.len() {
            assert_between(&old, &new, &shown(&mirror));
        }
    }
    assert_eq!(*shown(&mirror), numbered(&new, mirror.last_revision()));
    assert!(home.step().is_empty(), "the device has the document");
    assert_eq!(
        home.publisher.panel_history_len("p1"),
        2,
        "a change uses one entry of the history"
    );
}

#[test]
fn sync_a_change_of_one_part_or_less_keeps_its_message() {
    let blocks = |count: u64| (1..=count).map(|at| block_of(10 * at, "text", 900)).collect::<Vec<_>>();
    let (old, new) = (document(1, blocks(1)), document(2, blocks(9)));
    let mut home = Home::new(old.clone());
    let epoch = home.connect(DEVICE).stream_epoch();
    home.show(new.clone());
    let messages = home.step();
    let expected = horizon_sync_protocol::conversation_delta_with_prompt_suggestion(
        NODE_ID,
        "p1",
        DEVICE,
        epoch,
        &old,
        &new,
        &horizon_conversation::changed_blocks(&old, &new),
        &horizon_sync_protocol::ConversationRunNumbers::new(),
        None,
    )
    .expect("valid")
    .expect("fits");
    assert_eq!(messages, [EnvelopePayload::ConversationDelta(expected)]);
    let bytes = messages[0].encoded_len();
    assert!(bytes > PART_BYTES * 7 / 8 && bytes <= PART_BYTES, "{bytes}");
    assert_eq!(home.publisher.panel_published_revision("p1"), Some(2));
}

#[test]
fn sync_a_return_between_two_parts_gets_the_next_part() {
    let (old, new) = large_change();
    let mut home = Home::new(old);
    let start = home.full(DEVICE);
    home.show(new.clone());
    let parts = home.step();
    for received in 0..parts.len() {
        let mut mirror = mirror_after(&start);
        apply(&mut mirror, parts[..received].iter().cloned());

        // The hub ended the session, and the home did not see it yet.
        home.subscribe(DEVICE, cursor(&mirror));
        assert_eq!(home.step(), parts[received..], "after {received} parts");
    }

    for received in 0..=parts.len() {
        let mut mirror = mirror_after(&start);
        apply(&mut mirror, parts[..received].iter().cloned());
        let before = shown(&mirror);

        // The home saw the end of the session and holds the state of the panel.
        home.unsubscribe(DEVICE);
        assert_eq!(home.publisher.held_panels().0, 1);
        home.subscribe(DEVICE, cursor(&mirror));
        let rest = home.step();
        let sent: usize = rest.iter().map(EnvelopePayload::encoded_len).sum();
        let missing: usize = parts[received..].iter().map(EnvelopePayload::encoded_len).sum();
        assert!(
            sent <= missing + 1_024,
            "{sent} bytes after {received} parts, {missing} missing"
        );
        for message in rest {
            apply(&mut mirror, [message]);
            if mirror.last_revision() < home.publisher.panel_published_revision("p1").expect("a panel") {
                assert_between(&before, &new, &shown(&mirror));
            }
        }
        assert_eq!(*shown(&mirror), numbered(&new, mirror.last_revision()));
    }

    // Without a cursor the device gets the whole document.
    let mirror = home.connect(DEVICE);
    assert_eq!(*shown(&mirror), numbered(&new, mirror.last_revision()));
}

#[test]
fn sync_a_block_that_grows_while_its_older_form_waits_ends_in_its_last_form() {
    let (old, new) = large_change();
    let mut home = Home::new(old);
    let start = home.full(DEVICE);
    home.show(new.clone());
    let mut waiting = home.step();
    let parts = waiting.len();
    let mut grown = new.clone();
    for revision in 3..=6 {
        grown.revision = revision;
        let last = grown.blocks.len() - 1;
        grown.blocks[last] = block_of(410, "grown", 1_000 * usize::try_from(revision).expect("small"));
        home.show(grown.clone());
        let change = home.step();
        assert_eq!(change.len(), 1);
        assert!(delta(&change[0]).upsert_blocks.len() == 1, "only the block that grew");
        waiting.extend(change);
    }

    let mut mirror = mirror_after(&start);
    let mut longest = 0;
    for message in &waiting {
        apply(&mut mirror, [message.clone()]);
        let document = shown(&mirror);
        if let Some(block) = document.blocks.iter().find(|block| block.id.line() == 410) {
            let bytes = format!("{block:?}").len();
            assert!(bytes >= longest, "an older form came back");
            longest = bytes;
        }
    }
    assert_eq!(*shown(&mirror), numbered(&grown, mirror.last_revision()));

    // A return between the parts goes straight to the last form.
    let mut mirror = mirror_after(&start);
    apply(&mut mirror, waiting[..parts / 2].iter().cloned());
    home.subscribe(DEVICE, cursor(&mirror));
    for message in home.step() {
        for block in &delta(&message).upsert_blocks {
            assert!(block.id != 410 || format!("{block:?}").contains("grown"));
        }
        apply(&mut mirror, [message]);
    }
    assert_eq!(*shown(&mirror), numbered(&grown, mirror.last_revision()));
}

#[test]
fn sync_a_removed_block_stays_until_the_part_that_passes_it_while_a_later_block_grows() {
    let half = PART_BYTES / 2;
    let blocks = |form, bytes| {
        [10, 20, 30, 40, 50, 60, 70]
            .map(|id| block_of(id, form, bytes))
            .to_vec()
    };
    let old = document(1, blocks("old", 300));
    let mut new = document(2, blocks("new", half));
    // The rows of block 40 now belong to block 30, and block 60 is larger than one part.
    new.blocks.remove(3);
    new.blocks[4] = block_of(60, "new", 2 * PART_BYTES);

    let shows = |document: &ConversationDocument, id: u64| {
        let mut blocks = document.blocks.iter().filter(move |block| block.id.line() == id);
        blocks.next().map(|block| format!("{block:?}"))
    };
    let (removed, long) = (shows(&old, 40), shows(&new, 60));
    let documents = between(&old, &new);
    let mut order = Vec::new();
    for document in &documents {
        let rows_moved = shows(document, 30) == shows(&new, 30);
        assert_eq!(shows(document, 40), if rows_moved { None } else { removed.clone() });
        order.push((rows_moved, shows(document, 60) == long));
    }
    assert!(order.is_sorted(), "a block went back to its old form: {order:?}");
    order.dedup();
    assert_eq!(order, [(false, false), (true, false), (true, true)]);
}

#[test]
fn sync_two_devices_share_the_parts_of_one_change() {
    let (old, new) = large_change();
    let mut home = Home::new(old);
    let mut mirrors: Vec<_> = [7, 8, 9].map(|device| (device, home.connect(device))).into();
    home.show(new.clone());
    let sent = home.step();
    let revisions = |device: u64| -> Vec<u64> {
        let own = sent.iter().map(delta).filter(|part| part.subscriber_id == device);
        own.map(|part| part.revision).collect()
    };
    assert_eq!(revisions(7), revisions(8));
    assert_eq!(home.publisher.panel_history_len("p1"), 2);
    for (device, mirror) in &mut mirrors {
        let own = sent.iter().filter(|part| delta(part).subscriber_id == *device);
        apply(mirror, own.cloned());
        assert_eq!(*shown(mirror), numbered(&new, mirror.last_revision()));
    }

    // Device 9 comes back with the first document, while 7 and 8 already have a later change.
    let mut late = new.clone();
    late.revision = 3;
    late.blocks.push(block_of(500, "late", 100));
    let first = mirrors.pop().expect("device 9").1.stream_epoch();
    home.unsubscribe(9);
    home.show(late.clone());
    for message in home.step() {
        let device = delta(&message).subscriber_id;
        let (_, mirror) = mirrors.iter_mut().find(|(id, _)| *id == device).expect("7 or 8");
        apply(mirror, [message]);
    }
    home.subscribe(9, (first, 1));
    let sent = home.step();
    assert!(sent.len() >= 5, "the late device gets parts too");
    assert!(sent.iter().all(|part| delta(part).subscriber_id == 9));
    // The others only learn the new number of the document that they have.
    let sent = home.step();
    assert_eq!(sent.len(), 2);
    for message in sent {
        assert!(message.encoded_len() < 200);
        let (_, mirror) = mirrors
            .iter_mut()
            .find(|(id, _)| *id == delta(&message).subscriber_id)
            .expect("7 or 8");
        apply(mirror, [message]);
        assert_eq!(*shown(mirror), numbered(&late, mirror.last_revision()));
    }
    assert!(home.step().is_empty());
}

#[test]
fn sync_the_history_counts_changes_and_not_parts() {
    let (old, _) = large_change();
    let mut home = Home::new(old.clone());
    let start = home.full(DEVICE);
    let mut new = old;
    for change in 1..MAX_CONVERSATION_REVISION_HISTORY as u64 {
        new.revision += 1;
        new.blocks
            .extend((0..12).map(|at| block_of(1_000 * change + at, "new", 1_000)));
        home.show(new.clone());
        assert!(home.step().len() > 1);
    }
    assert_eq!(
        home.publisher.panel_history_len("p1"),
        MAX_CONVERSATION_REVISION_HISTORY
    );

    let mut mirror = mirror_after(&start);
    home.subscribe(DEVICE, cursor(&mirror));
    let messages = home.step();
    assert!(matches!(messages.first(), Some(EnvelopePayload::ConversationDelta(_))));
    apply(&mut mirror, messages);
    assert_eq!(*shown(&mirror), numbered(&new, mirror.last_revision()));
}

/// The documents that a device shows for the change from `old` to `new`, without the last one.
fn between(old: &ConversationDocument, new: &ConversationDocument) -> Vec<Arc<ConversationDocument>> {
    let mut home = Home::new(old.clone());
    let mut mirror = home.connect(DEVICE);
    home.show(new.clone());
    let mut documents = Vec::new();
    for part in home.step() {
        apply(&mut mirror, [part]);
        documents.push(shown(&mirror));
    }
    let last = documents.pop().expect("a message");
    assert_eq!(*last, numbered(new, last.revision));
    for document in &documents {
        assert_between(old, new, document);
    }
    documents
}

fn with_status(document: &ConversationDocument, status: Option<&str>) -> ConversationDocument {
    ConversationDocument {
        status: status.map(|text| StatusLine { text: text.to_owned() }),
        ..document.clone()
    }
}

#[test]
fn sync_the_end_of_the_work_comes_with_the_last_part() {
    let (old, new) = large_change();
    let texts =
        |old: Option<&str>, new_status: Option<&str>, base: &ConversationDocument, new: &ConversationDocument| {
            let documents = between(&with_status(base, old), &with_status(new, new_status));
            assert!(documents.len() >= 4);
            let texts = documents
                .iter()
                .map(|document| document.status.as_ref().map(|status| status.text.clone()));
            texts.collect::<HashSet<_>>()
        };
    let only = |text: Option<&str>| HashSet::from([text.map(str::to_owned)]);
    let done = "Worked for 2m 10s";
    assert!(!StatusLine { text: done.to_owned() }.is_active_work());
    assert_eq!(texts(Some("Working"), Some(done), &old, &new), only(Some("Working")));
    assert_eq!(texts(Some("Working"), None, &old, &new), only(Some("Working")));
    assert_eq!(texts(Some(done), Some("Working"), &old, &new), only(Some("Working")));
    assert_eq!(texts(None, Some("Working"), &old, &new), only(Some("Working")));
}

#[test]
fn sync_a_suggestion_for_the_next_message_comes_with_the_last_part() {
    let (old, new) = large_change();
    let mut home = Home::new(old);
    let mut mirror = home.connect(DEVICE);
    home.publisher.set_prompt_suggestion_synthetic("p1", "Run the tests");
    home.show(new);
    let mut suggestions = Vec::new();
    for part in home.step() {
        apply(&mut mirror, [part]);
        suggestions.push(mirror.snapshot().prompt_suggestion);
    }
    assert_eq!(suggestions.pop().flatten().as_deref(), Some("Run the tests"));
    assert!(suggestions.len() >= 4 && suggestions.iter().all(Option::is_none));
}

#[test]
fn sync_no_part_ends_at_a_question() {
    // The question of the old document has its answer, and the new one is not at the end.
    let old = document(
        1,
        vec![block_of(1, "first", 100), block_of(10, "text", 100), questions(20)],
    );
    let mut blocks = vec![
        block_of(1, "changed", 7_000),
        block_of(10, "changed", 7_000),
        questions(20),
    ];
    blocks.extend((3..12).map(|at| block_of(10 * at, "new", 3_000)));
    blocks.insert(6, questions(55));
    let documents = between(&old, &document(2, blocks));
    assert!(documents.len() >= 2);
}

#[test]
fn sync_a_queued_message_leaves_the_queue_with_the_part_that_shows_it() {
    let (mut old, mut new) = large_change();
    old.queued_previews = vec!["next task".to_owned()];
    new.queued_previews = vec!["another task".to_owned()];
    new.blocks[25] = person(250, 1_000);
    let documents = between(&old, &new);
    let states: Vec<(bool, bool)> = documents
        .iter()
        .map(|document| {
            let in_text = document
                .blocks
                .iter()
                .any(|block| matches!(block.body, BlockBody::Person(_)));
            (in_text, document.queued_previews == old.queued_previews)
        })
        .collect();
    assert!(states.iter().all(|(in_text, queued)| in_text != queued), "{states:?}");
    assert!(states.contains(&(true, false)) && states.contains(&(false, true)));
}

#[test]
fn sync_new_files_come_with_the_first_part_and_each_block_keeps_its_files() {
    let (mut old, mut new) = large_change();
    old.blocks.push(file_block(11, "~/work/out/old.pdf", 10));
    old.agent_sent_files = vec![AssetRef::new("~/work/out/old.pdf")];
    new.blocks[5] = file_block(50, "~/work/out/first.pdf", 1_000);
    new.blocks[15] = file_block(150, "~/work/out/second.pdf", 1_000);
    new.agent_sent_files = vec![
        AssetRef::new("~/work/out/first.pdf"),
        AssetRef::new("~/work/out/second.pdf"),
    ];
    let documents = between(&old, &new);
    assert!(documents.len() >= 3);
    for document in documents {
        assert!(document.blocks.iter().any(|block| block.id.line() == 150));
        for file in &new.agent_sent_files {
            assert!(document.agent_sent_files.contains(file));
        }
    }

    // A block of the old document that a device still shows keeps its file.
    let old_end = |bytes| {
        (1..10)
            .map(move |at| block_of(1_000 + at, "end", bytes))
            .collect::<Vec<_>>()
    };
    let mut old = document(1, vec![block_of(1, "first", 10), block_of(900, "text", 10)]);
    old.blocks.extend(old_end(3_000));
    old.blocks[2] = file_block(1_001, "~/work/out/old.pdf", 10);
    old.agent_sent_files = vec![AssetRef::new("~/work/out/old.pdf")];
    let mut new = document(2, vec![block_of(1, "changed", 7_000), block_of(900, "changed", 7_000)]);
    new.blocks.extend(old_end(3_001));
    let documents = between(&old, &new);
    let old_file = |document: &ConversationDocument| document.blocks.iter().any(|block| *block == old.blocks[2]);
    assert!(documents.iter().any(|document| old_file(document)));
    for document in documents {
        assert!(!old_file(&document) || document.agent_sent_files == old.agent_sent_files);
    }
}

#[test]
fn sync_the_text_at_the_end_does_not_go_away_between_two_parts() {
    // The last block of the old document becomes many small blocks.
    let old = document(1, vec![block_of(1, "first", 100), block_of(10, "one", 20_000)]);
    let mut blocks = vec![block_of(1, "first", 100)];
    blocks.extend((10..40).map(|line| block_of(line, "many", 1_000)));
    let documents = between(&old, &document(2, blocks));
    assert!(!documents.is_empty());
    let text = |document: &ConversationDocument| format!("{:?}", document.blocks).len();
    for document in documents {
        assert!(
            text(&document) >= text(&old),
            "{} of {} bytes",
            text(&document),
            text(&old)
        );
    }
}

#[test]
fn sync_a_document_between_two_parts_keeps_the_limits_of_a_document() {
    // The start of the new document and the end of the old one can be more than either of them.
    let lines = |step: u64, form: &str| (1..=3_000).map(|at| block_of(step * at, form, 10)).collect::<Vec<_>>();
    let (old, new) = (document(1, lines(2, "old")), document(2, lines(1, "new")));
    assert!(between(&old, &new).is_empty(), "too many blocks for a document between");

    let name = |first: u64, at: u64| format!("~/work/out/{first}-{at}.pdf");
    let files = |first: u64, text: usize| {
        let blocks = (0..300).map(|at| file_block(first + at, &name(first, at), text));
        document(first, blocks.collect())
    };
    assert!(between(&files(1, 10), &files(1_000, 100)).is_empty(), "too many files");

    let (mut old, mut new) = large_change();
    old.agent_sent_files = (0..300).map(|at| AssetRef::new(name(1, at))).collect();
    new.agent_sent_files = (0..300).map(|at| AssetRef::new(name(2, at))).collect();
    assert!(between(&old, &new).is_empty(), "too many files in the list");
    new.agent_sent_files.clone_from(&old.agent_sent_files);
    assert!(!between(&old, &new).is_empty(), "a list that does not change");
}

#[test]
fn sync_a_part_has_its_size_together_with_the_queue_and_the_list_of_files() {
    let (old, new) = large_change();
    let text = |at: usize| format!("{at} {}", "q".repeat(100));
    let with_queue = ConversationDocument {
        queued_previews: (0..30).map(text).collect(),
        ..new.clone()
    };
    let with_files = ConversationDocument {
        agent_sent_files: (0..30).map(|at| AssetRef::new(text(at))).collect(),
        ..new
    };
    for new in [with_queue, with_files] {
        let mut home = Home::new(old.clone());
        let mut mirror = home.connect(DEVICE);
        home.show(new.clone());
        let parts = home.step();
        assert!(parts.len() >= 5, "{} parts", parts.len());
        for part in &parts {
            assert!(part.encoded_len() <= PART_BYTES, "{} bytes", part.encoded_len());
        }
        apply(&mut mirror, parts);
        assert_eq!(*shown(&mirror), numbered(&new, mirror.last_revision()));
    }
}

#[test]
fn sync_a_long_queue_does_not_repeat_in_each_part() {
    let (old, mut new) = large_change();
    new.queued_previews = (0..20).map(|at| format!("{at} {}", "q".repeat(250))).collect();
    let mut home = Home::new(old);
    let _ = home.connect(DEVICE);
    home.show(new);
    assert_eq!(home.step().len(), 1);
}

#[test]
fn sync_a_part_after_a_clear_divider_has_no_older_history() {
    let (old, mut new) = large_change();
    new.blocks[20] = clear_divider(200);
    let mut home = Home::new(old);
    let start = home.full(DEVICE);
    home.publisher.set_tail_extent_synthetic("p1", 100);
    home.show(new);
    let mut mirror = mirror_after(&start);
    let mut seen = HashSet::new();
    for part in home.step() {
        apply(&mut mirror, [part]);
        let cleared = shown(&mirror).has_clear_divider();
        assert_eq!(mirror.has_more_above(), !cleared);
        seen.insert(cleared);
    }
    assert_eq!(seen.len(), 2);
}

fn random_block(rng: &mut Rng, id: u64, form: u64) -> Block {
    let bytes = [20, 400, 2_000, 5_000, 12_000][rng.gen_range(5)];
    match rng.gen_range(12) {
        0 => person(id, bytes),
        1 => questions(id),
        2 => file_block(id, &format!("~/work/out/{form}-{id}.pdf"), bytes),
        _ => block_of(id, &format!("form {form}"), bytes),
    }
}

/// The document of a home after more output: rows go away at the start, blocks change, become one
/// or become more, and new blocks come at the end.
fn next_document(rng: &mut Rng, old: &ConversationDocument) -> ConversationDocument {
    let revision = old.revision + 1;
    let end = old.blocks.last().map_or(0, |block| block.id.line());
    let mut blocks = Vec::new();
    for block in old.blocks.iter().skip(rng.gen_range(3)) {
        let line = block.id.line();
        match rng.gen_range(10) {
            0 => {}
            1 | 2 => blocks.push(random_block(rng, line, revision)),
            3 => blocks.extend([random_block(rng, line, revision), random_block(rng, line + 1, revision)]),
            _ => blocks.push(block.clone()),
        }
    }
    for at in 1..=rng.gen_range(20) as u64 {
        blocks.push(random_block(rng, end + 10 * at, revision));
    }
    blocks.dedup_by_key(|block| block.id);
    let mut files = Vec::new();
    for block in &blocks {
        horizon_sync_protocol::for_each_block_embed(block, |_, embed| files.push(embed.asset.clone()));
    }
    ConversationDocument {
        agent_sent_files: files,
        queued_previews: (0..rng.gen_range(3))
            .map(|at| format!("task {at} of {revision}"))
            .collect(),
        ..with_status(
            &document(revision, blocks),
            [None, Some("Working"), Some("Worked for 9s")][rng.gen_range(3)],
        )
    }
}

#[test]
fn sync_random_changes_in_parts_give_correct_documents() {
    let (mut divided, mut returns) = (0, 0);
    for seed in 1..=150 {
        let mut rng = Rng(seed);
        let mut old = next_document(&mut rng, &document(0, vec![block_of(1, "first", 100)]));
        let mut home = Home::new(old.clone());
        let mut mirror = home.connect(DEVICE);
        for _ in 0..6 {
            let new = next_document(&mut rng, &old);
            home.show(new.clone());
            let mut before = shown(&mirror);
            let mut messages = home.step();
            // Sometimes the session ends after some of the parts.
            if messages.len() > 1 && rng.gen_range(2) == 0 {
                messages.truncate(rng.gen_range(messages.len()));
                for message in messages {
                    apply(&mut mirror, [message]);
                    assert_between(&before, &new, &shown(&mirror));
                }
                before = shown(&mirror);
                if rng.gen_range(2) == 0 {
                    home.unsubscribe(DEVICE);
                }
                home.subscribe(DEVICE, cursor(&mirror));
                messages = home.step();
                returns += 1;
            }
            let count = messages.len();
            divided += usize::from(count > 1);
            for (at, message) in messages.into_iter().enumerate() {
                let bytes = message.encoded_len();
                assert!(bytes <= MAX_CONVERSATION_MESSAGE_BYTES);
                apply(&mut mirror, [message]);
                if at + 1 < count {
                    assert_between(&before, &new, &shown(&mirror));
                }
            }
            assert_eq!(*shown(&mirror), numbered(&new, mirror.last_revision()), "seed {seed}");
            old = new;
        }
    }
    assert!(
        divided > 200 && returns > 50,
        "{divided} changes in parts, {returns} returns"
    );
}
