//! A temporary desktop viewer does not need the other services of a full Home.

use horizon_sync_protocol::{
    CAPABILITY_DEVICE_FRAMES_V1, CAPABILITY_DEVICE_SELF_REVOKE_V1, CAPABILITY_DEVICE_VIDEO_V1,
    CAPABILITY_INPUT_STATUS_RECONCILE_V1, CAPABILITY_NODE_PUBLISH_GRANT_V1, ClientInputPayload,
    DESKTOP_STREAM_PANEL_ID, EnvelopePayload,
};

pub(super) fn accepts_identity(desktop: Option<&str>, device: &str, node: Option<&str>) -> bool {
    desktop.is_none_or(|id| node == crate::is_internal_home_publisher(device).then_some(id))
}

pub(super) fn limit_capabilities(desktop: Option<&str>, capabilities: &mut Vec<String>) {
    if desktop.is_some() {
        capabilities.retain(|cap| allows_capability(cap));
    }
}

fn allows_capability(cap: &str) -> bool {
    matches!(
        cap,
        CAPABILITY_DEVICE_FRAMES_V1
            | CAPABILITY_DEVICE_VIDEO_V1
            | CAPABILITY_DEVICE_SELF_REVOKE_V1
            | CAPABILITY_INPUT_STATUS_RECONCILE_V1
            | CAPABILITY_NODE_PUBLISH_GRANT_V1
    )
}

pub(super) fn accepts(payload: &EnvelopePayload, node: &str) -> bool {
    let target = |n: &str, p: &str| n == node && p == DESKTOP_STREAM_PANEL_ID;
    match payload {
        EnvelopePayload::Ping(_)
        | EnvelopePayload::Pong(_)
        | EnvelopePayload::DeviceSelfRevoke(_)
        | EnvelopePayload::InputStatus(_)
        | EnvelopePayload::SetSubscription(_) => true,
        // Existing viewers clear their other watches when switching pages.
        EnvelopePayload::BrowserWatch(watch) => watch.targets.is_empty(),
        EnvelopePayload::DeviceWatch(watch) => watch.targets.iter().all(|t| target(&t.node_id, &t.panel_id)),
        EnvelopePayload::DeviceFrameAck(ack) => target(&ack.node_id, &ack.panel_id),
        EnvelopePayload::ClientInput(input) => {
            target(&input.target_node_id, &input.target_panel_id)
                && matches!(input.payload, Some(ClientInputPayload::DeviceAction(_)))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_sync_protocol::{
        ClientInput, DeviceAction, DeviceWatch, DeviceWatchTarget, FolderListRequest, HomeSettingsRequest, NodePublish,
    };

    #[test]
    fn sync_desktop_only_allows_the_internal_publisher_to_register_the_local_node() {
        let local = crate::HOME_LOCAL_DEVICE_ID;
        let desktop = Some("host");
        assert!(accepts_identity(desktop, local, desktop));
        assert!(accepts_identity(desktop, "viewer", None));
        assert!(!accepts_identity(desktop, "viewer", desktop));
        assert!(!accepts_identity(desktop, local, Some("other")));
        assert!(!accepts_identity(desktop, local, None));
        assert!(accepts_identity(None, "ordinary", Some("node")));
    }

    #[test]
    fn sync_desktop_session_rejects_non_device_actions_and_other_targets() {
        let mut input = ClientInput {
            target_node_id: "desktop".into(),
            target_panel_id: DESKTOP_STREAM_PANEL_ID.into(),
            payload: Some(ClientInputPayload::DeviceAction(DeviceAction::default())),
            ..Default::default()
        };
        let allowed = |i| accepts(&EnvelopePayload::ClientInput(i), "desktop");
        assert!(allowed(input.clone()));
        input.target_node_id = "other".into();
        assert!(!allowed(input.clone()));
        input.target_node_id = "desktop".into();
        input.payload = Some(ClientInputPayload::RawBytes(b"blocked".to_vec()));
        assert!(!allowed(input));
        assert!(!accepts(
            &EnvelopePayload::FolderListRequest(FolderListRequest::default()),
            "desktop"
        ));
        assert!(!accepts(
            &EnvelopePayload::HomeSettingsRequest(HomeSettingsRequest::default()),
            "desktop"
        ));
        assert!(!accepts(
            &EnvelopePayload::NodePublish(NodePublish::default()),
            "desktop"
        ));
        let mut watch = DeviceWatch::default();
        assert!(accepts(&EnvelopePayload::DeviceWatch(watch.clone()), "desktop"));
        watch.targets.push(DeviceWatchTarget {
            node_id: "desktop".into(),
            panel_id: "other".into(),
            ..Default::default()
        });
        assert!(!accepts(&EnvelopePayload::DeviceWatch(watch), "desktop"));
    }
}
