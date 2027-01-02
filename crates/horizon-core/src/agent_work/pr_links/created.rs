//! Match a successful terminal result to its own PR creation call.
//! The incremental scan retains only bounded IDs or step numbers between records.

use serde_json::Value;

use super::{LinkedPullRequest, parse_github_pr_url, parse_pr_link_record, parse_timestamp_ms};
use crate::PanelKind;

const MAX_PENDING: usize = 16;
const MAX_CALL_ID_BYTES: usize = 256;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PrCreations {
    calls: Vec<String>,
    steps: Vec<u64>,
}

impl PrCreations {
    pub(crate) fn pending(&self) -> bool {
        !self.calls.is_empty() || !self.steps.is_empty()
    }

    pub(crate) fn observe(&mut self, kind: PanelKind, record: &Value) -> Option<LinkedPullRequest> {
        let output = match kind {
            PanelKind::Claude => return parse_pr_link_record(record),
            PanelKind::Agy => self.agy(record)?,
            PanelKind::Codex => self.codex(record)?,
            PanelKind::Pi => self.pi(record)?,
            PanelKind::Grok => self.grok(record)?,
            _ => return None,
        };
        let mut urls = output.lines().map(str::trim).filter_map(created_pr_url);
        let (repository, number) = urls.next()?;
        if urls.next().is_some() {
            return None;
        }
        let time_key = if kind == PanelKind::Agy {
            "created_at"
        } else {
            "timestamp"
        };
        Some(LinkedPullRequest {
            repository: repository.to_owned(),
            number,
            linked_at_ms: parse_timestamp_ms(&record[time_key]),
        })
    }

    fn remember(&mut self, id: &Value, command: Option<&str>) {
        let Some(id) = id.as_str().filter(|s| (1..=MAX_CALL_ID_BYTES).contains(&s.len())) else {
            return;
        };
        self.calls.retain(|call| call != id);
        if command.is_some_and(runs_create) {
            self.push_call(id);
        }
    }

    fn make_room(&mut self) {
        if self.calls.len() + self.steps.len() >= MAX_PENDING {
            // A planner batch can overlap older background tasks.
            if self.calls.is_empty() {
                self.steps.remove(0);
            } else {
                self.calls.remove(0);
            }
        }
    }

    fn push_call(&mut self, id: &str) {
        self.make_room();
        self.calls.push(id.to_owned());
    }

    fn take(&mut self, id: &Value) -> Option<()> {
        self.take_id(id.as_str()?)
    }

    fn take_id(&mut self, id: &str) -> Option<()> {
        let index = self.calls.iter().position(|call| call == id)?;
        self.calls.swap_remove(index);
        Some(())
    }

