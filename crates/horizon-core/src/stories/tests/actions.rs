use std::fs;
use std::os::unix::fs::symlink;

use horizon_sync_protocol::{
    AgentModelCatalog, AgentModelOption, FolderEntry, FolderListOutcome, FolderListReply, PanelKind as SyncPanelKind,
    StoryActionStatus, StoryAgentNote, StorySettings as ProtoStorySettings,
};

use crate::PanelKind;
use crate::agent_work::sync_why::AgentLaneState;

use super::super::{
    ACTION_RESULT_TTL_MS, ActionDispatch, ActionResultMemory, FAST_SPEED_KINDS, FolderGrantTracker, MAX_ACTION_RESULTS,
    MAX_NOTE_CHARS, MAX_NOTE_META_LINES, NOTE_NOT_SENT_WAITS, NoteBeforeYou, NoteInput, NotePieceTarget,
    START_RATE_HOUR_MAX, START_RATE_MINUTE_MAX, StartRateLimiter, StoredStorySettings, StoryActionCachedResult,
    StoryAgentPreset, StoryNoteRecord, StoryNoteState, StoryState, StoryStore, build_story_note,
    build_story_snapshot_content, resolve_allowed_folder, validate_and_resolve_settings, validate_settings_update,
};
use super::{make_facts, make_lane, make_why};

fn sample_presets() -> Vec<StoryAgentPreset> {
    vec![
        StoryAgentPreset {
            kind: PanelKind::Claude,
            name: "Claude Code".into(),
            command: None,
            args: vec![
                "--permission-mode".into(),
                "auto".into(),
                "--model".into(),
                "sonnet".into(),
            ],
        },
        StoryAgentPreset {
            kind: PanelKind::Codex,
            name: "Codex".into(),
            command: None,
            args: vec!["--no-alt-screen".into()],
        },
    ]
}

fn sample_catalog(kind: SyncPanelKind) -> Option<AgentModelCatalog> {
    match kind {
        SyncPanelKind::Claude => Some(AgentModelCatalog {
            node_id: String::new(),
            kind: kind as i32,
            models: vec![
                AgentModelOption {
                    id: "opus".into(),
                    label: "Opus".into(),
                    efforts: vec!["low".into(), "high".into(), "max".into()],
                    ..Default::default()
                },
                AgentModelOption {
                    id: "haiku".into(),
                    label: "Haiku".into(),
                    efforts: vec!["low".into()],
                    ..Default::default()
                },
            ],
            fetched_at_ms: 1,
        }),
        SyncPanelKind::Codex => Some(AgentModelCatalog {
            node_id: String::new(),
            kind: kind as i32,
            models: vec![AgentModelOption {
                id: "gpt-6.2-sol".into(),
                label: "Sol".into(),
                efforts: vec!["medium".into(), "ultra".into()],
                ..Default::default()
            }],
            fetched_at_ms: 1,
        }),
        _ => None,
    }
}

