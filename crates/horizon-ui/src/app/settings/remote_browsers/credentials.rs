//! Credential buffers, OS/session store status, and per-reference authentication
//! rows for remote browser providers.

use std::collections::BTreeMap;

use egui::{
    Align, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder,
    Vec2,
};
use horizon_core::Config;
use horizon_core::browser::remote::{
    CredentialBinding, CredentialReference, CredentialStoreKind, RemoteProviderProfile,
};
use horizon_core::remote_browser_credential::{
    CredentialReadiness, CredentialState, CredentialWorkbench, DEFAULT_UNLOCK_TIMEOUT, KeychainState, NoticeKind,
    RemoteCredentialError, UnlockOutcome, UnlockState, WorkbenchNotice, credential_destination,
};
use zeroize::{Zeroize as _, Zeroizing};

use super::super::widgets::{self, CardScope};
use crate::theme;

const MAX_NOTICES: usize = 8;
const MIN_PASSWORD_WIDTH: f32 = 120.0;
const STORES_NOTE: &str = "Session-only values are discarded when Horizon exits. OS-store values persist on this \
    computer only and are never exported. Environment bindings are read from the named launch variables; agent and \
    terminal children inherit them normally.";

/// Identity of one text buffer: the row plus the exact destination a value
/// typed there would be sent to. The Advanced section can change a provider's
/// endpoint or a binding's store and slot while a draft is pending; a draft
/// belongs to the destination it was typed for and is scrubbed, never
/// rebound, when that destination changes.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct InputKey {
    provider: String,
    reference: String,
    destination: String,
}

impl InputKey {
    fn new(provider: &str, profile: &RemoteProviderProfile, reference: &CredentialReference) -> Self {
        Self {
            provider: provider.to_string(),
            reference: reference.as_str().to_string(),
            destination: credential_destination(profile, reference),
        }
    }

    fn matches_notice(&self, notice: &WorkbenchNotice) -> bool {
        notice.provider == self.provider
            && notice.reference.as_str() == self.reference
            && notice.destination == self.destination
    }

    fn same_row(&self, other: &Self) -> bool {
        self.provider == other.provider && self.reference == other.reference
    }
}

/// Per-reference text buffers for the tab. Dropped with the settings editor,
/// and every buffer is overwritten before it goes.
#[derive(Default)]
pub(in crate::app::settings) struct CredentialInputs {
    pub(super) test_check: Option<horizon_core::browser::remote_usage::testing::TestCheck>,
    values: BTreeMap<InputKey, String>,
    notices: Vec<WorkbenchNotice>,
}

impl CredentialInputs {
    /// The buffer for `key`. A draft the same row typed for another
    /// destination is scrubbed first, so it can never be submitted to the
    /// new one.
    fn buffer(&mut self, key: &InputKey) -> &mut String {
        let stale: Vec<InputKey> = self
            .values
            .keys()
            .filter(|existing| existing.same_row(key) && *existing != key)
            .cloned()
            .collect();
        for old_key in stale {
            if let Some(mut text) = self.values.remove(&old_key) {
                text.zeroize();
            }
        }
        self.values.entry(key.clone()).or_default()
    }

    /// Move a typed value out of its buffer into a zeroizing copy; the
    /// buffer is scrubbed at once and the copy is wiped when it drops.
    fn take(&mut self, key: &InputKey) -> Zeroizing<Vec<u8>> {
        let mut text = self.values.remove(key).unwrap_or_default();
        let bytes = Zeroizing::new(text.as_bytes().to_vec());
        text.zeroize();
        bytes
    }

    pub(super) fn absorb(&mut self, notices: Vec<WorkbenchNotice>) {
        self.notices.extend(notices);
        let overflow = self.notices.len().saturating_sub(MAX_NOTICES);
        self.notices.drain(..overflow);
    }

    /// Scrub every draft whose row or destination is no longer in the parsed
    /// configuration, so a provider removed or rebound in the Advanced section (or
    /// by Reset) never keeps a secret that could reappear later.
    pub(super) fn retain_current(&mut self, config: &Config) {
        let current: std::collections::BTreeSet<InputKey> = config
            .browser
            .remote
            .providers
            .iter()
            .flat_map(|(name, profile)| {
                profile
                    .authentication
                    .references()
                    .into_iter()
                    .map(|reference| InputKey::new(name, profile, reference))
                    .collect::<Vec<_>>()
            })
            .collect();
        let stale: Vec<InputKey> = self
            .values
            .keys()
            .filter(|key| !current.contains(*key))
            .cloned()
            .collect();
        for key in stale {
            if let Some(mut text) = self.values.remove(&key) {
                text.zeroize();
            }
        }
    }

