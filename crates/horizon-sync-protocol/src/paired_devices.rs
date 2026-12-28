//! The paired away devices of a hub, listed and removed by another away device (`paired-devices-v1`).

use std::collections::HashSet;

use crate::sanitize::{ensure, sanitize_label};
use crate::{
    DeviceRole, EnvelopePayload, MAX_LABEL_CHARS, PairedDevicesOutcome, PairedDevicesReply, PairedDevicesRequest,
    ProtocolValidationError as VErr, validate_sync_id,
};

/// The hub lists its paired away devices for a Full access away device, and removes one on request.
pub const CAPABILITY_PAIRED_DEVICES_V1: &str = "paired-devices-v1";
/// The most devices in one [`PairedDevicesReply`]. It is not below the device limit of a hub.
pub const MAX_PAIRED_DEVICES: usize = 128;

pub(crate) fn sanitize_paired(payload: EnvelopePayload) -> Result<EnvelopePayload, VErr> {
    Ok(match payload {
        EnvelopePayload::PairedDevicesRequest(m) => EnvelopePayload::PairedDevicesRequest(sanitize_request(m)?),
        EnvelopePayload::PairedDevicesReply(m) => EnvelopePayload::PairedDevicesReply(sanitize_reply(m)?),
        other => other,
    })
}

fn sanitize_request(req: PairedDevicesRequest) -> Result<PairedDevicesRequest, VErr> {
    ensure(
        req.request_id > 0,
        VErr::InvalidPayload("paired_devices_request.request_id"),
    )?;
    if req.remove_device_id.is_empty() {
        ensure(
            req.remove_paired_at_ms == 0,
            VErr::InvalidPayload("paired_devices_request.remove_paired_at_ms"),
        )?;
    } else {
        validate_sync_id(&req.remove_device_id, "paired_devices_request.remove_device_id")?;
    }
    Ok(req)
}

fn sanitize_reply(mut reply: PairedDevicesReply) -> Result<PairedDevicesReply, VErr> {
    ensure(
        reply.request_id > 0,
        VErr::InvalidPayload("paired_devices_reply.request_id"),
    )?;
    ensure(
        reply.devices.len() <= MAX_PAIRED_DEVICES,
        VErr::CountExceeded("paired_devices_reply.devices", reply.devices.len(), MAX_PAIRED_DEVICES),
    )?;
    reply.outcome = reply.outcome() as i32;
    if matches!(
        reply.outcome(),
        PairedDevicesOutcome::Unspecified | PairedDevicesOutcome::Busy | PairedDevicesOutcome::Failed
    ) {
        ensure(
            reply.devices.is_empty(),
            VErr::InvalidPayload("paired_devices_reply.devices"),
        )?;
    }
    let mut seen = HashSet::new();
    for device in &mut reply.devices {
        validate_sync_id(&device.device_id, "paired_device.device_id")?;
        ensure(
            seen.insert(device.device_id.clone()),
            VErr::InvalidPayload("paired_device.device_id"),
        )?;
        device.display_name = sanitize_label(&device.display_name, MAX_LABEL_CHARS);
        device.role = DeviceRole::try_from(device.role).unwrap_or(DeviceRole::Unspecified) as i32;
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PairedDevice, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope};

    fn round_trip(payload: EnvelopePayload) -> Option<EnvelopePayload> {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).ok()?;
        decode_and_sanitize_envelope(&bytes).ok()?.payload
    }

    fn device(id: &str) -> PairedDevice {
        PairedDevice {
            device_id: id.into(),
            display_name: "Old\u{1b}[31m laptop".into(),
            role: DeviceRole::Full as i32,
            online: false,
            paired_at_ms: 7,
            last_seen_ms: 9,
            this_device: false,
        }
    }

    fn reply(outcome: PairedDevicesOutcome, devices: Vec<PairedDevice>) -> EnvelopePayload {
        EnvelopePayload::PairedDevicesReply(PairedDevicesReply {
            request_id: 3,
            outcome: outcome as i32,
            devices,
            server_time_ms: 11,
        })
    }

    #[test]
    fn sync_paired_devices_requests_name_one_pairing_or_none() {
        let request = |request_id, id: &str, remove_paired_at_ms| {
            EnvelopePayload::PairedDevicesRequest(PairedDevicesRequest {
                request_id,
                remove_device_id: id.into(),
                remove_paired_at_ms,
            })
        };
        for valid in [request(1, "", 0), request(2, "dev-old", 7)] {
            assert_eq!(round_trip(valid.clone()), Some(valid));
        }
        for refused in [request(0, "", 0), request(1, "", 7), request(1, "bad\nid", 7)] {
            assert_eq!(round_trip(refused), None);
        }
    }

    #[test]
    fn sync_paired_devices_replies_are_bounded_and_cleaned() {
        let Some(EnvelopePayload::PairedDevicesReply(clean)) =
            round_trip(reply(PairedDevicesOutcome::Ok, vec![device("dev-a"), device("dev-b")]))
        else {
            panic!("a valid reply passes");
        };
        assert_eq!(clean.devices[0].display_name, "Old[31m laptop");
        assert_eq!(clean.devices.len(), 2);

        let twice = vec![device("dev-a"), device("dev-a")];
        assert_eq!(round_trip(reply(PairedDevicesOutcome::Ok, twice)), None);
        assert_eq!(
            round_trip(reply(PairedDevicesOutcome::Failed, vec![device("dev-a")])),
            None
        );
        let many = |count| (0..count).map(|i| device(&format!("dev-{i}"))).collect();
        assert!(round_trip(reply(PairedDevicesOutcome::Ok, many(MAX_PAIRED_DEVICES))).is_some());
        assert_eq!(
            round_trip(reply(PairedDevicesOutcome::Ok, many(MAX_PAIRED_DEVICES + 1))),
            None
        );
    }
}
