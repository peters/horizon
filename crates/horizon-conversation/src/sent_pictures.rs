//! Picture cards for sent messages that show only `[Image #n]`.
//!
//! Claude Code and Codex replace the path of a sent picture with `[Image #n]`, so the terminal
//! does not name the file. The session log of the agent does. This module joins the two: it reads
//! no file, and a card that it adds goes through the same access checks as every other card.
//!
//! Both agents use a number again, so a number does not name one picture. A wrong picture is worse
//! than no picture: a message gets its cards only when it and one message of the log can be nothing
//! else than each other, and else it keeps its text.

use std::collections::VecDeque;
use std::ops::RangeInclusive;

use crate::embeds::embed_from_markdown_image;
use crate::model::{Block, BlockBody, ConversationDocument, DocumentLimits, Embed, EmbedKind, Inline, ListItem, Node};

const MARKER_START: &str = "[Image #";
/// The characters of a message that are compared. The terminal can cut the rest.
const COMPARED_CHARS: usize = 48;
/// The messages on each side of a message that can prove which one it is.
const COMPARED_MESSAGES: usize = 4;
/// The newest messages on the screen that the log may not have yet. An agent writes a message to
/// the log when the person sends it, so the log is behind by the last one only.
const MAX_NOT_LOGGED: isize = 1;

/// What the terminal and the session log both show of one message.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct MessageKey {
    start: String,
    /// The numbers of the different markers, in the order of the text.
    markers: Vec<String>,
}

impl MessageKey {
    fn new(text: &str) -> Self {
        // The terminal can break a line inside a marker.
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut markers: Vec<String> = Vec::new();
        let mut words = String::with_capacity(text.len());
        let rest = visit_markers(&text, |before, digits| {
            words.push_str(before);
            if !markers.iter().any(|marker| marker == digits) {
                markers.push(digits.to_owned());
            }
        });
        words.push_str(rest);
        let start = words
            .chars()
            .filter(|ch| ch.is_alphanumeric())
            .take(COMPARED_CHARS)
            .collect();
        Self { start, markers }
    }
}

/// One message that a person sent, from the session log.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SentMessage {
    /// `None` when the text is not known, which agrees with each message.
    key: Option<MessageKey>,
    paths: Vec<String>,
}

/// The cards that one block got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedCards {
    pub line: u64,
    pub paths: Vec<String>,
}

/// The newest messages that a person sent in one session, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SentPictures {
    messages: VecDeque<SentMessage>,
    /// Older messages were dropped, so the first one here is not the first of the session.
    dropped: bool,
}

/// One person message on the screen.
struct Turn {
    block: usize,
    key: Option<MessageKey>,
}

/// The person messages on the screen that the newest session log can hold.
#[derive(Default)]
struct Turns {
    turns: Vec<Turn>,
    /// A clear stands above, so the first turn is the first message of the log.
    starts_log: bool,
}

impl SentPictures {
    /// Messages kept for one session. A picture of an older one keeps its text.
    pub const MAX_MESSAGES: usize = 256;

    /// Whether a message has a picture with a path.
    #[must_use]
    pub fn has_pictures(&self) -> bool {
        self.messages.iter().any(|message| !message.paths.is_empty())
    }

    /// Add the next message. `paths` can come later, with [`Self::set_last_paths`].
    pub fn push(&mut self, text: &str, paths: Vec<String>) {
        if is_command(text) {
            return;
        }
        self.push_message(SentMessage {
            key: Some(MessageKey::new(text)),
            paths: Vec::new(),
        });
        self.set_last_paths(paths);
    }

    /// Add a message with a text that is not known.
    pub fn push_unknown(&mut self) {
        self.push_message(SentMessage {
            key: None,
            paths: Vec::new(),
        });
    }

    fn push_message(&mut self, message: SentMessage) {
        if self.messages.len() >= Self::MAX_MESSAGES {
            self.messages.pop_front();
            self.dropped = true;
        }
        self.messages.push_back(message);
    }