#[test]
fn settings_validation_checks_presets_catalog_effort_speed_and_replaces_preset_model() {
    let presets = sample_presets();
    assert!(FAST_SPEED_KINDS.is_empty());

    // Valid Claude choice replaces preset `--model sonnet` and preserves `--permission-mode auto`.
    let req = ProtoStorySettings {
        agent: SyncPanelKind::Claude as i32,
        model: "opus".into(),
        effort: "high".into(),
        speed: "NORMAL".into(),
        may_merge: true,
        runpod_usd: 50,
        may_install_phone: false,
        may_restart_home: true,
    };
    let resolved = validate_and_resolve_settings(Some(&req), None, &presets, sample_catalog).expect("valid");
    assert_eq!(
        resolved.launch_args,
        vec!["--permission-mode", "auto", "--model", "opus", "--effort", "high"]
    );
    assert_eq!(resolved.stored.speed, "normal");

    // Agent kind missing from presets -> AGENT_MISSING.
    let missing_agent = ProtoStorySettings {
        agent: SyncPanelKind::Agy as i32,
        ..Default::default()
    };
    assert_eq!(
        validate_and_resolve_settings(Some(&missing_agent), None, &presets, sample_catalog),
        Err(StoryActionStatus::AgentMissing)
    );

    // Model not in catalog -> INVALID.
    let unknown_model = ProtoStorySettings {
        agent: SyncPanelKind::Claude as i32,
        model: "not-in-catalog".into(),
        ..Default::default()
    };
    assert_eq!(
        validate_and_resolve_settings(Some(&unknown_model), None, &presets, sample_catalog),
        Err(StoryActionStatus::Invalid)
    );

    // Effort belonging to another model (Codex's `ultra` on Claude's `haiku`, or `max` on `haiku`) -> INVALID.
    let wrong_effort = ProtoStorySettings {
        agent: SyncPanelKind::Claude as i32,
        model: "haiku".into(),
        effort: "max".into(),
        ..Default::default()
    };
    assert_eq!(
        validate_and_resolve_settings(Some(&wrong_effort), None, &presets, sample_catalog),
        Err(StoryActionStatus::Invalid)
    );
    let other_agent_effort = ProtoStorySettings {
        agent: SyncPanelKind::Claude as i32,
        model: "opus".into(),
        effort: "ultra".into(),
        ..Default::default()
    };
    assert_eq!(
        validate_and_resolve_settings(Some(&other_agent_effort), None, &presets, sample_catalog),
        Err(StoryActionStatus::Invalid)
    );

    // FAST speed -> INVALID.
    let fast = ProtoStorySettings {
        agent: SyncPanelKind::Claude as i32,
        speed: "FAST".into(),
        ..Default::default()
    };
    assert_eq!(
        validate_and_resolve_settings(Some(&fast), None, &presets, sample_catalog),
        Err(StoryActionStatus::Invalid)
    );

    // Settings update with unspecified agent and empty model/effort is allowed for switches.
    let switches_only = ProtoStorySettings {
        agent: SyncPanelKind::Unspecified as i32,
        may_merge: true,
        runpod_usd: 100,
        ..Default::default()
    };
    let stored = validate_settings_update(&switches_only, &presets, sample_catalog).expect("switches only");
    assert!(stored.may_merge);
    assert_eq!(stored.runpod_usd, 100);
}

#[test]
fn folder_allowlist_checks_canonical_paths_and_rejects_outside_or_escaping_symlinks() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let active = tmp.path().join("active-repo");
    let listed_root = tmp.path().join("listed-root");
    let listed_child = listed_root.join("child-repo");
    let outside = tmp.path().join("outside-secret");
    fs::create_dir_all(&active).expect("active");
    fs::create_dir_all(&listed_child).expect("listed_child");
    fs::create_dir_all(&outside).expect("outside");

    let escape_link = listed_root.join("escape");
    symlink(&outside, &escape_link).expect("symlink");
    let inside_link = listed_root.join("shortcut");
    symlink(&listed_child, &inside_link).expect("inside symlink");
    let unlisted_link = listed_root.join("unlisted-shortcut");
    symlink(&listed_child, &unlisted_link).expect("unlisted symlink");
    let missing_dir = listed_root.join("does-not-exist");

    let mut grants = FolderGrantTracker::default();
    // record_reply keeps raw paths without touching the filesystem (even a non-existent entry is recorded raw).
    grants.record_reply(
        7,
        &FolderListReply {
            node_id: "home-1".into(),
            request_id: 1,
            outcome: FolderListOutcome::Ok as i32,
            path: listed_root.to_string_lossy().into_owned(),
            parent: String::new(),
            entries: vec![
                FolderEntry {
                    name: "child-repo".into(),
                    is_git_repo: true,
                },
                FolderEntry {
                    name: "shortcut".into(),
                    is_git_repo: true,
                },
                FolderEntry {
                    name: "does-not-exist".into(),
                    is_git_repo: false,
                },
            ],
            truncated: false,
            recent: Vec::new(),
            home: listed_root.to_string_lossy().into_owned(),
        },
    );
    assert!(grants.matching_grant(7, &missing_dir).is_some());

    let granted_7 = grants.granted_for(7);
    let granted_other = grants.granted_for(8);
    let active_list = vec![active.clone()];

    // Active panel/workspace folder passes.
    assert_eq!(
        resolve_allowed_folder(&active.to_string_lossy(), None, &active_list, &granted_7),
        Ok(fs::canonicalize(&active).expect("canon"))
    );

    // Folder granted via folder-list-v1 passes for conn 7, fails for conn 8.
    assert_eq!(
        resolve_allowed_folder(&listed_child.to_string_lossy(), None, &active_list, &granted_7),
        Ok(fs::canonicalize(&listed_child).expect("canon"))
    );
    assert_eq!(
        resolve_allowed_folder(&listed_child.to_string_lossy(), None, &active_list, &granted_other),
        Err(StoryActionStatus::BadFolder)
    );

    // Granted symlink staying inside resolves to its canonical target and passes.
    assert_eq!(
        resolve_allowed_folder(&inside_link.to_string_lossy(), None, &active_list, &granted_7),
        Ok(fs::canonicalize(&listed_child).expect("canon"))
    );

    // A path that no grant names (even a symlink to a granted folder) returns BAD_FOLDER.
    assert_eq!(
        resolve_allowed_folder(&unlisted_link.to_string_lossy(), None, &active_list, &granted_7),
        Err(StoryActionStatus::BadFolder)
    );

    // Non-existent raw grant still fails canonicalization with BAD_FOLDER on the worker thread.
    assert_eq!(
        resolve_allowed_folder(&missing_dir.to_string_lossy(), None, &active_list, &granted_7),
        Err(StoryActionStatus::BadFolder)
    );

    // Folder outside -> BAD_FOLDER.
    assert_eq!(
        resolve_allowed_folder(&outside.to_string_lossy(), None, &active_list, &granted_7),
        Err(StoryActionStatus::BadFolder)
    );

    // Symlink inside granted root that escapes to outside -> BAD_FOLDER.
    assert_eq!(
        resolve_allowed_folder(&escape_link.to_string_lossy(), None, &active_list, &granted_7),
        Err(StoryActionStatus::BadFolder)
    );

    // Grants go away when the connection ends.
    assert!(grants.has_connection(7));
    grants.retain_connections(|cid| cid != 7);
    assert!(!grants.has_connection(7));
    assert!(grants.granted_for(7).is_empty());
}

