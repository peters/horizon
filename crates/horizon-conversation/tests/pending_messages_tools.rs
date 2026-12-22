//! A queue below running tools, in the colors of Claude Code 2.1.355 (CONV-141, CONV-148).

use horizon_conversation::document::build;
use horizon_conversation::reader::input_field::{AgentInputField, AgentModeLabel, extract_agent_controls};
use horizon_conversation::reader::{ReaderLimits, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder};

const WIDTH: usize = 120;
const EFFORT: &str = "◐ medium · /effort";
const CURSOR: &str = "\x1b[7m \x1b[0m";
const ITEMS: [&str; 2] = ["Water the beans", "Close the gate"];

/// The paint of one theme: prompt text, muted text, hints and mode labels.
struct Theme {
    band: &'static str,
    muted: &'static str,
    hint: &'static str,
    auto: &'static str,
    plan: &'static str,
    sent: &'static str,
    rule: &'static str,
    spinner: &'static str,
}

const THEMES: [Theme; 6] = [
    Theme {
        band: "\x1b[48;2;50;50;50m",
        muted: "\x1b[38;2;168;168;168m",
        hint: "\x1b[38;2;168;168;168m",
        auto: "\x1b[38;2;255;193;7m",
        plan: "\x1b[38;2;72;150;140m",
        sent: "\x1b[38;2;255;255;255m",
        rule: "\x1b[38;2;136;136;136m",
        spinner: "\x1b[38;2;215;119;87m",
    },
    Theme {
        band: "\x1b[48;2;50;50;50m",
        muted: "\x1b[38;2;168;168;168m",
        hint: "\x1b[38;2;168;168;168m",
        auto: "\x1b[38;2;255;204;0m",
        plan: "\x1b[38;2;102;153;153m",
        sent: "\x1b[38;2;255;255;255m",
        rule: "\x1b[38;2;136;136;136m",
        spinner: "\x1b[38;2;255;153;51m",
    },
    Theme {
        band: "\x1b[48;2;240;240;240m",
        muted: "\x1b[38;2;95;95;95m",
        hint: "\x1b[38;2;95;95;95m",
        auto: "\x1b[38;2;128;76;0m",
        plan: "\x1b[38;2;0;76;76m",
        sent: "\x1b[38;2;0;0;0m",
        rule: "\x1b[38;2;138;138;138m",
        spinner: "\x1b[38;2;178;76;51m",
    },
    Theme {
        band: "\x1b[48;2;232;232;232m",
        muted: "\x1b[38;2;95;95;95m",
        hint: "\x1b[38;2;95;95;95m",
        auto: "\x1b[38;2;178;76;0m",
        plan: "\x1b[38;2;45;76;90m",
        sent: "\x1b[38;2;0;0;0m",
        rule: "\x1b[38;2;138;138;138m",
        spinner: "\x1b[38;2;178;76;51m",
    },
    Theme {
        band: "\x1b[100m",
        muted: "\x1b[37m",
        hint: "\x1b[2;37m",
        auto: "\x1b[93m",
        plan: "\x1b[96m",
        sent: "\x1b[97m",
        rule: "\x1b[37m",
        spinner: "\x1b[91m",
    },
    Theme {
        band: "\x1b[47m",
        muted: "\x1b[90m",
        hint: "\x1b[90m",
        auto: "\x1b[33m",
        plan: "\x1b[36m",
        sent: "\x1b[30m",
        rule: "\x1b[37m",
        spinner: "\x1b[91m",
    },
];

impl Theme {
    fn prompt(&self, text: &str, sent: bool) -> String {
        let color = if sent { self.sent } else { "" };
        let padding = " ".repeat(WIDTH - 2 - text.chars().count());
        format!("{}{}❯ {color}{text}\x1b[39m{padding}\x1b[0m", self.band, self.muted)
    }

    fn reply(&self, text: &str) -> String {
        format!("{}●\x1b[0m {text}", self.sent)
    }