    /// Set the picture paths of the newest message, when it has that number of pictures.
    pub fn set_last_paths(&mut self, paths: Vec<String>) {
        if let Some(last) = self.messages.back_mut()
            && (last.key.as_ref()).is_some_and(|key| key.markers.len() == paths.len())
        {
            last.paths = paths;
        }
    }

    /// Add the pictures to the messages of `document` that show only their markers. The text
    /// stays. A second call changes nothing.
    pub fn add_to(&self, document: &mut ConversationDocument) -> Vec<AddedCards> {
        if !self.has_pictures() {
            return Vec::new();
        }
        let mut budget = DocumentLimits::MAX_EMBEDS_PER_DOCUMENT.saturating_sub(count_embeds(&document.blocks));
        let mut added = Vec::new();
        for (index, message) in self.pairs(document) {
            let block = &mut document.blocks[index];
            let paths = &self.messages[message].paths;
            let BlockBody::Person(nodes) = &mut block.body else {
                continue;
            };
            if count_cards(nodes) > 0 {
                continue;
            }
            if paths.len() > DocumentLimits::MAX_EMBEDS_PER_BLOCK.min(budget)
                || nodes.len() + paths.len() > DocumentLimits::MAX_NODES_PER_CONTAINER
            {
                continue;
            }
            let Some(cards) = paths.iter().map(|path| picture(path)).collect::<Option<Vec<_>>>() else {
                continue;
            };
            budget -= paths.len();
            nodes.extend(cards.into_iter().map(Node::Embed));
            added.push(AddedCards {
                line: block.id.line(),
                paths: paths.clone(),
            });
        }
        added
    }

    /// The block and the message of each pair that is certain, in document order.
    fn pairs(&self, document: &ConversationDocument) -> Vec<(usize, usize)> {
        let shown = Turns::read(document);
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        // First the log and the screen have the same messages above and below. The other fits are
        // for a log that is behind, that does not have each message, or that starts later than the
        // screen.
        self.pair_up(&shown, COMPARED_MESSAGES, 0..=0, &mut pairs);
        for depth in 1..=COMPARED_MESSAGES {
            self.pair_up(&shown, depth, isize::MIN..=MAX_NOT_LOGGED, &mut pairs);
        }
        pairs.sort_unstable();
        pairs
            .into_iter()
            .filter(|(_, message)| !self.messages[*message].paths.is_empty())
            .map(|(turn, message)| (shown.turns[turn].block, message))
            .collect()
    }

    /// Add each pair of a turn and a message that have no other fit.
    fn pair_up(&self, shown: &Turns, depth: usize, not_logged: RangeInclusive<isize>, pairs: &mut Vec<(usize, usize)>) {
        let mut fits: Vec<(usize, usize)> = Vec::new();
        for (turn, shown_turn) in shown.turns.iter().enumerate() {
            // An unknown text proves nothing.
            let Some(key) = shown_turn.key.as_ref().filter(|key| !key.markers.is_empty()) else {
                continue;
            };
            let below = shown.turns.len() - turn;
            fits.extend(
                (0..self.messages.len())
                    .filter(|message| self.messages[*message].key.as_ref() == Some(key))
                    .filter(|message| {
                        let missing = below.cast_signed().wrapping_sub_unsigned(self.messages.len() - message);
                        // Codex keeps the messages of the earlier session above a new one, with no
                        // divider. The log of the new session does not have them.
                        let can_start_here = self.dropped || (*not_logged.start() < 0 && missing >= 0);
                        not_logged.contains(&missing)
                            && self.agrees_before(shown, turn, *message, depth, can_start_here)
                            && self.agrees_after(shown, turn, *message, depth)
                    })
                    .map(|message| (turn, message)),
            );
        }
        let is_only = |fit: &(usize, usize)| {
            !(fits.iter().chain(pairs.iter())).any(|other| other != fit && (other.0 == fit.0 || other.1 == fit.1))
        };
        let found: Vec<_> = (fits.iter())
            .filter(|fit| !pairs.contains(fit) && is_only(fit))
            .copied()
            .collect();
        pairs.extend(found);
    }

