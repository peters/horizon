//! Standalone gallery of conversation composer states for visual verification.
//!
//! Run interactively or capture a PNG under Xvfb:
//! `cargo run -p horizon-ui --example conversation_composer_gallery -- --theme dark --screenshot out.png`

#![deny(unsafe_code)]

#[path = "../src/conversation_composer/mod.rs"]
#[allow(dead_code)]
mod conversation_composer;
#[path = "../src/dialog_buttons.rs"]
mod dialog_buttons;
#[path = "../src/mono_text.rs"]
#[allow(dead_code)]
mod mono_text;
#[path = "../src/overflow_cue.rs"]
mod overflow_cue;
#[path = "../src/conversation_view/style.rs"]
#[allow(dead_code)]
mod style;
#[path = "../src/theme.rs"]
#[allow(dead_code)]
mod theme;
#[path = "../src/typeface.rs"]
#[allow(dead_code)]
mod typeface;

use std::sync::Arc;

use egui::{CornerRadius, FontData, FontDefinitions, FontFamily, Margin, RichText, Stroke};
use horizon_conversation::{
    AgentKind, AgentState, AssetRef, ComposerAction, ComposerAttachment, ImageAttachmentData, Question, QuestionFocus,
    QuestionOption,
};
use horizon_core::sync::{SyncAgentEffortOption, SyncAgentModelCatalog, SyncAgentModelOption, SyncPanelKind};
use horizon_core::{AgentProcessLife, AppearanceTheme, ModelChipState, ModelSelection};

use conversation_composer::{ComposerProps, ComposerWidgetState, DroppedFileOffer, FieldText, show};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SinglePanelState {
    Starting,
    Live,
    Ended,
    ModelRest,
    ModelFocus,
    ModelDisabled,
    ModelPicker,
    ModelPending,
}

#[derive(Clone, Copy, Debug)]
struct CliConfig {
    appearance: AppearanceTheme,
    single_state: Option<SinglePanelState>,
    width: f32,
    height: f32,
    focus: bool,
    print_rects: bool,
}

impl Default for CliConfig {
    fn default() -> Self {
        Self {
            appearance: AppearanceTheme::Dark,
            single_state: None,
            width: 1240.0,
            height: 820.0,
            focus: false,
            print_rects: false,
        }
    }
}

struct GalleryApp {
    config: CliConfig,
    single_composer: ComposerWidgetState,
    starting_state: ComposerWidgetState,
    empty_state: ComposerWidgetState,
    attachments_state: ComposerWidgetState,
    working_state: ComposerWidgetState,
    question_state: ComposerWidgetState,
    ended_state: ComposerWidgetState,
    multiline_state: ComposerWidgetState,
    question: Question,
    model_catalog: SyncAgentModelCatalog,
    rects_printed: bool,
    frame_count: u32,
    simulated_drop_index: usize,
    simulate_drop_hover: bool,
}

fn synthetic_model_catalog() -> SyncAgentModelCatalog {
    let efforts = vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()];
    let effort_options = vec![
        SyncAgentEffortOption {
            id: "low".to_owned(),
            label: "Low".to_owned(),
            badge: String::new(),
            badge_warning: false,
        },
        SyncAgentEffortOption {
            id: "medium".to_owned(),
            label: "Medium".to_owned(),
            badge: String::new(),
            badge_warning: false,
        },
        SyncAgentEffortOption {
            id: "high".to_owned(),
            label: "High".to_owned(),
            badge: String::new(),
            badge_warning: false,
        },
    ];
    SyncAgentModelCatalog {
        node_id: "home-demo".to_owned(),
        kind: SyncPanelKind::Claude as i32,
        fetched_at_ms: 1,
        models: vec![
            SyncAgentModelOption {
                id: "claude-opus-5-5".to_owned(),
                label: "Opus 5.5".to_owned(),
                description: "Deepest reasoning for complex tasks".to_owned(),
                efforts: efforts.clone(),
                default_effort: "high".to_owned(),
                more: false,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options: effort_options.clone(),
                effort_description: String::new(),
            },
            SyncAgentModelOption {
                id: "claude-sonnet-5-5".to_owned(),
                label: "Sonnet 5.5".to_owned(),
                description: "Balanced speed and depth".to_owned(),
                efforts,
                default_effort: "medium".to_owned(),
                more: false,
                badge: String::new(),
                badge_warning: false,
                notice: String::new(),
                effort_options,
                effort_description: String::new(),
            },
        ],
    }
}

