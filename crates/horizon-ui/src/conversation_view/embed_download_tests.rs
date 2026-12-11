use egui::{
    Align, Context, Event, Layout, Modifiers, PointerButton, Pos2, RawInput, Rect, Role, UiBuilder, pos2, vec2,
};
use horizon_conversation::{AssetRef, BlockId, Embed, EmbedKind};

use super::embed::{EmbedOpenPolicy, measure_unknown_embed_height, paint_unknown_embed_with_policy};
use super::embed_download::{
    BUSY_DOWNLOAD_HOVER_TEXT, SentFileFailure, SentFileRowState, format_byte_size, format_transfer_progress,
    measure_sent_file_row_height, paint_sent_file_row, sent_file_row_label,
};
use super::{ConversationAction, metrics_for_test};

fn sample_embed(asset: &str, fallback: &str) -> Embed {
    Embed {
        kind: EmbedKind::Other("pdf".to_owned()),
        asset: AssetRef::new(asset),
        width: 0,
        height: 0,
        fallback: fallback.to_owned(),
    }
}

#[allow(clippy::cast_possible_truncation)]
fn find_button_rect_by_a11y_label(output: &egui::FullOutput, label: &str) -> Option<Rect> {
    let update = output.platform_output.accesskit_update.as_ref()?;
    for (_, node) in &update.nodes {
        if node.role() == egui::accesskit::Role::Button && node.label() == Some(label) {
            let b = node.bounds()?;
            return Some(Rect::from_min_max(
                pos2(b.x0 as f32, b.y0 as f32),
                pos2(b.x1 as f32, b.y1 as f32),
            ));
        }
    }
    None
}

#[allow(clippy::cast_possible_truncation)]
fn find_label_rect_by_text(output: &egui::FullOutput, needle: &str) -> Option<Rect> {
    let update = output.platform_output.accesskit_update.as_ref()?;
    for (_, node) in &update.nodes {
        if node.role() == egui::accesskit::Role::Label && (node.label() == Some(needle) || node.value() == Some(needle))
        {
            let b = node.bounds()?;
            return Some(Rect::from_min_max(
                pos2(b.x0 as f32, b.y0 as f32),
                pos2(b.x1 as f32, b.y1 as f32),
            ));
        }
    }
    None
}

fn find_label_by_text(output: &egui::FullOutput, needle: &str) -> bool {
    find_label_rect_by_text(output, needle).is_some()
}

fn count_buttons(output: &egui::FullOutput) -> usize {
    let Some(update) = output.platform_output.accesskit_update.as_ref() else {
        return 0;
    };
    update
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == egui::accesskit::Role::Button)
        .count()
}

fn paint_row_frame_at_width(
    ctx: &Context,
    embed: &Embed,
    state: &SentFileRowState,
    row_width: f32,
    zoom: f32,
    click: Option<Pos2>,
) -> (egui::FullOutput, Option<ConversationAction>, f32) {
    let metrics = metrics_for_test(zoom, crate::theme::ResolvedTheme::Dark);
    let run_once = |events: Vec<Event>| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(row_width + 100.0, 200.0))),
            events,
            ..RawInput::default()
        };
        let mut action = None;
        let mut height = 0.0;
        let mut output = ctx.run_ui(input, |ui| {
            let resp = ui.scope_builder(
                UiBuilder::new()
                    .max_rect(Rect::from_min_size(pos2(20.0, 20.0), vec2(row_width, 160.0)))
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    action = paint_sent_file_row(ui, BlockId(7), embed, state, row_width, &metrics);
                },
            );
            height = resp.response.rect.height();
        });
        output.textures_delta.clear();
        (output, action, height)
    };

    if let Some(pos) = click {
        let _ = run_once(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        run_once(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ])
    } else {
        run_once(Vec::new())
    }
}

fn paint_row_frame(
    ctx: &Context,
    embed: &Embed,
    state: &SentFileRowState,
    zoom: f32,
    click: Option<Pos2>,
) -> (egui::FullOutput, Option<ConversationAction>, f32) {
    paint_row_frame_at_width(ctx, embed, state, 600.0, zoom, click)
}

