//! Self-declared `Hello` client metadata carried on a hub session for diagnostic logs only.
//!
//! These fields are untrusted peer-supplied strings sanitized at the protocol boundary.
//! They must never take part in access control, capability negotiation, or protocol branching.

use std::collections::HashSet;

use horizon_sync_protocol::{
    CAPABILITY_BOARD_ACTIONS_V1, CAPABILITY_BROWSER_ENGINE_V1, CAPABILITY_BROWSER_FRAMES_V1,
    CAPABILITY_BROWSER_HOST_REF_V1, CAPABILITY_BROWSER_VIDEO_V1, CAPABILITY_CONVERSATION_EPOCH_V1,
    CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_CONVERSATION_HISTORY_V1, CAPABILITY_CONVERSATION_PICTURES_V1,
    CAPABILITY_CONVERSATION_RESUME_V1, CAPABILITY_CONVERSATION_V1, CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1,
    CAPABILITY_DEVICE_FRAMES_V1, CAPABILITY_DEVICE_SELF_REVOKE_V1, CAPABILITY_DEVICE_VIDEO_V1,
    CAPABILITY_DIRECT_DESKTOP_V1, CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1, CAPABILITY_FOLDER_LIST_V1,
    CAPABILITY_GITHUB_REFERENCES_V1, CAPABILITY_HOME_MESSAGE_QUEUE_V1, CAPABILITY_INPUT_STATUS_RECONCILE_V1,
    CAPABILITY_INPUT_SUBMIT_V1, CAPABILITY_NETWORK_SHARE_V1, CAPABILITY_NODE_PUBLISH_GRANT_V1,
    CAPABILITY_PAIRED_DEVICES_V1, CAPABILITY_PANEL_FILE_DISCARD_V1, CAPABILITY_PANEL_FILE_FETCH_TEXT_V1,
    CAPABILITY_PANEL_FILE_FETCH_V1, CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1,
    CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1, CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1, CAPABILITY_PANEL_RESTART_V1,
    CAPABILITY_PULL_REQUEST_PICTURES_V1, CAPABILITY_PULL_REQUESTS_V1, CAPABILITY_REPO_CLONE_V1, CLIENT_INFO_UNKNOWN,
    DeviceRole, Hello, MAX_CAPABILITIES, MAX_CLIENT_SOFTWARE_BYTES, MAX_CLIENT_VERSION_BYTES, MAX_WELCOME_CAPABILITIES,
    has_conversation_files_capabilities, sanitize_client_info_for_log,
};

use super::SessionSlot;
use crate::DeviceInfo;

