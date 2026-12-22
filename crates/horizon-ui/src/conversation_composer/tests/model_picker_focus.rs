//! Interaction tests between composer focus-height layout and the anchored
//! model picker popup: 1-line and 8-line anchoring, caret-line clearance,
//! panel-bounds clamping, zero height flicker across open/navigate/close,
//! longest chip text action-row stability, and zero idle repaints with the
//! picker closed or open.

use std::time::Duration;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use horizon_conversation::{
    AgentKind, AgentState, Block, BlockBody, BlockId, ComposerAction, ConversationDocument, Inline, InlineStyle, Node,
};
use horizon_core::sync::{SyncAgentEffortOption, SyncAgentModelCatalog, SyncAgentModelOption, SyncPanelKind};
use horizon_core::{MAX_CATALOG_LABEL_CHARS, ModelChipState, ModelSelection};

use super::super::{
    ComposerFrameLayout, ComposerLayoutInput, ComposerOutput, ComposerProps, ComposerWidgetState, show,
};
use super::{key_event, key_release};
use crate::conversation_view::{ConversationView, ConversationViewOptions};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

fn picker_catalog() -> SyncAgentModelCatalog {
    SyncAgentModelCatalog {
        node_id: String::new(),
        kind: SyncPanelKind::Claude as i32,
        fetched_at_ms: 0,
        models: vec![
            SyncAgentModelOption {
                id: "claude-opus-5-5".into(),
                label: "Opus 5.5".into(),
                description: "Deepest reasoning for complex tasks".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                default_effort: "medium".into(),
                more: false,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options: vec![SyncAgentEffortOption {
                    id: "high".into(),
                    label: "High".into(),
                    badge: String::new(),
                    badge_warning: false,
                }],
                effort_description: "Higher effort uses more tokens.".into(),
            },
            SyncAgentModelOption {
                id: "claude-sonnet-5-5".into(),
                label: "Sonnet 5.5".into(),
                description: "Fast everyday coding".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                default_effort: "medium".into(),
                more: false,
                badge: "Recommended".into(),
                badge_warning: false,
                notice: String::new(),
                effort_options: Vec::new(),
                effort_description: String::new(),
            },
            SyncAgentModelOption {
                id: "claude-haiku-4-5".into(),
                label: "Haiku 4.5".into(),
                description: "Lightweight".into(),
                efforts: Vec::new(),
                default_effort: String::new(),
                more: true,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options: Vec::new(),
                effort_description: String::new(),
            },
        ],
    }
}

fn synthetic_doc() -> ConversationDocument {
    let blocks = (0..12)
        .map(|idx| Block {
            id: BlockId(u64::try_from(idx + 1).expect("fits u64")),
            body: if idx % 2 == 0 {
                BlockBody::Person(vec![Node::Paragraph(vec![Inline {
                    text: format!("Question {idx}: verify tide table entry."),
                    style: InlineStyle::NONE,
                    link: None,
                }])])
            } else {
                BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                    text: format!("Answer {idx}: tide-pool table entry confirmed."),
                    style: InlineStyle::NONE,
                    link: None,
                }])])
            },
        })
        .collect();
    ConversationDocument {
        revision: 1,
        blocks,
        has_conversation_form: true,
        ..ConversationDocument::default()
    }
}

struct PanelSplitFrame {
    panel_rect: Rect,
    comp_rect: Rect,
    planned: ComposerFrameLayout,
    reserved_h: f32,
    actual_reserved: f32,
    output: ComposerOutput,
    repaint_delay: Duration,
}

struct PanelHarness {
    ctx: egui::Context,
    doc: ConversationDocument,
    view: ConversationView,
    composer: ComposerWidgetState,
    clock: f64,
}

impl PanelHarness {
    fn new(seed: u64) -> Self {
        Self {
            ctx: egui::Context::default(),
            doc: synthetic_doc(),
            view: ConversationView::new(seed),
            composer: ComposerWidgetState::new(),
            clock: 0.0,
        }
    }

