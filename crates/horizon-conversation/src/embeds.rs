//! Pure embed discovery, extension classification, and syntax validation.
//!
//! This module does no filesystem or network I/O. It defines the single
//! extension-to-[`EmbedKind`] table, pure syntactic validation for embed paths,
//! and structured discovery helpers for attached file markers, tool calls/results,
//! and Markdown images.

mod variables;

use std::collections::HashSet;
use std::ops::Range;

use crate::model::{AgentKind, AssetRef, DocumentLimits, Embed, EmbedKind, ToolCall};
use crate::reader::agent_common::uploads::rejoin_split_upload_paths;
use crate::reader::layout::{CODE_MARK, QUOTE_BAR};
use crate::reader::{RawDocument, RawParagraph};
use variables::{ShellVariables, split_assignment};

/// Supported raster image file extensions (ASCII lowercase, without leading dot).
///
/// This is the single extension table shared by embed discovery, validation,
/// and rendering. Every other extension (including `svg`) maps to
/// [`EmbedKind::Other`].
pub const SUPPORTED_IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// Classify `path` into an [`EmbedKind`] using [`SUPPORTED_IMAGE_EXTENSIONS`].
///
/// Extensions are compared ASCII case-insensitively on the final path component.
/// `svg` and all non-listed extensions become [`EmbedKind::Other`].
#[must_use]
pub fn embed_kind_for_path(path: &str) -> EmbedKind {
    let name = embed_file_name(path);
    if let Some(ext) = file_extension(name) {
        if is_supported_image_extension(ext) {
            return EmbedKind::Image;
        }
        let lower: String = ext
            .chars()
            .take(32)
            .filter(char::is_ascii_alphanumeric)
            .map(|ch| ch.to_ascii_lowercase())
            .collect();
        if !lower.is_empty() {
            return EmbedKind::Other(lower);
        }
    }
    EmbedKind::Other("unknown".to_owned())
}

/// Return `true` when `ext` (without leading dot) is in [`SUPPORTED_IMAGE_EXTENSIONS`].
#[must_use]
pub fn is_supported_image_extension(ext: &str) -> bool {
    SUPPORTED_IMAGE_EXTENSIONS
        .iter()
        .any(|supported| ext.eq_ignore_ascii_case(supported))
}

/// Extract the final path component for display, falling back to `asset` when empty.
#[must_use]
pub fn embed_file_name(asset: &str) -> &str {
    let trimmed = asset.trim_end_matches(['/', '\\']);
    let leaf = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    if leaf.is_empty() { asset } else { leaf }
}

/// Return `true` when `ch` is a control, bidi, line-separator, or invisible
/// formatting character forbidden in asset references and embed display text.
#[must_use]
pub fn is_forbidden_asset_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// Return `true` when `raw` looks like a URL with a scheme (for example
/// `http://`, `https://`, `file://`, `data:`) or a network/UNC path (`//` or `\\`).
#[must_use]
pub fn is_network_or_url_ref(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.starts_with("//") || trimmed.starts_with("\\\\") {
        return true;
    }
    if let Some((scheme, _rest)) = trimmed.split_once(':')
        && scheme.len() >= 2
        && scheme.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return true;
    }
    false
}

/// Pure syntactic validation for a local embed path (no I/O).
///
/// Rejects empty strings, values longer than [`DocumentLimits::MAX_ASSET_REF_BYTES`],
/// control or bidi characters, URL schemes, and UNC/network paths.
#[must_use]
pub fn is_valid_embed_path_syntax(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > DocumentLimits::MAX_ASSET_REF_BYTES {
        return false;
    }
    if raw.chars().any(is_forbidden_asset_char) {
        return false;
    }
    !is_network_or_url_ref(raw)
}

/// Convert a Markdown image destination and alt text into an [`Embed`], when allowed.
///
/// Rules:
/// - `asset:<id>` (emitted by [`crate::markdown::write::embed`]) produces an
///   [`EmbedKind::Image`] with opaque asset ref `<id>` when `<id>` has no control
///   characters.
/// - Any URL scheme (`https://`, `http://`, `file://`, `data:`, etc.) or network
///   path (`//...`) is refused (`None`) so the parser renders it as plain text.
/// - A local file path with valid syntax and a file extension produces an [`Embed`]
///   whose kind comes from [`embed_kind_for_path`].
#[must_use]
pub fn embed_from_markdown_image(dest_url: &str, alt: &str) -> Option<Embed> {
    if let Some(rest) = dest_url.strip_prefix("asset:") {
        if rest.is_empty() || rest.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return None;
        }
        let bounded = truncate_utf8(rest, DocumentLimits::MAX_ASSET_REF_BYTES);
        if bounded.is_empty() {
            return None;
        }
        let fallback = truncate_utf8(alt, DocumentLimits::MAX_TEXT_BYTES).to_owned();
        return Some(Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new(bounded),
            width: 0,
            height: 0,
            fallback,
        });
    }

    let trimmed = dest_url.trim();
    if !is_valid_embed_path_syntax(trimmed) {
        return None;
    }
    file_extension(embed_file_name(trimmed))?;

    let kind = embed_kind_for_path(trimmed);
    let fallback = if alt.is_empty() {
        truncate_utf8(embed_file_name(trimmed), DocumentLimits::MAX_TEXT_BYTES).to_owned()
    } else {
        truncate_utf8(alt, DocumentLimits::MAX_TEXT_BYTES).to_owned()
    };
    Some(Embed {
        kind,
        asset: AssetRef::new(trimmed),
        width: 0,
        height: 0,
        fallback,
    })
}

