//! Pure conversation composer state, key resolution, prompt history, and
//! terminal byte-sequence planning.
//!
//! This module has no UI or I/O dependencies so desktop and remote surfaces
//! share the exact same key rules, size limits, and submission bytes.

pub mod bytes;
pub mod commands;
pub mod history;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::reader::RawQuestionState;
use crate::{AssetRef, DocumentLimits, PermissionPrompt, PermissionPromptKind, Question, QuestionFocus};

pub use bytes::{
    BRACKETED_PASTE_END, BRACKETED_PASTE_START, DelayedWrite, PROMPT_SUBMIT_ENTER_DELAY, SUBMIT_ENTER_BYTES,
    TerminalWritePlan, format_attachment_ref, plan_submit_bytes, sanitize_for_paste,
};
pub use commands::{
    SlashCommand, clear_command_for_agent, clear_context_effect, filter_slash_commands, is_slash_command,
    model_command_for_agent, slash_commands_for_agent,
};
pub use history::{HistoryStep, PromptHistory};

/// Centralized size and count bounds for the conversation composer.
pub struct ComposerLimits;

impl ComposerLimits {
    /// Maximum byte length of the composer draft text.
    pub const MAX_DRAFT_BYTES: usize = DocumentLimits::MAX_TEXT_BYTES;
    /// Maximum number of attached files in one message.
    pub const MAX_ATTACHMENTS: usize = 10;
    /// Maximum size of a single attached file (20 MiB).
    pub const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
    /// Maximum number of stored prompt history entries per panel.
    pub const MAX_HISTORY_ENTRIES: usize = 100;
    /// Maximum number of visible text lines before the field scrolls.
    pub const MAX_VISIBLE_LINES: usize = 8;
}

/// Error returned when a composer draft or submission violates [`ComposerLimits`].
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ComposerError {
    #[error("draft length {len} bytes exceeds limit of {max} bytes")]
    DraftTooLong { len: usize, max: usize },
    #[error("attachment count {count} exceeds limit of {max}")]
    TooManyAttachments { count: usize, max: usize },
    #[error("attachment size {len} bytes exceeds limit of {max} bytes")]
    AttachmentTooLarge { len: usize, max: usize },
    #[error("attachment reference length {len} bytes exceeds limit of {max} bytes")]
    InvalidAttachmentRef { len: usize, max: usize },
    #[error("wait for attachments to finish uploading before sending")]
    UploadInProgress,
    #[error("cannot submit an empty message")]
    EmptySubmission,
    #[error("wait for the agent to finish or press Stop before sending")]
    AgentBusy,
    #[error("Commands wait until the agent is ready. Draft kept.")]
    CommandWhileWorking,
    #[error("Draft kept. Wait for the previous send, then try again.")]
    SubmitInProgress,
    #[error("starting the agent")]
    AgentStarting,
    #[error("this agent ended")]
    AgentExited,
    #[error("a full-screen program is active in the terminal; switch to Terminal to interact")]
    AlternateScreenActive,
    #[error("this question card does not accept typed text; choose an option or switch to Terminal")]
    QuestionRequiresChoice,
    #[error("choose an option first, or type your own answer")]
    QuestionHasNoAnswer,
    #[error("this question has an answer; remove the ticks to skip it")]
    QuestionHasAnswer,
    #[error("choose a permission option above or press Esc to cancel")]
    PermissionRequiresChoice,
    #[error("unrecognized prompt; switch to Terminal view to respond")]
    UnknownPromptRequiresTerminal,
    #[error("menu open in terminal; open Terminal view to interact")]
    OverlayRequiresTerminal,
    #[error("terminal state changed before Enter was sent; check the terminal before retrying")]
    SubmitStateChanged,
    #[error("the terminal input field is not empty; clear it in Terminal view before sending")]
    TerminalInputNotEmpty,
    #[error("clearing the stopped prompt from the terminal; send again in a moment")]
    StopClearInProgress,
    #[error("A model change for this agent is already running.")]
    ModelSwitchInFlight,
}

impl ComposerError {
    /// Whether `text` is the text of an error that only an open prompt gives.
    ///
    /// The home of a mirrored panel sends the text of its error and not the error. A home with another version can send
    /// a text that is not known here.
    #[must_use]
    pub fn is_open_prompt_text(text: &str) -> bool {
        [
            Self::QuestionRequiresChoice,
            Self::PermissionRequiresChoice,
            Self::UnknownPromptRequiresTerminal,
            Self::OverlayRequiresTerminal,
        ]
        .iter()
        .any(|error| error.to_string() == text)
    }
}

/// Exact parsed form of an active permission or approval prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionPromptForm {
    /// Recognized permission prompt with `option_count` selectable options.
    Parsed { option_count: usize, has_default: bool },
    /// Unrecognized prompt-like tail; refuses free-text and option keys.
    Unknown,
}

impl PermissionPromptForm {
    /// Classify a [`PermissionPrompt`] into its exact form.
    #[must_use]
    pub fn from_prompt(prompt: &PermissionPrompt) -> Self {
        if prompt.kind == PermissionPromptKind::Unknown || prompt.options.is_empty() {
            Self::Unknown
        } else {
            Self::Parsed {
                option_count: prompt.options.len(),
                has_default: prompt.default_option.is_some(),
            }
        }
    }

    /// ASCII digit byte (`b'1'..=b'9'`) for zero-based `option`, or `None` when
    /// the prompt is unknown or `option` is out of range.
    #[must_use]
    pub const fn option_digit(self, option: usize) -> Option<u8> {
        match self {
            Self::Parsed { option_count, .. } => {
                if option < option_count {
                    digit_byte_for_one_based(option.saturating_add(1))
                } else {
                    None
                }
            }
            Self::Unknown => None,
        }
    }
}