    fn step(
        &mut self,
        viewport: [f32; 2],
        panel_rect: Rect,
        focused_viewport: bool,
        events: Vec<Event>,
        props: &mut ComposerProps<'_>,
    ) -> PanelSplitFrame {
        const TOP_GAP: f32 = 4.0;
        const BOTTOM_MARGIN: f32 = 12.0;

        self.clock += 0.25;
        let raw = RawInput {
            time: Some(self.clock),
            focused: focused_viewport,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(viewport[0], viewport[1]))),
            events,
            ..RawInput::default()
        };

        let mut planned_out = None;
        let mut reserved_h_out = 0.0;
        let mut actual_reserved_out = 0.0;
        let mut comp_rect_out = Rect::NOTHING;
        let mut output_out = ComposerOutput::default();

        let full = self
            .ctx
            .run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(panel_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| {
                            ui.set_clip_rect(ui.clip_rect().intersect(panel_rect));
                            let body = panel_rect;
                            props.panel_height = Some(body.height());
                            let planned = self.composer.plan_frame_layout(
                                ui,
                                ComposerLayoutInput {
                                    id_salt: props.id_salt,
                                    active: props.active,
                                    enabled: props.process_life == horizon_core::AgentProcessLife::Alive,
                                    panel_height: body.height(),
                                    composer_width: body.width() - 24.0,
                                    file_drop_hovered: props.file_drop_hovered,
                                    field_text: props.field_text,
                                    outer_margin: 0.0,
                                    card_open: props.card_open(),
                                },
                            );
                            let reserved_h =
                                (planned.predicted_composer_height + TOP_GAP + BOTTOM_MARGIN).min(body.height());
                            let split_y = (body.max.y - reserved_h).max(body.min.y);
                            let conv_rect = Rect::from_min_max(body.min, pos2(body.max.x, split_y));
                            let comp_inner = Rect::from_min_max(
                                pos2(body.min.x + 12.0, split_y + TOP_GAP),
                                pos2(body.max.x - 12.0, (body.max.y - BOTTOM_MARGIN).max(split_y + TOP_GAP)),
                            );
                            let _ = ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(conv_rect)
                                    .layout(egui::Layout::top_down(egui::Align::Min)),
                                |ui| self.view.show(ui, &self.doc, ConversationViewOptions::default()),
                            );
                            props.frame_layout = Some(planned);
                            let out = ui
                                .scope_builder(
                                    egui::UiBuilder::new()
                                        .max_rect(comp_inner)
                                        .layout(egui::Layout::top_down(egui::Align::Min)),
                                    |ui| {
                                        ui.set_clip_rect(ui.clip_rect().intersect(body));
                                        show(ui, &mut self.composer, props)
                                    },
                                )
                                .inner;
                            props.frame_layout = None;
                            let comp_rect = out.drop_rect.unwrap_or(comp_inner);
                            let actual_reserved = (comp_rect.height() + TOP_GAP + BOTTOM_MARGIN).min(body.height());
                            if self
                                .composer
                                .should_request_reservation_settle_repaint(reserved_h, actual_reserved)
                            {
                                ui.ctx().request_repaint();
                            }
                            planned_out = Some(planned);
                            reserved_h_out = reserved_h;
                            actual_reserved_out = actual_reserved;
                            comp_rect_out = comp_rect;
                            output_out = out;
                        },
                    );
                });
            })
            .discard_textures();

        let repaint_delay = full
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |vp| vp.repaint_delay);

        PanelSplitFrame {
            panel_rect,
            comp_rect: comp_rect_out,
            planned: planned_out.expect("planned"),
            reserved_h: reserved_h_out,
            actual_reserved: actual_reserved_out,
            output: output_out,
            repaint_delay,
        }
    }

    fn settle(&mut self, viewport: [f32; 2], panel_rect: Rect, props: &mut ComposerProps<'_>) -> PanelSplitFrame {
        let mut last = self.step(viewport, panel_rect, false, Vec::new(), props);
        for _ in 0..8 {
            if last.repaint_delay == Duration::MAX {
                break;
            }
            last = self.step(viewport, panel_rect, false, Vec::new(), props);
        }
        last
    }
}

fn pointer_events(pos: Pos2, pressed: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        },
    ]
}

fn click_events(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ]
}

fn key_tap(key: Key) -> Vec<Event> {
    vec![key_event(key, Modifiers::NONE), key_release(key, Modifiers::NONE)]
}

fn assert_rect_inside_panel(popup: Rect, panel: Rect, context: &str) {
    assert!(
        popup.left() >= panel.left() - 0.5 && popup.right() <= panel.right() + 0.5,
        "{context}: popup horizontally escaped panel (popup={popup:?}, panel={panel:?})"
    );
    assert!(
        popup.top() >= panel.top() - 0.5 && popup.bottom() <= panel.bottom() + 0.5,
        "{context}: popup vertically escaped panel (popup={popup:?}, panel={panel:?})"
    );
}

