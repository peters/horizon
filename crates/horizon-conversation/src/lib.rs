#![forbid(unsafe_code)]

//! Typed conversation block model and delta helpers for Horizon agent panels.
//!
//! This crate has no UI, PTY, or I/O dependencies so both desktop rendering and
//! remote sync layers can share one data model.

pub mod composer;
pub mod diff;
pub mod document;
pub use document::IncrementalDocumentBuilder;
pub mod embeds;
pub mod highlight;
pub mod links;
pub mod markdown;
pub mod model;
pub mod reader;

pub use composer::{
    AgentState, BRACKETED_PASTE_END, BRACKETED_PASTE_START, ComposerAction, ComposerAttachment, ComposerDraft,
    ComposerError, ComposerKey, ComposerLimits, DelayedWrite, ForwardedKey, ImageAttachmentData, KeyInput,
    PROMPT_SUBMIT_ENTER_DELAY, PermissionPromptForm, PromptHistory, QuestionCardForm, SUBMIT_ENTER_BYTES, SlashCommand,
    TerminalWritePlan, filter_slash_commands, format_attachment_ref, model_command_for_agent, plan_submit_bytes,
    resolve_key_action, sanitize_for_paste, slash_commands_for_agent, truncate_str_to_byte_limit,
};
pub use diff::{BlockDelta, changed_blocks};
pub use embeds::{
    SUPPORTED_IMAGE_EXTENSIONS, SentFileSegment, collect_agent_sent_files, embed_file_name, embed_from_markdown_image,
    embed_kind_for_path, find_embeds_in_attached_markers, find_embeds_in_tool_call, is_forbidden_asset_char,
    is_network_or_url_ref, is_supported_image_extension, is_valid_embed_path_syntax, split_sent_file_markers_in_line,
};
pub use links::is_allowed_link_target;
pub use model::{
    AgentKind, AssetRef, Block, BlockBody, BlockId, CodeToken, ConversationDocument, ConversationDocumentBuilder,
    DocumentError, DocumentLimits, Embed, EmbedKind, Inline, InlineStyle, ListItem, Node, PermissionPrompt,
    PermissionPromptCode, PermissionPromptField, PermissionPromptKind, PermissionPromptOption, Question,
    QuestionOption, QuestionReviewAnswer, QuestionTab, StatusLine, TokenClass, ToolCall, escape_untrusted_display_text,
    is_deceptive_display_char,
};
pub use reader::{
    AgentInputField, InterruptMarker, InterruptMarkerKind, ModelInfo, extract_agent_input_field,
    extract_interrupt_marker, extract_model_info,
};
