//! Pending messages on the prompt band are previews until a reply arrives (CONV-141).

#[path = "pending_messages/modes.rs"]
mod modes;

use std::fmt::Write;

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, DocumentLimits, IncrementalDocumentBuilder};

const BAND: &str = "\x1b[48;2;55;55;55m";
const MUTED: &str = "\x1b[38;2;153;153;153m";
const WHITE: &str = "\x1b[38;2;255;255;255m";
const BORDER: &str = "\x1b[38;2;136;136;136m";
const SPINNER: &str = "\x1b[38;2;215;119;87m✢ Mulling…\x1b[0m";
const HOOK: &str = "  ⎿  Queued · ctrl+enter to send now";
const EDIT: &str = "\x1b[7mP\x1b[0;2mress up to edit queued messages\x1b[0m";
const DRAFT: &str = "Another draft\x1b[7m \x1b[0m";
const BUSY: &str = "  ⏵⏵ auto mode on · esc to interrupt";
const PROMPT: &str = "Map the trail";
const NO_PREVIEWS: [String; 0] = [];
const ITEMS: [&str; 3] = ["Blue pier", "Blue pier", "West harbour"];

fn band(width: usize, text: &str, sent: bool) -> String {
    let color = if sent { WHITE } else { "" };
    let padding = " ".repeat(width - 2 - text.replace('\u{202e}', "").chars().count());
    format!("{BAND}{MUTED}❯ {color}{text}\x1b[39m{padding}\x1b[0m")
}

fn frame(width: usize, before: &str, waiting: &[&str]) -> String {
    let mut group = waiting
        .iter()
        .map(|text| band(width, text, false))
        .collect::<Vec<_>>()
        .join("\n\n");
    if !group.is_empty() {
        write!(group, "\n{MUTED}{HOOK}\x1b[0m\n\n").expect("write hook");
    }
    let rule = format!("{BORDER}{}\x1b[0m", "─".repeat(width));
    format!("{before}\n\n{group}{SPINNER}\n\n{rule}\n{MUTED}❯\u{a0}\x1b[0m{EDIT}\n{rule}\n{BUSY}")
}

fn read(text: &str) -> ConversationDocument {
    let doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, text.lines()), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

#[test]
fn the_queue_keeps_identical_messages_until_their_echoes_arrive() {
    for width in [48, 60, 80, 120, 160] {
        let prompt = band(width, PROMPT, true);
        let baseline = read(&frame(width, &prompt, &[]));
        assert_eq!(baseline.blocks.len(), 1);
        assert!(baseline.status.is_some());
        let mut previous = None;
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        for count in [1, 2, 3, 3] {
            let frame = frame(width, &prompt, &ITEMS[..count]);
            let rows = frame.lines().chain(std::iter::repeat("")).take(42);
            let input = TerminalLines::from_raw_lines_cols(0, width, rows);
            let full = build(AgentKind::Claude, &input, previous.as_ref());
            assert_eq!(builder.build(&input), &full);
            assert_eq!(full.queued_previews, ITEMS[..count]);
            assert_eq!(full.revision, count as u64);
            assert_eq!(full.blocks, baseline.blocks);
            assert_eq!(full.status, baseline.status);
            assert_eq!(full.validate(), Ok(()));
            previous = Some(full);
        }
        let echoes = ITEMS.map(|item| band(width, item, true)).join("\n\n");
        let text = format!("{prompt}\n\n⏺ First answer.\n\n{echoes}\n\n⏺ Final answer.");
        let input = TerminalLines::from_raw_lines(0, text.lines());
        let full = build(AgentKind::Claude, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &full);
        assert_eq!(full.queued_previews, NO_PREVIEWS);
        assert_eq!(full.blocks.len(), 6);
        for (i, block) in full.blocks.iter().enumerate() {
            if i == 1 || i == 5 {
                assert!(matches!(block.body, BlockBody::Agent(_)));
            } else {
                assert!(matches!(block.body, BlockBody::Person(_)));
            }
        }
        for (block, item) in full.blocks[2..5].iter().zip(ITEMS) {
            assert!(format!("{block:?}").contains(item));
        }
    }
}

#[test]
fn live_previews_do_not_take_reply_text_or_the_current_draft() {
    let prompt = band(120, PROMPT, true);
    for answer in ["", "\n\n⏺", "\n\n⏺ There is a pier.\n\n  The pier is open."] {
        let before = format!("{prompt}{}", answer.replace('⏺', &format!("{WHITE}⏺\x1b[0m")));
        let baseline = read(&frame(120, &before, &[]));
        let queued = frame(120, &before, &ITEMS);
        for text in [
            queued.replace("ctrl+enter", "ctrl+x ctrl+s"),
            queued
                .replace(EDIT, DRAFT)
                .replace(BUSY, "  ⏵⏵ auto mode on (shift+tab to cycle)"),
            queued.replace("✢ Mulling…", "· Quantumizing… (7s · ↓ 4 tokens)"),
            queued.replace("215;119;87m✢ Mulling", "230;115;102m· Brewing"),
            queued.replace("✢ Mulling…", "·\x1b[0m \x1b[38;2;215;119;87mMulling…"),
        ] {
            let doc = read(&text);
            assert_eq!(doc.queued_previews, ITEMS);
            assert_eq!(doc.blocks, baseline.blocks);
            assert!(doc.permission_prompt.is_none());
            assert!(doc.status.is_some());
            if answer.ends_with('.') {
                assert!(format!("{:?}", doc.blocks).contains("The pier is open."));
            }
        }
    }
}