/// Negotiate `Welcome` and peer capability sets from `Hello`.
///
/// Deliberately ignores `hello.client_software` and `hello.client_version`.
pub(super) fn negotiate_capabilities(
    dev: &DeviceInfo,
    hello: &Hello,
    store_id: &str,
    node_opt: Option<&str>,
    #[cfg(any(test, feature = "test-support"))] welcome_override: Option<&[String]>,
) -> (Vec<String>, HashSet<String>) {
    let mut caps = vec![
        "line_log_v2".into(),
        "paged_scrollback_v2".into(),
        CAPABILITY_BOARD_ACTIONS_V1.into(),
        CAPABILITY_BROWSER_ENGINE_V1.into(),
        CAPABILITY_BROWSER_FRAMES_V1.into(),
        CAPABILITY_BROWSER_HOST_REF_V1.into(),
        CAPABILITY_BROWSER_VIDEO_V1.into(),
        CAPABILITY_CONVERSATION_V1.into(),
        CAPABILITY_CONVERSATION_EPOCH_V1.into(),
        CAPABILITY_CONVERSATION_HISTORY_V1.into(),
        CAPABILITY_CONVERSATION_PICTURES_V1.into(),
        CAPABILITY_CONVERSATION_RESUME_V1.into(),
        CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1.into(),
        CAPABILITY_DEVICE_FRAMES_V1.into(),
        CAPABILITY_DEVICE_SELF_REVOKE_V1.into(),
        CAPABILITY_DEVICE_VIDEO_V1.into(),
        CAPABILITY_FOLDER_LIST_V1.into(),
        CAPABILITY_INPUT_SUBMIT_V1.into(),
        CAPABILITY_NETWORK_SHARE_V1.into(),
        CAPABILITY_PANEL_FILE_FETCH_V1.into(),
        CAPABILITY_PANEL_RESTART_V1.into(),
        CAPABILITY_REPO_CLONE_V1.into(),
        CAPABILITY_PULL_REQUEST_PICTURES_V1.into(),
        CAPABILITY_PULL_REQUESTS_V1.into(),
    ];
    if dev.role == DeviceRole::Full && !dev.node_id.is_empty() {
        caps.push(CAPABILITY_NODE_PUBLISH_GRANT_V1.into());
    }
    let mut peer_caps: HashSet<String> = hello.capabilities.iter().cloned().collect();
    if node_opt.is_some() || hello.known_store_id != store_id {
        peer_caps.remove(CAPABILITY_INPUT_STATUS_RECONCILE_V1);
    } else if peer_caps.contains(CAPABILITY_INPUT_STATUS_RECONCILE_V1) {
        caps.push(CAPABILITY_INPUT_STATUS_RECONCILE_V1.into());
    }
    if peer_caps.contains(CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1) {
        caps.push(CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1.into());
    }
    if peer_caps.contains(CAPABILITY_PANEL_FILE_TRANSFER_V1) {
        caps.push(CAPABILITY_PANEL_FILE_TRANSFER_V1.into());
        if peer_caps.contains(CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1) {
            caps.push(CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1.into());
        }
        if peer_caps.contains(CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1) {
            caps.push(CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1.into());
        }
    }
    if peer_caps.contains(CAPABILITY_PANEL_FILE_DISCARD_V1) {
        caps.push(CAPABILITY_PANEL_FILE_DISCARD_V1.into());
    }
    if has_conversation_files_capabilities(&peer_caps) {
        caps.push(CAPABILITY_CONVERSATION_FILES_V1.into());
    }
    let welcome_limit = welcome_limit(&peer_caps);
    if peer_caps.contains(CAPABILITY_DIRECT_DESKTOP_V1) && caps.len() < welcome_limit {
        caps.push(CAPABILITY_DIRECT_DESKTOP_V1.into());
    }
    // A device rejects a longer list and cannot connect. It works without this capability, so this one gives way.
    if peer_caps.contains(CAPABILITY_GITHUB_REFERENCES_V1) && caps.len() < welcome_limit {
        caps.push(CAPABILITY_GITHUB_REFERENCES_V1.into());
    }
    // Each build that names this capability accepts the longer list, also a publisher.
    if peer_caps.contains(CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1)
        && caps.iter().any(|c| c == CAPABILITY_DIRECT_DESKTOP_V1)
        && caps.len() < MAX_WELCOME_CAPABILITIES
    {
        caps.push(CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1.into());
    }
    // These are newer than the longer list too. They come last, so they take the place of no other name.
    if peer_caps.contains(CAPABILITY_PANEL_FILE_FETCH_TEXT_V1) && caps.len() < MAX_WELCOME_CAPABILITIES {
        caps.push(CAPABILITY_PANEL_FILE_FETCH_TEXT_V1.into());
    }
    if peer_caps.contains(CAPABILITY_HOME_MESSAGE_QUEUE_V1) && caps.len() < MAX_WELCOME_CAPABILITIES {
        caps.push(CAPABILITY_HOME_MESSAGE_QUEUE_V1.into());
    }
    #[cfg(any(test, feature = "test-support"))]
    if let Some(override_caps) = welcome_override {
        caps = override_caps.to_vec();
    }
    for name in [CAPABILITY_DIRECT_DESKTOP_V1, CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1] {
        if !caps.iter().any(|c| c == name) {
            peer_caps.remove(name);
        }
    }
    (caps, peer_caps)
}

/// How many capability names the `Welcome` for a peer can have. A longer list locks the peer out.
pub(crate) fn welcome_limit(peer_caps: &HashSet<String>) -> usize {
    if peer_caps.contains(CAPABILITY_PAIRED_DEVICES_V1) {
        MAX_WELCOME_CAPABILITIES
    } else {
        MAX_CAPABILITIES
    }
}

/// Sanitized client software name and version kept on a [`SessionSlot`] for logs only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionClientInfo {
    pub(crate) software: String,
    pub(crate) version: String,
}

