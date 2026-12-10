use std::sync::Arc;
use std::time::Instant;

use horizon_conversation::{StatusLine, WhyQuestion, WhyQuestionKind, derive_why_summary, document};

use super::super::{CONVERSATION_MIN_BUILD_INTERVAL, ConversationFallback, ConversationSource, ConversationWorker};
use super::{feed_lines, make_mirror_terminal};
use crate::panel::{PanelId, PanelKind};

#[test]
fn why_summary_matches_derive_why_summary_of_current_for_same_revision() {
    let mut harness = ConversationWorker::new_stepped();
    let terminal = make_mirror_terminal(24, 100, 256);
    let mut source = ConversationSource::new(PanelId(1), PanelKind::Claude);

    assert!(source.current().is_none());
    assert!(source.why_summary().is_none());

    feed_lines(
        &terminal,
        &[
            "❯ Check the harbour offset in tide-pool",
            "● Offset looks good. Should I edit src/main.rs?",
            "❯ yes",
            "● Updated src/main.rs. Ready to open a pull request?",
        ],
    );

    let t0 = Instant::now();
    source.update_at(&terminal, harness.worker(), true, true, t0);
    harness.drain_all();
    assert!(source.poll());

    let doc = source.current().expect("current document after first build");
    let summary = source.why_summary().expect("why summary after first build");
    let active = doc.status.as_ref().is_some_and(StatusLine::is_active_work);
    assert!(!active);
    assert_eq!(doc.revision, source.revision());
    assert!(doc.revision >= 1);
    assert_eq!(summary.as_ref(), &derive_why_summary(&doc, active));
    assert_eq!(summary.asks.len(), 2);
    assert_eq!(summary.asks[0].text, "yes");
    assert_eq!(summary.asks[0].answers.as_deref(), Some("Should I edit src/main.rs?"));
    assert_eq!(
        summary.asked,
        Some(WhyQuestion {
            text: "Ready to open a pull request?".to_owned(),
            kind: WhyQuestionKind::AgentMessage,
        })
    );

    // When the agent enters active work, why_summary still matches derive_why_summary(&doc, true).
    terminal.feed_test_bytes("\r\n· Thinking…".as_bytes());
    let t1 = t0 + CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, t1);
    harness.drain_all();
    assert!(source.poll());

    let active_doc = source.current().expect("current document while active");
    let active_summary = source.why_summary().expect("why summary while active");
    assert!(active_doc.status.as_ref().is_some_and(StatusLine::is_active_work));
    assert_eq!(active_doc.revision, source.revision());
    assert_eq!(active_summary.as_ref(), &derive_why_summary(&active_doc, true));
    assert_eq!(active_summary.asked, None);
}

#[test]
fn new_revision_with_new_person_message_updates_document_and_summary_together() {
    let mut harness = ConversationWorker::new_stepped();
    let terminal = make_mirror_terminal(24, 100, 256);
    let mut source = ConversationSource::new(PanelId(2), PanelKind::Claude);

    feed_lines(&terminal, &["❯ First task", "● Completed first task."]);
    let t0 = Instant::now();
    source.update_at(&terminal, harness.worker(), true, true, t0);
    harness.drain_all();
    assert!(source.poll());

    let doc1 = source.current().expect("first document");
    let sum1 = source.why_summary().expect("first summary");
    assert_eq!(sum1.newest().map(|ask| ask.text.as_str()), Some("First task"));
    assert_eq!(sum1.as_ref(), &derive_why_summary(&doc1, false));

    // Append a second person message and submit a new build.
    terminal.feed_test_bytes("\r\n❯ Second task\r\n● Checking tide table.".as_bytes());
    let t1 = t0 + CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, t1);

    // Queued on worker: neither document nor summary has changed yet.
    assert!(!source.poll());
    assert!(Arc::ptr_eq(&source.current().expect("still doc1"), &doc1));
    assert!(Arc::ptr_eq(&source.why_summary().expect("still sum1"), &sum1));

    // Dequeued and in-flight on worker: still neither changed.
    assert!(harness.dequeue_next());
    assert!(!source.poll());
    assert!(Arc::ptr_eq(&source.current().expect("still doc1 in flight"), &doc1));
    assert!(Arc::ptr_eq(&source.why_summary().expect("still sum1 in flight"), &sum1));

    // Finished on worker, waiting in reply channel before poll: still neither changed.
    assert!(harness.finish_in_flight());
    assert!(Arc::ptr_eq(&source.current().expect("still doc1 before poll"), &doc1));
    assert!(Arc::ptr_eq(
        &source.why_summary().expect("still sum1 before poll"),
        &sum1
    ));

    // Single poll applies both the new document revision and the new summary together.
    assert!(source.poll());
    let doc2 = source.current().expect("second document");
    let sum2 = source.why_summary().expect("second summary");
    assert!(doc2.revision > doc1.revision);
    assert!(!Arc::ptr_eq(&doc1, &doc2));
    assert!(!Arc::ptr_eq(&sum1, &sum2));
    assert_eq!(sum2.newest().map(|ask| ask.text.as_str()), Some("Second task"));
    assert_eq!(sum2.earlier().len(), 1);
    assert_eq!(sum2.earlier()[0].text, "First task");
    assert_eq!(sum2.as_ref(), &derive_why_summary(&doc2, false));
}

