//! The queue can stay active while the footer changes mode or drops its keyboard shortcut.

use super::{
    AgentKind, BORDER, BUSY, DRAFT, EDIT, ITEMS, IncrementalDocumentBuilder, MUTED, PROMPT, SPINNER, TerminalLines,
    WHITE, band, build, colored_frames, frame, read, redraw_edit, retains_history, words,
};

const MANUAL: &str = "⏸ manual mode on";
const PLAN: &str = "⏸ plan mode on";
const CYCLE: &str = " (shift+tab to cycle)";
const INTERRUPT: &str = " · esc to interrupt";
const PLAN_COLORS: [&str; 6] = [
    "\x1b[38;2;72;150;140m",
    "\x1b[38;2;0;102;102m",
    "\x1b[36m",
    "\x1b[96m",
    "\x1b[38;2;102;153;153m",
    "\x1b[38;2;51;102;102m",
];

fn footer(width: usize, mode: &str, color: &str, hint: &str, count: usize, draft: bool) -> String {
    let label = format!("  {}", words(color, mode));
    let shortcut = if mode == PLAN && width >= if draft { 39 } else { 59 } {
        CYCLE
    } else {
        ""
    };
    if draft {
        return format!("{label}{}", words(hint, shortcut));
    }
    let status = format!("{shortcut}{INTERRUPT}");
    if count > 2 {
        return format!("{label}{}", words(hint, &status));
    }
    let mut nav = format!("{status} · ← for agents");
    let available = width - 4 - mode.chars().count();
    let mut gap = String::new();
    if nav.chars().count() > available {
        nav = nav.chars().take(available - 1).chain(['…']).collect();
    }
    let padding = if width >= if mode == PLAN { 92 } else { 73 } {
        available - nav.chars().count() - 18
    } else {
        gap.push('\n');
        width - 20
    };
    gap.push_str(&" ".repeat(padding));
    let nav = words(hint, &nav);
    let effort = words(hint, "◐ medium · /effort");
    format!("{label}{nav}{gap}{effort}")
}

#[test]
fn the_two_pause_labels_follow_their_own_palette_and_width() {
    for width in [38, 39, 40, 41, 53, 54, 57, 58, 59, 60, 72, 73, 91, 92, 120] {
        for spinner in [false, true] {
            for (count, draft) in [(1, false), (2, false), (3, false), (3, true)] {
                for ((input, _, hint), plan) in colored_frames(width, spinner, &ITEMS[..count]).zip(PLAN_COLORS) {
                    let plain = if hint == "\x1b[2;37m" { "\x1b[37m" } else { hint };
                    let expected = read(&input).blocks;
                    for (mode, color) in [(MANUAL, plain), (PLAN, plan)] {
                        if mode == MANUAL && width == 38 && count == 3 {
                            continue;
                        }
                        let row = footer(width, mode, color, hint, count, draft);
                        let mut text = input.replace(BUSY, &row);
                        if draft {
                            text = text.replace(EDIT, DRAFT);
                        } else if count == 1 {
                            text = text.replace(EDIT, &redraw_edit());
                        }
                        if mode == MANUAL && width < 40 && count <= 2 {
                            retains_history(&text);
                            continue;
                        }
                        let doc = read(&text);
                        assert_eq!(
                            doc.queued_previews,
                            ITEMS[..count],
                            "{mode} {width} {count} {spinner} {color:?}"
                        );
                        assert_eq!(doc.blocks, expected);
                        assert!(doc.permission_prompt.is_none());
                    }
                }
            }
        }
    }
}

#[test]
fn a_change_of_mode_during_a_reply_keeps_the_queue_and_both_paragraphs() {
    let reply = format!(
        "{}\n\n{WHITE}⏺\x1b[0m First reply.\n\n  More details.",
        band(60, PROMPT, true)
    );
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut previous = None;
    for (mode, count, draft) in [
        (MANUAL, 1, false),
        (PLAN, 2, false),
        (PLAN, 3, false),
        (MANUAL, 3, true),
        (PLAN, 3, true),
        (MANUAL, 3, false),
        (MANUAL, 0, false),
    ] {
        let color = if mode == PLAN { PLAN_COLORS[0] } else { MUTED };
        let row = footer(60, mode, color, MUTED, count.max(1), draft);
        let stream = |items: &[&str]| {
            frame(60, &reply, items)
                .replace(BUSY, &row)
                .replace(&format!("{SPINNER}\n\n"), "")
                .replace(EDIT, if draft { DRAFT } else { EDIT })
        };
        let text = stream(&ITEMS[..count]);
        let rows = TerminalLines::from_raw_lines_cols(0, 60, text.lines());
        let doc = build(AgentKind::Claude, &rows, previous.as_ref());
        assert_eq!(builder.build(&rows), &doc);
        assert_eq!(doc.queued_previews, ITEMS[..count]);
        assert_eq!(doc.blocks.len(), 2);
        assert!(format!("{:?}", doc.blocks).contains("More details."));
        assert_eq!(doc.status, read(&stream(&[])).status);
        previous = Some(doc);
    }
}

#[test]
fn a_partial_or_quoted_pause_footer_preserves_the_original_messages() {
    for spinner in [false, true] {
        for width in [60, 120] {
            let (base, _, hint) = colored_frames(width, spinner, &ITEMS[..2])
                .next()
                .expect("dark palette");
            for (mode, color, name) in [(MANUAL, MUTED, "manual"), (PLAN, PLAN_COLORS[0], "plan")] {
                let row = footer(width, mode, color, hint, 2, false);
                let full = base.replace(BUSY, &row);
                let draft = base
                    .replace(BUSY, &footer(width, mode, color, hint, 3, true))
                    .replace(EDIT, DRAFT);
                for unclear in [
                    full.replace(name, "other"),
                    full.replace("mode", "\x1b[2mmode"),
                    full.replace("mode", "\x1b[39mmode"),
                    full.replace("interrupt", "interrup…"),
                    full.replace("medium", "change"),
                    full.replace("◐", "●"),
                    full.replace("medium", "\x1b[2mmedium"),
                    full.replace("/effort", "\x1b[48;5;1m/effort"),
                    full.replace("◐", " ◐"),
                    full.replace(&row, &format!("> {row}")),
                    full.replace(BORDER, ""),
                    full.replace(ITEMS[0], "\x1b]8;;https://example.org\x07Blue pier\x1b]8;;\x07"),
                    format!("⏺ Example:\n\n  \x60\x60\x60text\n{full}"),
                    format!("{full}\n  Another note."),
                    draft.replace(DRAFT, EDIT),
                    draft.replace(DRAFT, "Another draft"),
                    draft.replace("mode", "\x1b[7mmode"),
                    draft.replace("mode", "\x1b[39mmode"),
                ] {
                    retains_history(&unclear);
                }
            }
        }
    }
}
