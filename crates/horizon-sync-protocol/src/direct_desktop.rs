use std::net::Ipv4Addr;
use std::time::Duration;

use crate::sanitize::{ensure, sanitize_label};
use crate::{
    DirectDesktopOperation, DirectDesktopOutcome, DirectDesktopReply, DirectDesktopRequest, MAX_LABEL_CHARS,
    ProtocolValidationError as Invalid, is_direct_desktop_id, validate_sync_id,
};

pub const CAPABILITY_DIRECT_DESKTOP_V1: &str = "direct-desktop-v1";
/// The peer accepts the names of the devices that have a desktop open.
pub const CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1: &str = "direct-desktop-viewers-v1";
/// Devices that can have one desktop open at the same time, with the Home.
pub const MAX_DIRECT_DESKTOP_VIEWERS: usize = 8;
pub const DIRECT_DESKTOP_PORT: u16 = 33589;
pub const DIRECT_DESKTOP_LEASE: Duration = Duration::from_secs(12);
pub const DIRECT_DESKTOP_RENEW_INTERVAL: Duration = Duration::from_secs(3);

/// Numeric Tailscale node range, excluding the service and Chrome OS reservations.
/// An address in this range is not proof of identity.
#[must_use]
pub const fn is_direct_desktop_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    matches!(octets, [100, 64..=127, _, _])
        && !matches!(
            octets,
            [100, 100, 0 | 100, _] | [100, 115, 92 | 93, _] | [100, 64, 0, 0] | [100, 127, 255, 255]
        )
}

fn target(node: &str, panel: &str, id: u64) -> Result<(), Invalid> {
    validate_sync_id(node, "direct_desktop.node_id")?;
    ensure(
        is_direct_desktop_id(panel),
        Invalid::InvalidId("direct_desktop.panel_id"),
    )?;
    ensure(id != 0, Invalid::InvalidPayload("direct_desktop.request_id"))
}

pub(crate) fn sanitize_direct_request(req: &mut DirectDesktopRequest) -> Result<(), Invalid> {
    req.viewer_name = sanitize_label(&req.viewer_name, MAX_LABEL_CHARS);
    target(&req.node_id, &req.panel_id, req.request_id)?;
    let valid = match req.operation() {
        DirectDesktopOperation::Open => req.proof_sha256.len() == 32,
        DirectDesktopOperation::Close | DirectDesktopOperation::Renew => {
            req.proof_sha256.is_empty() && !req.control && req.viewer_name.is_empty()
        }
        DirectDesktopOperation::Unspecified => false,
    };
    ensure(valid, Invalid::InvalidPayload("direct_desktop.request"))
}

pub(crate) fn sanitize_direct_reply(reply: &mut DirectDesktopReply) -> Result<(), Invalid> {
    reply.viewer_names.truncate(MAX_DIRECT_DESKTOP_VIEWERS);
    for name in &mut reply.viewer_names {
        *name = sanitize_label(name, MAX_LABEL_CHARS);
    }
    reply.viewer_names.retain(|name| !name.is_empty());
    target(&reply.node_id, &reply.panel_id, reply.request_id)?;
    let valid = match reply.outcome() {
        DirectDesktopOutcome::Ready => {
            reply.certificate_sha256.len() == 32 && reply.ipv4.parse::<Ipv4Addr>().is_ok_and(is_direct_desktop_ipv4)
        }
        DirectDesktopOutcome::Renewed | DirectDesktopOutcome::Unavailable | DirectDesktopOutcome::Closed => {
            reply.ipv4.is_empty()
                && reply.certificate_sha256.is_empty()
                && !reply.control
                && (!reply.home_views || reply.outcome() == DirectDesktopOutcome::Renewed)
        }
        DirectDesktopOutcome::Unspecified => false,
    };
    ensure(valid, Invalid::InvalidPayload("direct_desktop.reply"))
}
