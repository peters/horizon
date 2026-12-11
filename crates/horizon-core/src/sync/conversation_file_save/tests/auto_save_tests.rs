use std::time::{Duration, Instant};

use horizon_sync_protocol::{CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES, MAX_CONVERSATION_FILE_BYTES};

use super::super::auto_save::{
    AutoSaveDecision, AutoSaveInput, AutoSavePanelKey, ConversationFileAutoSaveState, MAX_AUTO_SAVE_BYTES_PER_PANEL,
    MAX_AUTO_SAVE_DEDUPE_PER_PANEL, MAX_AUTO_SAVE_TRACKED_PANELS, MAX_AUTO_SAVES_PER_PANEL,
};

fn base_input<'a>(asset_text: &'a str, size_text: &'a str) -> AutoSaveInput<'a> {
    AutoSaveInput {
        auto_save_enabled: true,
        is_mirrored_panel: true,
        supports_conversation_files: true,
        is_sent_file_non_picture: true,
        in_initial_document: false,
        conversation_view_shown: true,
        stream_epoch: 1,
        asset_text,
        size_text,
    }
}

#[test]
fn conversation_file_auto_save_constants_match_protocol_and_design() {
    assert_eq!(CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES, 25 * 1024 * 1024);
    assert_eq!(MAX_AUTO_SAVE_BYTES_PER_PANEL, MAX_CONVERSATION_FILE_BYTES);
    assert_eq!(MAX_AUTO_SAVES_PER_PANEL, 20);
}

#[test]
fn conversation_file_auto_save_returns_no_support_when_preconditions_are_missing() {
    let mut state = ConversationFileAutoSaveState::new();
    let panel = AutoSavePanelKey::new("home-1", "panel-1");
    let t0 = Instant::now();

    let mut local_panel = base_input("notes.md", "1 KB");
    local_panel.is_mirrored_panel = false;
    assert_eq!(state.decide(&panel, &local_panel, t0), AutoSaveDecision::NoSupport);

    let mut unsupported = base_input("notes.md", "1 KB");
    unsupported.supports_conversation_files = false;
    assert_eq!(state.decide(&panel, &unsupported, t0), AutoSaveDecision::NoSupport);

    let mut picture = base_input("diagram.png", "10 KB");
    picture.is_sent_file_non_picture = false;
    assert_eq!(state.decide(&panel, &picture, t0), AutoSaveDecision::NoSupport);
}

#[test]
fn conversation_file_auto_save_refusals_turn_into_offer_download() {
    let mut state = ConversationFileAutoSaveState::new();
    let panel = AutoSavePanelKey::new("home-1", "panel-1");
    let t0 = Instant::now();

    let mut setting_off = base_input("a.txt", "1 KB");
    setting_off.auto_save_enabled = false;
    assert_eq!(state.decide(&panel, &setting_off, t0), AutoSaveDecision::OfferDownload);

    let mut initial_doc = base_input("b.txt", "1 KB");
    initial_doc.in_initial_document = true;
    assert_eq!(state.decide(&panel, &initial_doc, t0), AutoSaveDecision::OfferDownload);

    let mut view_hidden = base_input("c.txt", "1 KB");
    view_hidden.conversation_view_shown = false;
    assert_eq!(state.decide(&panel, &view_hidden, t0), AutoSaveDecision::OfferDownload);

    // When all inputs hold, it saves automatically.
    assert_eq!(
        state.decide(&panel, &base_input("d.txt", "1 KB"), t0),
        AutoSaveDecision::SaveAutomatically
    );
}

#[test]
fn conversation_file_auto_save_dedupes_asset_and_size_pair_per_epoch() {
    let mut state = ConversationFileAutoSaveState::new();
    let panel = AutoSavePanelKey::new("home-1", "panel-1");
    let t0 = Instant::now();

    assert_eq!(
        state.decide(&panel, &base_input("report.pdf", "2 MB"), t0),
        AutoSaveDecision::SaveAutomatically
    );
    // Exact same (asset_text, size_text) in the same epoch -> OfferDownload.
    assert_eq!(
        state.decide(&panel, &base_input("report.pdf", "2 MB"), t0),
        AutoSaveDecision::OfferDownload
    );
    // Different size text -> SaveAutomatically.
    assert_eq!(
        state.decide(&panel, &base_input("report.pdf", "3 MB"), t0),
        AutoSaveDecision::SaveAutomatically
    );
    // Different asset text -> SaveAutomatically.
    assert_eq!(
        state.decide(&panel, &base_input("other.pdf", "2 MB"), t0),
        AutoSaveDecision::SaveAutomatically
    );
}

