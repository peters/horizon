//! Browsers section of Settings: remote allocations, provider readiness,
//! credential entry, portable profiles, and browser network routes.
//! Values typed here go straight into the credential workbench and are never
//! written to the YAML buffer, the config file, the process environment or an
//! exported profile.

mod credentials;
mod profile;
mod providers;

use egui::Ui;
use horizon_core::Config;
use horizon_core::browser::remote_recovery::RemoteAllocations;
use horizon_core::browser::remote_usage::testing::{Access, TestCheck};
use horizon_core::remote_browser_credential::CredentialWorkbench;

use super::widgets;

pub(super) use self::credentials::CredentialInputs;
pub(super) use self::profile::PortableProfilePanel;

/// Render the Browsers section as a responsive card grid.
/// Returns `true` when the editing configuration changed (import, credential
/// binding, or network route edit).
pub(super) fn render(
    ui: &mut Ui,
    config: &mut Config,
    workbench: &mut CredentialWorkbench,
    inputs: &mut CredentialInputs,
    portable: &mut PortableProfilePanel,
    usage: &mut super::remote_usage::UsagePanels,
    allocations: &mut RemoteAllocations,
) -> bool {
    allocations.poll();
    let summaries = allocations.summaries(None);

    let generation_before = workbench.generation();
    workbench.poll();
    // A store can relock while this tab is idle. The re-probe happens on a read,
    // so the frame that shows the bound must come, or a locked store would show
    // as present until the pointer moved.
    let notices = workbench.take_notices();
    if !notices.is_empty() || workbench.generation() != generation_before {
        usage.clear();
    }
    inputs.absorb(notices);
    inputs.retain_current(config);
    usage.retain(|name, _| config.browser.remote.providers.contains_key(name));

    let has_allocations = !summaries.is_empty();
    let provider_names: Vec<String> = config.browser.remote.providers.keys().cloned().collect();

    let mut checking = false;
    let test_index = usize::from(has_allocations);
    let providers_index = test_index + 1;
    let first_provider_card = providers_index + 1;
    let stores_index = first_provider_card + provider_names.len();
    let portable_index = stores_index + 1;
    let routes_index = portable_index + 1;
    let total_cards = routes_index + 1;

    let mut changed = false;
    let mut bind = None;

    widgets::cards_grid(ui, total_cards, |ui, index| {
        if has_allocations && index == 0 {
            super::remote_recovery::render_card(ui, allocations, &summaries);
        } else if index == test_index {
            checking = test_access(ui, config, workbench, &mut inputs.test_check);
        } else if index == providers_index {
            providers::render_providers_card(ui, config, workbench);
        } else if index >= first_provider_card && index < stores_index {
            let name = &provider_names[index - first_provider_card];
            if let Some(request) = providers::render_provider_card(ui, config, name, workbench, inputs, usage) {
                bind = Some(request);
            }
        } else if index == stores_index {
            credentials::render_stores_card(ui, workbench);
        } else if index == portable_index {
            changed |= profile::render_portable_card(ui, config, portable);
        } else if index == routes_index {
            changed |= super::routes::render_card(ui, config);
        }
    });

    if let Some((provider, reference, store)) = bind {
        changed |= credentials::bind_reference(config, &provider, &reference, store);
    }

    let refresh = (checking || workbench.is_unlocking()).then_some(std::time::Duration::from_millis(100));
    if let Some(due) = workbench.next_revalidation_in().into_iter().chain(refresh).min() {
        ui.ctx().request_repaint_after(due);
    }
    changed
}

fn test_access(ui: &mut Ui, config: &Config, workbench: &CredentialWorkbench, check: &mut Option<TestCheck>) -> bool {
    let remote = &config.browser.remote;
    if check.as_ref().is_some_and(|active| !active.matches(remote, workbench)) {
        *check = None;
    }
    let mut checking = check.as_mut().is_some_and(|check| !check.poll());
    widgets::card(ui, "WEB AND APP TESTS", None, |ui, scope| {
        scope.setting_row(
            ui,
            "This computer",
            "Check access and free slots. No device starts.",
            None,
            115.0,
            |ui| {
                if widgets::secondary_button_enabled(ui, if checking { "Checking…" } else { "Check access" }, !checking)
                    .clicked()
                {
                    *check = Some(TestCheck::start(remote, workbench));
                    checking = true;
                }
            },
        );
        if let Some(check) = check.as_ref() {
            if checking {
                scope.note_row(ui, "Checking the accounts on this computer…");
                return;
            }
            display_test_rows(ui, scope, check.rows().iter());
        }
    });
    checking
}

pub(super) fn display_test_rows<'a>(
    ui: &mut Ui,
    scope: &mut widgets::CardScope,
    rows: impl Iterator<Item = &'a horizon_core::browser::remote_usage::testing::TestAccess>,
) {
    for row in rows {
        let mut title = row.product.label().to_owned();
        if let Some(profile) = &row.profile {
            title.push_str(" · ");
            title.push_str(profile);
        }
        let (state, color) = match row.access {
            Access::NotConnected => ("No account", crate::theme::FG_SOFT()),
            Access::CredentialsMissing => ("Needs access", crate::theme::FG_SOFT()),
            Access::Locked => ("Locked", crate::theme::FG_SOFT()),
            Access::StoreUnavailable => ("No store", crate::theme::FG_SOFT()),
            Access::Denied => ("Access denied", crate::theme::FG_SOFT()),
            Access::Unsupported => ("Unsupported", crate::theme::FG_SOFT()),
            Access::Unknown => ("Unknown", crate::theme::FG_SOFT()),
            Access::NoCapacity => ("No slots", crate::theme::FG_SOFT()),
            Access::Busy => ("Busy", crate::theme::FG_SOFT()),
            Access::Available => ("Slots free", crate::theme::PALETTE_GREEN()),
        };
        let counts = row
            .capacity
            .map(|c| format!("{} of {} running · {} queued", c.running, c.allowed, c.queued));
        scope.setting_row(ui, &title, row.next_step(), counts.as_deref(), 110.0, |ui| {
            widgets::status_tag(ui, state, color);
        });
    }
    scope.note_row(
        ui,
        "Results are from the last check. Check again before starting a test.",
    );
}
