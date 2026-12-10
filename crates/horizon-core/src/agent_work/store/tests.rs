use super::*;

struct Fixture {
    directory: tempfile::TempDir,
    store: WorkStore,
    input: HookInput,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("fixture directory");
        let path = directory.path().join("transcript.jsonl");
        fs::write(
            &path,
            "{\"type\":\"user\",\"message\":{\"content\":\"private prompt\"}}\n",
        )
        .expect("transcript");
        let store = WorkStore::new(directory.path());
        let input: HookInput = serde_json::from_value(serde_json::json!({
            "session_id": "session", "prompt_id": "prompt", "cwd": directory.path(),
            "transcript_path": path, "hook_event_name": "SessionStart", "source": "startup",
            "prompt": "private prompt", "tool_input": {"secret": "private tool argument"}
        }))
        .expect("hook");
        store
            .register_owner("panel", PanelKind::Claude, "host", Some("session"), directory.path())
            .expect("register launch");
        let mut fixture = Self {
            directory,
            store,
            input,
        };
        fixture.event("SessionStart", 1);
        fixture.event("UserPromptSubmit", 2);
        fixture
    }

    fn event(&mut self, name: &str, now: i64) {
        self.input.event.hook_event_name = name.into();
        self.store
            .apply_hook("panel", PanelKind::Claude, "host", &self.input, now)
            .expect("hook");
    }

    fn handoff(&self) -> SuspendRecord {
        SuspendRecord {
            kind: PanelKind::Claude,
            before_cancel: Some(
                TranscriptSnapshot::read(&self.input.transcript_path, PanelKind::Claude).expect("snapshot"),
            ),
            panel_local_id: "panel".into(),
            session_id: "session".into(),
            prompt_id: "prompt".into(),
            generation: self
                .store
                .read("panel")
                .expect("read")
                .expect("record")
                .ledger
                .generation,
            suspended_at_millis: 3,
            cwd: self.directory.path().display().to_string(),
            repo_fingerprint: Some("repo".into()),
            final_transcript: None,
            cancelled_by_horizon: true,
        }
    }

    fn seal(&mut self) {
        self.store.save_handoff("host", self.handoff()).expect("handoff");
        self.input.event.reason = Some("other".into());
        self.event("SessionEnd", 4);
        let snapshot = TranscriptSnapshot::read(&self.input.transcript_path, PanelKind::Claude).expect("snapshot");
        self.store.finish_handoff("panel", "host", snapshot).expect("seal");
    }
}

#[test]
fn incomplete_pre_cancel_evidence_cannot_be_saved() {
    let fixture = Fixture::new();
    let valid = fixture.handoff();
    for state in [
        None,
        Some(TurnState::Unknown),
        Some(TurnState::Blocked),
        Some(TurnState::Finished),
        Some(TurnState::Failed),
        Some(TurnState::Interrupted),
    ] {
        let mut incomplete = valid.clone();
        incomplete.before_cancel = state.map(|state| TranscriptSnapshot {
            state,
            ..valid.before_cancel.clone().expect("working snapshot")
        });
        assert!(fixture.store.save_handoff("host", incomplete).is_err());
        assert!(
            fixture
                .store
                .read("panel")
                .expect("read")
                .expect("record")
                .handoff
                .is_none()
        );
    }
    fixture.store.save_handoff("host", valid).expect("complete evidence");
    assert!(
        fixture
            .store
            .read("panel")
            .expect("read")
            .expect("record")
            .handoff
            .is_some()
    );
}

#[test]
fn persistent_handoff_round_trips_and_is_claimed_once() {
    let mut fixture = Fixture::new();
    fixture.seal();
    let reopened = WorkStore::new(fixture.directory.path());
    let record = reopened.read("panel").expect("read").expect("record");
    assert_eq!(record.ledger.state, TurnState::Working);
    assert_eq!(record.handoff.as_ref().expect("handoff").session_id, "session");
    assert!(reopened.claim_handoff(&record).expect("claim"));
    assert!(!reopened.claim_handoff(&record).expect("second claim"));
    let json = fs::read_to_string(reopened.record_path("panel").expect("path")).expect("json");
    assert!(!json.contains("private prompt"));
    assert!(!json.contains("private tool argument"));
}