    fn agy<'a>(&mut self, record: &'a Value) -> Option<&'a str> {
        if record["type"] == "SYSTEM_MESSAGE" {
            return self.agy_completion(record);
        }
        if record["type"] == "PLANNER_RESPONSE" {
            self.steps.clear();
            if record["source"] == "MODEL" && record["status"] == "DONE" {
                let step = record["step_index"].as_u64()?;
                for (delta, call) in (1_u64..).zip(record["tool_calls"].as_array()?) {
                    if call["name"] == "run_command"
                        && call["args"]["CommandLine"].as_str().is_some_and(runs_create)
                        && let Some(number) = step.checked_add(delta)
                    {
                        self.make_room();
                        self.steps.push(number);
                        if self.steps.len() == MAX_PENDING {
                            break;
                        }
                    }
                }
            }
            return None;
        }
        let step = record["step_index"].as_u64()?;
        let index = self.steps.iter().position(|&s| s == step)?;
        self.steps.swap_remove(index);
        if record["type"] != "GENERIC" || record["source"] != "MODEL" {
            return None;
        }
        let content = record["content"].as_str()?;
        if record["status"] == "RUNNING" {
            let id = background_task_id(content)?;
            self.calls.retain(|call| call != id);
            self.push_call(id);
            return None;
        }
        if record["status"] != "DONE" || record["exit_code"].as_i64() != Some(0) {
            return None;
        }
        let (header, output) = content.split_once("\nCommand output:\n")?;
        header
            .trim_end()
            .ends_with("Command exited with code 0.")
            .then_some(output)
    }

    // A long-running command finishes in a separate system record, possibly after the next model call.
    fn agy_completion<'a>(&mut self, record: &'a Value) -> Option<&'a str> {
        if record["source"] != "SYSTEM" || record["status"] != "DONE" {
            return None;
        }
        let (_, block) = record["content"].as_str()?.split_once("\n<SYSTEM_MESSAGE>\n")?;
        let (header, body) = block.split_once('\n')?;
        let mut fields = header.strip_prefix("[Message] timestamp=")?.split_ascii_whitespace();
        fields.next()?;
        let id = fields.next()?.strip_prefix("sender=")?;
        fields.next()?.strip_prefix("priority=")?;
        self.take_id(id)?;
        let body = body.trim_end().strip_suffix("</SYSTEM_MESSAGE>")?;
        let (status, output) = body.split_once("\nCommand output:\n")?;
        let mut lines = status.trim_end().lines().rev();
        if lines.next()? != "Command exited with code 0."
            || !lines.next()?.starts_with("Duration: ")
            || lines.any(|line| line.starts_with("Command exited with code "))
            || body.contains("<SYSTEM_MESSAGE>")
        {
            return None;
        }
        Some(output)
    }

    fn codex<'a>(&mut self, record: &'a Value) -> Option<&'a str> {
        let payload = &record["payload"];
        match (record["type"].as_str()?, payload["type"].as_str()?) {
            ("event_msg", "exec_command_end") => codex_create_output(payload, "stdout"),
            ("event_msg", "item_completed") => {
                let item = &payload["item"];
                if item["type"] != "CommandExecution"
                    || item["source"] != "unified_exec_startup"
                    || item["status"] != "completed"
                {
                    return None;
                }
                codex_create_output(item, "aggregated_output")
            }
            ("response_item", "function_call") => {
                let args = command_args(payload, "exec_command");
                self.remember(&payload["call_id"], args["cmd"].as_str());
                None
            }
            ("response_item", "function_call_output") => {
                self.take(&payload["call_id"])?;
                let (header, output) = payload["output"].as_str()?.split_once("\nOutput:\n")?;
                header
                    .lines()
                    .any(|line| line == "Process exited with code 0")
                    .then_some(output)
            }
            _ => None,
        }
    }

    fn pi<'a>(&mut self, record: &'a Value) -> Option<&'a str> {
        if record["type"] != "message" {
            return None;
        }
        let message = &record["message"];
        match message["role"].as_str()? {
            "assistant" => {
                for call in message["content"].as_array()? {
                    if call["type"] == "toolCall" {
                        let command = (call["name"] == "bash").then(|| &call["arguments"]["command"]);
                        self.remember(&call["id"], command.and_then(Value::as_str));
                    }
                }
                None
            }
            "toolResult" => {
                self.take(&message["toolCallId"])?;
                let [part] = message["content"].as_array()?.as_slice() else {
                    return None;
                };
                if message["toolName"] != "bash"
                    || message["isError"].as_bool() != Some(false)
                    || part["type"] != "text"
                {
                    return None;
                }
                part["text"].as_str()
            }
            _ => None,
        }
    }

    fn grok<'a>(&mut self, record: &'a Value) -> Option<&'a str> {
        match record["type"].as_str()? {
            "assistant" => {
                for call in record["tool_calls"].as_array()? {
                    let args = command_args(call, "run_terminal_command");
                    self.remember(&call["id"], args["command"].as_str());
                }
                None
            }
            "tool_result" => {
                self.take(&record["tool_call_id"])?;
                record["content"].as_str()?.strip_prefix("exit: 0\n")
            }
            _ => None,
        }
    }
}

fn codex_create_output<'a>(item: &'a Value, output_field: &str) -> Option<&'a str> {
    let [shell, flags, command] = item["command"].as_array()?.as_slice() else {
        return None;
    };
    if item["exit_code"].as_i64() != Some(0)
        || !matches!(shell.as_str()?.rsplit('/').next()?, "bash" | "sh" | "zsh")
        || !matches!(flags.as_str()?, "-lc" | "-c")
        || !runs_create(command.as_str()?)
    {
        return None;
    }
    item[output_field].as_str()
}

