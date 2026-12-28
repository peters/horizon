//! Shell command matching for `gh pr create` invocations.

use serde_json::Value;

use super::super::prompt_detail::extract_command_value;

/// Command substitutions inside double quotes nest at most this deep. A deeper one is ordinary quoted text.
const MAX_SUBSTITUTION_DEPTH: usize = 8;

/// Shell words that can stand before the first word of a simple command.
const COMMAND_PREFIXES: [&str; 9] = ["if", "then", "elif", "else", "while", "until", "do", "!", "time"];

pub(super) fn tool_input_runs_gh_pr_create(input: &Value) -> bool {
    match input {
        Value::Object(map) => map
            .get("command")
            .or_else(|| map.get("cmd"))
            .is_some_and(command_value_runs_gh_pr_create),
        Value::String(cmd) => command_runs_gh_pr_create(cmd),
        _ => false,
    }
}

pub(super) fn command_value_runs_gh_pr_create(value: &Value) -> bool {
    match value {
        Value::String(cmd) => command_runs_gh_pr_create(cmd),
        Value::Array(items) => {
            let parts: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
            if parts.len() == 3
                && matches!(parts[0], "bash" | "sh" | "zsh" | "/bin/bash" | "/bin/sh" | "/bin/zsh")
                && matches!(parts[1], "-c" | "-lc")
            {
                return command_runs_gh_pr_create(parts[2]);
            }
            if parts.is_empty() {
                return false;
            }
            let words: Vec<ShellWord> = parts
                .into_iter()
                .map(|part| ShellWord {
                    text: part.to_owned(),
                    ..ShellWord::default()
                })
                .collect();
            simple_command_runs_gh_pr_create(&words)
        }
        _ => extract_command_value(value).is_some_and(|cmd| command_runs_gh_pr_create(&cmd)),
    }
}

