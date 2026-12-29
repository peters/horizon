#![forbid(unsafe_code)]

//! Typed conversation block model and delta helpers for Horizon agent panels.
//!
//! This crate has no UI, PTY, or I/O dependencies so both desktop rendering and
//! remote sync layers can share one data model.

pub mod composer;
pub mod diff;
pub mod document;
pub use document::{
    CONVERSATION_HISTORY_PAGE_LINES, HistoryPage, IncrementalDocumentBuilder, LineRange, MAX_HISTORY_PAGE_LINES,
    MAX_LOADED_HISTORY_PAGES, PageWindowEntry, PagedDocument, ReparseReason, build_paged_document, build_paged_history,
    check_page_join, evict_blocks_before, first_turn_boundary_line, parse_older_history_page, parse_tail_history_page,
    select_pages_to_release,
};
pub mod embeds;
pub mod highlight;
pub mod lane;
pub mod links;
pub mod markdown;
pub mod model;
pub mod reader;
mod sent_pictures;
pub mod show;
pub mod started_with;
pub mod why;

pub use composer::{
    AgentState, BRACKETED_PASTE_END, BRACKETED_PASTE_START, ComposerAction, ComposerAttachment, ComposerDraft,
    ComposerError, ComposerKey, ComposerLimits, DelayedWrite, ForwardedKey, HistoryStep, ImageAttachmentData, KeyInput,
    PROMPT_SUBMIT_ENTER_DELAY, PermissionPromptForm, PromptHistory, QuestionCardForm, SUBMIT_ENTER_BYTES, SlashCommand,
    TerminalWritePlan, clear_command_for_agent, clear_context_effect, filter_slash_commands, format_attachment_ref,
    is_slash_command, model_command_for_agent, plan_submit_bytes, resolve_key_action, sanitize_for_paste,
    slash_commands_for_agent, truncate_str_to_byte_limit,
};
pub use diff::{BlockDelta, changed_blocks};
pub use embeds::{
    SUPPORTED_IMAGE_EXTENSIONS, SentFileSegment, collect_agent_sent_files, embed_file_name, embed_from_markdown_image,
    embed_kind_for_path, find_embeds_in_attached_markers, find_embeds_in_tool_call, is_forbidden_asset_char,
    is_network_or_url_ref, is_supported_image_extension, is_valid_embed_path_syntax, parse_sent_file_size_bytes,
    split_sent_file_markers_in_line,
};
pub use lane::{
    LANE_LINE_MAX_BYTES, LANE_MAX_MARKS, LANE_MAX_SCAN_BLOCKS, LANE_MAX_STEPS, LANE_NEXT_MAX_CHARS,
    LANE_NOTE_MAX_CHARS, LANE_SLUG_MAX_CHARS, LANE_STEP_TEXT_MAX_CHARS, LANE_SUMMARY_MAX_TEXT_BYTES,
    LANE_TITLE_MAX_CHARS, LANE_WAITS_MAX_CHARS, LaneLine, LaneMark, LaneState, LaneStep, LaneStepMark, LaneSummary,
    derive_lane_summary, lane_line_in_block, parse_lane_line,
};
pub use links::is_allowed_link_target;
pub use model::{
    AGENT_REPORT_TOOL_NAME, AgentKind, AssetRef, BACKGROUND_NOTICE_TOOL_NAME, Block, BlockBody, BlockId, CodeToken,
    ConversationDocument, ConversationDocumentBuilder, DocumentError, DocumentLimits, Embed, EmbedKind, Inline,
    InlineStyle, ListItem, Node, PermissionPrompt, PermissionPromptCode, PermissionPromptField, PermissionPromptKind,
    PermissionPromptOption, Question, QuestionFocus, QuestionOption, QuestionReviewAnswer, QuestionTab, StatusLine,
    TokenClass, ToolCall, escape_untrusted_display_text, is_background_notice_failure, is_background_notice_tool_call,
    is_deceptive_display_char, questions_waiting_label,
};
pub use reader::{
    AgentInputField, AgyCoveredRows, InterruptMarker, InterruptMarkerKind, MAX_PROMPT_SUGGESTION_BYTES, ModelInfo,
    extract_agent_input_field, extract_interrupt_marker, extract_model_info, permission::join_codex_option_rows,
    read_model_and_session_start,
};
pub use sent_pictures::{AddedCards, SentPictures};
pub use show::{
    QuietRow, SHOW_LINE_MAX_BYTES, SHOW_MAX_PR_NUMBER, SHOW_NUMBER_PART_MAX_CHARS, SHOW_PATH_MAX_BYTES,
    SHOW_SENTENCE_MAX_CHARS, SHOW_TITLE_MAX_CHARS, SHOW_TRY_ADDRESS_MAX_BYTES, ShowKind, ShowLine, ShowNumber,
    ShowPrRef, is_quiet_row_candidate, is_show_row_candidate, parse_show_line, parse_try_address, quiet_row_at,
    show_row_at,
};
pub use started_with::{StartedWith, sanitize_started_with, started_with_place};
pub use why::{
    OUTLINE_ROW_MAX_CHARS, WHY_ASK_MAX_BYTES, WHY_ASK_MAX_CHARS, WHY_MAX_ASKS, WHY_MAX_EARLIER, WHY_QUESTION_MAX_BYTES,
    WHY_QUESTION_MAX_CHARS, WHY_SHORT_ANSWER_MAX_CHARS, WHY_SUMMARY_MAX_TEXT_BYTES, WhyAsk, WhyMemory, WhyQuestion,
    WhyQuestionKind, WhySummary, WhyTail, derive_why_summary, sanitize_outline_row_text,
};
