//! The paired away devices of the connected home, and the removal of one.
//!
//! The state belongs to one connection. A disconnect drops it, and nothing waits in the input outbox.

use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_PAIRED_DEVICES_V1, DeviceRole, EnvelopePayload, PairedDevicesOutcome as Outcome, PairedDevicesReply,
    PairedDevicesRequest,
};

use super::{SubRun, SyncSubscriber, send_payload};

const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
/// The age at which a view that is open asks for a new list.
const REFRESH_AFTER: Duration = Duration::from_secs(10);

/// One away device with an active pairing on the home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeAwayDevice {
    pub device_id: String,
    pub display_name: String,
    pub role: DeviceRole,
    pub online: bool,
    pub paired_at_ms: u64,
    pub last_seen_ms: u64,
    pub this_device: bool,
}

/// The list as the home sent it, with the clock of the home at that time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HomeAwayDevices {
    pub devices: Vec<HomeAwayDevice>,
    pub server_time_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RemoveDeviceProblem {
    #[error("The device paired again, so it was not removed. Check the list and try again.")]
    PairedAgain,
    #[error("The home did not remove the device. Try again.")]
    Refused,
    #[error("The home did not confirm the removal. Check the list and try again.")]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PairedDevicesView {
    /// `None` until the first reply on this connection.
    pub list: Option<Arc<HomeAwayDevices>>,
    /// The device ID of a removal that has no reply yet.
    pub removing: Option<String>,
    pub problem: Option<RemoveDeviceProblem>,
}

struct Pending {
    started: Instant,
    removal: Option<String>,
}

#[derive(Default)]
pub(super) struct Client {
    supported: bool,
    last_id: u64,
    last_ask: Option<Instant>,
    outbound: Option<PairedDevicesRequest>,
    pending: Option<Pending>,
    list: Option<Arc<HomeAwayDevices>>,
    problem: Option<RemoveDeviceProblem>,
}

impl Client {
    pub(super) fn connected(&mut self, capabilities: &[String]) {
        *self = Self {
            supported: capabilities.iter().any(|c| c == CAPABILITY_PAIRED_DEVICES_V1),
            ..Self::default()
        };
    }

    pub(super) const fn has_outbound(&self) -> bool {
        self.outbound.is_some()
    }

    fn ask(&mut self, removal: Option<(&str, u64)>, now: Instant) {
        let (id, paired_at_ms) = removal.unwrap_or_default();
        self.last_id = self.last_id.saturating_add(1);
        self.last_ask = Some(now);
        self.outbound = Some(PairedDevicesRequest {
            request_id: self.last_id,
            remove_device_id: id.to_owned(),
            remove_paired_at_ms: paired_at_ms,
        });
        self.pending = Some(Pending {
            started: now,
            removal: removal.map(|(id, _)| id.to_owned()),
        });
    }

    fn expire(&mut self, now: Instant) {
        if let Some(old) = self
            .pending
            .take_if(|p| now.saturating_duration_since(p.started) >= REPLY_TIMEOUT)
            && old.removal.is_some()
        {
            self.problem = Some(RemoveDeviceProblem::Unknown);
        }
    }

    fn view(&mut self, now: Instant) -> Option<PairedDevicesView> {
        self.expire(now);
        self.supported.then(|| PairedDevicesView {
            list: self.list.clone(),
            removing: self.pending.as_ref().and_then(|p| p.removal.clone()),
            problem: self.problem,
        })
    }

    fn refresh(&mut self, now: Instant) -> bool {
        self.expire(now);
        let fresh = self
            .last_ask
            .is_some_and(|at| now.saturating_duration_since(at) < REFRESH_AFTER);
        if !self.supported || self.pending.is_some() || fresh {
            return false;
        }
        self.ask(None, now);
        true
    }

    fn remove(&mut self, device_id: &str, paired_at_ms: u64, now: Instant) -> bool {
        self.expire(now);
        let listed = self
            .list
            .iter()
            .flat_map(|l| &l.devices)
            .any(|d| !d.this_device && d.device_id == device_id && d.paired_at_ms == paired_at_ms);
        let removes = self.pending.as_ref().is_some_and(|p| p.removal.is_some());
        if !self.supported || !listed || removes {
            return false;
        }
        // This replaces a plain list request. The reply to a removal holds the list too.
        self.problem = None;
        self.ask(Some((device_id, paired_at_ms)), now);
        true
    }

    pub(super) fn receive(&mut self, reply: PairedDevicesReply) -> bool {
        // An older reply belongs to a list request that a removal replaced.
        if reply.request_id < self.last_id {
            return true;
        }
        if reply.request_id != self.last_id || self.outbound.is_some() {
            return false;
        }
        let removal = self.pending.take().and_then(|p| p.removal);
        let outcome = reply.outcome();
        let has_list = matches!(outcome, Outcome::Ok | Outcome::NotFound | Outcome::Refused);
        if has_list {
            self.list = Some(Arc::new(HomeAwayDevices {
                server_time_ms: reply.server_time_ms,
                devices: reply
                    .devices
                    .into_iter()
                    .map(|d| HomeAwayDevice {
                        role: d.role(),
                        device_id: d.device_id,
                        display_name: d.display_name,
                        online: d.online,
                        paired_at_ms: d.paired_at_ms,
                        last_seen_ms: d.last_seen_ms,
                        this_device: d.this_device,
                    })
                    .collect(),
            }));
        }
        if let Some(id) = removal {
            let still_listed = self.list.iter().flat_map(|l| &l.devices).any(|d| d.device_id == id);
            self.problem = match outcome {
                _ if has_list && !still_listed => None,
                Outcome::NotFound => Some(RemoveDeviceProblem::PairedAgain),
                _ => Some(RemoveDeviceProblem::Refused),
            };
        }
        true
    }
}

