//! Secrets tab: named secrets injected as environment variables into local agent panels.
//!
//! Secret names live in `Config.secrets.names`, while secret values go directly to
//! [`NamedSecretWorkbench`] on its background worker thread. Values are masked while
//! typed, scrubbed from undo history and text buffers immediately on submit, cancel,
//! save, revert, close, or drop, and never rendered back to the screen or written to
//! YAML or session files.

use egui::{
    Align, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder,
    Vec2,
};
use horizon_core::Config;
use horizon_core::named_secrets::{
    MAX_NAME_CHARS, MAX_NAMED_SECRETS, MAX_VALUE_BYTES, NamedSecretError, NamedSecretState, NamedSecretWorkbench,
    SecretName, check_value,
};
use zeroize::{Zeroize as _, Zeroizing};

use super::widgets::{self, CardScope, TextWellOptions};
use crate::theme;

const VALUE_CHAR_LIMIT: usize = MAX_VALUE_BYTES;
const NAME_SIZE: f32 = 13.0;
const STATE_SIZE: f32 = 12.0;
const MIN_FIELD_WIDTH: f32 = 110.0;
const PRESENT_MASKED_LABEL: &str = "•••••••• · Stored on this computer";
const SECRETS_NOTE: &str = "Each named secret becomes an environment variable in every local agent panel that \
    Horizon starts from now on. Running panels keep the environment from their launch. Plain Shell, Command, SSH, \
    Browser, Device, and remote machine panels never receive named secrets. Secret values stay in this computer's \
    private secrets store and are never written to settings or session files.";

/// Transient text buffers for the Secrets tab, zeroized on submit, close, or drop.
#[derive(Default)]
pub(super) struct SecretInputs {
    name: String,
    value: Zeroizing<String>,
    replacing: Option<SecretName>,
    replacement: Zeroizing<String>,
    confirming: Option<SecretName>,
    refusal: Option<String>,
    count: usize,
    count_line: String,
    parsed: Vec<(String, SecretName)>,
}

impl Drop for SecretInputs {
    fn drop(&mut self) {
        self.scrub();
    }
}

impl SecretInputs {
    fn parsed_names(&mut self, names: &[String]) -> Vec<(String, SecretName)> {
        let unchanged =
            self.parsed.len() == names.len() && self.parsed.iter().zip(names).all(|((drawn, _), name)| drawn == name);
        if unchanged {
            return std::mem::take(&mut self.parsed);
        }
        names
            .iter()
            .filter_map(|text| SecretName::parse(text).ok().map(|name| (text.clone(), name)))
            .collect()
    }

    fn count_text(&mut self, names: &[String]) -> &str {
        if self.count != names.len() || self.count_line.is_empty() {
            self.count = names.len();
            self.count_line = format!("{} of {MAX_NAMED_SECRETS} names", names.len());
        }
        &self.count_line
    }

    /// Zeroize all typed buffers and clear transient inline row state.
    pub(super) fn scrub(&mut self) {
        self.name.zeroize();
        self.value.zeroize();
        self.replacement.zeroize();
        self.replacing = None;
        self.confirming = None;
        self.refusal = None;
    }

    fn take(buffer: &mut Zeroizing<String>) -> Zeroizing<Vec<u8>> {
        let bytes = Zeroizing::new(buffer.as_bytes().to_vec());
        buffer.zeroize();
        bytes
    }
}

