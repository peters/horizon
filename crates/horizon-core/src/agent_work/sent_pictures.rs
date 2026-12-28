//! Reads which picture files a person sent, from the session log of Claude Code or Codex.
//!
//! The terminal shows only `[Image #n]`. Claude Code writes the path in a small record after the
//! message, and Codex writes it in the item of the message.

use std::sync::Arc;

use horizon_conversation::SentPictures;
use serde_json::Value;

use super::brief::extract_claude_user_text;
use super::person_text::person_text;
use super::prompt_detail::{JsonPrefixScanner, JsonPrefixValue};

const CLAUDE_SOURCE_START: &str = "[Image: source: ";
/// Claude Code writes its own notes about a stopped turn as a message of the person.
const CLAUDE_INTERRUPT_START: &str = "[Request interrupted";

/// The sent messages that the scan of one session log found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SentPictureLog {
    sent: Arc<SentPictures>,
    /// The record of the newest message. The scan can read the last line of a log two times.
    last_record: Option<String>,
    /// The Claude prompt of the newest message, which its picture record names too.
    last_prompt: Option<String>,
}

/// Whether a line can hold a message of a person or the pictures of one.
pub(super) fn line_may_hold_sent_message(bytes: &[u8]) -> bool {
    [
        br#""type":"user""#.as_slice(),
        br#""UserMessage""#,
        br#""queued_command""#,
    ]
    .iter()
    .any(|needle| bytes.windows(needle.len()).any(|window| window == *needle))
}

impl SentPictureLog {
    /// The messages, when one of them has a picture.
    pub(super) fn pictures(&self) -> Option<Arc<SentPictures>> {
        self.sent.has_pictures().then(|| Arc::clone(&self.sent))
    }

    pub(super) fn apply(&mut self, record: &Value) {
        match record.get("type").and_then(Value::as_str) {
            Some("user") => self.apply_claude_user(record),
            Some("attachment") => self.apply_claude_queued(record),
            Some("event_msg") => self.apply_codex_item(record),
            _ => {}
        }
    }

    fn apply_claude_user(&mut self, record: &Value) {
        let content = record.pointer("/message/content");
        let prompt = text_at(record, "/promptId");
        if is_true(record, "/isMeta") {
            let paths = claude_source_paths(content);
            if !paths.is_empty() && prompt.is_some() && prompt == self.last_prompt.as_deref() {
                Arc::make_mut(&mut self.sent).set_last_paths(paths);
            }
            return;
        }
        if is_true(record, "/isCompactSummary") || is_true(record, "/isVisibleInTranscriptOnly") {
            return;
        }
        let Some(text) = extract_claude_user_text(record).filter(|text| !text.starts_with(CLAUDE_INTERRUPT_START))
        else {
            return;
        };
        if self.is_new_record(text_at(record, "/uuid")) {
            self.last_prompt = prompt.map(str::to_owned);
            Arc::make_mut(&mut self.sent).push(&text, Vec::new());
        }
    }

    /// A message that the person sent while Claude Code worked.
    fn apply_claude_queued(&mut self, record: &Value) {
        let is_from_person = text_at(record, "/attachment/type") == Some("queued_command")
            && text_at(record, "/attachment/commandMode").is_none_or(|mode| mode == "prompt")
            && text_at(record, "/attachment/origin/kind").is_none_or(|kind| kind == "human")
            && !is_true(record, "/attachment/isMeta");
        let prompt = record.pointer("/attachment/prompt");
        let text = match prompt {
            Some(Value::String(text)) => Some(text.as_str()),
            Some(Value::Array(blocks)) => blocks.iter().find_map(|block| text_at(block, "/text")),
            _ => None,
        };
        let Some(text) = text.filter(|_| is_from_person).and_then(person_text) else {
            return;
        };
        if self.is_new_record(text_at(record, "/uuid")) {
            self.last_prompt = None;
            Arc::make_mut(&mut self.sent).push(&text, Vec::new());
        }
    }

    fn apply_codex_item(&mut self, record: &Value) {
        if text_at(record, "/payload/type") != Some("item_completed")
            || text_at(record, "/payload/item/type") != Some("UserMessage")
        {
            return;
        }
        let Some(content) = record.pointer("/payload/item/content").and_then(Value::as_array) else {
            return;
        };
        let part = |kind: &'static str, field: &'static str| {
            content
                .iter()
                .filter(move |part| text_at(part, "/type") == Some(kind))
                .filter_map(move |part| text_at(part, field))
        };
        let paths: Vec<String> = part("local_image", "/path").map(str::to_owned).collect();
        let text = part("text", "/text").collect::<Vec<_>>().join("\n");
        let text = person_text(&text);
        if text.is_none() && paths.is_empty() {
            return;
        }
        if self.is_new_record(text_at(record, "/payload/item/id")) {
            Arc::make_mut(&mut self.sent).push(text.as_deref().unwrap_or_default(), paths);
        }
    }