    /// `can_start_here`: the log can start below other messages of the screen.
    fn agrees_before(&self, shown: &Turns, turn: usize, message: usize, depth: usize, can_start_here: bool) -> bool {
        for step in 1..=depth {
            match (turn.checked_sub(step), message.checked_sub(step)) {
                (Some(turn), Some(message)) if self.can_be(&shown.turns[turn], message) => {}
                (Some(_), Some(_)) => return false,
                (Some(_), None) => return can_start_here,
                // The terminal does not show what is above, except when it shows the start.
                (None, Some(_)) => return !shown.starts_log,
                (None, None) => return true,
            }
        }
        true
    }

    /// The log and the terminal do not change at the same time, so each can end first.
    fn agrees_after(&self, shown: &Turns, turn: usize, message: usize, depth: usize) -> bool {
        (1..=depth)
            .map_while(|step| Some((shown.turns.get(turn + step)?, message + step)))
            .take_while(|(_, message)| *message < self.messages.len())
            .all(|(turn, message)| self.can_be(turn, message))
    }

    fn can_be(&self, turn: &Turn, message: usize) -> bool {
        match (&turn.key, &self.messages[message].key) {
            (Some(shown), Some(logged)) => shown == logged,
            _ => true,
        }
    }
}

impl Turns {
    fn read(document: &ConversationDocument) -> Self {
        let mut read = Self::default();
        for (block, content) in document.blocks.iter().enumerate() {
            if content.is_clear_divider() {
                // The messages above are in the log of an earlier session.
                read = Self {
                    turns: Vec::new(),
                    starts_log: true,
                };
            }
            let BlockBody::Person(nodes) = &content.body else {
                continue;
            };
            let text = plain_text(nodes);
            let files = count_cards(nodes);
            let key = MessageKey::new(&text);
            // An earlier call adds one card for each marker. In other cases the reader took the path
            // of a file out of the text, so the text is not the sent one.
            let is_sent_text = files == 0 || files == key.markers.len();
            if files > 0 || !is_command(&text) {
                read.turns.push(Turn {
                    block,
                    key: is_sent_text.then_some(key),
                });
            }
        }
        read
    }
}

fn count_cards(nodes: &[Node]) -> usize {
    nodes.iter().filter(|node| matches!(node, Node::Embed(_))).count()
}

/// A command for the agent program. The log does not keep it as a message.
fn is_command(text: &str) -> bool {
    let word = text.split_whitespace().next().unwrap_or_default();
    word.starts_with('!') || word.strip_prefix('/').is_some_and(|name| !name.contains('/'))
}

/// Gives the text before each marker and its digits. Returns the text after the last one.
fn visit_markers<'a>(text: &'a str, mut visit: impl FnMut(&'a str, &'a str)) -> &'a str {
    let mut rest = text;
    let mut from = 0;
    while let Some(start) = rest[from..].find(MARKER_START).map(|at| from + at) {
        let digits_at = start + MARKER_START.len();
        let len = rest[digits_at..].bytes().take_while(u8::is_ascii_digit).count();
        let end = digits_at + len;
        if len > 0 && rest[end..].starts_with(']') {
            visit(&rest[..start], &rest[digits_at..end]);
            rest = &rest[end + 1..];
            from = 0;
        } else {
            from = digits_at;
        }
    }
    rest
}

fn plain_text(nodes: &[Node]) -> String {
    let mut out = String::new();
    push_nodes(nodes, &mut out);
    out
}

