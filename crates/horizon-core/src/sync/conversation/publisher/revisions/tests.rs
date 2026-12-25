use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};

use super::*;

fn document(revision: u64, bytes: usize) -> PublishedDocument {
    let text = Inline {
        text: "x".repeat(bytes),
        style: InlineStyle::NONE,
        link: None,
    };
    let document = ConversationDocument {
        blocks: vec![Block {
            id: BlockId::new(revision),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![text])]),
        }],
        revision,
        ..ConversationDocument::default()
    };
    Arc::new(document).into()
}

fn revisions(history: &RevisionHistory) -> Vec<u64> {
    history.iter().map(|document| document.revision).collect()
}

/// Publish a change in two parts from the newest document.
fn push_in_two_parts(history: &mut RevisionHistory, bytes: usize) {
    let base = history.newest().expect("a base").clone();
    history.mark_newest_sent();
    let whole = document(base.revision + 1, bytes);
    history.push(whole);
    let change = DividedChange::after(base.revision + 1, base, vec![5]).expect("two parts");
    history.push_divided(document(change.last_revision(), bytes), change);
}

#[test]
fn sync_the_history_keeps_changes_up_to_its_byte_limit() {
    let mut history = RevisionHistory::default();
    history.push(document(1, 10));
    let bytes = MAX_REVISION_HISTORY_BYTES / 6;
    for _ in 0..12 {
        push_in_two_parts(&mut history, bytes);
        assert!(history.size().1 <= MAX_REVISION_HISTORY_BYTES);
    }
    // Four changes, and the base of the oldest one.
    assert_eq!(history.len(), 4);
    assert!(history.size().1 > MAX_REVISION_HISTORY_BYTES / 2);

    // The newest change stays with its base, also when the two are above the limit.
    push_in_two_parts(&mut history, 2 * MAX_REVISION_HISTORY_BYTES);
    assert_eq!(history.len(), 1);
    let base = history.0[0].divided.as_ref().expect("two parts").0.base().revision;
    assert!(history.find(base).is_some() && history.newest_in_parts(base).is_some());
}

#[test]
fn sync_the_history_keeps_as_many_documents_with_parts_as_without() {
    let mut history = RevisionHistory::default();
    history.push(document(1, 10));
    for _ in 0..40 {
        push_in_two_parts(&mut history, 10);
    }
    // The base of the oldest change is one of the documents.
    assert_eq!(history.size().0, MAX_CONVERSATION_REVISION_HISTORY);
    assert_eq!(history.len(), MAX_CONVERSATION_REVISION_HISTORY - 1);
    let oldest = history.0[0].divided.as_ref().expect("two parts").0.base().revision;
    assert!(history.find(oldest).is_some());

    // Each change starts at a state between two parts, so no document is there two times.
    for _ in 0..40 {
        history.mark_newest_sent();
        let newest = history.newest().expect("a change").revision;
        let base = history.find(newest - 1).expect("a state between two parts");
        let change = DividedChange::after(newest, base, vec![5]).expect("two parts");
        history.push_divided(document(change.last_revision(), 10), change);
        assert!(history.size().0 <= MAX_CONVERSATION_REVISION_HISTORY);
    }
    assert_eq!(history.len(), MAX_CONVERSATION_REVISION_HISTORY / 2);

    // Without parts, each entry is one document.
    let mut history = RevisionHistory::default();
    for revision in 1..=40 {
        history.push(document(revision, 10));
    }
    assert_eq!(history.len(), MAX_CONVERSATION_REVISION_HISTORY);
}

#[test]
fn sync_a_division_replaces_only_a_revision_that_no_device_got() {
    let mut history = RevisionHistory::default();
    history.push(document(1, 10));
    push_in_two_parts(&mut history, 10);
    assert_eq!(revisions(&history), [1, 4]);
    assert!(history.find(2).is_none() && history.find(3).is_some());

    history.mark_newest_sent();
    let base = history.find(1).expect("the first document");
    let change = DividedChange::after(4, base, vec![5]).expect("two parts");
    history.push_divided(document(6, 10), change);
    assert_eq!(revisions(&history), [1, 4, 6]);
}

#[test]
fn sync_a_part_names_its_change() {
    let mut history = RevisionHistory::default();
    history.push(document(1, 10));
    push_in_two_parts(&mut history, 10);
    let ends = [1, 2, 3, 4, 5].map(|revision| history.end_of_change(revision));
    assert_eq!(ends, [1, 2, 4, 4, 5]);
}

#[test]
fn sync_a_change_goes_whole_when_the_revisions_run_out() {
    assert!(DividedChange::after(u64::MAX, document(1, 10), vec![5]).is_none());
    assert!(DividedChange::after(u64::MAX - 1, document(1, 10), vec![5]).is_none());
    assert!(DividedChange::after(u64::MAX - 2, document(1, 10), vec![5]).is_some());
}