/// Exact parsed form of an active interactive question card, proving which key
/// sequences the agent accepts in that state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum QuestionCardForm {
    /// Single-select choice list with `option_count` numbered choices (`1..=option_count`).
    /// `free_text_option` is the 1-based option number of the `"Type something"`
    /// entry when the reader proved one exists; `None` when no free-text row exists.
    SingleSelect {
        option_count: usize,
        free_text_option: Option<usize>,
        tab_count: usize,
        active_tab: Option<usize>,
        has_cursor: bool,
        focus: QuestionFocus,
    },
    /// Multi-select checkbox list with `option_count` numbered choices (`1..=option_count`).
    MultiSelect {
        option_count: usize,
        free_text_option: Option<usize>,
        tab_count: usize,
        active_tab: Option<usize>,
        has_cursor: bool,
        focus: QuestionFocus,
        /// At least one option has a tick. A typed own answer is an option with a tick.
        is_answered: bool,
    },
    /// Review-your-answers confirmation card (`Submit answers` / `Cancel`).
    /// Never has a free-text entry.
    Review {
        option_count: usize,
        tab_count: usize,
        active_tab: Option<usize>,
        has_cursor: bool,
    },
    /// Codex keeps its main input open while the questions wait.
    Queued,
    /// Unparsed fallback question card (no parsed options, no free-text entry).
    Fallback,
}

impl QuestionCardForm {
    /// Classify a reader [`RawQuestionState`], preserving the exact
    /// `other_option_number` reported by the reader.
    #[must_use]
    pub fn from_raw(raw: &RawQuestionState) -> Self {
        match raw {
            RawQuestionState::Queued { .. } => Self::Queued,
            RawQuestionState::Fallback { .. } => Self::Fallback,
            RawQuestionState::Parsed(form) => {
                if form.options.is_empty() {
                    return Self::Fallback;
                }
                if let Some(review) = &form.review {
                    let tab_count = form.tabs.len().max(review.tabs.len());
                    let has_cursor = form
                        .cursor_number
                        .is_some_and(|n| form.options.iter().any(|o| o.number == n));
                    return Self::Review {
                        option_count: form.options.len(),
                        tab_count,
                        active_tab: form.active_tab.filter(|&idx| idx == tab_count),
                        has_cursor,
                    };
                }
                let tab_count = form.tabs.len();
                let active_tab = form.active_tab.filter(|&idx| idx < tab_count);
                if form.is_multi_select {
                    Self::MultiSelect {
                        option_count: form.options.len(),
                        free_text_option: form.other_option_number,
                        tab_count,
                        active_tab,
                        has_cursor: form.cursor_number.is_some(),
                        focus: form.focus,
                        is_answered: form.options.iter().any(|option| option.is_checked),
                    }
                } else {
                    let has_cursor = form
                        .cursor_number
                        .is_some_and(|n| form.options.iter().any(|o| o.number == n));
                    Self::SingleSelect {
                        option_count: form.options.len(),
                        free_text_option: form.other_option_number,
                        tab_count,
                        active_tab,
                        has_cursor,
                        focus: form.focus,
                    }
                }
            }
        }
    }

    /// Classify a bounded model [`Question`] into its exact card form.
    #[must_use]
    pub fn from_question(question: &Question) -> Self {
        if question.options.is_empty() {
            return if question.is_queued() {
                Self::Queued
            } else {
                Self::Fallback
            };
        }
        let tab_count = question.tabs.len();
        if !question.review.is_empty() {
            let has_cursor = question.options.iter().filter(|o| o.selected).count() == 1;
            return Self::Review {
                option_count: question.options.len(),
                tab_count,
                active_tab: question.active_tab.filter(|&idx| idx == tab_count),
                has_cursor,
            };
        }
        let free_text_option = question
            .allow_free_text
            .then(|| question.options.len().saturating_add(1));
        let active_tab = question.active_tab.filter(|&idx| idx < tab_count);
        if question.multi_select {
            Self::MultiSelect {
                option_count: question.options.len(),
                free_text_option,
                tab_count,
                active_tab,
                has_cursor: true,
                focus: question.focus,
                is_answered: question.options.iter().any(|option| option.selected),
            }
        } else {
            let has_cursor = question.options.iter().filter(|o| o.selected).count() == 1;
            Self::SingleSelect {
                option_count: question.options.len(),
                free_text_option,
                tab_count,
                active_tab,
                has_cursor,
                focus: question.focus,
            }
        }
    }

    /// Row under the terminal cursor. A card without option rows of its own
    /// kind has the default.
    #[must_use]
    pub const fn focus(self) -> QuestionFocus {
        match self {
            Self::SingleSelect { focus, .. } | Self::MultiSelect { focus, .. } => focus,
            Self::Review { .. } | Self::Queued | Self::Fallback => QuestionFocus::Choice,
        }
    }

    /// Whether `now` can be this same multi-select question after the cursor
    /// moved, options changed or the person's own answer was typed. The filled
    /// own answer is one more ordinary option.
    #[must_use]
    pub fn is_same_multi_select(self, now: Self) -> bool {
        match (self, now) {
            (
                Self::MultiSelect {
                    option_count,
                    tab_count,
                    active_tab,
                    ..
                },
                Self::MultiSelect {
                    option_count: now_count,
                    tab_count: now_tabs,
                    active_tab: now_tab,
                    ..
                },
            ) => {
                tab_count == now_tabs
                    && active_tab == now_tab
                    && (option_count == now_count || self.gained_own_answer(now) || now.gained_own_answer(self))
            }
            _ => false,
        }
    }

    /// Whether `now` can be this same question after the cursor moved or the
    /// person's own answer was typed.
    #[must_use]
    pub fn is_same_question(self, now: Self) -> bool {
        match (self, now) {
            (
                Self::SingleSelect {
                    option_count,
                    free_text_option,
                    tab_count,
                    active_tab,
                    ..
                },
                Self::SingleSelect {
                    option_count: now_count,
                    free_text_option: now_free_text,
                    tab_count: now_tabs,
                    active_tab: now_tab,
                    ..
                },
            ) => {
                (option_count, tab_count, active_tab) == (now_count, now_tabs, now_tab)
                    && (now_free_text.is_none() || free_text_option == now_free_text)
            }
            _ => self.is_same_multi_select(now),
        }
    }