    fn running_tool(&self, command: &str) -> String {
        format!(
            "{0}●\x1b[0m \x1b[1mBash\x1b[0m({command})\n{0}  ⎿ \u{a0}Running…\x1b[0m",
            self.hint
        )
    }

    fn footer(&self, color: &str, label: &str, hints: &str, effort: bool) -> String {
        let used = 2 + label.chars().count() + hints.chars().count();
        let tail = if effort {
            format!("{}{}{EFFORT}\x1b[0m", " ".repeat(WIDTH - 2 - used - 18), self.hint)
        } else {
            String::new()
        };
        format!("  {color}{label}\x1b[0m{}{hints}\x1b[0m{tail}", self.hint)
    }

    /// The dark themes dim the text of an empty field, the light themes mute it.
    fn field_hint(&self, text: &str) -> String {
        let paint = if ["\x1b[38;2;95;95;95m", "\x1b[90m"].contains(&self.muted) {
            self.muted
        } else {
            "\x1b[2m"
        };
        let (first, rest) = text.split_at(1);
        let rest = rest.replace(' ', &format!("\x1b[0m {paint}"));
        format!("\x1b[7m{first}\x1b[0m{paint}{rest}\x1b[0m")
    }

    fn edit_hint(&self) -> String {
        self.field_hint("Press up to edit queued messages")
    }

    fn auto(&self, hints: &str) -> String {
        self.footer(self.auto, "⏵⏵ auto mode on", hints, true)
    }

    fn field(&self, marker: &str, body: &str, footer: &str) -> String {
        let rule = format!("{}{}\x1b[0m", self.rule, "─".repeat(WIDTH));
        format!("{rule}\n{marker}❯\u{a0}\x1b[0m{body}\n{rule}\n{footer}")
    }

    fn working(&self, before: &str, waiting: &[&str], under: &str) -> String {
        let mut text = format!("{before}\n\n");
        for item in waiting {
            text.push_str(&self.prompt(item, false));
            text.push_str("\n\n");
        }
        if !waiting.is_empty() {
            text.truncate(text.len() - 1);
            text.push_str(self.hint);
            text.push_str("  ⎿  Queued · ctrl+enter to send now\x1b[0m\n\n");
        }
        let status = format!(
            "{}✢ Mulling… {}(2s · ↓ 80 tokens)\x1b[0m{under}",
            self.spinner, self.hint
        );
        let body = if waiting.is_empty() {
            CURSOR.to_owned()
        } else {
            self.edit_hint()
        };
        let footer = self.auto(" (shift+tab to cycle) · esc to interrupt · ← for agents");
        format!("{text}{status}\n\n{}", self.field(self.hint, &body, &footer))
    }
}

fn read(text: &str) -> ConversationDocument {
    let input = TerminalLines::from_raw_lines_cols(0, WIDTH, text.lines());
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(IncrementalDocumentBuilder::new(AgentKind::Claude).build(&input), &doc);
    doc
}

fn controls(text: &str) -> (AgentInputField, Option<AgentModeLabel>) {
    let input = TerminalLines::from_raw_lines_cols(0, WIDTH, text.lines());
    let controls = extract_agent_controls(AgentKind::Claude, &input, 0);
    (controls.input_field, controls.mode_label)
}

#[test]
fn a_running_tool_does_not_turn_the_queue_into_sent_messages() {
    for theme in &THEMES {
        let prompt = theme.prompt("Look at the beds", true);
        let reply = theme.reply("I look at the beds.");
        let tool = theme.running_tool("sleep 5; echo north");
        for before in [
            format!("{prompt}\n\n{tool}"),
            format!("{prompt}\n\n{reply}\n\n{tool}"),
            format!("{prompt}\n\n{tool}\n\n{reply}"),
            // The marker of a running tool is blank in each second frame.
            format!("{prompt}\n\n{}", tool.replace('●', " ")),
        ] {
            for under in ["", "\n  ⎿  Tip: Use /clear to start again"] {
                let text = theme.working(&before, &ITEMS, under);
                let doc = read(&text);
                assert_eq!(doc.queued_previews, ITEMS, "{text}");
                assert_eq!(doc.blocks, read(&theme.working(&before, &[], under)).blocks);
                assert_eq!(controls(&text), (AgentInputField::Empty, Some(AgentModeLabel::Auto)));
            }
        }
    }
}