#[test]
fn note_builder_table_enforces_lines_chars_switches_and_sanitization() {
    let all_off = StoredStorySettings::default();
    let mixed = StoredStorySettings {
        may_merge: true,
        runpod_usd: 25,
        may_install_phone: false,
        may_restart_home: true,
        ..StoredStorySettings::default()
    };
    let all_on = StoredStorySettings {
        may_merge: true,
        runpod_usd: 10,
        may_install_phone: true,
        may_restart_home: true,
        ..StoredStorySettings::default()
    };

    // Case 1: start with all switches off, leading `-`, ANSI escape, and bracketed-paste end.
    let note1 = build_story_note(&NoteInput {
        words: "- build checkout\x1b[31m\x1b[201~ safely",
        story_title: "Checkout\nInjected line",
        slug: "checkout-fix",
        hand_over_piece: None,
        last_finished_piece: None,
        open_steps: &[],
        settings: &all_off,
    });
    assert!(note1.starts_with("- build checkout safely\n"));
    assert!(!note1.contains('\x1b'));
    assert!(note1.contains("\nStory: Checkout Injected line\n"));
    assert!(!note1.contains("You may do this without a question:"));
    assert!(
        note1.contains("Ask first for: merge pull requests, rent RunPod, install on an away device, restart the home")
    );
    assert!(note1.ends_with("Report progress with a [lane checkout-fix] line."));
    // 1 line of words + at most MAX_NOTE_META_LINES metadata lines.
    assert!(note1.lines().count() <= 1 + MAX_NOTE_META_LINES);

    // Case 2: full hand-over with multi-line user words (never cut by a line limit) + all 7 metadata lines.
    let steps = vec!["Wire home".to_owned(), "Run checks".to_owned()];
    let note2 = build_story_note(&NoteInput {
        words: "Finish step 2\nLine 2\nLine 3",
        story_title: "Stories actions",
        slug: "stories-actions",
        hand_over_piece: Some(NotePieceTarget {
            number: 2,
            name: "Store and pure rules",
        }),
        last_finished_piece: Some(NoteBeforeYou {
            sentence: "Added protocol messages",
            pr_key: Some("example/board#101"),
        }),
        open_steps: &steps,
        settings: &mixed,
    });
    let lines2: Vec<&str> = note2.lines().collect();
    assert_eq!(lines2.len(), 3 + MAX_NOTE_META_LINES);
    assert_eq!(lines2[0], "Finish step 2");
    assert_eq!(lines2[1], "Line 2");
    assert_eq!(lines2[2], "Line 3");
    assert_eq!(lines2[3], "Story: Stories actions");
    assert_eq!(lines2[4], "Piece: 2 Store and pure rules");
    assert_eq!(lines2[5], "Before you: Added protocol messages (example/board#101)");
    assert_eq!(lines2[6], "Next: Wire home; Run checks");
    assert_eq!(
        lines2[7],
        "You may do this without a question: merge pull requests, rent RunPod up to $25, restart the home"
    );
    assert_eq!(lines2[8], "Ask first for: install on an away device");
    assert_eq!(lines2[9], "Report progress with a [lane stories-actions] line.");

    // Case 3: all switches on omits Ask first for, and >2,000-char words cut cleanly at char bound.
    let huge_words = "x".repeat(5_000);
    let note3 = build_story_note(&NoteInput {
        words: &huge_words,
        story_title: "Long",
        slug: "long-story",
        hand_over_piece: None,
        last_finished_piece: None,
        open_steps: &[],
        settings: &all_on,
    });
    assert!(!note3.contains("Ask first for:"));
    assert!(note3.chars().count() <= MAX_NOTE_CHARS);
    let first_line = note3.lines().next().expect("line 1");
    assert!(first_line.ends_with(" ..."));
    assert!(first_line.chars().count() <= horizon_sync_protocol::MAX_STORY_WORDS_CHARS);
}

