//! Providers overview card and per-provider authentication/usage cards.

use egui::{Color32, RichText, Ui};
use horizon_core::Config;
use horizon_core::browser::remote::{
    CredentialReference, CredentialStoreKind, RemoteAuthentication, RemoteProviderProfile,
};
use horizon_core::remote_browser_credential::{CredentialReadiness, CredentialState, CredentialWorkbench};

use super::super::widgets;
use super::credentials::{CredentialInputs, render_reference_row};
use crate::theme;

const EMPTY_PROVIDERS_NOTE: &str = "No remote device services are configured. Import a portable profile in the \
    Portable profile card or add a browser.remote section under Advanced; see \
    docs/architecture/remote-browser-sessions.md for the schema.";

const PROVIDERS_INTRO_NOTE: &str = "Configured remote browser providers. Manage authentication and shared usage in \
    each provider card, or edit browser.remote under Advanced.";

pub(super) fn render_providers_card(ui: &mut Ui, config: &Config, workbench: &mut CredentialWorkbench) {
    widgets::card(ui, "PROVIDERS", None, |ui, scope| {
        if config.browser.remote.providers.is_empty() {
            scope.note_row(ui, EMPTY_PROVIDERS_NOTE);
            return;
        }
        scope.note_row(ui, PROVIDERS_INTRO_NOTE);
        for (name, profile) in &config.browser.remote.providers {
            let readiness = workbench.readiness(profile);
            let (tag_label, tag_color) = provider_summary_tag(profile, &readiness);
            let capacity = profile.local_session_limit().map_or_else(
                || "Provider-managed capacity".to_string(),
                |limit| format!("Local limit: {limit} session(s)"),
            );
            scope.setting_row(ui, name, &capacity, None, 120.0, |ui| {
                widgets::status_tag(ui, tag_label, tag_color);
            });
        }
    });
}

pub(super) fn render_provider_card(
    ui: &mut Ui,
    config: &Config,
    name: &str,
    workbench: &mut CredentialWorkbench,
    inputs: &mut CredentialInputs,
    usage: &mut super::super::remote_usage::UsagePanels,
) -> Option<(String, CredentialReference, CredentialStoreKind)> {
    let profile = config.browser.remote.providers.get(name)?;
    let readiness = workbench.readiness(profile);
    let (tag_label, tag_color) = provider_summary_tag(profile, &readiness);
    let mut header_tag = |ui: &mut Ui| {
        widgets::status_tag(ui, tag_label, tag_color);
    };
    let mut bind = None;

    widgets::card(ui, name, Some(&mut header_tag), |ui, scope| {
        let targets: Vec<&str> = config
            .browser
            .remote
            .targets
            .iter()
            .filter(|(_, target)| target.provider == name)
            .map(|(target_name, _)| target_name.as_str())
            .collect();

        scope.body_row(ui, |ui| {
            let summary = format!(
                "{} · {} · {}, {} s allocation, {} s idle, {} s max · targets: {}",
                profile.endpoint.as_str(),
                authentication_label(&profile.authentication),
                profile.local_session_limit().map_or_else(
                    || "Provider-managed capacity".to_string(),
                    |limit| format!("Local limit: {limit} session(s)"),
                ),
                profile.limits.allocation_timeout_seconds,
                profile.limits.idle_release_seconds,
                profile.limits.max_session_seconds,
                if targets.is_empty() {
                    "none".to_string()
                } else {
                    targets.join(", ")
                }
            );
            ui.add(egui::Label::new(RichText::new(summary).color(theme::FG_SOFT()).size(12.5)).wrap());
            if profile.endpoint.is_loopback_http() {
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("Plain HTTP loopback endpoint: only for a local test grid.")
                            .color(theme::PALETTE_YELLOW())
                            .size(12.5),
                    )
                    .wrap(),
                );
            }
        });

        super::super::remote_usage::render_row(ui, scope, name, profile, workbench, usage);

        if readiness.is_empty() {
            scope.note_row(ui, "No authentication configured for this provider.");
            return;
        }
        for entry in &readiness {
            if let Some(store) = render_reference_row(ui, scope, name, profile, entry, workbench, inputs) {
                bind = Some((name.to_string(), entry.reference.clone(), store));
            }
        }
    });

    bind
}

fn provider_summary_tag(profile: &RemoteProviderProfile, readiness: &[CredentialReadiness]) -> (&'static str, Color32) {
    if readiness.is_empty() {
        return ("No authentication", theme::FG_SOFT());
    }
    let any_unbound = readiness
        .iter()
        .any(|entry| !profile.credential_bindings.contains_key(&entry.reference));
    if any_unbound {
        return ("Not bound", theme::PALETTE_YELLOW());
    }
    if readiness.iter().any(|entry| entry.state == CredentialState::Locked) {
        return ("Locked", theme::PALETTE_RED());
    }
    if readiness
        .iter()
        .any(|entry| entry.state == CredentialState::StoreUnavailable)
    {
        return ("Store issue", theme::PALETTE_RED());
    }
    if readiness.iter().all(|entry| entry.state == CredentialState::Present) {
        return ("Bound", theme::PALETTE_GREEN());
    }
    if readiness.iter().any(|entry| entry.state == CredentialState::Checking) {
        return ("Checking", theme::FG_SOFT());
    }
    ("Bound · Missing", theme::PALETTE_YELLOW())
}

fn authentication_label(authentication: &RemoteAuthentication) -> &'static str {
    match authentication {
        RemoteAuthentication::None {} => "no authentication",
        RemoteAuthentication::Basic { .. } => "basic authentication",
        RemoteAuthentication::Bearer { .. } => "bearer token",
    }
}
