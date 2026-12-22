//! Core conversation document, block, and agent-kind types.

pub mod limits;
pub mod node;
pub mod permission;

use serde::{Deserialize, Serialize};

use crate::reader::claude::history::CONVERSATION_CLEARED_LABEL;

pub use limits::{ConversationDocumentBuilder, DocumentError, DocumentLimits};
pub use node::{AssetRef, CodeToken, Embed, EmbedKind, Inline, InlineStyle, ListItem, Node, TokenClass};
pub use permission::{
    PermissionPrompt, PermissionPromptCode, PermissionPromptField, PermissionPromptKind, PermissionPromptOption,
    escape_untrusted_display_text, is_deceptive_display_char,
};

/// A parsed conversation view of an agent terminal session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationDocument {
    /// Whether the terminal content had recognizable conversation structure.
    pub has_conversation_form: bool,
    /// Ordered conversation blocks with stable line-based identities.
    pub blocks: Vec<Block>,
    /// Optional trailing status line shown outside the message blocks.
    pub status: Option<StatusLine>,
    /// One display-only preview per visible pending item, in terminal order.
    /// Equal entries are distinct. These are neither sent blocks nor editable input.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_previews: Vec<String>,
    /// Monotonic document revision incremented when the content changes.
    pub revision: u64,
    /// Files explicitly sent by the agent via sent-file markers in non-code,
    /// non-quote agent blocks of this conversation (bounded by
    /// [`DocumentLimits::MAX_EMBEDS_PER_DOCUMENT`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_sent_files: Vec<AssetRef>,
    /// Optional trailing permission or approval prompt waiting for a decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_prompt: Option<PermissionPrompt>,
}

impl ConversationDocument {
    /// Whether a block of this document is the divider of a `/clear` session boundary.
    #[must_use]
    pub fn has_clear_divider(&self) -> bool {
        self.blocks.iter().any(Block::is_clear_divider)
    }

    /// Construct a document without pending items or a local permission prompt.
    #[must_use]
    pub const fn from_parts(
        has_conversation_form: bool,
        blocks: Vec<Block>,
        status: Option<StatusLine>,
        revision: u64,
        agent_sent_files: Vec<AssetRef>,
    ) -> Self {
        Self::from_stream_parts(
            has_conversation_form,
            blocks,
            status,
            revision,
            agent_sent_files,
            Vec::new(),
        )
    }

    /// Construct a document from the display fields allowed on the stream.
    ///
    /// Sync wire reassembly and away-side delta application use this function
    /// instead of a struct literal so that adding a field to
    /// [`ConversationDocument`] causes a single obvious compile error at each
    /// wire boundary, forcing an explicit decision on:
    /// 1. whether `ConversationFull` and `ConversationDelta` must carry the field,
    /// 2. how wire validation bounds and sanitizes it, and
    /// 3. whether the away side may only display it or act on it.
    #[must_use]
    pub const fn from_stream_parts(
        has_conversation_form: bool,
        blocks: Vec<Block>,
        status: Option<StatusLine>,
        revision: u64,
        agent_sent_files: Vec<AssetRef>,
        queued_previews: Vec<String>,
    ) -> Self {
        Self {
            queued_previews,
            has_conversation_form,
            blocks,
            status,
            revision,
            agent_sent_files,
            permission_prompt: None,
        }
    }

    /// Validate that the document obeys every bound in [`DocumentLimits`].
    ///
    /// # Errors
    ///
    /// Returns a [`DocumentError`] describing the first limit or invariant
    /// violation found.
    pub fn validate(&self) -> Result<(), DocumentError> {
        limits::validate_document(self)
    }

    /// Return `true` when any block in the document contains at least one [`Embed`] node.
    #[must_use]
    pub fn has_embeds(&self) -> bool {
        self.blocks.iter().any(|block| match &block.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => nodes_contain_embed(nodes, 0),
            BlockBody::ToolRun(_) | BlockBody::Question(_) | BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => {
                false
            }
        })
    }
}