#[test]
fn note_builder_never_cuts_user_words_by_line_limit() {
    let mixed = StoredStorySettings {
        may_merge: true,
        runpod_usd: 25,
        may_install_phone: false,
        may_restart_home: true,
        ..StoredStorySettings::default()
    };
    let steps = vec!["Wire home".to_owned(), "Run checks".to_owned()];
    let twelve_lines: String = (1..=12)
        .map(|i| format!("User line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let note_multi = build_story_note(&NoteInput {
        words: &twelve_lines,
        story_title: "Stories actions",
        slug: "stories-actions",
        hand_over_piece: Some(NotePieceTarget {
            number: 3,
            name: "Multi-line check",
        }),
        last_finished_piece: Some(NoteBeforeYou {
            sentence: "Done",
            pr_key: None,
        }),
        open_steps: &steps,
        settings: &mixed,
    });
    let multi_lines: Vec<&str> = note_multi.lines().collect();
    assert_eq!(multi_lines.len(), 12 + MAX_NOTE_META_LINES);
    assert_eq!(multi_lines[0], "User line 1");
    assert_eq!(multi_lines[11], "User line 12");
    assert_eq!(multi_lines[12], "Story: Stories actions");
}

#[test]
fn action_result_memory_dedups_repeats_concurrent_requests_and_enforces_rate_limits() {
    let mut mem: ActionResultMemory<u64> = ActionResultMemory::default();
    let id = [0xab_u8; 16];
    let now = 1_000_000_i64;

    // Two equal requests at the same time run once and both waiters receive the finished result.
    assert_eq!(mem.begin_or_attach(id, 1, now), ActionDispatch::Start);
    assert_eq!(mem.begin_or_attach(id, 2, now + 10), ActionDispatch::JoinedInFlight);
    let cached = StoryActionCachedResult {
        action_id: id,
        status: StoryActionStatus::Ok,
        story_id: "s-1".into(),
        panel_id: "p-1".into(),
        created_ms: now + 20,
    };
    let waiters = mem.finish(id, cached.clone(), true, now + 20);
    assert_eq!(waiters, vec![1, 2]);

    // Repeat after lost answer returns the exact same cached result.
    assert_eq!(
        mem.begin_or_attach(id, 3, now + 1_000),
        ActionDispatch::Cached(cached.clone())
    );

    // After 1 day the entry expires.
    assert_eq!(
        mem.begin_or_attach(id, 4, now + 20 + ACTION_RESULT_TTL_MS),
        ActionDispatch::Start
    );
    let _ = mem.finish(id, cached, false, now + 20 + ACTION_RESULT_TTL_MS);

    // Cap at 256 entries.
    let cap_plus = i64::try_from(MAX_ACTION_RESULTS + 5).expect("cap");
    for idx in 0..=cap_plus {
        let mut key = [0_u8; 16];
        key[..8].copy_from_slice(&idx.to_be_bytes());
        assert_eq!(
            mem.begin_or_attach(key, u64::try_from(idx).expect("u64"), now + idx),
            ActionDispatch::Start
        );
        let _ = mem.finish(
            key,
            StoryActionCachedResult {
                action_id: key,
                status: StoryActionStatus::Ok,
                story_id: format!("s-{idx}"),
                panel_id: String::new(),
                created_ms: now + idx,
            },
            true,
            now + idx,
        );
    }
    assert_eq!(mem.cached_len(), MAX_ACTION_RESULTS);

    // Per-device rate limit: 6/minute and 30/hour.
    let mut limiter = StartRateLimiter::default();
    let base = 10_000_000_i64;
    for i in 0..i64::try_from(START_RATE_MINUTE_MAX).expect("min max") {
        assert!(limiter.check_and_record("dev-1", base + i * 1_000));
    }
    assert!(!limiter.check_and_record("dev-1", base + 10_000));
    // Another device has its own bucket.
    assert!(limiter.check_and_record("dev-2", base + 10_000));

    // Spread 30 starts across 5 minutes (6 per minute) -> 31st within the hour fails.
    let mut hourly = StartRateLimiter::default();
    for bucket in 0..5_i64 {
        for slot in 0..6_i64 {
            assert!(hourly.check_and_record("dev-h", base + bucket * 65_000 + slot * 1_000));
        }
    }
    assert_eq!(START_RATE_HOUR_MAX, 30);
    assert!(!hourly.check_and_record("dev-h", base + 6 * 65_000));
    // After 1 hour passes from the earliest start, it succeeds again.
    assert!(hourly.check_and_record("dev-h", base + 3_600_000));
}

