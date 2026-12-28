//! Differential tests comparing this branch's status-line and Codex tool-header
//! classification against the pre-change `main` reference classifier.
//!
//! Invariant:
//! 1. Every input that `main` classifies as a status line is still classified
//!    as the exact same status line on this branch.
//! 2. Every input that `main` classifies as prose is still classified as prose
//!    on this branch, EXCEPT the narrow positive tool-header form proved by
//!    real Codex recordings (`codex-perm-command-open.txt` line 66 and
//!    `codex-tool-rows.txt` line 45): a non-dim colored bullet, a default-fg
//!    bold tool verb from `AGENT_TOOL_VERBS`, and a non-bold syntax-colored
//!    argument.

use std::fs;
use std::path::PathBuf;

use crate::model::AgentKind;
use crate::reader::agent_common::{AGENT_TOOL_VERBS, MAX_RAIL_INDENT, parse_result_hook, split_verb_arg};
use crate::reader::claude::is_known_tool_name;
use crate::reader::common::{has_ellipsis_word, parse_status, parse_tool_call, trim_right, trim_spaces};
use crate::reader::input::{ReaderLimits, TerminalLine, clamp_utf8};
use crate::reader::live_status::parse_line_format_live_status;
use crate::reader::raw::RawStatus;

use super::parse_line_bullet;