/// Discover embeds from structured attachment markers in a person message for `agent`.
///
/// Only explicit attachment markers are recognized (never free prose):
/// - Leading attachment paths placed before the message by the composer
///   (absolute paths, `~/...`, or single-quoted paths with a file extension)
/// - `@path/to/file.ext` mentions (used across Claude, Codex, `OpenCode`, Agy, Kilo Code, Pi, Grok)
/// - `[file: path]` / `[Attached: path]` markers
///
/// The returned list is deduplicated and bounded by `max_embeds.min(DocumentLimits::MAX_EMBEDS_PER_BLOCK)`.
#[must_use]
pub fn find_embeds_in_attached_markers(_agent: AgentKind, person_text: &str, max_embeds: usize) -> Vec<Embed> {
    let limit = max_embeds.min(DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    if limit == 0 || person_text.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    // 1. Leading composer-formatted attachment paths before the prompt text.
    let mut rest = person_text.trim_start();
    while out.len() < limit && !rest.is_empty() {
        let Some((token, after)) = take_leading_attachment_token(rest) else {
            break;
        };
        push_embed_if_valid(&mut out, &mut seen, token, false, limit);
        rest = after.trim_start();
    }

    // 2. Explicit `@path/to/file.ext` and `[file: ...]` / `[Attached: ...]` markers.
    for line in person_text.lines() {
        if out.len() >= limit {
            break;
        }
        let trimmed = line.trim();
        for word in trimmed.split_whitespace() {
            if out.len() >= limit {
                break;
            }
            if let Some(after_at) = word.strip_prefix('@') {
                let candidate = trim_token_punctuation(after_at);
                if looks_like_attached_path(candidate) {
                    push_embed_if_valid(&mut out, &mut seen, candidate, false, limit);
                }
            }
        }

        for prefix in ["[file:", "[File:", "[attached:", "[Attached:"] {
            let mut search = trimmed;
            while out.len() < limit {
                let Some((_, after_prefix)) = search.split_once(prefix) else {
                    break;
                };
                let Some((inside, rest)) = after_prefix.split_once(']') else {
                    break;
                };
                let candidate = strip_matching_quotes(inside.trim());
                if file_extension(embed_file_name(candidate)).is_some() {
                    push_embed_if_valid(&mut out, &mut seen, candidate, false, limit);
                }
                search = rest;
            }
        }
    }

    out
}

/// Discover image embeds from a structured [`ToolCall`] (its `argument` and `preview` lines).
///
/// Only paths whose extension maps to [`EmbedKind::Image`] in [`embed_kind_for_path`]
/// are emitted. Free prose without structured tool-call context is never scanned here.
/// A picture card must name one file that the home can find:
/// - A token with a glob character (`*`, `?`, `[`, `]`, `{`, `}`) is a pattern, not a file.
/// - A relative path after `cd <dir>` (or `pushd <dir>`) in the command names a file in
///   `<dir>`, so the embed carries `<dir>/<path>`. After a `cd` to a folder that the text
///   does not name (for example `cd "$OUT"` or `cd -`), relative paths make no embed.
///   `popd` and the end of a subshell (`( ... )` or `$( ... )`) go back to the folder from
///   before; a `popd` without a matching `pushd` leaves an unknown folder.
/// - In a result line, a bare file name (for example a line of `ls`) makes an embed only
///   after a known output prefix such as `Wrote `; other tokens need a folder part.
///
/// The returned list is deduplicated and bounded by `max_embeds.min(DocumentLimits::MAX_EMBEDS_PER_BLOCK)`.
#[must_use]
pub fn find_embeds_in_tool_call(call: &ToolCall, max_embeds: usize) -> Vec<Embed> {
    let limit = max_embeds.min(DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    if limit == 0 {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    let argument = rejoin_split_upload_paths(&call.argument);
    let dir = scan_tool_argument(
        argument.as_deref().unwrap_or(&call.argument),
        &mut out,
        &mut seen,
        limit,
    );
    let preview = rejoin_split_upload_paths(&call.preview.join("\n"));
    let lines: Vec<&str> = match &preview {
        Some(text) => text.split('\n').collect(),
        None => call.preview.iter().map(String::as_str).collect(),
    };
    for line in lines {
        if out.len() >= limit {
            break;
        }
        scan_tool_preview_line(line, &dir, &mut out, &mut seen, limit);
    }

    out
}

/// Characters of a shell variable or a command substitution that the text does not resolve.
const UNRESOLVED_CHARS: [char; 2] = ['$', '`'];

/// Characters that make a shell token a pattern instead of one file name.
const GLOB_CHARS: [char; 6] = ['*', '?', '[', ']', '{', '}'];

/// The folder that a relative path in a tool call names a file in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum ToolDir {
    /// No `cd` came before: a relative path stays relative to the panel folder.
    #[default]
    Panel,
    /// A `cd` to this literal folder came before.
    Changed(String),
    /// A `cd` to a folder that the text does not name literally came before.
    Unknown,
}

impl ToolDir {
    /// The folder after `cd <target>`; `None` is a `cd` without an argument (the home folder).
    fn change(self, target: Option<&str>) -> Self {
        let Some(raw) = target else {
            return Self::Changed("~".to_owned());
        };
        let target = raw.trim_end_matches([';', '&', '|', ')']);
        let unknown = target.is_empty()
            || target.starts_with('-')
            || target.contains(['$', '`', '\\'])
            || target.contains(GLOB_CHARS)
            || (target.starts_with('~') && target != "~" && !target.starts_with("~/"))
            || target.split('/').any(|part| part == "..");
        if unknown {
            return Self::Unknown;
        }
        let target = if target == "/" {
            target
        } else {
            target.trim_end_matches('/')
        };
        if target.starts_with('/') || target.starts_with('~') {
            return Self::Changed(target.to_owned());
        }
        match self {
            Self::Panel => Self::Changed(target.to_owned()),
            Self::Changed(dir) => Self::Changed(join_tool_path(&dir, target)),
            Self::Unknown => Self::Unknown,
        }
    }

    /// The asset text for `candidate` in this folder, or `None` when the folder is not known.
    fn locate(&self, candidate: &str) -> Option<String> {
        if candidate.starts_with('/') || candidate.starts_with("~/") {
            return Some(candidate.to_owned());
        }
        match self {
            Self::Panel => Some(candidate.to_owned()),
            Self::Changed(dir) => Some(join_tool_path(dir, candidate)),
            Self::Unknown => None,
        }
    }
}

fn join_tool_path(dir: &str, path: &str) -> String {
    let path = path.trim_start_matches("./");
    if dir.ends_with('/') {
        format!("{dir}{path}")
    } else {
        format!("{dir}/{path}")
    }
}

/// Scan the command of a tool call and return the folder that it leaves for its result lines.
fn scan_tool_argument(text: &str, out: &mut Vec<Embed>, seen: &mut HashSet<String>, limit: usize) -> ToolDir {
    let mut dirs = ToolDirStack::default();
    let mut pending: Option<FolderCommand> = None;
    let mut rest = text.trim();
    while out.len() < limit && !rest.is_empty() {
        let single_quoted = rest.starts_with('\'');
        let (raw_token, next) = take_shell_like_token(rest);
        rest = next.trim_start();
        let (body, closes) = dirs.enter_token(raw_token);
        if let Some(command) = pending.take() {
            let target = strip_matching_quotes(body);
            let target = (!matches!(target, "" | "&&" | "||" | ";" | "|")).then_some(target);
            // A target that does not expand keeps its `$`, which `ToolDir::change` does not accept.
            let expanded = target.map(|target| dirs.variables.expand(target).unwrap_or_else(|| target.to_owned()));
            dirs.change(command, expanded.as_deref());
        } else if !body.is_empty() {
            let command = body.trim_end_matches([';', ')']);
            match FolderCommand::parse(command) {
                Some(FolderCommand::Popd) => dirs.popd(),
                Some(folder_command) if command.len() == body.len() => pending = Some(folder_command),
                Some(folder_command) => dirs.change(folder_command, None),
                None => {
                    let candidate = trim_token_punctuation(strip_matching_quotes(body));
                    if !single_quoted && let Some(candidate) = dirs.variables.expand(candidate) {
                        push_tool_picture(out, seen, &dirs.current, &candidate, limit);
                    } else {
                        push_tool_picture(out, seen, &dirs.current, candidate, limit);
                    }
                }
            }
        }
        dirs.leave_subshells(closes);
    }
    if let Some(command) = pending {
        dirs.change(command, None);
    }
    dirs.current
}

/// A shell command that changes the folder of the commands after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FolderCommand {
    Cd,
    Pushd,
    Popd,
}

impl FolderCommand {
    fn parse(command: &str) -> Option<Self> {
        match command {
            "cd" => Some(Self::Cd),
            "pushd" => Some(Self::Pushd),
            "popd" => Some(Self::Popd),
            _ => None,
        }
    }
}

/// The folder and the variables of a command, with those that `popd` and the end of a subshell
/// go back to.
#[derive(Debug, Default)]
struct ToolDirStack<'a> {
    current: ToolDir,
    pushed: Vec<ToolDir>,
    variables: ShellVariables<'a>,
    subshells: Vec<(ToolDir, usize, ShellVariables<'a>)>,
}

impl<'a> ToolDirStack<'a> {
    /// Keep the variable of a `NAME=value` token and open the subshells of the token. The value
    /// of `NAME=$(command)` is not in the text, but its subshell starts and ends like any other.
    /// An assignment names no picture; the token that uses the variable does.
    fn enter_token(&mut self, raw_token: &'a str) -> (&'a str, usize) {
        let (body, closes) = self.enter_subshells(raw_token);
        if let Some((name, value)) = split_assignment(body) {
            self.variables.assign(name, value);
            let command = value.strip_prefix('"').unwrap_or(value);
            if command.starts_with("$(") {
                return self.enter_subshells(command);
            }
            return ("", closes);
        }
        (body, closes)
    }

    /// Open one subshell for each leading `(` (also after `$`) and return the rest of the
    /// token with the number of subshells that its trailing `)` close.
    fn enter_subshells(&mut self, raw_token: &'a str) -> (&'a str, usize) {
        let body = raw_token
            .strip_prefix('$')
            .filter(|token| token.starts_with('('))
            .unwrap_or(raw_token);
        let inner = body.trim_start_matches('(');
        for _ in inner.len()..body.len() {
            self.subshells
                .push((self.current.clone(), self.pushed.len(), self.variables.clone()));
        }
        let closing = inner.trim_end_matches([';', '&', '|', '"']);
        let closes = closing.len() - closing.trim_end_matches(')').len();
        (inner, closes)
    }

    /// Go back to the folder from before each closed subshell. A `)` without an open
    /// subshell leaves a folder that the text does not show.
    fn leave_subshells(&mut self, closes: usize) {
        for _ in 0..closes {
            if let Some((dir, pushed, variables)) = self.subshells.pop() {
                self.current = dir;
                self.variables = variables;
                self.pushed.truncate(pushed);
            } else if self.current != ToolDir::Panel {
                self.current = ToolDir::Unknown;
            }
        }
    }

    fn change(&mut self, command: FolderCommand, target: Option<&str>) {
        match (command, target) {
            (FolderCommand::Cd, target) => self.current = self.current.clone().change(target),
            (FolderCommand::Pushd, Some(target)) => {
                self.pushed.push(self.current.clone());
                self.current = self.current.clone().change(Some(target));
            }
            // A bare `pushd` swaps the two top folders of a stack that the text may not show.
            (FolderCommand::Pushd, None) => {
                self.pushed.push(self.current.clone());
                self.current = ToolDir::Unknown;
            }
            (FolderCommand::Popd, _) => self.popd(),
        }
    }

    fn popd(&mut self) {
        self.current = self.pushed.pop().unwrap_or(ToolDir::Unknown);
    }
}

fn scan_tool_preview_line(line: &str, dir: &ToolDir, out: &mut Vec<Embed>, seen: &mut HashSet<String>, limit: usize) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }

    // Structured output prefixes such as `Wrote out/chart.png`, `Saved: shots/a.png`.
    for prefix in [
        "Wrote ",
        "Wrote: ",
        "Saved ",
        "Saved: ",
        "Created ",
        "Created: ",
        "Generated ",
        "Generated: ",
        "Output: ",
        "Image: ",
        "File: ",
        "Path: ",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let candidate = strip_matching_quotes(rest.trim());
            if push_tool_picture(out, seen, dir, candidate, limit) {
                return;
            }
        }
    }

    // Other tokens of a result line (e.g. a standalone path line) need a folder part:
    // a bare name, such as a line of `ls`, names a file in a folder that the line does not give.
    let mut rest = trimmed;
    while out.len() < limit && !rest.is_empty() {
        let (raw_token, next) = take_shell_like_token(rest);
        let candidate = trim_token_punctuation(strip_matching_quotes(raw_token));
        if candidate.contains('/') {
            push_tool_picture(out, seen, dir, candidate, limit);
        }
        rest = next.trim_start();
    }
}

