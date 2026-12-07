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

    workbench.poll();
    // A store can relock while this tab is idle. The re-probe happens on a read,
    // so the frame that shows the bound must come, or a locked store would show
    // as present until the pointer moved.
    if let Some(due) = workbench.next_revalidation_in() {
        ui.ctx().request_repaint_after(due);
    }
    let notices = workbench.take_notices();
    if !notices.is_empty() {
        usage.clear();
    }
    inputs.absorb(notices);
    inputs.retain_current(config);
    usage.retain(|name, _| config.browser.remote.providers.contains_key(name));

    let has_allocations = !summaries.is_empty();
    let provider_names: Vec<String> = config.browser.remote.providers.keys().cloned().collect();

    let providers_index = usize::from(has_allocations);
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

    changed
}
