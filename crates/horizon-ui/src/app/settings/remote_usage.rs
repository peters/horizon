//! Presentation of shared capacity; never participates in session admission.
use std::collections::BTreeMap;
use std::time::Duration;

use egui::{Align, Layout, RichText, Ui};
use horizon_core::browser::remote::RemoteProviderProfile;
use horizon_core::browser::remote_usage::ProviderUsageMonitor;
use horizon_core::remote_browser_credential::CredentialWorkbench;

use super::widgets::{self, CardScope};
use crate::theme;

const SHARED_USAGE_NOTE: &str =
    "Shared across clients using this provider account. Availability can change before a session starts.";

pub(super) type UsagePanels = BTreeMap<String, ProviderUsageMonitor>;

pub(super) fn render_row(
    ui: &mut Ui,
    scope: &mut CardScope,
    name: &str,
    profile: &RemoteProviderProfile,
    credentials: &CredentialWorkbench,
    panels: &mut UsagePanels,
) {
    if !ProviderUsageMonitor::supported(profile) {
        panels.remove(name);
        return;
    }
    let monitor = panels.entry(name.to_string()).or_default();
    monitor.update(profile, credentials, false);

    scope.body_row(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Shared provider usage")
                    .size(13.0)
                    .color(theme::FG())
                    .strong(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::secondary_button_enabled(ui, "Refresh", !monitor.refreshing()).clicked() {
                    monitor.update(profile, credentials, true);
                }
            });
        });
        ui.add_space(4.0);
        if let Some((usage, checked_at)) = monitor.sample {
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{} / {} sessions running · {} queued",
                        usage.running, usage.allowed, usage.queued
                    ))
                    .size(12.5)
                    .color(theme::FG()),
                )
                .wrap(),
            );
            let age = checked_at.elapsed().as_secs();
            let stale = monitor.error.is_some() || age >= 60;
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{}Updated {age}s ago", if stale { "Stale · " } else { "" }))
                        .size(12.0)
                        .color(theme::FG_SOFT()),
                )
                .wrap(),
            );
        } else if !monitor.refreshing() && monitor.error.is_none() {
            ui.add(
                egui::Label::new(
                    RichText::new("Usage has not been checked yet.")
                        .size(12.0)
                        .color(theme::FG_SOFT()),
                )
                .wrap(),
            );
        }
        if monitor.refreshing() {
            ui.add(
                egui::Label::new(
                    RichText::new("Refreshing shared usage…")
                        .size(12.0)
                        .color(theme::FG_SOFT()),
                )
                .wrap(),
            );
        }
        if let Some(error) = monitor.error {
            ui.add(egui::Label::new(RichText::new(error.to_string()).size(12.0).color(theme::PALETTE_RED())).wrap());
        }
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(SHARED_USAGE_NOTE).size(12.0).color(theme::FG_SOFT())).wrap());
    });

    ui.ctx().request_repaint_after(if monitor.refreshing() {
        Duration::from_millis(100)
    } else {
        monitor.next_refresh_in()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::browser::remote::{
        ControlEndpoint, RemoteAdapterKind, RemoteAuthentication, RemoteSessionLimits,
    };
    use horizon_core::browser::remote_usage::ProviderUsage;
    use horizon_core::remote_browser_credential::FakeCredentialStore;

    #[test]
    fn switching_to_an_unsupported_adapter_discards_cached_usage() {
        let profile = RemoteProviderProfile {
            adapter: RemoteAdapterKind::Webdriver,
            endpoint: ControlEndpoint::parse("https://grid.example.test").expect("endpoint"),
            authentication: RemoteAuthentication::None {},
            credential_bindings: BTreeMap::new(),
            limits: RemoteSessionLimits::default(),
        };
        let mut monitor = ProviderUsageMonitor::default();
        monitor.sample = Some((
            ProviderUsage {
                running: 2,
                allowed: 4,
                queued: 0,
            },
            std::time::Instant::now(),
        ));
        let mut panels = UsagePanels::from([("cloud".into(), monitor)]);
        let credentials = CredentialWorkbench::with_opener(Box::new(|| Ok(Box::new(FakeCredentialStore::new()))));
        let context = egui::Context::default();
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            widgets::card(ui, "cloud", None, |ui, scope| {
                render_row(ui, scope, "cloud", &profile, &credentials, &mut panels);
            });
        });
        output.textures_delta.clear();
        assert!(
            !panels.contains_key("cloud"),
            "re-enabling usage must start with a fresh monitor"
        );
    }
}