fn push_tool_picture(
    out: &mut Vec<Embed>,
    seen: &mut HashSet<String>,
    dir: &ToolDir,
    candidate: &str,
    limit: usize,
) -> bool {
    if candidate.is_empty() || candidate.contains(GLOB_CHARS) || candidate.contains(UNRESOLVED_CHARS) {
        return false;
    }
    if !file_extension(embed_file_name(candidate)).is_some_and(is_supported_image_extension) {
        return false;
    }
    let Some(asset) = dir.locate(candidate) else {
        return false;
    };
    push_embed_if_valid(out, seen, &asset, true, limit)
}

fn push_embed_if_valid(
    out: &mut Vec<Embed>,
    seen: &mut HashSet<String>,
    candidate: &str,
    images_only: bool,
    limit: usize,
) -> bool {
    if out.len() >= limit || !is_valid_embed_path_syntax(candidate) {
        return false;
    }
    let name = embed_file_name(candidate);
    if file_extension(name).is_none() {
        return false;
    }
    let kind = embed_kind_for_path(candidate);
    if images_only && kind != EmbedKind::Image {
        return false;
    }
    if !seen.insert(candidate.to_owned()) {
        return false;
    }
    let fallback = truncate_utf8(name, DocumentLimits::MAX_TEXT_BYTES).to_owned();
    out.push(Embed {
        kind,
        asset: AssetRef::new(candidate),
        width: 0,
        height: 0,
        fallback,
    });
    true
}

pub(crate) fn take_leading_attachment_token(input: &str) -> Option<(&str, &str)> {
    if let Some(after_quote) = input.strip_prefix('\'') {
        let (token, rest) = after_quote.split_once('\'')?;
        if looks_like_composer_attachment(token) {
            return Some((token, rest));
        }
        return None;
    }

    let (token, rest) = match input.find(char::is_whitespace) {
        Some(end) => input.split_at(end),
        None => (input, ""),
    };
    if looks_like_composer_attachment(token) {
        Some((token, rest))
    } else {
        None
    }
}