    /// The latest notice for exactly this row and destination.
    fn last_notice(&self, key: &InputKey) -> Option<&WorkbenchNotice> {
        self.notices.iter().rev().find(|notice| key.matches_notice(notice))
    }
}

impl Drop for CredentialInputs {
    fn drop(&mut self) {
        for value in self.values.values_mut() {
            // Wipes the whole backing allocation, not only the current
            // length, so an edited-down secret leaves no suffix behind.
            value.zeroize();
        }
    }
}

/// A machine-local binding for a reference the imported profile left
/// unbound: the session store, or the OS store under a slot derived from the
/// provider and reference. Returns whether the editing configuration changed;
/// the YAML buffer is re-serialised by the caller and Save writes it.
pub(super) fn bind_reference(
    config: &mut Config,
    provider: &str,
    reference: &CredentialReference,
    store: CredentialStoreKind,
) -> bool {
    let Some(profile) = config.browser.remote.providers.get_mut(provider) else {
        return false;
    };
    if profile.credential_bindings.contains_key(reference) {
        return false;
    }
    let slot = match store {
        CredentialStoreKind::Session | CredentialStoreKind::Environment => None,
        CredentialStoreKind::OsKeychain => Some(format!("remote-browser/{provider}/{}", reference.as_str())),
    };
    profile
        .credential_bindings
        .insert(reference.clone(), CredentialBinding { store, slot });
    true
}

pub(super) fn render_stores_card(ui: &mut Ui, workbench: &mut CredentialWorkbench) {
    widgets::card(ui, "CREDENTIAL STORES", None, |ui, scope| {
        let locked = workbench.is_store_locked();
        let unlocking = workbench.is_unlocking();
        let locked_collection = workbench.locked_collection().map(str::to_string);
        let (tag_label, tag_color, error_note) = if locked {
            let note = locked_collection.as_deref().map_or_else(
                || "The OS credential store is locked.".to_string(),
                |name| format!("Collection `{name}` is locked."),
            );
            ("Locked", theme::PALETTE_RED(), Some(note))
        } else {
            match workbench.keychain_state() {
                KeychainState::Opening => ("Checking", theme::FG_SOFT(), None),
                KeychainState::Available => ("Available", theme::PALETTE_GREEN(), None),
                KeychainState::Unavailable(error) => ("Unavailable", theme::PALETTE_YELLOW(), Some(error.to_string())),
            }
        };
        scope.setting_row(
            ui,
            "OS credential store",
            error_note.as_deref().unwrap_or(""),
            None,
            96.0,
            |ui| {
                widgets::status_tag(ui, tag_label, tag_color);
            },
        );

        if (locked || unlocking) && workbench.can_unlock() {
            let prompt_desc = if unlocking {
                "Waiting for the system unlock prompt…"
            } else {
                "Open the system prompt to unlock stored remote browser credentials."
            };
            scope.setting_row(ui, "Credential store lock", prompt_desc, None, 196.0, |ui| {
                let label = if unlocking {
                    "Unlocking…"
                } else {
                    "Unlock credential store"
                };
                if widgets::primary_button(ui, label, !unlocking).clicked() {
                    let _ = workbench.request_unlock(DEFAULT_UNLOCK_TIMEOUT);
                }
            });
        }

        if let UnlockState::Finished(outcome) = workbench.unlock_state()
            && (!outcome.is_unlocked() || !locked)
        {
            let (text, color) = unlock_outcome_line(outcome);
            scope.body_row(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(text).color(color).size(12.5)).wrap());
            });
        }

        let count = workbench.session_value_count();
        let count_desc = format!("Held in memory until Horizon exits: {count}");
        scope.setting_row(ui, "Session-only values", &count_desc, None, 88.0, |ui| {
            if widgets::secondary_button_enabled(ui, "Clear all", count > 0).clicked() {
                workbench.clear_session();
            }
        });

        scope.note_row(ui, STORES_NOTE);
    });
}