#[test]
fn a_wrapped_preview_never_invents_word_breaks_or_a_second_message() {
    let first = "a".repeat(77);
    let next = format!("{BAND}  {MUTED}{}\x1b[39m \x1b[0m", "b".repeat(77));
    let end = format!("{BAND}  {MUTED}{}\x1b[39m{}\x1b[0m", "c".repeat(45), " ".repeat(33));
    let frame = frame(80, &band(80, PROMPT, true), &[&first, ITEMS[2]]);
    let whole = frame.replace(
        &band(80, &first, false),
        &format!("{}\n{next}\n{end}", band(80, &first, false)),
    );
    let doc = read(&whole);
    assert_eq!(doc.queued_previews, [format!("{first}…"), ITEMS[2].to_owned()]);
    assert_eq!(doc.blocks.len(), 1);
    for broken in [
        whole.replace(&next, "  ordinary answer text"),
        whole.replace(&next, &next.replace(MUTED, WHITE)),
        whole.replace(&band(80, &first, false), ""),
        whole.replace(&end, "  More of the reply."),
    ] {
        assert_eq!(read(&broken).queued_previews, NO_PREVIEWS);
    }
}

#[test]
fn incomplete_or_quoted_controls_do_not_hide_messages() {
    let prompt = band(80, PROMPT, true);
    let queued = frame(80, &prompt, &ITEMS);
    let first = band(80, ITEMS[0], false);
    let rule = format!("{BORDER}{}\x1b[0m", "─".repeat(80));
    for unclear in [
        queued.replace(&prompt, ""),
        queued.replacen(&prompt, "⏺ An ordinary answer.", 1),
        queued.replace(&prompt, &format!("⏺ Example:\n\n  \x60\x60\x60text\n{prompt}")),
        format!("⏺ Example:\n\n  \x60\x60\x60text\n{queued}\n  \x60\x60\x60"),
        queued.replace(HOOK, "  ⎿  Queued · press a key"),
        queued.replace(HOOK, ""),
        queued.replace(SPINNER, "✢ Mulling…"),
        queued.replace(SPINNER, "\x1b[38;2;215;119;87m✢\x1b[0m  Mulling…"),
        queued.replace(&rule, ""),
        queued.replace(BUSY, "  ? for shortcuts"),
        queued.replace(BUSY, ""),
        queued.replace(&format!("{MUTED}{HOOK}"), &format!("{WHITE}{HOOK}")),
        queued.replace(&format!("{SPINNER}\n\n"), ""),
        queued.replace(&format!("{MUTED}❯\u{a0}"), &format!("{WHITE}❯\u{a0}")),
        queued.replace(&format!("{MUTED}❯ {WHITE}"), &format!("{MUTED}❯ {MUTED}")),
        queued.replace(EDIT, "Press up to edit queued messages"),
        queued.replace(EDIT, "1. Still a question"),
        queued.replace(&first, &first.replace(MUTED, WHITE)),
        queued.replacen(&first, &first.replace(BAND, ""), 1),
        queued.replace(ITEMS[0], "\x1b]8;;https://example.org\x07Blue pier\x1b]8;;\x07"),
        queued.replace(&format!("\n\n{first}"), &format!("\n{first}")),
        queued.replace(&format!("\n{MUTED}{HOOK}"), &format!("\n\n{MUTED}{HOOK}")),
        queued.replace(BAND, ""),
        queued.replace(ITEMS[0], "/compact "),
        queued.replacen(&first, &band(79, ITEMS[0], false), 1),
        queued.replace(&prompt, &format!("{prompt}\n\n{WHITE}⏺\x1b[0m \x60\x60\x60text")),
        queued.replace(&band(80, ITEMS[2], false), &band(80, ITEMS[2], true)),
        format!("{queued}\n\n⏺ The reply continues."),
    ] {
        let doc = read(&unclear);
        assert_eq!(doc.queued_previews, NO_PREVIEWS, "{unclear}");
        assert!(format!("{:?}", doc.blocks).contains(ITEMS[2]), "{unclear}");
    }
}

#[test]
fn preview_limits_apply_to_whole_groups_and_escape_direction_changes() {
    let prompt = band(80, PROMPT, true);
    let entries = [ITEMS[2]; DocumentLimits::MAX_QUEUED_PREVIEWS];
    assert_eq!(read(&frame(80, &prompt, &entries)).queued_previews, entries);
    let extra = [ITEMS[2]; DocumentLimits::MAX_QUEUED_PREVIEWS + 1];
    assert_eq!(read(&frame(80, &prompt, &extra)).queued_previews, NO_PREVIEWS);
    let escaped = read(&frame(80, &prompt, &["East\u{202e}west"]));
    assert_eq!(escaped.queued_previews, ["East\\u{202E}west"]);
    let long = read(&frame(
        160,
        &band(160, PROMPT, true),
        &["a\u{202e}".repeat(140).as_str()],
    ));
    assert_eq!(long.queued_previews.len(), 1);
    assert!(long.queued_previews[0].ends_with('…'));
    assert!(long.queued_previews[0].len() <= DocumentLimits::MAX_STATUS_BYTES);
}

#[test]
fn the_current_question_or_permission_keeps_its_own_role() {
    let before = frame(80, &band(80, PROMPT, true), &ITEMS);
    let (body, _) = before.split_once(BORDER).expect("input box");
    let card = read(&format!(
        "{body}─────────────────────────────\n  Ask · Area\n\n  Where to start?\n  ❯ 1. Pier\n    2. Reef\n    3. Type something else\n\n  ↑/↓ to navigate · Enter to select · Esc to cancel"
    ));
    assert_eq!(card.queued_previews, NO_PREVIEWS);
    assert!(matches!(
        card.blocks.last().map(|b| &b.body),
        Some(BlockBody::Question(_))
    ));
    let permission = read(&format!(
        "{body}─────────────────────────────\n Bash command\n\n  echo tide\n  Show tide\n\n Do you want to proceed?\n❯ 1. Yes\n  2. No\n\nEsc to cancel · Tab to amend"
    ));
    assert_eq!(permission.queued_previews, NO_PREVIEWS);
    assert!(permission.permission_prompt.is_some());
}

