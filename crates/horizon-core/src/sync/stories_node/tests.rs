use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    MAX_STORY_AGENTS, MAX_STORY_DETAIL_CHARS, MAX_STORY_HELPER_NAME_CHARS, MAX_STORY_HELPERS,
    MAX_STORY_LIST_REPLY_BYTES, MAX_STORY_LOOSE_AGENTS, MAX_STORY_PIECES, MAX_STORY_PULL_REQUESTS, MAX_STORY_ROWS,
    MAX_STORY_SENTENCE_CHARS, MAX_STORY_STEP_CHARS, MAX_STORY_STEPS, MAX_STORY_TITLE_CHARS, MAX_STORY_WORDS_CHARS,
    PanelKind, PullRequestChecks, PullRequestMerge, PullRequestReview, PullRequestRow, PullRequestState, StoryAgent,
    StoryHelper, StoryHelperState, StoryListRequest, StoryListStatus, StoryLooseAgent, StoryPiece, StoryPieceKind,
    StoryPullRequest, StoryPullRequestMatch, StoryRow, StoryState, StoryStep, StoryStepMark, StoryTokens,
    story_list_reply_encoded_len,
};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

use super::StoriesNodeService;
use crate::stories::{StoryFeed, StoryFeedState, StorySnapshot};

fn request(known_revision: u64) -> StoryListRequest {
    StoryListRequest {
        node_id: "node-home".to_owned(),
        request_id: 7,
        known_revision,
    }
}

fn sample_row(id: &str, title: &str, state: StoryState, updated_ms: u64, is_live: bool) -> StoryRow {
    StoryRow {
        id: id.to_owned(),
        title: title.to_owned(),
        words: "Ask words".to_owned(),
        newest_words: "Newest words".to_owned(),
        words_cut: false,
        state: state as i32,
        next: String::new(),
        waits: String::new(),
        created_ms: updated_ms.saturating_sub(100),
        updated_ms,
        finished_ms: if state == StoryState::Done { updated_ms } else { 0 },
        steps: Vec::new(),
        pieces: Vec::new(),
        prs: Vec::new(),
        agents: vec![StoryAgent {
            panel_id: if is_live { format!("panel-{id}") } else { String::new() },
            agent: PanelKind::Claude as i32,
            model: String::new(),
            effort: String::new(),
            is_live,
            started_ms: updated_ms.saturating_sub(100),
            ended_ms: if is_live { 0 } else { updated_ms },
            context_tokens: 0,
            tokens: Some(StoryTokens {
                known: false,
                ..StoryTokens::default()
            }),
            helpers: Vec::new(),
            note: 0,
        }],
        tokens: Some(StoryTokens {
            known: false,
            ..StoryTokens::default()
        }),
        settings: None,
        place: "board".to_owned(),
    }
}

fn max_size_pieces(idx: usize, title: &str, sentence: &str, updated_ms: u64) -> Vec<StoryPiece> {
    (0..MAX_STORY_PIECES)
        .map(|p| StoryPiece {
            id: format!("p-{idx}-{p}"),
            title: title.to_owned(),
            sentence: sentence.to_owned(),
            kind: StoryPieceKind::Unspecified as i32,
            finished_ms: updated_ms,
            pr_keys: vec![format!("example/board#{}", p + 1)],
            tokens: Some(StoryTokens {
                known: true,
                input: 1_000,
                cache_write: 200,
                cache_read: 5_000,
                output: 300,
                complete: true,
            }),
            film: None,
            number: None,
            try_address: String::new(),
        })
        .collect()
}

fn max_size_prs(idx: usize, title: &str, updated_ms: u64) -> Vec<StoryPullRequest> {
    (0..MAX_STORY_PULL_REQUESTS)
        .map(|p| StoryPullRequest {
            row: Some(PullRequestRow {
                repository: "example/board".to_owned(),
                number: u64::try_from(p + 1).unwrap_or(1),
                title: title.to_owned(),
                head_branch: "feat/largest-story-branch-name".to_owned(),
                state: PullRequestState::Merged as i32,
                checks: PullRequestChecks::None as i32,
                review: PullRequestReview::None as i32,
                updated_ms,
                finished_ms: updated_ms,
                summary: String::new(),
                has_picture: false,
                merge: PullRequestMerge::None as i32,
            }),
            piece_id: format!("p-{idx}-{p}"),
            match_kind: StoryPullRequestMatch::Opened as i32,
        })
        .collect()
}