fn unlock_outcome_line(outcome: &UnlockOutcome) -> (String, egui::Color32) {
    match outcome {
        UnlockOutcome::Unlocked {
            already_unlocked: true, ..
        } => (
            "OS credential store is already unlocked.".to_string(),
            theme::PALETTE_GREEN(),
        ),
        UnlockOutcome::Unlocked {
            collection: Some(name),
            already_unlocked: false,
        } => (
            format!("Unlocked OS credential store collection `{name}`."),
            theme::PALETTE_GREEN(),
        ),
        UnlockOutcome::Unlocked {
            collection: None,
            already_unlocked: false,
        } => ("OS credential store unlocked.".to_string(), theme::PALETTE_GREEN()),
        UnlockOutcome::Dismissed { collection: Some(name) } => (
            format!("Unlock prompt for collection `{name}` was dismissed."),
            theme::PALETTE_RED(),
        ),
        UnlockOutcome::Dismissed { collection: None } => {
            ("Unlock prompt was dismissed.".to_string(), theme::PALETTE_RED())
        }
        UnlockOutcome::TimedOut { collection: Some(name) } => (
            format!("Unlock prompt for collection `{name}` timed out."),
            theme::PALETTE_RED(),
        ),
        UnlockOutcome::TimedOut { collection: None } => ("Unlock prompt timed out.".to_string(), theme::PALETTE_RED()),
        UnlockOutcome::Unsupported => (
            "Programmatic unlock is not supported on this platform.".to_string(),
            theme::PALETTE_YELLOW(),
        ),
        UnlockOutcome::Unavailable(error) => (
            format!("Could not unlock OS credential store: {error}."),
            theme::PALETTE_RED(),
        ),
    }
}

pub(super) fn render_reference_row(
    ui: &mut Ui,
    scope: &mut CardScope,
    provider: &str,
    profile: &RemoteProviderProfile,
    entry: &CredentialReadiness,
    workbench: &mut CredentialWorkbench,
    inputs: &mut CredentialInputs,
) -> Option<CredentialStoreKind> {
    let (reference, store, state) = (&entry.reference, entry.store, entry.state);
    let bound = profile.credential_bindings.contains_key(reference);
    let key = InputKey::new(provider, profile, reference);
    let mut chosen = None;

    scope.body_row(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
            ui.label(
                RichText::new(reference.as_str())
                    .color(theme::FG())
                    .size(13.0)
                    .monospace()
                    .strong(),
            );
            widgets::status_tag(ui, store_label(store, bound), theme::FG_SOFT());
            let (state_text, color) = state_badge(state);
            widgets::status_tag(ui, state_text, color);
        });

        if !bound {
            // An imported profile arrives without bindings: choose where this
            // computer keeps the value, then the row takes it.
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new("Not bound on this computer. Keep the value in:")
                        .size(12.5)
                        .color(theme::FG_SOFT()),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                if widgets::secondary_button(ui, "This session only").clicked() {
                    chosen = Some(CredentialStoreKind::Session);
                }
                let available = workbench.keychain_state() == &KeychainState::Available;
                if widgets::secondary_button_enabled(ui, "OS credential store", available).clicked() {
                    chosen = Some(CredentialStoreKind::OsKeychain);
                }
            });
            return;
        }

        if store == CredentialStoreKind::Environment {
            if let Some(variable) = profile
                .credential_bindings
                .get(reference)
                .and_then(CredentialBinding::environment_variable)
            {
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "Bound to environment variable `{variable}`. The value is read at launch and never shown."
                        ))
                        .size(12.5)
                        .color(theme::FG_SOFT()),
                    )
                    .wrap(),
                );
            }
            return;
        }

        ui.add_space(8.0);
        let inner_width = ui.available_width().max(1.0);
        let show_delete = state == CredentialState::Present;
        let buttons_allowance = if show_delete { 248.0 } else { 172.0 };

        let row = ReferenceRow {
            provider,
            profile,
            reference,
            store,
            state,
            key: &key,
        };
        if inner_width >= buttons_allowance + MIN_PASSWORD_WIDTH + 16.0 {
            let field_width = (inner_width - buttons_allowance - 8.0).max(MIN_PASSWORD_WIDTH);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                password_field(ui, inputs.buffer(&key), provider, reference, field_width);
                render_store_buttons(ui, &row, workbench, inputs);
            });
        } else {
            password_field(ui, inputs.buffer(&key), provider, reference, inner_width);
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                render_store_buttons(ui, &row, workbench, inputs);
            });
        }

        if let Some(notice) = inputs.last_notice(&key)
            && notice_agrees_with(notice, state)
        {
            ui.add_space(6.0);
            let (text, color) = notice_line(notice.kind, notice.error.as_ref());
            ui.add(egui::Label::new(RichText::new(text).color(color).size(12.5)).wrap());
        }
    });

    chosen
}