fn push_nodes(nodes: &[Node], out: &mut String) {
    for node in nodes {
        match node {
            Node::Paragraph(text) | Node::Heading { text, .. } => push_inlines(text, out),
            Node::List { items, .. } => {
                for ListItem { nodes, .. } in items {
                    push_nodes(nodes, out);
                }
            }
            Node::Quote(nodes) => push_nodes(nodes, out),
            Node::Code { text, .. } => out.push_str(text),
            Node::Table { head, rows } => {
                for cell in head.iter().chain(rows.iter().flatten()) {
                    push_inlines(cell, out);
                }
            }
            Node::Embed(_) => {}
        }
        out.push('\n');
    }
}

fn push_inlines(text: &[Inline], out: &mut String) {
    for inline in text {
        out.push_str(&inline.text);
    }
}

fn count_embeds(blocks: &[Block]) -> usize {
    fn in_nodes(nodes: &[Node]) -> usize {
        let count = |node: &Node| match node {
            Node::Embed(_) => 1,
            Node::Quote(nodes) => in_nodes(nodes),
            Node::List { items, .. } => items.iter().map(|item| in_nodes(&item.nodes)).sum(),
            _ => 0,
        };
        nodes.iter().map(count).sum()
    }
    let count = |block: &Block| match &block.body {
        BlockBody::Person(nodes) | BlockBody::Agent(nodes) => in_nodes(nodes),
        _ => 0,
    };
    blocks.iter().map(count).sum()
}

