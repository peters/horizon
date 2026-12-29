use std::borrow::Cow;
use std::collections::BTreeMap;

use serde::Deserialize;

use super::store::PersistedPushState;
use super::*;
use crate::agent_work::sync_why::plain_question_prompt_id;

fn plain_prompt(qid: &str, panel: &str, text: &str, asks: [u8; 32]) -> PromptInput {
    PromptInput {
        prompt_id: plain_question_prompt_id(qid, panel).expect("valid prompt id"),
        panel_id: panel.to_owned(),
        panel_label: "Board fix".to_owned(),
        workspace_label: Some("example/board".to_owned()),
        kind: PromptKindLabel::Question,
        question: Some(PlainQuestion {
            id: qid.to_owned(),
            text: text.to_owned(),
            asks,
        }),
    }
}

fn permission_prompt(id: &str, panel: &str) -> PromptInput {
    PromptInput {
        prompt_id: id.to_owned(),
        panel_id: panel.to_owned(),
        panel_label: "Agent One".to_owned(),
        workspace_label: Some("example/board".to_owned()),
        kind: PromptKindLabel::Permission,
        question: None,
    }
}

#[test]
fn plain_question_delay_is_120s_permission_stays_20s_and_presence_releases_after_10s() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    let asks = plain_question_asks_hash(1, "Check example/board");

    let q = plain_prompt("0123456789abcdef", "panel-1", "Should I merge #42?\nNow?", asks);
    sched.record_prompt(q, 1_000, away).expect("record q");
    assert!(sched.poll(1_119, away).is_empty());
    let sent = sched.poll(1_120, away);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].prompt_label, Cow::Borrowed("Should I merge #42? Now?"));
    assert_eq!(sent[0].panel_label, "Board fix");
    assert_eq!(
        sent[0].subject,
        Some(PushSubject::Question {
            question_id: "0123456789abcdef".into(),
            panel_id: "panel-1".into(),
        })
    );

    sched
        .record_prompt(permission_prompt("perm-1", "panel-2"), 2_000, away)
        .expect("perm");
    assert!(sched.poll(2_019, away).is_empty());
    let perm = sched.poll(2_020, away);
    assert_eq!(perm.len(), 1);
    assert_eq!(
        (perm[0].prompt_label.as_ref(), &perm[0].subject),
        ("Permission needed", &None)
    );

    let quick = plain_prompt("1111111111111111", "panel-3", "Run tests?", asks);
    sched.record_prompt(quick.clone(), 3_000, away).expect("quick");
    assert!(sched.poll(3_119, away).is_empty());
    assert!(sched.resolve_prompt(&quick.prompt_id, 3_119).is_empty());
    assert!(sched.poll(3_200, away).is_empty());

    let fg = Presence {
        app_foreground_connected: true,
        last_local_input_at: None,
    };
    sched
        .record_prompt(
            plain_prompt("2222222222222222", "panel-4", "Ship release?", asks),
            4_000,
            fg,
        )
        .expect("held");
    assert!(sched.poll(4_199, fg).is_empty());
    assert!(sched.poll(4_200, away).is_empty());
    assert!(sched.poll(4_209, away).is_empty());
    assert_eq!(sched.poll(4_210, away).len(), 1);
}

#[test]
fn plain_question_quiet_hours_emit_single_or_digest_without_text_or_subject() {
    let parse = |iso: &str| u64::try_from(iso.parse::<jiff::Timestamp>().expect("iso").as_second()).expect("secs");
    let (night, morning) = (parse("2026-06-01T23:00:00Z"), parse("2026-06-02T07:00:00Z"));
    let qh = QuietHours {
        enabled: true,
        start_minute: 22 * 60,
        end_minute: 7 * 60,
        timezone: "UTC".into(),
    };
    let (away, asks) = (Presence::default(), plain_question_asks_hash(1, "Check example/board"));

    let mut one = PushAlertScheduler::new();
    one.set_quiet_hours(Some(qh.clone())).expect("qh");
    one.record_prompt(plain_prompt("aaaaaaaaaaaaaaaa", "p1", "Deploy now?", asks), night, away)
        .expect("q1");
    assert!(one.poll(night + 300, away).is_empty() && one.poll(morning - 1, away).is_empty());
    let single = one.poll(morning, away);
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].prompt_label, Cow::Borrowed("Deploy now?"));
    assert!(single[0].subject.is_some());

    let mut two = PushAlertScheduler::new();
    two.set_quiet_hours(Some(qh)).expect("qh");
    two.record_prompt(plain_prompt("aaaaaaaaaaaaaaaa", "p1", "Deploy now?", asks), night, away)
        .expect("q1");
    two.record_prompt(
        plain_prompt("bbbbbbbbbbbbbbbb", "p2", "Delete branch?", asks),
        night + 10,
        away,
    )
    .expect("q2");
    assert!(two.poll(morning - 1, away).is_empty());
    let digest = two.poll(morning, away);
    assert_eq!(digest.len(), 1);
    assert_eq!(digest[0].digest_count, 2);
    assert_eq!(
        (digest[0].prompt_label.as_ref(), &digest[0].subject),
        ("Multiple prompts waiting", &None)
    );
}