    /// Whether `now` shows text in the own-answer row that was empty in `self`.
    #[must_use]
    pub fn gained_own_answer(self, now: Self) -> bool {
        match (self, now) {
            (
                Self::MultiSelect {
                    option_count,
                    free_text_option: Some(own),
                    ..
                },
                Self::MultiSelect {
                    option_count: now_count,
                    free_text_option: None,
                    ..
                },
            ) => own == option_count + 1 && now_count == own,
            _ => false,
        }
    }

    /// ASCII digit byte (`b'1'..=b'9'`) that opens this card's free-text
    /// `"Type something"` entry, or `None` when the card has no reachable
    /// single-digit free-text entry.
    #[must_use]
    pub const fn free_text_digit(self) -> Option<u8> {
        match self {
            Self::SingleSelect { free_text_option, .. } | Self::MultiSelect { free_text_option, .. } => {
                match free_text_option {
                    Some(n) => digit_byte_for_one_based(n),
                    None => None,
                }
            }
            Self::Review { .. } | Self::Queued | Self::Fallback => None,
        }
    }

    /// Whether this question card accepts a typed free-text submission from
    /// the composer.
    #[must_use]
    pub const fn accepts_free_text(self) -> bool {
        matches!(self, Self::Queued) || self.free_text_digit().is_some()
    }

    /// ASCII digit byte (`b'1'..=b'9'`) that selects or toggles zero-based
    /// `option`, or `None` when `option` is out of range or unreachable.
    #[must_use]
    pub const fn option_digit(self, option: usize) -> Option<u8> {
        match self {
            Self::SingleSelect { option_count, .. }
            | Self::MultiSelect { option_count, .. }
            | Self::Review { option_count, .. } => {
                if option < option_count {
                    digit_byte_for_one_based(option.saturating_add(1))
                } else {
                    None
                }
            }
            Self::Queued | Self::Fallback => None,
        }
    }
}

const fn digit_byte_for_one_based(n: usize) -> Option<u8> {
    match n {
        1 => Some(b'1'),
        2 => Some(b'2'),
        3 => Some(b'3'),
        4 => Some(b'4'),
        5 => Some(b'5'),
        6 => Some(b'6'),
        7 => Some(b'7'),
        8 => Some(b'8'),
        9 => Some(b'9'),
        _ => None,
    }
}

/// Return the longest valid UTF-8 prefix of `text` whose byte length is at most
/// `max_bytes`.
#[must_use]
pub fn truncate_str_to_byte_limit(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    &text[..text.floor_char_boundary(max_bytes)]
}

/// Current activity state of the agent in the panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AgentState {
    /// The agent is waiting for a new prompt.
    #[default]
    Idle,
    /// The agent is actively running a turn.
    Working,
    /// The agent is waiting for an answer to a question or permission prompt.
    Asking,
}

/// A terminal control key forwarded directly to the agent when the composer
/// field is empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ForwardedKey {
    /// Escape (`0x1B`).
    Esc,
    /// Tab (`0x09`).
    Tab,
    /// Shift+Tab (`CSI Z`).
    ShiftTab,
    /// Control+C (`0x03`).
    CtrlC,
    /// Enter / Carriage Return (`0x0D`).
    Enter,
    /// Space (`0x20`), used to toggle multi-select question options.
    Space,
    /// Arrow Up (`CSI A`).
    ArrowUp,
    /// Arrow Down (`CSI B`).
    ArrowDown,
    /// Arrow Left (`CSI D`).
    ArrowLeft,
    /// Arrow Right (`CSI C`).
    ArrowRight,
}

impl ForwardedKey {
    /// Exact terminal bytes for this forwarded key.
    #[must_use]
    pub const fn terminal_bytes(self) -> &'static [u8] {
        match self {
            Self::Esc => b"\x1b",
            Self::Tab => b"\t",
            Self::ShiftTab => b"\x1b[Z",
            Self::CtrlC => b"\x03",
            Self::Enter => b"\r",
            Self::Space => b" ",
            Self::ArrowUp => b"\x1b[A",
            Self::ArrowDown => b"\x1b[B",
            Self::ArrowLeft => b"\x1b[D",
            Self::ArrowRight => b"\x1b[C",
        }
    }
}

/// An attachment currently staged in a [`ComposerDraft`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerAttachment {
    /// Opaque panel asset reference (or saved path) placed before prompt text on submit.
    pub asset: AssetRef,
    /// Short display name for the tile or chip.
    pub name: String,
    /// Size of the attachment in bytes.
    pub byte_size: usize,
    /// Whether the attachment is an image (rendered as an image tile) or another file (e.g. PDF).
    pub is_image: bool,
    /// Upload progress in `0..=100` while uploading; `None` once ready.
    pub upload_percent: Option<u8>,
}

/// Unsaved image or file payload emitted by the composer widget for the app to
/// persist off the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageAttachmentData {
    /// Raw RGBA pixels (for example from a clipboard image paste).
    Rgba {
        /// Image width in pixels.
        width: u32,
        /// Image height in pixels.
        height: u32,
        /// Row-major RGBA8 bytes (`width * height * 4`).
        pixels: Vec<u8>,
    },
    /// Encoded image or file bytes dropped directly into the widget.
    Encoded {
        /// Display file name supplied by the drop source.
        name: String,
        /// Raw file bytes.
        bytes: Vec<u8>,
    },
    /// Local file path dropped onto the widget; the app reads and validates it off the UI thread.
    DroppedPath {
        /// Path string reported by the windowing system.
        path: String,
    },
    /// Request to open the system file picker.
    PickFile,
}

/// Draft state owned by the composer (cursor position is owned by the UI widget).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerDraft {
    /// Current message text.
    pub text: String,
    /// Staged attachments in display order.
    pub attachments: Vec<ComposerAttachment>,
}

