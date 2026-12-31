use horizon_sync_protocol::{
    CAPABILITY_BOARD_ACTIONS_V1, CAPABILITY_BROWSER_ENGINE_V1, CAPABILITY_BROWSER_FRAMES_V1,
    CAPABILITY_BROWSER_HOST_REF_V1, CAPABILITY_BROWSER_VIDEO_V1, CAPABILITY_CONVERSATION_EPOCH_V1,
    CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_CONVERSATION_HISTORY_V1, CAPABILITY_CONVERSATION_PICTURES_V1,
    CAPABILITY_CONVERSATION_RESUME_V1, CAPABILITY_CONVERSATION_V1, CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1,
    CAPABILITY_DEVICE_FRAMES_V1, CAPABILITY_DEVICE_VIDEO_V1, CAPABILITY_DIRECT_DESKTOP_V1,
    CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1, CAPABILITY_FOLDER_LIST_V1, CAPABILITY_GITHUB_REFERENCES_V1,
    CAPABILITY_HOME_MESSAGE_QUEUE_V1, CAPABILITY_INPUT_STATUS_RECONCILE_V1, CAPABILITY_INPUT_SUBMIT_V1,
    CAPABILITY_PANEL_FILE_DISCARD_V1, CAPABILITY_PANEL_FILE_FETCH_TEXT_V1, CAPABILITY_PANEL_FILE_FETCH_V1,
    CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1, CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1,
    CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1, CAPABILITY_PANEL_RESTART_V1, CAPABILITY_PULL_REQUEST_PICTURES_V1,
    CAPABILITY_PULL_REQUESTS_V1, CAPABILITY_REPO_CLONE_V1,
};

use super::device_video::VideoCapabilities;

pub(crate) fn node_hello_capabilities(video: VideoCapabilities, conversation_sync: bool) -> Vec<String> {
    let mut caps = vec![
        "line_log_v2".into(),
        "paged_scrollback_v2".into(),
        CAPABILITY_BOARD_ACTIONS_V1.into(),
        CAPABILITY_BROWSER_ENGINE_V1.into(),
        CAPABILITY_BROWSER_FRAMES_V1.into(),
        CAPABILITY_BROWSER_HOST_REF_V1.into(),
        CAPABILITY_DEVICE_FRAMES_V1.into(),
        CAPABILITY_DIRECT_DESKTOP_V1.into(),
        CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1.into(),
        CAPABILITY_FOLDER_LIST_V1.into(),
        CAPABILITY_GITHUB_REFERENCES_V1.into(),
        CAPABILITY_INPUT_SUBMIT_V1.into(),
        CAPABILITY_PANEL_FILE_DISCARD_V1.into(),
        CAPABILITY_PANEL_FILE_FETCH_V1.into(),
        CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1.into(),
        CAPABILITY_PANEL_FILE_FETCH_TEXT_V1.into(),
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
        CAPABILITY_DIRECT_DESKTOP_V1.into(),
        CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1.into(),
        CAPABILITY_FOLDER_LIST_V1.into(),
        CAPABILITY_HOME_MESSAGE_QUEUE_V1.into(),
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
        let baseline = node_hello_capabilities(VideoCapabilities::default(), false);
        let expected_baseline = [
            "line_log_v2",
            "paged_scrollback_v2",
            CAPABILITY_BOARD_ACTIONS_V1,
            CAPABILITY_BROWSER_ENGINE_V1,
            CAPABILITY_BROWSER_FRAMES_V1,
            CAPABILITY_BROWSER_HOST_REF_V1,
            CAPABILITY_DEVICE_FRAMES_V1,
            CAPABILITY_DIRECT_DESKTOP_V1,
            CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1,
            CAPABILITY_FOLDER_LIST_V1,
            CAPABILITY_GITHUB_REFERENCES_V1,
            CAPABILITY_INPUT_SUBMIT_V1,
            CAPABILITY_PANEL_FILE_DISCARD_V1,
            CAPABILITY_PANEL_FILE_FETCH_V1,
            CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
            CAPABILITY_PANEL_FILE_FETCH_TEXT_V1,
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

        let all = node_hello_capabilities(
            VideoCapabilities {
                device_video: true,
                browser_video: true,
            },
            true,
        );
        assert!(all.len() <= horizon_sync_protocol::MAX_CAPABILITIES);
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
        ] {
            assert!(
                all.iter().any(|cap| cap == token),
                "missing optional node capability {token}"
            );
        }
    }

    #[test]
    fn sub_hello_capabilities_declares_folder_list_v1() {
        let caps = sub_hello_capabilities(false, false);
        assert!(caps.iter().any(|cap| cap == CAPABILITY_FOLDER_LIST_V1));
        assert!(caps.iter().any(|cap| cap == CAPABILITY_HOME_MESSAGE_QUEUE_V1));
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