/// Render the Secrets settings section as two cards: Named secrets and Add a secret.
/// Returns `true` when `config.secrets.names` changed.
pub(super) fn render(
    ui: &mut Ui,
    config: &mut Config,
    workbench: &mut NamedSecretWorkbench,
    inputs: &mut SecretInputs,
) -> bool {
    let mut changed = false;
    let names = inputs.parsed_names(&config.secrets.names);
    let _ = inputs.count_text(&config.secrets.names);
    let count_line = std::mem::take(&mut inputs.count_line);

    widgets::cards_grid(ui, 2, |ui, index| match index {
        0 => {
            let mut count_tag = |ui: &mut Ui| {
                widgets::status_tag(ui, &count_line, theme::FG_SOFT());
            };
            widgets::card(ui, "NAMED SECRETS", Some(&mut count_tag), |ui, scope| {
                changed |= render_names(ui, scope, &names, workbench, inputs, config);
                if let Some(error) = workbench.take_failure() {
                    scope.body_row(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Local secrets store: {error}"))
                                    .color(theme::PALETTE_RED())
                                    .size(STATE_SIZE),
                            )
                            .wrap(),
                        );
                    });
                }
            });
        }
        _ => {
            widgets::card(ui, "ADD A SECRET", None, |ui, scope| {
                scope.body_row(ui, |ui| {
                    changed |= render_add(ui, config, workbench, inputs);
                    if let Some(refusal) = inputs.refusal.as_deref() {
                        ui.add_space(8.0);
                        ui.add(
                            egui::Label::new(RichText::new(refusal).color(theme::PALETTE_RED()).size(STATE_SIZE))
                                .wrap(),
                        );
                    }
                });
                scope.note_row(ui, SECRETS_NOTE);
            });
        }
    });

    inputs.count_line = count_line;
    inputs.parsed = names;
    changed
}

fn render_names(
    ui: &mut Ui,
    scope: &mut CardScope,
    names: &[(String, SecretName)],
    workbench: &mut NamedSecretWorkbench,
    inputs: &mut SecretInputs,
    config: &mut Config,
) -> bool {
    let mut changed = false;
    if names.is_empty() {
        scope.note_row(
            ui,
            "No named secrets configured yet. Add one in the Add a secret card and start a local agent panel.",
        );
        return false;
    }

    let mut delete_clicked = None;
    let mut replace_clicked = None;
    for (_, name) in names {
        scope.body_row(ui, |ui| {
            let inner_width = ui.available_width().max(1.0);
            let state = workbench.state_of(name.as_str());

            if inner_width >= 440.0 {
                ui.horizontal(|ui| {
                    ui.set_width(inner_width);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if widgets::danger_button(ui, "Delete").clicked() {
                            delete_clicked = Some(name.clone());
                        }
                        if widgets::secondary_button(ui, "Replace value").clicked() {
                            replace_clicked = Some(name.clone());
                        }
                        let remaining = ui.available_width().max(1.0);
                        ui.allocate_ui_with_layout(Vec2::new(remaining, 0.0), Layout::top_down(Align::LEFT), |ui| {
                            ui.set_width(remaining);
                            render_secret_identity(ui, name.as_str(), state);
                        });
                    });
                });
            } else {
                render_secret_identity(ui, name.as_str(), state);
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    if widgets::secondary_button(ui, "Replace value").clicked() {
                        replace_clicked = Some(name.clone());
                    }
                    if widgets::danger_button(ui, "Delete").clicked() {
                        delete_clicked = Some(name.clone());
                    }
                });
            }

            if inputs.replacing.as_ref() == Some(name) {
                ui.add_space(10.0);
                render_replacement(ui, name, workbench, inputs);
            }
            if inputs.confirming.as_ref() == Some(name) {
                ui.add_space(10.0);
                if render_delete_question(ui, name, inputs) {
                    workbench.delete(name.clone());
                    config.secrets.names.retain(|text| text != name.as_str());
                    changed = true;
                    delete_clicked = None;
                }
            }
        });
    }

    if let Some(name) = replace_clicked {
        inputs.replacement.zeroize();
        inputs.replacing = Some(name);
        inputs.confirming = None;
    }
    if let Some(name) = delete_clicked
        && !changed
    {
        inputs.confirming = Some(name);
        inputs.replacing = None;
    }
    changed
}

fn render_secret_identity(ui: &mut Ui, name: &str, state: NamedSecretState) {
    cut_label(ui, name, NAME_SIZE, theme::FG(), true);
    ui.add_space(4.0);
    match state {
        NamedSecretState::Present => {
            ui.add(
                egui::Label::new(
                    RichText::new(PRESENT_MASKED_LABEL)
                        .color(theme::FG_SOFT())
                        .size(STATE_SIZE),
                )
                .wrap(),
            );
        }
        NamedSecretState::NoValue => {
            widgets::status_tag(ui, state.text(), theme::PALETTE_YELLOW());
        }
        NamedSecretState::Unavailable => {
            widgets::status_tag(ui, state.text(), theme::PALETTE_RED());
        }
        NamedSecretState::Checking => {
            ui.add(egui::Label::new(RichText::new(state.text()).color(theme::FG_SOFT()).size(STATE_SIZE)).wrap());
        }
    }
}