#[test]
fn a_transcript_advanced_after_classification_cannot_be_claimed() {
    let mut fixture = Fixture::new();
    fixture.seal();
    let record = fixture.store.read("panel").expect("read").expect("record");
    fs::write(&fixture.input.transcript_path, "{}\n").expect("advance transcript");
    assert!(!fixture.store.claim_handoff(&record).expect("claim"));
}

#[test]
fn stale_hosts_and_rebound_sessions_cannot_modify_current_work() {
    let mut fixture = Fixture::new();
    fixture.input.event.hook_event_name = "Stop".into();
    assert!(
        fixture
            .store
            .apply_hook("panel", PanelKind::Claude, "old-host", &fixture.input, 3)
            .is_err()
    );
    fixture.input.event.session_id = "another-session".into();
    assert!(
        fixture
            .store
            .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 3)
            .is_err()
    );
    fixture.input.event.hook_event_name = "SessionStart".into();
    assert!(
        fixture
            .store
            .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 4)
            .is_err()
    );
    fixture
        .store
        .register_owner(
            "panel",
            PanelKind::Claude,
            "new-host",
            Some("another-session"),
            fixture.directory.path(),
        )
        .expect("register new launch");
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "new-host", &fixture.input, 5)
        .expect("new start");
    assert!(
        fixture
            .store
            .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 6)
            .is_err()
    );
    let record = fixture.store.read("panel").expect("read").expect("record");
    assert_eq!(record.ledger.session_id, "another-session");
    assert_eq!(record.ledger.state, TurnState::Unknown);
    assert!(record.handoff.is_none());
}

#[test]
fn a_permission_racing_suspend_prevents_the_handoff() {
    let mut fixture = Fixture::new();
    fixture.event("PermissionRequest", 3);
    assert!(fixture.store.save_handoff("host", fixture.handoff()).is_err());
    assert!(
        fixture
            .store
            .read("panel")
            .expect("read")
            .expect("record")
            .handoff
            .is_none()
    );
}

#[test]
fn stale_sealing_and_claims_cannot_replace_new_turn_evidence() {
    let mut fixture = Fixture::new();
    fixture.seal();
    let old = fixture.store.read("panel").expect("read").expect("record");
    fixture.event("SessionStart", 5);
    assert!(!fixture.store.claim_handoff(&old).expect("claim"));
    let snapshot = TranscriptSnapshot::read(&fixture.input.transcript_path, PanelKind::Claude).expect("snapshot");
    assert!(fixture.store.finish_handoff("panel", "host", snapshot).is_err());
}

#[test]
fn untrusted_record_paths_and_future_schemas_are_rejected() {
    let fixture = Fixture::new();
    for id in ["", "../escape", "a/b", "a\\b", "."] {
        assert!(fixture.store.read(id).is_err());
    }
    let path = fixture.store.record_path("panel").expect("path");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).expect("bytes")).expect("json");
    record["version"] = 2.into();
    fs::write(&path, serde_json::to_vec(&record).expect("json")).expect("write");
    assert!(fixture.store.read("panel").is_err());
}