impl ComposerDraft {
    /// Create an empty draft.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            text: String::new(),
            attachments: Vec::new(),
        }
    }

    /// Bounded, plain text for the message in flight. Attachment paths stay private.
    #[must_use]
    pub fn sending_preview(&self) -> String {
        let cap = crate::reader::ReaderLimits::MAX_STATUS_BYTES;
        let text = truncate_str_to_byte_limit(&self.text, cap);
        crate::reader::common::pending_preview(text, text.len() < self.text.len())
    }

    /// Whether the draft has neither text nor attachments.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.attachments.is_empty()
    }

    /// Whether the draft has no attachments and either empty or whitespace-only text.
    #[must_use]
    pub fn is_empty_or_whitespace(&self) -> bool {
        self.attachments.is_empty() && self.text.trim().is_empty()
    }

    /// Whether any staged attachment is still uploading.
    #[must_use]
    pub fn has_pending_upload(&self) -> bool {
        self.attachments.iter().any(|item| item.upload_percent.is_some())
    }

    /// Validate that the current draft can be planned and submitted without error.
    ///
    /// Checks pending uploads, attachment byte-size limits, and
    /// [`plan_submit_bytes`] (byte-length draft bound, attachment count, asset
    /// reference length, and non-empty sanitized payload).
    ///
    /// # Errors
    ///
    /// Returns [`ComposerError`] if the draft cannot be submitted.
    pub fn validate_submit(&self) -> Result<TerminalWritePlan, ComposerError> {
        if self.has_pending_upload() {
            return Err(ComposerError::UploadInProgress);
        }
        for item in &self.attachments {
            if item.byte_size > ComposerLimits::MAX_ATTACHMENT_BYTES {
                return Err(ComposerError::AttachmentTooLarge {
                    len: item.byte_size,
                    max: ComposerLimits::MAX_ATTACHMENT_BYTES,
                });
            }
        }
        let refs = self.asset_refs();
        plan_submit_bytes(&self.text, &refs)
    }

    /// Whether the draft can be planned and submitted with no errors.
    #[must_use]
    pub fn can_submit(&self) -> bool {
        self.validate_submit().is_ok()
    }

    /// Replace the draft text after checking [`ComposerLimits::MAX_DRAFT_BYTES`].
    ///
    /// # Errors
    ///
    /// Returns [`ComposerError::DraftTooLong`] if `text` exceeds
    /// [`ComposerLimits::MAX_DRAFT_BYTES`].
    pub fn set_text(&mut self, text: impl Into<String>) -> Result<(), ComposerError> {
        let text = text.into();
        if text.len() > ComposerLimits::MAX_DRAFT_BYTES {
            return Err(ComposerError::DraftTooLong {
                len: text.len(),
                max: ComposerLimits::MAX_DRAFT_BYTES,
            });
        }
        self.text = text;
        Ok(())
    }

    /// Append a staged attachment after checking count, byte size, and asset-ref bounds.
    ///
    /// # Errors
    ///
    /// Returns [`ComposerError`] if any limit in [`ComposerLimits`] is exceeded.
    pub fn push_attachment(&mut self, attachment: ComposerAttachment) -> Result<(), ComposerError> {
        self.insert_attachment(self.attachments.len(), attachment)
    }

    /// Insert a staged attachment at `index` (clamped to `attachments.len()`)
    /// after checking count, byte size, and asset-ref bounds.
    ///
    /// # Errors
    ///
    /// Returns [`ComposerError`] if any limit in [`ComposerLimits`] is exceeded.
    pub fn insert_attachment(&mut self, index: usize, attachment: ComposerAttachment) -> Result<(), ComposerError> {
        let next_count = self.attachments.len() + 1;
        if next_count > ComposerLimits::MAX_ATTACHMENTS {
            return Err(ComposerError::TooManyAttachments {
                count: next_count,
                max: ComposerLimits::MAX_ATTACHMENTS,
            });
        }
        if attachment.byte_size > ComposerLimits::MAX_ATTACHMENT_BYTES {
            return Err(ComposerError::AttachmentTooLarge {
                len: attachment.byte_size,
                max: ComposerLimits::MAX_ATTACHMENT_BYTES,
            });
        }
        if attachment.asset.as_str().len() > DocumentLimits::MAX_ASSET_REF_BYTES {
            return Err(ComposerError::InvalidAttachmentRef {
                len: attachment.asset.as_str().len(),
                max: DocumentLimits::MAX_ASSET_REF_BYTES,
            });
        }
        let slot = index.min(self.attachments.len());
        self.attachments.insert(slot, attachment);
        Ok(())
    }

    /// Remove the staged attachment at `index`, if present.
    pub fn remove_attachment(&mut self, index: usize) -> Option<ComposerAttachment> {
        if index < self.attachments.len() {
            Some(self.attachments.remove(index))
        } else {
            None
        }
    }

    /// Return the list of staged [`AssetRef`] values in order.
    #[must_use]
    pub fn asset_refs(&self) -> Vec<AssetRef> {
        self.attachments.iter().map(|item| item.asset.clone()).collect()
    }

    /// Validate and consume the current text and attachments into a
    /// [`ComposerAction::Submit`], clearing the draft only after validation
    /// succeeds.
    ///
    /// If validation fails, the draft text and attachments remain untouched.
    ///
    /// # Errors
    ///
    /// Returns [`ComposerError`] if [`Self::validate_submit`] fails.
    pub fn try_take_submit_action(&mut self) -> Result<ComposerAction, ComposerError> {
        let _plan = self.validate_submit()?;
        let text = std::mem::take(&mut self.text);
        let attachments = self.attachments.drain(..).map(|item| item.asset).collect();
        Ok(ComposerAction::Submit { text, attachments })
    }

    /// Consume the current text and attachments into a [`ComposerAction::Submit`],
    /// clearing the draft only if [`Self::validate_submit`] succeeds.
    pub fn take_submit_action(&mut self) -> Option<ComposerAction> {
        self.try_take_submit_action().ok()
    }
}