#[derive(Debug, Default)]
struct ShellWord {
    text: String,
    has_quotes: bool,
    starts_quoted: bool,
    /// A command substitution inside the quotes of this word runs `gh pr create`.
    runs_gh_pr_create: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum CommandScan {
    RunsGhPrCreate,
    /// No match up to this byte offset.
    Ended(usize),
}

/// Checks whether a shell command string invokes `gh pr create` as unquoted
/// command words (with options allowed between them, excluding `--help`/`-h`,
/// quoted text, comments, and heredoc bodies). A command substitution inside
/// double quotes is a command of its own.
#[must_use]
pub(super) fn command_runs_gh_pr_create(command: &str) -> bool {
    if !command.contains("gh") || !command.contains("pr") || !command.contains("create") {
        return false;
    }
    scan_commands(command, 0, 0) == CommandScan::RunsGhPrCreate
}

/// Reads commands from `pos`. With a `depth` above zero, the scan ends after the `)` that closes the substitution.
fn scan_commands(command: &str, mut pos: usize, depth: usize) -> CommandScan {
    let bytes = command.as_bytes();
    let mut open_groups = 0usize;
    let mut words: Vec<ShellWord> = Vec::new();
    let mut pending_heredocs: Vec<String> = Vec::new();

    while pos < bytes.len() {
        if matches!(bytes[pos], b' ' | b'\t' | b'\r') {
            pos += 1;
            continue;
        }
        if bytes[pos..].starts_with(b"\\\n") {
            pos += 2;
            continue;
        }
        let b = bytes[pos];
        if b == b'\n' {
            if simple_command_runs_gh_pr_create(&words) {
                return CommandScan::RunsGhPrCreate;
            }
            words.clear();
            pos += 1;
            if !pending_heredocs.is_empty() {
                pos = skip_heredoc_bodies(command, pos, &pending_heredocs);
                pending_heredocs.clear();
            }
            continue;
        }
        if b == b'#' {
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        if matches!(b, b';' | b'|' | b'&' | b'(' | b')' | b'{' | b'}') {
            if simple_command_runs_gh_pr_create(&words) {
                return CommandScan::RunsGhPrCreate;
            }
            words.clear();
            pos += 1;
            match b {
                b'(' => open_groups += 1,
                b')' if open_groups > 0 => open_groups -= 1,
                b')' if depth > 0 => return CommandScan::Ended(pos),
                _ => {}
            }
            continue;
        }
        if bytes[pos..].starts_with(b"<<<") {
            pos += 3;
            continue;
        }
        if bytes[pos..].starts_with(b"<<") {
            pos += 2;
            if bytes.get(pos) == Some(&b'-') {
                pos += 1;
            }
            while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
                pos += 1;
            }
            if let Some((delim, next_pos)) = read_shell_word(command, pos, depth) {
                if !delim.text.is_empty() {
                    pending_heredocs.push(delim.text);
                }
                pos = next_pos;
            }
            continue;
        }
        if let Some((word, next_pos)) = read_shell_word(command, pos, depth) {
            if word.runs_gh_pr_create {
                return CommandScan::RunsGhPrCreate;
            }
            words.push(word);
            pos = next_pos;
        } else {
            pos += 1;
        }
    }
    if simple_command_runs_gh_pr_create(&words) {
        CommandScan::RunsGhPrCreate
    } else {
        CommandScan::Ended(pos)
    }
}

fn read_shell_word(input: &str, start: usize, depth: usize) -> Option<(ShellWord, usize)> {
    let bytes = input.as_bytes();
    let mut pos = start;
    let mut text = String::new();
    let mut has_quotes = false;
    let mut runs_gh_pr_create = false;
    let starts_quoted = matches!(bytes.get(pos), Some(b'\'' | b'"' | b'\\'));
    while pos < bytes.len() {
        let b = bytes[pos];
        if matches!(
            b,
            b' ' | b'\t' | b'\r' | b'\n' | b';' | b'|' | b'&' | b'(' | b')' | b'{' | b'}'
        ) || bytes[pos..].starts_with(b"<<")
        {
            break;
        }
        match b {
            b'\'' => {
                has_quotes = true;
                pos += 1;
                let quote_start = pos;
                while pos < bytes.len() && bytes[pos] != b'\'' {
                    pos += 1;
                }
                text.push_str(&input[quote_start..pos]);
                if pos < bytes.len() {
                    pos += 1;
                }
            }
            b'"' => {
                has_quotes = true;
                pos += 1;
                while pos < bytes.len() && bytes[pos] != b'"' {
                    if depth < MAX_SUBSTITUTION_DEPTH && bytes[pos..].starts_with(b"$(") {
                        match scan_commands(input, pos + 2, depth + 1) {
                            CommandScan::RunsGhPrCreate => {
                                runs_gh_pr_create = true;
                                pos = bytes.len();
                            }
                            CommandScan::Ended(end) => pos = end,
                        }
                        continue;
                    }
                    if bytes[pos] == b'\\' && pos + 1 < bytes.len() {
                        pos += 1;
                    }
                    let ch = input[pos..].chars().next()?;
                    text.push(ch);
                    pos += ch.len_utf8();
                }
                if pos < bytes.len() {
                    pos += 1;
                }
            }
            b'\\' if bytes.get(pos + 1) == Some(&b'\n') => pos += 2,
            b'\\' => {
                has_quotes = true;
                pos += 1;
                if pos < bytes.len() {
                    let ch = input[pos..].chars().next()?;
                    text.push(ch);
                    pos += ch.len_utf8();
                }
            }
            _ => {
                let ch = input[pos..].chars().next()?;
                text.push(ch);
                pos += ch.len_utf8();
            }
        }
    }
    (pos > start).then_some((
        ShellWord {
            text,
            has_quotes,
            starts_quoted,
            runs_gh_pr_create,
        },
        pos,
    ))
}

fn skip_heredoc_bodies(input: &str, mut pos: usize, delimiters: &[String]) -> usize {
    let bytes = input.as_bytes();
    for delim in delimiters {
        while pos < bytes.len() {
            let line_start = pos;
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
            let line = input[line_start..pos].trim_end_matches('\r').trim_start_matches('\t');
            if pos < bytes.len() {
                pos += 1;
            }
            if line == delim {
                break;
            }
        }
    }
    pos
}

fn simple_command_runs_gh_pr_create(words: &[ShellWord]) -> bool {
    let mut idx = 0usize;
    while idx < words.len() {
        let word = &words[idx];
        if !word.starts_quoted && is_env_assignment(&word.text) {
            idx += 1;
            continue;
        }
        if !word.has_quotes && COMMAND_PREFIXES.contains(&word.text.as_str()) {
            idx += 1;
            continue;
        }
        if !word.has_quotes && word.text == "env" {
            idx += 1;
            while idx < words.len() {
                let next = &words[idx];
                if !next.starts_quoted && (is_env_assignment(&next.text) || next.text.starts_with('-')) {
                    idx += 1;
                } else {
                    break;
                }
            }
            continue;
        }
        break;
    }

    let Some(cmd) = words.get(idx) else {
        return false;
    };
    if cmd.has_quotes || cmd.text != "gh" {
        return false;
    }
    idx += 1;

    let Some(after_pr) = advance_to_subcommand(words, idx, "pr") else {
        return false;
    };
    let Some(after_create) = advance_to_subcommand(words, after_pr, "create") else {
        return false;
    };

    for word in &words[after_create..] {
        if !word.has_quotes && word.text == "--" {
            break;
        }
        if !word.has_quotes && matches!(word.text.as_str(), "-h" | "--help") {
            return false;
        }
    }
    true
}

fn advance_to_subcommand(words: &[ShellWord], mut idx: usize, target: &str) -> Option<usize> {
    while idx < words.len() {
        let word = &words[idx];
        if !word.has_quotes && matches!(word.text.as_str(), "-h" | "--help" | "--") {
            return None;
        }
        if !word.has_quotes && word.text == target {
            return Some(idx + 1);
        }
        if !word.starts_quoted && word.text.starts_with('-') {
            let has_inline_value = word.text.contains('=');
            idx += 1;
            if !has_inline_value
                && let Some(next) = words.get(idx)
                && (next.has_quotes || (next.text != target && !matches!(next.text.as_str(), "-h" | "--help")))
                && (next.starts_quoted || !next.text.starts_with('-'))
            {
                idx += 1;
            }
            continue;
        }
        return None;
    }
    None
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_') && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