#[test]
fn worker_cache_reuses_arc_for_same_revision_and_activity_and_recomputes_on_activity_change() {
    // Part 1: real incremental builder path.
    let mut harness = ConversationWorker::new_stepped();
    let terminal = make_mirror_terminal(24, 100, 256);
    let mut source = ConversationSource::new(PanelId(3), PanelKind::Claude);

    feed_lines(
        &terminal,
        &["❯ Check tide-pool", "● Should I edit src/main.rs?", "· Thinking…"],
    );
    let t0 = Instant::now();
    source.update_at(&terminal, harness.worker(), true, true, t0);
    harness.drain_all();
    assert!(source.poll());

    let doc1 = source.current().expect("doc1");
    let sum1 = source.why_summary().expect("sum1");
    assert!(doc1.status.as_ref().is_some_and(StatusLine::is_active_work));
    assert_eq!(sum1.asked, None);

    // Spinner glyph swap keeps the exact same document revision and active state -> same Arc.
    terminal.feed_test_bytes("\x1b[3;1H\x1b[2K✻ Thinking…".as_bytes());
    let t1 = t0 + CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, t1);
    harness.drain_all();
    let _ = source.poll();

    let doc2 = source.current().expect("doc2");
    let sum2 = source.why_summary().expect("sum2");
    assert_eq!(doc2.revision, doc1.revision);
    assert!(doc2.status.as_ref().is_some_and(StatusLine::is_active_work));
    assert!(
        Arc::ptr_eq(&sum1, &sum2),
        "same revision and activity must reuse cached Arc<WhySummary>"
    );

    // Switching only the status line from active to completed flips agent_active -> recomputes.
    terminal.feed_test_bytes("\x1b[3;1H\x1b[2K✻ Worked for 4s".as_bytes());
    let t2 = t1 + CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, t2);
    harness.drain_all();
    assert!(source.poll());

    let doc3 = source.current().expect("doc3");
    let sum3 = source.why_summary().expect("sum3");
    assert!(!doc3.status.as_ref().is_some_and(StatusLine::is_active_work));
    assert!(!Arc::ptr_eq(&sum2, &sum3));
    assert_eq!(
        sum3.asked,
        Some(WhyQuestion {
            text: "Should I edit src/main.rs?".to_owned(),
            kind: WhyQuestionKind::AgentMessage,
        })
    );

    // Part 2: isolate agent_active with an identical revision (build without previous doc -> rev 1).
    let mut fixed_rev_harness =
        ConversationWorker::new_stepped_with_builder(Arc::new(|kind, lines, _prev| document::build(kind, lines, None)));
    let fixed_terminal = make_mirror_terminal(24, 100, 256);
    let mut fixed_source = ConversationSource::new(PanelId(4), PanelKind::Claude);

    feed_lines(
        &fixed_terminal,
        &["❯ Check tide-pool", "● Should I edit src/main.rs?", "· Thinking…"],
    );
    let s0 = Instant::now();
    fixed_source.update_at(&fixed_terminal, fixed_rev_harness.worker(), true, true, s0);
    fixed_rev_harness.drain_all();
    assert!(fixed_source.poll());
    let fdoc1 = fixed_source.current().expect("fdoc1");
    let fsum1 = fixed_source.why_summary().expect("fsum1");
    assert_eq!(fdoc1.revision, 1);
    assert!(fdoc1.status.as_ref().is_some_and(StatusLine::is_active_work));
    assert_eq!(fsum1.asked, None);

    // Same revision (1), same activity (true) -> pointer-equal Arc.
    fixed_terminal.feed_test_bytes("\x1b[3;1H\x1b[2K✻ Thinking…".as_bytes());
    let s1 = s0 + CONVERSATION_MIN_BUILD_INTERVAL;
    fixed_source.update_at(&fixed_terminal, fixed_rev_harness.worker(), true, true, s1);
    fixed_rev_harness.drain_all();
    let _ = fixed_source.poll();
    let fdoc2 = fixed_source.current().expect("fdoc2");
    let fsum2 = fixed_source.why_summary().expect("fsum2");
    assert_eq!(fdoc2.revision, 1);
    assert!(Arc::ptr_eq(&fsum1, &fsum2));

    // Same revision (1), ONLY agent_active flips true -> false -> recomputes new Arc.
    fixed_terminal.feed_test_bytes("\x1b[3;1H\x1b[2K✻ Worked for 4s".as_bytes());
    let s2 = s1 + CONVERSATION_MIN_BUILD_INTERVAL;
    fixed_source.update_at(&fixed_terminal, fixed_rev_harness.worker(), true, true, s2);
    fixed_rev_harness.drain_all();
    let _ = fixed_source.poll();
    let fdoc3 = fixed_source.current().expect("fdoc3");
    let fsum3 = fixed_source.why_summary().expect("fsum3");
    assert_eq!(fdoc3.revision, fdoc1.revision);
    assert!(!fdoc3.status.as_ref().is_some_and(StatusLine::is_active_work));
    assert!(
        !Arc::ptr_eq(&fsum2, &fsum3),
        "agent activity change at the same revision must recompute why summary"
    );
    assert_eq!(
        fsum3.asked,
        Some(WhyQuestion {
            text: "Should I edit src/main.rs?".to_owned(),
            kind: WhyQuestionKind::AgentMessage,
        })
    );

    // Subsequent build at the same revision (1) and new activity (false) hits the updated cache.
    fixed_terminal.feed_test_bytes("\x1b[3;1H\x1b[2K✻ Worked for 4s".as_bytes());
    let s3 = s2 + CONVERSATION_MIN_BUILD_INTERVAL;
    fixed_source.update_at(&fixed_terminal, fixed_rev_harness.worker(), true, true, s3);
    fixed_rev_harness.drain_all();
    let _ = fixed_source.poll();
    let fsum4 = fixed_source.why_summary().expect("fsum4");
    assert!(Arc::ptr_eq(&fsum3, &fsum4));
}