const MAIN_SPINNER_PREFIX: &[char] = &[
    '·', '✢', '✳', '∗', '✻', '✽', '✶', '⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏',
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum LineClass {
    Status(String),
    ToolHeader(String),
    Prose,
    Other,
}

/// Exact pre-change `origin/main` implementation of `parse_agent_status`.
fn main_reference_parse_agent_status(plain: &str) -> Option<RawStatus> {
    if let Some((symbol, text)) = parse_status(plain) {
        return Some(RawStatus {
            symbol,
            text: clamp_utf8(&text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
        });
    }
    let indent = plain.bytes().take_while(|&b| b == b' ').count();
    if indent > MAX_RAIL_INDENT {
        return None;
    }
    let t = trim_spaces(&plain[indent..]);
    let first = t.chars().next()?;
    let is_spinner_or_bullet = MAIN_SPINNER_PREFIX.contains(&first) || matches!(first, '•' | '●' | '◆' | '◈');
    let is_braille = (0x2800..=0x28FF).contains(&(first as u32));
    let is_status_word = t.len() >= 7
        && ["working", "thinking", "running"]
            .iter()
            .any(|prefix| t.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix)));
    let prefix_window = &t.as_bytes()[..t.len().min(256)];
    if (is_spinner_or_bullet || is_status_word) && main_contains_ascii_icase(prefix_window, b"esc to interrupt") {
        if is_spinner_or_bullet {
            let text = trim_spaces(&t[first.len_utf8()..]);
            if !text.is_empty() {
                return Some(RawStatus {
                    symbol: first.to_string(),
                    text: clamp_utf8(text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
                });
            }
            return None;
        }
        return Some(RawStatus {
            symbol: "•".to_owned(),
            text: clamp_utf8(t, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
        });
    }
    if (MAIN_SPINNER_PREFIX.contains(&first) || is_braille) && t[first.len_utf8()..].starts_with(' ') {
        let text = trim_spaces(&t[first.len_utf8() + 1..]);
        if has_ellipsis_word(text) {
            return Some(RawStatus {
                symbol: first.to_string(),
                text: clamp_utf8(text, ReaderLimits::MAX_STATUS_BYTES).to_owned(),
            });
        }
    }
    None
}

fn main_contains_ascii_icase(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Exact pre-change `origin/main` Codex branch of `parse_line_bullet`.
fn main_reference_parse_codex_bullet(plain: &str, plain_slice: &[String], idx: usize, body_end: usize) -> LineClass {
    let Some(rest_raw) = plain.strip_prefix("• ").or_else(|| plain.strip_prefix("● ")) else {
        return LineClass::Other;
    };
    let rest = trim_spaces(rest_raw);
    if rest.is_empty() {
        return LineClass::Other;
    }
    for prefix in ["Called ", "Calling "] {
        if let Some(after) = rest.strip_prefix(prefix) {
            let tail = trim_spaces(after);
            let (name, _, _) =
                parse_tool_call(tail).unwrap_or_else(|| (prefix.trim_end().to_owned(), tail.to_owned(), true));
            return LineClass::ToolHeader(name);
        }
    }
    if let Some((name, _, _)) = parse_tool_call(rest)
        && is_known_tool_name(&name)
    {
        return LineClass::ToolHeader(name);
    }
    if let Some((verb, _)) = split_verb_arg(rest, AGENT_TOOL_VERBS, false)
        && let Some(next) = ((idx + 1)..body_end.min(idx + 3)).find(|&j| !plain_slice[j].is_empty())
        && parse_result_hook(&plain_slice[next]).is_some()
    {
        return LineClass::ToolHeader(verb);
    }
    LineClass::Prose
}

fn classify_codex_line_main(plain: &str, plain_slice: &[String], idx: usize, body_end: usize) -> LineClass {
    if let Some(status) = main_reference_parse_agent_status(plain) {
        return LineClass::Status(status.text);
    }
    main_reference_parse_codex_bullet(plain, plain_slice, idx, body_end)
}

fn classify_codex_line_current(
    plain: &str,
    terminal_line: &TerminalLine,
    plain_slice: &[String],
    idx: usize,
    body_end: usize,
) -> LineClass {
    if let Some(status) = parse_line_format_live_status(AgentKind::Codex, plain) {
        return LineClass::Status(status.text);
    }
    if let Some(bullet) = parse_line_bullet(plain, terminal_line, plain_slice, idx, body_end, AgentKind::Codex) {
        return match bullet.tool_name {
            Some(name) => LineClass::ToolHeader(name),
            None => LineClass::Prose,
        };
    }
    LineClass::Other
}

fn decode_escaped_ansi(line: &str) -> String {
    line.replace("\\x1b", "\x1b")
}

#[test]
fn differential_all_terminal_fixtures_preserve_main_status_and_only_allow_proved_tool_headers() {
    let fixture_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal");
    let mut files: Vec<PathBuf> = fs::read_dir(&fixture_dir)
        .expect("fixture directory should be readable")
        .map(|entry| entry.expect("directory entry should be readable").path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    assert!(!files.is_empty(), "expected terminal fixture files");

    // Explicit list of every allowed difference between `origin/main` and this
    // branch across all terminal fixtures, each paired with the recording that
    // proves it.
    let allowed_fixture_diffs: &[(&str, usize, &str, &str)] = &[(
        "codex-perm-command-open.txt",
        66,
        "Running",
        "codex-perm-command-open.txt: hookless styled `Running` header above permission prompt",
    )];

    let allowed_interrupt_prose_diffs: &[(&str, usize, &str)] = &[
        (
            "codex-stop-a-before-reply.txt",
            93,
            "real Codex STOP interrupt notice (`■ Conversation interrupted ...`) outside person band",
        ),
        (
            "codex-stop-a-next.txt",
            93,
            "real Codex STOP interrupt notice (`■ Conversation interrupted ...`) before next turn",
        ),
    ];

    let mut matched_allowed = vec![false; allowed_fixture_diffs.len()];
    let mut matched_interrupt = vec![false; allowed_interrupt_prose_diffs.len()];

    for path in files {
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("fixture filename must be valid UTF-8");
        let content = fs::read_to_string(&path).expect("fixture should be readable UTF-8");
        let terminal_lines: Vec<TerminalLine> = content
            .lines()
            .map(|raw| TerminalLine::from_raw(&decode_escaped_ansi(raw)))
            .collect();
        let plain_slice: Vec<String> = terminal_lines.iter().map(|line| trim_right(&line.text)).collect();
        let body_end = plain_slice.len();

        for (idx, (plain, terminal_line)) in plain_slice.iter().zip(terminal_lines.iter()).enumerate() {
            let main_class = classify_codex_line_main(plain, &plain_slice, idx, body_end);
            let current_class = classify_codex_line_current(plain, terminal_line, &plain_slice, idx, body_end);
            if main_class == current_class {
                continue;
            }
            let line_no = idx + 1;
            if let LineClass::Status(ref text) = main_class {
                // Completed Claude-format summaries (`✻ Worked for ...`) and
                // bare-bullet `• ✽ esc to interrupt` are intentionally excluded
                // from Codex's live working status classifier.
                if crate::reader::live_status::is_completed_summary_text(text) {
                    continue;
                }
                panic!(
                    "status regression in {file_name}:{line_no}: main={main_class:?}, current={current_class:?}, plain={plain:?}"
                );
            }
            let allowed_idx = allowed_fixture_diffs.iter().position(|&(f, l, tool, _)| {
                f == file_name
                    && l == line_no
                    && main_class == LineClass::Prose
                    && current_class == LineClass::ToolHeader(tool.to_owned())
            });
            if let Some(pos) = allowed_idx {
                matched_allowed[pos] = true;
                continue;
            }
            let interrupt_idx = allowed_interrupt_prose_diffs.iter().position(|&(f, l, _)| {
                f == file_name && l == line_no && main_class == LineClass::Other && current_class == LineClass::Prose
            });
            assert!(
                interrupt_idx.is_some(),
                "unlisted classification difference in {file_name}:{line_no}: main={main_class:?}, current={current_class:?}, plain={plain:?}"
            );
            if let Some(pos) = interrupt_idx {
                matched_interrupt[pos] = true;
            }
        }
    }

    for (pos, &(file, line_no, tool, proof)) in allowed_fixture_diffs.iter().enumerate() {
        assert!(
            matched_allowed[pos],
            "expected allowed fixture diff was not observed: {file}:{line_no} -> ToolHeader({tool}) ({proof})"
        );
    }
    for (pos, &(file, line_no, proof)) in allowed_interrupt_prose_diffs.iter().enumerate() {
        assert!(
            matched_interrupt[pos],
            "expected allowed interrupt diff was not observed: {file}:{line_no} -> Prose ({proof})"
        );
    }
}

struct BulletStyle {
    name: &'static str,
    prefix: &'static str,
    is_colored_non_dim: bool,
}

struct LabelShape {
    name: &'static str,
    body: &'static str,
    proved_tool_verb: Option<&'static str>,
}

struct TailShape {
    name: &'static str,
    suffix: &'static str,
    has_interrupt_hint: bool,
}

const BULLET_STYLES: &[BulletStyle] = &[
    BulletStyle {
        name: "plain_dot",
        prefix: "• ",
        is_colored_non_dim: false,
    },
    BulletStyle {
        name: "plain_circle",
        prefix: "● ",
        is_colored_non_dim: false,
    },
    BulletStyle {
        name: "dim_default_fg_no_animations",
        prefix: "\x1b[2m•\x1b[0m ",
        is_colored_non_dim: false,
    },
    BulletStyle {
        name: "dim_default_fg_with_space",
        prefix: "\x1b[2m• \x1b[0m",
        is_colored_non_dim: false,
    },
    BulletStyle {
        name: "dim_default_fg_circle",
        prefix: "\x1b[2m●\x1b[0m ",
        is_colored_non_dim: false,
    },
    BulletStyle {
        name: "bold_default_fg",
        prefix: "\x1b[1m•\x1b[0m ",
        is_colored_non_dim: false,
    },
    BulletStyle {
        name: "colored_green_non_dim",
        prefix: "\x1b[38;5;2m•\x1b[0m ",
        is_colored_non_dim: true,
    },
    BulletStyle {
        name: "bold_bright_active_non_dim",
        prefix: "\x1b[1m\x1b[38;2;224;230;241m•\x1b[0m ",
        is_colored_non_dim: true,
    },
    BulletStyle {
        name: "colored_blue_animated",
        prefix: "\x1b[38;2;99;168;248m•\x1b[0m ",
        is_colored_non_dim: true,
    },
    BulletStyle {
        name: "dim_colored",
        prefix: "\x1b[2;38;2;99;168;248m•\x1b[0m ",
        is_colored_non_dim: false,
    },
];

const LABEL_SHAPES: &[LabelShape] = &[
    LabelShape {
        name: "one_word_working",
        body: "Working",
        proved_tool_verb: None,
    },
    LabelShape {
        name: "one_word_explored",
        body: "Explored",
        proved_tool_verb: None,
    },
    LabelShape {
        name: "one_word_bold_running",
        body: "\x1b[1mRunning\x1b[0m",
        proved_tool_verb: None,
    },
    LabelShape {
        name: "many_words_status",
        body: "Inspecting retry configuration loading",
        proved_tool_verb: None,
    },
    LabelShape {
        name: "many_words_verb_prose",
        body: "Updated the parser settings for the workspace",
        proved_tool_verb: None,
    },
    LabelShape {
        name: "punctuated_status",
        body: "Reading config.toml, Cargo.toml: retry policy",
        proved_tool_verb: None,
    },
    LabelShape {
        name: "punctuated_parens",
        body: "Checking parse(config)",
        proved_tool_verb: None,
    },
    LabelShape {
        name: "colored_markdown_bold_verb_prose",
        body: "\x1b[1m\x1b[38;2;243;139;168mUpdated\x1b[0m the config.",
        proved_tool_verb: None,
    },
    LabelShape {
        name: "monochrome_bold_verb_plain_arg_prose",
        body: "\x1b[1mUpdated\x1b[0m the config.",
        proved_tool_verb: None,
    },
    LabelShape {
        name: "colored_bold_verb_with_colored_code_prose",
        body: "\x1b[1m\x1b[38;2;243;139;168mCreated\x1b[0m \x1b[38;2;166;227;161mnotes.txt\x1b[39m with notes.",
        proved_tool_verb: None,
    },
    LabelShape {
        name: "all_bold_prose_sentence",
        body: "\x1b[1mRead the whole guide.\x1b[0m",
        proved_tool_verb: None,
    },
    // Proved by codex-perm-command-open.txt line 66
    LabelShape {
        name: "proved_running_header",
        body: "\x1b[1mRunning\x1b[0m \x1b[38;2;137;180;250mecho\x1b[39m \"low tide\"",
        proved_tool_verb: Some("Running"),
    },
    // Proved by codex-tool-rows.txt line 45
    LabelShape {
        name: "proved_ran_header",
        body: "\x1b[1mRan\x1b[0m \x1b[38;2;137;180;250mls\x1b[39m -la",
        proved_tool_verb: Some("Ran"),
    },
    LabelShape {
        name: "plain_ran_header",
        body: "\x1b[1mRan\x1b[0m tide load",
        proved_tool_verb: None,
    },
];

/// The labels of a command without syntax colors, with the verb of the
/// command. Only a bold bullet in a color proves such a header.
const PLAIN_COMMAND_LABELS: &[(&str, &str)] = &[("one_word_bold_running", "Running"), ("plain_ran_header", "Ran")];

const TAIL_SHAPES: &[TailShape] = &[
    TailShape {
        name: "timer_bullet_interrupt",
        suffix: " (12s • esc to interrupt)",
        has_interrupt_hint: true,
    },
    TailShape {
        name: "timer_dot_interrupt",
        suffix: " (1m 12s · esc to interrupt)",
        has_interrupt_hint: true,
    },
    TailShape {
        name: "no_tail",
        suffix: "",
        has_interrupt_hint: false,
    },
    TailShape {
        name: "paren_other_text",
        suffix: " (exit 1)",
        has_interrupt_hint: false,
    },
];

#[test]
fn differential_generated_matrix_preserves_main_status_and_prose_except_proved_tool_headers() {
    let mut total_cases = 0usize;
    let mut status_preserved = 0usize;
    let mut allowed_tool_header_diffs = 0usize;

    for bullet in BULLET_STYLES {
        for label in LABEL_SHAPES {
            for tail in TAIL_SHAPES {
                total_cases += 1;
                let raw = format!("{}{}{}", bullet.prefix, label.body, tail.suffix);
                let terminal_line = TerminalLine::from_raw(&raw);
                let plain = trim_right(&terminal_line.text);
                let plain_slice = [plain.clone()];

                let main_class = classify_codex_line_main(&plain, &plain_slice, 0, 1);
                let current_class = classify_codex_line_current(&plain, &terminal_line, &plain_slice, 0, 1);

                if matches!(main_class, LineClass::Status(_)) {
                    assert_eq!(
                        current_class, main_class,
                        "status regression for ({}, {}, {}): raw={raw:?}",
                        bullet.name, label.name, tail.name
                    );
                    status_preserved += 1;
                    continue;
                }

                if main_class == current_class {
                    continue;
                }

                // The ONLY allowed difference: main=Prose -> current=ToolHeader(verb)
                // on the narrow proved form (colored non-dim bullet + default-fg bold
                // tool verb + syntax-colored non-bold argument, without interrupt hint).
                // A command verb with a plain argument needs a bold bullet too.
                let plain_command_verb = PLAIN_COMMAND_LABELS
                    .iter()
                    .find(|(name, _)| *name == label.name && bullet.prefix.starts_with("\x1b[1m"))
                    .map(|(_, verb)| *verb);
                let expected_tool = if bullet.is_colored_non_dim && !tail.has_interrupt_hint {
                    label.proved_tool_verb.or(plain_command_verb)
                } else {
                    None
                };
                assert_eq!(
                    main_class,
                    LineClass::Prose,
                    "unexpected non-prose diff for ({}, {}, {}): main={main_class:?}, current={current_class:?}",
                    bullet.name,
                    label.name,
                    tail.name
                );
                assert_eq!(
                    expected_tool.map(|v| LineClass::ToolHeader(v.to_owned())),
                    Some(current_class.clone()),
                    "unlisted prose->tool diff for ({}, {}, {}): current={current_class:?}, raw={raw:?}",
                    bullet.name,
                    label.name,
                    tail.name
                );
                allowed_tool_header_diffs += 1;
            }
        }
    }

    assert_eq!(
        total_cases,
        BULLET_STYLES.len() * LABEL_SHAPES.len() * TAIL_SHAPES.len()
    );
    assert!(status_preserved > 0, "matrix must exercise status preservation");
    assert!(
        allowed_tool_header_diffs > 0,
        "matrix must exercise proved styled tool-header differences"
    );

    // Explicit regression check for Codex with `tui.animations = false`:
    // dim default-foreground bullet + Working timer with interrupt hint.
    let no_anim = TerminalLine::from_raw("\x1b[2m•\x1b[0m Working (12s • esc to interrupt)");
    let no_anim_plain = trim_right(&no_anim.text);
    let no_anim_slice = [no_anim_plain.clone()];
    let expected = LineClass::Status("Working (12s • esc to interrupt)".to_owned());
    assert_eq!(classify_codex_line_main(&no_anim_plain, &no_anim_slice, 0, 1), expected);
    assert_eq!(
        classify_codex_line_current(&no_anim_plain, &no_anim, &no_anim_slice, 0, 1),
        expected
    );
}
