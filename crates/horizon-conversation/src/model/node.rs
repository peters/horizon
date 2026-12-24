//! Rich block nodes, inline spans, code tokens, and opaque embeds.

use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Range};

use serde::{Deserialize, Serialize};

/// A structured block-level node inside a person or agent turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Node {
    /// A paragraph of styled inline spans.
    Paragraph(Vec<Inline>),
    /// A section heading with Markdown level `1..=6`.
    Heading { level: u8, text: Vec<Inline> },
    /// An ordered or unordered list of items.
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    /// A block quote containing nested nodes.
    Quote(Vec<Node>),
    /// A fenced or indented code block with optional syntax tokens.
    Code {
        language: Option<String>,
        text: String,
        tokens: Vec<CodeToken>,
    },
    /// A table with header cells and body rows.
    Table {
        head: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
    },
    /// An embedded non-text artifact with an opaque asset reference.
    Embed(Embed),
}

/// One item inside a [`Node::List`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListItem {
    /// Task-list completion state (`Some(true)` checked, `Some(false)` unchecked,
    /// `None` for a regular list item).
    pub task: Option<bool>,
    /// Nested block nodes belonging to this list item.
    pub nodes: Vec<Node>,
}

/// A styled inline text span with an optional hyperlink target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inline {
    /// Plain text content of the span.
    pub text: String,
    /// Bit flags controlling emphasis and inline code presentation.
    pub style: InlineStyle,
    /// Optional link destination associated with the span.
    pub link: Option<String>,
}

/// Bit-flag style mask for [`Inline`] spans.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InlineStyle(u8);

impl InlineStyle {
    /// No inline styling applied.
    pub const NONE: Self = Self(0);
    /// Strong / bold text.
    pub const BOLD: Self = Self(1 << 0);
    /// Emphasized / italic text.
    pub const ITALIC: Self = Self(1 << 1);
    /// Inline monospace code span.
    pub const CODE: Self = Self(1 << 2);
    /// Strikethrough text.
    pub const STRIKETHROUGH: Self = Self(1 << 3);

    /// First span of a proved agent report. It paints nothing, and
    /// [`Self::from_bits_truncate`] does not accept it from another device.
    pub(crate) const AGENT_REPORT: Self = Self(1 << 7);

    const ALL_MASK: u8 = Self::BOLD.0 | Self::ITALIC.0 | Self::CODE.0 | Self::STRIKETHROUGH.0;

    /// Construct a style mask from raw bits, ignoring unknown bits.
    #[must_use]
    pub const fn from_bits_truncate(bits: u8) -> Self {
        Self(bits & Self::ALL_MASK)
    }

    /// Return the underlying bit mask.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Return `true` when no style flags are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Return `true` when every flag in `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Return the bitwise union of `self` and `other`.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Return `true` if [`Self::BOLD`] is set.
    #[must_use]
    pub const fn is_bold(self) -> bool {
        self.contains(Self::BOLD)
    }

    /// Return `true` if [`Self::ITALIC`] is set.
    #[must_use]
    pub const fn is_italic(self) -> bool {
        self.contains(Self::ITALIC)
    }

    /// Return `true` if [`Self::CODE`] is set.
    #[must_use]
    pub const fn is_code(self) -> bool {
        self.contains(Self::CODE)
    }

    /// Return `true` if [`Self::STRIKETHROUGH`] is set.
    #[must_use]
    pub const fn is_strikethrough(self) -> bool {
        self.contains(Self::STRIKETHROUGH)
    }
}

impl BitOr for InlineStyle {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

impl BitOrAssign for InlineStyle {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for InlineStyle {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for InlineStyle {
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

/// A highlighted byte range inside a [`Node::Code`] block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeToken {
    /// Byte offset range inside `Node::Code::text`.
    pub range: Range<u32>,
    /// Semantic token classification for syntax or diff highlighting.
    pub class: TokenClass,
}

/// Semantic class of a [`CodeToken`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TokenClass {
    Keyword,
    String,
    Number,
    Type,
    Function,
    Comment,
    Punctuation,
    Added,
    Removed,
    Hunk,
}

/// An embedded non-text artifact inside a conversation turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Embed {
    /// Kind of embedded content.
    pub kind: EmbedKind,
    /// Opaque asset identifier resolved by the host; never a fetched URL.
    pub asset: AssetRef,
    /// Intrinsic width in pixels when known, or `0`.
    pub width: u32,
    /// Intrinsic height in pixels when known, or `0`.
    pub height: u32,
    /// Plain fallback text shown when a surface does not render `kind`.
    pub fallback: String,
}

/// Classification of an [`Embed`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmbedKind {
    /// A raster or vector image asset.
    Image,
    /// An unknown or future embed kind preserved by name so surfaces can render
    /// [`Embed::fallback`].
    Other(String),
}

/// Opaque identifier for an embedded asset.
///
/// Surfaces treat this value strictly as an opaque lookup key and never fetch
/// it as a URL on their own.
///
/// A reference can be a [guess](Self::is_guess). The mark is not part of the identity: two
/// references with the same identifier are equal, and the mark is not serialized.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AssetRef {
    id: String,
    #[serde(skip)]
    guess: bool,
}

impl PartialEq for AssetRef {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for AssetRef {}

impl std::hash::Hash for AssetRef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl AssetRef {
    /// Wrap an opaque asset identifier string.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            guess: false,
        }
    }

    /// Mark the reference as a guess from the text of a tool call.
    #[must_use]
    pub fn into_guess(self) -> Self {
        Self { guess: true, ..self }
    }

    /// Whether the reference is only a guess: a path in the text of a tool call, which can name a
    /// file on another computer or no file at all. A surface shows it only when the file is found.
    #[must_use]
    pub fn is_guess(&self) -> bool {
        self.guess
    }

    /// Borrow the underlying opaque identifier.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.id
    }

    /// Consume the wrapper and return the underlying string.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.id
    }
}

impl From<String> for AssetRef {
    fn from(id: String) -> Self {
        Self::new(id)
    }
}

impl From<&str> for AssetRef {
    fn from(id: &str) -> Self {
        Self::new(id)
    }
}