fn picture(path: &str) -> Option<Embed> {
    embed_from_markdown_image(path, "").filter(|embed| path.starts_with('/') && embed.kind == EmbedKind::Image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BlockId, InlineStyle};
    use crate::reader::claude::history::CONVERSATION_CLEARED_LABEL;

    fn block(line: usize, body: BlockBody) -> Block {
        let id = BlockId::new(u64::try_from(line).expect("small line"));
        Block { id, body }
    }

    fn person(text: &str) -> BlockBody {
        BlockBody::Person(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])])
    }

    /// A screen with one block for each text. `---` is a clear.
    fn screen(texts: &[&str]) -> ConversationDocument {
        let body = |text: &&str| match *text {
            "---" => BlockBody::Divider(CONVERSATION_CLEARED_LABEL.to_owned()),
            text => person(text),
        };
        ConversationDocument {
            blocks: texts
                .iter()
                .enumerate()
                .map(|(line, text)| block(line, body(text)))
                .collect(),
            ..ConversationDocument::default()
        }
    }

    /// A log of messages with the names of their pictures.
    fn log(messages: &[(&str, &[&str])]) -> SentPictures {
        let mut sent = SentPictures::default();
        for (text, names) in messages {
            sent.push(text, names.iter().map(|name| format!("/pictures/{name}.png")).collect());
        }
        sent
    }

    /// The line of each message that got cards, with the names of its pictures.
    fn cards(sent: &SentPictures, texts: &[&str]) -> Vec<(u64, String)> {
        let mut document = screen(texts);
        let added = sent.add_to(&mut document);
        document.validate().expect("valid document");
        let again = sent.add_to(&mut document);
        assert_eq!(again, Vec::new(), "a second call adds nothing");
        let name = |path: &String| {
            path.trim_start_matches("/pictures/")
                .trim_end_matches(".png")
                .to_owned()
        };
        added
            .iter()
            .map(|cards| (cards.line, cards.paths.iter().map(name).collect::<Vec<_>>().join("+")))
            .collect()
    }

    fn at(line: u64, names: &str) -> (u64, String) {
        (line, names.to_owned())
    }

    #[test]
    fn a_message_gets_its_pictures_after_its_text() {
        let sent = log(&[("[Image #1] and [Image #2] differ", &["a", "b"])]);
        let mut document = screen(&["[Image #1] and [Image #2] differ"]);
        sent.add_to(&mut document);
        let BlockBody::Person(nodes) = &document.blocks[0].body else {
            panic!("person block");
        };
        assert_eq!(plain_text(&nodes[..1]), "[Image #1] and [Image #2] differ\n");
        let assets: Vec<_> = nodes[1..]
            .iter()
            .map(|node| match node {
                Node::Embed(embed) => (embed.asset.as_str(), embed.fallback.as_str(), &embed.kind),
                other => panic!("not a card: {other:?}"),
            })
            .collect();
        let expected = [
            ("/pictures/a.png", "a.png", &EmbedKind::Image),
            ("/pictures/b.png", "b.png", &EmbedKind::Image),
        ];
        assert_eq!(assets, expected);
    }

    #[test]
    fn a_marker_that_the_terminal_breaks_is_still_a_marker() {
        let sent = log(&[("see [Image #12]", &["a"])]);
        assert_eq!(cards(&sent, &["see [Image\n  #12]"]), [at(0, "a")]);
    }

    #[test]
    fn a_number_that_is_used_again_gives_the_picture_of_its_own_message() {
        let sent = log(&[("[Image #1]", &["old"]), ("[Image #1]", &["new"])]);
        assert_eq!(
            cards(&sent, &["[Image #1]", "[Image #1]"]),
            [at(0, "old"), at(1, "new")]
        );
        // The first message scrolled away.
        assert_eq!(cards(&sent, &["[Image #1]"]), [at(0, "new")]);
        // The log does not have the last message yet, or it does not have the first one.
        let shown = ["[Image #1]", "[Image #1]", "[Image #1]"];
        assert_eq!(cards(&sent, &shown), []);
    }

    #[test]
    fn a_new_session_below_the_earlier_one_without_a_divider_gives_no_wrong_picture() {
        let sent = log(&[("[Image #1]", &["new"])]);
        // The one picture can be of each message.
        assert_eq!(cards(&sent, &["[Image #1]", "[Image #1]"]), []);
        assert_eq!(cards(&sent, &["other", "[Image #1]"]), [at(1, "new")]);
        // The next message shows where the log starts.
        let sent = log(&[("[Image #1]", &["new"]), ("next", &[])]);
        assert_eq!(cards(&sent, &["[Image #1]", "[Image #1]", "next"]), [at(1, "new")]);
        assert_eq!(
            cards(&sent, &["[Image #1]", "last", "[Image #1]", "next"]),
            [at(2, "new")]
        );
    }

    #[test]
    fn equal_messages_that_the_log_cannot_place_get_no_picture() {
        let sent = log(&[
            ("[Image #1]", &["a"]),
            ("[Image #1]", &["b"]),
            ("one", &[]),
            ("two", &[]),
        ]);
        // The screen has none of the later messages, so the one here can be each of the two.
        assert_eq!(cards(&sent, &["[Image #1]"]), []);
        assert_eq!(cards(&sent, &["[Image #1]", "three"]), []);
    }

    #[test]
    fn a_message_that_the_log_never_has_does_not_move_the_others() {
        let sent = log(&[("[Image #1]", &["a"]), ("[Image #1]", &["b"]), ("[Image #1]", &["c"])]);
        let shown = ["[Image #1]", "[Image #1]", "sent while it worked"];
        assert_eq!(cards(&sent, &shown), [at(0, "b"), at(1, "c")]);
    }

    #[test]
    fn a_log_that_misses_more_than_the_last_message_gives_no_picture() {
        let sent = log(&[("[Image #1]", &["a"])]);
        assert_eq!(cards(&sent, &["[Image #1]", "one"]), [at(0, "a")]);
        assert_eq!(cards(&sent, &["[Image #1]", "one", "two"]), []);
    }

    /// The order that the desktop smoke showed: the last message has the words of the first one.
    #[test]
    fn the_last_message_can_have_the_words_of_the_first_one() {
        let texts = ["[Image #1] which?", "[Image #2]", "compare", "[Image #1] which?"];
        let sent = log(&[
            (texts[0], &["a"]),
            (texts[1], &["b"]),
            (texts[2], &[]),
            (texts[3], &["c"]),
        ]);
        assert_eq!(cards(&sent, &texts), [at(0, "a"), at(1, "b"), at(3, "c")]);
        let sent = log(&[(texts[0], &["a"]), (texts[1], &["b"]), (texts[2], &[])]);
        assert_eq!(cards(&sent, &texts), [at(0, "a"), at(1, "b")]);
    }

    #[test]
    fn the_messages_around_tell_equal_messages_apart() {
        let sent = log(&[
            ("[Image #1]", &["old"]),
            ("thanks", &[]),
            ("[Image #1]", &["new"]),
            ("now ship it", &[]),
        ]);
        let all = ["[Image #1]", "thanks", "[Image #1]", "now ship it"];
        assert_eq!(cards(&sent, &all), [at(0, "old"), at(2, "new")]);
        assert_eq!(cards(&sent, &all[1..]), [at(1, "new")]);
        assert_eq!(cards(&sent, &all[..2]), [at(0, "old")]);
    }

    #[test]
    fn a_message_that_the_log_does_not_have_yet_gets_no_older_picture() {
        let sent = log(&[("look", &[]), ("[Image #1]", &["old"]), ("thanks", &[])]);
        let shown = ["look", "[Image #1]", "thanks", "[Image #1]"];
        assert_eq!(cards(&sent, &shown), [at(1, "old")]);
    }

    #[test]
    fn a_clear_starts_a_new_log() {
        let sent = log(&[("[Image #1]", &["new"])]);
        assert_eq!(cards(&sent, &["[Image #1]", "---", "[Image #1]"]), [at(2, "new")]);
        // The log of the earlier session still stands here.
        let sent = log(&[("hello", &[]), ("[Image #1]", &["old"])]);
        assert_eq!(cards(&sent, &["hello", "[Image #1]", "---", "[Image #1]"]), []);
    }

    #[test]
    fn a_message_with_a_text_that_is_not_known_agrees_with_each_message() {
        let mut sent = log(&[("[Image #1]", &["a"])]);
        sent.push_unknown();
        sent.push("[Image #1]", vec!["/pictures/b.png".to_owned()]);
        sent.push("done", Vec::new());
        assert_eq!(
            cards(&sent, &["[Image #1]", "long", "[Image #1]", "done"]),
            [at(0, "a"), at(2, "b")]
        );
    }

    #[test]
    fn a_command_is_not_a_message_but_a_file_path_is() {
        let sent = log(&[("/home/me/a.txt", &[]), ("[Image #1]", &["a"]), ("!ls", &[])]);
        assert_eq!(
            cards(&sent, &["/home/me/a.txt", "/model", "[Image #1]", "!ls"]),
            [at(2, "a")]
        );
        assert_eq!(cards(&sent, &["other", "/model", "[Image #1]"]), []);
    }

    #[test]
    fn a_picture_without_a_safe_image_path_gets_no_card() {
        for path in [
            "https://example.com/a.png",
            "a.png",
            "/pictures/a.txt",
            "/pictures/a\u{202e}.png",
        ] {
            let mut sent = SentPictures::default();
            sent.push("[Image #1]", vec![path.to_owned()]);
            assert_eq!(cards(&sent, &["[Image #1]"]), [], "{path}");
        }
    }

    #[test]
    fn paths_that_do_not_fit_the_markers_are_not_used() {
        assert!(!log(&[("[Image #1]", &["a", "b"])]).has_pictures());
        assert!(!log(&[("[Image #1] [Image #2]", &["a"])]).has_pictures());
        assert!(!log(&[("plain", &["a"])]).has_pictures());
    }

    #[test]
    fn an_old_log_keeps_the_newest_messages() {
        let mut sent = log(&[("[Image #1]", &["old"])]);
        for number in 0..SentPictures::MAX_MESSAGES {
            sent.push(&format!("message {number}"), Vec::new());
        }
        assert!(!sent.has_pictures());
        assert_eq!(sent.messages.len(), SentPictures::MAX_MESSAGES);
        sent.push("[Image #1]", vec!["/pictures/new.png".to_owned()]);
        assert_eq!(cards(&sent, &["message 255", "[Image #1]"]), [at(1, "new")]);
    }
}