#[test]
fn the_next_queue_keeps_all_three_submitted_prompts() {
    let echoes = ITEMS.map(|item| band(120, item, true)).join("\n\n");
    let before = format!(
        "{}\n\n{WHITE}⏺\x1b[0m First answer.\n\n\n\n{echoes}",
        band(120, PROMPT, true)
    );
    let full = read(&frame(120, &before, &["North bay"]));
    assert_eq!(full.queued_previews, ["North bay"]);
    assert_eq!(full.blocks.len(), 5);
    assert_eq!(full.blocks, read(&frame(120, &before, &[])).blocks);
    for (block, item) in full.blocks[2..].iter().zip(ITEMS) {
        assert!(matches!(block.body, BlockBody::Person(_)));
        assert!(format!("{block:?}").contains(item));
    }

    let mixed = before.replacen(&band(120, ITEMS[0], true), &band(120, ITEMS[0], false), 1);
    assert_eq!(read(&frame(120, &mixed, &["North bay"])).queued_previews, NO_PREVIEWS);
    let done = read(&format!(
        "{before}\n\n⏺ Second answer.\n\n{}\n\n⏺ Final answer.",
        band(120, "North bay", true)
    ));
    assert_eq!(done.queued_previews, NO_PREVIEWS);
    assert_eq!(done.blocks.len(), 8);
    assert_eq!(done.blocks[..5], full.blocks);
}

#[test]
fn a_cut_queue_or_a_soft_wrap_does_not_publish_a_suffix() {
    use horizon_conversation::reader::{CellAttributes, TerminalCell, TerminalColor};

    let frame = frame(80, &band(80, PROMPT, true), &ITEMS);
    for cut in [1_usize, 2, 4, 6] {
        let mut input = TerminalLines::from_raw_lines(cut as u64, frame.lines().skip(cut));
        input.lines[0].mark_preceded();
        let doc = build(AgentKind::Claude, &input, None);
        assert_eq!(doc.queued_previews, NO_PREVIEWS);
        assert!(format!("{:?}", doc.blocks).contains(ITEMS[2]));
    }
    let mut input = TerminalLines::from_raw_lines(0, frame.lines());
    input.lines[2].append_wrapped_cells(&[TerminalCell {
        text: "more".into(),
        fg: TerminalColor::DefaultForeground,
        bg: TerminalColor::DefaultBackground,
        attributes: CellAttributes::NONE,
        link_uri: None,
    }]);
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.queued_previews, NO_PREVIEWS);
    assert!(format!("{:?}", doc.blocks).contains("more"));
}

fn palettes(dark: String) -> [String; 6] {
    let light = dark
        .replace("55;55;55m", "240;240;240m")
        .replace("153;153;153m", "102;102;102m")
        .replace("255;255;255m", "0;0;0m")
        .replace("136;136;136m", "138;138;138m");
    let indexed = dark
        .replace(BAND, "\x1b[47m")
        .replace(MUTED, "\x1b[90m")
        .replace(WHITE, "\x1b[30m")
        .replace(BORDER, "\x1b[37m")
        .replace("38;2;215;119;87m✢ Mulling", "91m✢ Mu\x1b[93mll\x1b[91ming");
    let reverse = dark
        .replace(BAND, "\x1b[100m")
        .replace(WHITE, "\x1b[97m")
        .replace(BORDER, "\x1b[37m")
        .replace(&format!("{MUTED}{HOOK}"), &format!("\x1b[2;37m{HOOK}"))
        .replace(&format!("{MUTED}❯\u{a0}"), "\x1b[2;37m❯\u{a0}")
        .replace(MUTED, "\x1b[37m")
        .replace("38;2;215;119;87m✢ Mulling", "91m✢ Mu\x1b[93mll\x1b[91ming");
    let orange = |s: &str| {
        s.replace(
            "215;119;87m✢ Mulling",
            "255;153;51m✢ Mu\x1b[38;2;255;183;101mll\x1b[38;2;255;153;51ming",
        )
    };
    let dark_orange = orange(&dark);
    let light_orange = orange(&light).replace("240;240;240m", "220;220;220m");
    [dark, light, indexed, reverse, dark_orange, light_orange]
}

#[test]
fn the_colors_of_the_whole_group_must_match() {
    let before = format!("{}\n\n{WHITE}⏺\x1b[0m The pier is open.", band(120, PROMPT, true));
    let [dark, light, indexed, reverse, dark_orange, light_orange] = palettes(frame(120, &before, &ITEMS));
    for frame in [&dark, &light, &indexed, &reverse, &dark_orange, &light_orange] {
        let doc = read(frame);
        assert_eq!(doc.queued_previews, ITEMS, "{frame}");
        assert_eq!(read(&frame.replace(EDIT, &redraw_edit())), doc);
        assert_eq!(doc.blocks.len(), 2);
        assert!(format!("{:?}", doc.blocks).contains("The pier is open."));
        let draft = frame
            .replace(EDIT, DRAFT)
            .replace(BUSY, "  ⏵⏵ auto mode on (shift+tab to cycle)");
        assert_eq!(read(&draft).queued_previews, ITEMS);
    }
    for mixed in [
        dark.replace(BORDER, "\x1b[38;2;138;138;138m"),
        light.replace("102;102;102m", "153;153;153m"),
        light_orange.replace("220;220;220m", "55;55;55m"),
        dark_orange.replace("255;183;101m", "153;153;153m"),
        indexed.replace("91m✢", "97m✢"),
        indexed.replace("93mll", "90mll"),
        reverse.replace("[2;37m", "[37m"),
    ] {
        assert_eq!(read(&mixed).queued_previews, NO_PREVIEWS);
    }
}

