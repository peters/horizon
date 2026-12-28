use horizon_sync_protocol::{
    CAPABILITY_BOARD_ACTIONS_V1, CAPABILITY_BROWSER_ENGINE_V1, CAPABILITY_BROWSER_FRAMES_V1,
    CAPABILITY_BROWSER_HOST_REF_V1, CAPABILITY_BROWSER_VIDEO_V1, CAPABILITY_CONVERSATION_EPOCH_V1,
    CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_CONVERSATION_HISTORY_V1, CAPABILITY_CONVERSATION_PICTURES_V1,
    CAPABILITY_CONVERSATION_RESUME_V1, CAPABILITY_CONVERSATION_V1, CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1,
    CAPABILITY_DEVICE_FRAMES_V1, CAPABILITY_DEVICE_VIDEO_V1, CAPABILITY_DIRECT_DESKTOP_V1, CAPABILITY_FOLDER_LIST_V1,
    CAPABILITY_GITHUB_REFERENCES_V1, CAPABILITY_INPUT_STATUS_RECONCILE_V1, CAPABILITY_INPUT_SUBMIT_V1,
    CAPABILITY_PANEL_FILE_DISCARD_V1, CAPABILITY_PANEL_FILE_FETCH_V1, CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
    CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1, CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
    CAPABILITY_PANEL_RESTART_V1, CAPABILITY_PULL_REQUEST_PICTURES_V1, CAPABILITY_PULL_REQUESTS_V1,
    CAPABILITY_REPO_CLONE_V1, CAPABILITY_STORIES_V1, CAPABILITY_STORY_ACTIONS_V1, CAPABILITY_STORY_FILMS_V1,
};

use super::device_video::VideoCapabilities;

pub(crate) fn node_hello_capabilities(video: VideoCapabilities, conversation_sync: bool, stories: bool) -> Vec<String> {
    let mut caps = vec![
        "line_log_v2".into(),
        "paged_scrollback_v2".into(),
        CAPABILITY_BOARD_ACTIONS_V1.into(),
        CAPABILITY_BROWSER_ENGINE_V1.into(),
        CAPABILITY_BROWSER_FRAMES_V1.into(),
        CAPABILITY_BROWSER_HOST_REF_V1.into(),
        CAPABILITY_DEVICE_FRAMES_V1.into(),
        CAPABILITY_DIRECT_DESKTOP_V1.into(),
        CAPABILITY_FOLDER_LIST_V1.into(),
        CAPABILITY_GITHUB_REFERENCES_V1.into(),
        CAPABILITY_INPUT_SUBMIT_V1.into(),
        CAPABILITY_PANEL_FILE_DISCARD_V1.into(),
        CAPABILITY_PANEL_FILE_FETCH_V1.into(),
        CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1.into(),
        CAPABILITY_PANEL_FILE_TRANSFER_V1.into(),
        CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1.into(),
        CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1.into(),
        CAPABILITY_PANEL_RESTART_V1.into(),
        CAPABILITY_PULL_REQUEST_PICTURES_V1.into(),
        CAPABILITY_PULL_REQUESTS_V1.into(),
        CAPABILITY_REPO_CLONE_V1.into(),
    ];
    if conversation_sync {
        caps.push(CAPABILITY_CONVERSATION_V1.into());
        caps.push(CAPABILITY_CONVERSATION_EPOCH_V1.into());
        caps.push(CAPABILITY_CONVERSATION_PICTURES_V1.into());
        caps.push(CAPABILITY_CONVERSATION_FILES_V1.into());
        caps.push(CAPABILITY_CONVERSATION_HISTORY_V1.into());
        caps.push(CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1.into());
        caps.push(CAPABILITY_CONVERSATION_RESUME_V1.into());
    }
    if video.device_video {
        caps.push(CAPABILITY_DEVICE_VIDEO_V1.into());
    }
    if video.browser_video {
        caps.push(CAPABILITY_BROWSER_VIDEO_V1.into());
    }
    if stories {
        caps.push(CAPABILITY_STORIES_V1.into());
        caps.push(CAPABILITY_STORY_FILMS_V1.into());
        caps.push(CAPABILITY_STORY_ACTIONS_V1.into());
    }
    caps
}

