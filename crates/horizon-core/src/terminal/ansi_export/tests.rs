use alacritty_terminal::term::cell::Hyperlink;

use super::*;
use crate::terminal::SyncMirrorHandle;
use horizon_sync_protocol::{
    EnvelopePayload, PanelMirrorState, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
};

const GUIDE: &str = "https://example.com/guide";

fn linked(uri: &str, text: &str) -> String {
    format!("{}{}{}{}{}", osc8::PREFIX, uri, osc8::ST, text, osc8::CLOSE)
}

fn screen(term: &Terminal) -> Vec<String> {
    term.sync_handle()
        .export_step("home", "panel", &mut GridScrollTracker::default(), (0, 0, 0))
        .2
        .expect("screen")
        .lines
}

#[test]
fn sync_export_groups_link_cells_and_closes_at_soft_wraps_and_style_resets() {
    let (source, _) = Terminal::spawn_synced_mirror(4, 8, 20);
    let input = format!(
        "..\x1b]8;id=home;{GUIDE}\x1b\\12345678\x1b[1;38;2;3;5;7mB\x1b[0mC{}.",
        osc8::CLOSE
    );
    source.sync_handle().feed_test_bytes(input.as_bytes());
    assert_eq!(
        screen(&source),
        [
            format!("..{}", linked(GUIDE, "123456")),
            format!(
                "{}\x1b[0;1;38;2;3;5;7m{}\x1b[0m{}.",
                linked(GUIDE, "78"),
                linked(GUIDE, "B"),
                linked(GUIDE, "C")
            ),
        ]
    );
}

#[test]
fn sync_export_filters_uri_controls_and_drops_oversize_or_concealed_targets() {
    let (source, _) = Terminal::spawn_synced_mirror(3, 32, 20);
    source.sync_handle().feed_test_bytes(b"abc ");
    {
        let mut term = source.term.lock();
        let row = &mut term.grid_mut()[Line(0)];
        for (col, uri) in [
            (0, "https://exa\rmple.com/\x1bguide\u{85}".into()),
            (1, format!("{GUIDE}{}", "é".repeat(1024))),
            (2, GUIDE.into()),
            (3, GUIDE.into()),
            (4, format!("{GUIDE}{}", "é".repeat(1024))),
        ] {
            row[Column(col)].set_hyperlink(Some(Hyperlink::new(None::<String>, uri)));
        }
        row[Column(2)].flags.insert(F::HIDDEN);
    }
    assert_eq!(
        screen(&source),
        [format!("{}b {}", linked(GUIDE, "a"), linked(GUIDE, " "))]
    );
}

#[test]
fn sync_export_keeps_all_screen_text_when_links_fill_the_line_or_snapshot_budget() {
    let (source, _) = Terminal::spawn_synced_mirror(150, 6, 20);
    let large = format!("https://example.com/{}", "u".repeat(2027));
    let other = format!("{large}2");
    let line = format!("{}{}!", linked(&large, "A"), linked(&other, "B"));
    let input = vec![line; 150].join("\r\n");
    source.sync_handle().feed_test_bytes(input.as_bytes());
    let lines = screen(&source);
    assert_eq!(lines.len(), 150);
    assert_eq!(lines[0], format!("{}B!", linked(&large, "A")));
    assert_eq!(lines.last().map(String::as_str), Some("AB!"));
    assert!(lines.iter().all(|l| l == "AB!" || l == &lines[0]));
    assert!(lines.iter().map(String::len).sum::<usize>() <= MAX_BATCH_ANSI_BYTES);
}

fn on_wire(payload: EnvelopePayload) -> EnvelopePayload {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    decode_and_sanitize_envelope(&bytes)
        .expect("decode")
        .payload
        .expect("payload")
}

fn publish(
    source: &SyncTerminalHandle,
    tracker: &mut GridScrollTracker,
    sent: &mut (u64, u64, u64),
    state: &mut PanelMirrorState,
    driver: &SyncMirrorHandle,
) {
    let (batches, line_no, snap) = source.export_step("home", "panel", tracker, *sent);
    for batch in batches {
        let EnvelopePayload::LineLogBatch(clean) = on_wire(EnvelopePayload::LineLogBatch(batch)) else {
            panic!("batch")
        };
        let _ = state.apply_line_log_batch(&clean);
    }
    let EnvelopePayload::ScreenSnapshot(clean) = on_wire(EnvelopePayload::ScreenSnapshot(snap.expect("screen"))) else {
        panic!("snapshot")
    };
    *sent = (tracker.epoch, line_no, clean.screen_rev);
    let _ = state.apply_screen_snapshot(&clean);
    assert!(driver.apply_mirror_state(state));
}