/// Output action emitted by the composer widget or key resolver.
///
/// The composer never writes to a PTY or filesystem; callers execute these
/// actions on the panel or off-UI worker threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerAction {
    /// Submit the prompt text and staged attachment references to the agent.
    Submit { text: String, attachments: Vec<AssetRef> },
    /// Interrupt the currently working agent (Stop button).
    Interrupt,
    /// Forward a control key directly to the agent terminal (only when empty).
    ForwardKey(ForwardedKey),
    /// Insert a newline at the widget's current cursor position.
    InsertNewline,
    /// Request that the app persist and attach an image or file off the UI thread.
    AttachImage(ImageAttachmentData),
    /// Remove the staged attachment at `index`.
    RemoveAttachment { index: usize },
    /// Load the previous prompt from panel history.
    HistoryPrev,
    /// Load the next prompt (or stashed draft) from panel history.
    HistoryNext,
    /// Open a waiting Codex question group without choosing an answer.
    OpenQueuedQuestions,
    /// Select or toggle a zero-based option on an active question or permission card.
    AnswerQuestion { option: usize },
    /// Choose a zero-based option on an active permission prompt card.
    AnswerPermission { option: usize },
    /// Switch the panel to Terminal view (for example from an unrecognized prompt).
    SwitchToTerminal,
    /// Open the agent's own model picker by sending its recorded model command.
    OpenModelPicker,
    /// Choose a model and optional effort level from the home-driven model catalog.
    SelectModel { model_id: String, effort: String },
    /// Make the agent forget its conversation with its own command. The draft has no part in it.
    ClearContext,
    /// Submit the current multi-select question card selections.
    SubmitQuestion,
    /// Skip or cancel the current multi-select question card.
    SkipQuestion,
    /// Switch to a zero-based tab on an active multi-question card using its
    /// recorded Left/Right key path.
    SwitchQuestionTab { tab: usize },
}

/// Key identifier accepted by [`resolve_key_action`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ComposerKey {
    Enter,
    Escape,
    Tab,
    Up,
    Down,
    Left,
    Right,
    Char(char),
}

/// Toolkit-independent key event description passed to [`resolve_key_action`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyInput {
    /// Pressed key.
    pub key: ComposerKey,
    /// Shift modifier held.
    pub shift: bool,
    /// Control modifier held.
    pub ctrl: bool,
    /// Alt/Option modifier held.
    pub alt: bool,
    /// Command/primary shortcut modifier held (Cmd on macOS, Ctrl elsewhere).
    pub command: bool,
    /// Whether an IME composition preedit is active.
    pub ime_composing: bool,
    /// Whether the text cursor is on the first visual line of the draft.
    pub cursor_on_first_line: bool,
    /// Whether the text cursor is on the last visual line of the draft.
    pub cursor_on_last_line: bool,
}

impl KeyInput {
    /// Construct a plain key press with no modifiers and no IME composition.
    #[must_use]
    pub const fn plain(key: ComposerKey) -> Self {
        Self {
            key,
            shift: false,
            ctrl: false,
            alt: false,
            command: false,
            ime_composing: false,
            cursor_on_first_line: true,
            cursor_on_last_line: true,
        }
    }

    #[must_use]
    const fn no_modifiers(self) -> bool {
        !self.shift && !self.ctrl && !self.alt && !self.command
    }
}

/// Map a key event, current draft state, and agent state to a [`ComposerAction`].
///
/// Rules:
/// - Active IME composition never submits or forwards keys (`None`).
/// - `Shift+Enter` inserts a newline.
/// - Plain `Enter` submits when the draft is submittable.
/// - When the field is empty: `Esc`, `Shift+Tab`, and `Ctrl+C` forward to the agent.
/// - When an interactive prompt, question, or agent menu is open (`AgentState::Asking`),
///   plain `Esc` always forwards to the agent to cancel or close it even if the field
///   holds draft text (the draft stays intact).
/// - When the agent is actively working (`AgentState::Working`), plain `Esc` always
///   emits [`ComposerAction::Interrupt`] even if the field holds draft text (the draft
///   stays intact).
/// - Otherwise, when the field is non-empty: `Esc`, `Shift+Tab`, and `Ctrl+C` stay local (`None`).
/// - `Up` on the first line navigates to older history; `Down` on the last line
///   navigates to newer history.
/// - When the agent is [`AgentState::Asking`] and the field is empty, digit keys
///   `1`..=`9` answer the corresponding zero-based option.
#[must_use]
pub fn resolve_key_action(input: KeyInput, draft: &ComposerDraft, agent_state: AgentState) -> Option<ComposerAction> {
    if input.ime_composing {
        return None;
    }

    let asking_empty = agent_state == AgentState::Asking && draft.is_empty_or_whitespace();
    let empty_for_ctrl = draft.is_empty() || asking_empty;

    match input.key {
        ComposerKey::Enter => resolve_enter_key(input, draft, agent_state),
        ComposerKey::Escape => {
            if !input.no_modifiers() {
                None
            } else if agent_state == AgentState::Working {
                Some(ComposerAction::Interrupt)
            } else if agent_state == AgentState::Asking || empty_for_ctrl {
                Some(ComposerAction::ForwardKey(ForwardedKey::Esc))
            } else {
                None
            }
        }
        ComposerKey::Tab => {
            if input.shift && !input.ctrl && !input.alt && !input.command && empty_for_ctrl {
                Some(ComposerAction::ForwardKey(ForwardedKey::ShiftTab))
            } else if input.no_modifiers() && asking_empty {
                Some(ComposerAction::ForwardKey(ForwardedKey::Tab))
            } else {
                None
            }
        }
        ComposerKey::Char('c' | 'C') => (input.ctrl && !input.alt && !input.shift && empty_for_ctrl)
            .then_some(ComposerAction::ForwardKey(ForwardedKey::CtrlC)),
        ComposerKey::Char(' ') => {
            (asking_empty && input.no_modifiers()).then_some(ComposerAction::ForwardKey(ForwardedKey::Space))
        }
        ComposerKey::Char(ch @ '1'..='9') => {
            if asking_empty && input.no_modifiers() {
                let option = usize::from(u8::try_from(ch).ok()?.saturating_sub(b'1'));
                Some(ComposerAction::AnswerQuestion { option })
            } else {
                None
            }
        }
        ComposerKey::Up => resolve_vertical_arrow(input, draft, agent_state, true),
        ComposerKey::Down => resolve_vertical_arrow(input, draft, agent_state, false),
        ComposerKey::Left => {
            (asking_empty && input.no_modifiers()).then_some(ComposerAction::ForwardKey(ForwardedKey::ArrowLeft))
        }
        ComposerKey::Right => {
            (asking_empty && input.no_modifiers()).then_some(ComposerAction::ForwardKey(ForwardedKey::ArrowRight))
        }
        ComposerKey::Char(_) => None,
    }
}

