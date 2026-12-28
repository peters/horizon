//! Initial note delivery tests against live agent screens and `stories.sqlite` (`SYNC-231`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::submit::{SETTLE_TIME, paste, paste_and_enter};
use super::*;
use crate::BackgroundWork;
use crate::stories::{
    NOTE_NOT_SENT_WAITS, NOTE_TIMEOUT_MS, NoteCommit, STORY_EXIT_FLUSH_TIMEOUT, StoredStorySettings, StoryActionHandle,
    StoryNoteRecord, StoryNoteState, StoryRecorder, StoryStore,
};
use crate::sync::SyncNodeCatalog;
use crate::sync::publisher::panel_input::story_note::StoryNoteDeliverer;

const CLAUDE_TRUST_FOLDER: &str = "\
Do you trust the files in this folder?

/home/demo/example-board

❯ 1. Yes, proceed
  2. No, exit

Enter to confirm · Esc to cancel";

fn enable_bracketed_paste(home: &Home) {
    home.terminal.feed_test_bytes(b"\x1b[?2004h");
    home.terminal.sync_handle().output_wake.bump_generation();
}

fn catalog_of(home: &Home) -> SyncNodeCatalog {
    SyncNodeCatalog {
        panels: vec![home.panel.clone()],
        ..Default::default()
    }
}

fn seed_waiting_note(path: &std::path::Path, panel: &str, agent: &str, note_text: &str, queued_ms: i64) -> String {
    let mut store = StoryStore::open(path).expect("open store");
    let story_id = store
        .create_story_from_action(
            "Ship action note",
            "/example/board",
            &StoredStorySettings::default(),
            queued_ms,
        )
        .expect("create story");
    store
        .queue_story_note(&StoryNoteRecord {
            panel: panel.to_owned(),
            story_id: story_id.clone(),
            agent: agent.to_owned(),
            state: StoryNoteState::Waiting,
            note_text: note_text.to_owned(),
            queued_ms,
            updated_ms: queued_ms,
        })
        .expect("queue note");
    story_id
}

fn wait_for_waiting_notes(handle: &StoryActionHandle, expected_len: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while handle.waiting_notes().len() != expected_len {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for persisted notes to load"
        );
        std::thread::yield_now();
    }
}

#[test]
fn story_note_waits_for_trust_folder_prompt_commits_sent_before_enter_and_never_sends_twice() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let note_text = "Fix board\nStory: Fix board\nReport progress with a [lane fix-board] line.";
    let story_id = seed_waiting_note(&path, "p1", "claude", note_text, 10_000);

    let bg = BackgroundWork::new();
    let mut recorder = StoryRecorder::new(path.clone(), bg);
    let actions = recorder.action_handle();
    actions.set_publisher_wake(Some(Arc::new(|| {})));
    wait_for_waiting_notes(&actions, 1);

    let mut home = Home::new(PanelKind::Claude, CLAUDE_TRUST_FOLDER);
    enable_bracketed_paste(&home);
    home.wait(Duration::from_secs(2));
    let mut deliverer = StoryNoteDeliverer::default();

    // Trust-folder prompt is open: note MUST wait and write zero bytes.
    deliverer.step(&actions, Some(&catalog_of(&home)), &mut home.held, home.now, 12_000);
    assert!(
        home.writes().is_empty(),
        "note must wait while trust-folder prompt is open"
    );

    // Once user trusts the folder and Claude waits with an empty field, the paste goes out.
    home.show(&CLAUDE_FIELD.replace("DRAFT", ""));
    home.wait(Duration::from_secs(2));
    deliverer.step(&actions, Some(&catalog_of(&home)), &mut home.held, home.now, 14_000);
    assert_eq!(home.writes(), paste(note_text), "paste goes out once idle and empty");

    // Before the field shows the pasted note, no Enter goes out and SQLite is still waiting.
    home.wait(SETTLE_TIME);
    deliverer.step(&actions, Some(&catalog_of(&home)), &mut home.held, home.now, 14_300);
    assert_eq!(home.writes(), paste(note_text), "Enter waits for field proof");

    // Claude folds the 3-line paste into `[Pasted text #1 +2 lines]` -> proof passes, SENT commits, Enter writes.
    home.show(&CLAUDE_FIELD.replace("DRAFT", "[Pasted text #1 +2 lines]"));
    home.wait(Duration::from_millis(100));
    deliverer.step(&actions, Some(&catalog_of(&home)), &mut home.held, home.now, 14_500);
    assert_eq!(home.writes(), paste_and_enter(note_text), "Enter follows field proof");

    // Further steps send nothing again.
    home.wait(Duration::from_secs(1));
    deliverer.step(&actions, Some(&catalog_of(&home)), &mut home.held, home.now, 15_500);
    assert_eq!(home.writes(), paste_and_enter(note_text), "note is never sent twice");

    assert!(recorder.shutdown(STORY_EXIT_FLUSH_TIMEOUT));
    let store = StoryStore::open(&path).expect("reopen");
    let row = store.load_story(&story_id).expect("load").expect("story");
    assert_eq!(row.notes[0].state, StoryNoteState::Sent);
    assert!(row.notes[0].note_text.is_empty(), "note_text clears when SENT");
    assert!(store.load_waiting_notes().expect("waiting").is_empty());
}

