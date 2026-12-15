//! Bounded `CommonMark`/GFM parser from Markdown text into conversation [`Node`]s.

mod root;

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use root::RootNodes;

use crate::embeds;
use crate::highlight;
use crate::model::{DocumentLimits, Inline, InlineStyle, ListItem, Node};

/// Parse Markdown into bounded conversation [`Node`]s.
///
/// Uses `CommonMark` plus GFM tables, strikethrough, and task lists. Every limit
/// in [`DocumentLimits`] is enforced by cutting (never failing or panicking),
/// and nesting deeper than [`DocumentLimits::MAX_NESTING_DEPTH`] is flattened.
///
/// Trust boundary rules enforced here:
/// - Raw HTML becomes plain text.
/// - Links keep their target only when the scheme is `https://`; other links
///   keep their text as plain text.
/// - Images become [`Node::Embed`] only when their target has the `asset:`
///   scheme; any other image becomes plain text of its alt text and target.
/// - Code blocks receive syntax/diff tokens via [`crate::highlight::tokens`].
#[must_use]
pub fn to_nodes(markdown: &str, _limits: &DocumentLimits) -> Vec<Node> {
    parse(markdown, None)
}

/// Only generated reply lists carry numbers from a rendered terminal.
pub(crate) fn reply_nodes(markdown: &str, remaining: usize) -> Vec<Node> {
    parse(markdown, Some(remaining))
}

fn parse(markdown: &str, reply_space: Option<usize>) -> Vec<Node> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(markdown, options);
    let mut builder = MarkdownBuilder::new(reply_space);
    for (event, range) in parser.into_offset_iter() {
        if reply_space.is_some() && matches!(event, Event::Start(Tag::Item)) {
            builder.continue_reply_list(&markdown[range]);
        }
        builder.handle_event(event);
    }
    builder.finish()
}

enum Container {
    Root(RootNodes),
    Quote(Vec<Node>),
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    ListItem {
        task: Option<bool>,
        nodes: Vec<Node>,
        loose_inlines: InlineBuffer,
    },
}

enum NestAction {
    Pushed,
    Flattened,
}

enum ActiveLeaf {
    Paragraph(InlineBuffer),
    Heading { level: u8, inlines: InlineBuffer },
    Code { language: Option<String>, text: String },
    HtmlBlock(String),
    Table(TableBuilder),
}

struct TableBuilder {
    head: Vec<Vec<Inline>>,
    rows: Vec<Vec<Vec<Inline>>>,
    in_head: bool,
    current_row: Vec<Vec<Inline>>,
    current_cell: Option<InlineBuffer>,
    skip_row: bool,
    skip_cell: bool,
}

impl TableBuilder {
    fn new() -> Self {
        Self {
            head: Vec::new(),
            rows: Vec::new(),
            in_head: false,
            current_row: Vec::new(),
            current_cell: None,
            skip_row: false,
            skip_cell: false,
        }
    }

    fn start_head(&mut self) {
        self.in_head = true;
        self.skip_row = false;
        self.current_row.clear();
    }

    fn end_head(&mut self) {
        self.head = std::mem::take(&mut self.current_row);
        self.in_head = false;
    }

    fn start_row(&mut self) {
        self.current_row.clear();
        self.skip_row = self.rows.len() >= DocumentLimits::MAX_TABLE_ROWS;
    }

    fn end_row(&mut self) {
        if !self.skip_row && self.rows.len() < DocumentLimits::MAX_TABLE_ROWS {
            self.rows.push(std::mem::take(&mut self.current_row));
        } else {
            self.current_row.clear();
        }
        self.skip_row = false;
    }

    fn start_cell(&mut self) {
        let col_count = self.current_row.len();
        if self.skip_row || col_count >= DocumentLimits::MAX_TABLE_COLUMNS {
            self.skip_cell = true;
            self.current_cell = None;
        } else {
            self.skip_cell = false;
            self.current_cell = Some(InlineBuffer::new());
        }
    }

    fn end_cell(&mut self) {
        if let Some(cell) = self.current_cell.take()
            && !self.skip_cell
            && self.current_row.len() < DocumentLimits::MAX_TABLE_COLUMNS
        {
            self.current_row.push(cell.into_vec());
        }
        self.skip_cell = false;
    }

    fn into_node(self) -> Node {
        Node::Table {
            head: self.head,
            rows: self.rows,
        }
    }
}

struct ImageCapture {
    dest_url: String,
    alt: String,
}

