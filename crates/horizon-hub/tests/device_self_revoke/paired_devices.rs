//! A Full access away device lists the paired away devices and removes another one (`paired-devices-v1`).

use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_CONVERSATION_V1,
    CAPABILITY_DIRECT_DESKTOP_V1, CAPABILITY_GITHUB_REFERENCES_V1, CAPABILITY_PAIRED_DEVICES_V1,
    CAPABILITY_PANEL_FILE_DISCARD_V1, CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1,
    CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1, CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1, MAX_CAPABILITIES,
    MAX_WELCOME_CAPABILITIES, PairedDevicesOutcome, PairedDevicesReply, PairedDevicesRequest,
};

use super::*;

type Ws = WebSocket<TcpStream>;

fn connect_with_list(hub: &HubHandle, token: &str, device_id: &str, node_id: &str, role: DeviceRole) -> (Ws, bool) {
    let req = build_bearer_ws_request(&ws_url(hub), token).expect("bearer req");
    let (mut ws, _) = upgrade(hub.local_addr(), req);
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: device_id.into(),
            node_id: node_id.into(),
            display_name: device_id.into(),
            role: role as i32,
            capabilities: vec![CAPABILITY_PAIRED_DEVICES_V1.into()],
            ..Default::default()
        }),
    ));
    let welcome = wait_welcome(&mut ws).expect("welcome");
    let offered = welcome.capabilities.iter().any(|c| c == CAPABILITY_PAIRED_DEVICES_V1);
    (ws, offered)
}

fn welcome_for(hub: &HubHandle, token: &str, device_id: &str, capabilities: Vec<String>) -> Vec<String> {
    let req = build_bearer_ws_request(&ws_url(hub), token).expect("bearer req");
    let (mut ws, _) = upgrade(hub.local_addr(), req);
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: device_id.into(),
            display_name: device_id.into(),
            role: DeviceRole::Full as i32,
            capabilities,
            ..Default::default()
        }),
    ));
    wait_welcome(&mut ws).expect("welcome").capabilities
}

fn issue(hub: &HubHandle, device_id: &str, name: &str, role: DeviceRole, node_id: &str) -> String {
    let issued = hub.with_store(|s| s.issue_device(device_id, name, role, node_id, unix_now_ms()));
    issued.expect("issue device").bearer_token.to_string()
}

fn pair_with_list(hub: &HubHandle, role: DeviceRole, device_id: &str) -> (Ws, String, bool) {
    let (ws, token, _) = pair_and_connect(hub, role, device_id, device_id);
    drop(ws);
    let (ws, offered) = connect_with_list(hub, &token, device_id, "", role);
    (ws, token, offered)
}

fn send_request(ws: &mut Ws, request_id: u64, remove: Option<(&str, u64)>) {
    let (id, paired_at_ms) = remove.unwrap_or_default();
    assert!(send_payload(
        ws,
        EnvelopePayload::PairedDevicesRequest(PairedDevicesRequest {
            request_id,
            remove_device_id: id.into(),
            remove_paired_at_ms: paired_at_ms,
        }),
    ));
}

fn ask(ws: &mut Ws, request_id: u64, remove: Option<(&str, u64)>) -> PairedDevicesReply {
    send_request(ws, request_id, remove);
    let reply = recv_until(
        ws,
        Duration::from_secs(3),
        |p| matches!(p, EnvelopePayload::PairedDevicesReply(r) if r.request_id == request_id),
    );
    let Some(EnvelopePayload::PairedDevicesReply(reply)) = reply else {
        panic!("no reply to request {request_id}");
    };
    reply
}

fn ids(reply: &PairedDevicesReply) -> Vec<&str> {
    let mut ids: Vec<&str> = reply.devices.iter().map(|d| d.device_id.as_str()).collect();
    ids.sort_unstable();
    ids
}

fn paired_at(reply: &PairedDevicesReply, id: &str) -> u64 {
    let device = reply.devices.iter().find(|d| d.device_id == id).expect("listed device");
    device.paired_at_ms
}

fn active_ids(hub: &HubHandle) -> Vec<String> {
    let mut ids: Vec<String> = hub
        .devices()
        .expect("devices")
        .into_iter()
        .map(|d| d.device_id)
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn sync_paired_devices_full_access_lists_and_removes_another_device() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let (mut ws, _, offered) = pair_with_list(&hub, DeviceRole::Full, "dev-asks");
    let (mut old_ws, old_token, _) = pair_and_connect(&hub, DeviceRole::Full, "dev-old", "Old computer");
    let (offline_ws, _, _) = pair_and_connect(&hub, DeviceRole::ViewAndApprove, "dev-offline", "Phone");
    drop(offline_ws);
    issue(&hub, HOME_LOCAL_DEVICE_ID, "Home", DeviceRole::Full, "home-node");
    issue(&hub, "dev-publisher", "Publisher", DeviceRole::Full, "other-node");
    assert!(offered);

    let list = ask(&mut ws, 1, None);
    assert_eq!(list.outcome(), PairedDevicesOutcome::Ok);
    assert_eq!(ids(&list), ["dev-asks", "dev-offline", "dev-old"], "no publisher shows");
    let old = list.devices.iter().find(|d| d.device_id == "dev-old").expect("old");
    assert!(old.online && !old.this_device && old.paired_at_ms > 0);
    assert_eq!(
        (old.display_name.as_str(), old.role()),
        ("Old computer", DeviceRole::Full)
    );
    let own = list.devices.iter().find(|d| d.device_id == "dev-asks").expect("own");
    assert!(own.this_device);

    let removed = ask(&mut ws, 2, Some(("dev-old", old.paired_at_ms)));
    assert_eq!(removed.outcome(), PairedDevicesOutcome::Ok);
    assert_eq!(ids(&removed), ["dev-asks", "dev-offline"]);
    assert!(closes(&mut old_ws), "the open session of the removed device ends");
    assert_eq!(bearer_http_status(&hub, &old_token), Some(401));

    let again = ask(&mut ws, 3, Some(("dev-old", old.paired_at_ms)));
    assert_eq!(again.outcome(), PairedDevicesOutcome::NotFound);
    assert_eq!(ids(&again), ["dev-asks", "dev-offline"]);
}