/// One credential reference of a provider, as its row draws it.
struct ReferenceRow<'a> {
    provider: &'a str,
    profile: &'a RemoteProviderProfile,
    reference: &'a CredentialReference,
    store: CredentialStoreKind,
    state: CredentialState,
    key: &'a InputKey,
}

fn render_store_buttons(
    ui: &mut Ui,
    row: &ReferenceRow<'_>,
    workbench: &mut CredentialWorkbench,
    inputs: &mut CredentialInputs,
) {
    let ReferenceRow {
        provider,
        profile,
        reference,
        store,
        state,
        key,
    } = *row;
    let has_text = !inputs.buffer(key).is_empty();
    match store {
        CredentialStoreKind::Session => {
            if widgets::primary_button(ui, "Set for this session", has_text).clicked() {
                // Every outcome, including a synchronous refusal, arrives
                // as a workbench notice for this row.
                let value = inputs.take(key);
                let _ = workbench.set_session_value(provider, profile, reference, &value);
            }
        }
        CredentialStoreKind::OsKeychain => {
            let available = workbench.keychain_state() == &KeychainState::Available;
            if widgets::primary_button(ui, "Save to OS store", has_text && available).clicked() {
                let value = inputs.take(key);
                let _ = workbench.store_in_keychain(provider, profile, reference, &value);
            }
        }
        CredentialStoreKind::Environment => {}
    }
    if state == CredentialState::Present && widgets::danger_button(ui, "Delete").clicked() {
        let _ = workbench.delete(provider, profile, reference);
    }
}

fn password_field(ui: &mut Ui, buffer: &mut String, provider: &str, reference: &CredentialReference, width: f32) {
    let id = ui
        .scope_id()
        .with(("remote-browser-credential", provider, reference.as_str()));
    let width = width.max(MIN_PASSWORD_WIDTH);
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
    let mut output = egui::TextEdit::singleline(buffer)
        .id(id)
        .frame(Frame::NONE)
        .password(true)
        .char_limit(16_384)
        .font(FontId::proportional(13.0))
        .text_color(theme::FG())
        .align(egui::Align2::LEFT_CENTER)
        .margin(Margin::ZERO)
        .hint_text(RichText::new("value").size(13.0))
        .desired_width(text_rect.width())
        .min_size(text_rect.size())
        .show(&mut editor);
    // Password masking disables clipboard copy, but egui still records plaintext undo.
    output.state.clear_undoer();
    output.state.store(ui.ctx(), output.response.id);
    if well.clicked() {
        output.response.request_focus();
    }
}

fn store_label(store: CredentialStoreKind, bound: bool) -> &'static str {
    match (store, bound) {
        (_, false) => "unbound",
        (CredentialStoreKind::Session, true) => "session-only",
        (CredentialStoreKind::OsKeychain, true) => "OS store",
        (CredentialStoreKind::Environment, true) => "environment",
    }
}

fn state_badge(state: CredentialState) -> (&'static str, egui::Color32) {
    match state {
        CredentialState::Present => ("present", theme::PALETTE_GREEN()),
        CredentialState::Missing => ("missing", theme::PALETTE_YELLOW()),
        CredentialState::Locked => ("locked", theme::PALETTE_RED()),
        CredentialState::StoreUnavailable => ("store unavailable", theme::PALETTE_RED()),
        CredentialState::Checking => ("checking", theme::FG_SOFT()),
    }
}