#[test]
fn a_long_turn_keeps_its_queue_when_the_prompt_is_far_above() {
    let theme = &THEMES[0];
    let prompt = theme.prompt("Look at the beds", true);
    let calls = (0..60)
        .map(|n| theme.running_tool(&format!("echo {n}")))
        .collect::<Vec<_>>()
        .join("\n\n");
    let paragraphs = (0..60)
        .map(|n| format!("  Paragraph {n} of the reply."))
        .collect::<Vec<_>>()
        .join("\n\n");
    for before in [
        format!("{prompt}\n\n{calls}"),
        format!("{prompt}\n\n{}\n\n{paragraphs}", theme.reply("The beds are wet.")),
    ] {
        let doc = read(&theme.working(&before, &ITEMS, ""));
        assert_eq!(doc.queued_previews, ITEMS);
        assert_eq!(doc.blocks, read(&theme.working(&before, &[], "")).blocks);
    }
}

#[test]
fn a_reply_without_the_paint_of_the_program_is_no_evidence_for_a_queue() {
    let theme = &THEMES[0];
    let prompt = theme.prompt("Look at the beds", true);
    let tool = theme.running_tool("echo north");
    for before in [
        "● Bash(echo north)".to_owned(),
        format!("{prompt}\n\n● An example"),
        format!("{prompt}\n\n\x1b[1m●\x1b[0m An example"),
        "  A short text without a marker".to_owned(),
    ] {
        assert!(read(&theme.working(&before, &ITEMS, "")).queued_previews.is_empty());
    }
    let queued = theme.working(&format!("{prompt}\n\n{tool}"), &ITEMS, "");
    for wrong in [
        queued.replace("168;168;168", "153;153;153"),
        queued.replace("50;50;50", "55;55;55"),
        queued.replace("136;136;136", "138;138;138"),
    ] {
        assert!(read(&wrong).queued_previews.is_empty());
    }
}

#[test]
fn the_edit_hint_is_never_a_draft_in_a_theme_that_is_not_known() {
    let theme = &THEMES[0];
    let footer = theme.auto(" (shift+tab to cycle)");
    let hint = theme.edit_hint();
    for marker in ["\x1b[38;2;120;120;120m", "\x1b[2;37m", ""] {
        assert_eq!(controls(&theme.field(marker, &hint, &footer)).0, AgentInputField::Empty);
    }
    let typed = theme.field("\x1b[38;2;120;120;120m", &hint.replace("\x1b[2m", ""), &footer);
    assert_eq!(controls(&typed).0.text(), Some("Press up to edit queued messages"));
}

#[test]
fn a_suggestion_in_an_empty_field_is_never_a_draft() {
    for theme in &THEMES {
        let footer = theme.auto(" (shift+tab to cycle) · ← for agents");
        let text = theme.field("", &theme.field_hint("Water the beans next"), &footer);
        let input = TerminalLines::from_raw_lines_cols(0, WIDTH, text.lines());
        let seen = extract_agent_controls(AgentKind::Claude, &input, 0);
        assert_eq!(seen.input_field, AgentInputField::Empty, "{text}");
        assert_eq!(seen.prompt_suggestion.as_deref(), Some("Water the beans next"));

        // The cursor can be on the first letter of typed text.
        let typed = theme.field("", "\x1b[7mW\x1b[0mater the beans next", &footer);
        assert_eq!(controls(&typed).0.text(), Some("Water the beans next"));
    }
}

