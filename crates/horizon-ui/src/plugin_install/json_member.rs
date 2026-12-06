//! Changes one member or one array element of a JSON text and keeps every
//! other byte of the text, so the formatting, order and other entries that
//! people and other tools wrote stay as they were.
//!
//! A path names the nested objects from the top-level object, one key each.

use std::io;
use std::ops::Range;

use serde_json::Value;

/// One `"key": value` member or one array element, as byte offsets.
struct Item {
    key: Option<String>,
    start: usize,
    value_start: usize,
    end: usize,
}

/// An object or an array in the text: its brackets and its items.
struct Container {
    open: usize,
    close: usize,
    items: Vec<Item>,
}

/// The text after [`remove`] or [`pop`].
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Removal {
    /// There is no such entry.
    Absent,
    /// The text without the entry.
    Left(String),
    /// The text holds nothing but an empty object after the removal.
    Empty,
}

/// Sets the member `key` of the object at `path` to `value`. Returns `None`
/// when the member already holds an equal value. A missing text becomes a new
/// object; the objects of `path` must exist.
pub(super) fn set(text: Option<&str>, path: &[&str], key: &str, value: &Value) -> io::Result<Option<String>> {
    let Some(text) = text else {
        if !path.is_empty() {
            return Err(invalid("the JSON object of the path is missing"));
        }
        return Ok(Some(format!("{{\n  {}: {}\n}}\n", quoted(key)?, render(value, "  ")?)));
    };
    let object = container_at(text, path, b'{')?.ok_or_else(|| invalid("the JSON object of the path is missing"))?;
    if let Some(member) = only_member(&object, key)? {
        if &parse_value(text, member.value_start..member.end)? == value {
            return Ok(None);
        }
        let indent = line_indent(text, member.start);
        let mut updated = text.to_owned();
        updated.replace_range(member.value_start..member.end, &render(value, &indent)?);
        return Ok(Some(updated));
    }
    let entry = |indent: &str| -> io::Result<String> { Ok(format!("{}: {}", quoted(key)?, render(value, indent)?)) };
    Ok(Some(insert_last(text, &object, entry)?))
}

/// Removes the member `key` of the object at `path`.
pub(super) fn remove(text: &str, path: &[&str], key: &str) -> io::Result<Removal> {
    let Some(object) = container_at(text, path, b'{')? else {
        return Ok(Removal::Absent);
    };
    let Some(member) = only_member(&object, key)? else {
        return Ok(Removal::Absent);
    };
    let index = object
        .items
        .iter()
        .position(|item| item.start == member.start)
        .unwrap_or_default();
    Ok(removed(text, &object, index))
}

/// The elements of the array at `path`, or `None` when there is no such array.
pub(super) fn elements(text: &str, path: &[&str]) -> io::Result<Option<Vec<Value>>> {
    let Some(array) = container_at(text, path, b'[')? else {
        return Ok(None);
    };
    array
        .items
        .iter()
        .map(|item| parse_value(text, item.value_start..item.end))
        .collect::<io::Result<_>>()
        .map(Some)
}

/// Adds `value` as the last element of the array at `path`.
pub(super) fn push(text: &str, path: &[&str], value: &Value) -> io::Result<String> {
    let array = container_at(text, path, b'[')?.ok_or_else(|| invalid("the JSON array of the path is missing"))?;
    insert_last(text, &array, |indent| render(value, indent))
}

/// Removes the last element of the array at `path`.
pub(super) fn pop(text: &str, path: &[&str]) -> io::Result<Removal> {
    let Some(array) = container_at(text, path, b'[')? else {
        return Ok(Removal::Absent);
    };
    match array.items.len().checked_sub(1) {
        Some(last) => Ok(removed(text, &array, last)),
        None => Ok(Removal::Absent),
    }
}