#[test]
fn story_note_resumes_after_home_restart_and_delivers_once() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let note_text = "Continue work\nStory: Continue work\nReport progress with a [lane cont] line.";
    let story_id = seed_waiting_note(&path, "p1", "codex", note_text, 20_000);

    // Simulated restart: a fresh StoryRecorder opens stories.sqlite and reloads waiting notes.
    let bg = BackgroundWork::new();
    let mut recorder = StoryRecorder::new(path.clone(), bg);
    let actions = recorder.action_handle();
    actions.set_publisher_wake(Some(Arc::new(|| {})));
    wait_for_waiting_notes(&actions, 1);

    let mut home = Home::new(PanelKind::Codex, &CODEX_FIELD.replace("DRAFT", ""));
    enable_bracketed_paste(&home);
    home.wait(Duration::from_secs(2));
    let mut deliverer = StoryNoteDeliverer::default();

    deliverer.step(&actions, Some(&catalog_of(&home)), &mut home.held, home.now, 25_000);
    assert_eq!(home.writes(), paste(note_text));

    home.show(&CODEX_FIELD.replace("DRAFT", &note_text.replace('\n', "\n  ")));
    home.wait(SETTLE_TIME + Duration::from_millis(50));
    deliverer.step(&actions, Some(&catalog_of(&home)), &mut home.held, home.now, 25_400);
    assert_eq!(home.writes(), paste_and_enter(note_text));

    assert!(recorder.shutdown(STORY_EXIT_FLUSH_TIMEOUT));
    let reopened = StoryStore::open(&path).expect("reopen after restart");
    assert!(reopened.load_waiting_notes().expect("waiting").is_empty());
    assert_eq!(
        reopened.load_story(&story_id).expect("load").expect("story").notes[0].state,
        StoryNoteState::Sent
    );
}

#[test]
fn story_note_marks_not_sent_and_sets_waits_on_timeout_and_unreadable_agent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let s1 = seed_waiting_note(&path, "p1", "claude", "Timed out note", 1_000);
    let s2 = seed_waiting_note(&path, "p-opencode", "opencode", "Unsupported note", 1_000);

    let bg = BackgroundWork::new();
    let mut recorder = StoryRecorder::new(path.clone(), bg);
    let actions = recorder.action_handle();
    actions.set_publisher_wake(Some(Arc::new(|| {})));
    wait_for_waiting_notes(&actions, 2);

    let mut home_claude = Home::new(PanelKind::Claude, CLAUDE_TRUST_FOLDER);
    let mut home_opencode = Home::new(PanelKind::OpenCode, "ready");
    home_opencode.panel.summary.panel_id = "p-opencode".to_owned();
    let cat = SyncNodeCatalog {
        panels: vec![home_claude.panel.clone(), home_opencode.panel.clone()],
        ..Default::default()
    };

    let mut deliverer = StoryNoteDeliverer::default();
    // Unreadable agent marks NOT_SENT immediately; Claude waits while within 3 minutes.
    deliverer.step(&actions, Some(&cat), &mut home_claude.held, home_claude.now, 5_000);
    assert!(home_claude.writes().is_empty());
    assert!(home_opencode.writes().is_empty());

    // After 3 minutes, Claude's waiting note also marks NOT_SENT with waits text.
    deliverer.step(
        &actions,
        Some(&cat),
        &mut home_claude.held,
        home_claude.now + Duration::from_secs(181),
        1_000 + NOTE_TIMEOUT_MS,
    );
    assert!(home_claude.writes().is_empty());

    assert!(recorder.shutdown(STORY_EXIT_FLUSH_TIMEOUT));
    let store = StoryStore::open(&path).expect("reopen");
    for id in [s1, s2] {
        let row = store.load_story(&id).expect("load").expect("story");
        assert_eq!(row.notes[0].state, StoryNoteState::NotSent);
        assert_eq!(row.waits.as_deref(), Some(NOTE_NOT_SENT_WAITS));
    }
}

