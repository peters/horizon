mod mode_label;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use horizon_conversation::{AgentInputField, AgentKind, BlockBody, InterruptMarkerKind, document};

use super::super::{
    CONVERSATION_MIN_BUILD_INTERVAL, CONVERSATION_WORKER_QUEUE_LIMIT, ConversationFallback, ConversationSource,
    ConversationWorker, agent_kind_for_panel,
};
use super::{feed_lines, make_mirror_terminal, wait_until};
use crate::panel::{PanelId, PanelKind};

#[test]
fn agent_kind_mapping_and_fallback_states() {
    for (panel_kind, expected) in [
        (PanelKind::Claude, Some(AgentKind::Claude)),
        (PanelKind::Codex, Some(AgentKind::Codex)),
        (PanelKind::OpenCode, Some(AgentKind::OpenCode)),
        (PanelKind::Agy, Some(AgentKind::Agy)),
        (PanelKind::KiloCode, Some(AgentKind::KiloCode)),
        (PanelKind::Pi, Some(AgentKind::Pi)),
        (PanelKind::Grok, Some(AgentKind::Grok)),
        (PanelKind::Shell, None),
        (PanelKind::Ssh, None),
        (PanelKind::Command, None),
        (PanelKind::Browser, None),
        (PanelKind::Device, None),
    ] {
        assert_eq!(agent_kind_for_panel(panel_kind), expected);
        assert_eq!(panel_kind.conversation_agent_kind(), expected);
    }

    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(24, 100, 256);

    // Non-agent panel -> NotAnAgent, never starts worker.
    let mut shell_source = ConversationSource::new(PanelId(1), PanelKind::Shell);
    assert_eq!(shell_source.fallback_reason(), Some(ConversationFallback::NotAnAgent));
    assert!(shell_source.current().is_none());
    shell_source.update(&terminal, &worker, true, true);
    assert!(!worker.is_running());

    // Agent panel not visible or not in conversation view -> NotBuiltYet, never builds.
    let mut claude_source = ConversationSource::new(PanelId(2), PanelKind::Claude);
    assert_eq!(claude_source.fallback_reason(), Some(ConversationFallback::NotBuiltYet));
    claude_source.update(&terminal, &worker, false, true);
    claude_source.update(&terminal, &worker, true, false);
    assert!(!worker.is_running());

    // Plain non-conversation text -> NoConversationForm.
    feed_lines(&terminal, &["plain output with no prompt markers"]);
    let t0 = Instant::now();
    claude_source.update_at(&terminal, &worker, true, true, t0);
    wait_until(
        || {
            claude_source.poll();
            claude_source.fallback_reason() == Some(ConversationFallback::NoConversationForm)
        },
        "expected NoConversationForm",
    );
    assert!(claude_source.current().is_none());
    assert_eq!(claude_source.process_life(), crate::AgentProcessLife::Alive);

    // Valid Claude conversation -> current() returns Some(doc), fallback_reason() is None.
    feed_lines(&terminal, &["", "❯ List files", "● Found 3 files in src."]);
    let t1 = t0 + CONVERSATION_MIN_BUILD_INTERVAL;
    claude_source.update_at(&terminal, &worker, true, true, t1);
    wait_until(
        || {
            claude_source.poll();
            claude_source.current().is_some()
        },
        "expected parsed conversation document",
    );
    assert_eq!(claude_source.fallback_reason(), None);
    let doc = claude_source.current().expect("conversation document");
    assert!(doc.blocks.iter().any(|b| matches!(b.body, BlockBody::Person(_))));
    assert!(doc.blocks.iter().any(|b| matches!(b.body, BlockBody::Agent(_))));

    // Enter alternate screen -> AlternateScreen fallback immediately, current() is None.
    terminal.feed_test_bytes(b"\x1b[?1049hfull screen");
    let t2 = t1 + CONVERSATION_MIN_BUILD_INTERVAL;
    claude_source.update_at(&terminal, &worker, true, true, t2);
    assert!(claude_source.is_alternate_screen());
    assert_eq!(
        claude_source.fallback_reason(),
        Some(ConversationFallback::AlternateScreen)
    );
    assert!(claude_source.current().is_none());

    // Leave alternate screen -> resumes conversation view.
    terminal.feed_test_bytes(b"\x1b[?1049l");
    let t3 = t2 + CONVERSATION_MIN_BUILD_INTERVAL;
    claude_source.update_at(&terminal, &worker, true, true, t3);
    assert!(!claude_source.is_alternate_screen());
    assert_eq!(claude_source.fallback_reason(), None);
    assert!(claude_source.current().is_some());

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn coalescing_limits_100_change_notices_to_a_handful_of_builds_and_repaints_only_on_change() {
    let build_count = Arc::new(AtomicUsize::new(0));
    let build_count_worker = Arc::clone(&build_count);
    let worker = ConversationWorker::with_builder(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        Arc::new(move |kind, lines, prev| {
            build_count_worker.fetch_add(1, Ordering::Relaxed);
            document::build(kind, lines, prev)
        }),
    );

    let repaints = Arc::new(AtomicUsize::new(0));
    let repaints_hook = Arc::clone(&repaints);
    let terminal = make_mirror_terminal(24, 100, 512);
    let mut source = ConversationSource::new(PanelId(10), PanelKind::Claude).with_repaint_hook(Arc::new(move || {
        repaints_hook.fetch_add(1, Ordering::Relaxed);
    }));

    // 100 change notices spaced 1 ms apart (100 ms total) with 50 ms min interval
    // must produce at most 3 builds (at t=0, t=50ms, t=100ms).
    let base_time = Instant::now();
    for i in 0..100u64 {
        let text = format!("\x1b[2J\x1b[H❯ Question\r\n● Answer chunk {i}");
        terminal.feed_test_bytes(text.as_bytes());
        source.update_at(&terminal, &worker, true, true, base_time + Duration::from_millis(i));
    }
    // Final flush after the last throttle window expires.
    let delay = source.next_rebuild_delay(base_time + Duration::from_millis(99));
    assert!(delay.is_some(), "throttled update must report pending rebuild delay");
    source.update_at(
        &terminal,
        &worker,
        true,
        true,
        base_time + Duration::from_millis(99) + delay.expect("delay"),
    );

    wait_until(
        || {
            source.poll();
            source.current().is_some_and(|doc| {
                doc.blocks.iter().any(|b| match &b.body {
                    BlockBody::Agent(nodes) => format!("{nodes:?}").contains("Answer chunk 99"),
                    _ => false,
                })
            })
        },
        "final chunk must be built",
    );

    let total_builds = build_count.load(Ordering::Relaxed);
    assert!(
        (1..=4).contains(&total_builds),
        "100 rapid notices should coalesce to at most 4 builds, got {total_builds}"
    );
    wait_until(
        || repaints.load(Ordering::Acquire) >= 1,
        "at least one repaint requested",
    );

    // A spinner-only status change produces an identical document revision -> no new repaint.
    let spin_repaints = Arc::new(AtomicUsize::new(0));
    let spin_repaints_hook = Arc::clone(&spin_repaints);
    let spin_terminal = make_mirror_terminal(24, 100, 256);
    let mut spin_source =
        ConversationSource::new(PanelId(11), PanelKind::Claude).with_repaint_hook(Arc::new(move || {
            spin_repaints_hook.fetch_add(1, Ordering::Release);
        }));

    let t_spin1 = base_time + Duration::from_secs(1);
    spin_terminal.feed_test_bytes(b"\x1b[2J\x1b[H\xe2\x9d\xaf Hello\r\n\xc2\xb7 Thinking\xe2\x80\xa6");
    spin_source.update_at(&spin_terminal, &worker, true, true, t_spin1);
    wait_until(
        || {
            spin_source.poll();
            spin_repaints.load(Ordering::Acquire) == 1
                && spin_source
                    .current()
                    .and_then(|d| d.status.as_ref().map(|s| s.text.clone()))
                    .as_deref()
                    == Some("Thinking…")
        },
        "first spinner status built and repainted once",
    );

    let t_spin2 = t_spin1 + CONVERSATION_MIN_BUILD_INTERVAL;
    let prev_builds = build_count.load(Ordering::Relaxed);
    // Overwrite only the status row in place (as a live agent spinner does).
    spin_terminal.feed_test_bytes(b"\x1b[2;1H\x1b[2K\xe2\x9c\xbb Thinking\xe2\x80\xa6");
    spin_source.update_at(&spin_terminal, &worker, true, true, t_spin2);
    wait_until(
        || build_count.load(Ordering::Relaxed) > prev_builds,
        "second spinner build completed",
    );
    let _ = spin_source.poll();
    assert_eq!(
        spin_repaints.load(Ordering::Acquire),
        1,
        "unchanged document revision must not request a repaint"
    );

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn an_unchanged_document_asks_for_a_frame_one_time_for_a_caller_that_waits() {
    let worker = ConversationWorker::with_builder(CONVERSATION_WORKER_QUEUE_LIMIT, Arc::new(document::build));
    let repaints = Arc::new(AtomicUsize::new(0));
    let hook = Arc::clone(&repaints);
    let terminal = make_mirror_terminal(24, 100, 256);
    let mut source = ConversationSource::new(PanelId(12), PanelKind::Claude).with_repaint_hook(Arc::new(move || {
        hook.fetch_add(1, Ordering::Release);
    }));

    terminal.feed_test_bytes("❯ Hello\r\n".as_bytes());
    // The first read is a change. The later reads change only the spinner glyph.
    let mut now = Instant::now();
    for (glyph, waits, expected) in [("·", false, 1), ("✻", false, 1), ("·", true, 2), ("✻", false, 2)] {
        terminal.feed_test_bytes(format!("\x1b[2;1H\x1b[2K{glyph} Thinking…").as_bytes());
        if waits {
            source.repaint_when_read();
        }
        source.update_at(&terminal, &worker, true, true, now);
        assert!(worker.wait_until_idle(Duration::from_secs(5)));
        let _ = source.poll();
        assert!(source.is_settled(&terminal));
        assert_eq!(repaints.load(Ordering::Acquire), expected);
        now += CONVERSATION_MIN_BUILD_INTERVAL;
    }

    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn ui_calls_never_block_and_close_or_drop_during_slow_build_returns_immediately() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
    let worker_calls = Arc::new(AtomicUsize::new(0));
    let worker_calls_bg = Arc::clone(&worker_calls);

    let worker = ConversationWorker::with_builder(
        CONVERSATION_WORKER_QUEUE_LIMIT,
        Arc::new(move |kind, lines, prev| {
            let call = worker_calls_bg.fetch_add(1, Ordering::Relaxed);
            if call == 0 {
                let _ = started_tx.send(());
                let rx = release_rx.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
            document::build(kind, lines, prev)
        }),
    );

    // Safety release thread per docs/architecture/ui-thread.md so the test can never hang.
    let (signal_tx, signal_rx) = mpsc::channel::<()>();
    let release_thread = std::thread::spawn(move || {
        let _ = signal_rx.recv_timeout(Duration::from_secs(10));
        let _ = release_tx.send(());
    });

    let repainted_after_close = Arc::new(AtomicBool::new(false));
    let repainted_flag = Arc::clone(&repainted_after_close);
    let terminal = make_mirror_terminal(24, 100, 256);
    feed_lines(&terminal, &["❯ First", "● Answer"]);

    let mut source = ConversationSource::new(PanelId(42), PanelKind::Claude).with_repaint_hook(Arc::new(move || {
        repainted_flag.store(true, Ordering::Release);
    }));

    let t0 = Instant::now();
    source.update_at(&terminal, &worker, true, true, t0);
    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("worker started slow build");

    // While build #1 is blocked in the worker, repeated UI updates and polls must return immediately.
    let ui_start = Instant::now();
    for step in 1..=10u64 {
        feed_lines(&terminal, &["❯ First", &format!("● Answer {step}")]);
        source.update_at(
            &terminal,
            &worker,
            true,
            true,
            t0 + CONVERSATION_MIN_BUILD_INTERVAL * u32::try_from(step).expect("u32"),
        );
        assert!(!source.poll());
    }
    let ui_elapsed = ui_start.elapsed();

    // Closing the source and dropping the worker during the slow build must not block.
    let close_start = Instant::now();
    source.close(&worker);
    drop(source);
    drop(worker);
    let close_elapsed = close_start.elapsed();

    // Release the blocked worker before assertions so teardown always completes.
    let _ = signal_tx.send(());
    release_thread.join().expect("release thread exited");

    assert!(
        ui_elapsed < Duration::from_millis(500),
        "UI calls blocked during slow worker: {ui_elapsed:?}"
    );
    assert!(
        close_elapsed < Duration::from_millis(500),
        "close/drop blocked during slow worker: {close_elapsed:?}"
    );
    assert!(
        !repainted_after_close.load(Ordering::Acquire),
        "closed panel must not receive repaint after in-flight build completes"
    );
}

#[test]
fn bounded_worker_queue_refuses_excess_distinct_panels() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
    let first = Arc::new(AtomicBool::new(true));

    let worker = ConversationWorker::with_builder(
        2,
        Arc::new(move |kind, lines, prev| {
            if first.swap(false, Ordering::AcqRel) {
                let _ = started_tx.send(());
                let rx = release_rx.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
            document::build(kind, lines, prev)
        }),
    );

    let (signal_tx, signal_rx) = mpsc::channel::<()>();
    let release_thread = std::thread::spawn(move || {
        let _ = signal_rx.recv_timeout(Duration::from_secs(10));
        let _ = release_tx.send(());
    });

    let terminal = make_mirror_terminal(24, 100, 256);
    feed_lines(&terminal, &["❯ Q", "● A"]);
    let now = Instant::now();

    // Panel 1 occupies the worker thread; panels 2 and 3 fill the 2-slot queue;
    // panel 4 is refused until the queue drains and remembers its pending generation.
    let mut s1 = ConversationSource::new(PanelId(1), PanelKind::Claude);
    let mut s2 = ConversationSource::new(PanelId(2), PanelKind::Claude);
    let mut s3 = ConversationSource::new(PanelId(3), PanelKind::Claude);
    let mut s4 = ConversationSource::new(PanelId(4), PanelKind::Claude);

    s1.update_at(&terminal, &worker, true, true, now);
    started_rx.recv_timeout(Duration::from_secs(2)).expect("worker busy");

    s2.update_at(&terminal, &worker, true, true, now);
    s3.update_at(&terminal, &worker, true, true, now);
    s4.update_at(&terminal, &worker, true, true, now);
    let refused_pending = s4.next_rebuild_delay(now).is_some();

    let _ = signal_tx.send(());
    release_thread.join().expect("release thread exited");

    assert!(refused_pending, "panel 4 must stay pending when queue is full");
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

fn worker_equivalence_revisions() -> Vec<Vec<String>> {
    let border = "─".repeat(60);
    let mut base_turns: Vec<String> = vec![
        " ▐▛███▜▌   Claude Code v2.1.337".to_owned(),
        "▝▜██████▀  Opus 5.5 with medium effort · Claude Ultra".to_owned(),
        String::new(),
    ];
    for t in 0..24usize {
        base_turns.push(format!("❯ Question {t} about tide-pool"));
        base_turns.push(String::new());
        base_turns.push(format!("● Answer {t} with details for tide-pool."));
        base_turns.push(String::new());
    }

    let mut rev0 = base_turns.clone();
    rev0.extend([
        border.clone(),
        "❯ ".to_owned(),
        border.clone(),
        "  ? for shortcuts".to_owned(),
    ]);

    let mut rev1 = base_turns.clone();
    rev1.extend([
        "❯ Follow-up prompt".to_owned(),
        String::new(),
        "● Streaming reply line 1.".to_owned(),
        String::new(),
        border.clone(),
        "❯ restored draft after stop".to_owned(),
        border.clone(),
        "  ? for shortcuts".to_owned(),
    ]);

    let mut rev2 = base_turns.clone();
    rev2.extend([
        "❯ Follow-up prompt".to_owned(),
        String::new(),
        "● Streaming reply line 1.".to_owned(),
        String::new(),
        border.clone(),
        "❯ ".to_owned(),
        border.clone(),
        "  ? for shortcuts".to_owned(),
    ]);

    let mut rev3 = base_turns.clone();
    rev3.extend([
        "❯ Follow-up prompt".to_owned(),
        String::new(),
        "● Streaming reply line 1.".to_owned(),
        String::new(),
        "\x1b[38;2;153;153;153m∷\x1b[39m \x1b[3m\x1b[38;2;153;153;153mInterrupted · What should Claude do instead?\x1b[0m"
            .to_owned(),
        String::new(),
        border.clone(),
        "❯ ".to_owned(),
        border.clone(),
        "  ? for shortcuts".to_owned(),
    ]);

    let mut rev4 = base_turns;
    rev4.extend([
        "❯ Follow-up prompt".to_owned(),
        String::new(),
        "● Streaming reply line 1.".to_owned(),
        String::new(),
        "❯ /model".to_owned(),
        "  ⎿  Set model to sonnet (Sonnet 5.1)".to_owned(),
        String::new(),
        border.clone(),
        "❯ ".to_owned(),
        border,
        "  ? for shortcuts".to_owned(),
    ]);

    vec![rev0, rev1, rev2, rev3, rev4]
}

#[test]
fn worker_incremental_and_full_outputs_match_every_revision() {
    use super::super::extract::extract_grid_snapshot;
    use super::super::scroll_tracker::ConversationScrollTracker;
    use super::super::worker::BuildRequest;

    let inc_worker = ConversationWorker::new();
    let full_worker = ConversationWorker::with_builder(CONVERSATION_WORKER_QUEUE_LIMIT, Arc::new(document::build));
    let revisions = worker_equivalence_revisions();

    let mut saw_non_empty = false;
    let mut saw_empty_after_non_empty = false;
    let mut saw_interrupt_marker = false;
    let mut saw_model_change = false;
    let mut prev_model = None;
    let inc_repaints = Arc::new(AtomicUsize::new(0));
    let full_repaints = Arc::new(AtomicUsize::new(0));

    for (seq, lines) in revisions.iter().enumerate() {
        let terminal = make_mirror_terminal(24, 100, 512);
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        feed_lines(&terminal, &refs);

        let mut t_inc = ConversationScrollTracker::default();
        let mut t_full = ConversationScrollTracker::default();
        let snap_inc = extract_grid_snapshot(&terminal, &mut t_inc);
        let snap_full = extract_grid_snapshot(&terminal, &mut t_full);

        let (inc_tx, inc_rx) = mpsc::channel();
        let (full_tx, full_rx) = mpsc::channel();
        let request_seq = (seq + 1) as u64;
        let inc_repaints_hook = Arc::clone(&inc_repaints);
        let full_repaints_hook = Arc::clone(&full_repaints);
        assert!(inc_worker.submit(BuildRequest {
            panel_id: PanelId(10),
            request_seq,
            agent_kind: AgentKind::Claude,
            snapshot: snap_inc,
            reply_tx: inc_tx,
            repaint: Some(Arc::new(move || {
                inc_repaints_hook.fetch_add(1, Ordering::Release);
            })),
        }));
        assert!(full_worker.submit(BuildRequest {
            panel_id: PanelId(10),
            request_seq,
            agent_kind: AgentKind::Claude,
            snapshot: snap_full,
            reply_tx: full_tx,
            repaint: Some(Arc::new(move || {
                full_repaints_hook.fetch_add(1, Ordering::Release);
            })),
        }));

        let inc_out = inc_rx.recv_timeout(Duration::from_secs(5)).expect("inc worker reply");
        let full_out = full_rx.recv_timeout(Duration::from_secs(5)).expect("full worker reply");

        assert_eq!(inc_out.document, full_out.document, "document diverged at rev {seq}");
        assert_eq!(
            inc_out.model_info, full_out.model_info,
            "model_info diverged at rev {seq}"
        );
        assert_eq!(
            inc_out.interrupt_marker, full_out.interrupt_marker,
            "interrupt_marker diverged at rev {seq}"
        );
        assert_eq!(inc_out.controls, full_out.controls, "controls diverged at rev {seq}");
        assert_eq!(inc_out.changed, full_out.changed, "changed flag diverged at rev {seq}");
        assert!(inc_out.changed, "expected changed=true at rev {seq}");

        if matches!(inc_out.controls.input_field, AgentInputField::NonEmpty { .. }) {
            saw_non_empty = true;
        } else if saw_non_empty && inc_out.controls.input_field == AgentInputField::Empty {
            saw_empty_after_non_empty = true;
        }
        if inc_out
            .interrupt_marker
            .is_some_and(|marker| marker.kind == InterruptMarkerKind::StreamInterrupted)
        {
            saw_interrupt_marker = true;
        }
        if prev_model.is_some() && prev_model != inc_out.model_info {
            saw_model_change = true;
        }
        prev_model = inc_out.model_info;
    }

    assert!(saw_non_empty, "expected NonEmpty input_field transition");
    assert!(saw_empty_after_non_empty, "expected Empty after NonEmpty transition");
    assert!(saw_interrupt_marker, "expected StreamInterrupted marker transition");
    assert!(saw_model_change, "expected model_info change transition");
    assert!(inc_worker.shutdown_and_wait(Duration::from_secs(2)));
    assert!(full_worker.shutdown_and_wait(Duration::from_secs(2)));
    assert_eq!(
        inc_repaints.load(Ordering::Acquire),
        revisions.len(),
        "incremental worker must invoke repaint hook for every changed revision"
    );
    assert_eq!(
        full_repaints.load(Ordering::Acquire),
        revisions.len(),
        "full worker must invoke repaint hook for every changed revision"
    );
}

#[test]
fn wait_until_idle_waits_for_trailing_repaint_hook_after_reply_delivery() {
    use super::super::extract::extract_grid_snapshot;
    use super::super::scroll_tracker::ConversationScrollTracker;
    use super::super::worker::BuildRequest;

    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(24, 100, 256);
    feed_lines(
        &terminal,
        &["\u{276f} Check harbour status.", "\u{23fa} All clear.", "\u{276f} "],
    );
    let mut tracker = ConversationScrollTracker::default();
    let snapshot = extract_grid_snapshot(&terminal, &mut tracker);

    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let hook_done = Arc::new(AtomicBool::new(false));
    let hook_done_worker = Arc::clone(&hook_done);
    let release_rx = std::sync::Mutex::new(release_rx);

    let (reply_tx, reply_rx) = mpsc::channel();
    assert!(worker.submit(BuildRequest {
        panel_id: PanelId(42),
        request_seq: 1,
        agent_kind: AgentKind::Claude,
        snapshot,
        reply_tx,
        repaint: Some(Arc::new(move || {
            let _ = entered_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv_timeout(Duration::from_secs(5));
            hook_done_worker.store(true, Ordering::Release);
        })),
    }));

    // The build outcome is delivered before the trailing repaint hook finishes.
    let outcome = reply_rx.recv_timeout(Duration::from_secs(5)).expect("build outcome");
    assert!(outcome.changed);
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("repaint hook entered");
    assert!(
        !worker.wait_until_idle(Duration::from_millis(20)),
        "worker must not report idle while trailing repaint hook is still running"
    );

    release_tx.send(()).expect("release repaint hook");
    assert!(
        worker.wait_until_idle(Duration::from_secs(5)),
        "worker must report idle once trailing repaint hook returns"
    );
    assert!(
        hook_done.load(Ordering::Acquire),
        "trailing repaint hook must have completed before wait_until_idle returned"
    );
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}