fn assert_anchor_one_and_eight_for_theme(
    theme: ResolvedTheme,
    catalog: &SyncAgentModelCatalog,
    selection: &ModelSelection,
    chip: &ModelChipState,
) {
    let _guard = with_theme(theme);
    let viewport = [1280.0, 800.0];
    let panel = Rect::from_min_size(pos2(120.0, 60.0), vec2(600.0, 620.0));
    let mut h = PanelHarness::new(201);
    let mut props = ComposerProps::new("picker_anchor_1_and_8");
    props.agent_kind = Some(AgentKind::Claude);
    props.model_catalog = Some(catalog);
    props.model_selection = Some(selection);
    props.model_chip = Some(chip);

    let rest_h = props.field_text.line_height;
    let max_h = 8.0 * props.field_text.line_height;

    // 1. Unfocused empty field (1 line): open picker via press, hold, release.
    h.composer.release_focus(&h.ctx);
    let rest = h.settle(viewport, panel, &mut props);
    assert!((rest.output.field_height - rest_h).abs() < 0.01);
    let chip_1 = rest.output.model_chip_rect.expect("1-line chip rect");

    for (phase, evs) in [
        ("1-line press", pointer_events(chip_1.center(), true)),
        ("1-line hold", vec![Event::PointerMoved(chip_1.center())]),
        ("1-line release", pointer_events(chip_1.center(), false)),
    ] {
        let f = h.step(viewport, panel, true, evs, &mut props);
        assert!(
            (f.output.field_height - rest_h).abs() < 0.01,
            "{theme:?} {phase}: field jumped from 1 line to {}",
            f.output.field_height
        );
        assert!(
            (f.actual_reserved - f.reserved_h).abs() < 0.5,
            "{theme:?} {phase}: predicted disagreed with render"
        );
    }
    assert!(h.composer.model_picker_open());
    let open_1 = h.settle(viewport, panel, &mut props);
    assert!((open_1.output.field_height - rest_h).abs() < 0.01);
    let field_1 = open_1.output.field_rect.expect("1-line field rect");
    let popup_1 = h.composer.model_picker_rect().expect("1-line popup rect");
    assert_rect_inside_panel(popup_1, panel, &format!("{theme:?} 1-line"));
    assert!(popup_1.bottom() <= field_1.top() + 0.5);
    assert!((popup_1.left() - chip_1.left()).abs() < 2.0);

    let _ = h.step(viewport, panel, true, key_tap(Key::Escape), &mut props);
    assert!(!h.composer.model_picker_open());
    assert!(h.composer.has_focus(&h.ctx));

    // 2. Grow field to 8 lines: open picker -> popup rises above 8-line field and never covers caret.
    let eight_lines = (1..=8)
        .map(|n| format!("Tide station line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    h.composer.draft.set_text(eight_lines).expect("valid");
    let grown = h.settle(viewport, panel, &mut props);
    assert!((grown.output.field_height - max_h).abs() < 0.01);
    let chip_8 = grown.output.model_chip_rect.expect("8-line chip rect");

    let _ = h.step(viewport, panel, true, click_events(chip_8.center()), &mut props);
    assert!(h.composer.model_picker_open());
    let open_8 = h.settle(viewport, panel, &mut props);
    assert!((open_8.output.field_height - max_h).abs() < 0.01);
    let field_8 = open_8.output.field_rect.expect("8-line field rect");
    let popup_8 = h.composer.model_picker_rect().expect("8-line popup rect");
    assert_rect_inside_panel(popup_8, panel, &format!("{theme:?} 8-line"));
    assert!(popup_8.bottom() <= field_8.top() + 0.5);
    assert!(popup_8.bottom() < popup_1.bottom() - 100.0);
    assert!((popup_8.left() - chip_8.left()).abs() < 2.0);

    // 3. Narrow panel positioned mid-window (300 pt wide): popup clamps strictly inside the narrow panel.
    let narrow_panel = Rect::from_min_size(pos2(200.0, 60.0), vec2(300.0, 620.0));
    let open_narrow = h.settle(viewport, narrow_panel, &mut props);
    let narrow_popup = h.composer.model_picker_rect().expect("narrow popup rect");
    let narrow_field = open_narrow.output.field_rect.expect("narrow field rect");
    assert_rect_inside_panel(narrow_popup, narrow_panel, &format!("{theme:?} narrow panel"));
    assert!(narrow_popup.bottom() <= narrow_field.top() + 0.5);
}

#[test]
fn model_picker_anchors_above_one_line_and_eight_line_fields_clears_caret_and_clamps_in_panel() {
    let catalog = picker_catalog();
    let selection = ModelSelection {
        model_id: Some("claude-opus-5-5".into()),
        effort: Some("medium".into()),
    };
    let chip = ModelChipState {
        model: "Opus 5.5".into(),
        effort: Some("Medium".into()),
        is_pending: false,
        is_failed: false,
    };
    for theme in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        assert_anchor_one_and_eight_for_theme(theme, &catalog, &selection, &chip);
    }
}

fn assert_no_flicker_for_close_mode(
    close_mode: &str,
    catalog: &SyncAgentModelCatalog,
    selection: &ModelSelection,
    chip: &ModelChipState,
) {
    let viewport = [1280.0, 800.0];
    let panel = Rect::from_min_size(pos2(60.0, 40.0), vec2(620.0, 600.0));
    let mut h = PanelHarness::new(202);
    let mut props = ComposerProps::new("picker_no_flicker");
    props.agent_kind = Some(AgentKind::Claude);
    props.model_catalog = Some(catalog);
    props.model_selection = Some(selection);
    props.model_chip = Some(chip);

    let focused_min_h = 3.0 * props.field_text.line_height;
    let initial = h.settle(viewport, panel, &mut props);
    assert!(h.composer.has_focus(&h.ctx));
    assert!((initial.output.field_height - focused_min_h).abs() < 0.01);
    let base_comp_h = initial.comp_rect.height();
    let chip_pos = initial.output.model_chip_rect.expect("chip").center();
    let settles_before = h.composer.reservation_settle_repaint_count();
    let field_settles_before = h.composer.field_settle_repaint_count();

    let check_no_flicker = |frame: &PanelSplitFrame, step: &str| {
        assert!(
            (frame.planned.field.height - focused_min_h).abs() < 0.01,
            "{close_mode}/{step}"
        );
        assert!(
            (frame.output.field_height - focused_min_h).abs() < 0.01,
            "{close_mode}/{step}"
        );
        assert!(
            (frame.comp_rect.height() - base_comp_h).abs() < 0.5,
            "{close_mode}/{step}"
        );
        assert!(
            (frame.actual_reserved - frame.reserved_h).abs() < 0.5,
            "{close_mode}/{step}"
        );
    };

    for (phase, evs) in [
        ("press", pointer_events(chip_pos, true)),
        ("hold", vec![Event::PointerMoved(chip_pos)]),
        ("release", pointer_events(chip_pos, false)),
    ] {
        let f = h.step(viewport, panel, true, evs, &mut props);
        check_no_flicker(&f, phase);
    }
    assert!(h.composer.model_picker_open());

    for (step, evs) in [
        ("idle_open", Vec::new()),
        ("down_1", key_tap(Key::ArrowDown)),
        ("down_2", key_tap(Key::ArrowDown)),
        ("enter_effort", key_tap(Key::Enter)),
        ("back_root", key_tap(Key::Backspace)),
        ("down_sonnet", key_tap(Key::ArrowDown)),
    ] {
        let f = h.step(viewport, panel, true, evs, &mut props);
        check_no_flicker(&f, step);
    }
    assert!(h.composer.model_picker_open());

    let close_out = match close_mode {
        "esc" => h.step(viewport, panel, true, key_tap(Key::Escape), &mut props),
        "outside" => h.step(viewport, panel, true, click_events(pos2(80.0, 70.0)), &mut props),
        "chip_toggle" => {
            let p = h.step(viewport, panel, true, pointer_events(chip_pos, true), &mut props);
            check_no_flicker(&p, "close_press");
            h.step(viewport, panel, true, pointer_events(chip_pos, false), &mut props)
        }
        "select" => h.step(viewport, panel, true, key_tap(Key::Enter), &mut props),
        _ => unreachable!(),
    };
    check_no_flicker(&close_out, "close");
    assert!(!h.composer.model_picker_open());
    if close_mode == "select" {
        assert_eq!(
            close_out.output.actions,
            vec![ComposerAction::SelectModel {
                model_id: "claude-sonnet-5-5".into(),
                effort: "medium".into(),
            }]
        );
    } else {
        assert!(close_out.output.actions.is_empty());
    }

    for idx in 0..3 {
        let after = h.step(viewport, panel, true, Vec::new(), &mut props);
        check_no_flicker(&after, &format!("after_close_{idx}"));
        assert!(h.composer.has_focus(&h.ctx), "{close_mode}: focus must stay in field");
    }
    assert_eq!(h.composer.reservation_settle_repaint_count(), settles_before);
    assert_eq!(h.composer.field_settle_repaint_count(), field_settles_before);
}

#[test]
fn opening_navigating_and_closing_picker_has_zero_height_flicker_frames() {
    let catalog = picker_catalog();
    let selection = ModelSelection {
        model_id: Some("claude-opus-5-5".into()),
        effort: Some("medium".into()),
    };
    let chip = ModelChipState {
        model: "Opus 5.5".into(),
        effort: Some("Medium".into()),
        is_pending: false,
        is_failed: false,
    };
    for close_mode in ["esc", "outside", "chip_toggle", "select"] {
        assert_no_flicker_for_close_mode(close_mode, &catalog, &selection, &chip);
    }
}

#[test]
fn zero_idle_repaints_with_picker_closed_and_open_and_longest_chip_keeps_height_parity() {
    let catalog = picker_catalog();
    let selection = ModelSelection {
        model_id: Some("claude-opus-5-5".into()),
        effort: Some("medium".into()),
    };
    let longest_model: String = "日本語モデル名 "
        .repeat(20)
        .chars()
        .take(MAX_CATALOG_LABEL_CHARS)
        .collect();
    let longest_effort: String = "İleri مرحبا "
        .repeat(20)
        .chars()
        .take(MAX_CATALOG_LABEL_CHARS)
        .collect();
    let longest_chip = ModelChipState {
        model: longest_model,
        effort: Some(longest_effort),
        is_pending: false,
        is_failed: false,
    };

    let viewport = [1280.0, 800.0];
    // Wide panel (>= HINT_MIN_WIDTH = 560) where the action row shows a hint when space allows,
    // plus a narrow panel (< 320).
    let wide_panel = Rect::from_min_size(pos2(40.0, 40.0), vec2(660.0, 600.0));
    let narrow_panel = Rect::from_min_size(pos2(40.0, 40.0), vec2(300.0, 600.0));

    let mut h = PanelHarness::new(203);
    let mut props = ComposerProps::new("picker_idle_and_long_chip");
    props.agent_kind = Some(AgentKind::Claude);
    props.model_catalog = Some(&catalog);
    props.model_selection = Some(&selection);
    props.model_chip = Some(&longest_chip);

    // 1. Picker closed, unfocused, longest chip text on wide & narrow panels: same-frame parity + 0 idle repaints.
    h.composer.release_focus(&h.ctx);
    for (label, panel) in [("wide", wide_panel), ("narrow", narrow_panel)] {
        let settled = h.settle(viewport, panel, &mut props);
        assert!(
            (settled.actual_reserved - settled.reserved_h).abs() < 0.5,
            "{label} closed long chip: predicted ({}) != rendered ({})",
            settled.reserved_h,
            settled.actual_reserved
        );
        let measures_before = h.composer.line_measure_count();
        for idx in 0..30 {
            let idle = h.step(viewport, panel, true, Vec::new(), &mut props);
            assert_eq!(
                idle.repaint_delay,
                Duration::MAX,
                "{label} closed idle repaint on frame {idx}: causes={:?}",
                h.ctx.repaint_causes()
            );
        }
        assert_eq!(h.composer.line_measure_count(), measures_before);
    }

    // 2. Picker open on focused 3-line field with longest chip text (Idle):
    //    same-frame parity + 0 idle repaints even when viewport_focused == true.
    props.agent_state = AgentState::Idle;
    h.composer.request_focus();
    let focused_wide = h.settle(viewport, wide_panel, &mut props);
    assert!((focused_wide.actual_reserved - focused_wide.reserved_h).abs() < 0.5);
    let chip_pos = focused_wide.output.model_chip_rect.expect("chip").center();
    let _ = h.step(viewport, wide_panel, true, click_events(chip_pos), &mut props);
    assert!(h.composer.model_picker_open());

    let settled_open = h.settle(viewport, wide_panel, &mut props);
    assert!((settled_open.output.field_height - 3.0 * props.field_text.line_height).abs() < 0.01);
    assert!((settled_open.actual_reserved - settled_open.reserved_h).abs() < 0.5);

    let settles_open_start = h.composer.reservation_settle_repaint_count();
    let field_settles_open_start = h.composer.field_settle_repaint_count();
    let measures_open_start = h.composer.line_measure_count();
    for focused_vp in [false, true] {
        for idx in 0..30 {
            let idle = h.step(viewport, wide_panel, focused_vp, Vec::new(), &mut props);
            assert!(h.composer.model_picker_open());
            assert_eq!(
                idle.repaint_delay,
                Duration::MAX,
                "open picker (vp_focused={focused_vp}) repainted on idle frame {idx}: causes={:?}",
                h.ctx.repaint_causes()
            );
        }
    }
    assert_eq!(h.composer.reservation_settle_repaint_count(), settles_open_start);
    assert_eq!(h.composer.field_settle_repaint_count(), field_settles_open_start);
    assert_eq!(h.composer.line_measure_count(), measures_open_start);
}