#[test]
fn a_streamed_answer_can_have_the_edit_and_interrupt_hints_without_a_spinner() {
    let prompt = band(120, PROMPT, true);
    let reply = format!("{prompt}\n\n{WHITE}⏺\x1b[0m There is a pier.\n\n  The pier is open.");
    let stream = |head: &str, items: &[&str]| {
        frame(120, head, items)
            .replace(&format!("{SPINNER}\n\n"), "")
            .replace(BUSY, "  ⏵⏵ auto mode on (shift+tab to cycle) · esc to interrupt")
    };
    let text = stream(&reply, &ITEMS);
    let doc = read(&text);
    let expected = read(&stream(&reply, &[]));
    assert_eq!(doc.queued_previews, ITEMS);
    assert_eq!(doc.blocks, expected.blocks);
    assert_eq!(doc.status, expected.status);
    assert!(doc.status.is_some());
    assert_eq!(read(&text.replace(EDIT, DRAFT)), doc);
    for weak in [
        stream(&prompt, &ITEMS),
        stream(&format!("{prompt}\n\n{WHITE}⏺\x1b[0m"), &ITEMS),
        text.replace(" · esc to interrupt", ""),
        text.replace(EDIT, "Another draft"),
        text.replace(EDIT, DRAFT).replace(" · esc to interrupt", ""),
        text.replace(&format!("\n\n{BORDER}"), &format!("\n{BORDER}")),
    ] {
        let doc = read(&weak);
        assert_eq!(doc.queued_previews, NO_PREVIEWS, "{weak}");
        assert!(format!("{:?}", doc.blocks).contains(ITEMS[2]));
    }
}

#[test]
fn the_queue_can_change_below_a_reused_history_prefix() {
    let history = (0..60)
        .map(|n| format!("{}\n\n⏺ Reply {n}.", band(80, &format!("Chapter {n}"), true)))
        .collect::<Vec<_>>()
        .join("\n\n");
    let prompt = format!("{history}\n\n{}", band(80, PROMPT, true));
    let mut previous = None;
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    for count in [0, 1, 2, 3, 1, 0] {
        let text = frame(80, &prompt, &ITEMS[..count]);
        let input = TerminalLines::from_raw_lines_cols(0, 80, text.lines());
        let full = build(AgentKind::Claude, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &full);
        assert_eq!(full.queued_previews, ITEMS[..count]);
        assert_eq!(full.blocks.len(), 121);
        previous = Some(full);
    }
}

fn redraw_edit() -> String {
    EDIT.replace(' ', "\x1b[0m \x1b[2m")
}

const MODE: &str = "  ⏵⏵ auto mode on (shift+tab to cycle)";
const MODE_COLOR: &str = "\x1b[38;2;255;193;7m";

fn mode_control() -> String {
    format!("  {MODE_COLOR}⏵⏵ auto mode on{MUTED} (shift+tab to cycle)\x1b[0m")
}

#[test]
fn edit_hint_keeps_its_role_with_neutral_spaces_only() {
    let repeated = ITEMS.map(|item| band(120, item, true)).join("\n\n");
    let prompt = band(120, PROMPT, true);
    for before in [prompt.clone(), format!("{prompt}\n\n⏺ First answer.\n\n{repeated}")] {
        let queued = frame(120, &before, &["North bay"]);
        let edited = queued.replace(EDIT, &redraw_edit());
        assert_eq!(read(&edited), read(&queued));
        assert_eq!(read(&edited).queued_previews, ["North bay"]);
        for damaged in [
            edited.replace("ress", "\x1b[0mress"),
            edited.replace("up", &format!("{MUTED}up")),
            edited.replace("queued", "edited"),
            edited.replace("edit", "\x1b[2;7medit"),
            edited.replace("\x1b[0m \x1b[2m", "\x1b[7m \x1b[2m"),
            edited.replace("interrupt", "start"),
        ] {
            assert_eq!(read(&damaged).queued_previews, NO_PREVIEWS);
        }
    }
}

#[test]
fn a_complete_interrupt_label_can_end_immediately_before_the_ellipsis() {
    let text = frame(60, &band(60, PROMPT, true), &ITEMS[..2]);
    let busy = format!("{}{MUTED} · esc to interrupt…\x1b[0m", mode_control());
    let short = text.replace(BUSY, &busy);
    let doc = read(&short);
    assert_eq!(doc.queued_previews, ITEMS[..2]);
    assert_eq!(doc.blocks.len(), 1);
    assert_eq!(doc.status, read(&text).status);
    for wrong in [
        short.replace("interrupt…", "interrup…"),
        short.replace("interrupt…", "interrupt… cancelled"),
        short.replace("interrupt…", "interrupt… · ? for shortcuts"),
        short.replace("auto mode on", "other status"),
        short.replace(MODE_COLOR, ""),
        short.replace(SPINNER, ""),
    ] {
        assert_eq!(read(&wrong).queued_previews, NO_PREVIEWS);
    }
}