    /// Reads the start of a line that is too long to parse. A picture makes the record of a Claude
    /// message that long, and its text comes before the picture.
    pub(super) fn apply_oversized(&mut self, prefix: &[u8]) {
        let mut scanner = JsonPrefixScanner::new(prefix);
        let mut is_user = false;
        let mut prompt = None;
        while let Some((key, value)) = scanner.next_pair() {
            match (key, value) {
                ("isSidechain" | "isMeta", JsonPrefixValue::Bool(true))
                | ("type", JsonPrefixValue::Str("tool_result" | "attachment"))
                | ("role", JsonPrefixValue::Str("assistant")) => return,
                ("promptId", JsonPrefixValue::Str(id)) => prompt = Some(id.to_owned()),
                ("type", JsonPrefixValue::Str("user")) => is_user = true,
                ("text", JsonPrefixValue::Str(raw)) if is_user => {
                    // The scanner keeps the JSON escapes.
                    let text = serde_json::from_str::<String>(&format!("\"{raw}\"")).unwrap_or_default();
                    if let Some(text) = person_text(&text) {
                        self.last_record = None;
                        self.last_prompt = prompt;
                        Arc::make_mut(&mut self.sent).push(&text, Vec::new());
                    }
                    return;
                }
                _ => {}
            }
        }
        if is_user {
            self.last_record = None;
            self.last_prompt = None;
            Arc::make_mut(&mut self.sent).push_unknown();
        }
    }

    fn is_new_record(&mut self, id: Option<&str>) -> bool {
        if id.is_some() && id == self.last_record.as_deref() {
            return false;
        }
        self.last_record = id.map(str::to_owned);
        true
    }
}

fn claude_source_paths(content: Option<&Value>) -> Vec<String> {
    let blocks = content.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    blocks
        .iter()
        .filter_map(|block| text_at(block, "/text"))
        .filter_map(|text| text.trim().strip_prefix(CLAUDE_SOURCE_START)?.strip_suffix(']'))
        .map(str::to_owned)
        .collect()
}

fn text_at<'a>(record: &'a Value, pointer: &str) -> Option<&'a str> {
    record.pointer(pointer).and_then(Value::as_str)
}