#[cfg(unix)]
#[test]
fn work_records_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let mode = fs::metadata(fixture.store.record_path("panel").expect("path"))
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn failed_hooks_poison_only_their_launch_even_while_the_record_is_locked() {
    let mut fixture = Fixture::new();
    fixture
        .store
        .invalidate("panel", "other-host")
        .expect("obsolete invalidation is inert");
    assert!(fixture.store.read("panel").expect("record").is_some());
    let lock = fixture.store.lock("panel").expect("hold record lock");
    fixture.input.event.hook_event_name = "PermissionRequest".into();
    assert!(
        fixture
            .store
            .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 4)
            .is_err()
    );
    fixture
        .store
        .invalidate("panel", "host")
        .expect("invalidate independently of lock");
    assert!(fixture.store.read("panel").is_err());
    drop(lock);
    fixture.input.event.hook_event_name = "SessionEnd".into();
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 5)
        .expect("the report of the panel follows the events of its launch");
    assert!(
        fixture.store.read("panel").is_err(),
        "the launch stays vetoed for a resume"
    );
    fixture
        .store
        .register_owner(
            "panel",
            PanelKind::Claude,
            "fresh-host",
            Some("session"),
            fixture.directory.path(),
        )
        .expect("new launch");
    assert_eq!(
        fixture.store.read("panel").expect("read").expect("record").ledger.state,
        TurnState::Unknown
    );
    fixture
        .store
        .invalidate("panel", "host")
        .expect("late failure from old launch");
    assert!(fixture.store.read("panel").expect("new launch unaffected").is_some());
}

#[test]
fn a_failed_hook_of_a_launch_keeps_the_report_of_its_panel_and_forget_removes_it() {
    let mut fixture = Fixture::new();
    fixture.store.invalidate("panel", "host").expect("the failed hook");
    assert!(fixture.store.read("panel").is_err(), "the turn cannot be resumed");
    fixture.event("Stop", 3);
    let report = fixture.store.read_report("panel").expect("report").expect("record");
    assert_eq!(report.ledger.state, TurnState::Finished);
    assert!(fixture.store.read("panel").is_err(), "the turn stays vetoed");
    fixture.store.forget("panel").expect("forget closed panel");
    assert!(fixture.store.read_report("panel").expect("read after forget").is_none());
}

#[test]
fn failure_during_claim_persistence_sacrifices_the_claim_without_authorizing_resume() {
    let mut fixture = Fixture::new();
    fixture.seal();
    let record = fixture.store.read("panel").expect("read").expect("record");
    let result = fixture.store.claim_with(&record, || {
        fixture.store.invalidate("panel", "host").expect("invalidate");
    });
    assert!(result.is_err());
    assert!(
        fixture
            .store
            .read_raw("panel")
            .expect("read raw")
            .expect("record")
            .consumed
    );
    assert!(fixture.store.claim_handoff(&record).is_err());
}

#[test]
fn a_new_owner_cannot_claim_an_old_generations_handoff() {
    let mut fixture = Fixture::new();
    fixture.seal();
    fixture
        .store
        .register_owner(
            "panel",
            PanelKind::Claude,
            "next",
            Some("session"),
            fixture.directory.path(),
        )
        .expect("new owner");
    let current = fixture.store.read("panel").expect("read").expect("record");
    assert!(current.handoff.is_some());
    assert!(
        !fixture
            .store
            .claim_handoff(&current)
            .expect("cannot claim stale generation")
    );
}

#[test]
fn an_invalidated_launch_does_not_pass_its_handoff_to_a_new_owner() {
    let mut fixture = Fixture::new();
    fixture.seal();
    fixture.store.invalidate("panel", "host").expect("invalidate");
    fixture
        .store
        .register_owner(
            "panel",
            PanelKind::Claude,
            "next",
            Some("session"),
            fixture.directory.path(),
        )
        .expect("new owner");
    assert!(
        fixture
            .store
            .read("panel")
            .expect("read")
            .expect("record")
            .handoff
            .is_none()
    );
}

#[test]
fn inaccessible_health_uses_record_removal_without_deleting_a_new_owner() {
    let fixture = Fixture::new();
    let health = fixture.store.health_path("panel", "host").expect("health");
    fs::remove_file(&health).expect("remove marker");
    fs::create_dir(&health).expect("inaccessible marker");
    fixture
        .store
        .invalidate("panel", "host")
        .expect("fallback invalidation");
    assert!(fixture.store.read("panel").expect("read").is_none());
    fixture
        .store
        .register_owner(
            "panel",
            PanelKind::Claude,
            "next",
            Some("session"),
            fixture.directory.path(),
        )
        .expect("new owner");
    fixture.store.invalidate("panel", "host").expect("old invalidation");
    assert_eq!(
        fixture.store.read("panel").expect("read").expect("record").owner_token,
        "next"
    );
}