fn render_replacement(ui: &mut Ui, name: &SecretName, workbench: &mut NamedSecretWorkbench, inputs: &mut SecretInputs) {
    let ready = !inputs.replacement.is_empty();
    let mut store = false;
    let mut cancel = false;
    let mut enter_submitted = false;
    let inner_width = ui.available_width().max(1.0);

    if inner_width >= 360.0 {
        let field_width = (inner_width - 156.0).max(MIN_FIELD_WIDTH);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            enter_submitted = value_field(
                ui,
                &mut inputs.replacement,
                ("named-secret-replacement", name.as_str()),
                field_width,
            );
            store = widgets::primary_button(ui, "Store", ready).clicked();
            cancel = widgets::secondary_button(ui, "Cancel").clicked();
        });
    } else {
        enter_submitted = value_field(
            ui,
            &mut inputs.replacement,
            ("named-secret-replacement", name.as_str()),
            inner_width,
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            store = widgets::primary_button(ui, "Store", ready).clicked();
            cancel = widgets::secondary_button(ui, "Cancel").clicked();
        });
    }

    if store || (enter_submitted && ready) {
        let value = SecretInputs::take(&mut inputs.replacement);
        if store_value(name.clone(), value, workbench, &mut inputs.refusal) {
            inputs.replacing = None;
        }
        return;
    }
    if cancel {
        inputs.replacement.zeroize();
        inputs.replacing = None;
    }
}

fn render_delete_question(ui: &mut Ui, name: &SecretName, inputs: &mut SecretInputs) -> bool {
    ui.add(
        egui::Label::new(
            RichText::new(format!(
                "Delete {}? The stored value on this computer will be removed, and local agent panels started \
                 afterward will not receive {}. Already-running panels keep their launch environment.",
                name.as_str(),
                name.as_str()
            ))
            .color(theme::PALETTE_YELLOW())
            .size(STATE_SIZE),
        )
        .wrap(),
    );
    ui.add_space(8.0);
    let mut confirmed = false;
    let mut cancelled = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        confirmed = widgets::danger_button(ui, "Confirm delete").clicked();
        cancelled = widgets::secondary_button(ui, "Cancel").clicked();
    });
    if confirmed || cancelled {
        inputs.confirming = None;
    }
    confirmed
}

fn render_add(
    ui: &mut Ui,
    config: &mut Config,
    workbench: &mut NamedSecretWorkbench,
    inputs: &mut SecretInputs,
) -> bool {
    let full = config.secrets.names.len() >= MAX_NAMED_SECRETS;
    let ready = !inputs.name.trim().is_empty() && !inputs.value.is_empty() && !full;
    let mut added = false;
    let mut enter_submitted = false;
    let inner_width = ui.available_width().max(1.0);
    let name_id = ui.scope_id().with("named-secret-name");

    if inner_width >= 440.0 {
        let button_allowance = 88.0;
        let fields_width = (inner_width - button_allowance - 16.0).max(MIN_FIELD_WIDTH * 2.0);
        let half = (fields_width * 0.5).max(MIN_FIELD_WIDTH);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let _ = widgets::text_well(
                ui,
                name_id,
                &mut inputs.name,
                TextWellOptions {
                    hint: "EXAMPLE_AGENT_TOKEN",
                    width: half,
                    monospace: true,
                    invalid: false,
                    char_limit: Some(MAX_NAME_CHARS),
                },
            );
            enter_submitted = value_field(ui, &mut inputs.value, "named-secret-value", half);
            added = widgets::primary_button(ui, "Store", ready).clicked();
        });
    } else {
        let _ = widgets::text_well(
            ui,
            name_id,
            &mut inputs.name,
            TextWellOptions {
                hint: "EXAMPLE_AGENT_TOKEN",
                width: inner_width,
                monospace: true,
                invalid: false,
                char_limit: Some(MAX_NAME_CHARS),
            },
        );
        ui.add_space(8.0);
        enter_submitted = value_field(ui, &mut inputs.value, "named-secret-value", inner_width);
        ui.add_space(8.0);
        added = widgets::primary_button(ui, "Store", ready).clicked();
    }

    if added || (enter_submitted && ready) {
        add_secret(config, workbench, inputs)
    } else {
        false
    }
}