fn max_size_agents(idx: usize, is_live: bool, updated_ms: u64) -> Vec<StoryAgent> {
    let helper_name = "H".repeat(MAX_STORY_HELPER_NAME_CHARS);
    let helpers: Vec<StoryHelper> = (0..MAX_STORY_HELPERS)
        .map(|_| StoryHelper {
            name: helper_name.clone(),
            model: "claude-haiku-4-5".to_owned(),
            state: StoryHelperState::Running as i32,
            last_activity_ms: updated_ms,
            tokens: Some(StoryTokens {
                known: true,
                input: 100,
                cache_write: 20,
                cache_read: 500,
                output: 50,
                complete: true,
            }),
        })
        .collect();
    (0..MAX_STORY_AGENTS)
        .map(|a| StoryAgent {
            panel_id: if is_live && a == 0 {
                format!("panel-{idx}")
            } else {
                String::new()
            },
            agent: PanelKind::Claude as i32,
            model: "claude-sonnet-4-6".to_owned(),
            effort: "high".to_owned(),
            is_live: is_live && a == 0,
            started_ms: updated_ms.saturating_sub(1_000),
            ended_ms: if is_live && a == 0 { 0 } else { updated_ms },
            context_tokens: 150_000,
            tokens: Some(StoryTokens {
                known: true,
                input: 10_000,
                cache_write: 2_000,
                cache_read: 50_000,
                output: 4_000,
                complete: true,
            }),
            helpers: if a == 0 { helpers.clone() } else { Vec::new() },
            note: 0,
        })
        .collect()
}

fn max_size_row(idx: usize) -> StoryRow {
    let title = "T".repeat(MAX_STORY_TITLE_CHARS);
    let words = "W".repeat(MAX_STORY_WORDS_CHARS);
    let detail = "D".repeat(MAX_STORY_DETAIL_CHARS);
    let step_text = "S".repeat(MAX_STORY_STEP_CHARS);
    let sentence = "P".repeat(MAX_STORY_SENTENCE_CHARS);
    let is_live = idx < 4;
    let updated_ms = 1_700_000_000_000 + u64::try_from(idx).unwrap_or(0) * 1_000;
    let steps = (0..MAX_STORY_STEPS)
        .map(|_| StoryStep {
            text: step_text.clone(),
            mark: StoryStepMark::Done as i32,
            waits: detail.clone(),
        })
        .collect();

    StoryRow {
        id: format!("{idx:032x}"),
        pieces: max_size_pieces(idx, &title, &sentence, updated_ms),
        prs: max_size_prs(idx, &title, updated_ms),
        agents: max_size_agents(idx, is_live, updated_ms),
        title,
        words: words.clone(),
        newest_words: words,
        words_cut: true,
        state: if is_live {
            StoryState::Working as i32
        } else {
            StoryState::Done as i32
        },
        next: detail.clone(),
        waits: detail,
        created_ms: updated_ms.saturating_sub(5_000),
        updated_ms,
        finished_ms: if is_live { 0 } else { updated_ms },
        steps,
        tokens: Some(StoryTokens {
            known: true,
            input: 10_000,
            cache_write: 2_000,
            cache_read: 50_000,
            output: 4_000,
            complete: true,
        }),
        settings: None,
        place: "board".to_owned(),
    }
}