#[test]
fn sync_mirror_click_targets_follow_snapshots_repaints_and_scrollback_batches() {
    let (source, _) = Terminal::spawn_synced_mirror(2, 20, 20);
    let (mut mirror, driver) = Terminal::spawn_synced_mirror(2, 20, 20);
    let source = source.sync_handle();
    let mut tracker = GridScrollTracker::default();
    let mut sent = (0, 0, 0);
    let mut state = PanelMirrorState::new("home", "panel");
    let other = "mailto:guide@example.com";
    for uri in [GUIDE, other] {
        source.feed_test_bytes(format!("\rSee {} now", linked(uri, "界 Guide")).as_bytes());
        publish(&source, &mut tracker, &mut sent, &mut state, &driver);
        assert_eq!(mirror.clickable_at_point(0, 5).as_deref(), Some(uri)); // wide glyph spacer
        assert_eq!(mirror.hyperlink_at_point(0, 8).as_deref(), Some(uri));
        assert!(!mirror.has_hyperlink_at_point(0, 3));
        assert!(!mirror.has_hyperlink_at_point(0, 12));
    }
    source.feed_test_bytes(b"\r\nNext\r\nLast");
    publish(&source, &mut tracker, &mut sent, &mut state, &driver);
    assert_eq!(state.scrollback().len(), 1);
    assert!(!mirror.has_hyperlink_at_point(0, 5));
    mirror.set_scrollback(1);
    assert_eq!(mirror.hyperlink_at_point(0, 8).as_deref(), Some(other));
    assert!(!mirror.has_hyperlink_at_point(1, 0));
}

#[test]
fn sync_output_search_newest_hit_visits_at_most_one_slice_and_one_lock() {
    let newest = "/home/demo/tide-pool/screens/newest-shot.png";
    let wrapped = "/home/demo/tide-pool/very-long-folder-name/another-long-folder/final-screenshot.png";
    let cols = 60u16;
    let (term, _mirror) = Terminal::spawn_synced_mirror(24, cols, 4_000);
    let handle = term.sync_handle();

    let mut payload = String::new();
    for i in 0..3_000 {
        let _ = std::fmt::Write::write_fmt(&mut payload, format_args!("log line {i:05} filler text\r\n"));
    }
    let prefix = "  See ";
    let split = usize::from(cols) - prefix.len();
    payload.push_str(prefix);
    payload.push_str(&wrapped[..split]);
    payload.push_str("\r\n  ");
    payload.push_str(&wrapped[split..]);
    payload.push_str("\r\nnewest: ");
    payload.push_str(newest);
    payload.push_str("\r\n");
    handle.feed_test_bytes(payload.as_bytes());

    let (found_plain, plain_stats) = handle.contains_output_text_with_stats(newest);
    assert!(found_plain);
    assert_eq!(plain_stats.lock_acquisitions, 1);
    assert!(
        plain_stats.rows_visited <= output_search::OUTPUT_SEARCH_SLICE_ROWS,
        "newest plain hit visited {} rows, expected <= {}",
        plain_stats.rows_visited,
        output_search::OUTPUT_SEARCH_SLICE_ROWS
    );

    let (found_wrapped, wrapped_stats) = handle.contains_output_text_with_stats(wrapped);
    assert!(found_wrapped);
    assert_eq!(wrapped_stats.lock_acquisitions, 1);
    assert!(
        wrapped_stats.rows_visited <= output_search::OUTPUT_SEARCH_SLICE_ROWS,
        "newest wrapped hit visited {} rows, expected <= {}",
        wrapped_stats.rows_visited,
        output_search::OUTPUT_SEARCH_SLICE_ROWS
    );
}

#[test]
fn sync_output_search_releases_lock_between_slices_and_handles_slice_boundary_wraps() {
    let oldest = "/home/demo/tide-pool/screens/oldest-shot.png";
    let missing = "/home/demo/tide-pool/screens/missing-shot.png";
    let boundary_wrapped = "/home/demo/tide-pool/slice-boundary-folder-name/another-segment/boundary-shot.png";
    let cols = 50u16;
    let (term, _mirror) = Terminal::spawn_synced_mirror(20, cols, 2_000);
    let handle = term.sync_handle();

    let mut payload = String::new();
    payload.push_str("oldest: ");
    payload.push_str(oldest);
    payload.push_str("\r\n");
    for i in 0..1_200 {
        let _ = std::fmt::Write::write_fmt(&mut payload, format_args!("older {i:04}\r\n"));
    }
    // Place a hard-wrapped path right at the 256-row slice boundary from the bottom.
    let prefix = "  See ";
    let split = usize::from(cols) - prefix.len();
    payload.push_str(prefix);
    payload.push_str(&boundary_wrapped[..split]);
    payload.push_str("\r\n  ");
    payload.push_str(&boundary_wrapped[split..]);
    payload.push_str("\r\n");
    for i in 0..(output_search::OUTPUT_SEARCH_SLICE_ROWS - 1) {
        let _ = std::fmt::Write::write_fmt(&mut payload, format_args!("newer {i:04}\r\n"));
    }
    handle.feed_test_bytes(payload.as_bytes());

    let (found_boundary, _) = handle.contains_output_text_with_stats(boundary_wrapped);
    assert!(found_boundary, "hard-wrapped path crossing slice boundary must match");

    let (found_oldest, oldest_stats) = handle.contains_output_text_with_stats(oldest);
    assert!(found_oldest);
    assert!(
        oldest_stats.lock_acquisitions >= 5,
        "expected lock release between slices, got {} acquisitions",
        oldest_stats.lock_acquisitions
    );

    let (found_missing, miss_stats) = handle.contains_output_text_with_stats(missing);
    assert!(!found_missing);
    assert!(miss_stats.lock_acquisitions >= 5);
    assert!(miss_stats.rows_visited <= output_search::MAX_OUTPUT_SEARCH_ROWS);
}