#[test]
fn plain_question_snooze_wake_mark_handled_and_clear_use_prompt_id() {
    let mut sched = PushAlertScheduler::new();
    let (away, asks) = (Presence::default(), plain_question_asks_hash(1, "Check example/board"));
    let q = plain_prompt("0123456789abcdef", "panel-1", "Apply patch?", asks);
    let pid = q.prompt_id.clone();

    sched.record_prompt(q, 1_000, away).expect("record");
    let first = sched.poll(1_120, away);
    let until = sched
        .snooze_preset(&SnoozeScope::Prompt(pid.clone()), SnoozePreset::Minutes15, 1_130)
        .expect("snooze");
    assert!(sched.poll(until - 1, away).is_empty());
    assert!(sched.wake(&SnoozeScope::Prompt(pid.clone()), 1_500));
    let woken = sched.poll(1_500, away);
    assert_eq!(woken.len(), 1);
    assert_ne!(woken[0].push_id, first[0].push_id);

    let clear = sched.mark_handled(&pid, 1_600);
    assert_eq!(clear.len(), 1);
    assert!(clear[0].remove && clear[0].panel_collapse_id == first[0].panel_collapse_id && clear[0].badge == 0);

    let q2 = plain_prompt("fedcba9876543210", "panel-2", "Restart worker?", asks);
    let pid2 = q2.prompt_id.clone();
    sched.record_prompt(q2, 2_000, away).expect("q2");
    let sent2 = sched.poll(2_120, away);
    let resolved = sched.resolve_prompt(&pid2, 2_200);
    assert_eq!(resolved.len(), 1);
    assert!(resolved[0].remove && resolved[0].panel_collapse_id == sent2[0].panel_collapse_id);
}

#[test]
fn repeated_plain_question_mutes_without_new_ask_sounds_with_new_ask_or_after_24h_and_caps_at_64() {
    let mut sched = PushAlertScheduler::new();
    let away = Presence::default();
    let asks_v1 = plain_question_asks_hash(12, "yes");
    let asks_v2 = plain_question_asks_hash(40, "yes");
    assert_ne!(asks_v1, asks_v2, "the same short answer again is a new message");

    let q1 = plain_prompt("0123456789abcdef", "panel-1", "Merge #99?", asks_v1);
    sched.record_prompt(q1.clone(), 10_000, away).expect("first");
    let first = sched.poll(10_120, away);
    assert!(first[0].sound);
    let _ = sched.resolve_prompt(&q1.prompt_id, 10_200);

    sched.record_prompt(q1.clone(), 11_000, away).expect("repeat silent");
    let repeat = sched.poll(11_120, away);
    assert!(!repeat[0].sound && repeat[0].push_id != first[0].push_id);
    let _ = sched.resolve_prompt(&q1.prompt_id, 11_200);

    let q1_new_ask = plain_prompt("0123456789abcdef", "panel-1", "Merge #99?", asks_v2);
    sched.record_prompt(q1_new_ask.clone(), 12_000, away).expect("new ask");
    let after_ask = sched.poll(12_120, away);
    assert!(after_ask[0].sound && after_ask[0].push_id != repeat[0].push_id);
    let _ = sched.resolve_prompt(&q1_new_ask.prompt_id, 12_200);

    let after_24h = 12_120 + QUESTION_REPEAT_SILENT_SECS;
    sched.record_prompt(q1_new_ask.clone(), after_24h, away).expect("24h");
    assert!(sched.poll(after_24h + QUESTION_ALERT_DELAY_SECS, away)[0].sound);

    let mut ring = Vec::new();
    for idx in 0..=MAX_RECENT_QUESTIONS {
        record_recent_question(
            &mut ring,
            &format!("question:{idx:016x}:panel-1"),
            asks_v1,
            1_000 + idx as u64,
        );
    }
    assert_eq!(ring.len(), MAX_RECENT_QUESTIONS);
    assert!(
        !ring
            .iter()
            .any(|e| e.prompt_id == format!("question:{:016x}:panel-1", 0))
    );
    assert!(
        ring.iter()
            .any(|e| e.prompt_id == format!("question:{MAX_RECENT_QUESTIONS:016x}:panel-1"))
    );
}