impl GalleryApp {
    fn new(ctx: &egui::Context, config: CliConfig) -> Self {
        ctx.set_fonts(gallery_fonts());
        let _ = theme::apply(ctx, config.appearance);

        let mut single_composer = ComposerWidgetState::new();
        if config.focus || config.single_state == Some(SinglePanelState::ModelFocus) {
            single_composer.request_focus();
        } else {
            single_composer.release_focus(ctx);
        }

        let starting_state = ComposerWidgetState::new();
        let empty_state = ComposerWidgetState::new();

        let mut attachments_state = ComposerWidgetState::new();
        let _ = attachments_state
            .draft
            .set_text("Compare these two tables and say which one is right.");
        let _ = attachments_state.draft.push_attachment(ComposerAttachment {
            asset: AssetRef::new("/home/demo/tide-oslo.png"),
            name: "tide-oslo.png".to_owned(),
            byte_size: 84_000,
            is_image: true,
            upload_percent: None,
        });
        let _ = attachments_state.draft.push_attachment(ComposerAttachment {
            asset: AssetRef::new("/home/demo/tides-api.pdf"),
            name: "tides-api.pdf".to_owned(),
            byte_size: 212_000,
            is_image: false,
            upload_percent: None,
        });
        let _ = attachments_state.draft.push_attachment(ComposerAttachment {
            asset: AssetRef::new("/home/demo/harbour.png"),
            name: "harbour.png".to_owned(),
            byte_size: 64_000,
            is_image: true,
            upload_percent: Some(62),
        });

        let mut working_state = ComposerWidgetState::new();
        let _ = working_state
            .draft
            .set_text("When that is done, open the pull request.");

        let question_state = ComposerWidgetState::new();

        let ended_state = ComposerWidgetState::new();

        let mut multiline_state = ComposerWidgetState::new();
        let ten_lines = (1..=10)
            .map(|n| format!("Line {n}: check Oslo harbour tide offset for 25 October."))
            .collect::<Vec<_>>()
            .join("\n");
        let _ = multiline_state.draft.set_text(ten_lines);

        let question = Question {
            title: "Which harbours should the picker show first?".to_owned(),
            prompt: None,
            options: vec![
                QuestionOption {
                    label: "Nearest to the visitor".to_owned(),
                    description: None,
                    selected: true,
                },
                QuestionOption {
                    label: "Alphabetical".to_owned(),
                    description: None,
                    selected: false,
                },
                QuestionOption {
                    label: "Most viewed this week".to_owned(),
                    description: None,
                    selected: false,
                },
            ],
            multi_select: false,
            tabs: Vec::new(),
            active_tab: None,
            review: Vec::new(),
            allow_free_text: false,
            focus: QuestionFocus::Choice,
            cursor: None,
        };

        Self {
            config,
            single_composer,
            starting_state,
            empty_state,
            attachments_state,
            working_state,
            question_state,
            ended_state,
            multiline_state,
            question,
            model_catalog: synthetic_model_catalog(),
            rects_printed: false,
            frame_count: 0,
            simulated_drop_index: 0,
            simulate_drop_hover: false,
        }
    }

    fn deliver_simulated_host_drop(&mut self) {
        if self.attachments_state.last_drop_rect().is_none() {
            return;
        }
        self.simulated_drop_index += 1;
        let name = format!("tide-chart-{}.png", self.simulated_drop_index);
        let offer = DroppedFileOffer::with_size(format!("/home/demo/{name}"), 96_000);
        if let Ok(actions) = self.attachments_state.offer_dropped_files(&[offer]) {
            for action in actions {
                if let ComposerAction::AttachImage(ImageAttachmentData::DroppedPath { path }) = action {
                    let _ = self.attachments_state.draft.push_attachment(ComposerAttachment {
                        asset: AssetRef::new(path),
                        name: name.clone(),
                        byte_size: 96_000,
                        is_image: true,
                        upload_percent: None,
                    });
                }
            }
        }
    }