#[test]
fn unrelated_tool_events_do_not_rewrite_the_ledger() {
    let mut fixture = Fixture::new();
    let path = fixture.store.record_path("panel").expect("path");
    let before = fs::read(&path).expect("before");
    fixture.input.event.tool_name = Some("Read".into());
    fixture.event("PreToolUse", 3);
    fixture.event("PostToolUse", 4);
    assert_eq!(fs::read(path).expect("after"), before);
}

#[test]
fn registration_prunes_old_markers_without_allowing_old_hooks_to_invalidate_current_owner() {
    let fixture = Fixture::new();
    for index in 0..20 {
        let owner = format!("owner-{index}");
        fixture
            .store
            .register_owner(
                "panel",
                PanelKind::Claude,
                &owner,
                Some("session"),
                fixture.directory.path(),
            )
            .expect("register");
        fixture.store.invalidate("panel", "host").expect("delayed old hook");
        assert_eq!(
            fixture.store.read("panel").expect("read").expect("record").owner_token,
            owner
        );
        assert_eq!(
            fs::read_dir(fixture.store.health_directory("panel").expect("health directory"))
                .expect("markers")
                .count(),
            1
        );
    }
}

#[test]
fn abandoned_hook_vetoes_reads_even_after_an_overlapping_hook_finishes() {
    let mut fixture = Fixture::new();
    let abandoned = fixture.store.begin_hook("panel", "host").expect("first invocation");
    let completed = fixture.store.begin_hook("panel", "host").expect("second invocation");
    fixture.event("Stop", 3);
    fixture
        .store
        .finish_hook("panel", "host", &completed)
        .expect("complete second");
    assert!(fixture.store.read("panel").is_err());
    fixture
        .store
        .finish_hook("panel", "host", &abandoned)
        .expect("complete first");
    assert!(fixture.store.read("panel").expect("healthy").is_some());
}

#[test]
fn pending_hook_at_claim_authorization_vetoes_dispatch() {
    let mut fixture = Fixture::new();
    fixture.seal();
    let expected = fixture.store.read("panel").expect("read").expect("record");
    assert!(
        fixture
            .store
            .claim_with(&expected, || {
                fixture.store.begin_hook("panel", "host").expect("racing hook");
            })
            .is_err()
    );
}

#[test]
fn new_owner_cannot_inherit_an_abandoned_handoff() {
    let mut fixture = Fixture::new();
    fixture.seal();
    let abandoned = fixture.store.begin_hook("panel", "host").expect("old hook");
    fixture
        .store
        .register_owner(
            "panel",
            PanelKind::Claude,
            "new-host",
            Some("session"),
            fixture.directory.path(),
        )
        .expect("new owner");
    let record = fixture.store.read("panel").expect("new health").expect("record");
    assert!(record.handoff.is_none());
    assert!(fixture.store.finish_hook("panel", "host", &abandoned).is_err());
    fixture.store.invalidate("panel", "host").expect("late invalidation");
    assert!(fixture.store.read("panel").expect("new still healthy").is_some());
}

#[test]
fn panel_paths_preserve_identity_on_case_insensitive_filesystems() {
    let directory = tempfile::tempdir().expect("fixture directory");
    let store = WorkStore::new(directory.path());
    let ids = [
        "Panel-A".to_owned(),
        "panel-a".to_owned(),
        "CON".to_owned(),
        "nul".to_owned(),
        "P".repeat(128),
    ];
    let mut paths = std::collections::HashSet::new();
    for panel in &ids {
        store
            .register_owner(panel, PanelKind::Claude, "owner", None, directory.path())
            .expect("register");
        let record_path = store.record_path(panel).expect("record path");
        assert!(paths.insert(record_path.to_string_lossy().to_ascii_lowercase()));
        assert!(record_path.components().all(|part| part.as_os_str().len() <= 255));
        let token = store.begin_hook(panel, "owner").expect("begin hook");
        assert!(store.read(panel).is_err());
        store.finish_hook(panel, "owner", &token).expect("finish hook");
    }
    for panel in &ids {
        assert_eq!(store.read(panel).expect("read").expect("record").panel_local_id, *panel);
    }
    store.invalidate("Panel-A", "owner").expect("invalidate one panel");
    assert!(store.read("Panel-A").is_err());
    assert!(store.read("panel-a").expect("other panel").is_some());
}