/// A successful notice is shown only while the row's state still reflects
/// it: an item deleted through another row that shares the OS address turns
/// this row `missing`, and a stale "Saved" would contradict that. Failures
/// are always shown.
fn notice_agrees_with(notice: &WorkbenchNotice, state: CredentialState) -> bool {
    if notice.error.is_some() {
        return true;
    }
    match notice.kind {
        NoticeKind::SessionValueSet | NoticeKind::StoredInKeychain => state == CredentialState::Present,
        NoticeKind::SessionValueCleared | NoticeKind::DeletedFromKeychain => state == CredentialState::Missing,
    }
}

fn notice_line(kind: NoticeKind, error: Option<&RemoteCredentialError>) -> (String, egui::Color32) {
    match (kind, error) {
        (NoticeKind::SessionValueSet, None) => ("Held for this session.".to_string(), theme::PALETTE_GREEN()),
        (NoticeKind::SessionValueCleared, None) => ("Session value cleared.".to_string(), theme::FG_SOFT()),
        (NoticeKind::StoredInKeychain, None) => {
            ("Saved to the OS credential store.".to_string(), theme::PALETTE_GREEN())
        }
        (NoticeKind::DeletedFromKeychain, None) => {
            ("Deleted from the OS credential store.".to_string(), theme::FG_SOFT())
        }
        (NoticeKind::SessionValueSet | NoticeKind::StoredInKeychain, Some(error)) => {
            (format!("Not saved: {error}."), theme::PALETTE_RED())
        }
        (NoticeKind::SessionValueCleared | NoticeKind::DeletedFromKeychain, Some(error)) => {
            (format!("Not deleted: {error}."), theme::PALETTE_RED())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use horizon_core::browser::remote::{
        ControlEndpoint, CredentialBinding, RemoteAdapterKind, RemoteAuthentication, RemoteSessionLimits,
    };

    use super::*;

    fn profile(endpoint: &str, slot: &str) -> RemoteProviderProfile {
        let mut bindings = BTreeMap::new();
        bindings.insert(
            CredentialReference::from("key"),
            CredentialBinding {
                store: CredentialStoreKind::OsKeychain,
                slot: Some(slot.to_string()),
            },
        );
        RemoteProviderProfile {
            adapter: RemoteAdapterKind::Webdriver,
            endpoint: ControlEndpoint::parse(endpoint).expect("endpoint"),
            authentication: RemoteAuthentication::Bearer {
                token_ref: CredentialReference::from("key"),
            },
            credential_bindings: bindings,
            limits: RemoteSessionLimits::default(),
        }
    }

    fn remote_with(provider_name: &str, endpoint: &str) -> horizon_core::browser::remote::RemoteBrowserConfig {
        let mut providers = BTreeMap::new();
        providers.insert(provider_name.to_string(), profile(endpoint, "remote-browser/grid/key"));
        horizon_core::browser::remote::RemoteBrowserConfig {
            providers,
            targets: BTreeMap::new(),
        }
    }

    #[test]
    fn binding_an_unbound_reference_adds_a_machine_local_binding_once() {
        let mut config = Config::default();
        config.browser.remote = remote_with("grid", "https://grid.example.net/wd/hub");
        let grid = config.browser.remote.providers.get_mut("grid").expect("grid");
        grid.credential_bindings.clear();
        let reference = CredentialReference::from("key");

        assert!(bind_reference(
            &mut config,
            "grid",
            &reference,
            CredentialStoreKind::OsKeychain
        ));
        let binding = &config.browser.remote.providers["grid"].credential_bindings[&reference];
        assert_eq!(binding.store, CredentialStoreKind::OsKeychain);
        assert_eq!(binding.slot.as_deref(), Some("remote-browser/grid/key"));

        // Already bound: nothing changes, whatever store is asked for.
        assert!(!bind_reference(
            &mut config,
            "grid",
            &reference,
            CredentialStoreKind::Session
        ));
        assert_eq!(
            config.browser.remote.providers["grid"].credential_bindings[&reference].store,
            CredentialStoreKind::OsKeychain
        );
        assert!(!bind_reference(
            &mut config,
            "absent",
            &reference,
            CredentialStoreKind::Session
        ));

        let token = CredentialReference::from("token");
        assert!(bind_reference(
            &mut config,
            "grid",
            &token,
            CredentialStoreKind::Session
        ));
        let session = &config.browser.remote.providers["grid"].credential_bindings[&token];
        assert_eq!(session.store, CredentialStoreKind::Session);
        assert!(session.slot.is_none());
    }

    #[test]
    fn a_draft_is_scrubbed_when_its_row_points_at_another_destination() {
        let reference = CredentialReference::from("key");
        let mut inputs = CredentialInputs::default();
        let first = InputKey::new("grid", &profile("https://grid.example.net/wd/hub", "a"), &reference);
        inputs.buffer(&first).push_str("typed-for-grid");
        assert_eq!(
            inputs.buffer(&first),
            "typed-for-grid",
            "same destination keeps the draft"
        );

        let moved = InputKey::new("grid", &profile("https://other.example.net/wd/hub", "a"), &reference);
        assert!(inputs.buffer(&moved).is_empty(), "a new endpoint starts empty");
        assert!(
            inputs.values.keys().all(|key| key.destination != first.destination),
            "the old destination's draft is gone"
        );
        assert!(inputs.take(&first).is_empty(), "and can never be submitted");

        let rebound = InputKey::new("grid", &profile("https://other.example.net/wd/hub", "b"), &reference);
        inputs.buffer(&moved).push_str("typed-for-other");
        assert!(inputs.buffer(&rebound).is_empty(), "a new slot starts empty too");
        assert!(inputs.take(&moved).is_empty());

        // A provider removed from the configuration loses its draft too.
        inputs.buffer(&rebound).push_str("typed-then-removed");
        let mut config = Config::default();
        config.browser.remote.providers.insert(
            "elsewhere".to_string(),
            profile("https://third.example.net/wd/hub", "c"),
        );
        inputs.retain_current(&config);
        assert!(
            inputs.values.is_empty(),
            "drafts for rows absent from the config are scrubbed"
        );
        assert!(inputs.take(&rebound).is_empty());
    }

    #[test]
    fn a_successful_notice_is_shown_only_while_the_row_state_agrees() {
        let reference = CredentialReference::from("key");
        let profile = profile("https://grid.example.net/wd/hub", "a");
        let saved = WorkbenchNotice {
            provider: "grid".to_string(),
            reference: reference.clone(),
            destination: credential_destination(&profile, &reference),
            kind: NoticeKind::StoredInKeychain,
            error: None,
        };
        assert!(notice_agrees_with(&saved, CredentialState::Present));
        assert!(
            !notice_agrees_with(&saved, CredentialState::Missing),
            "a delete through an aliased row hides the stale Saved"
        );
        let failed = WorkbenchNotice {
            error: Some(RemoteCredentialError::Locked),
            ..saved.clone()
        };
        assert!(
            notice_agrees_with(&failed, CredentialState::Missing),
            "failures always show"
        );
        let cleared = WorkbenchNotice {
            kind: NoticeKind::SessionValueCleared,
            ..saved
        };
        assert!(notice_agrees_with(&cleared, CredentialState::Missing));
        assert!(!notice_agrees_with(&cleared, CredentialState::Present));
    }

    #[test]
    fn drafts_are_wiped_including_spare_capacity() {
        let reference = CredentialReference::from("key");
        let mut inputs = CredentialInputs::default();
        let key = InputKey::new("grid", &profile("https://grid.example.net/wd/hub", "a"), &reference);
        let buffer = inputs.buffer(&key);
        buffer.push_str("a-much-longer-secret-value");
        buffer.truncate(4);
        let taken = inputs.take(&key);
        assert_eq!(&*taken, b"a-mu");
        assert!(inputs.values.is_empty());
    }

    #[test]
    fn a_notice_shows_only_on_the_row_and_destination_it_was_for() {
        let reference = CredentialReference::from("key");
        let old_profile = profile("https://grid.example.net/wd/hub", "a");
        let old_key = InputKey::new("grid", &old_profile, &reference);
        let mut inputs = CredentialInputs::default();
        inputs.absorb(vec![WorkbenchNotice {
            provider: "grid".to_string(),
            reference: reference.clone(),
            destination: credential_destination(&old_profile, &reference),
            kind: NoticeKind::StoredInKeychain,
            error: None,
        }]);
        assert!(inputs.last_notice(&old_key).is_some());
        let new_key = InputKey::new("grid", &profile("https://grid.example.net/wd/hub", "b"), &reference);
        assert!(
            inputs.last_notice(&new_key).is_none(),
            "an outcome for the old slot is not shown on the rebound row"
        );
    }
}