fn capture_tracing<F: FnOnce()>(f: F) -> Vec<BTreeMap<String, String>> {
    struct Recorder(BTreeMap<String, String>);
    impl Visit for Recorder {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.insert(field.name().to_owned(), format!("{value:?}"));
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.insert(field.name().to_owned(), value.to_owned());
        }
    }

    struct Capture(Arc<Mutex<Vec<BTreeMap<String, String>>>>);
    impl Subscriber for Capture {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            let mut rec = Recorder(BTreeMap::new());
            event.record(&mut rec);
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(rec.0);
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    let events = Arc::new(Mutex::new(Vec::new()));
    tracing::subscriber::with_default(Capture(Arc::clone(&events)), f);
    let guard = events.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.clone()
}

#[test]
fn sync_stories_node_handles_none_loading_off_ready_and_unchanged() {
    let absent = StoriesNodeService::new(None);
    let reply = absent.handle(request(0), 5_000);
    assert_eq!(reply.status(), StoryListStatus::Unavailable);
    assert!(reply.rows.is_empty());

    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    let loading_feed = StoryFeed::with_state_and_wake(
        StoryFeedState::Loading,
        Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::AcqRel);
        }),
    );
    let loading = StoriesNodeService::new(Some(loading_feed));
    let reply = loading.handle(request(0), 5_000);
    assert_eq!(reply.status(), StoryListStatus::Loading);
    assert_eq!(wakes.load(Ordering::Acquire), 1, "Loading must wake the worker");

    let off = StoriesNodeService::new(Some(StoryFeed::with_state(StoryFeedState::Off)));
    let reply = off.handle(request(0), 5_000);
    assert_eq!(reply.status(), StoryListStatus::Unavailable);

    let snap = Arc::new(StorySnapshot {
        revision: 99,
        rows: vec![sample_row("story-1", "Story one", StoryState::Working, 4_000, true)],
        loose: vec![StoryLooseAgent {
            panel_id: "loose-1".to_owned(),
            name: "Shell agent".to_owned(),
            agent: PanelKind::Codex as i32,
            updated_ms: 4_500,
        }],
        film_sources: std::collections::HashMap::new(),
        film_fallbacks: std::collections::HashMap::new(),
        story_prs: std::collections::HashMap::new(),
    });
    let ready = StoriesNodeService::new(Some(StoryFeed::with_state(StoryFeedState::Ready(snap))));

    let full = ready.handle(request(0), 12_345);
    assert_eq!(full.status(), StoryListStatus::Ok);
    assert!(!full.unchanged);
    assert_eq!(full.revision, 99);
    assert_eq!(full.home_now_ms, 12_345);
    assert_eq!(full.rows.len(), 1);
    assert_eq!(full.loose.len(), 1);

    let same = ready.handle(request(99), 67_890);
    assert_eq!(same.status(), StoryListStatus::Ok);
    assert!(same.unchanged);
    assert_eq!(same.revision, 99);
    assert_eq!(same.home_now_ms, 67_890);
    assert!(same.rows.is_empty());
    assert!(same.loose.is_empty());
}

#[test]
fn sync_stories_node_fits_200_largest_stories_within_50ms_budget() {
    let rows: Vec<StoryRow> = (0..MAX_STORY_ROWS).map(max_size_row).collect();
    let loose: Vec<StoryLooseAgent> = (0..MAX_STORY_LOOSE_AGENTS)
        .map(|i| StoryLooseAgent {
            panel_id: format!("loose-{i}"),
            name: format!("Loose agent {i}"),
            agent: PanelKind::Codex as i32,
            updated_ms: 1_700_000_000_000 + u64::try_from(i).unwrap_or(0),
        })
        .collect();
    let snap = Arc::new(StorySnapshot {
        revision: 42,
        rows,
        loose,
        film_sources: std::collections::HashMap::new(),
        film_fallbacks: std::collections::HashMap::new(),
        story_prs: std::collections::HashMap::new(),
    });
    let service = StoriesNodeService::new(Some(StoryFeed::with_state(StoryFeedState::Ready(snap))));

    let started = Instant::now();
    let reply = service.handle(request(0), 1_700_000_500_000);
    let elapsed = started.elapsed();

    assert_eq!(reply.status(), StoryListStatus::Ok);
    assert!(reply.truncated);
    assert!(story_list_reply_encoded_len(&reply) <= MAX_STORY_LIST_REPLY_BYTES);
    assert!(
        reply.rows.iter().filter(|r| r.agents.iter().any(|a| a.is_live)).count() == 4,
        "all live rows must remain after fitting"
    );
    eprintln!(
        "sync_stories_node_fits_200_largest_stories_within_50ms_budget: elapsed_ms={:.2} rows_kept={} bytes={}",
        elapsed.as_secs_f64() * 1_000.0,
        reply.rows.len(),
        story_list_reply_encoded_len(&reply)
    );
    assert!(
        elapsed < Duration::from_millis(50),
        "fitting 200 largest stories took {elapsed:?} (budget < 50ms)"
    );
}