fn staging_files(store: &WorkStore) -> Vec<std::ffi::OsString> {
    fs::read_dir(&store.root)
        .expect("store root")
        .map(|entry| entry.expect("entry").file_name())
        .filter(|name| name.to_string_lossy().starts_with(STAGING_PREFIX))
        .collect()
}

#[test]
fn longest_panel_ids_round_trip_beyond_windows_max_path() {
    let directory = tempfile::tempdir().expect("fixture directory");
    let store = WorkStore::new(directory.path());
    let panel = "p".repeat(128);
    let record_path = store.record_path(&panel).expect("record path");
    assert!(record_path.as_os_str().len() > 260, "{}", record_path.display());
    for owner in ["first", "second"] {
        store
            .register_owner(&panel, PanelKind::Codex, owner, Some("session"), directory.path())
            .expect("register");
        let record = store.read(&panel).expect("read").expect("record");
        assert_eq!(
            (record.panel_local_id.as_str(), record.owner_token.as_str()),
            (panel.as_str(), owner)
        );
    }
    assert!(staging_files(&store).is_empty());
    store.invalidate(&panel, "second").expect("invalidate");
    assert!(store.read(&panel).is_err());
}

#[test]
fn failed_publication_leaves_no_staging_file() {
    let fixture = Fixture::new();
    let mut record = fixture.store.read("panel").expect("read").expect("record");
    record.panel_local_id = "blocked".into();
    let blocked = fixture.store.record_path("blocked").expect("blocked path");
    fs::create_dir_all(blocked.join("occupied")).expect("directory in the record's place");
    assert!(fixture.store.write(&record).is_err());
    assert!(staging_files(&fixture.store).is_empty());
}

#[test]
fn clear_rolls_over_to_new_session_in_same_launch_without_losing_health_or_retaining_old_handoff() {
    let mut fixture = Fixture::new();
    fixture.seal();
    let sealed = fixture.store.read("panel").expect("read").expect("record");
    assert!(fixture.store.claim_handoff(&sealed).expect("claim"));

    // Simulate the resumed launch running /clear -> s2 -> prompt -> Read tool -> Stop.
    fixture
        .store
        .register_owner(
            "panel",
            PanelKind::Claude,
            "resumed-host",
            Some("session"),
            fixture.directory.path(),
        )
        .expect("register resumed launch");
    fixture.input.event.source = Some("resume".into());
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "resumed-host", &fixture.input, 10)
        .expect("resume start");
    fixture.input.event.hook_event_name = "UserPromptSubmit".into();
    fixture.input.event.prompt_id = Some("prompt-1".into());
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "resumed-host", &fixture.input, 11)
        .expect("first turn");

    fixture.input.event.hook_event_name = "SessionEnd".into();
    fixture.input.event.reason = Some("clear".into());
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "resumed-host", &fixture.input, 12)
        .expect("clear end");

    let next_transcript = fixture.directory.path().join("session-after-clear.jsonl");
    fs::write(&next_transcript, "{}\n").expect("next transcript");
    fixture.input.transcript_path = next_transcript.clone();
    fixture.input.event.session_id = "session-after-clear".into();
    fixture.input.event.prompt_id = None;
    fixture.input.event.reason = None;
    fixture.input.event.source = Some("clear".into());
    fixture.input.event.hook_event_name = "SessionStart".into();
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "resumed-host", &fixture.input, 13)
        .expect("clear start");

    let cleared = fixture
        .store
        .read("panel")
        .expect("healthy after clear")
        .expect("record");
    assert_eq!(cleared.ledger.session_id, "session-after-clear");
    assert_eq!(cleared.ledger.state, TurnState::Unknown);
    assert!(!cleared.ledger.deliberate_exit);
    assert!(cleared.ledger.ended_at_millis.is_none());
    assert!(cleared.handoff.is_none(), "old session handoff must not carry over");
    assert!(!cleared.consumed, "old session consumption must reset");

    fixture.input.event.prompt_id = Some("prompt-2".into());
    fixture.input.event.source = None;
    for (name, tool, at) in [
        ("UserPromptSubmit", None, 14),
        ("PreToolUse", Some("Read"), 15),
        ("PostToolUse", Some("Read"), 16),
        ("Stop", None, 17),
    ] {
        fixture.input.event.hook_event_name = name.into();
        fixture.input.event.tool_name = tool.map(str::to_owned);
        fixture
            .store
            .apply_hook("panel", PanelKind::Claude, "resumed-host", &fixture.input, at)
            .expect(name);
    }

    let final_record = fixture
        .store
        .read("panel")
        .expect("healthy after post-clear turn")
        .expect("record");
    assert_eq!(final_record.ledger.session_id, "session-after-clear");
    assert_eq!(final_record.ledger.state, TurnState::Finished);
    assert_eq!(final_record.transcript_path, next_transcript);
}