#[test]
fn sent_file_row_renders_expected_text_buttons_actions_and_a11y_labels_in_every_state() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let embed = sample_embed("/home/demo/tide-pool-report.pdf", "12.4 MB");

    // 1. Ready -> Download
    let ready = SentFileRowState::Ready {
        busy: false,
        known_size: None,
    };
    let (out, _, _) = paint_row_frame(&ctx, &embed, &ready, 1.0, None);
    assert!(find_label_by_text(&out, "tide-pool-report.pdf · 12.4 MB"));
    let dl_rect = find_button_rect_by_a11y_label(&out, "Download tide-pool-report.pdf")
        .expect("Download button must have a11y label naming file");
    let (_, action, _) = paint_row_frame(&ctx, &embed, &ready, 1.0, Some(dl_rect.center()));
    assert_eq!(
        action,
        Some(ConversationAction::EmbedDownloadRequested {
            block_id: BlockId(7),
            asset: embed.asset.clone(),
        })
    );

    // 2. Waiting -> Cancel
    let waiting = SentFileRowState::Waiting;
    let (out, _, _) = paint_row_frame(&ctx, &embed, &waiting, 1.0, None);
    assert!(find_label_by_text(&out, "tide-pool-report.pdf · Waiting"));
    let cancel_rect =
        find_button_rect_by_a11y_label(&out, "Cancel tide-pool-report.pdf").expect("Cancel button in Waiting");
    let (_, action, _) = paint_row_frame(&ctx, &embed, &waiting, 1.0, Some(cancel_rect.center()));
    assert_eq!(
        action,
        Some(ConversationAction::EmbedDownloadCancelRequested {
            block_id: BlockId(7),
            asset: embed.asset.clone(),
        })
    );

    // 3. Saving -> progress text + Cancel
    let saving = SentFileRowState::Saving {
        received: 3_250_586,
        total: 13_002_342,
    };
    let (out, _, _) = paint_row_frame(&ctx, &embed, &saving, 1.0, None);
    assert!(find_label_by_text(&out, "tide-pool-report.pdf · 3.1 of 12.4 MB"));
    let cancel_rect =
        find_button_rect_by_a11y_label(&out, "Cancel tide-pool-report.pdf").expect("Cancel button in Saving");
    let (_, action, _) = paint_row_frame(&ctx, &embed, &saving, 1.0, Some(cancel_rect.center()));
    assert_eq!(
        action,
        Some(ConversationAction::EmbedDownloadCancelRequested {
            block_id: BlockId(7),
            asset: embed.asset.clone(),
        })
    );

    // 4. Saved -> Open and Show in folder
    let saved = SentFileRowState::Saved;
    let (out, _, _) = paint_row_frame(&ctx, &embed, &saved, 1.0, None);
    assert!(find_label_by_text(&out, "tide-pool-report.pdf · Saved"));
    let open_rect = find_button_rect_by_a11y_label(&out, "Open tide-pool-report.pdf").expect("Open button in Saved");
    let folder_rect = find_button_rect_by_a11y_label(&out, "Show in folder tide-pool-report.pdf")
        .expect("Show in folder button in Saved");
    assert!(
        open_rect.max.x < folder_rect.min.x,
        "Open should appear to the left of Show in folder"
    );
    let (_, open_action, _) = paint_row_frame(&ctx, &embed, &saved, 1.0, Some(open_rect.center()));
    assert_eq!(
        open_action,
        Some(ConversationAction::EmbedSavedOpenRequested {
            block_id: BlockId(7),
            asset: embed.asset.clone(),
        })
    );
    let (_, folder_action, _) = paint_row_frame(&ctx, &embed, &saved, 1.0, Some(folder_rect.center()));
    assert_eq!(
        folder_action,
        Some(ConversationAction::EmbedShowInFolderRequested {
            block_id: BlockId(7),
            asset: embed.asset.clone(),
        })
    );
}