pub(crate) fn looks_like_composer_attachment(token: &str) -> bool {
    let has_path_prefix = token.starts_with('/') || token.starts_with("~/") || token.starts_with("./");
    has_path_prefix && is_valid_embed_path_syntax(token) && file_extension(embed_file_name(token)).is_some()
}

fn looks_like_attached_path(token: &str) -> bool {
    is_valid_embed_path_syntax(token) && file_extension(embed_file_name(token)).is_some()
}

fn take_shell_like_token(input: &str) -> (&str, &str) {
    for quote in ['\'', '"'] {
        if let Some(after) = input.strip_prefix(quote)
            && let Some((token, rest)) = after.split_once(quote)
        {
            return (token, rest);
        }
    }
    match input.find(char::is_whitespace) {
        Some(end) => input.split_at(end),
        None => (input, ""),
    }
}

fn strip_matching_quotes(s: &str) -> &str {
    for quote in ['\'', '"', '`'] {
        if let Some(inner) = s.strip_prefix(quote).and_then(|rest| rest.strip_suffix(quote)) {
            return inner;
        }
    }
    s
}

fn trim_token_punctuation(s: &str) -> &str {
    s.trim_start_matches(['(', '[', '{', '<'])
        .trim_end_matches([',', ';', ':', ')', ']', '}', '>', '.'])
}

fn file_extension(file_name: &str) -> Option<&str> {
    let (stem, ext) = file_name.rsplit_once('.')?;
    // Reject dotfiles with no base name (e.g. `.png`) and trailing dots (e.g. `foo.`).
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    Some(ext)
}

/// One segment produced by splitting a logical line around sent-file markers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SentFileSegment<'a> {
    /// Non-marker prose slice retained verbatim (trimmed adjacent to removed markers).
    Prose(&'a str),
    /// One parsed sent-file [`Embed`].
    Embed(Embed),
}

/// One byte-range segment produced by splitting a line around sent-file markers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SentFileSpan {
    /// Non-marker prose range inside the source text.
    Prose(Range<usize>),
    /// Recognized sent-file marker range inside the source text and its [`Embed`].
    Embed { range: Range<usize>, embed: Embed },
}

/// Return `true` when `para` is an agent prose paragraph eligible for sent-file
/// marker recognition (not a real code block marked with `CODE_MARK`, not a
/// quote marked with `QUOTE_BAR`, and not a pipe-prefixed paragraph).
#[must_use]
pub(crate) fn is_agent_sent_file_eligible_paragraph(para: &RawParagraph) -> bool {
    !para.text.starts_with(CODE_MARK) && !para.text.starts_with(QUOTE_BAR) && !para.text.starts_with('|')
}

/// Return `true` when `raw_line` starts with a list item marker formatted as a
/// list item rather than plain prose in [`crate::document::prose`].
#[must_use]
pub(crate) fn is_list_item_line(raw_line: &str) -> bool {
    let indent = raw_line.bytes().take_while(|&b| b == b' ').count();
    let trimmed = &raw_line[indent..];
    if trimmed.starts_with("- ") || trimmed.starts_with("• ") || trimmed.starts_with("◦ ") {
        return true;
    }
    let digits_len = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    digits_len > 0 && trimmed[digits_len..].starts_with(". ") && trimmed[..digits_len].parse::<u64>().is_ok()
}

/// The single decision function for sent-file markers on one line of an agent
/// paragraph.
///
/// Both the prose path (`document::prose::agent_nodes`) and
/// [`collect_agent_sent_files`] decide marker eligibility through this function:
/// - Rejects real code blocks (`CODE_MARK`), quotes (`QUOTE_BAR` and leading
///   `>` / `│` / `┃`), pipe-prefixed paragraphs, and list items.
/// - Accepts markers whose terminal runs carry OSC 8 links (any scheme; the
///   link target is never trusted or used and the path comes strictly from the
///   marker text), non-base SGR foreground colors, or emphasis attributes.
/// - Enforces the strict sent-file marker structure and `max_embeds` bound.
#[must_use]
pub(crate) fn split_agent_sent_file_line(
    para: &RawParagraph,
    line_start: usize,
    line_end: usize,
    max_embeds: usize,
) -> Vec<SentFileSpan> {
    let Some(raw_line) = para.text.get(line_start..line_end) else {
        return Vec::new();
    };
    if raw_line.is_empty() {
        return Vec::new();
    }
    if max_embeds == 0 || !is_agent_sent_file_eligible_paragraph(para) || is_list_item_line(raw_line) {
        return vec![SentFileSpan::Prose(line_start..line_end)];
    }
    split_sent_file_spans_in_line(&para.marker_text(line_start..line_end), max_embeds)
        .into_iter()
        .map(|span| match span {
            SentFileSpan::Prose(range) => SentFileSpan::Prose((line_start + range.start)..(line_start + range.end)),
            SentFileSpan::Embed { range, embed } => SentFileSpan::Embed {
                range: (line_start + range.start)..(line_start + range.end),
                embed,
            },
        })
        .collect()
}

/// Split one logical line into alternating prose slices and sent-file [`Embed`]s.
///
/// Recognizes markers only in the exact structure:
/// `(chevron '›' + space | line start) + '[' letters ']' + space + path + space + '(' size ')'`
/// where `size` is either a number (with optional decimal part) followed by an
/// optional space and `B`, `KB`, `MB`, or `GB`, or an integer followed by a
/// space and `byte` or `bytes`. Bare paths in prose are never matched.
///
/// The embed kind always comes from [`embed_kind_for_path`] (the bracketed word is
/// only a structural marker). Emits at most `max_embeds.min(DocumentLimits::MAX_EMBEDS_PER_BLOCK)`
/// embeds.
#[must_use]
pub fn split_sent_file_markers_in_line(line: &str, max_embeds: usize) -> Vec<SentFileSegment<'_>> {
    split_sent_file_spans_in_line(line, max_embeds)
        .into_iter()
        .filter_map(|span| match span {
            SentFileSpan::Prose(range) => line.get(range).map(SentFileSegment::Prose),
            SentFileSpan::Embed { embed, .. } => Some(SentFileSegment::Embed(embed)),
        })
        .collect()
}