#[test]
fn direct_clear_start_and_post_clear_prompt_without_session_start_both_roll_over() {
    let mut fixture = Fixture::new();

    // Case A: SessionStart(source: "clear") arrives directly without SessionEnd first.
    fixture.input.event.session_id = "direct-clear".into();
    fixture.input.event.prompt_id = None;
    fixture.input.event.source = Some("clear".into());
    fixture.input.event.hook_event_name = "SessionStart".into();
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 10)
        .expect("direct clear start");
    assert_eq!(
        fixture
            .store
            .read("panel")
            .expect("healthy")
            .expect("record")
            .ledger
            .session_id,
        "direct-clear"
    );

    // Case B: SessionEnd(reason: "clear") followed directly by UserPromptSubmit on the new session.
    fixture.input.event.hook_event_name = "SessionEnd".into();
    fixture.input.event.reason = Some("clear".into());
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 11)
        .expect("clear end");
    fixture.input.event.session_id = "prompt-after-clear".into();
    fixture.input.event.prompt_id = Some("p-next".into());
    fixture.input.event.reason = None;
    fixture.input.event.source = None;
    fixture.input.event.hook_event_name = "UserPromptSubmit".into();
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 12)
        .expect("prompt adopts new session after deliberate exit");

    let record = fixture.store.read("panel").expect("healthy").expect("record");
    assert_eq!(record.ledger.session_id, "prompt-after-clear");
    assert_eq!(record.ledger.state, TurnState::Working);
}

#[test]
fn split_panel_path_writes_hooks_and_forgets_cleanly() {
    let mut fixture = Fixture::new();
    let long_panel_id = "-".repeat(125);
    fixture
        .store
        .register_owner(
            &long_panel_id,
            PanelKind::Claude,
            "owner-split",
            Some("session"),
            fixture.directory.path(),
        )
        .expect("register split-path owner");
    let hook_token = fixture
        .store
        .begin_hook(&long_panel_id, "owner-split")
        .expect("begin hook");
    fixture.input.event.hook_event_name = "UserPromptSubmit".into();
    fixture
        .store
        .apply_hook(&long_panel_id, PanelKind::Claude, "owner-split", &fixture.input, 10)
        .expect("apply hook on split path");
    fixture
        .store
        .finish_hook(&long_panel_id, "owner-split", &hook_token)
        .expect("finish hook");

    let record = fixture
        .store
        .read(&long_panel_id)
        .expect("read split record")
        .expect("split record exists");
    assert_eq!(record.ledger.state, TurnState::Working);

    fixture.store.forget(&long_panel_id).expect("forget split record");
    assert!(fixture.store.read(&long_panel_id).expect("read after forget").is_none());
    // Idempotent second forget when files are already gone.
    fixture.store.forget(&long_panel_id).expect("idempotent forget");
}