#[test]
fn sync_stories_node_logs_only_operation_status_counts_and_size() {
    let mut row = sample_row("story-secret", "CANARY_TITLE_SECRET", StoryState::Working, 4_000, true);
    row.words = "CANARY_WORDS_SECRET".to_owned();
    row.place = "CANARY_FOLDER_SECRET".to_owned();
    let snap = Arc::new(StorySnapshot {
        revision: 7,
        rows: vec![row],
        loose: vec![StoryLooseAgent {
            panel_id: "CANARY_PANEL_ID".to_owned(),
            name: "CANARY_PANEL_NAME".to_owned(),
            agent: PanelKind::Claude as i32,
            updated_ms: 4_000,
        }],
        film_sources: std::collections::HashMap::new(),
        film_fallbacks: std::collections::HashMap::new(),
        story_prs: std::collections::HashMap::new(),
    });
    let service = StoriesNodeService::new(Some(StoryFeed::with_state(StoryFeedState::Ready(snap))));

    let events = capture_tracing(|| {
        let _ = service.handle(request(0), 10_000);
        let _ = service.handle(request(7), 10_001);
    });
    assert_eq!(events.len(), 2);
    for event in &events {
        assert_eq!(event.get("op").map(String::as_str), Some("story_list"));
        assert!(event.contains_key("status"));
        assert!(event.contains_key("rows"));
        assert!(event.contains_key("loose"));
        assert!(event.contains_key("bytes"));
        for value in event.values() {
            for canary in [
                "CANARY_TITLE_SECRET",
                "CANARY_WORDS_SECRET",
                "CANARY_FOLDER_SECRET",
                "CANARY_PANEL_ID",
                "CANARY_PANEL_NAME",
            ] {
                assert!(!value.contains(canary), "secret {canary} leaked into log: {event:?}");
            }
        }
    }
}

#[test]
fn sync_stories_node_drops_folder_grants_when_connection_ends() {
    use horizon_sync_protocol::{FolderEntry, FolderListOutcome, FolderListReply};

    let mut svc = StoriesNodeService::new(None);
    let reply = FolderListReply {
        node_id: "node-home".into(),
        request_id: 11,
        outcome: FolderListOutcome::Ok as i32,
        path: "/example/work".into(),
        parent: "/example".into(),
        entries: vec![FolderEntry {
            name: "board".into(),
            is_git_repo: true,
        }],
        truncated: false,
        recent: Vec::new(),
        home: "/example".into(),
    };

    // Unknown connection (`None`) records no grants.
    svc.record_folder_list_request(11, None);
    svc.record_folder_list_reply(&reply, |_| true);
    assert!(!svc.has_folder_grants_for(0));

    // Active connection 42 gets its raw grants without filesystem access.
    svc.record_folder_list_request(11, Some(42));
    svc.record_folder_list_reply(&reply, |cid| cid == 42);
    assert!(svc.has_folder_grants_for(42));

    // When connection 42 ends, a subsequent reply prunes its grants.
    let reply2 = FolderListReply {
        request_id: 12,
        ..reply
    };
    svc.record_folder_list_request(12, Some(99));
    svc.record_folder_list_reply(&reply2, |cid| cid == 99);
    assert!(!svc.has_folder_grants_for(42));
    assert!(svc.has_folder_grants_for(99));
}