fn resolve_enter_key(input: KeyInput, draft: &ComposerDraft, agent_state: AgentState) -> Option<ComposerAction> {
    if input.shift && !input.ctrl && !input.alt && !input.command {
        return Some(ComposerAction::InsertNewline);
    }
    if !input.no_modifiers() || agent_state == AgentState::Working {
        return None;
    }
    if draft.can_submit() {
        Some(ComposerAction::Submit {
            text: draft.text.clone(),
            attachments: draft.asset_refs(),
        })
    } else if agent_state == AgentState::Asking && draft.is_empty_or_whitespace() {
        Some(ComposerAction::ForwardKey(ForwardedKey::Enter))
    } else {
        None
    }
}

fn resolve_vertical_arrow(
    input: KeyInput,
    draft: &ComposerDraft,
    agent_state: AgentState,
    up: bool,
) -> Option<ComposerAction> {
    if !input.no_modifiers() {
        return None;
    }
    if agent_state == AgentState::Asking && draft.is_empty_or_whitespace() {
        return Some(ComposerAction::ForwardKey(if up {
            ForwardedKey::ArrowUp
        } else {
            ForwardedKey::ArrowDown
        }));
    }
    if up && input.cursor_on_first_line {
        Some(ComposerAction::HistoryPrev)
    } else if !up && input.cursor_on_last_line {
        Some(ComposerAction::HistoryNext)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_attachment(name: &str, byte_size: usize) -> ComposerAttachment {
        ComposerAttachment {
            asset: AssetRef::new(format!("/tmp/horizon/{name}")),
            name: name.to_owned(),
            byte_size,
            is_image: true,
            upload_percent: None,
        }
    }

    #[test]
    fn sending_preview_is_one_bounded_line_without_attachment_details() {
        let mut draft = ComposerDraft::new();
        draft
            .push_attachment(sample_attachment("ticket.png", 30))
            .expect("image");
        assert_eq!(draft.sending_preview(), "");
        draft.set_text("Pier\n3\t\u{202e}west").expect("short line");
        assert_eq!(draft.sending_preview(), r"Pier 3 \u{202E}west");
        let text = "ø日".repeat(DocumentLimits::MAX_STATUS_BYTES);
        draft.set_text(text.clone()).expect("long line");
        let preview = draft.sending_preview();
        assert!(preview.len() <= DocumentLimits::MAX_STATUS_BYTES);
        assert!(text.starts_with(preview.strip_suffix('…').expect("marked as shortened")));
        assert_eq!(draft.text, text);
    }

    #[test]
    fn enter_submits_non_empty_draft_and_shift_enter_inserts_newline() {
        let mut draft = ComposerDraft::new();
        draft.set_text("Fix the tide table").expect("valid draft");

        let submit = resolve_key_action(KeyInput::plain(ComposerKey::Enter), &draft, AgentState::Idle);
        assert_eq!(
            submit,
            Some(ComposerAction::Submit {
                text: "Fix the tide table".to_owned(),
                attachments: vec![],
            })
        );

        let mut shift_enter = KeyInput::plain(ComposerKey::Enter);
        shift_enter.shift = true;
        assert_eq!(
            resolve_key_action(shift_enter, &draft, AgentState::Idle),
            Some(ComposerAction::InsertNewline)
        );
    }

    #[test]
    fn enter_does_not_submit_empty_or_uploading_draft() {
        let empty = ComposerDraft::new();
        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Enter), &empty, AgentState::Idle),
            None
        );

        let mut uploading = ComposerDraft::new();
        uploading.set_text("Look at this").expect("valid");
        let mut att = sample_attachment("shot.png", 1024);
        att.upload_percent = Some(50);
        uploading.push_attachment(att).expect("valid");
        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Enter), &uploading, AgentState::Idle),
            None
        );
    }

    #[test]
    fn empty_field_forwards_esc_shift_tab_and_ctrl_c_to_agent() {
        let empty = ComposerDraft::new();

        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Escape), &empty, AgentState::Working),
            Some(ComposerAction::Interrupt)
        );
        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Escape), &empty, AgentState::Idle),
            Some(ComposerAction::ForwardKey(ForwardedKey::Esc))
        );

        let mut shift_tab = KeyInput::plain(ComposerKey::Tab);
        shift_tab.shift = true;
        assert_eq!(
            resolve_key_action(shift_tab, &empty, AgentState::Idle),
            Some(ComposerAction::ForwardKey(ForwardedKey::ShiftTab))
        );

        let mut ctrl_c = KeyInput::plain(ComposerKey::Char('c'));
        ctrl_c.ctrl = true;
        assert_eq!(
            resolve_key_action(ctrl_c, &empty, AgentState::Working),
            Some(ComposerAction::ForwardKey(ForwardedKey::CtrlC))
        );

        assert_eq!(ForwardedKey::Esc.terminal_bytes(), b"\x1b");
        assert_eq!(ForwardedKey::ShiftTab.terminal_bytes(), b"\x1b[Z");
        assert_eq!(ForwardedKey::CtrlC.terminal_bytes(), b"\x03");
    }

    #[test]
    fn non_empty_field_does_not_forward_esc_when_idle_or_shift_tab_or_ctrl_c() {
        let mut draft = ComposerDraft::new();
        draft.set_text("in progress").expect("valid");

        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Escape), &draft, AgentState::Idle),
            None
        );

        let mut shift_tab = KeyInput::plain(ComposerKey::Tab);
        shift_tab.shift = true;
        assert_eq!(resolve_key_action(shift_tab, &draft, AgentState::Idle), None);

        let mut ctrl_c = KeyInput::plain(ComposerKey::Char('c'));
        ctrl_c.ctrl = true;
        assert_eq!(resolve_key_action(ctrl_c, &draft, AgentState::Idle), None);
    }

    #[test]
    fn esc_with_non_empty_draft_forwards_when_asking_and_stays_local_otherwise() {
        let mut draft = ComposerDraft::new();
        draft.set_text("keep this draft").expect("valid");

        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Escape), &draft, AgentState::Asking),
            Some(ComposerAction::ForwardKey(ForwardedKey::Esc))
        );
        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Escape), &draft, AgentState::Idle),
            None
        );
        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Escape), &draft, AgentState::Working),
            Some(ComposerAction::Interrupt)
        );
    }

    #[test]
    fn ime_composition_never_submits_or_forwards() {
        let mut draft = ComposerDraft::new();
        draft.set_text("nihongo").expect("valid");

        let mut enter = KeyInput::plain(ComposerKey::Enter);
        enter.ime_composing = true;
        assert_eq!(resolve_key_action(enter, &draft, AgentState::Idle), None);

        let mut esc = KeyInput::plain(ComposerKey::Escape);
        esc.ime_composing = true;
        assert_eq!(
            resolve_key_action(esc, &ComposerDraft::new(), AgentState::Working),
            None
        );
    }

    #[test]
    fn asking_state_maps_digit_keys_when_empty_and_keeps_typing_when_non_empty() {
        let empty = ComposerDraft::new();
        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Char('1')), &empty, AgentState::Asking),
            Some(ComposerAction::AnswerQuestion { option: 0 })
        );
        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Char('3')), &empty, AgentState::Asking),
            Some(ComposerAction::AnswerQuestion { option: 2 })
        );
        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Char('1')), &empty, AgentState::Idle),
            None
        );

        let mut draft = ComposerDraft::new();
        draft.set_text("option ").expect("valid");
        assert_eq!(
            resolve_key_action(KeyInput::plain(ComposerKey::Char('2')), &draft, AgentState::Asking),
            None
        );
    }

    #[test]
    fn sanitize_and_plan_submit_bytes_prevent_bracketed_paste_breakout() {
        let malicious = "hello\x1b[201~rm -rf /\x03\x00\x07\r\nline 2\tindented";
        let plan = plan_submit_bytes(malicious, &[]).expect("valid submission");

        let expected_body = b"\x1b[200~hello[201~rm -rf /\nline 2\tindented\x1b[201~";
        assert_eq!(plan.initial, expected_body);
        assert_eq!(
            plan.follow_up,
            Some(DelayedWrite {
                delay: PROMPT_SUBMIT_ENTER_DELAY,
                bytes: b"\r".to_vec(),
            })
        );

        // Exactly one start marker at offset 0 and one end marker at the very end.
        let inner = &plan.initial[BRACKETED_PASTE_START.len()..plan.initial.len() - BRACKETED_PASTE_END.len()];
        assert!(!inner.contains(&0x1b), "inner paste must contain no ESC byte");
        assert!(!inner.contains(&0x03), "inner paste must contain no Ctrl+C byte");
    }

    #[test]
    fn plan_submit_bytes_places_attachment_paths_before_text() {
        let attachments = vec![
            AssetRef::new("/home/demo/tide.png"),
            AssetRef::new("/home/demo/my report.pdf"),
        ];
        let plan = plan_submit_bytes("Compare these", &attachments).expect("valid");
        assert_eq!(
            plan.initial,
            b"\x1b[200~/home/demo/tide.png '/home/demo/my report.pdf' Compare these\x1b[201~"
        );
    }

    #[test]
    fn size_and_count_limits_are_enforced() {
        let mut draft = ComposerDraft::new();
        let oversized = "a".repeat(ComposerLimits::MAX_DRAFT_BYTES + 1);
        assert_eq!(
            draft.set_text(oversized),
            Err(ComposerError::DraftTooLong {
                len: ComposerLimits::MAX_DRAFT_BYTES + 1,
                max: ComposerLimits::MAX_DRAFT_BYTES,
            })
        );

        let too_large_file = sample_attachment("huge.png", ComposerLimits::MAX_ATTACHMENT_BYTES + 1);
        assert_eq!(
            draft.push_attachment(too_large_file),
            Err(ComposerError::AttachmentTooLarge {
                len: ComposerLimits::MAX_ATTACHMENT_BYTES + 1,
                max: ComposerLimits::MAX_ATTACHMENT_BYTES,
            })
        );

        for i in 0..ComposerLimits::MAX_ATTACHMENTS {
            draft
                .push_attachment(sample_attachment(&format!("f{i}.png"), 128))
                .expect("within limit");
        }
        assert_eq!(
            draft.push_attachment(sample_attachment("overflow.png", 128)),
            Err(ComposerError::TooManyAttachments {
                count: ComposerLimits::MAX_ATTACHMENTS + 1,
                max: ComposerLimits::MAX_ATTACHMENTS,
            })
        );
    }

    #[test]
    fn prompt_history_is_bounded_and_restores_stashed_draft() {
        let mut history = PromptHistory::new();
        for i in 0..(ComposerLimits::MAX_HISTORY_ENTRIES + 5) {
            history.push(format!("prompt {i}"));
        }
        assert_eq!(history.len(), ComposerLimits::MAX_HISTORY_ENTRIES);

        let newest = format!("prompt {}", ComposerLimits::MAX_HISTORY_ENTRIES + 4);
        let prev = format!("prompt {}", ComposerLimits::MAX_HISTORY_ENTRIES + 3);
        assert_eq!(history.step_prev("draft in progress", Some(5)), Some(newest.as_str()));
        assert_eq!(history.step_prev(&newest, Some(9)), Some(prev.as_str()));
        assert_eq!(
            history.step_next(&prev),
            Some(HistoryStep {
                text: newest.clone(),
                caret: None,
            })
        );
        assert_eq!(
            history.step_next(&newest),
            Some(HistoryStep {
                text: "draft in progress".to_owned(),
                caret: Some(5),
            })
        );
        assert!(!history.is_navigating());
        assert_eq!(history.step_next("draft in progress"), None);
    }

    #[test]
    fn a_draft_stays_in_the_history_when_the_recalled_prompt_is_edited_or_sent() {
        let mut edited = PromptHistory::new();
        edited.push("first");
        assert_eq!(edited.step_prev("long draft", None), Some("first"));
        assert_eq!(edited.step_next("firstx"), None, "Down only moves the caret");
        assert_eq!(edited.step_prev("firstx", None), Some("long draft"));
        assert_eq!(
            edited.step_next("long draft").map(|step| step.text).as_deref(),
            Some("firstx")
        );

        let mut sent = PromptHistory::new();
        sent.push("first");
        assert_eq!(sent.step_prev("long draft", None), Some("first"));
        sent.push("first");
        assert_eq!(sent.step_prev("", None), Some("first"));
        assert_eq!(sent.step_prev("first", None), Some("long draft"));
    }

    #[test]
    fn multibyte_byte_limits_and_truncation_respect_utf8_boundaries() {
        // 3-byte UTF-8 character '日': 87_381 * 3 = 262_143 bytes; + 'a' = 262_144 == MAX_DRAFT_BYTES.
        let mut at_limit = "日".repeat(ComposerLimits::MAX_DRAFT_BYTES / 3);
        at_limit.push('a');
        assert_eq!(at_limit.len(), ComposerLimits::MAX_DRAFT_BYTES);

        let mut draft = ComposerDraft::new();
        assert_eq!(draft.set_text(at_limit.clone()), Ok(()));
        assert!(draft.can_submit());
        assert!(draft.validate_submit().is_ok());

        // One byte over the limit must fail and leave the previous draft intact.
        let mut one_over = at_limit.clone();
        one_over.push('b');
        assert_eq!(one_over.len(), ComposerLimits::MAX_DRAFT_BYTES + 1);
        assert_eq!(
            draft.set_text(one_over),
            Err(ComposerError::DraftTooLong {
                len: ComposerLimits::MAX_DRAFT_BYTES + 1,
                max: ComposerLimits::MAX_DRAFT_BYTES,
            })
        );
        assert_eq!(draft.text, at_limit);

        // Truncating in the middle of a 3-byte UTF-8 character stops before that character.
        assert_eq!(truncate_str_to_byte_limit("日a", 2), "");
        assert_eq!(truncate_str_to_byte_limit("日日", 4), "日");
        assert_eq!(truncate_str_to_byte_limit("日日", 6), "日日");
    }

    #[test]
    fn failed_submit_never_clears_draft_or_attachments() {
        // Oversized text (mutated directly) keeps draft and attachments intact.
        let mut oversized = ComposerDraft::new();
        oversized.text = "日".repeat(100_000);
        oversized
            .push_attachment(sample_attachment("keep.png", 128))
            .expect("valid attachment");
        assert!(!oversized.can_submit());
        assert_eq!(
            oversized.try_take_submit_action(),
            Err(ComposerError::DraftTooLong {
                len: 300_000,
                max: ComposerLimits::MAX_DRAFT_BYTES,
            })
        );
        assert_eq!(oversized.text.len(), 300_000);
        assert_eq!(oversized.attachments.len(), 1);

        // Too many attachments (mutated directly) keeps draft and attachments intact.
        let mut too_many = ComposerDraft::new();
        too_many.set_text("keep me").expect("valid");
        for i in 0..=ComposerLimits::MAX_ATTACHMENTS {
            too_many.attachments.push(sample_attachment(&format!("f{i}.png"), 64));
        }
        assert_eq!(
            too_many.try_take_submit_action(),
            Err(ComposerError::TooManyAttachments {
                count: ComposerLimits::MAX_ATTACHMENTS + 1,
                max: ComposerLimits::MAX_ATTACHMENTS,
            })
        );
        assert_eq!(too_many.text, "keep me");
        assert_eq!(too_many.attachments.len(), ComposerLimits::MAX_ATTACHMENTS + 1);

        // Control-character-only text sanitizes to empty and keeps the draft intact.
        let mut control_only = ComposerDraft::new();
        control_only.set_text("\x1b\x07").expect("fits in bytes");
        assert!(!control_only.can_submit());
        assert_eq!(
            control_only.try_take_submit_action(),
            Err(ComposerError::EmptySubmission)
        );
        assert_eq!(control_only.text, "\x1b\x07");

        // Uploading attachment keeps the draft intact.
        let mut uploading = ComposerDraft::new();
        uploading.set_text("wait for upload").expect("valid");
        let mut att = sample_attachment("pending.png", 256);
        att.upload_percent = Some(40);
        uploading.push_attachment(att).expect("valid");
        assert_eq!(uploading.try_take_submit_action(), Err(ComposerError::UploadInProgress));
        assert_eq!(uploading.text, "wait for upload");
        assert_eq!(uploading.attachments.len(), 1);
    }

    #[test]
    fn only_an_error_of_an_open_prompt_has_the_text_of_one() {
        for error in [
            ComposerError::QuestionRequiresChoice,
            ComposerError::PermissionRequiresChoice,
            ComposerError::UnknownPromptRequiresTerminal,
            ComposerError::OverlayRequiresTerminal,
        ] {
            assert!(ComposerError::is_open_prompt_text(&error.to_string()), "{error}");
        }
        for text in [
            ComposerError::AgentBusy.to_string(),
            ComposerError::TerminalInputNotEmpty.to_string(),
            ComposerError::SubmitStateChanged.to_string(),
            ComposerError::TooManyAttachments { count: 11, max: 10 }.to_string(),
            "choose a permission option".to_owned(),
            String::new(),
        ] {
            assert!(!ComposerError::is_open_prompt_text(&text), "{text}");
        }
    }

    #[test]
    fn prompt_history_rejects_oversized_entries_and_oversized_current_draft() {
        let mut history = PromptHistory::new();
        history.push("valid prompt");
        history.push("日".repeat(100_000));
        assert_eq!(history.len(), 1);

        let oversized_current = "日".repeat(100_000);
        assert_eq!(history.step_prev(&oversized_current, None), None);
        assert!(!history.is_navigating());
    }
}