fn add_secret(config: &mut Config, workbench: &mut NamedSecretWorkbench, inputs: &mut SecretInputs) -> bool {
    let full = config.secrets.names.len() >= MAX_NAMED_SECRETS;
    match SecretName::parse(inputs.name.trim()) {
        Ok(name) if config.secrets.names.iter().any(|existing| existing == name.as_str()) => {
            inputs.refusal = Some(format!("{name} is already configured on this computer"));
            false
        }
        Ok(_) if full => {
            inputs.refusal = Some(format!("Horizon keeps at most {MAX_NAMED_SECRETS} named secrets"));
            false
        }
        Ok(name) => {
            let value = SecretInputs::take(&mut inputs.value);
            if store_value(name.clone(), value, workbench, &mut inputs.refusal) {
                config.secrets.names.push(name.as_str().to_owned());
                inputs.name.zeroize();
                true
            } else {
                false
            }
        }
        Err(error) => {
            inputs.refusal = Some(error.to_string());
            false
        }
    }
}

fn value_field(ui: &mut Ui, buffer: &mut Zeroizing<String>, salt: impl egui::AsIdSalt, width: f32) -> bool {
    let id = ui.scope_id().with(salt);
    let width = width.max(MIN_FIELD_WIDTH);
    let (rect, well) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::CLICK);
    let _ = well.clone().on_hover_cursor(egui::CursorIcon::Text);
    let focused = ui.memory(|memory| memory.has_focus(id));
    let hovered = ui
        .input(|input| input.pointer.hover_pos())
        .is_some_and(|pos| rect.contains(pos));

    let stroke_color = if focused {
        theme::alpha(theme::ACCENT(), 200)
    } else if hovered {
        theme::BORDER_STRONG()
    } else {
        theme::BORDER_SUBTLE()
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(8),
        theme::BG(),
        Stroke::new(1.0, stroke_color),
        StrokeKind::Inside,
    );

    let text_rect = Rect::from_min_max(
        Pos2::new(rect.min.x + 10.0, rect.min.y + 2.0),
        Pos2::new(rect.max.x - 10.0, rect.max.y - 2.0),
    );
    let mut editor = ui.new_child(
        UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::left_to_right(Align::Center))
            .id_salt(id.with("editor")),
    );
    editor.visuals_mut().weak_text_color = Some(theme::FG_DIM());
    let mut output = egui::TextEdit::singleline(&mut **buffer)
        .id(id)
        .frame(Frame::NONE)
        .password(true)
        .char_limit(VALUE_CHAR_LIMIT)
        .font(FontId::proportional(13.0))
        .text_color(theme::FG())
        .align(egui::Align2::LEFT_CENTER)
        .margin(Margin::ZERO)
        .hint_text(RichText::new("Secret value").size(13.0))
        .desired_width(text_rect.width())
        .min_size(text_rect.size())
        .show(&mut editor);
    output.state.clear_undoer();
    let submitted = output.response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    output.state.store(ui.ctx(), output.response.id);
    if well.clicked() {
        output.response.request_focus();
    }
    submitted
}

fn cut_label(ui: &mut Ui, text: &str, size: f32, color: egui::Color32, strong: bool) -> egui::Response {
    let mut rich = RichText::new(text).color(color).size(size).monospace();
    if strong {
        rich = rich.strong();
    }
    let whole = egui::WidgetText::from(rich.clone()).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Body,
    );
    let response = ui.add(egui::Label::new(rich).truncate());
    if response.rect.width() + 1.0 < whole.size().x {
        return response.on_hover_text(text.to_owned());
    }
    response
}