fn nodes_contain_embed(nodes: &[Node], depth: usize) -> bool {
    if depth > DocumentLimits::MAX_NESTING_DEPTH {
        return false;
    }
    for node in nodes {
        match node {
            Node::Embed(_) => return true,
            Node::Quote(children) if nodes_contain_embed(children, depth + 1) => return true,
            Node::List { items, .. } if items.iter().any(|item| nodes_contain_embed(&item.nodes, depth + 1)) => {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Stable identifier of a block: the absolute line number in the terminal log
/// where the block starts.
///
/// The identifier remains stable as long as lines above the block do not
/// change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BlockId(pub u64);

impl BlockId {
    /// Construct a block identifier from an absolute terminal log line number.
    #[must_use]
    pub const fn new(line: u64) -> Self {
        Self(line)
    }

    /// Return the absolute terminal log line number where this block starts.
    #[must_use]
    pub const fn line(self) -> u64 {
        self.0
    }
}

impl From<u64> for BlockId {
    fn from(line: u64) -> Self {
        Self(line)
    }
}

/// One top-level item in a [`ConversationDocument`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// Stable line-based identifier of the block.
    pub id: BlockId,
    /// Structured content of the block.
    pub body: BlockBody,
}

impl Block {
    /// Whether this block is the divider of a `/clear` session boundary.
    ///
    /// Only a divider with the clear label starts a new session. An agent can write the
    /// same words, and an older sync peer can send the label as an ordinary paragraph.
    #[must_use]
    pub fn is_clear_divider(&self) -> bool {
        matches!(&self.body, BlockBody::Divider(label) if label == CONVERSATION_CLEARED_LABEL)
    }
}

/// Structured content of a [`Block`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockBody {
    /// A message written by the person.
    Person(Vec<Node>),
    /// A message written by the agent.
    Agent(Vec<Node>),
    /// One or more tool invocations grouped into a single run.
    ToolRun(Vec<ToolCall>),
    /// An interactive question presented by the agent.
    Question(Question),
    /// A quiet session boundary divider (for example `"Conversation cleared"` or `"Conversation compacted"`).
    Divider(String),
    /// Codex shows only the count of its waiting questions and not their text (CONV-127).
    ///
    /// Only the reader makes this block, after it proves the notice of the program. A divider
    /// with the same words proves nothing, because an agent can write them.
    QuestionsWaiting(u8),
}

impl BlockBody {
    /// Whether this block reads as a quiet divider.
    #[must_use]
    pub fn is_divider(&self) -> bool {
        matches!(self, Self::Divider(_) | Self::QuestionsWaiting(_))
    }
}

/// The words of a [`BlockBody::QuestionsWaiting`] block, which reads as a divider.
#[must_use]
pub fn questions_waiting_label(count: u8) -> String {
    let unit = if count == 1 { "question" } else { "questions" };
    format!("{count} {unit} waiting. Use Shift+Left in Terminal.")
}

/// Canonical [`ToolCall::name`] used for background command or task completion
/// notices emitted by agent programs.
pub const BACKGROUND_NOTICE_TOOL_NAME: &str = "Background";

/// A shell command the person ran directly from the prompt of the agent program.
pub(crate) const PERSON_SHELL_TOOL_NAME: &str = "Shell (you)";

/// One tool invocation inside a [`BlockBody::ToolRun`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Tool name, for example `Read` or `Bash`.
    pub name: String,
    /// Primary argument or target summary for the call.
    pub argument: String,
    /// Short preview lines from the tool output.
    pub preview: Vec<String>,
}

/// Return `true` when `call` represents a program-authored background command
/// or task completion notice.
#[must_use]
pub fn is_background_notice_tool_call(call: &ToolCall) -> bool {
    call.name == BACKGROUND_NOTICE_TOOL_NAME && !call.argument.is_empty() && !call.preview.is_empty()
}

/// Return `true` when a background notice [`ToolCall`] reports a failure
/// outcome (for example `failed with exit code 1`, `was stopped`, `killed`,
/// or a non-zero `exited with code N`).
#[must_use]
pub fn is_background_notice_failure(call: &ToolCall) -> bool {
    let Some(result) = call.preview.first() else {
        return false;
    };
    let lower = result.trim().to_ascii_lowercase();
    if lower.starts_with("failed") || lower.starts_with("killed") || lower.starts_with("was stopped") {
        return true;
    }
    if let Some(code) = lower
        .strip_prefix("exited with code ")
        .or_else(|| lower.strip_prefix("exited (exit code "))
    {
        let digits: String = code.chars().take_while(char::is_ascii_digit).collect();
        return !digits.is_empty() && digits != "0";
    }
    false
}

/// Interactive question payload presented by an agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    /// Short heading or title of the question.
    pub title: String,
    /// Optional explanatory prompt text shown below the title.
    pub prompt: Option<String>,
    /// Selectable answer choices offered to the person.
    pub options: Vec<QuestionOption>,
    /// Whether the person can select more than one option.
    pub multi_select: bool,
    /// Optional multi-question tab headers shown above the card.
    #[serde(default)]
    pub tabs: Vec<QuestionTab>,
    /// Zero-based active tab index when proved by terminal styling (`0..tabs.len()`
    /// for a question tab, or `tabs.len()` for the `Submit` review tab).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab: Option<usize>,
    /// Optional confirmed question/answer pairs shown on a review card.
    #[serde(default)]
    pub review: Vec<QuestionReviewAnswer>,
    /// Whether the question allows a free-text custom answer.
    #[serde(default)]
    pub allow_free_text: bool,
    /// Rows from the agent's cursor down to the row that sends a multi-select
    /// answer (`Submit` or `Next`). `Some(0)` means that Enter sends it now.
    /// `None` when the form has no such row or the place is not proved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submit_steps: Option<usize>,
}