#[test]
fn why_summary_is_none_in_every_fallback_and_after_reset() {
    let mut harness = ConversationWorker::new_stepped();
    let terminal = make_mirror_terminal(24, 100, 256);

    // NotAnAgent fallback.
    let shell_source = ConversationSource::new(PanelId(5), PanelKind::Shell);
    assert_eq!(shell_source.fallback_reason(), Some(ConversationFallback::NotAnAgent));
    assert!(shell_source.why_summary().is_none());

    // NotBuiltYet fallback.
    let mut source = ConversationSource::new(PanelId(6), PanelKind::Claude);
    assert_eq!(source.fallback_reason(), Some(ConversationFallback::NotBuiltYet));
    assert!(source.why_summary().is_none());

    // NoConversationForm fallback.
    feed_lines(&terminal, &["plain output without conversation markers"]);
    let t0 = Instant::now();
    source.update_at(&terminal, harness.worker(), true, true, t0);
    harness.drain_all();
    assert!(source.poll());
    assert_eq!(source.fallback_reason(), Some(ConversationFallback::NoConversationForm));
    assert!(source.current().is_none());
    assert!(source.why_summary().is_none());

    // Valid conversation populates both current() and why_summary().
    terminal.feed_test_bytes("\x1b[2J\x1b[H❯ List files\r\n● Found 3 files in src.".as_bytes());
    let t1 = t0 + CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, t1);
    harness.drain_all();
    assert!(source.poll());
    assert_eq!(source.fallback_reason(), None);
    assert!(source.current().is_some());
    assert!(source.why_summary().is_some());

    // AlternateScreen fallback hides both current() and why_summary().
    terminal.feed_test_bytes(b"\x1b[?1049hfull screen");
    let t2 = t1 + CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, t2);
    assert_eq!(source.fallback_reason(), Some(ConversationFallback::AlternateScreen));
    assert!(source.current().is_none());
    assert!(source.why_summary().is_none());

    // Leaving alternate screen restores both.
    terminal.feed_test_bytes(b"\x1b[?1049l");
    let t3 = t2 + CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, t3);
    assert_eq!(source.fallback_reason(), None);
    assert!(source.current().is_some());
    assert!(source.why_summary().is_some());

    // Transitioning back to NoConversationForm hides why_summary() again.
    terminal.feed_test_bytes(b"\x1b[2J\x1b[3J\x1b[Hplain non-conversation text");
    let t4 = t3 + CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, t4);
    harness.drain_all();
    assert!(source.poll());
    assert_eq!(source.fallback_reason(), Some(ConversationFallback::NoConversationForm));
    assert!(source.current().is_none());
    assert!(source.why_summary().is_none());

    // Rebuild a valid conversation, start an in-flight update, then reset().
    terminal.feed_test_bytes("\x1b[2J\x1b[H❯ Restart check\r\n● Ready.".as_bytes());
    let t5 = t4 + CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, t5);
    harness.drain_all();
    assert!(source.poll());
    assert!(source.why_summary().is_some());

    terminal.feed_test_bytes("\r\n❯ Pending before reset\r\n● In flight.".as_bytes());
    let t6 = t5 + CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&terminal, harness.worker(), true, true, t6);
    assert!(harness.dequeue_next());

    source.reset(Some(harness.worker()));
    assert_eq!(source.fallback_reason(), Some(ConversationFallback::NotBuiltYet));
    assert!(source.current().is_none());
    assert!(source.why_summary().is_none());

    // Finishing the stale pre-reset in-flight build must not repopulate why_summary().
    assert!(harness.finish_in_flight());
    assert!(!source.poll());
    assert!(source.current().is_none());
    assert!(source.why_summary().is_none());
}