fn is_true(record: &Value, pointer: &str) -> bool {
    record.pointer(pointer).and_then(Value::as_bool) == Some(true)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};
    use serde_json::json;
    use tempfile::NamedTempFile;

    use super::super::repository::{JsonlGitScanState, MAX_JSONL_LINE_BYTES, scan_jsonl_session_facts};
    use super::*;

    struct Log {
        file: NamedTempFile,
        state: JsonlGitScanState,
    }

    impl Log {
        fn new() -> Self {
            Self {
                file: NamedTempFile::new().expect("temp file"),
                state: JsonlGitScanState::default(),
            }
        }

        fn add(&mut self, record: &str) -> Option<Arc<SentPictures>> {
            writeln!(self.file, "{record}").expect("write");
            self.scan()
        }

        fn scan(&mut self) -> Option<Arc<SentPictures>> {
            self.file.flush().expect("flush");
            let facts = scan_jsonl_session_facts(self.file.path(), &mut self.state).expect("scan");
            facts.sent_pictures
        }
    }

    /// The paths that a screen with these messages gets.
    fn paths(sent: Option<&Arc<SentPictures>>, messages: &[&str]) -> Vec<String> {
        let Some(sent) = sent else { return Vec::new() };
        let blocks = (0u64..).zip(messages).map(|(line, text)| {
            let text = Inline {
                text: (*text).to_owned(),
                style: InlineStyle::NONE,
                link: None,
            };
            Block {
                id: BlockId::new(line),
                body: BlockBody::Person(vec![Node::Paragraph(vec![text])]),
            }
        });
        let mut document = ConversationDocument {
            blocks: blocks.collect(),
            ..ConversationDocument::default()
        };
        sent.add_to(&mut document)
            .into_iter()
            .flat_map(|cards| cards.paths)
            .collect()
    }

    /// Keys in the order of Claude Code, which `json!` does not keep.
    fn claude_message(id: &str, text: &str, picture_bytes: usize) -> String {
        let text = serde_json::to_string(text).expect("text");
        format!(
            r#"{{"parentUuid":null,"isSidechain":false,"promptId":"p-{id}","type":"user","message":{{"role":"user","content":[{{"type":"text","text":{text}}},{{"type":"image","source":{{"type":"base64","data":"{}"}}}}]}},"uuid":"{id}"}}"#,
            "A".repeat(picture_bytes)
        )
    }

    fn claude_source(id: &str, paths: &[&str]) -> String {
        let content: Vec<Value> = paths
            .iter()
            .map(|path| json!({"type": "text", "text": format!("[Image: source: {path}]")}))
            .collect();
        json!({"type": "user", "isMeta": true, "turnCompanion": true, "promptId": format!("p-{id}"),
            "message": {"role": "user", "content": content}, "uuid": format!("{id}-source")})
        .to_string()
    }

    #[test]
    fn claude_names_the_picture_in_a_record_after_the_message() {
        // A real picture makes the line too long to parse. A small one does not.
        for bytes in [10, MAX_JSONL_LINE_BYTES + 10] {
            let mut log = Log::new();
            assert_eq!(
                log.add(&claude_message("1", "[Image #1] what is \"this\"?", bytes)),
                None
            );
            let other = json!({"type": "attachment", "attachment": {"type": "todo"}, "uuid": "x"});
            assert_eq!(log.add(&other.to_string()), None);
            let sent = log.add(&claude_source("1", &["/up/a.png"]));
            assert_eq!(
                paths(sent.as_ref(), &["[Image #1] what is \"this\"?"]),
                ["/up/a.png"],
                "{bytes}"
            );
        }
    }

    #[test]
    fn claude_pictures_of_another_prompt_are_not_used() {
        let mut log = Log::new();
        log.add(&claude_message("1", "[Image #1]", 10));
        assert_eq!(log.add(&claude_source("2", &["/up/a.png"])), None);
        assert_eq!(log.add(&claude_source("1", &["/up/a.png", "/up/b.png"])), None);
    }

    #[test]
    fn claude_records_that_the_person_did_not_write_are_not_messages() {
        let mut log = Log::new();
        log.add(&claude_message("1", "[Image #1]", 10));
        log.add(&claude_source("1", &["/up/a.png"]));
        for record in [
            json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "ok"}]}, "uuid": "2"}),
            json!({"type": "user", "message": {"content": "[Request interrupted by user]"}, "uuid": "3"}),
            json!({"type": "user", "isCompactSummary": true, "message": {"content": "summary"}, "uuid": "4"}),
            json!({"type": "user", "isSidechain": true, "message": {"content": "brief"}, "uuid": "5"}),
            json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": "from an agent",
                "commandMode": "prompt", "origin": {"kind": "peer"}}, "uuid": "6"}),
        ] {
            log.add(&record.to_string());
        }
        let queued = json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": "and now",
            "commandMode": "prompt", "origin": {"kind": "human"}}, "uuid": "7"});
        let sent = log.add(&queued.to_string());
        assert_eq!(paths(sent.as_ref(), &["[Image #1]", "and now"]), ["/up/a.png"]);
        assert_eq!(
            paths(sent.as_ref(), &["[Image #1]", "not in the log"]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_long_claude_message_that_is_cut_is_a_message_that_is_not_known() {
        let mut log = Log::new();
        log.add(&claude_message("1", &"word ".repeat(MAX_JSONL_LINE_BYTES), 10));
        log.add(&claude_message("2", "[Image #1]", 10));
        let sent = log.add(&claude_source("2", &["/up/a.png"]));
        assert_eq!(paths(sent.as_ref(), &["word word", "[Image #1]"]), ["/up/a.png"]);
    }

    #[test]
    fn a_long_record_of_the_agent_is_not_a_message() {
        let mut log = Log::new();
        log.add(&claude_message("1", "[Image #1]", 10));
        log.add(&claude_source("1", &["/up/a.png"]));
        let input = "x".repeat(MAX_JSONL_LINE_BYTES);
        log.add(&format!(
            r#"{{"isSidechain":false,"message":{{"role":"assistant","content":[{{"type":"tool_use","input":{{"type":"user","text":"no","pad":"{input}"}}}}]}},"type":"assistant","uuid":"2"}}"#
        ));
        let sent = log.add(&claude_message("3", "thanks", 10));
        assert_eq!(paths(sent.as_ref(), &["[Image #1]", "thanks"]), ["/up/a.png"]);
        assert_eq!(paths(sent.as_ref(), &["[Image #1]", "no"]), Vec::<String>::new());
    }

    fn codex_message(id: &str, text: &str, paths: &[&str]) -> String {
        let mut content: Vec<Value> = (paths.iter())
            .map(|path| json!({"type": "local_image", "path": path}))
            .collect();
        content.push(json!({"type": "text", "text": text, "text_elements": []}));
        json!({"type": "event_msg", "payload": {"type": "item_completed",
            "item": {"type": "UserMessage", "id": id, "content": content}}})
        .to_string()
    }

    #[test]
    fn codex_names_the_pictures_in_the_message() {
        let mut log = Log::new();
        assert_eq!(log.add(&codex_message("1", "hello", &[])), None);
        log.add(&codex_message(
            "2",
            "[Image #1] [Image #2] compare",
            &["/up/a.png", "/up/b.png"],
        ));
        let sent = log.add(&codex_message("3", "[Image #1] and this", &["/up/c.png"]));
        let shown = ["hello", "[Image #1] [Image #2] compare", "[Image #1] and this"];
        assert_eq!(paths(sent.as_ref(), &shown), ["/up/a.png", "/up/b.png", "/up/c.png"]);
    }

    #[test]
    fn a_last_line_that_is_read_again_is_one_message() {
        let mut log = Log::new();
        write!(log.file, "{}", codex_message("1", "[Image #1]", &["/up/a.png"])).expect("write");
        let first = log.scan();
        writeln!(log.file).expect("write");
        let second = log.scan();
        assert_eq!(paths(second.as_ref(), &["[Image #1]"]), ["/up/a.png"]);
        assert!(first.is_none() || first == second);
    }
}
