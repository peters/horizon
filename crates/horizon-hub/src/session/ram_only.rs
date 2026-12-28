use horizon_sync_protocol::EnvelopePayload;

/// High-rate relay frames from a home node that the hub relays in RAM only:
/// they must not cause a `touch_node_seen` store write.
pub(super) fn is_ram_only_node_payload(payload: &EnvelopePayload) -> bool {
    matches!(
        payload,
        EnvelopePayload::BrowserFrame(_)
            | EnvelopePayload::DeviceFrame(_)
            | EnvelopePayload::PanelFileChunk(_)
            | EnvelopePayload::PanelFileUploadReply(_)
            | EnvelopePayload::PanelFileDiscardReply(_)
            | EnvelopePayload::FolderListReply(_)
            | EnvelopePayload::ConversationFull(_)
            | EnvelopePayload::ConversationDelta(_)
            | EnvelopePayload::ConversationFallback(_)
            | EnvelopePayload::ConversationPictureChunk(_)
            | EnvelopePayload::ConversationFileChunk(_)
            | EnvelopePayload::ConversationHistoryPage(_)
            | EnvelopePayload::RepoSearchReply(_)
            | EnvelopePayload::RepoCloneProbeReply(_)
            | EnvelopePayload::RepoCloneEvent(_)
            | EnvelopePayload::PullRequestListReply(_)
            | EnvelopePayload::PullRequestPictureReply(_)
            | EnvelopePayload::GithubReferenceReply(_)
            | EnvelopePayload::StoryListReply(_)
            | EnvelopePayload::StoryFilmReply(_)
            | EnvelopePayload::StoryActionReply(_)
    )
}