#[test]
fn cancel_panel_and_panel_removal_drop_cached_why_summary() {
    let mut harness = ConversationWorker::new_stepped();
    let t0 = Instant::now();

    let term7 = make_mirror_terminal(24, 100, 256);
    feed_lines(&term7, &["❯ Task for panel 7", "● Reply for panel 7."]);
    let mut source7 = ConversationSource::new(PanelId(7), PanelKind::Claude);
    source7.update_at(&term7, harness.worker(), true, true, t0);

    let term9 = make_mirror_terminal(24, 100, 256);
    feed_lines(&term9, &["❯ Task for panel 9", "● Reply for panel 9."]);
    let mut source9 = ConversationSource::new(PanelId(9), PanelKind::Claude);
    source9.update_at(&term9, harness.worker(), true, true, t0);

    harness.drain_all();
    assert!(source7.poll());
    assert!(source9.poll());
    assert!(harness.has_cached_why_summary(PanelId(7)));
    assert!(harness.has_cached_why_summary(PanelId(9)));

    // Keep the Arc alive so a recomputed Arc cannot reuse its heap address.
    let cached_before = source7.why_summary().expect("cached summary for panel 7");

    // 1. Explicit cancel_panel drops only panel 7's cached entry.
    harness.worker().cancel_panel(PanelId(7));
    harness.drain_all();
    assert!(!harness.has_cached_why_summary(PanelId(7)));
    assert!(harness.has_cached_why_summary(PanelId(9)));

    // Rebuilding the exact same content for panel 7 recomputes a distinct Arc.
    let mut rebuilt7 = ConversationSource::new(PanelId(7), PanelKind::Claude);
    rebuilt7.update_at(&term7, harness.worker(), true, true, t0);
    harness.drain_all();
    assert!(rebuilt7.poll());
    let cached_after = rebuilt7.why_summary().expect("rebuilt summary for panel 7");
    assert_eq!(cached_after.as_ref(), cached_before.as_ref());
    assert!(
        !Arc::ptr_eq(&cached_before, &cached_after),
        "rebuild after cancel_panel must not reuse the evicted cached Arc"
    );
    assert!(harness.has_cached_why_summary(PanelId(7)));

    // 2. Panel removal via source.close(worker) drops its cached entry.
    rebuilt7.close(harness.worker());
    harness.drain_all();
    assert!(!harness.has_cached_why_summary(PanelId(7)));

    // 3. Panel removal by dropping ConversationSource while a build is in flight
    //    fails channel delivery and clears the worker cache entry.
    let term8 = make_mirror_terminal(24, 100, 256);
    feed_lines(&term8, &["❯ Task for panel 8", "● Reply for panel 8."]);
    let mut source8 = ConversationSource::new(PanelId(8), PanelKind::Claude);
    source8.update_at(&term8, harness.worker(), true, true, t0);
    harness.drain_all();
    assert!(source8.poll());
    assert!(harness.has_cached_why_summary(PanelId(8)));

    term8.feed_test_bytes("\r\n❯ Second prompt\r\n● Second reply.".as_bytes());
    source8.update_at(
        &term8,
        harness.worker(),
        true,
        true,
        t0 + CONVERSATION_MIN_BUILD_INTERVAL,
    );
    assert!(harness.dequeue_next());
    drop(source8);
    assert!(harness.finish_in_flight());
    assert!(!harness.has_cached_why_summary(PanelId(8)));
    assert!(harness.has_cached_why_summary(PanelId(9)));
}