#[test]
fn conversation_file_auto_save_enforces_20_file_and_256_mib_per_panel_bounds() {
    let mut state = ConversationFileAutoSaveState::new();
    let panel_count = AutoSavePanelKey::new("home-1", "panel-count");
    let t0 = Instant::now();

    for i in 1..=MAX_AUTO_SAVES_PER_PANEL {
        let name = format!("file-{i}.txt");
        assert_eq!(
            state.decide(&panel_count, &base_input(&name, "1 KB"), t0),
            AutoSaveDecision::SaveAutomatically,
            "file #{i} must save automatically"
        );
    }
    // 21st file -> OfferDownload.
    assert_eq!(
        state.decide(&panel_count, &base_input("file-21.txt", "1 KB"), t0),
        AutoSaveDecision::OfferDownload
    );

    // Separate panel tests the 256 MiB cumulative byte bound.
    let panel_bytes = AutoSavePanelKey::new("home-1", "panel-bytes");
    assert_eq!(
        state.decide(&panel_bytes, &base_input("big-1.bin", "200 MB"), t0),
        AutoSaveDecision::SaveAutomatically
    );
    state.record_auto_save_bytes(&panel_bytes, MAX_AUTO_SAVE_BYTES_PER_PANEL - 1, t0);
    // Still 1 byte under 256 MiB -> SaveAutomatically.
    assert_eq!(
        state.decide(&panel_bytes, &base_input("big-2.bin", "1 B"), t0),
        AutoSaveDecision::SaveAutomatically
    );
    state.record_auto_save_bytes(&panel_bytes, 1, t0);
    // Now at exactly 256 MiB -> OfferDownload.
    assert_eq!(
        state.decide(&panel_bytes, &base_input("big-3.bin", "1 B"), t0),
        AutoSaveDecision::OfferDownload
    );
}

#[test]
fn conversation_file_auto_save_new_stream_epoch_resets_dedupe_but_not_per_run_bounds() {
    let mut state = ConversationFileAutoSaveState::new();
    let panel = AutoSavePanelKey::new("home-1", "panel-1");
    let t0 = Instant::now();

    // Save 19 files in epoch 1, including "report.pdf".
    assert_eq!(
        state.decide(&panel, &base_input("report.pdf", "1 MB"), t0),
        AutoSaveDecision::SaveAutomatically
    );
    for i in 2..=19 {
        let name = format!("f-{i}.txt");
        assert_eq!(
            state.decide(&panel, &base_input(&name, "1 KB"), t0),
            AutoSaveDecision::SaveAutomatically
        );
    }
    assert_eq!(
        state.decide(&panel, &base_input("report.pdf", "1 MB"), t0),
        AutoSaveDecision::OfferDownload
    );

    // Move to stream_epoch 2: dedupe resets so ("report.pdf", "1 MB") is allowed once more
    // as the 20th file of the run, and then the 21st file is refused because per-run bounds
    // did NOT reset.
    let mut epoch2_report = base_input("report.pdf", "1 MB");
    epoch2_report.stream_epoch = 2;
    assert_eq!(
        state.decide(&panel, &epoch2_report, t0),
        AutoSaveDecision::SaveAutomatically
    );

    let mut epoch2_extra = base_input("extra.txt", "1 KB");
    epoch2_extra.stream_epoch = 2;
    assert_eq!(state.decide(&panel, &epoch2_extra, t0), AutoSaveDecision::OfferDownload);
}

#[test]
fn conversation_file_auto_save_evicts_least_recently_used_panel_and_bounds_dedupe() {
    let mut state = ConversationFileAutoSaveState::new();
    let base = Instant::now();

    for i in 0..MAX_AUTO_SAVE_TRACKED_PANELS {
        let panel = AutoSavePanelKey::new("home-1", format!("panel-{i}"));
        let t = base + Duration::from_secs(u64::try_from(i).expect("u64"));
        assert_eq!(
            state.decide(&panel, &base_input("same.txt", "1 KB"), t),
            AutoSaveDecision::SaveAutomatically
        );
    }
    assert_eq!(state.tracked_panel_count(), MAX_AUTO_SAVE_TRACKED_PANELS);

    // Touch panel-0 so panel-1 becomes the oldest (least recently used).
    let panel0 = AutoSavePanelKey::new("home-1", "panel-0");
    let t_touch = base + Duration::from_secs(10_000);
    assert_eq!(
        state.decide(&panel0, &base_input("same.txt", "1 KB"), t_touch),
        AutoSaveDecision::OfferDownload
    );

    // Inserting one more panel evicts panel-1 (oldest last_touched), keeping panel-0.
    let overflow = AutoSavePanelKey::new("home-1", "panel-overflow");
    assert_eq!(
        state.decide(
            &overflow,
            &base_input("same.txt", "1 KB"),
            t_touch + Duration::from_secs(1)
        ),
        AutoSaveDecision::SaveAutomatically
    );
    assert_eq!(state.tracked_panel_count(), MAX_AUTO_SAVE_TRACKED_PANELS);

    // panel-0 is still tracked (deduped), while panel-1 was evicted (treated as fresh).
    assert_eq!(
        state.decide(
            &panel0,
            &base_input("same.txt", "1 KB"),
            t_touch + Duration::from_secs(2)
        ),
        AutoSaveDecision::OfferDownload
    );
    let panel1 = AutoSavePanelKey::new("home-1", "panel-1");
    assert_eq!(
        state.decide(
            &panel1,
            &base_input("same.txt", "1 KB"),
            t_touch + Duration::from_secs(3)
        ),
        AutoSaveDecision::SaveAutomatically
    );

    // Constant sanity check for bounded per-panel dedupe queue.
    const { assert!(MAX_AUTO_SAVE_DEDUPE_PER_PANEL >= MAX_AUTO_SAVES_PER_PANEL) };
}