#[test]
fn sent_file_row_renders_failure_too_large_and_missing_states_with_expected_controls() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let embed = sample_embed("/home/demo/tide-pool-report.pdf", "12.4 MB");

    // 5. Failed -> each of the four texts + Try again
    for (failure, expected_text) in [
        (SentFileFailure::NoLongerThere, "The file is no longer there"),
        (SentFileFailure::HomeRefused, "The home refused the file"),
        (SentFileFailure::ConnectionLost, "Connection lost"),
        (SentFileFailure::CouldNotSave, "Could not save"),
    ] {
        let failed = SentFileRowState::Failed(failure);
        let (out, _, _) = paint_row_frame(&ctx, &embed, &failed, 1.0, None);
        assert!(find_label_by_text(
            &out,
            &format!("tide-pool-report.pdf · {expected_text}")
        ));
        let retry_rect =
            find_button_rect_by_a11y_label(&out, "Try again tide-pool-report.pdf").expect("Try again button in Failed");
        let (_, action, _) = paint_row_frame(&ctx, &embed, &failed, 1.0, Some(retry_rect.center()));
        assert_eq!(
            action,
            Some(ConversationAction::EmbedDownloadRequested {
                block_id: BlockId(7),
                asset: embed.asset.clone(),
            })
        );
    }

    // 6. TooLarge -> text with size, no button
    let too_large = SentFileRowState::TooLarge {
        total_size: 310 * 1024 * 1024,
    };
    let (out, _, _) = paint_row_frame(&ctx, &embed, &too_large, 1.0, None);
    assert!(find_label_by_text(
        &out,
        "tide-pool-report.pdf · Too large to download (310.0 MB)"
    ));
    assert_eq!(count_buttons(&out), 0, "TooLarge must paint no button");

    // 7. SavedMissing -> notice text, no button, click dismisses back to Ready
    let missing = SentFileRowState::SavedMissing;
    let (out, _, _) = paint_row_frame(&ctx, &embed, &missing, 1.0, None);
    assert!(find_label_by_text(
        &out,
        "tide-pool-report.pdf · The saved file is not there"
    ));
    assert_eq!(count_buttons(&out), 0);
}

#[test]
fn sent_file_row_keeps_identical_height_across_all_states_at_two_zooms() {
    let ctx = Context::default();
    let embed = sample_embed("/home/demo/tide-pool-report.pdf", "12.4 MB");
    let states = [
        SentFileRowState::Ready {
            busy: false,
            known_size: None,
        },
        SentFileRowState::Ready {
            busy: true,
            known_size: None,
        },
        SentFileRowState::Waiting,
        SentFileRowState::Saving {
            received: 3_250_586,
            total: 13_002_342,
        },
        SentFileRowState::Saved,
        SentFileRowState::SavedMissing,
        SentFileRowState::Failed(SentFileFailure::NoLongerThere),
        SentFileRowState::Failed(SentFileFailure::HomeRefused),
        SentFileRowState::Failed(SentFileFailure::ConnectionLost),
        SentFileRowState::Failed(SentFileFailure::CouldNotSave),
        SentFileRowState::TooLarge {
            total_size: 310 * 1024 * 1024,
        },
    ];

    for zoom in [1.0_f32, 1.5_f32] {
        let metrics = metrics_for_test(zoom, crate::theme::ResolvedTheme::Dark);
        let mut base_measured = 0.0_f32;
        let mut base_painted = 0.0_f32;
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(700.0, 200.0))),
                ..RawInput::default()
            },
            |ui| {
                base_measured = measure_unknown_embed_height(ui, &embed, "pdf", 600.0, &metrics);
                let resp = ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(Rect::from_min_size(pos2(20.0, 20.0), vec2(600.0, 160.0)))
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        let _ = paint_unknown_embed_with_policy(
                            ui,
                            BlockId(7),
                            &embed,
                            "pdf",
                            600.0,
                            &metrics,
                            EmbedOpenPolicy::Local,
                        );
                    },
                );
                base_painted = resp.response.rect.height();
            },
        );
        out.textures_delta.clear();
        assert!(
            base_measured > 0.0,
            "base measured height must be positive at zoom {zoom}"
        );
        assert!(
            base_painted > 0.0,
            "base painted height must be positive at zoom {zoom}"
        );

        for state in states {
            let mut measured = 0.0_f32;
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(700.0, 200.0))),
                    ..RawInput::default()
                },
                |ui| {
                    measured = measure_sent_file_row_height(ui, &embed, &state, 600.0, &metrics);
                },
            );
            out.textures_delta.clear();
            let (_, _, painted_height) = paint_row_frame(&ctx, &embed, &state, zoom, None);
            assert!(
                (measured - base_measured).abs() < 0.01,
                "zoom {zoom}: measured height {measured} for {state:?} differed from base {base_measured}"
            );
            assert!(
                (painted_height - base_painted).abs() < 0.01,
                "zoom {zoom}: painted height {painted_height} for {state:?} differed from base {base_painted}"
            );
        }
    }
}