#[test]
fn a_live_hint_may_be_followed_by_the_shortcut() {
    let text = frame(80, &band(80, PROMPT, true), &ITEMS[..2]);
    let busy = format!("{MODE} · esc to interrupt · ← for agents");
    let text = text.replace(BUSY, &busy).replace("Mulling", "Flambéing");
    assert_eq!(read(&text).queued_previews, ITEMS[..2]);
    assert_eq!(read(&text.replace(EDIT, &redraw_edit())).queued_previews, ITEMS[..2]);
}

#[test]
fn a_typed_draft_inside_the_box_can_replace_the_interrupt_hint_during_a_reply() {
    let prompt = band(120, PROMPT, true);
    let reply = format!("{prompt}\n\n{WHITE}⏺\x1b[0m There is a pier.\n\n  The pier is open.");
    let with_draft = |head: &str, items: &[&str]| {
        frame(120, head, items)
            .replace(&format!("{SPINNER}\n\n"), "")
            .replace(EDIT, DRAFT)
            .replace(BUSY, &mode_control())
    };
    let text = with_draft(&reply, &ITEMS);
    let doc = read(&text);
    let baseline = read(&with_draft(&reply, &[]));
    assert_eq!(doc.queued_previews, ITEMS);
    assert_eq!(doc.blocks, baseline.blocks);
    assert_eq!(doc.status, baseline.status);
    for unclear in [
        with_draft(&prompt, &ITEMS),
        with_draft(&format!("{prompt}\n\n{WHITE}⏺\x1b[0m"), &ITEMS),
        text.replace(DRAFT, EDIT),
        text.replace(DRAFT, "New draft"),
        text.replace("auto mode on", "other status"),
        text.replace(MODE_COLOR, ""),
        text.replace(&format!("{MUTED} (shift"), " (shift"),
        text.replace("cycle)", "cycle) · ? for shortcuts"),
    ] {
        assert_eq!(read(&unclear).queued_previews, NO_PREVIEWS);
    }
}

#[test]
fn a_wrapped_mode_shortcut_must_be_complete_and_aligned() {
    for (width, hint) in [
        (48, " · esc to interrupt · ← for …"),
        (80, " (shift+tab to cycle) · esc to interrupt · ← for agents"),
    ] {
        let row = format!("  {MODE_COLOR}⏵⏵ auto mode on{MUTED}{hint}\x1b[0m");
        let text = frame(width, &band(width, PROMPT, true), &ITEMS[..2]);
        let extra = format!("{}{MUTED}◐ medium · /effort\x1b[0m", " ".repeat(width - 20));
        let queued = text.replace(BUSY, &format!("{row}\n{extra}"));
        let doc = read(&queued);
        assert_eq!(doc.queued_previews, ITEMS[..2]);
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(read(&queued.replace(EDIT, &redraw_edit())), doc);
        for wrong in [
            queued.replace("medium", "change"),
            queued.replace("/effort", "/other"),
            queued.replace("◐", "*"),
            queued.replace("for ", "see "),
            queued.replace("interrupt", "cancel"),
            queued.replace(&extra, &format!(" {extra}")),
            queued.replace(&extra, &extra.replace(MUTED, WHITE)),
            queued.replace(&extra, &format!("\n{extra}")),
            format!("{queued}\n  extra"),
        ] {
            assert_eq!(read(&wrong).queued_previews, NO_PREVIEWS);
        }
    }
}

#[test]
fn the_mode_control_can_share_one_row_with_the_interrupt_hint_during_a_reply() {
    for width in [92, 93, 94, 96, 100, 120, 160] {
        let before = format!("{}\n\n{WHITE}⏺\x1b[0m First answer.", band(width, PROMPT, true));
        let queued = frame(width, &before, &ITEMS[..1]).replace(&format!("{SPINNER}\n\n"), "");
        let hint = format!(
            "{}{MUTED} · esc to interrupt · ← for agents{}◐ medium · /effort\x1b[0m",
            mode_control(),
            " ".repeat(width - 92)
        );
        let text = queued.replace(BUSY, &hint).replace(EDIT, &redraw_edit());
        let doc = read(&text);
        if width == 92 {
            assert_eq!(doc.queued_previews, NO_PREVIEWS);
            continue;
        }
        assert_eq!(doc.queued_previews, ITEMS[..1]);
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(read(&text.replace("agents ", "agents")).queued_previews, NO_PREVIEWS);
        for bad in ["change", "medium extra"] {
            assert_eq!(read(&text.replace("medium", bad)).queued_previews, NO_PREVIEWS);
        }
    }
}

