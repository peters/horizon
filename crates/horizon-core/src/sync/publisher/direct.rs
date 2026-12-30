//! Only a negotiated publisher connection can hold a grant. A reconnect drops every lease.
use std::collections::HashMap;
use std::sync::Arc;

use horizon_sync_protocol::{
    CAPABILITY_DIRECT_DESKTOP_V1, CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1, DirectDesktopOperation as Operation,
    DirectDesktopOutcome as Outcome, DirectDesktopReply as Reply, DirectDesktopRequest as Request, EnvelopePayload,
    PanelKind, PanelSummary, is_direct_desktop_id,
};

use super::{PublisherSlot, SessionCtx, send_payload};
use crate::device::{DirectDesktopHandle, DirectGrant, DirectWatcher};
use crate::terminal::SyncWakeFn;

#[derive(Default)]
pub(super) struct Grants {
    pub(super) enabled: bool,
    names: bool,
    last_open: u64,
    /// The key is the request ID. Several devices can view one panel.
    active: HashMap<u64, Binding>,
}

struct Binding {
    panel: String,
    control: bool,
    grant: DirectGrant,
}

fn permits(panel: &PanelSummary, control: bool) -> bool {
    panel.kind == PanelKind::Device as i32
        && panel
            .device_meta
            .as_ref()
            .is_some_and(|meta| meta.connected && (!control || (meta.desktop_control && !meta.view_only)))
}

// A local panel may have closed while its previous publication was in flight.
fn source(slot: &PublisherSlot, panel: &str, control: bool) -> Option<DirectDesktopHandle> {
    if slot.is_stopped() {
        return None;
    }
    let catalog = slot.catalog_lock();
    let reg = catalog.as_ref()?.panels.iter().find(|p| p.summary.panel_id == panel)?;
    if !permits(&reg.summary, control) || reg.device.is_some() || reg.browser.is_some() || reg.terminal.is_some() {
        return None;
    }
    reg.direct_desktop.clone()
}

impl Grants {
    pub(super) fn welcome(&mut self, capabilities: &[String]) {
        let has = |name| capabilities.iter().any(|c| c == name);
        *self = Self {
            enabled: has(CAPABILITY_DIRECT_DESKTOP_V1),
            names: has(CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1),
            ..Self::default()
        };
    }

    fn dispatch(&mut self, req: &Request, published: &[PanelSummary], slot: &PublisherSlot, wake: &SyncWakeFn) -> bool {
        let panel = &req.panel_id;
        if req.operation() == Operation::Open {
            if req.request_id <= self.last_open || !is_direct_desktop_id(panel) {
                return false;
            }
            self.last_open = req.request_id;
            if !published
                .iter()
                .any(|p| p.panel_id == *panel && permits(p, req.control))
            {
                return false;
            }
            let watcher = DirectWatcher::Device(req.viewer_name.clone());
            let Some(grant) = source(slot, panel, req.control)
                .and_then(|h| h.open(&req.proof_sha256, req.control, watcher, Arc::clone(wake)))
            else {
                return false;
            };
            self.active.insert(
                req.request_id,
                Binding {
                    panel: panel.clone(),
                    control: req.control,
                    grant,
                },
            );
            return true;
        }

        let close = req.operation() == Operation::Close;
        let Some(binding) = self.active.get(&req.request_id).filter(|b| b.panel == *panel) else {
            // The helper or the viewer can end first. A late close cannot affect a replacement.
            return close;
        };
        if !close
            && req.operation() == Operation::Renew
            && source(slot, panel, binding.control).is_some_and(|h| binding.grant.belongs_to(&h))
            && binding.grant.renew()
        {
            return true;
        }
        self.active.remove(&req.request_id);
        close
    }

    fn replies(&mut self, node: &str, slot: &PublisherSlot) -> Vec<Reply> {
        let mut replies = Vec::new();
        let names = self.names;
        self.active.retain(|request_id, binding| {
            let panel = &binding.panel;
            let owner = source(slot, panel, binding.control).filter(|h| binding.grant.belongs_to(h));
            let mut reply = if owner.is_some() {
                let Some(reply) = binding.grant.take_reply() else {
                    return true;
                };
                reply
            } else {
                Reply {
                    outcome: Outcome::Closed as i32,
                    ..Reply::default()
                }
            };
            let keep = matches!(reply.outcome(), Outcome::Ready | Outcome::Renewed);
            node.clone_into(&mut reply.node_id);
            reply.panel_id.clone_from(panel);
            reply.request_id = *request_id;
            reply.home_views = keep && names && owner.is_some_and(|h| h.watched_here());
            replies.push(reply);
            keep
        });
        replies
    }
}

impl SessionCtx<'_> {
    pub(super) fn direct_request(&mut self, req: &Request) -> bool {
        if !self.rt.direct.enabled || req.node_id != self.cfg.node_id {
            return false;
        }
        let panels = self.rt.last_sig.as_ref().map_or(&[][..], |s| s.1.as_slice());
        if self.rt.direct.dispatch(req, panels, self.slot, self.sync_wake) {
            return true;
        }
        let reply = Reply {
            node_id: req.node_id.clone(),
            panel_id: req.panel_id.clone(),
            request_id: req.request_id,
            outcome: Outcome::Unavailable as i32,
            ..Reply::default()
        };
        send_payload(self.ws, EnvelopePayload::DirectDesktopReply(reply)).is_ok()
    }

    pub(super) fn flush_direct_replies(&mut self) -> bool {
        self.rt
            .direct
            .replies(&self.cfg.node_id, self.slot)
            .into_iter()
            .all(|r| send_payload(self.ws, EnvelopePayload::DirectDesktopReply(r)).is_ok())
    }
}

#[cfg(test)]
mod tests;
