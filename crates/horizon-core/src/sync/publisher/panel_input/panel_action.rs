//! Browser and device actions of an away device. They go to the panel itself, not to a terminal.

use horizon_sync_protocol::{ClientInput, ClientInputPayload, DeviceRole, InputOutcome, evaluate_node_input};

use crate::sync::device::dispatch_device_action;
use crate::sync::{SyncBrowserHandle, SyncPanelRegistration};

/// Give a browser or device action to its panel. `None`: `inp` is another kind of input.
pub(super) fn dispatch(inp: &ClientInput, panel: Option<&SyncPanelRegistration>, now_ms: u64) -> Option<InputOutcome> {
    if let Some(ClientInputPayload::BrowserAction(action)) = &inp.payload {
        let browser = panel.and_then(|p| p.browser.as_ref());
        let live = browser.is_some_and(SyncBrowserHandle::is_live);
        let mut oc = evaluate_node_input(DeviceRole::Full, inp, now_ms, live, None);
        if oc == InputOutcome::Delivered && !browser.is_some_and(|b| b.dispatch_action(action)) {
            oc = InputOutcome::TargetMissing;
        }
        return Some(oc);
    }
    if let Some(ClientInputPayload::DeviceAction(action)) = &inp.payload {
        let oc = evaluate_node_input(DeviceRole::Full, inp, now_ms, true, None);
        if oc != InputOutcome::Delivered {
            return Some(oc);
        }
        let device = panel.and_then(|p| p.device.as_ref());
        let oc = device.map_or(InputOutcome::TargetMissing, |d| dispatch_device_action(d, action));
        return Some(oc);
    }
    None
}