#[test]
fn the_interrupt_ellipsis_can_share_the_footer_with_a_second_row() {
    let extra = format!("{}{MUTED}◐ medium · /effort\x1b[0m", " ".repeat(40));
    let mode = format!("{}{MUTED} · esc to interrupt…\x1b[0m", mode_control());
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    for (count, edit) in [(1, redraw_edit()), (2, EDIT.to_owned())] {
        let prompt = band(60, PROMPT, true);
        let text = frame(60, &prompt, &ITEMS[..count])
            .replace(BUSY, &mode)
            .replace(EDIT, &edit);
        let queued = format!("{text}\n{extra}");
        let rows = queued.lines().chain(std::iter::repeat("")).take(42);
        let input = TerminalLines::from_raw_lines_cols(0, 60, rows);
        let doc = read(&queued);
        assert_eq!(doc.queued_previews, ITEMS[..count]);
        assert_eq!(doc, read(&text));
        assert_eq!(builder.build(&input).queued_previews, ITEMS[..count]);
        let stream = |above: &str, items: &[&str]| {
            frame(60, above, items)
                .replace(BUSY, &format!("{mode}\n{extra}"))
                .replace(&format!("{SPINNER}\n\n"), "")
        };
        let marker = format!("{prompt}\n\n{WHITE}⏺\x1b[0m");
        let answer = format!("{marker} First answer.\n\n  Next paragraph.");
        let baseline = read(&stream(&answer, &[]));
        let active = stream(&answer, &ITEMS[..count]);
        for live in [active.replace(EDIT, &edit), active.replace(EDIT, DRAFT)] {
            let doc = read(&live);
            assert_eq!(doc.queued_previews, ITEMS[..count]);
            assert_eq!(doc.blocks, baseline.blocks);
            assert_eq!(doc.status, baseline.status);
        }
        for weak in [
            stream(&prompt, &ITEMS[..count]),
            stream(&marker, &ITEMS[..count]),
            active.replace("interrupt…", "interrup…"),
            active.replace(EDIT, "Draft"),
            active.replace(MODE_COLOR, ""),
            active.replace(&extra, ""),
            active.replace(&extra, &format!(" {extra}")),
            active.replace("Next paragraph.", "\x60\x60\x60text"),
        ] {
            let doc = read(&weak);
            assert_eq!(doc.queued_previews, NO_PREVIEWS);
            assert!(format!("{:?}", doc.blocks).contains(ITEMS[0]));
        }
        for wrong in [
            format!("⏺ Example:\n\n  \x60\x60\x60text\n{queued}"),
            format!("⏺ Example:\n\n  \x60\x60\x60text\n{queued}\n  \x60\x60\x60"),
            queued.replace(&prompt, &format!("{prompt}\n\n{WHITE}⏺\x1b[0m \x60\x60\x60text")),
            queued.replace(&format!("  {MODE_COLOR}"), &format!("> {MODE_COLOR}")),
            queued.replace("interrupt…", "interrup…"),
            queued.replace("interrupt…", "interrupt… note"),
            queued.replace("◐", "*"),
            queued.replace("medium", "change"),
            queued.replace(&extra, &format!(" {extra}")),
            queued.replace(MODE_COLOR, ""),
            queued.replace(SPINNER, ""),
            format!("{queued}\n  extra"),
        ] {
            assert_ne!(queued, wrong);
            let doc = read(&wrong);
            assert_eq!(doc.queued_previews, NO_PREVIEWS);
            assert!(format!("{:?}", doc.blocks).contains(ITEMS[0]), "{wrong}");
        }
    }
}

#[test]
fn the_navigation_hint_can_end_only_at_the_right_margin() {
    for width in 38..=92 {
        let hint = if width < 60 {
            " · esc to interrupt · ← for agents"
        } else {
            " (shift+tab to cycle) · esc to interrupt · ← for agents"
        };
        let room = width - "  ⏵⏵ auto mode on".chars().count() - 2;
        let clipped;
        let control = if hint.chars().count() > room {
            clipped = format!("{}…", hint.chars().take(room - 1).collect::<String>());
            &clipped
        } else {
            hint
        };
        let header = format!("  {MODE_COLOR}⏵⏵ auto mode on{MUTED}{control}\x1b[0m");
        let extra = format!("{}{MUTED}◐ medium · /effort\x1b[0m", " ".repeat(width - 20));
        let base = frame(width, &band(width, PROMPT, true), &ITEMS[..1]);
        let queued = base.replace(BUSY, &format!("{header}\n{extra}"));
        let doc = read(&queued);
        if width == 38 {
            assert_eq!(doc.queued_previews, NO_PREVIEWS);
            continue;
        }
        assert_eq!(doc.queued_previews, ITEMS[..1], "width {width}");
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.status, read(&base).status);
        let stream = queued.replace(&format!("{SPINNER}\n\n"), "").replace(
            &band(width, PROMPT, true),
            &format!("{}\n\n{WHITE}⏺\x1b[0m First answer.", band(width, PROMPT, true)),
        );
        let answer = read(&stream);
        assert_eq!(answer.queued_previews, ITEMS[..1], "stream at {width}");
        assert_eq!(answer.blocks.len(), 2);
        for wrong in [
            queued.replace("interrupt", "interrupX"),
            queued.replace("auto mode", "auto task"),
            queued.replace("⏵⏵", ">>"),
            queued.replace(&extra, &extra.replacen(' ', "", 1)),
        ] {
            assert_eq!(read(&wrong).queued_previews, NO_PREVIEWS);
        }
        if control.ends_with('…') {
            for bad in ["s…", "…?", ""] {
                let wrong = queued.replace(control, &control.replace('…', bad));
                assert_eq!(read(&wrong).queued_previews, NO_PREVIEWS);
            }
        }
    }
}

#[test]
fn the_effort_shortcut_needs_a_matching_symbol_and_name() {
    for (control, mismatched) in [
        ("● high", "◐ high"),
        ("○ low", "● low"),
        ("◐ medium", "○ medium"),
        ("◉ xhigh", "● xhigh"),
        ("◈ max", "○ max"),
    ] {
        for width in [60, 120] {
            let navigation = if width == 60 { "…\n" } else { " · ← for agents" };
            let available = if width == 60 { width - 2 } else { width - 74 };
            let shortcut = format!("{control} · /effort");
            let gap = " ".repeat(available - shortcut.chars().count());
            let mode = format!(
                "{}{MUTED} · esc to interrupt{navigation}\x1b[0m{gap}{MUTED}{shortcut}\x1b[0m",
                mode_control()
            );
            let prompt = band(width, PROMPT, true);
            let before = format!("{prompt}\n\n{WHITE}⏺\x1b[0m First answer.\n\n  Next paragraph.");
            let stream = |items: &[&str]| {
                frame(width, &before, items)
                    .replace(BUSY, &mode)
                    .replace(&format!("{SPINNER}\n\n"), "")
                    .replace(EDIT, &redraw_edit())
            };
            let reply = read(&stream(&[]));
            for count in 1..=2 {
                let active = stream(&ITEMS[..count]);
                let doc = read(&active);
                assert_eq!(doc.queued_previews, ITEMS[..count], "{control} at {width}");
                assert_eq!(doc.blocks, reply.blocks);
                assert_eq!(doc.status, reply.status);
                for wrong in [
                    active.replace(control, mismatched),
                    active.replace(&shortcut, &format!(" {shortcut}")),
                    active.replace("/effort", "/other!"),
                ] {
                    let retained = read(&wrong);
                    assert_eq!(retained.queued_previews, NO_PREVIEWS);
                    assert!(format!("{:?}", retained.blocks).contains(ITEMS[0]));
                }
            }
        }
    }
}