#[test]
fn restart_context_claim_is_once_per_owner_keeps_health_and_prunes_on_relaunch() {
    let fixture = Fixture::new();
    assert!(
        fixture
            .store
            .claim_restart_context("panel", "host")
            .expect("first claim")
    );
    assert!(
        !fixture
            .store
            .claim_restart_context("panel", "host")
            .expect("second claim")
    );
    assert!(
        fixture.store.read("panel").expect("health remains valid").is_some(),
        "claim marker must not look like a pending hook"
    );
    let old_marker = fixture
        .store
        .restart_context_path("panel", "host")
        .expect("marker path");
    assert!(old_marker.is_file());

    fixture
        .store
        .register_owner(
            "panel",
            PanelKind::Claude,
            "host-2",
            Some("session"),
            fixture.directory.path(),
        )
        .expect("relaunch");
    assert!(
        !old_marker.exists(),
        "registering a new owner prunes the previous launch's restart context marker"
    );
    assert!(
        fixture
            .store
            .claim_restart_context("panel", "host-2")
            .expect("new launch can claim")
    );
}

#[test]
fn apply_hook_distinguishes_foreign_session_from_owner_kind_and_input_errors() {
    let mut fixture = Fixture::new();
    let is_foreign = |err: &io::Error| {
        err.kind() == io::ErrorKind::InvalidData && matches!(err.get_ref(), Some(inner) if inner.is::<ForeignSession>())
    };

    // Foreign session on an open turn returns InvalidData wrapping ForeignSession.
    fixture.input.event.session_id = "other-session".into();
    fixture.input.event.hook_event_name = "SessionStart".into();
    fixture.input.event.source = Some("startup".into());
    let foreign_start = fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 10)
        .expect_err("foreign startup during open turn");
    assert!(is_foreign(&foreign_start));

    fixture.input.event.hook_event_name = "UserPromptSubmit".into();
    let foreign_prompt = fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 11)
        .expect_err("foreign prompt during open turn");
    assert!(is_foreign(&foreign_prompt));

    // Wrong kind returns InvalidData WITHOUT ForeignSession.
    let wrong_kind = fixture
        .store
        .apply_hook("panel", PanelKind::Codex, "host", &fixture.input, 12)
        .expect_err("wrong kind");
    assert_eq!(wrong_kind.kind(), io::ErrorKind::InvalidData);
    assert!(!is_foreign(&wrong_kind));

    // Wrong owner returns an error WITHOUT ForeignSession.
    let wrong_owner = fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "wrong-host", &fixture.input, 13)
        .expect_err("wrong owner");
    assert!(!is_foreign(&wrong_owner));

    // Empty session_id returns InvalidData WITHOUT ForeignSession.
    fixture.input.event.session_id.clear();
    let empty_sid = fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 14)
        .expect_err("empty session id");
    assert_eq!(empty_sid.kind(), io::ErrorKind::InvalidData);
    assert!(!is_foreign(&empty_sid));
}