#[test]
fn store_actions_persist_settings_notes_once_waits_results_and_rule_8_identity() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    let settings = StoredStorySettings {
        agent: "claude".into(),
        model: "opus".into(),
        effort: "high".into(),
        speed: "normal".into(),
        may_merge: true,
        runpod_usd: 40,
        may_install_phone: false,
        may_restart_home: true,
    };
    let story_id = store
        .create_story_from_action("Start work", "/example/board", &settings, 1_000)
        .expect("create");
    store
        .queue_story_note(&StoryNoteRecord {
            panel: "panel-start".into(),
            story_id: story_id.clone(),
            agent: "claude".into(),
            state: StoryNoteState::Waiting,
            note_text: "Start work\nStory: Start work".into(),
            queued_ms: 1_000,
            updated_ms: 1_000,
        })
        .expect("queue note");

    // Snapshot includes stored settings and waiting note before session_id exists.
    let stories = store.recent(10).expect("recent");
    let (rows, _) = build_story_snapshot_content(&stories, &[], &[]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].settings.as_ref().map(|s| s.model.as_str()), Some("opus"));
    assert_eq!(rows[0].agents.len(), 1);
    assert_eq!(rows[0].agents[0].note, StoryAgentNote::Waiting as i32);

    // Waiting note survives a store reopen (restart of the home).
    let action_res = StoryActionCachedResult {
        action_id: [0x55_u8; 16],
        status: StoryActionStatus::Ok,
        story_id: story_id.clone(),
        panel_id: "panel-start".into(),
        created_ms: 1_000,
    };
    store.record_action_result(&action_res, 1_000).expect("record result");
    drop(store);

    let mut reopened = StoryStore::open(&path).expect("reopen");
    let waiting = reopened.load_waiting_notes().expect("waiting");
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].note_text, "Start work\nStory: Start work");
    let cached = reopened.load_action_results(2_000).expect("cached");
    assert_eq!(cached, vec![action_res]);

    // Marking note SENT transitions once and clears note_text so it never sends twice.
    assert!(reopened.mark_note_sent("panel-start", 2_000).expect("mark sent"));
    assert!(!reopened.mark_note_sent("panel-start", 2_100).expect("second mark sent"));
    assert!(reopened.load_waiting_notes().expect("waiting empty").is_empty());

    // make_from_panel creates a story for a loose panel and refuses an already-claimed panel.
    let loose_id = reopened
        .create_story_from_panel(&crate::stories::store::PanelStorySeed {
            panel: "panel-loose",
            title: "Loose Agent",
            words: "Inspect flaky test",
            agent: "claude",
            session_id: "sess-loose",
            folder: "/example/board",
            now_ms: 6_000,
        })
        .expect("make_from_panel")
        .expect("created");
    let loose_story = reopened.load_story(&loose_id).expect("load").expect("story");
    assert_eq!(loose_story.title, "Loose Agent");
    assert_eq!(loose_story.words, "Inspect flaky test");
    assert!(
        reopened
            .create_story_from_panel(&crate::stories::store::PanelStorySeed {
                panel: "panel-loose",
                title: "Loose Agent",
                words: "Again",
                agent: "claude",
                session_id: "sess-loose",
                folder: "/example/board",
                now_ms: 6_100,
            })
            .expect("duplicate check")
            .is_none()
    );
    // Failed panel open leaves story intact with waits reason.
    assert!(
        reopened
            .set_story_waits(&loose_id, "agent binary missing", 6_200)
            .expect("waits")
    );
    let waited = reopened.load_story(&loose_id).expect("load").expect("story");
    assert_eq!(waited.state, StoryState::Waits);
    assert_eq!(waited.waits.as_deref(), Some("agent binary missing"));
}