fn insert_last(text: &str, container: &Container, entry: impl Fn(&str) -> io::Result<String>) -> io::Result<String> {
    let mut updated = text.to_owned();
    if let (Some(first), Some(last)) = (container.items.first(), container.items.last()) {
        let indent = if starts_line(text, first.start) {
            line_indent(text, first.start)
        } else {
            format!("{}  ", line_indent(text, container.open))
        };
        updated.insert_str(last.end, &format!(",\n{indent}{}", entry(&indent)?));
    } else {
        let outer = line_indent(text, container.open);
        let inner = format!("{outer}  ");
        updated.replace_range(
            container.open + 1..container.close,
            &format!("\n{inner}{}\n{outer}", entry(&inner)?),
        );
    }
    Ok(updated)
}

fn removed(text: &str, container: &Container, index: usize) -> Removal {
    let item = &container.items[index];
    let range = match (index.checked_sub(1), container.items.get(index + 1)) {
        // Remove the comma before the entry together with the entry.
        (Some(previous), _) => container.items[previous].end..item.end,
        // Remove the entry, its comma and the space before the next entry.
        (None, Some(next)) => item.start..next.start,
        (None, None) => container.open + 1..container.close,
    };
    let mut updated = text.to_owned();
    updated.replace_range(range, "");
    if updated.trim() == "{}" {
        return Removal::Empty;
    }
    Removal::Left(updated)
}

fn only_member<'a>(object: &'a Container, key: &str) -> io::Result<Option<&'a Item>> {
    let mut found = object.items.iter().filter(|item| item.key.as_deref() == Some(key));
    let first = found.next();
    if found.next().is_some() {
        return Err(invalid("the JSON object names the member more than one time"));
    }
    Ok(first)
}

/// The container at `path` with the opening bracket `kind`, or `None` when a
/// member of the path is missing.
fn container_at(text: &str, path: &[&str], kind: u8) -> io::Result<Option<Container>> {
    if !matches!(
        serde_json::from_str::<Value>(text).map_err(|_| invalid("the file is not valid JSON"))?,
        Value::Object(_)
    ) {
        return Err(invalid("the file is not a JSON object"));
    }
    // The text is valid JSON, so the scan below needs no error paths.
    let bytes = text.as_bytes();
    let (walk, array_key) = if kind == b'[' {
        let (last, walk) = path.split_last().ok_or_else(|| invalid("a JSON array needs a path"))?;
        (walk, Some(*last))
    } else {
        (path, None)
    };
    let mut open = skip_space(bytes, 0);
    for key in walk {
        let object = scan(text, open)?;
        let Some(member) = only_member(&object, key)? else {
            return Ok(None);
        };
        if bytes.get(member.value_start) != Some(&b'{') {
            return Err(invalid("a JSON member of the path is not an object"));
        }
        open = member.value_start;
    }
    let object = scan(text, open)?;
    let Some(array_key) = array_key else {
        return Ok(Some(object));
    };
    let Some(member) = only_member(&object, array_key)? else {
        return Ok(None);
    };
    if bytes.get(member.value_start) != Some(&b'[') {
        return Err(invalid("a JSON member of the path is not an array"));
    }
    scan(text, member.value_start).map(Some)
}

fn scan(text: &str, open: usize) -> io::Result<Container> {
    let bytes = text.as_bytes();
    let is_object = bytes.get(open) == Some(&b'{');
    let mut items = Vec::new();
    let mut at = skip_space(bytes, open + 1);
    while !matches!(bytes.get(at), Some(b'}' | b']') | None) {
        let start = at;
        let (key, value_start) = if is_object {
            let key_end = string_end(bytes, at);
            let key = serde_json::from_str(&text[start..key_end]).map_err(|_| invalid("the file is not valid JSON"))?;
            (Some(key), skip_space(bytes, skip_space(bytes, key_end) + 1))
        } else {
            (None, at)
        };
        let end = value_end(bytes, value_start);
        items.push(Item {
            key,
            start,
            value_start,
            end,
        });
        at = skip_space(bytes, end);
        if bytes.get(at) == Some(&b',') {
            at = skip_space(bytes, at + 1);
        }
    }
    Ok(Container { open, close: at, items })
}