#[derive(Debug, Deserialize)]
struct OldUnhandledPrompt {
    prompt_id: String,
    panel_id: String,
    panel_label: String,
    workspace_label: Option<String>,
    kind: PromptKindLabel,
    opened_at: u64,
    eligible_at: Option<u64>,
    alert_generation: u32,
    notified_generation: Option<u32>,
    notified_single: bool,
    notified_digest: bool,
    deferred_by_rate: bool,
    #[serde(default)]
    deferred_by_quiet: bool,
}

#[derive(Debug, Deserialize)]
struct OldPushAlertSnapshot {
    unhandled: BTreeMap<String, OldUnhandledPrompt>,
    snoozes: Vec<SnoozeEntry>,
    alert_times: Vec<u64>,
    remove_times: Vec<u64>,
    last_sound_at: Option<u64>,
    remove_seq: u64,
    pending_clears: Vec<serde_json::Value>,
    #[serde(default)]
    quiet_hours: Option<QuietHours>,
}

#[derive(Debug, Deserialize)]
struct OldPersistedPushState {
    signing_seed: [u8; 32],
    home_key_id: [u8; 16],
    target: Option<relay::PushTarget>,
    scheduler: OldPushAlertSnapshot,
    #[serde(default)]
    pending_deliveries: Vec<store::PendingDelivery>,
    #[serde(default)]
    handled_open_prompt_ids: Vec<(String, String)>,
    #[serde(default)]
    seen_command_ids: Vec<String>,
}

#[test]
fn store_loads_in_both_directions_with_same_signing_key_and_never_persists_question_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("push-alerts.json");

    // 1. A file of today loads with the same signing key.
    let mut old_state = PersistedPushState::generate().expect("gen");
    let mut old_sched = PushAlertScheduler::new();
    old_sched
        .record_prompt(permission_prompt("perm-old", "panel-1"), 1_000, Presence::default())
        .expect("perm");
    old_state.scheduler = old_sched.snapshot();
    let mut old_json = serde_json::to_value(&old_state).expect("json");
    old_json["scheduler"]
        .as_object_mut()
        .expect("obj")
        .remove("recent_questions");
    old_json["scheduler"]["unhandled"]["perm-old"]
        .as_object_mut()
        .expect("item")
        .remove("plain_question");
    std::fs::write(&path, serde_json::to_vec(&old_json).expect("bytes")).expect("write");
    let loaded = PersistedPushState::load(&path).expect("load old").expect("present");
    assert_eq!(
        (loaded.signing_seed, loaded.home_key_id),
        (old_state.signing_seed, old_state.home_key_id)
    );
    assert_eq!(loaded.scheduler.unhandled["perm-old"].plain_question, None);

    // 2. A file with the new fields loads in a copy of the old structs, and stores no question text.
    let secret = "SECRET-UNIQUE-QUESTION-TEXT-987654321";
    let mut new_sched = PushAlertScheduler::new();
    let q = plain_prompt(
        "0123456789abcdef",
        "panel-2",
        secret,
        plain_question_asks_hash(1, "Check example/board"),
    );
    new_sched
        .record_prompt(q.clone(), 2_000, Presence::default())
        .expect("q");
    assert_eq!(new_sched.poll(2_120, Presence::default()).len(), 1);
    let mut new_state = PersistedPushState::generate().expect("gen new");
    new_state.scheduler = new_sched.snapshot();
    new_state.save_atomic(&path).expect("save new");

    let raw = std::fs::read_to_string(&path).expect("read json");
    assert!(!raw.contains(secret), "question text must never be stored");
    let old_parsed: OldPersistedPushState = serde_json::from_str(&raw).expect("old structs load new file");
    assert_eq!(
        (old_parsed.signing_seed, old_parsed.home_key_id),
        (new_state.signing_seed, new_state.home_key_id)
    );
    let s = &old_parsed.scheduler;
    let u = &s.unhandled[&q.prompt_id];
    assert_eq!(
        (u.kind, u.opened_at, s.alert_times.len()),
        (PromptKindLabel::Question, 2_000, 1)
    );
    let _ = (
        &old_parsed.target,
        &old_parsed.pending_deliveries,
        &old_parsed.handled_open_prompt_ids,
        &old_parsed.seen_command_ids,
        &s.snoozes,
        &s.remove_times,
        s.last_sound_at,
        s.remove_seq,
        &s.pending_clears,
        &s.quiet_hours,
        &u.prompt_id,
        &u.panel_id,
        &u.panel_label,
        &u.workspace_label,
        u.eligible_at,
        u.alert_generation,
        u.notified_generation,
        u.notified_single,
        u.notified_digest,
        u.deferred_by_rate,
        u.deferred_by_quiet,
    );
}