fn background_task_id(content: &str) -> Option<&str> {
    let id = content
        .lines()
        .nth(1)?
        .strip_prefix("Tool is running as a background task with task id: ")?;
    let (session, number) = id.split_once("/task-")?;
    (id.len() <= MAX_CALL_ID_BYTES
        && session.len() == 36
        && uuid::Uuid::try_parse(session).is_ok()
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit()))
    .then_some(id)
}

fn command_args(call: &Value, name: &str) -> Value {
    if call["name"] == name
        && let Some(args) = call["arguments"].as_str().filter(|args| args.contains("pr"))
    {
        return serde_json::from_str(args).unwrap_or_default();
    }
    Value::Null
}

fn created_pr_url(line: &str) -> Option<(&str, u64)> {
    if line.contains(['?', '#']) || !line.as_bytes().last()?.is_ascii_digit() {
        return None;
    }
    parse_github_pr_url(line)
}

// An earlier command can write the PR body. Its here-document is data,
// including any sample commands. Accept one literal delimiter on its own.
fn after_document(input: &str, pos: usize) -> Option<usize> {
    let (header, body) = input[pos..].strip_prefix("<<")?.split_once('\n')?;
    let header = header.trim();
    let delimiter = match header.chars().next()? {
        quote @ ('\'' | '"') => header.strip_prefix(quote)?.strip_suffix(quote)?,
        _ => header,
    };
    if delimiter.is_empty() || !delimiter.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return None;
    }
    let mut end = input.len() - body.len();
    for line in body.split_inclusive('\n') {
        end += line.len();
        if line.strip_suffix('\n') == Some(delimiter) {
            return Some(end);
        }
    }
    None
}

// Skip a simple argument such as "$(git branch --show-current)". Nested
// shell syntax is ambiguous. Stop before it can create a command boundary.
fn skip_argument(chars: &mut impl Iterator<Item = (usize, char)>) -> bool {
    for (_, ch) in chars {
        if ch == ')' {
            return true;
        }
        if !ch.is_ascii_alphanumeric() && !matches!(ch, ' ' | '/' | '.' | '_' | '-' | ':') {
            return false;
        }
    }
    false
}

// Accept simple commands or an && sequence. Pipelines and fallbacks
// can hide the exit status of the create command. Never run the text.
fn runs_create(input: &str) -> bool {
    if !input.contains("create") {
        return false;
    }
    let input = input.trim();
    let mut quote = None;
    let mut start = 0;
    let mut chars = input.char_indices().peekable();
    let mut found = false;
    while let Some((pos, ch)) = chars.next() {
        if quote == Some('\'') && ch != '\'' {
            continue;
        }
        if quote == Some(ch) {
            quote = None;
        } else if ch == '\\' {
            chars.next();
        } else if ch == '`' {
            return false;
        } else if ch == '$' && chars.next_if(|&(_, c)| c == '(').is_some() {
            if !skip_argument(&mut chars) {
                return false;
            }
        } else if quote.is_none() {
            match ch {
                '"' | '\'' => quote = Some(ch),
                '&' if chars.next_if(|&(_, c)| c == '&').is_some() => {
                    let command = &input[start..pos];
                    if is_create(command) {
                        if found {
                            return false;
                        }
                        found = true;
                    }
                    start = pos + 2;
                }
                '<' if !found && !is_create(&input[start..pos]) => {
                    let Some(end) = after_document(input, pos) else {
                        return false;
                    };
                    while chars.next_if(|&(i, _)| i < end).is_some() {}
                    start = end;
                }
                ';' | '\n' if !found && !is_create(&input[start..pos]) => start = pos + 1,
                '|' | '&' | ';' | '\n' | '#' | '(' | ')' | '<' => return false,
                _ => {}
            }
        }
    }
    quote.is_none() && (found ^ is_create(&input[start..]))
}

fn is_create(segment: &str) -> bool {
    let mut words = segment.split_ascii_whitespace();
    words.next() == Some("gh")
        && words.next() == Some("pr")
        && words.next() == Some("create")
        && !segment.contains('>')
        && !segment.contains("--dry-run")
        && !segment.contains("--web")
        && !segment.contains("--help")
        && !words.any(|word| matches!(word, "-w" | "-h"))
}