fn parse_value(text: &str, range: Range<usize>) -> io::Result<Value> {
    serde_json::from_str(&text[range]).map_err(|_| invalid("the JSON value cannot be read"))
}

fn skip_space(bytes: &[u8], mut at: usize) -> usize {
    while bytes
        .get(at)
        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
    {
        at += 1;
    }
    at
}

/// The offset after the closing quote of the string that starts at `at`.
fn string_end(bytes: &[u8], at: usize) -> usize {
    let mut index = at + 1;
    while let Some(byte) = bytes.get(index) {
        match byte {
            b'\\' => index += 2,
            b'"' => return index + 1,
            _ => index += 1,
        }
    }
    bytes.len()
}

fn value_end(bytes: &[u8], at: usize) -> usize {
    match bytes.get(at) {
        Some(b'"') => string_end(bytes, at),
        Some(b'{' | b'[') => {
            let mut depth = 0usize;
            let mut index = at;
            while let Some(byte) = bytes.get(index) {
                match byte {
                    b'"' => {
                        index = string_end(bytes, index);
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return index + 1;
                        }
                    }
                    _ => {}
                }
                index += 1;
            }
            bytes.len()
        }
        _ => {
            let mut index = at;
            while bytes
                .get(index)
                .is_some_and(|byte| !matches!(byte, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'))
            {
                index += 1;
            }
            index
        }
    }
}

/// Whether only spaces come before `at` on its line.
fn starts_line(text: &str, at: usize) -> bool {
    let line_start = text[..at].rfind('\n').map_or(0, |newline| newline + 1);
    text[line_start..at].bytes().all(|byte| byte == b' ' || byte == b'\t')
}

/// The spaces at the start of the line that holds `at`.
fn line_indent(text: &str, at: usize) -> String {
    let line_start = text[..at].rfind('\n').map_or(0, |newline| newline + 1);
    text[line_start..]
        .bytes()
        .take_while(|byte| *byte == b' ' || *byte == b'\t')
        .map(char::from)
        .collect()
}

fn render(value: &Value, indent: &str) -> io::Result<String> {
    let pretty = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    Ok(pretty.replace('\n', &format!("\n{indent}")))
}

fn quoted(key: &str) -> io::Result<String> {
    serde_json::to_string(key).map_err(io::Error::other)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KOMLA: &str = "{\n  \"komla\": {\n    \"Stop\": [{\"command\": \"k \\\"}\\\" stop\"}]\n  }\n}\n";

    fn value() -> Value {
        serde_json::json!({"Stop": [{"command": "h"}]})
    }

    #[test]
    fn a_new_member_follows_the_others_and_keeps_their_bytes() {
        let updated = set(Some(KOMLA), &[], "horizon", &value())
            .expect("set")
            .expect("changed");
        assert_eq!(
            updated,
            "{\n  \"komla\": {\n    \"Stop\": [{\"command\": \"k \\\"}\\\" stop\"}]\n  },\n  \"horizon\": {\n    \"Stop\": [\n      {\n        \"command\": \"h\"\n      }\n    ]\n  }\n}\n"
        );
        assert_eq!(
            set(Some(&updated), &[], "horizon", &value()).expect("set"),
            None,
            "no change"
        );
        assert_eq!(
            remove(&updated, &[], "horizon").expect("remove"),
            Removal::Left(KOMLA.to_owned())
        );
    }

    #[test]
    fn a_changed_member_is_replaced_in_place() {
        let text = "{\"horizon\": {\"old\": true}, \"other\": 1}";
        let updated = set(Some(text), &[], "horizon", &value())
            .expect("set")
            .expect("changed");
        assert!(updated.ends_with(", \"other\": 1}"), "{updated}");
        assert_eq!(
            serde_json::from_str::<Value>(&updated).expect("valid")["horizon"],
            value()
        );
        assert_eq!(
            remove(&updated, &[], "horizon").expect("remove"),
            Removal::Left("{\"other\": 1}".to_owned())
        );
    }

    #[test]
    fn a_missing_or_empty_file_gets_one_member_and_loses_it_again() {
        let created = set(None, &[], "horizon", &value()).expect("set").expect("created");
        assert_eq!(
            serde_json::from_str::<Value>(&created).expect("valid")["horizon"],
            value()
        );
        assert_eq!(remove(&created, &[], "horizon").expect("remove"), Removal::Empty);
        let from_empty = set(Some("{ }\n"), &[], "horizon", &value())
            .expect("set")
            .expect("changed");
        assert_eq!(
            serde_json::from_str::<Value>(&from_empty).expect("valid")["horizon"],
            value()
        );
        assert_eq!(
            remove("{\"other\": [1, {\"a\": \"]\"}]}", &[], "horizon").expect("remove"),
            Removal::Absent
        );
    }

    #[test]
    fn nested_members_and_array_elements_keep_the_other_bytes() {
        let text = "{\n  \"hooks\": {\n    \"Stop\": [\n      {\"hooks\": [{\"command\": \"other\"}]}\n    ]\n  }\n}\n";
        let group = serde_json::json!({"hooks": [{"command": "h"}]});
        let pushed = push(text, &["hooks", "Stop"], &group).expect("push");
        assert!(
            pushed.starts_with(
                "{\n  \"hooks\": {\n    \"Stop\": [\n      {\"hooks\": [{\"command\": \"other\"}]},\n      {\n"
            ),
            "{pushed}"
        );
        let stop = elements(&pushed, &["hooks", "Stop"]).expect("read").expect("array");
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[1], group);
        assert_eq!(
            pop(&pushed, &["hooks", "Stop"]).expect("pop"),
            Removal::Left(text.to_owned())
        );

        let added = set(Some(text), &["hooks"], "PostToolUse", &serde_json::json!([group]))
            .expect("set")
            .expect("changed");
        assert_eq!(
            serde_json::from_str::<Value>(&added).expect("valid")["hooks"]["PostToolUse"][0],
            group
        );
        assert_eq!(
            remove(&added, &["hooks"], "PostToolUse").expect("remove"),
            Removal::Left(text.to_owned())
        );
        assert_eq!(elements(text, &["hooks", "Missing"]).expect("read"), None);
        assert_eq!(elements(text, &["missing", "Stop"]).expect("read"), None);
        assert!(push(text, &["hooks", "Missing"], &group).is_err());
    }

    #[test]
    fn an_only_element_and_an_empty_nested_object_round_trip() {
        let text = "{\"hooks\": {}}";
        let group = serde_json::json!({"hooks": []});
        let added = set(Some(text), &["hooks"], "Stop", &serde_json::json!([group]))
            .expect("set")
            .expect("changed");
        assert_eq!(
            serde_json::from_str::<Value>(&added).expect("valid"),
            serde_json::json!({"hooks": {"Stop": [group]}})
        );
        let popped = pop(&added, &["hooks", "Stop"]).expect("pop");
        let Removal::Left(popped) = popped else {
            panic!("an empty array stays");
        };
        assert_eq!(
            serde_json::from_str::<Value>(&popped).expect("valid"),
            serde_json::json!({"hooks": {"Stop": []}})
        );
        assert_eq!(pop(&popped, &["hooks", "Stop"]).expect("pop"), Removal::Absent);
    }

    #[test]
    fn invalid_and_ambiguous_files_are_refused() {
        assert!(set(Some("{"), &[], "horizon", &value()).is_err());
        assert!(set(Some("[1]"), &[], "horizon", &value()).is_err());
        assert!(set(Some("{\"horizon\": 1, \"horizon\": 2}"), &[], "horizon", &value()).is_err());
        assert!(remove("{\"horizon\": 1, \"horizon\": 2}", &[], "horizon").is_err());
        assert!(remove("not json", &[], "horizon").is_err());
        assert!(elements("{\"hooks\": []}", &["hooks", "Stop"]).is_err());
        assert!(set(None, &["hooks"], "Stop", &value()).is_err());
    }
}