#[derive(Default)]
struct InlineBuffer {
    spans: Vec<Inline>,
    total_bytes: usize,
}

impl InlineBuffer {
    fn new() -> Self {
        Self::default()
    }

    fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    fn push(&mut self, text: &str, style: InlineStyle, link: Option<&str>) {
        if text.is_empty() || self.total_bytes >= DocumentLimits::MAX_TEXT_BYTES {
            return;
        }
        let remaining = DocumentLimits::MAX_TEXT_BYTES.saturating_sub(self.total_bytes);
        let slice = truncate_utf8(text, remaining);
        if slice.is_empty() {
            return;
        }

        if let Some(last) = self.spans.last_mut()
            && last.style == style
            && last.link.as_deref() == link
        {
            last.text.push_str(slice);
            self.total_bytes += slice.len();
            return;
        }

        if self.spans.len() >= DocumentLimits::MAX_INLINES_PER_SPAN {
            return;
        }
        self.total_bytes += slice.len();
        self.spans.push(Inline {
            text: slice.to_owned(),
            style,
            link: link.map(str::to_owned),
        });
    }

    fn into_vec(self) -> Vec<Inline> {
        self.spans
    }

    fn take_vec(&mut self) -> Vec<Inline> {
        self.total_bytes = 0;
        std::mem::take(&mut self.spans)
    }
}

struct MarkdownBuilder {
    containers: Vec<Container>,
    nest_actions: Vec<NestAction>,
    nesting_depth: usize,
    leaf: Option<ActiveLeaf>,
    bold_depth: usize,
    italic_depth: usize,
    strike_depth: usize,
    links: Vec<Option<String>>,
    images: Vec<ImageCapture>,
    embed_count: usize,
}

impl MarkdownBuilder {
    fn new(reply_space: Option<usize>) -> Self {
        Self {
            containers: vec![Container::Root(RootNodes::new(reply_space))],
            nest_actions: Vec::new(),
            nesting_depth: 0,
            leaf: None,
            bold_depth: 0,
            italic_depth: 0,
            strike_depth: 0,
            links: Vec::new(),
            images: Vec::new(),
            embed_count: 0,
        }
    }

    fn finish(mut self) -> Vec<Node> {
        self.flush_leaf();
        while self.containers.len() > 1 {
            if let Some(container) = self.containers.pop() {
                self.close_container(container);
            }
        }
        match self.containers.pop() {
            Some(Container::Root(root)) => root.finish(),
            _ => Vec::new(),
        }
    }

    fn current_style(&self) -> InlineStyle {
        let mut style = InlineStyle::NONE;
        if self.bold_depth > 0 {
            style |= InlineStyle::BOLD;
        }
        if self.italic_depth > 0 {
            style |= InlineStyle::ITALIC;
        }
        if self.strike_depth > 0 {
            style |= InlineStyle::STRIKETHROUGH;
        }
        style
    }

    fn current_link(&self) -> Option<&str> {
        self.links.iter().rev().find_map(Option::as_deref)
    }