#[test]
fn the_mode_label_alone_needs_the_last_narrow_width_and_a_real_draft() {
    let short = format!("  {MODE_COLOR}⏵⏵ auto mode on\x1b[0m");
    for width in [38, 39, 40, 41, 120] {
        let prompt = band(width, PROMPT, true);
        let marker = format!("{prompt}\n\n{WHITE}⏺\x1b[0m");
        let answer = format!("{marker} First answer.\n\n  Next paragraph.");
        let draft = |before: &str| frame(width, before, &ITEMS).replace(EDIT, DRAFT).replace(BUSY, &short);
        let stream = |before: &str| draft(before).replace(&format!("{SPINNER}\n\n"), "");
        for text in [draft(&prompt), stream(&answer)] {
            if width != 39 {
                assert_eq!(read(&text).queued_previews, NO_PREVIEWS);
                continue;
            }
            let doc = read(&text);
            assert_eq!(doc.queued_previews, ITEMS);
            assert_eq!(doc, read(&text.replace(&short, &mode_control())));
            for wrong in [
                text.replace(MODE_COLOR, ""),
                text.replace(DRAFT, EDIT),
                text.replace(DRAFT, "Local draft"),
                text.replace("auto mode on", "auto mode on…"),
                text.replace("auto mode on", "auto mode off"),
                text.replace(&short, &format!("> {short}")),
                format!("⏺ Example:\n\n  ```text\n{text}"),
                format!("{text}\n  extra"),
                stream(&prompt),
                stream(&marker),
            ] {
                let retained = read(&wrong);
                assert_eq!(retained.queued_previews, NO_PREVIEWS, "{wrong:?}");
                assert!(format!("{:?}", retained.blocks).contains(ITEMS[0]));
            }
        }
    }
}

fn colored_frames(
    width: usize,
    spinner: bool,
    entries: &[&str],
) -> impl Iterator<Item = (String, &'static str, &'static str)> {
    let prompt = band(width, PROMPT, true);
    let response = format!("{prompt}\n\n{WHITE}⏺\x1b[0m First answer.\n\n  Next paragraph.");
    let input = if spinner {
        frame(width, &prompt, entries)
    } else {
        frame(width, &response, entries).replace(&format!("{SPINNER}\n\n"), "")
    };
    palettes(input)
        .into_iter()
        .zip([
            (MODE_COLOR, MUTED),
            ("\x1b[38;2;150;108;30m", "\x1b[38;2;102;102;102m"),
            ("\x1b[33m", "\x1b[90m"),
            ("\x1b[93m", "\x1b[2;37m"),
            ("\x1b[38;2;255;204;0m", MUTED),
            ("\x1b[38;2;255;153;0m", "\x1b[38;2;102;102;102m"),
        ])
        .map(|(input, (mode, hint))| (input, mode, hint))
}

fn words(color: &str, text: &str) -> String {
    format!("{color}{}\x1b[0m", text.replace(' ', &format!("\x1b[0m {color}")))
}

fn retains_history(text: &str) {
    let actual = read(text);
    assert_eq!(actual.queued_previews, NO_PREVIEWS, "{text:?}");
    assert!(format!("{:?}", actual.blocks).contains(ITEMS[0]));
}

#[test]
fn the_navigation_and_effort_text_match_the_active_palette() {
    for width in [39, 60, 120] {
        let navigation = match width {
            39 => " · esc to interrupt…",
            60 => " (shift+tab to cycle) · esc to interrupt…",
            _ => " (shift+tab to cycle) · esc to interrupt · ← for agents",
        };
        let gap = if width == 120 {
            " ".repeat(width - 92)
        } else {
            format!("\n{}", " ".repeat(width - 20))
        };
        for spinner in [false, true] {
            for (input, mode, hint) in colored_frames(width, spinner, &ITEMS) {
                let label = words(mode, "⏵⏵ auto mode on");
                let tail = words(hint, navigation);
                let effort = words(hint, "◐ medium · /effort");
                let footer = format!("  {label}{tail}{gap}{effort}");
                let active = input.replace(BUSY, &footer).replace(EDIT, &redraw_edit());
                let doc = read(&active);
                assert_eq!(doc.queued_previews, ITEMS, "{width} {spinner} {mode:?}");
                assert_eq!(doc.blocks, read(&input).blocks);
                if !spinner || width != 120 {
                    let wrong = if hint == "\x1b[2;37m" { "\x1b[22m" } else { "\x1b[2m" };
                    for changed in [
                        active.replace("interrupt", &format!("{wrong}interrupt")),
                        active.replace("medium", &format!("{wrong}medium")),
                        active.replace("/effort", "\x1b[39m/effort"),
                        active.replace("interrupt", "\x1b[48;5;1minterrupt"),
                        active.replace("medium", "\x1b[1mmedium"),
                    ] {
                        retains_history(&changed);
                    }
                }
            }
        }
    }
}