impl SyncSubscriber {
    /// The paired away devices of the home. `None` when the home does not offer the list to this device.
    #[must_use]
    pub fn paired_devices(&self) -> Option<PairedDevicesView> {
        self.0.lock().paired_devices.view(Instant::now())
    }

    /// Ask for a new list when the last request is old enough. A view that is open calls this in each frame.
    pub fn refresh_paired_devices(&self) {
        let mut m = self.0.lock();
        if m.paired_devices.refresh(Instant::now()) {
            self.0.wake(m);
        }
    }

    /// Remove one pairing that the list shows. `false` when the list does not hold it or another removal runs.
    #[must_use]
    pub fn remove_paired_device(&self, device_id: &str, paired_at_ms: u64) -> bool {
        let mut m = self.0.lock();
        let asked = m.paired_devices.remove(device_id, paired_at_ms, Instant::now());
        if asked {
            self.0.wake(m);
        }
        asked
    }
}

pub(super) fn flush(ctx: &mut SubRun<'_>) -> Result<bool, ()> {
    let Some(request) = ctx.2.lock().paired_devices.outbound.take() else {
        return Ok(false);
    };
    send_payload(ctx.0, EnvelopePayload::PairedDevicesRequest(request)).map_err(|_| ())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::PairedDevice;

    use super::*;

    fn reply(request_id: u64, outcome: Outcome, devices: &[(&str, u64)]) -> PairedDevicesReply {
        PairedDevicesReply {
            request_id,
            outcome: outcome as i32,
            devices: devices
                .iter()
                .map(|(id, paired_at_ms)| PairedDevice {
                    device_id: (*id).into(),
                    paired_at_ms: *paired_at_ms,
                    this_device: *id == "dev-own",
                    ..Default::default()
                })
                .collect(),
            server_time_ms: 50,
        }
    }

    fn listed(now: Instant) -> Client {
        let mut client = Client::default();
        client.connected(&[CAPABILITY_PAIRED_DEVICES_V1.to_owned()]);
        assert!(client.refresh(now));
        assert!(client.outbound.take().is_some());
        assert!(client.receive(reply(1, Outcome::Ok, &[("dev-own", 1), ("dev-old", 2)])));
        client
    }

    fn ids(client: &mut Client, now: Instant) -> Vec<String> {
        let list = client.view(now).and_then(|v| v.list).expect("list");
        list.devices.iter().map(|d| d.device_id.clone()).collect()
    }

    #[test]
    fn sync_paired_devices_are_not_asked_from_a_home_without_the_list() {
        let now = Instant::now();
        let mut client = Client::default();
        client.connected(&[]);
        assert!(!client.refresh(now) && !client.remove("dev-old", 2, now));
        assert_eq!(client.view(now), None);
        assert!(!client.receive(reply(1, Outcome::Ok, &[])), "nobody asked");
    }

    #[test]
    fn sync_paired_devices_removal_replaces_an_open_list_request() {
        let now = Instant::now();
        let mut client = listed(now);
        assert!(!client.refresh(now), "the list is fresh");
        let later = now + REFRESH_AFTER;
        assert!(client.refresh(later));
        assert!(!client.remove("dev-own", 1, later), "never this device");
        assert!(!client.remove("dev-old", 9, later), "never another pairing");
        assert!(client.remove("dev-old", 2, later));
        let sent = client.outbound.take().expect("removal");
        assert_eq!((sent.request_id, sent.remove_device_id.as_str()), (3, "dev-old"));
        assert!(!client.remove("dev-old", 2, later), "one removal at a time");
        assert!(
            client.receive(reply(2, Outcome::Ok, &[])),
            "the replaced request has no effect"
        );
        assert_eq!(client.view(later).and_then(|v| v.removing).as_deref(), Some("dev-old"));
        assert!(client.receive(reply(3, Outcome::Ok, &[("dev-own", 1)])));
        assert_eq!(ids(&mut client, later), ["dev-own"]);
        let view = client.view(later).expect("view");
        assert_eq!((view.removing, view.problem), (None, None));
    }

    #[test]
    fn sync_paired_devices_removal_without_an_effect_tells_why() {
        let now = Instant::now();
        for (outcome, after, problem) in [
            (
                Outcome::NotFound,
                &[("dev-old", 8)][..],
                Some(RemoveDeviceProblem::PairedAgain),
            ),
            (Outcome::NotFound, &[][..], None),
            (Outcome::Failed, &[][..], Some(RemoveDeviceProblem::Refused)),
        ] {
            let mut client = listed(now);
            assert!(client.remove("dev-old", 2, now));
            client.outbound = None;
            assert!(client.receive(reply(2, outcome, after)));
            assert_eq!(client.view(now).expect("view").problem, problem, "{outcome:?}");
        }
        let mut client = listed(now);
        assert!(client.remove("dev-old", 2, now));
        client.outbound = None;
        let late = client.view(now + REPLY_TIMEOUT).expect("view");
        assert_eq!(
            (late.removing, late.problem),
            (None, Some(RemoveDeviceProblem::Unknown))
        );
        assert_eq!(ids(&mut client, now), ["dev-own", "dev-old"], "the last list stays");
    }
}