    fn handle_event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.handle_start(tag),
            Event::End(tag_end) => self.handle_end(tag_end),
            Event::Text(text) => self.handle_text(&text),
            Event::Code(code) => self.handle_inline_code(&code),
            Event::Html(html) | Event::InlineHtml(html) => self.handle_html(&html),
            Event::SoftBreak => self.handle_inline_text(" ", self.current_style()),
            Event::HardBreak => self.handle_inline_text("\n", self.current_style()),
            Event::TaskListMarker(checked) => self.set_task_marker(checked),
            Event::Rule | Event::FootnoteReference(_) | Event::InlineMath(_) | Event::DisplayMath(_) => {}
        }
    }

    fn handle_start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                self.flush_loose_item_inlines();
                self.leaf = Some(ActiveLeaf::Paragraph(InlineBuffer::new()));
            }
            Tag::Heading { level, .. } => {
                self.flush_loose_item_inlines();
                self.leaf = Some(ActiveLeaf::Heading {
                    level: heading_level_to_u8(level),
                    inlines: InlineBuffer::new(),
                });
            }
            Tag::BlockQuote(_) => self.start_quote(),
            Tag::List(start) => self.start_list(start),
            Tag::Item => self.start_list_item(),
            Tag::CodeBlock(kind) => {
                self.flush_loose_item_inlines();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => parse_code_language(&info),
                    CodeBlockKind::Indented => None,
                };
                self.leaf = Some(ActiveLeaf::Code {
                    language,
                    text: String::new(),
                });
            }
            Tag::HtmlBlock => {
                self.flush_loose_item_inlines();
                self.leaf = Some(ActiveLeaf::HtmlBlock(String::new()));
            }
            Tag::Table(_) => {
                self.flush_loose_item_inlines();
                self.leaf = Some(ActiveLeaf::Table(TableBuilder::new()));
            }
            Tag::TableHead => {
                if let Some(ActiveLeaf::Table(table)) = self.leaf.as_mut() {
                    table.start_head();
                }
            }
            Tag::TableRow => {
                if let Some(ActiveLeaf::Table(table)) = self.leaf.as_mut() {
                    table.start_row();
                }
            }
            Tag::TableCell => {
                if let Some(ActiveLeaf::Table(table)) = self.leaf.as_mut() {
                    table.start_cell();
                }
            }
            Tag::Emphasis => self.italic_depth += 1,
            Tag::Strong => self.bold_depth += 1,
            Tag::Strikethrough => self.strike_depth += 1,
            Tag::Link { dest_url, .. } => {
                let allowed = allowed_https_link(&dest_url).map(str::to_owned);
                self.links.push(allowed);
            }
            Tag::Image { dest_url, .. } => {
                self.images.push(ImageCapture {
                    dest_url: dest_url.into_string(),
                    alt: String::new(),
                });
            }
            _ => {}
        }
    }

    fn handle_end(&mut self, tag_end: TagEnd) {
        match tag_end {
            TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::HtmlBlock | TagEnd::Table => {
                self.flush_leaf();
            }
            TagEnd::BlockQuote(_) | TagEnd::List(_) => {
                self.nesting_depth = self.nesting_depth.saturating_sub(1);
                if matches!(self.nest_actions.pop(), Some(NestAction::Pushed))
                    && let Some(container) = self.containers.pop()
                {
                    self.close_container(container);
                }
            }
            TagEnd::Item => {
                self.flush_leaf();
                if matches!(self.nest_actions.pop(), Some(NestAction::Pushed)) {
                    if let Some(container) = self.containers.pop() {
                        self.close_container(container);
                    }
                } else {
                    self.flush_loose_item_inlines();
                }
            }
            TagEnd::TableHead => {
                if let Some(ActiveLeaf::Table(table)) = self.leaf.as_mut() {
                    table.end_head();
                }
            }
            TagEnd::TableRow => {
                if let Some(ActiveLeaf::Table(table)) = self.leaf.as_mut() {
                    table.end_row();
                }
            }
            TagEnd::TableCell => {
                if let Some(ActiveLeaf::Table(table)) = self.leaf.as_mut() {
                    table.end_cell();
                }
            }
            TagEnd::Emphasis => self.italic_depth = self.italic_depth.saturating_sub(1),
            TagEnd::Strong => self.bold_depth = self.bold_depth.saturating_sub(1),
            TagEnd::Strikethrough => self.strike_depth = self.strike_depth.saturating_sub(1),
            TagEnd::Link => {
                self.links.pop();
            }
            TagEnd::Image => {
                if let Some(capture) = self.images.pop() {
                    self.finish_image(&capture);
                }
            }
            _ => {}
        }
    }

    fn handle_text(&mut self, text: &str) {
        if let Some(image) = self.images.last_mut() {
            append_capped(&mut image.alt, text, DocumentLimits::MAX_TEXT_BYTES);
            return;
        }
        match self.leaf.as_mut() {
            Some(ActiveLeaf::Code { text: buf, .. } | ActiveLeaf::HtmlBlock(buf)) => {
                append_capped(buf, text, DocumentLimits::MAX_TEXT_BYTES);
            }
            _ => self.handle_inline_text(text, self.current_style()),
        }
    }

    fn handle_inline_code(&mut self, code: &str) {
        if let Some(image) = self.images.last_mut() {
            append_capped(&mut image.alt, code, DocumentLimits::MAX_TEXT_BYTES);
            return;
        }
        let style = self.current_style() | InlineStyle::CODE;
        self.handle_inline_text(code, style);
    }

    fn handle_html(&mut self, html: &str) {
        if let Some(image) = self.images.last_mut() {
            append_capped(&mut image.alt, html, DocumentLimits::MAX_TEXT_BYTES);
            return;
        }
        if let Some(ActiveLeaf::HtmlBlock(buf)) = self.leaf.as_mut() {
            append_capped(buf, html, DocumentLimits::MAX_TEXT_BYTES);
            return;
        }
        self.handle_inline_text(html, self.current_style());
    }

    fn handle_inline_text(&mut self, text: &str, style: InlineStyle) {
        let link = self.current_link().map(str::to_owned);
        match self.leaf.as_mut() {
            Some(ActiveLeaf::Paragraph(buf) | ActiveLeaf::Heading { inlines: buf, .. }) => {
                buf.push(text, style, link.as_deref());
            }
            Some(ActiveLeaf::Table(table)) => {
                if let Some(cell) = table.current_cell.as_mut() {
                    cell.push(text, style, link.as_deref());
                }
            }
            Some(ActiveLeaf::Code { .. } | ActiveLeaf::HtmlBlock(_)) => {}
            None => {
                if let Some(Container::ListItem { loose_inlines, .. }) = self.containers.last_mut() {
                    loose_inlines.push(text, style, link.as_deref());
                } else {
                    let mut buf = InlineBuffer::new();
                    buf.push(text, style, link.as_deref());
                    self.leaf = Some(ActiveLeaf::Paragraph(buf));
                }
            }
        }
    }

    fn start_quote(&mut self) {
        self.flush_loose_item_inlines();
        self.nesting_depth += 1;
        if self.nesting_depth <= DocumentLimits::MAX_NESTING_DEPTH {
            self.containers.push(Container::Quote(Vec::new()));
            self.nest_actions.push(NestAction::Pushed);
        } else {
            self.nest_actions.push(NestAction::Flattened);
        }
    }

    fn start_list(&mut self, start: Option<u64>) {
        self.flush_loose_item_inlines();
        self.nesting_depth += 1;
        if self.nesting_depth <= DocumentLimits::MAX_NESTING_DEPTH {
            let (ordered, start_num) = match start {
                Some(n) => (true, n),
                None => (false, 1),
            };
            self.containers.push(Container::List {
                ordered,
                start: start_num,
                items: Vec::new(),
            });
            self.nest_actions.push(NestAction::Pushed);
        } else {
            self.nest_actions.push(NestAction::Flattened);
        }
    }

    // CommonMark can join lists across blank paragraphs, including in quotes.
    // Close only a list the parser has already identified, before its next item.
    fn continue_reply_list(&mut self, source: &str) {
        let Some(Container::List { ordered, start, items }) = self.containers.last() else {
            return;
        };
        if items.is_empty() {
            return;
        }
        let full = items.len() >= DocumentLimits::MAX_NODES_PER_CONTAINER;
        let next = if *ordered {
            let digits = source.bytes().take_while(u8::is_ascii_digit).count();
            let Ok(number) = source[..digits].parse::<u64>() else {
                return;
            };
            if !full && number == start.saturating_add(items.len() as u64) {
                return;
            }
            Some(number)
        } else if full {
            None
        } else {
            return;
        };
        self.handle_end(TagEnd::List(*ordered));
        self.start_list(next);
    }

    fn start_list_item(&mut self) {
        if matches!(self.containers.last(), Some(Container::List { .. })) {
            self.containers.push(Container::ListItem {
                task: None,
                nodes: Vec::new(),
                loose_inlines: InlineBuffer::new(),
            });
            self.nest_actions.push(NestAction::Pushed);
        } else {
            self.nest_actions.push(NestAction::Flattened);
        }
    }

    fn finish_image(&mut self, capture: &ImageCapture) {
        if self.embed_count < DocumentLimits::MAX_EMBEDS_PER_BLOCK
            && let Some(embed) = embeds::embed_from_markdown_image(&capture.dest_url, &capture.alt)
        {
            let can_emit_block = matches!(self.leaf, Some(ActiveLeaf::Paragraph(_)) | None);
            if can_emit_block {
                if let Some(ActiveLeaf::Paragraph(buf)) = self.leaf.as_mut()
                    && !buf.is_empty()
                {
                    let spans = buf.take_vec();
                    self.push_node(Node::Paragraph(spans));
                } else {
                    self.flush_loose_item_inlines();
                }
                self.embed_count += 1;
                self.push_node(Node::Embed(embed));
                return;
            }
        }

        let plain = format_non_embed_image(&capture.alt, &capture.dest_url);
        if !plain.is_empty() {
            self.handle_inline_text(&plain, self.current_style());
        }
    }

    fn set_task_marker(&mut self, checked: bool) {
        if let Some(Container::ListItem { task, .. }) = self.containers.last_mut() {
            *task = Some(checked);
        }
    }

    fn flush_loose_item_inlines(&mut self) {
        if let Some(Container::ListItem {
            nodes, loose_inlines, ..
        }) = self.containers.last_mut()
            && !loose_inlines.is_empty()
            && nodes.len() < DocumentLimits::MAX_NODES_PER_CONTAINER
        {
            nodes.push(Node::Paragraph(loose_inlines.take_vec()));
        }
    }

    fn flush_leaf(&mut self) {
        let Some(leaf) = self.leaf.take() else {
            return;
        };
        match leaf {
            ActiveLeaf::Paragraph(buf) => {
                if !buf.is_empty() {
                    self.push_node(Node::Paragraph(buf.into_vec()));
                }
            }
            ActiveLeaf::Heading { level, inlines } => {
                self.push_node(Node::Heading {
                    level,
                    text: inlines.into_vec(),
                });
            }
            ActiveLeaf::Code { language, mut text } => {
                if text.ends_with('\n') {
                    text.pop();
                }
                let mut tokens = highlight::tokens(language.as_deref(), &text);
                if tokens.len() > DocumentLimits::MAX_CODE_TOKENS {
                    tokens.truncate(DocumentLimits::MAX_CODE_TOKENS);
                }
                self.push_node(Node::Code { language, text, tokens });
            }
            ActiveLeaf::HtmlBlock(mut text) => {
                while text.ends_with('\n') || text.ends_with('\r') {
                    text.pop();
                }
                if !text.is_empty() {
                    let mut buf = InlineBuffer::new();
                    buf.push(&text, InlineStyle::NONE, None);
                    self.push_node(Node::Paragraph(buf.into_vec()));
                }
            }
            ActiveLeaf::Table(table) => {
                self.push_node(table.into_node());
            }
        }
    }

    fn close_container(&mut self, container: Container) {
        match container {
            Container::Root(_) => {}
            Container::Quote(nodes) => {
                self.push_node(Node::Quote(nodes));
            }
            Container::List { ordered, start, items } => {
                self.push_node(Node::List { ordered, start, items });
            }
            Container::ListItem {
                task,
                mut nodes,
                mut loose_inlines,
            } => {
                if !loose_inlines.is_empty() && nodes.len() < DocumentLimits::MAX_NODES_PER_CONTAINER {
                    nodes.push(Node::Paragraph(loose_inlines.take_vec()));
                }
                if let Some(Container::List { items, .. }) = self.containers.last_mut()
                    && items.len() < DocumentLimits::MAX_NODES_PER_CONTAINER
                {
                    items.push(ListItem { task, nodes });
                }
            }
        }
    }

    fn push_node(&mut self, node: Node) {
        match self.containers.last_mut() {
            Some(Container::Root(root)) => root.push(node),
            Some(Container::Quote(nodes) | Container::ListItem { nodes, .. }) => {
                if nodes.len() < DocumentLimits::MAX_NODES_PER_CONTAINER {
                    nodes.push(node);
                }
            }
            Some(Container::List { items, .. }) => {
                if let Some(last_item) = items.last_mut() {
                    if last_item.nodes.len() < DocumentLimits::MAX_NODES_PER_CONTAINER {
                        last_item.nodes.push(node);
                    }
                } else if items.len() < DocumentLimits::MAX_NODES_PER_CONTAINER {
                    items.push(ListItem {
                        task: None,
                        nodes: vec![node],
                    });
                }
            }
            None => {}
        }
    }
}

fn heading_level_to_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn parse_code_language(info: &str) -> Option<String> {
    let token = info.split_whitespace().next()?;
    let trimmed = truncate_utf8(token, DocumentLimits::MAX_ASSET_REF_BYTES);
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

pub(crate) fn allowed_https_link(dest: &str) -> Option<&str> {
    let trimmed = dest.trim();
    crate::links::is_allowed_link_target(trimmed).then_some(trimmed)
}

fn format_non_embed_image(alt: &str, dest_url: &str) -> String {
    match (alt.is_empty(), dest_url.is_empty()) {
        (true, true) => String::new(),
        (false, true) => alt.to_owned(),
        (true, false) => dest_url.to_owned(),
        (false, false) => format!("{alt} ({dest_url})"),
    }
}

fn append_capped(buf: &mut String, text: &str, max_bytes: usize) {
    if buf.len() >= max_bytes || text.is_empty() {
        return;
    }
    let remaining = max_bytes.saturating_sub(buf.len());
    buf.push_str(truncate_utf8(text, remaining));
}

pub(crate) fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    &text[..text.floor_char_boundary(max_bytes)]
}