    fn draw_card(ui: &mut egui::Ui, heading: &str, needs_attention: bool, body: impl FnOnce(&mut egui::Ui)) {
        let border = if needs_attention {
            Stroke::new(1.5, theme::PALETTE_YELLOW())
        } else {
            Stroke::new(1.2, theme::blend(theme::BORDER_SUBTLE(), theme::ACCENT(), 0.32))
        };
        let frame = egui::Frame::new()
            .fill(theme::PANEL_BG())
            .stroke(border)
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(14));

        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(heading).size(12.5).color(theme::FG_SOFT()));
            ui.add_space(6.0);
            body(ui);
        });
    }

    fn show_single_panel(&mut self, ui: &mut egui::Ui, state: SinglePanelState) {
        let panel_frame = egui::Frame::new().fill(theme::PANEL_BG()).inner_margin(Margin::ZERO);
        egui::CentralPanel::default().frame(panel_frame).show(ui, |ui| {
            let body_rect = ui.available_rect_before_wrap();
            let layout = style::text_layout(body_rect.width(), 1.0);
            let field_text = FieldText::for_body_size(layout.body_size, ui.ctx().pixels_per_point());
            let composer_col_width = layout.column_width.max(120.0);
            let side_pad = ((body_rect.width() - composer_col_width) * 0.5).max(12.0);
            let x_min = body_rect.min.x + side_pad;
            let x_max = (body_rect.max.x - side_pad).max(x_min + 40.0);
            let col_w = x_max - x_min;

            let (process_life, active) = match state {
                SinglePanelState::Starting => (AgentProcessLife::NotStarted, false),
                SinglePanelState::Live => (AgentProcessLife::Alive, self.config.focus),
                SinglePanelState::Ended => (AgentProcessLife::Ended, false),
                SinglePanelState::ModelRest => (AgentProcessLife::Alive, false),
                SinglePanelState::ModelFocus
                | SinglePanelState::ModelDisabled
                | SinglePanelState::ModelPicker
                | SinglePanelState::ModelPending => (AgentProcessLife::Alive, true),
            };
            let enabled = process_life == AgentProcessLife::Alive;

            let planned = self.single_composer.plan_frame_layout(
                ui,
                conversation_composer::ComposerLayoutInput {
                    id_salt: "single-panel-composer",
                    active,
                    enabled,
                    panel_height: body_rect.height(),
                    composer_width: col_w,
                    file_drop_hovered: false,
                    field_text,
                    outer_margin: 16.0,
                    // This panel shows no card.
                    card_open: false,
                },
            );
            let bottom_margin = 12.0_f32;
            let top_gap = 4.0_f32;
            let reserved_h =
                (planned.predicted_composer_height + top_gap + bottom_margin).clamp(72.0, body_rect.height());
            let split_y = (body_rect.max.y - reserved_h).max(body_rect.min.y);

            let transcript_rect = egui::Rect::from_min_max(
                egui::pos2(x_min, body_rect.min.y + 18.0),
                egui::pos2(x_max, (split_y - 8.0).max(body_rect.min.y + 18.0)),
            );
            let mut transcript_ui = ui.new_child(egui::UiBuilder::new().max_rect(transcript_rect));
            transcript_ui.spacing_mut().item_spacing.y = 10.0;
            transcript_ui.label(
                RichText::new("Checked all four harbour tide tables. Ready for the next check.")
                    .size(layout.body_size)
                    .color(theme::FG()),
            );

            let composer_rect = egui::Rect::from_min_max(
                egui::pos2(x_min, split_y + top_gap),
                egui::pos2(x_max, (body_rect.max.y - bottom_margin).max(split_y + top_gap)),
            );
            let mut composer_ui = ui.new_child(egui::UiBuilder::new().max_rect(composer_rect));
            self.show_single_panel_composer(
                &mut composer_ui,
                state,
                process_life,
                active,
                body_rect.height(),
                planned,
                field_text,
            );
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn show_single_panel_composer(
        &mut self,
        composer_ui: &mut egui::Ui,
        state: SinglePanelState,
        process_life: AgentProcessLife,
        active: bool,
        panel_height: f32,
        planned: conversation_composer::ComposerFrameLayout,
        field_text: FieldText,
    ) {
        let active_chip = ModelChipState {
            model: "Opus 5.5".to_owned(),
            effort: Some("High".to_owned()),
            is_pending: false,
            is_failed: false,
        };
        let pending_chip = ModelChipState {
            model: "Sonnet 5.5".to_owned(),
            effort: Some("Medium".to_owned()),
            is_pending: true,
            is_failed: false,
        };
        let active_selection = ModelSelection {
            model_id: Some("claude-opus-5-5".to_owned()),
            effort: Some("high".to_owned()),
        };
        let mut props = ComposerProps::new("single-panel-composer");
        props.agent_kind = Some(AgentKind::Claude);
        props.process_life = process_life;
        props.active = active;
        props.panel_height = Some(panel_height);
        props.frame_layout = Some(planned);
        props.field_text = field_text;
        match state {
            SinglePanelState::Starting | SinglePanelState::Live | SinglePanelState::Ended => {
                props.model_label = Some("Opus 5.5 · high");
            }
            SinglePanelState::ModelRest | SinglePanelState::ModelFocus | SinglePanelState::ModelPicker => {
                props.model_catalog = Some(&self.model_catalog);
                props.model_chip = Some(&active_chip);
                props.model_selection = Some(&active_selection);
            }
            SinglePanelState::ModelDisabled => {
                props.model_catalog = Some(&self.model_catalog);
                props.model_chip = Some(&active_chip);
                props.model_selection = Some(&active_selection);
                props.model_read_only = true;
            }
            SinglePanelState::ModelPending => {
                props.model_catalog = Some(&self.model_catalog);
                props.model_chip = Some(&pending_chip);
                props.model_selection = Some(&active_selection);
                props.model_change_pending = true;
            }
        }
        let out = show(composer_ui, &mut self.single_composer, &props);
        self.frame_count = self.frame_count.saturating_add(1);
        if self.config.print_rects && (!self.rects_printed && self.frame_count >= 3 || out.model_picker_active) {
            if !self.rects_printed && self.frame_count >= 3 {
                self.rects_printed = true;
            }
            let row = self.single_composer.last_action_row_rect();
            let chip = self.single_composer.last_model_chip_rect();
            println!("RECTS picker={} row={row:?} chip={chip:?}", out.model_picker_active);
        }
    }
}

impl eframe::App for GalleryApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let _ = theme::apply(&ctx, self.config.appearance);

        if let Some(state) = self.config.single_state {
            self.show_single_panel(ui, state);
            return;
        }

        let panel_frame = egui::Frame::new().fill(theme::BG()).inner_margin(Margin::same(20));
        egui::CentralPanel::default().frame(panel_frame).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.columns(2, |columns| {
                    columns[0].spacing_mut().item_spacing.y = 16.0;
                    columns[1].spacing_mut().item_spacing.y = 16.0;

                    Self::draw_card(&mut columns[0], "Starting agent (disabled)", false, |ui| {
                        let mut props = ComposerProps::new("gallery-starting");
                        props.agent_kind = Some(AgentKind::Claude);
                        props.active = false;
                        props.process_life = AgentProcessLife::NotStarted;
                        props.model_label = Some("Opus 5.5 · high");
                        let _ = show(ui, &mut self.starting_state, &props);
                    });

                    Self::draw_card(&mut columns[0], "Empty field (focused)", false, |ui| {
                        let mut props = ComposerProps::new("gallery-empty");
                        props.agent_kind = Some(AgentKind::Claude);
                        props.model_label = Some("Opus 5.5 · high");
                        let _ = show(ui, &mut self.empty_state, &props);
                    });

                    Self::draw_card(&mut columns[0], "Attachments (ready + uploading)", false, |ui| {
                        ui.horizontal(|ui| {
                            if ui.button("Simulate host drop").clicked() {
                                self.deliver_simulated_host_drop();
                            }
                            ui.checkbox(&mut self.simulate_drop_hover, "Drag hover");
                        });
                        let mut props = ComposerProps::new("gallery-attachments");
                        props.agent_kind = Some(AgentKind::Claude);
                        props.active = false;
                        props.model_label = Some("Opus 5.5 · high");
                        props.file_drop_hovered = self.simulate_drop_hover;
                        let _ = show(ui, &mut self.attachments_state, &props);
                    });

                    Self::draw_card(&mut columns[0], "Agent working (Stop button)", false, |ui| {
                        let mut props = ComposerProps::new("gallery-working");
                        props.agent_kind = Some(AgentKind::Claude);
                        props.active = false;
                        props.agent_state = AgentState::Working;
                        props.model_label = Some("Opus 5.5 · high");
                        let _ = show(ui, &mut self.working_state, &props);
                    });

                    Self::draw_card(&mut columns[1], "Question card (asking)", true, |ui| {
                        let mut props = ComposerProps::new("gallery-question");
                        props.agent_kind = Some(AgentKind::Claude);
                        props.active = false;
                        props.agent_state = AgentState::Asking;
                        props.model_label = Some("Opus 5.5 · high");
                        props.question = Some(&self.question);
                        let _ = show(ui, &mut self.question_state, &props);
                    });

                    Self::draw_card(&mut columns[1], "Multi-line (8-line cap, active Send)", false, |ui| {
                        let mut props = ComposerProps::new("gallery-multiline");
                        props.agent_kind = Some(AgentKind::Claude);
                        props.active = false;
                        props.model_label = Some("Opus 5.5 · high");
                        let _ = show(ui, &mut self.multiline_state, &props);
                    });

                    Self::draw_card(&mut columns[1], "Ended agent (disabled)", false, |ui| {
                        let mut props = ComposerProps::new("gallery-ended");
                        props.agent_kind = Some(AgentKind::Claude);
                        props.active = false;
                        props.process_life = AgentProcessLife::Ended;
                        props.model_label = Some("Opus 5.5 · high");
                        let _ = show(ui, &mut self.ended_state, &props);
                    });
                });
            });
        });
    }
}

