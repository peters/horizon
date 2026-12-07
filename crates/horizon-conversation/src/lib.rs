#![forbid(unsafe_code)]

//! Typed conversation block model and delta helpers for Horizon agent panels.
//!
//! This crate has no UI, PTY, or I/O dependencies so both desktop rendering and
//! remote sync layers can share one data model.

pub mod diff;
pub mod highlight;
pub mod markdown;
pub mod model;

pub use diff::{BlockDelta, changed_blocks};
pub use model::{
    AgentKind, AssetRef, Block, BlockBody, BlockId, CodeToken, ConversationDocument, ConversationDocumentBuilder,
    DocumentError, DocumentLimits, Embed, EmbedKind, Inline, InlineStyle, ListItem, Node, Question, QuestionOption,
    StatusLine, TokenClass, ToolCall,
};