impl Question {
    /// Index of the option that Enter or Space acts on. A single-select form
    /// marks it. The marks of a multi-select form are the checked options, so
    /// the place of the cursor comes from [`Question::submit_steps`].
    #[must_use]
    pub fn cursor_option(&self) -> Option<usize> {
        let Some(steps) = self.submit_steps else {
            return self.options.iter().position(|option| option.selected);
        };
        let submit_row = self.options.len() + usize::from(self.allow_free_text);
        submit_row.checked_sub(steps).filter(|row| *row < self.options.len())
    }
}

/// One tab header inside a multi-question [`Question`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionTab {
    /// Short tab heading.
    pub title: String,
    /// Whether this tab already has an answer.
    pub answered: bool,
}

/// One confirmed question/answer pair inside a review [`Question`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionReviewAnswer {
    /// Prompt text that was answered.
    pub question: String,
    /// Chosen answer text.
    pub answer: String,
}

/// One selectable choice inside a [`Question`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    /// Primary label of the choice.
    pub label: String,
    /// Optional detail text explaining the choice.
    pub description: Option<String>,
    /// Whether this choice is currently highlighted or selected.
    pub selected: bool,
}

/// Single-line transient status indicator shown for an active session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusLine {
    /// Plain status text.
    pub text: String,
}

impl StatusLine {
    /// Whether this status line is a completed-turn summary (for example
    /// `"Cooked for 10s · done 8:56 PM"`,
    /// `"Cooked for 14m 0s · done 6:49 AM · 1 shell still running"`, or
    /// `"Worked for 42s"`) rather than an actively running turn.
    ///
    /// Claude Code and Codex leave a muted completion summary above the prompt
    /// box after finishing a turn, optionally noting background shells; the
    /// agent is idle and accepts a new message in that state.
    #[must_use]
    pub fn is_completed_summary(&self) -> bool {
        crate::reader::live_status::is_completed_summary_text(&self.text)
    }

    /// Whether this status line indicates the agent is actively working.
    #[must_use]
    pub fn is_active_work(&self) -> bool {
        !self.is_completed_summary()
    }
}

/// Supported agent session formats recognized by conversation readers.
///
/// Kept local to `horizon-conversation` so this crate does not depend on
/// `horizon-core`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AgentKind {
    Claude,
    Codex,
    OpenCode,
    Agy,
    KiloCode,
    Pi,
    Grok,
}