fn store_value(
    name: SecretName,
    value: Zeroizing<Vec<u8>>,
    workbench: &mut NamedSecretWorkbench,
    refusal: &mut Option<String>,
) -> bool {
    match check_value(&name, &value) {
        Ok(()) => {
            *refusal = None;
            workbench.store(name, value);
            true
        }
        Err(error) => {
            *refusal = Some(refusal_line(&error, &name));
            false
        }
    }
}

fn refusal_line(error: &NamedSecretError, name: &SecretName) -> String {
    match error {
        NamedSecretError::InvalidValue { .. } => {
            format!("The value of {name} is empty or larger than {MAX_VALUE_BYTES} bytes")
        }
        NamedSecretError::ValueNotText { .. } => {
            format!("The value of {name} contains a NUL byte or line break, or is not valid UTF-8 text")
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use horizon_core::named_secrets::{
        NamedSecretState, NamedSecretVault, NamedSecretWorkbench, SecretName, SecretStore,
    };
    use horizon_core::{Config, RuntimeState, StartupDecision};
    use zeroize::Zeroizing;

    use super::{PRESENT_MASKED_LABEL, SecretInputs, add_secret, render};
    use crate::app::settings::SettingsTab;
    use crate::app::test_support::{raw_input, run_app_frame_with_input, test_app_with_startup};
    use crate::test_egui::DiscardTextures;

    const STORED_SECRET: &str = "DEMO_STORED_SECRET_77c1";
    const TYPED_SECRET: &str = "DEMO_TYPED_SECRET_91b4";

    fn collect_painted_strings(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
                egui::Shape::Vec(nested) => {
                    for item in nested {
                        walk(item, out);
                    }
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut texts);
        }
        texts
    }

    fn wait_until_idle(bench: &mut NamedSecretWorkbench) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while bench.is_busy() && Instant::now() < deadline {
            bench.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!bench.is_busy(), "named secret workbench did not settle");
    }

    fn typed_inputs(name: &str, value: &str) -> SecretInputs {
        SecretInputs {
            name: name.to_owned(),
            value: Zeroizing::new(value.to_owned()),
            replacing: None,
            replacement: Zeroizing::default(),
            confirming: None,
            refusal: None,
            count: 0,
            count_line: String::new(),
            parsed: Vec::new(),
        }
    }

    #[test]
    fn secrets_tab_renders_masked_rows_and_never_paints_stored_or_typed_secret_values() {
        let store = SecretStore::in_memory().expect("in-memory store");
        store
            .write("named/EXAMPLE_AGENT_TOKEN", STORED_SECRET.as_bytes())
            .expect("seed stored secret");
        let vault = Arc::new(NamedSecretVault::from_memory(store));
        let mut config = Config {
            secrets: horizon_core::SecretsConfig {
                names: vec!["EXAMPLE_AGENT_TOKEN".to_owned(), "MISSING_AGENT_TOKEN".to_owned()],
            },
            ..Config::default()
        };
        let names = config.secrets.secret_names();
        let mut bench = NamedSecretWorkbench::spawn(vault, &names, None);
        wait_until_idle(&mut bench);

        let mut inputs = typed_inputs("NEXT_TOKEN", TYPED_SECRET);

        let ctx = egui::Context::default();
        let output = ctx
            .run_ui(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = render(ui, &mut config, &mut bench, &mut inputs);
                });
            })
            .discard_textures();
        let texts = collect_painted_strings(&output.shapes);

        for expected in [
            "NAMED SECRETS",
            "ADD A SECRET",
            "EXAMPLE_AGENT_TOKEN",
            PRESENT_MASKED_LABEL,
            "MISSING_AGENT_TOKEN",
            "No value on this computer",
            "2 of 64 names",
            "Replace value",
            "Delete",
            "Store",
        ] {
            assert!(
                texts.iter().any(|painted| painted.contains(expected)),
                "missing expected text {expected:?} in {texts:?}"
            );
        }
        for forbidden in [STORED_SECRET, TYPED_SECRET] {
            assert!(
                !texts.iter().any(|painted| painted.contains(forbidden)),
                "painted shapes leaked secret value {forbidden}: {texts:?}"
            );
        }
    }

    #[test]
    fn secrets_tab_rejects_reserved_names_and_keeps_values_out_of_yaml_on_add() {
        let store = SecretStore::in_memory().expect("in-memory store");
        let vault = Arc::new(NamedSecretVault::from_memory(store));
        let mut bench = NamedSecretWorkbench::spawn(vault, &[], None);
        let mut config = Config::default();

        for bad_name in ["LD_PRELOAD", "RUSTC_WRAPPER", "HOME", "lower_case"] {
            let mut inputs = typed_inputs(bad_name, TYPED_SECRET);
            assert!(!add_secret(&mut config, &mut bench, &mut inputs));
            assert!(inputs.refusal.is_some(), "{bad_name} must populate refusal");
            assert!(config.secrets.names.is_empty());
        }

        let mut valid_inputs = typed_inputs("EXAMPLE_AGENT_TOKEN", TYPED_SECRET);
        assert!(add_secret(&mut config, &mut bench, &mut valid_inputs));
        assert!(valid_inputs.name.is_empty() && valid_inputs.value.is_empty());
        assert_eq!(config.secrets.names, vec!["EXAMPLE_AGENT_TOKEN".to_owned()]);

        let yaml = config.to_yaml().expect("serialize config");
        assert!(yaml.contains("EXAMPLE_AGENT_TOKEN"));
        assert!(!yaml.contains(TYPED_SECRET), "YAML buffer leaked secret value: {yaml}");

        wait_until_idle(&mut bench);
        assert_eq!(bench.state_of("EXAMPLE_AGENT_TOKEN"), NamedSecretState::Present);
    }

    #[test]
    fn held_sqlite_lock_never_stalls_settings_frame_or_submission() {
        let (temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        });
        let db_path = horizon_core::named_secrets::secrets_path(app.session_store.home());
        let seeded = SecretStore::open_or_create(db_path.clone()).expect("create secrets db");
        drop(seeded);

        let (locked_tx, locked_rx) = std::sync::mpsc::channel::<()>();
        let (signal_tx, signal_rx) = std::sync::mpsc::channel::<()>();
        let locked_db = db_path.clone();
        let releaser = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(locked_db).expect("open lock holder");
            conn.execute_batch("BEGIN EXCLUSIVE;")
                .expect("acquire exclusive sqlite lock");
            let _ = locked_tx.send(());
            let _ = signal_rx.recv_timeout(Duration::from_secs(10));
            let _ = conn.execute_batch("ROLLBACK;");
        });
        locked_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("sqlite lock held");

        let vault = Arc::new(NamedSecretVault::from_path(db_path));
        app.named_secrets = NamedSecretWorkbench::spawn(vault, &[], None);
        app.toggle_settings();
        if let Some(editor) = app.settings.as_mut() {
            editor.active_tab = SettingsTab::Secrets;
        }

        let started = Instant::now();
        let name = SecretName::parse("EXAMPLE_AGENT_TOKEN").expect("valid name");
        app.named_secrets
            .store(name.clone(), Zeroizing::new(TYPED_SECRET.as_bytes().to_vec()));
        if let Some(editor) = app.settings.as_mut()
            && let Some(cfg) = editor.editing_config.as_mut()
        {
            cfg.secrets.names.push("EXAMPLE_AGENT_TOKEN".to_owned());
            editor.buffer = cfg.to_yaml().expect("yaml");
        }
        let _ = run_app_frame_with_input(&ctx, &mut app, raw_input([1280.0, 800.0], None));
        let elapsed = started.elapsed();

        let _ = signal_tx.send(());
        assert!(
            elapsed < Duration::from_secs(2),
            "UI frame stalled for {elapsed:?} while secrets.sqlite was exclusively locked"
        );
        assert!(app.named_secrets.is_busy());
        assert_eq!(app.named_secrets.state(&name), NamedSecretState::Checking);

        releaser.join().expect("join releaser");
        wait_until_idle(&mut app.named_secrets);
        assert_eq!(app.named_secrets.state(&name), NamedSecretState::Present);
        drop(temp);
    }
}