#[test]
fn rule_8_joins_first_lane_of_action_and_hand_over_sessions_even_with_other_slug() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    let story_id = store
        .create_story_from_action("Start work", "/example/board", &StoredStorySettings::default(), 1_000)
        .expect("create");
    store
        .queue_story_note(&StoryNoteRecord {
            panel: "panel-start".into(),
            story_id: story_id.clone(),
            agent: "claude".into(),
            state: StoryNoteState::Waiting,
            note_text: "Start work".into(),
            queued_ms: 1_000,
            updated_ms: 1_000,
        })
        .expect("queue note");

    // First lane of the started session joins the story by its session.
    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-start",
                "claude",
                "sess-a",
                "/example/board",
                Some(make_why(
                    "Start work",
                    "Start work",
                    Some(make_lane("slug-primary", AgentLaneState::Working, "Start work")),
                )),
                3_000,
            ))
            .expect("first lane")
    );
    assert_eq!(store.recent(10).expect("recent").len(), 1);

    // Hand over to panel-handover whose first lane emits a different slug.
    store
        .queue_story_note(&StoryNoteRecord {
            panel: "panel-handover".into(),
            story_id: story_id.clone(),
            agent: "codex".into(),
            state: StoryNoteState::Waiting,
            note_text: "Take over".into(),
            queued_ms: 4_000,
            updated_ms: 4_000,
        })
        .expect("queue handover note");
    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-handover",
                "codex",
                "sess-b",
                "/example/board",
                Some(make_why(
                    "Take over",
                    "Take over",
                    Some(make_lane("slug-different", AgentLaneState::Working, "Handover work")),
                )),
                4_500,
            ))
            .expect("handover first lane")
    );
    assert_eq!(
        store.recent(10).expect("still one story").len(),
        1,
        "hand-over first lane with a different slug joins the same story"
    );
    // Subsequent update on panel-handover with the same slug stays on the same story.
    assert!(
        store
            .record_panel_observed(&make_facts(
                "panel-handover",
                "codex",
                "sess-b",
                "/example/board",
                Some(make_why(
                    "Take over",
                    "Take over",
                    Some(make_lane("slug-different", AgentLaneState::Done, "Handover done")),
                )),
                4_800,
            ))
            .expect("handover second lane")
    );
    assert_eq!(store.recent(10).expect("still one story").len(), 1);
    assert!(store.mark_note_not_sent("panel-handover", 5_000).expect("not sent"));
    let after_timeout = store.load_story(&story_id).expect("load").expect("story");
    assert_eq!(after_timeout.waits.as_deref(), Some(NOTE_NOT_SENT_WAITS));
}