#[test]
fn sync_paired_devices_never_removes_itself_a_publisher_or_a_later_pairing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let (mut ws, _, _) = pair_with_list(&hub, DeviceRole::Full, "dev-asks");
    issue(&hub, HOME_LOCAL_DEVICE_ID, "Home", DeviceRole::Full, "home-node");
    issue(&hub, "dev-publisher", "Publisher", DeviceRole::Full, "other-node");
    let (_ws, _, _) = pair_and_connect(&hub, DeviceRole::Full, "dev-again", "Phone");
    let before = active_ids(&hub);
    let list = ask(&mut ws, 1, None);

    let own = ask(&mut ws, 2, Some(("dev-asks", paired_at(&list, "dev-asks"))));
    assert_eq!(own.outcome(), PairedDevicesOutcome::Refused);
    let created = |id: &str| {
        let devices = hub.devices().expect("devices");
        devices
            .iter()
            .find(|d| d.device_id == id)
            .expect("device")
            .created_at_ms
    };
    for (request_id, id) in [(3, HOME_LOCAL_DEVICE_ID), (4, "dev-publisher")] {
        let reply = ask(&mut ws, request_id, Some((id, created(id))));
        assert_eq!(reply.outcome(), PairedDevicesOutcome::NotFound, "{id}");
    }
    let other_pairing = paired_at(&list, "dev-again") - 1;
    let stale = ask(&mut ws, 5, Some(("dev-again", other_pairing)));
    assert_eq!(stale.outcome(), PairedDevicesOutcome::NotFound);
    assert_eq!(active_ids(&hub), before, "nothing was removed");
}

#[test]
fn sync_paired_devices_refuses_other_roles_publishers_and_unnamed_use() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let (view, _, view_offered) = pair_with_list(&hub, DeviceRole::ViewAndApprove, "dev-view");
    let publisher = issue(&hub, "dev-publisher", "Publisher", DeviceRole::Full, "node-1");
    let (grant_only, grant_offered) = connect_with_list(&hub, &publisher, "dev-publisher", "", DeviceRole::Full);
    let (unnamed, _, welcome) = pair_and_connect(&hub, DeviceRole::Full, "dev-unnamed", "Older app");
    assert!(!view_offered && !grant_offered);
    assert!(!welcome.capabilities.iter().any(|c| c == CAPABILITY_PAIRED_DEVICES_V1));
    let before = active_ids(&hub);
    for mut ws in [view, grant_only, unnamed] {
        send_request(&mut ws, 1, Some(("dev-view", 1)));
        assert!(closes(&mut ws), "a request without the capability ends the session");
    }
    assert_eq!(active_ids(&hub), before);
}

/// The other names already fill a list of 32, so the list of paired devices needs the longer `Welcome`.
#[test]
fn sync_paired_devices_is_offered_beside_every_other_capability() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let (ws, token, _) = pair_and_connect(&hub, DeviceRole::Full, "dev-all", "Every name");
    drop(ws);
    let names = |with_list: bool| {
        let mut names: Vec<String> = [
            CAPABILITY_CONVERSATION_EPOCH_V1,
            CAPABILITY_CONVERSATION_FILES_V1,
            CAPABILITY_CONVERSATION_V1,
            CAPABILITY_DIRECT_DESKTOP_V1,
            CAPABILITY_GITHUB_REFERENCES_V1,
            CAPABILITY_PANEL_FILE_DISCARD_V1,
            CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
            CAPABILITY_PANEL_FILE_TRANSFER_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
        ]
        .map(String::from)
        .to_vec();
        names.extend(with_list.then(|| CAPABILITY_PAIRED_DEVICES_V1.to_owned()));
        names
    };
    let without = welcome_for(&hub, &token, "dev-all", names(false));
    assert!(
        without.len() <= MAX_CAPABILITIES,
        "an older device rejects a longer list"
    );
    let with = welcome_for(&hub, &token, "dev-all", names(true));
    assert!(with.len() <= MAX_WELCOME_CAPABILITIES);
    for name in names(true) {
        assert!(with.contains(&name), "{name}");
    }
}

#[test]
fn sync_paired_devices_limits_a_flood_and_refuses_a_repeated_request() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let (mut ws, _, _) = pair_with_list(&hub, DeviceRole::Full, "dev-asks");
    for request_id in 1..=40 {
        send_request(&mut ws, request_id, None);
    }
    let mut busy = 0;
    let last = recv_until(&mut ws, Duration::from_secs(3), |p| {
        let EnvelopePayload::PairedDevicesReply(reply) = p else {
            return false;
        };
        busy += u32::from(reply.outcome() == PairedDevicesOutcome::Busy && reply.devices.is_empty());
        reply.request_id == 40
    });
    assert!(last.is_some(), "each request gets a reply");
    assert!(busy > 0, "a flood gets a busy reply without a list");

    send_request(&mut ws, 40, None);
    assert!(closes(&mut ws), "a repeated request ID ends the session");
}