#[test]
fn the_draft_mode_label_keeps_one_color_even_when_both_yellows_match_the_band() {
    for width in [39, 60, 120] {
        for spinner in [false, true] {
            for (input, mode, hint) in colored_frames(width, spinner, &ITEMS) {
                let label = words(mode, "⏵⏵ auto mode on");
                let tail = if width == 39 {
                    String::new()
                } else {
                    words(hint, " (shift+tab to cycle)")
                };
                let draft = input.replace(BUSY, &format!("  {label}{tail}")).replace(EDIT, DRAFT);
                let doc = read(&draft);
                assert_eq!(doc.queued_previews, ITEMS, "{width} {spinner} {mode:?}");
                assert_eq!(doc.blocks, read(&input).blocks);
                if !spinner || width == 39 {
                    let other = if mode == MODE_COLOR {
                        "\x1b[38;2;255;204;0m"
                    } else {
                        MODE_COLOR
                    };
                    for changed in [
                        draft.replace("auto", &format!("{other}auto")),
                        draft.replace("auto", "\x1b[2mauto"),
                        draft.replace("auto", "\x1b[39mauto"),
                        draft.replace("⏵⏵", "\x1b[7m⏵⏵"),
                    ] {
                        retains_history(&changed);
                    }
                }
            }
        }
    }
}

#[test]
fn the_queue_edit_hint_is_empty_but_the_same_words_typed_in_terminal_are_a_draft() {
    use horizon_conversation::{AgentInputField, extract_agent_input_field};

    let queued = frame(120, &band(120, PROMPT, true), &ITEMS[..2]);
    let input = |text: &str| TerminalLines::from_raw_lines_cols(0, 120, text.lines());
    let observe = |text: &str| extract_agent_input_field(AgentKind::Claude, &input(text));
    let words = "Press up to edit queued messages";
    for screen in palettes(queued) {
        for edit in [
            EDIT.to_owned(),
            redraw_edit(),
            // Claude Code 2.1.357 paints no cursor cell and cuts the hint in a narrow terminal.
            format!("\x1b[0;2m{words}\x1b[0m"),
            "\x1b[0;2mPress up to edit queued…\x1b[0m".to_owned(),
            EDIT.replace("queued messages", "que…"),
        ] {
            let text = screen.replace(EDIT, &edit);
            assert_eq!(read(&text).queued_previews, ITEMS[..2], "{edit:?}");
            assert_eq!(observe(&text), AgentInputField::Empty);
        }
        for draft in [
            words.to_owned(),
            format!("{words}\x1b[7m \x1b[0m"),
            "\x1b[7mP\x1b[0mress up to edit queued messages".to_owned(),
            EDIT.replace("edit", "\x1b[0medit\x1b[2m"),
            EDIT.replace("ress", "\x1b[2;7mress"),
            EDIT.replace("queued", "\x1b[33mqueued"),
            EDIT.replace("queued", "\x1b[44mqueued"),
            EDIT.replace("queued", "\x1b]8;;https://example.org\x07queued\x1b]8;;\x07"),
            EDIT.replace("to edit", "to view"),
            format!("{EDIT} extra"),
            "Press up to edit queued…".to_owned(),
            EDIT.replace("queued messages", "…"),
            EDIT.replace("queued messages", "other…"),
            format!("{EDIT}\n  extra"),
        ] {
            let text = screen.replace(EDIT, &draft);
            assert!(observe(&text).is_non_empty(), "{draft:?}");
        }
    }
}

// Claude Code 2.1.357 keeps the status at the field while the screen is not
// full, so blank rows come between the queue and the status.
#[test]
fn blank_rows_above_the_status_keep_the_queue() {
    let status = format!("\n\n{SPINNER}");
    let rule = format!("{BORDER}{}\x1b[0m", "─".repeat(80));
    let notice = format!("{}{MUTED}◐ medium · /effort\x1b[0m", " ".repeat(62));
    for dark in palettes(frame(80, &band(80, PROMPT, true), &ITEMS)) {
        for gap in [1, 2, 11, 40] {
            let pushed = dark.replace(&status, &format!("{}{SPINNER}", "\n".repeat(gap + 1)));
            assert_eq!(read(&pushed).queued_previews, ITEMS, "{pushed}");
        }
    }
    let queued = frame(80, &band(80, PROMPT, true), &ITEMS).replace(&status, &format!("\n\n\n\n{SPINNER}"));
    let with_notice = queued.replacen(&format!("\n\n{rule}"), &format!("\n{notice}\n{rule}"), 1);
    assert_ne!(with_notice, queued);
    let doc = read(&with_notice);
    assert_eq!(doc.queued_previews, ITEMS, "{with_notice}");
    assert!(!format!("{:?}", doc.blocks).contains("/effort"), "{with_notice}");
    for unclear in [
        // Text of the agent or of another program is not the shortcut.
        with_notice.replace("◐ medium · /effort", "◐ medium · /effect"),
        with_notice.replace(&notice, &notice.replace(MUTED, WHITE)),
        with_notice.replace(&notice, notice.trim_start()),
        // Text between the queue and the status breaks the group.
        queued.replace(&format!("\n\n{SPINNER}"), &format!("\nOther text\n{SPINNER}")),
    ] {
        assert_ne!(unclear, with_notice);
        assert_eq!(read(&unclear).queued_previews, NO_PREVIEWS, "{unclear}");
    }
}