#[test]
fn hand_over_keeps_newest_words_and_cut_flag_after_note_not_sent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("stories.sqlite");
    let mut store = StoryStore::open(&path).expect("open");

    let story_id = store
        .create_story_from_action("Start work", "/example/board", &StoredStorySettings::default(), 1_000)
        .expect("create");
    store
        .queue_story_note(&StoryNoteRecord {
            panel: "panel-handover".into(),
            story_id: story_id.clone(),
            agent: "codex".into(),
            state: StoryNoteState::Waiting,
            note_text: "Hand-over words\nKeep both lines".into(),
            queued_ms: 4_000,
            updated_ms: 4_000,
        })
        .expect("queue handover note");
    assert!(
        store
            .update_story_newest_words(&story_id, "Hand-over words\nKeep both lines", 4_000)
            .expect("store newest_words")
    );
    assert!(store.mark_note_not_sent("panel-handover", 5_000).expect("not sent"));

    let after_timeout = store.load_story(&story_id).expect("load").expect("story");
    assert_eq!(after_timeout.waits.as_deref(), Some(NOTE_NOT_SENT_WAITS));
    assert_eq!(after_timeout.words, "Start work");
    assert_eq!(after_timeout.newest_words, "Hand-over words\nKeep both lines");
    assert!(!after_timeout.newest_words_cut);
    assert!(
        after_timeout
            .notes
            .iter()
            .find(|n| n.panel == "panel-handover")
            .is_some_and(|n| n.note_text.is_empty() && n.state == StoryNoteState::NotSent)
    );

    let oversized = "z".repeat(horizon_sync_protocol::MAX_STORY_WORDS_CHARS + 50);
    assert!(
        store
            .update_story_newest_words(&story_id, &oversized, 5_100)
            .expect("store oversized newest_words")
    );
    let after_cut = store.load_story(&story_id).expect("load").expect("story");
    assert_eq!(
        after_cut.newest_words.chars().count(),
        horizon_sync_protocol::MAX_STORY_WORDS_CHARS
    );
    assert!(after_cut.newest_words_cut);
}

#[test]
fn a_sent_note_without_its_enter_becomes_not_sent_in_both_orders() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut store = StoryStore::open(&temp.path().join("stories.sqlite")).expect("open");
    for commit_first in [true, false] {
        let panel = format!("panel-{commit_first}");
        let story_id = store
            .create_story_from_action("Start work", "/example/board", &StoredStorySettings::default(), 1_000)
            .expect("create");
        store
            .queue_story_note(&StoryNoteRecord {
                panel: panel.clone(),
                story_id: story_id.clone(),
                agent: "claude".into(),
                state: StoryNoteState::Waiting,
                note_text: "Start work".into(),
                queued_ms: 1_000,
                updated_ms: 1_000,
            })
            .expect("queue note");
        if commit_first {
            assert!(store.mark_note_sent(&panel, 2_000).expect("sent"));
            assert!(store.mark_note_not_sent(&panel, 2_100).expect("taken back"));
        } else {
            // The answer came too late: the commit runs after the publisher gave up.
            assert!(store.mark_note_not_sent(&panel, 2_100).expect("not sent"));
            assert!(!store.mark_note_sent(&panel, 2_200).expect("late commit"));
        }
        let row = store.load_story(&story_id).expect("load").expect("story");
        assert_eq!(row.notes[0].state, StoryNoteState::NotSent);
        assert_eq!(row.waits.as_deref(), Some(NOTE_NOT_SENT_WAITS));
        assert!(!store.mark_note_not_sent(&panel, 2_300).expect("no change"));
    }
}

#[test]
fn make_from_panel_refuses_a_panel_that_a_story_action_opened_in_every_note_state() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut store = StoryStore::open(&temp.path().join("stories.sqlite")).expect("open");
    let story_id = store
        .create_story_from_action("Start work", "/example/board", &StoredStorySettings::default(), 1_000)
        .expect("create");

    for (panel, state) in [
        ("panel-waiting", StoryNoteState::Waiting),
        ("panel-sent", StoryNoteState::Sent),
        ("panel-not-sent", StoryNoteState::NotSent),
    ] {
        store
            .queue_story_note(&StoryNoteRecord {
                panel: panel.into(),
                story_id: story_id.clone(),
                agent: "claude".into(),
                state,
                note_text: String::new(),
                queued_ms: 1_000,
                updated_ms: 1_000,
            })
            .expect("queue");
        let made = store
            .create_story_from_panel(&crate::stories::store::PanelStorySeed {
                panel,
                title: "Second story",
                words: "Again",
                agent: "claude",
                session_id: "",
                folder: "/example/board",
                now_ms: 2_000,
            })
            .expect("make_from_panel");
        assert_eq!(made, None, "{panel} belongs to the story that opened it");
    }
    let stories = store.recent(10).expect("recent");
    assert_eq!(stories.len(), 1);
    assert_eq!(stories[0].id, story_id);
}