pub(crate) fn split_sent_file_spans_in_line(line: &str, max_embeds: usize) -> Vec<SentFileSpan> {
    if line.is_empty() {
        return Vec::new();
    }
    let limit = max_embeds.min(DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    if limit == 0
        || line
            .trim_start_matches([' ', '\t'])
            .starts_with([CODE_MARK, QUOTE_BAR, '>', '│', '┃'])
    {
        return vec![SentFileSpan::Prose(0..line.len())];
    }

    let mut spans = Vec::new();
    let mut cursor = 0usize;
    let mut embed_count = 0usize;

    let first_non_ws = trim_range_start(line, 0, line.len());
    let mut scan = if let Some((marker_end, embed)) = try_parse_sent_file_marker_at(line, first_non_ws, true) {
        spans.push(SentFileSpan::Embed {
            range: first_non_ws..marker_end,
            embed,
        });
        embed_count += 1;
        cursor = marker_end;
        marker_end
    } else {
        first_non_ws
    };

    while scan < line.len() && embed_count < limit {
        let Some(rel) = line[scan..].find('›') else {
            break;
        };
        let chevron_pos = scan + rel;
        let before_chevron = &line[..chevron_pos];
        let preceded_by_quote = before_chevron
            .trim_end_matches([' ', '\t'])
            .chars()
            .next_back()
            .is_some_and(|ch| matches!(ch, CODE_MARK | QUOTE_BAR | '>' | '│' | '┃'));
        let preceded_by_boundary =
            !preceded_by_quote && (chevron_pos == cursor || before_chevron.ends_with([' ', '\t']));
        if preceded_by_boundary
            && let Some((marker_end, embed)) = try_parse_sent_file_marker_at(line, chevron_pos, false)
        {
            let before_start = if embed_count > 0 {
                trim_range_start(line, cursor, chevron_pos)
            } else {
                cursor
            };
            let before_end = trim_range_end(line, before_start, chevron_pos);
            if before_start < before_end {
                spans.push(SentFileSpan::Prose(before_start..before_end));
            }
            spans.push(SentFileSpan::Embed {
                range: chevron_pos..marker_end,
                embed,
            });
            embed_count += 1;
            cursor = marker_end;
            scan = marker_end;
            continue;
        }
        scan = chevron_pos + '›'.len_utf8();
    }

    if cursor < line.len() {
        let tail_start = if embed_count > 0 {
            trim_range_start(line, cursor, line.len())
        } else {
            cursor
        };
        if tail_start < line.len() {
            spans.push(SentFileSpan::Prose(tail_start..line.len()));
        }
    }

    spans
}

fn trim_range_start(line: &str, start: usize, end: usize) -> usize {
    let slice = &line[start..end];
    start + (slice.len() - slice.trim_start_matches([' ', '\t']).len())
}

fn trim_range_end(line: &str, start: usize, end: usize) -> usize {
    let slice = &line[start..end];
    start + slice.trim_end_matches([' ', '\t']).len()
}

/// Collect all file paths that the agent explicitly sent via sent-file markers in
/// non-code, non-quote [`crate::reader::RawBlockContent::Agent`] paragraphs of `raw`.
///
/// Uses the exact same marker decision function and document/block embed limits
/// as [`crate::document::build_from_raw`], so the returned paths always equal
/// the set of sent-file markers removed from agent prose. Markers in person
/// blocks, tool calls/results, code blocks, quotes, or list items are ignored
/// and never returned here. Bounded by [`DocumentLimits::MAX_EMBEDS_PER_DOCUMENT`].
#[must_use]
pub fn collect_agent_sent_files(raw: &RawDocument) -> Vec<AssetRef> {
    crate::document::collect_agent_sent_files(raw)
}

/// Maximum byte length of the bracketed kind word in a sent-file marker.
const MAX_SENT_FILE_KIND_BYTES: usize = 32;
/// Maximum byte window scanned after `'('` for a sent-file size group.
const MAX_SENT_FILE_SIZE_WINDOW_BYTES: usize = 32;
/// Extra byte margin beyond [`DocumentLimits::MAX_ASSET_REF_BYTES`] for the size group.
const MAX_SENT_FILE_WINDOW_EXTRA_BYTES: usize = 64;

fn try_parse_sent_file_marker_at(line: &str, start: usize, allow_without_chevron: bool) -> Option<(usize, Embed)> {
    let mut rest = line.get(start..)?;
    if let Some(after_chevron) = rest.strip_prefix('›') {
        let trimmed = after_chevron.trim_start_matches([' ', '\t']);
        if trimmed.len() == after_chevron.len() {
            return None;
        }
        rest = trimmed;
    } else if !allow_without_chevron {
        return None;
    }

    rest = rest.strip_prefix('[')?;
    let after_kind = rest.trim_start_matches(|ch: char| ch.is_ascii_alphabetic());
    let kind_len = rest.len() - after_kind.len();
    if kind_len == 0 || kind_len > MAX_SENT_FILE_KIND_BYTES {
        return None;
    }
    rest = after_kind.strip_prefix(']')?;
    let after_ws = rest.trim_start_matches([' ', '\t']);
    if after_ws.len() == rest.len() {
        return None;
    }
    rest = after_ws;

    let path_start = line.len() - rest.len();
    let bounded_window = truncate_utf8(
        rest,
        DocumentLimits::MAX_ASSET_REF_BYTES + MAX_SENT_FILE_WINDOW_EXTRA_BYTES,
    );
    let window = match bounded_window.find(['›', '\n', '\r']) {
        Some(rel) => &bounded_window[..rel],
        None => bounded_window,
    };

    let mut scan_offset = 0usize;
    while let Some(rel_open) = window[scan_offset..].find('(') {
        let open_pos = scan_offset + rel_open;
        let (before_open, from_open) = window.split_at(open_pos);
        let Some(after_open) = from_open.strip_prefix('(') else {
            break;
        };
        scan_offset = open_pos + '('.len_utf8();
        if !before_open.ends_with([' ', '\t']) {
            continue;
        }
        let size_window = truncate_utf8(after_open, MAX_SENT_FILE_SIZE_WINDOW_BYTES);
        let Some((size_inner, _)) = size_window.split_once(')') else {
            continue;
        };
        if !is_valid_sent_file_size(size_inner) {
            continue;
        }
        let after_pos = path_start + open_pos + '('.len_utf8() + size_inner.len() + ')'.len_utf8();
        if let Some(after_marker) = line.get(after_pos..)
            && let Some(next_ch) = after_marker.chars().next()
            && !is_marker_terminator(next_ch)
        {
            continue;
        }
        let path = before_open.trim_end_matches([' ', '\t']);
        if !is_valid_embed_path_syntax(path) {
            continue;
        }
        let kind = embed_kind_for_path(path);
        let fallback = truncate_utf8(size_inner, DocumentLimits::MAX_TEXT_BYTES).to_owned();
        return Some((
            after_pos,
            Embed {
                kind,
                asset: AssetRef::new(path),
                width: 0,
                height: 0,
                fallback,
            },
        ));
    }

    None
}

/// Parse a sent-file size token (`"12.4 MB"`, `"512 KB"`, `"42 bytes"`, `"0 B"`)
/// into its byte count using binary (`1024`-based) units, saturating at `u64::MAX`.
///
/// Accepts the exact grammar recognized by sent-file markers:
/// - 1 to 12 integer digits followed by `" byte"` or `" bytes"` (ASCII case-insensitive), or
/// - 1 to 12 integer digits, optional `.` and 1 to 6 fractional digits, optional single space,
///   and `B`, `KB`, `MB`, or `GB` (ASCII case-insensitive).
#[must_use]
pub fn parse_sent_file_size_bytes(raw: &str) -> Option<u64> {
    const KIB: u128 = 1024;
    const MIB: u128 = 1024 * 1024;
    const GIB: u128 = 1024 * 1024 * 1024;

    let after_int = raw.trim_start_matches(|ch: char| ch.is_ascii_digit());
    let int_len = raw.len() - after_int.len();
    if int_len == 0 || int_len > 12 {
        return None;
    }
    let int_part: u128 = raw[..int_len].parse().ok()?;
    let (has_frac, frac_part, frac_scale, rest) = if let Some(after_dot) = after_int.strip_prefix('.') {
        let after_frac = after_dot.trim_start_matches(|ch: char| ch.is_ascii_digit());
        let frac_len = after_dot.len() - after_frac.len();
        if frac_len == 0 || frac_len > 6 {
            return None;
        }
        let frac_val: u128 = after_dot[..frac_len].parse().ok()?;
        let scale = 10u128.pow(u32::try_from(frac_len).ok()?);
        (true, frac_val, scale, after_frac)
    } else {
        (false, 0u128, 1u128, after_int)
    };
    let mult = if !has_frac
        && let Some(word) = rest.strip_prefix(' ')
        && (word.eq_ignore_ascii_case("byte") || word.eq_ignore_ascii_case("bytes"))
    {
        1u128
    } else {
        let unit = rest.strip_prefix(' ').unwrap_or(rest);
        if unit.eq_ignore_ascii_case("B") {
            1u128
        } else if unit.eq_ignore_ascii_case("KB") {
            KIB
        } else if unit.eq_ignore_ascii_case("MB") {
            MIB
        } else if unit.eq_ignore_ascii_case("GB") {
            GIB
        } else {
            return None;
        }
    };
    let scaled_value = int_part.saturating_mul(frac_scale).saturating_add(frac_part);
    let rounded = scaled_value.saturating_mul(mult).saturating_add(frac_scale / 2) / frac_scale;
    Some(u64::try_from(rounded).unwrap_or(u64::MAX))
}

fn is_valid_sent_file_size(raw: &str) -> bool {
    parse_sent_file_size_bytes(raw).is_some()
}

fn is_marker_terminator(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '.' | ',' | ';' | ':' | '!' | '?')
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    &text[..text.floor_char_boundary(max_bytes)]
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    #[test]
    fn embed_kind_table_covers_supported_images_and_marks_svg_and_others_unknown() {
        for path in [
            "shot.png",
            "SHOT.PNG",
            "dir/photo.jpg",
            "dir/photo.JPEG",
            "anim.gif",
            "pic.webp",
            "bitmap.bmp",
        ] {
            assert_eq!(embed_kind_for_path(path), EmbedKind::Image, "expected Image for {path}");
        }

        assert_eq!(embed_kind_for_path("diagram.svg"), EmbedKind::Other("svg".to_owned()));
        assert_eq!(embed_kind_for_path("report.PDF"), EmbedKind::Other("pdf".to_owned()));
        assert_eq!(
            embed_kind_for_path("harbours.gpkg"),
            EmbedKind::Other("gpkg".to_owned())
        );
        assert_eq!(embed_kind_for_path("README"), EmbedKind::Other("unknown".to_owned()));
        assert_eq!(embed_kind_for_path(".png"), EmbedKind::Other("unknown".to_owned()));
    }

    #[test]
    fn syntax_validation_rejects_urls_network_paths_and_control_or_bidi_chars() {
        for good in [
            "out/tide-table-oslo.png",
            "/home/demo/shot.png",
            "~/shots/my file.webp",
            "dir/a-b_c.jpeg",
        ] {
            assert!(is_valid_embed_path_syntax(good), "expected valid: {good}");
        }

        for bad in [
            "",
            "https://example.com/a.png",
            "http://example.com/a.png",
            "file:///home/demo/a.png",
            "data:image/png;base64,AAAA",
            "//server/share/a.png",
            "\\\\server\\share\\a.png",
            "out/a\x00.png",
            "out/a\n.png",
            "out/a\u{202E}gnp.exe",
            "out/a\u{200B}.png",
            "out/a\u{FEFF}.png",
        ] {
            assert!(!is_valid_embed_path_syntax(bad), "expected invalid: {bad:?}");
        }
    }

    #[test]
    fn finds_embeds_from_attached_markers_across_agent_kinds_and_bounds_count() {
        let text =
            "/home/demo/first.png '/home/demo/my chart.pdf' Look at @shots/second.webp and [file: docs/diagram.svg]";
        for agent in [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::OpenCode,
            AgentKind::Agy,
            AgentKind::KiloCode,
            AgentKind::Pi,
            AgentKind::Grok,
        ] {
            let embeds = find_embeds_in_attached_markers(agent, text, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
            assert_eq!(embeds.len(), 4, "agent {agent:?}");
            assert_eq!(embeds[0].kind, EmbedKind::Image);
            assert_eq!(embeds[0].asset.as_str(), "/home/demo/first.png");
            assert_eq!(embeds[1].kind, EmbedKind::Other("pdf".to_owned()));
            assert_eq!(embeds[1].asset.as_str(), "/home/demo/my chart.pdf");
            assert_eq!(embeds[2].kind, EmbedKind::Image);
            assert_eq!(embeds[2].asset.as_str(), "shots/second.webp");
            assert_eq!(embeds[3].kind, EmbedKind::Other("svg".to_owned()));
            assert_eq!(embeds[3].asset.as_str(), "docs/diagram.svg");
        }

        // Plain prose that mentions a file path without a marker is never turned into an embed.
        let prose = "Please check out/tide-table-oslo.png and fix it.";
        assert!(find_embeds_in_attached_markers(AgentKind::Claude, prose, 16).is_empty());

        // Count is bounded at MAX_EMBEDS_PER_BLOCK.
        let mut many = String::new();
        for i in 0..(DocumentLimits::MAX_EMBEDS_PER_BLOCK + 10) {
            let _ = write!(many, "@shots/img-{i}.png ");
        }
        let bounded = find_embeds_in_attached_markers(AgentKind::Claude, &many, usize::MAX);
        assert_eq!(bounded.len(), DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    }

    #[test]
    fn finds_only_image_embeds_in_tool_calls_and_results_and_bounds_count() {
        let call = ToolCall {
            name: "Bash".to_owned(),
            argument: "scripts/render.sh out/tide-table-oslo.png".to_owned(),
            preview: vec![
                "Wrote out/tide-table-oslo.png".to_owned(),
                "Saved out/extra-chart.webp".to_owned(),
                "Wrote out/vector.svg".to_owned(),
                "https://example.com/remote.png".to_owned(),
            ],
        };
        let embeds = find_embeds_in_tool_call(&call, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
        assert_eq!(embeds.len(), 2);
        assert_eq!(embeds[0].asset.as_str(), "out/tide-table-oslo.png");
        assert_eq!(embeds[1].asset.as_str(), "out/extra-chart.webp");

        let many_preview: Vec<String> = (0..(DocumentLimits::MAX_EMBEDS_PER_BLOCK + 10))
            .map(|i| format!("Wrote out/shot-{i}.png"))
            .collect();
        let big_call = ToolCall {
            name: "Bash".to_owned(),
            argument: "render".to_owned(),
            preview: many_preview,
        };
        let bounded = find_embeds_in_tool_call(&big_call, usize::MAX);
        assert_eq!(bounded.len(), DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    }

    fn tool_assets(argument: &str, preview: &[&str]) -> Vec<String> {
        let call = ToolCall {
            name: "Ran".to_owned(),
            argument: argument.to_owned(),
            preview: preview.iter().map(|line| (*line).to_owned()).collect(),
        };
        find_embeds_in_tool_call(&call, DocumentLimits::MAX_EMBEDS_PER_BLOCK)
            .into_iter()
            .map(|embed| embed.asset.as_str().to_owned())
            .collect()
    }

    #[test]
    fn tool_call_pictures_skip_patterns_and_bare_result_names() {
        assert!(
            tool_assets(
                "ls themepreview-*-inbox.png shot-[12].png icon-{a,b}.png out/?.png",
                &[]
            )
            .is_empty()
        );
        assert!(tool_assets("ls shots", &["bar.png", "check-ios-01.jpg  check-ios-02.jpg"]).is_empty());
        assert_eq!(
            tool_assets(
                "render",
                &[
                    "Wrote bar.png",
                    "Saved: shots/colon.png",
                    "shots/check-ios-01.jpg",
                    "shots/*.png"
                ]
            ),
            ["bar.png", "shots/colon.png", "shots/check-ios-01.jpg"]
        );
    }

    #[test]
    fn tool_call_pictures_follow_cd_in_the_command() {
        assert_eq!(
            tool_assets("cd /work/app && open bar.png /tmp/abs.png", &["Wrote ./out/chart.png"]),
            ["/work/app/bar.png", "/tmp/abs.png", "/work/app/out/chart.png"]
        );
        assert_eq!(
            tool_assets("cd ios && cd shots/ && open a.png", &[]),
            ["ios/shots/a.png"]
        );
        assert_eq!(tool_assets("cd; open a.png", &[]), ["~/a.png"]);
        assert_eq!(tool_assets("cd", &["Wrote a.png"]), ["~/a.png"]);
        assert_eq!(tool_assets("cd / && open a.png", &[]), ["/a.png"]);
        for unknown in [
            "cd \"$OUT\" && open a.png",
            "cd - && open a.png",
            "cd .. && open a.png",
            "cd ~other && open a.png",
        ] {
            assert!(tool_assets(unknown, &["Wrote b.png"]).is_empty(), "{unknown}");
        }
        assert_eq!(tool_assets("cd \"$OUT\" && open /abs/c.png", &[]), ["/abs/c.png"]);
    }

    #[test]
    fn tool_call_pictures_use_the_variables_of_the_command() {
        for (command, expected) in [
            (
                "S=/tmp/run; cd ~/app; cp $S/gif/a.gif .work/",
                vec!["/tmp/run/gif/a.gif"],
            ),
            ("S=/tmp/run && open \"${S}/a.png\"", vec!["/tmp/run/a.png"]),
            ("export S='/tmp/run'; cd $S && open a.png", vec!["/tmp/run/a.png"]),
            ("A=/tmp B=$A/run; open $B/a.png", vec!["/tmp/run/a.png"]),
            ("S=shots; cd /work; open $S/a.png", vec!["/work/shots/a.png"]),
            (
                "S=/a; (S=/b; open $S/in.png); open $S/out.png",
                vec!["/b/in.png", "/a/out.png"],
            ),
            ("open $HOME/a.png", vec!["~/a.png"]),
            ("OUT=/tmp/a.png; cd /work; draw > $OUT", vec!["/tmp/a.png"]),
            ("cd /work; H=$(git rev-parse HEAD); open a.png", vec!["/work/a.png"]),
            ("cd /work; H=\"$(git rev-parse HEAD)\"; open a.png", vec!["/work/a.png"]),
        ] {
            assert_eq!(tool_assets(command, &[]), expected, "{command}");
        }
    }

    #[test]
    fn tool_call_pictures_skip_unknown_variables() {
        for command in [
            "cd /work; cp $S/a.gif .",
            "S=/tmp/run; open '$S/a.png'",
            "S=$(mktemp -d); open $S/a.png",
            "S=`pwd`; open $S/a.png",
            "S=/tmp; S=$OTHER; open $S/a.png",
            "(S=/tmp); open $S/a.png",
            "cd /work; dd of=/tmp/a.png",
            "open ${S:-/tmp}/a.png shot-$1.png $/a.png",
            "S=\"/tmp/two words\"; open $S/a.png",
        ] {
            assert!(tool_assets(command, &["Wrote $S/b.png"]).is_empty(), "{command}");
        }
        // A value that doubles in each step stops at the length limit of a path.
        let doubling = (0..64).fold("V=/abcdefgh".to_owned(), |text, _| text + "; V=$V$V");
        assert!(tool_assets(&format!("{doubling}; open $V/a.png"), &[]).is_empty());
    }

    #[test]
    fn tool_call_pictures_return_after_popd_and_subshells() {
        assert_eq!(
            tool_assets("pushd build && render && popd && open out.png", &["Wrote b.png"]),
            ["out.png", "b.png"]
        );
        assert_eq!(
            tool_assets("pushd build >/dev/null; open a.png; popd; open c.png", &[]),
            ["build/a.png", "c.png"]
        );
        assert_eq!(tool_assets("( cd sub && make ) && open a.png", &[]), ["a.png"]);
        assert_eq!(
            tool_assets("(cd sub && open in.png) && open a.png", &[]),
            ["sub/in.png", "a.png"]
        );
        assert_eq!(tool_assets("(cd sub)", &["Wrote a.png"]), ["a.png"]);
        assert_eq!(tool_assets("X=$(cd sub && pwd) && open a.png", &[]), ["a.png"]);
        assert_eq!(
            tool_assets("cd app && (pushd sub; cd x) && open a.png", &[]),
            ["app/a.png"]
        );
        for unknown in [
            "popd && open a.png",
            "cd app && popd; open a.png",
            "pushd && open a.png",
        ] {
            assert!(tool_assets(unknown, &["Wrote b.png"]).is_empty(), "{unknown}");
        }
    }

    #[test]
    fn sent_file_markers_parse_each_part_multiple_in_line_and_keep_surrounding_prose() {
        let two_in_line =
            "› [image] ~/work/out/wide-and-narrow.png (291KB) › [image] ~/work/out/day-conversation.png (298.3KB)";
        let segs = split_sent_file_markers_in_line(two_in_line, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
        assert_eq!(
            segs,
            vec![
                SentFileSegment::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new("~/work/out/wide-and-narrow.png"),
                    width: 0,
                    height: 0,
                    fallback: "291KB".to_owned(),
                }),
                SentFileSegment::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new("~/work/out/day-conversation.png"),
                    width: 0,
                    height: 0,
                    fallback: "298.3KB".to_owned(),
                }),
            ]
        );

        // Text before and after stays prose, marker text is removed.
        let with_prose =
            "Here are the renders: › [image] /tmp/shot.png (12B) and › [pdf] out/report.pdf (1.5MB) ready.";
        let segs = split_sent_file_markers_in_line(with_prose, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
        assert_eq!(
            segs,
            vec![
                SentFileSegment::Prose("Here are the renders:"),
                SentFileSegment::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new("/tmp/shot.png"),
                    width: 0,
                    height: 0,
                    fallback: "12B".to_owned(),
                }),
                SentFileSegment::Prose("and"),
                SentFileSegment::Embed(Embed {
                    kind: EmbedKind::Other("pdf".to_owned()),
                    asset: AssetRef::new("out/report.pdf"),
                    width: 0,
                    height: 0,
                    fallback: "1.5MB".to_owned(),
                }),
                SentFileSegment::Prose("ready."),
            ]
        );

        // Line-start marker without chevron and kind table override (`[image] x.gpkg` -> Other("gpkg")).
        let line_start = "[image] x.gpkg (2.5GB)";
        let segs = split_sent_file_markers_in_line(line_start, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
        assert_eq!(
            segs,
            vec![SentFileSegment::Embed(Embed {
                kind: EmbedKind::Other("gpkg".to_owned()),
                asset: AssetRef::new("x.gpkg"),
                width: 0,
                height: 0,
                fallback: "2.5GB".to_owned(),
            })]
        );

        // Sibling bracket word `[file]` with an image extension still classifies via the single table.
        let sibling = "› [file] shots/chart.webp (48 KB)";
        let segs = split_sent_file_markers_in_line(sibling, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
        assert_eq!(
            segs,
            vec![SentFileSegment::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("shots/chart.webp"),
                width: 0,
                height: 0,
                fallback: "48 KB".to_owned(),
            })]
        );
    }

    #[test]
    fn sent_file_markers_handle_spaces_in_path_and_reject_missing_size_or_bare_prose() {
        let with_spaces = "› [image] ~/work/my shots/wide and narrow (1).png (291KB)";
        let segs = split_sent_file_markers_in_line(with_spaces, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
        assert_eq!(
            segs,
            vec![SentFileSegment::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("~/work/my shots/wide and narrow (1).png"),
                width: 0,
                height: 0,
                fallback: "291KB".to_owned(),
            })]
        );

        for non_marker in [
            "› [image] ~/work/out/wide-and-narrow.png",
            "› [image] ~/work/out/wide-and-narrow.png (291)",
            "› [image] ~/work/out/wide-and-narrow.png (291px)",
            "Saved ~/work/out/wide-and-narrow.png (291KB) to disk.",
            "Look at [image] ~/work/out/wide-and-narrow.png (291KB) now.",
            "› [] ~/work/out/a.png (10KB)",
            "› [img1] ~/work/out/a.png (10KB)",
        ] {
            let segs = split_sent_file_markers_in_line(non_marker, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
            assert_eq!(
                segs,
                vec![SentFileSegment::Prose(non_marker)],
                "must stay prose: {non_marker}"
            );
        }
    }

    #[test]
    fn sent_file_markers_reject_hostile_forms_and_bound_1000_markers() {
        for hostile in [
            "› [image] ~/work/a\x00.png (10KB)",
            "› [image] ~/work/a\x1b[31m.png (10KB)",
            "› [image] ~/work/a\u{202E}gnp.png (10KB)",
            "› [image] ~/work/a\u{200B}.png (10KB)",
            "› [image] https://example.com/a.png (10KB)",
            "› [image] http://example.com/a.png (10KB)",
            "› [image] file:///home/demo/a.png (10KB)",
            "› [image] //server/share/a.png (10KB)",
        ] {
            let segs = split_sent_file_markers_in_line(hostile, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
            assert!(
                segs.iter().all(|s| matches!(s, SentFileSegment::Prose(_))),
                "hostile marker must produce no embeds: {hostile:?}"
            );
        }

        // 10,000-character path exceeds MAX_ASSET_REF_BYTES and produces no embed.
        let huge_path = format!("› [image] /{}.png (10KB)", "a".repeat(10_000));
        let huge_segs = split_sent_file_markers_in_line(&huge_path, DocumentLimits::MAX_EMBEDS_PER_BLOCK);
        assert!(
            huge_segs.iter().all(|s| matches!(s, SentFileSegment::Prose(_))),
            "10,000-char path must produce no embed"
        );

        // 1,000 markers in one line are bounded at MAX_EMBEDS_PER_BLOCK.
        let mut thousand = String::new();
        for i in 0..1_000 {
            let _ = write!(thousand, "› [image] ~/work/out/shot-{i:04}.png (12KB) ");
        }
        let segs = split_sent_file_markers_in_line(&thousand, usize::MAX);
        let embeds: Vec<&Embed> = segs
            .iter()
            .filter_map(|s| match s {
                SentFileSegment::Embed(e) => Some(e),
                SentFileSegment::Prose(_) => None,
            })
            .collect();
        assert_eq!(embeds.len(), DocumentLimits::MAX_EMBEDS_PER_BLOCK);
        assert_eq!(embeds[0].asset.as_str(), "~/work/out/shot-0000.png");
        assert_eq!(
            embeds[DocumentLimits::MAX_EMBEDS_PER_BLOCK - 1].asset.as_str(),
            "~/work/out/shot-0015.png"
        );
    }

    #[test]
    fn parse_sent_file_size_bytes_covers_all_units_and_hard_limit_boundary() {
        assert_eq!(parse_sent_file_size_bytes("0 B"), Some(0));
        assert_eq!(parse_sent_file_size_bytes("1 byte"), Some(1));
        assert_eq!(parse_sent_file_size_bytes("42 bytes"), Some(42));
        assert_eq!(parse_sent_file_size_bytes("512 B"), Some(512));
        assert_eq!(parse_sent_file_size_bytes("4 KB"), Some(4 * 1024));
        assert_eq!(parse_sent_file_size_bytes("4KB"), Some(4 * 1024));
        assert_eq!(parse_sent_file_size_bytes("256 MB"), Some(256 * 1024 * 1024));
        assert_eq!(parse_sent_file_size_bytes("310 MB"), Some(310 * 1024 * 1024));
        assert_eq!(parse_sent_file_size_bytes("1 GB"), Some(1024 * 1024 * 1024));
        assert_eq!(parse_sent_file_size_bytes("1.5 KB"), Some(1536));
        assert_eq!(parse_sent_file_size_bytes("not a size"), None);
        assert_eq!(parse_sent_file_size_bytes("1.5 bytes"), None);
    }
}