#[test]
fn the_mode_label_is_present_at_rest_with_a_draft_and_during_work() {
    let cycle = " (shift+tab to cycle)";
    for theme in &THEMES {
        for (color, label, mode) in [
            (theme.auto, "⏵⏵ auto mode on", AgentModeLabel::Auto),
            (theme.plan, "⏸ plan mode on", AgentModeLabel::Plan),
            (theme.muted, "⏸ manual mode on", AgentModeLabel::Manual),
        ] {
            let short = if mode == AgentModeLabel::Manual { "" } else { cycle };
            let rest = if short.is_empty() { " · ? for shortcuts" } else { cycle };
            for (marker, hints, effort) in [
                ("", String::new(), true),
                ("", format!("{rest} · ← for agents"), true),
                ("", format!("{rest} · ← for agents"), false),
                ("", short.to_owned(), true),
                (theme.hint, format!("{short} · esc to interrupt · ← for agents"), true),
            ] {
                for body in [CURSOR.to_owned(), format!("Unsent note{CURSOR}")] {
                    let text = theme.field(marker, &body, &theme.footer(color, label, &hints, effort));
                    assert_eq!(controls(&text).1, Some(mode), "{text}");
                }
            }
            let row = theme.footer(color, label, &format!("{rest} · ← for agents"), true);
            for wrong in [
                row.replace("agents", "other"),
                row.replace("/effort", "/other"),
                row.replace(EFFORT, &format!(" {EFFORT}")),
                theme.footer(color, label, "", false).replace("mode", "tide"),
            ] {
                assert_eq!(controls(&theme.field("", CURSOR, &wrong)).1, None, "{wrong}");
            }
        }
    }
}

#[test]
fn a_draft_below_the_queue_keeps_the_previews() {
    let theme = &THEMES[0];
    let before = format!(
        "{}\n\n{}",
        theme.prompt("Look at the beds", true),
        theme.running_tool("echo north")
    );
    let text = theme.working(&before, &ITEMS, "");
    let busy = theme.auto(" (shift+tab to cycle) · esc to interrupt · ← for agents");
    for label in ["⏵⏵ auto mode on", "⏵⏵ accept edits on"] {
        let footer = theme.footer(theme.auto, label, " (shift+tab to cycle)", true);
        let text = text
            .replace(&busy, &footer)
            .replace(&theme.edit_hint(), &format!("A note{CURSOR}"));
        let doc = read(&text);
        assert_eq!(doc.queued_previews, ITEMS, "{text}");
        assert!(matches!(doc.blocks[0].body, BlockBody::Person(_)));
        assert!(matches!(doc.blocks[1].body, BlockBody::ToolRun(_)));
        assert_eq!(doc.blocks.len(), 2);
    }
}

#[test]
fn a_reply_longer_than_the_window_keeps_the_queue_below_it() {
    let theme = &THEMES[0];
    let mut rows = vec![theme.prompt("Look at the beds", true), String::new()];
    rows.push(theme.reply("The beds are wet."));
    rows.extend((0..2_100).map(|n| format!("  Row {n} of the reply.")));
    let screen = |rows: &[String], waiting: &[&str]| {
        let text = theme.working(&rows.join("\n"), waiting, "");
        let lines: Vec<&str> = text.lines().collect();
        let cut = lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
        TerminalLines::from_raw_lines_cols(cut as u64, WIDTH, lines[cut..].iter().copied())
    };
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    for count in (1_500..rows.len()).step_by(50) {
        builder.build(&screen(&rows[..count], &[]));
    }
    let blocks = builder.build(&screen(&rows, &[])).blocks.clone();
    assert!(!blocks.is_empty());
    let doc = builder.build(&screen(&rows, &ITEMS));
    assert_eq!(doc.queued_previews, ITEMS);
    assert!(doc.blocks.iter().all(|block| matches!(block.body, BlockBody::Agent(_))));
}