fn gallery_fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "inter".to_owned(),
        Arc::new(typeface::interface_face(include_bytes!(
            "../assets/fonts/InterVariable.ttf"
        ))),
    );
    fonts.font_data.insert(
        "jetbrains-mono".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/JetBrainsMono-Regular.ttf"
        ))),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "inter".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "jetbrains-mono".to_owned());
    typeface::register_italic_face(&mut fonts);
    fonts
}

fn parse_args() -> CliConfig {
    let mut cfg = CliConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--theme" => {
                if let Some(val) = args.next() {
                    cfg.appearance = if val.eq_ignore_ascii_case("light") {
                        AppearanceTheme::Light
                    } else {
                        AppearanceTheme::Dark
                    };
                }
            }
            "--state" => {
                if let Some(val) = args.next() {
                    cfg.single_state = match val.as_str() {
                        "starting" => Some(SinglePanelState::Starting),
                        "live" => Some(SinglePanelState::Live),
                        "ended" => Some(SinglePanelState::Ended),
                        "model-rest" => Some(SinglePanelState::ModelRest),
                        "model-focus" => Some(SinglePanelState::ModelFocus),
                        "model-disabled" => Some(SinglePanelState::ModelDisabled),
                        "model-picker" => Some(SinglePanelState::ModelPicker),
                        "model-pending" => Some(SinglePanelState::ModelPending),
                        _ => None,
                    };
                }
            }
            "--width" => {
                if let Some(val) = args.next()
                    && let Ok(parsed) = val.parse::<f32>()
                    && parsed.is_finite()
                {
                    cfg.width = parsed.clamp(320.0, 2560.0);
                }
            }
            "--height" => {
                if let Some(val) = args.next()
                    && let Ok(parsed) = val.parse::<f32>()
                    && parsed.is_finite()
                {
                    cfg.height = parsed.clamp(200.0, 1600.0);
                }
            }
            "--focus" => cfg.focus = true,
            "--print-rects" => cfg.print_rects = true,
            _ => {}
        }
    }
    cfg
}

fn main() -> eframe::Result {
    let config = parse_args();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([config.width, config.height])
            .with_title("Conversation Composer Gallery"),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "Conversation Composer Gallery",
        options,
        Box::new(move |cc| Ok(Box::new(GalleryApp::new(&cc.egui_ctx, config)))),
    )
}