#[test]
fn codex_new_session_after_closed_turn_drops_handoff_and_keeps_health() {
    let mut fixture = Fixture::new();
    fixture.store.save_handoff("host", fixture.handoff()).expect("handoff");
    fixture.event("Stop", 5);
    assert_eq!(
        fixture.store.read("panel").expect("read").expect("record").ledger.state,
        TurnState::Finished
    );

    let next_transcript = fixture.directory.path().join("codex-new.jsonl");
    fs::write(&next_transcript, "{}\n").expect("transcript");
    fixture.input.transcript_path = next_transcript.clone();
    fixture.input.event.session_id = "new-codex-session".into();
    fixture.input.event.prompt_id = None;
    fixture.input.event.source = Some("startup".into());
    fixture.input.event.hook_event_name = "SessionStart".into();

    // Without interactive evidence, an idle panel refuses the new session and keeps its handoff.
    let refused = fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 9)
        .expect_err("non-interactive startup must be refused while idle");
    assert_eq!(refused.kind(), io::ErrorKind::InvalidData);
    assert!(matches!(refused.get_ref(), Some(inner) if inner.is::<ForeignSession>()));
    let kept = fixture.store.read("panel").expect("healthy").expect("record");
    assert_eq!(kept.ledger.session_id, "session");
    assert!(
        kept.handoff.is_some(),
        "refused foreign session must keep prior handoff"
    );

    // With interactive evidence, adoption moves the ledger and drops the prior handoff.
    fixture.input.event.from_interactive_session = true;
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 10)
        .expect("interactive startup adopts new session when closed");

    let record = fixture.store.read("panel").expect("healthy").expect("record");
    assert_eq!(record.ledger.session_id, "new-codex-session");
    assert_eq!(record.ledger.state, TurnState::Unknown);
    assert_eq!(record.transcript_path, next_transcript);
    assert!(
        record.handoff.is_none(),
        "old session handoff must drop on session change"
    );
    assert!(!record.consumed);
}

#[test]
fn queued_prompt_adoption_persists_across_work_store_hook_writes() {
    let mut fixture = Fixture::new();
    // Fixture starts with session="session", prompt="prompt" in Working.
    fixture.input.event.hook_event_name = "PreToolUse".into();
    fixture.input.event.tool_name = Some("Bash".into());
    fixture.input.event.tool_use_id = Some("tool-1".into());
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 10)
        .expect("pre tool");

    // Queued UserPromptSubmit(same prompt_id) writes queued_prompt=true to disk and keeps open tool.
    fixture.input.event.hook_event_name = "UserPromptSubmit".into();
    fixture.input.event.tool_name = None;
    fixture.input.event.tool_use_id = None;
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 20)
        .expect("queued ups");
    let after_queue = fixture.store.read("panel").expect("healthy").expect("record");
    assert!(after_queue.ledger.queued_prompt);
    assert_eq!(after_queue.ledger.open_tool_use_count(), 1);

    // Queued turn after Esc starts with PreToolUse(p2) -> PermissionRequest(p2, no id) -> PostToolUse(p2) -> Stop(p2).
    fixture.input.event.prompt_id = Some("prompt-2".into());
    fixture.input.event.hook_event_name = "PreToolUse".into();
    fixture.input.event.tool_name = Some("Bash".into());
    fixture.input.event.tool_use_id = Some("tool-2".into());
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 30)
        .expect("adopt on pre tool");
    let after_adopt = fixture.store.read("panel").expect("healthy").expect("record");
    assert_eq!(after_adopt.ledger.prompt_id.as_deref(), Some("prompt-2"));
    assert_eq!(after_adopt.ledger.previous_prompt_id.as_deref(), Some("prompt"));
    assert!(!after_adopt.ledger.queued_prompt);

    fixture.input.event.hook_event_name = "PermissionRequest".into();
    fixture.input.event.tool_use_id = None;
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 40)
        .expect("perm req");
    let after_perm = fixture.store.read("panel").expect("healthy").expect("record");
    assert_eq!(after_perm.ledger.state, TurnState::Blocked);
    assert_eq!(after_perm.ledger.blocked_tool_use_id(), Some("tool-2"));

    fixture.input.event.hook_event_name = "PostToolUse".into();
    fixture.input.event.tool_use_id = Some("tool-2".into());
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 50)
        .expect("post tool");

    fixture.input.event.hook_event_name = "Stop".into();
    fixture.input.event.tool_name = None;
    fixture.input.event.tool_use_id = None;
    fixture
        .store
        .apply_hook("panel", PanelKind::Claude, "host", &fixture.input, 60)
        .expect("stop");
    let after_stop = fixture.store.read("panel").expect("healthy").expect("record");
    assert_eq!(after_stop.ledger.state, TurnState::Finished);
    assert!(after_stop.ledger.turn_closed);
    assert_eq!(after_stop.ledger.prompt_id.as_deref(), Some("prompt-2"));
    assert!(!after_stop.ledger.queued_prompt);
}