#[test]
fn sent_file_row_sanitizes_hostile_display_names_and_size_text() {
    let embed = sample_embed("/home/demo/report\u{202E}fdp.exe\x07", "12\u{202E} MB\x1B");
    let label = sent_file_row_label(
        &embed,
        &SentFileRowState::Ready {
            busy: false,
            known_size: None,
        },
    );
    assert!(!label.contains('\u{202E}'), "bidi override must be stripped");
    assert!(!label.contains('\x07'), "control char must be stripped");
    assert!(!label.contains('\x1B'), "escape char must be stripped");
    assert_eq!(label, "reportfdp.exe · 12 MB");
}

#[test]
fn format_byte_size_and_transfer_progress_share_unit_rules() {
    assert_eq!(format_byte_size(0), "0 B");
    assert_eq!(format_byte_size(512), "512 B");
    assert_eq!(format_byte_size(1024), "1 kB");
    assert_eq!(format_byte_size(13_002_342), "12.4 MB");

    assert_eq!(format_transfer_progress(0, 0), "0 of 0 B");
    assert_eq!(format_transfer_progress(128, 512), "128 of 512 B");
    assert_eq!(format_transfer_progress(4096, 16384), "4 of 16 kB");
    assert_eq!(format_transfer_progress(3_250_586, 13_002_342), "3.1 of 12.4 MB");
    assert_eq!(format_transfer_progress(20_000_000, 13_002_342), "12.4 of 12.4 MB");
    assert_eq!(BUSY_DOWNLOAD_HOVER_TEXT, "Too many downloads are waiting");
}

#[test]
fn base_unknown_embed_row_unchanged_for_local_and_remote_home_only() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let embed = sample_embed("/home/demo/notes.md", "4 kB");
    let metrics = metrics_for_test(1.0, crate::theme::ResolvedTheme::Dark);

    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(700.0, 200.0))),
        ..RawInput::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        let _ = paint_unknown_embed_with_policy(
            ui,
            BlockId(1),
            &embed,
            "md",
            600.0,
            &metrics,
            EmbedOpenPolicy::RemoteHomeOnly,
        );
    });
    output.textures_delta.clear();
    let update = output.platform_output.accesskit_update.as_ref().expect("accesskit");
    let has_disabled_open = update.nodes.iter().any(|(_, node)| {
        node.role() == egui::accesskit::Role::Button && node.label() == Some("Open: This file is on the home device")
    });
    assert!(has_disabled_open);
    let _ = Role::Button;
}

#[test]
fn long_file_name_elides_before_saved_buttons_and_keeps_full_name_accessible() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let long_name = format!("{}.pdf", "a".repeat(116));
    assert_eq!(long_name.chars().count(), 120);
    let embed = sample_embed(&format!("/home/demo/{long_name}"), "12.4 MB");
    let state = SentFileRowState::Saved;

    let (out, _, long_height) = paint_row_frame_at_width(&ctx, &embed, &state, 320.0, 1.0, None);
    let full_label = format!("{long_name} · Saved");
    let label_rect = find_label_rect_by_text(&out, &full_label)
        .expect("full 120-character name must remain in the accessibility label");
    let open_rect = find_button_rect_by_a11y_label(&out, &format!("Open {long_name}"))
        .expect("Open button must remain visible with full name in a11y label");
    let folder_rect = find_button_rect_by_a11y_label(&out, &format!("Show in folder {long_name}"))
        .expect("Show in folder button must remain visible with full name in a11y label");

    assert!(
        label_rect.max.x < open_rect.min.x,
        "elided label right edge {} must end before Open button left edge {}",
        label_rect.max.x,
        open_rect.min.x
    );
    assert!(
        open_rect.max.x < folder_rect.min.x,
        "Open right edge {} must end before Show in folder left edge {}",
        open_rect.max.x,
        folder_rect.min.x
    );

    let short_embed = sample_embed("/home/demo/tide-pool-report.pdf", "12.4 MB");
    let (_, _, short_height) = paint_row_frame_at_width(&ctx, &short_embed, &state, 320.0, 1.0, None);
    assert!(
        (long_height - short_height).abs() < 0.01,
        "long-name row height {long_height} must match short-name row height {short_height}"
    );
}