/// Pastes one note, lets the field show it, and steps to the commit with `around` in place of it.
/// Returns the bytes that went to the panel and the note state in the store.
fn deliver_with_commit(
    note_text: &str,
    looks_after_paste: u32,
    around: impl Fn(&Home) -> Box<dyn Fn(&dyn Fn() -> NoteCommit) -> NoteCommit + Send + Sync>,
) -> (Vec<u8>, StoryNoteState, Option<String>) {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let story_id = seed_waiting_note(&path, "p1", "codex", note_text, 20_000);
    let mut recorder = StoryRecorder::new(path.clone(), BackgroundWork::new());
    let actions = recorder.action_handle();
    actions.set_publisher_wake(Some(Arc::new(|| {})));
    wait_for_waiting_notes(&actions, 1);

    let mut home = Home::new(PanelKind::Codex, &CODEX_FIELD.replace("DRAFT", ""));
    enable_bracketed_paste(&home);
    home.wait(Duration::from_secs(2));
    let actions = actions.with_commit_for_test(around(&home));
    let mut deliverer = StoryNoteDeliverer::default();
    deliverer.step(&actions, Some(&catalog_of(&home)), &mut home.held, home.now, 25_000);
    home.show(&CODEX_FIELD.replace("DRAFT", &note_text.replace('\n', "\n  ")));
    home.wait(SETTLE_TIME + Duration::from_millis(50));
    for look in 0..looks_after_paste {
        let now_ms = 25_400 + i64::from(look) * 100;
        deliverer.step(&actions, Some(&catalog_of(&home)), &mut home.held, home.now, now_ms);
        home.wait(Duration::from_millis(100));
    }
    let writes = home.writes();

    assert!(recorder.shutdown(STORY_EXIT_FLUSH_TIMEOUT));
    let store = StoryStore::open(&path).expect("reopen");
    let row = store.load_story(&story_id).expect("load").expect("story");
    (writes, row.notes[0].state, row.waits)
}

#[test]
fn story_note_is_not_sent_when_the_commit_has_no_answer_or_enter_does_not_go_out() {
    let note_text = "Continue work\nStory: Continue work";
    // The store has the note as sent, but the answer did not come in time.
    let (writes, state, waits) = deliver_with_commit(note_text, 2, |_| {
        Box::new(|commit| {
            assert_eq!(commit(), NoteCommit::Committed);
            NoteCommit::Failed
        })
    });
    assert_eq!(writes, paste(note_text), "no Enter without an answer");
    assert_eq!(state, StoryNoteState::NotSent);
    assert_eq!(waits.as_deref(), Some(NOTE_NOT_SENT_WAITS));

    // A key of the person comes between the commit and Enter.
    let (writes, state, waits) = deliver_with_commit(note_text, 2, |home| {
        let terminal = home.terminal.sync_handle();
        Box::new(move |commit| {
            let answer = commit();
            assert!(terminal.write_input(b"x"));
            answer
        })
    });
    // The panel records only what the home writes, so the key of the person is not in `writes`.
    assert_eq!(writes, paste(note_text), "no Enter after a key");
    assert_eq!(state, StoryNoteState::NotSent);
    assert_eq!(waits.as_deref(), Some(NOTE_NOT_SENT_WAITS));
}

#[test]
fn story_note_asks_again_when_the_stories_worker_is_busy() {
    let note_text = "Continue work\nStory: Continue work";
    let (writes, state, waits) = deliver_with_commit(note_text, 4, |_| {
        let busy = std::sync::atomic::AtomicBool::new(true);
        Box::new(move |commit| {
            if busy.swap(false, std::sync::atomic::Ordering::AcqRel) {
                NoteCommit::Busy
            } else {
                commit()
            }
        })
    });
    assert_eq!(writes, paste_and_enter(note_text), "one paste and one Enter");
    assert_eq!(state, StoryNoteState::Sent);
    assert_eq!(waits, None);
}