impl SessionClientInfo {
    #[must_use]
    pub(crate) fn from_hello(hello: &Hello) -> Self {
        Self {
            software: sanitize_client_info_for_log(&hello.client_software, MAX_CLIENT_SOFTWARE_BYTES).to_string(),
            version: sanitize_client_info_for_log(&hello.client_version, MAX_CLIENT_VERSION_BYTES).to_string(),
        }
    }

    #[must_use]
    pub(crate) fn unknown() -> Self {
        Self {
            software: CLIENT_INFO_UNKNOWN.to_string(),
            version: CLIENT_INFO_UNKNOWN.to_string(),
        }
    }

    #[must_use]
    pub(crate) fn as_pair(&self) -> (String, String) {
        (self.software.clone(), self.version.clone())
    }
}

pub(crate) fn log_connected(slot: &SessionSlot) {
    tracing::info!(
        device_id = %slot.device_id,
        role = ?slot.role,
        node_id = slot.node_id.as_deref().unwrap_or(""),
        client_software = %slot.client.software,
        client_version = %slot.client.version,
        "sync session connected"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_away_device() -> DeviceInfo {
        DeviceInfo {
            device_id: "away-1".into(),
            display_name: "Away".into(),
            role: DeviceRole::Full,
            node_id: String::new(),
            created_at_ms: 1,
            revoked_at_ms: None,
            last_seen_ms: 1,
        }
    }

    fn welcome_capabilities(hello: &Hello) -> Vec<String> {
        negotiate_capabilities(&full_away_device(), hello, "store-1", None, None).0
    }

    #[test]
    fn hub_negotiate_capabilities_passes_conversation_files_only_when_peer_declares_it() {
        let mut hello = Hello {
            capabilities: vec![
                CAPABILITY_CONVERSATION_V1.into(),
                CAPABILITY_CONVERSATION_EPOCH_V1.into(),
            ],
            ..Default::default()
        };
        let without = welcome_capabilities(&hello);
        assert!(!without.iter().any(|c| c == CAPABILITY_CONVERSATION_FILES_V1));

        hello.capabilities.push(CAPABILITY_CONVERSATION_FILES_V1.into());
        let with = welcome_capabilities(&hello);
        assert!(with.iter().any(|c| c == CAPABILITY_CONVERSATION_FILES_V1));
        assert!(with.len() <= horizon_sync_protocol::MAX_CAPABILITIES);

        // The transfer needs the conversation tokens too: the file token alone is not relayed.
        let alone = welcome_capabilities(&Hello {
            capabilities: vec![CAPABILITY_CONVERSATION_FILES_V1.into()],
            ..Default::default()
        });
        assert!(!alone.iter().any(|c| c == CAPABILITY_CONVERSATION_FILES_V1));
    }

    /// A device rejects a `Welcome` with a longer list, so one capability too many locks every device out.
    #[test]
    fn sync_longest_welcome_stays_within_the_capability_limit() {
        let hub_node = DeviceInfo {
            node_id: "node-1".into(),
            ..full_away_device()
        };
        let hello = Hello {
            known_store_id: "store-1".into(),
            capabilities: [
                CAPABILITY_INPUT_STATUS_RECONCILE_V1,
                CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
                CAPABILITY_PANEL_FILE_TRANSFER_V1,
                CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
                CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1,
                CAPABILITY_PANEL_FILE_DISCARD_V1,
                CAPABILITY_CONVERSATION_V1,
                CAPABILITY_CONVERSATION_EPOCH_V1,
                CAPABILITY_CONVERSATION_FILES_V1,
                CAPABILITY_GITHUB_REFERENCES_V1,
            ]
            .map(String::from)
            .to_vec(),
            ..Default::default()
        };
        let longest = negotiate_capabilities(&hub_node, &hello, "store-1", None, None).0;
        for conditional in [
            CAPABILITY_NODE_PUBLISH_GRANT_V1,
            CAPABILITY_INPUT_STATUS_RECONCILE_V1,
            CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1,
            CAPABILITY_PANEL_FILE_DISCARD_V1,
            CAPABILITY_CONVERSATION_FILES_V1,
        ] {
            assert!(longest.iter().any(|c| c == conditional), "{conditional}");
        }
        assert!(longest.iter().any(|c| c == CAPABILITY_INPUT_SUBMIT_V1));
        assert!(longest.len() <= horizon_sync_protocol::MAX_CAPABILITIES);
        assert!(!longest.iter().any(|c| c == CAPABILITY_GITHUB_REFERENCES_V1));

        let without_node = negotiate_capabilities(&full_away_device(), &hello, "store-1", None, None).0;
        assert!(without_node.iter().any(|c| c == CAPABILITY_GITHUB_REFERENCES_V1));
        assert!(without_node.len() <= horizon_sync_protocol::MAX_CAPABILITIES);
        let not_named = negotiate_capabilities(&full_away_device(), &Hello::default(), "store-1", None, None).0;
        assert!(!not_named.iter().any(|c| c == CAPABILITY_GITHUB_REFERENCES_V1));
        assert!(!not_named.iter().any(|c| c == CAPABILITY_DIRECT_DESKTOP_V1));

        let mut direct = hello;
        direct.capabilities.push(CAPABILITY_DIRECT_DESKTOP_V1.into());
        let (full, peer) = negotiate_capabilities(&hub_node, &direct, "store-1", None, None);
        assert!(full.len() <= MAX_CAPABILITIES);
        assert!(!full.iter().any(|c| c == CAPABILITY_DIRECT_DESKTOP_V1));
        assert!(!peer.contains(CAPABILITY_DIRECT_DESKTOP_V1));
        let (with_room, peer) = negotiate_capabilities(&full_away_device(), &direct, "store-1", None, None);
        assert!(with_room.len() <= MAX_CAPABILITIES);
        assert!(with_room.iter().any(|c| c == CAPABILITY_DIRECT_DESKTOP_V1));
        assert!(peer.contains(CAPABILITY_DIRECT_DESKTOP_V1));

        // A publisher does not name the paired device list. Its list is full, and it still gets the names.
        let mut publisher = direct.clone();
        publisher
            .capabilities
            .retain(|c| c != CAPABILITY_INPUT_STATUS_RECONCILE_V1);
        publisher.capabilities.push(CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1.into());
        let (full, peer) = negotiate_capabilities(&hub_node, &publisher, "store-1", Some("node"), None);
        assert_eq!(full.len(), MAX_CAPABILITIES + 1);
        assert!(peer.contains(CAPABILITY_DIRECT_DESKTOP_V1));
        assert!(peer.contains(CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1));

        // The name for text files comes after all other names and takes the place of none.
        publisher.capabilities.push(CAPABILITY_PANEL_FILE_FETCH_TEXT_V1.into());
        let (with_text, _) = negotiate_capabilities(&hub_node, &publisher, "store-1", Some("node"), None);
        assert_eq!(with_text[..full.len()], full[..]);
        assert_eq!(with_text[full.len()..], [CAPABILITY_PANEL_FILE_FETCH_TEXT_V1]);

        // Each build that names the paired device list accepts a longer `Welcome`, so nothing gives way there.
        direct.capabilities.push(CAPABILITY_PAIRED_DEVICES_V1.into());
        let (longer, peer) = negotiate_capabilities(&hub_node, &direct, "store-1", None, None);
        assert_eq!(welcome_limit(&peer), MAX_WELCOME_CAPABILITIES);
        assert!(longer.len() < MAX_WELCOME_CAPABILITIES);
        for name in [CAPABILITY_DIRECT_DESKTOP_V1, CAPABILITY_GITHUB_REFERENCES_V1] {
            assert!(longer.iter().any(|c| c == name), "{name}");
        }
        assert!(!longer.iter().any(|c| c == CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1));

        direct.capabilities.push(CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1.into());
        let (longest, peer) = negotiate_capabilities(&hub_node, &direct, "store-1", None, None);
        assert!(longest.len() <= MAX_WELCOME_CAPABILITIES);
        assert!(longest.iter().any(|c| c == CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1));
        assert!(peer.contains(CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1));
        direct.capabilities.retain(|c| c != CAPABILITY_DIRECT_DESKTOP_V1);
        let (without_base, peer) = negotiate_capabilities(&hub_node, &direct, "store-1", None, None);
        assert!(!without_base.iter().any(|c| c == CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1));
        assert!(!peer.contains(CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1));
    }
}