pub(crate) fn sub_hello_capabilities(browser_video: bool, conversation_sync: bool) -> Vec<String> {
    let mut caps = vec![
        CAPABILITY_INPUT_STATUS_RECONCILE_V1.into(),
        horizon_sync_protocol::CAPABILITY_HOME_SETTINGS_V1.into(),
        "line_log_v2".into(),
        "paged_scrollback_v2".into(),
        CAPABILITY_BOARD_ACTIONS_V1.into(),
        CAPABILITY_BROWSER_ENGINE_V1.into(),
        CAPABILITY_BROWSER_FRAMES_V1.into(),
        CAPABILITY_BROWSER_HOST_REF_V1.into(),
        CAPABILITY_DEVICE_FRAMES_V1.into(),
        horizon_sync_protocol::CAPABILITY_DIRECT_DESKTOP_V1.into(),
        CAPABILITY_FOLDER_LIST_V1.into(),
        horizon_sync_protocol::CAPABILITY_PAIRED_DEVICES_V1.into(),
        CAPABILITY_PANEL_FILE_FETCH_V1.into(),
        CAPABILITY_PANEL_FILE_TRANSFER_V1.into(),
        CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1.into(),
        CAPABILITY_REPO_CLONE_V1.into(),
    ];
    if browser_video {
        caps.push(CAPABILITY_BROWSER_VIDEO_V1.into());
    }
    if conversation_sync {
        caps.push(CAPABILITY_CONVERSATION_V1.into());
        caps.push(CAPABILITY_CONVERSATION_EPOCH_V1.into());
        caps.push(CAPABILITY_CONVERSATION_PICTURES_V1.into());
        caps.push(CAPABILITY_CONVERSATION_FILES_V1.into());
        caps.push(CAPABILITY_CONVERSATION_HISTORY_V1.into());
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_hello_capabilities_retains_every_baseline_and_optional_token() {
        let baseline = node_hello_capabilities(VideoCapabilities::default(), false, false);
        let expected_baseline = [
            "line_log_v2",
            "paged_scrollback_v2",
            CAPABILITY_BOARD_ACTIONS_V1,
            CAPABILITY_BROWSER_ENGINE_V1,
            CAPABILITY_BROWSER_FRAMES_V1,
            CAPABILITY_BROWSER_HOST_REF_V1,
            CAPABILITY_DEVICE_FRAMES_V1,
            CAPABILITY_DIRECT_DESKTOP_V1,
            CAPABILITY_FOLDER_LIST_V1,
            CAPABILITY_GITHUB_REFERENCES_V1,
            CAPABILITY_INPUT_SUBMIT_V1,
            CAPABILITY_PANEL_FILE_DISCARD_V1,
            CAPABILITY_PANEL_FILE_FETCH_V1,
            CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
            CAPABILITY_PANEL_FILE_TRANSFER_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
            CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1,
            CAPABILITY_PANEL_RESTART_V1,
            CAPABILITY_PULL_REQUEST_PICTURES_V1,
            CAPABILITY_PULL_REQUESTS_V1,
            CAPABILITY_REPO_CLONE_V1,
        ];
        for token in expected_baseline {
            assert!(
                baseline.iter().any(|cap| cap == token),
                "missing baseline node capability {token}"
            );
        }
        assert!(!baseline.iter().any(|cap| cap == CAPABILITY_CONVERSATION_V1));
        assert!(!baseline.iter().any(|cap| cap == CAPABILITY_CONVERSATION_EPOCH_V1));
        assert!(!baseline.iter().any(|cap| cap == CAPABILITY_CONVERSATION_FILES_V1));
        assert!(!baseline.iter().any(|cap| cap == CAPABILITY_CONVERSATION_HISTORY_V1));
        assert!(!baseline.iter().any(|cap| cap == CAPABILITY_CONVERSATION_RESUME_V1));
        assert!(
            !baseline
                .iter()
                .any(|cap| cap == CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1)
        );
        assert!(!baseline.iter().any(|cap| cap == CAPABILITY_DEVICE_VIDEO_V1));
        assert!(!baseline.iter().any(|cap| cap == CAPABILITY_BROWSER_VIDEO_V1));
        assert!(!baseline.iter().any(|cap| cap == CAPABILITY_STORIES_V1));
        assert!(!baseline.iter().any(|cap| cap == CAPABILITY_STORY_FILMS_V1));
        assert!(!baseline.iter().any(|cap| cap == CAPABILITY_STORY_ACTIONS_V1));

        let all = node_hello_capabilities(
            VideoCapabilities {
                device_video: true,
                browser_video: true,
            },
            true,
            true,
        );
        // Story capabilities stay last so an older hub reading only the first 32 names loses only these.
        assert_eq!(
            &all[all.len() - 3..],
            &[
                CAPABILITY_STORIES_V1,
                CAPABILITY_STORY_FILMS_V1,
                CAPABILITY_STORY_ACTIONS_V1
            ]
        );
        for token in [
            CAPABILITY_CONVERSATION_V1,
            CAPABILITY_CONVERSATION_EPOCH_V1,
            CAPABILITY_CONVERSATION_PICTURES_V1,
            CAPABILITY_CONVERSATION_FILES_V1,
            CAPABILITY_CONVERSATION_HISTORY_V1,
            CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1,
            CAPABILITY_CONVERSATION_RESUME_V1,
            CAPABILITY_DEVICE_VIDEO_V1,
            CAPABILITY_BROWSER_VIDEO_V1,
            CAPABILITY_PANEL_RESTART_V1,
            CAPABILITY_STORIES_V1,
            CAPABILITY_STORY_FILMS_V1,
            CAPABILITY_STORY_ACTIONS_V1,
        ] {
            assert!(
                all.iter().any(|cap| cap == token),
                "missing optional node capability {token}"
            );
        }
    }

    #[test]
    fn longest_home_hello_stays_under_max_hello_bytes() {
        use horizon_sync_protocol::{
            DeviceRole, EnvelopePayload, Hello, MAX_CLIENT_SOFTWARE_BYTES, MAX_CLIENT_VERSION_BYTES, MAX_HELLO_BYTES,
            MAX_ID_BYTES, MAX_LABEL_CHARS, PROTOCOL_VERSION, SyncEnvelope, decode_hello_frame, encode_envelope,
            split_hello_capabilities,
        };

        let mut caps = node_hello_capabilities(
            VideoCapabilities {
                device_video: true,
                browser_video: true,
            },
            true,
            true,
        );
        // Also simulate additional future capabilities above 32.
        for i in 0..8 {
            caps.push(format!("story-future-cap-v{i}"));
        }
        let (first, more) = split_hello_capabilities(caps);
        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "d".repeat(MAX_ID_BYTES),
            node_id: "n".repeat(MAX_ID_BYTES),
            display_name: "Home".repeat(MAX_LABEL_CHARS / 4),
            color_idx: u32::MAX,
            role: DeviceRole::Full as i32,
            capabilities: first,
            more_capabilities: more,
            known_store_id: "s".repeat(MAX_ID_BYTES),
            client_software: "a".repeat(MAX_CLIENT_SOFTWARE_BYTES),
            client_version: "1".repeat(MAX_CLIENT_VERSION_BYTES),
            client_instance: vec![0xaa; 16],
            connect_number: u64::MAX,
        };
        let bytes = encode_envelope(&SyncEnvelope {
            payload: Some(EnvelopePayload::Hello(hello)),
        })
        .expect("encode longest home hello");
        assert!(
            bytes.len() <= MAX_HELLO_BYTES,
            "encoded Hello ({} bytes) exceeded MAX_HELLO_BYTES ({MAX_HELLO_BYTES})",
            bytes.len()
        );
        assert!(decode_hello_frame(&bytes).is_ok());
    }

    #[test]
    fn sub_hello_capabilities_declares_folder_list_v1() {
        let caps = sub_hello_capabilities(false, false);
        assert!(caps.iter().any(|cap| cap == CAPABILITY_FOLDER_LIST_V1));
        assert!(caps.iter().any(|cap| cap == CAPABILITY_REPO_CLONE_V1));
    }

    #[test]
    fn sub_hello_capabilities_declares_conversation_files_with_conversation() {
        let off = sub_hello_capabilities(true, false);
        assert!(
            off.iter()
                .any(|cap| cap == horizon_sync_protocol::CAPABILITY_DIRECT_DESKTOP_V1)
        );
        assert!(!off.iter().any(|cap| cap == CAPABILITY_CONVERSATION_FILES_V1));
        assert!(!off.iter().any(|cap| cap == CAPABILITY_CONVERSATION_HISTORY_V1));

        let on = sub_hello_capabilities(true, true);
        assert!(on.len() <= horizon_sync_protocol::MAX_CAPABILITIES);
        assert!(on.iter().any(|cap| cap == CAPABILITY_CONVERSATION_PICTURES_V1));
        assert!(on.iter().any(|cap| cap == CAPABILITY_CONVERSATION_FILES_V1));
        assert!(on.iter().any(|cap| cap == CAPABILITY_CONVERSATION_HISTORY_V1));
    }
}
