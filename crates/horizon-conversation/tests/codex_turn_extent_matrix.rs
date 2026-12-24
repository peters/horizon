//! Exhaustive 160-cell class-audit matrix (`5 colour modes x 16 shapes x 2 states`)
//! for Codex submitted-turn extent and draft rejection (`CONV-73`).
//!
//! Includes one named test for each of the 44 cells that failed on the previous
//! PR head (`f043c18ef`), one test verifying all 114 previously passing cells
//! stay green, one test pinning the 2 stated plain-text limits (zero false
//! turns), and turn-end boundary tests for chrome and live-composer transitions.

use horizon_conversation::document::build;
use horizon_conversation::model::{AgentKind, BlockBody, ConversationDocument, Node};
use horizon_conversation::reader::TerminalLines;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColorMode {
    DarkTruecolor,
    LightTruecolor,
    Color256,
    Color16,
    Plain,
}

impl ColorMode {
    const ALL: &[Self] = &[
        Self::DarkTruecolor,
        Self::LightTruecolor,
        Self::Color256,
        Self::Color16,
        Self::Plain,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::DarkTruecolor => "dark-truecolor",
            Self::LightTruecolor => "light-truecolor",
            Self::Color256 => "256-color",
            Self::Color16 => "16-color",
            Self::Plain => "plain",
        }
    }

    const fn sub_bg(self) -> Option<&'static str> {
        match self {
            Self::DarkTruecolor => Some("48;2;53;56;64"),
            Self::LightTruecolor => Some("48;2;239;240;242"),
            Self::Color256 => Some("48;5;237"),
            Self::Color16 | Self::Plain => None,
        }
    }

    const fn draft_bg(self) -> Option<&'static str> {
        match self {
            Self::DarkTruecolor => Some("48;2;43;47;55"),
            Self::LightTruecolor => Some("48;2;234;235;237"),
            Self::Color256 => Some("48;5;236"),
            Self::Color16 | Self::Plain => None,
        }
    }

    fn pad_row(bg: Option<&str>) -> Option<String> {
        bg.map(|b| format!("\x1b[0;{b}m{:120}\x1b[0m", ""))
    }

    fn render_submitted(self, rows: &[&str]) -> Vec<String> {
        let mut out = Vec::new();
        let bg = self.sub_bg();
        if let Some(p) = Self::pad_row(bg) {
            out.push(p);
        }
        for (i, r) in rows.iter().enumerate() {
            if i == 0 {
                match (self, bg) {
                    (Self::Plain, _) => out.push(format!("› {r}")),
                    (_, Some(b)) => {
                        let pad = 118usize.saturating_sub(r.chars().count());
                        out.push(format!("\x1b[0;1;2;{b}m› \x1b[0;{b}m{r}{:pad$}\x1b[0m", ""));
                    }
                    (_, None) => out.push(format!("\x1b[0;1;2m› \x1b[0m{r}")),
                }
            } else if r.is_empty() {
                out.push(Self::pad_row(bg).unwrap_or_default());
            } else {
                match (self, bg) {
                    (Self::Plain, _) | (_, None) => out.push(format!("  {r}")),
                    (_, Some(b)) => {
                        let pad = 118usize.saturating_sub(r.chars().count());
                        out.push(format!("\x1b[0;{b}m  {r}{:pad$}\x1b[0m", ""));
                    }
                }
            }
        }
        if let Some(p) = Self::pad_row(bg) {
            out.push(p);
        }
        out
    }

    fn render_draft(self, rows: &[&str], with_footer: bool) -> Vec<String> {
        let mut out = Vec::new();
        let bg = self.draft_bg();
        if let Some(p) = Self::pad_row(bg) {
            out.push(p);
        }
        for (i, r) in rows.iter().enumerate() {
            if i == 0 {
                match (self, bg) {
                    (Self::Plain, _) => out.push(format!("› {r}")),
                    (_, Some(b)) => {
                        let pad = 118usize.saturating_sub(r.chars().count());
                        out.push(format!("\x1b[0;1;{b}m›\x1b[0;{b}m {r}{:pad$}\x1b[0m", ""));
                    }
                    (_, None) => out.push(format!("\x1b[0;1m›\x1b[0m {r}")),
                }
            } else if r.is_empty() {
                out.push(Self::pad_row(bg).unwrap_or_default());
            } else {
                match (self, bg) {
                    (Self::Plain, _) | (_, None) => out.push(format!("  {r}")),
                    (_, Some(b)) => {
                        let pad = 118usize.saturating_sub(r.chars().count());
                        out.push(format!("\x1b[0;{b}m  {r}{:pad$}\x1b[0m", ""));
                    }
                }
            }
        }
        if let Some(p) = Self::pad_row(bg) {
            out.push(p);
        }
        if with_footer {
            out.extend(self.footer());
        }
        out
    }

    fn empty_box(self) -> Vec<String> {
        let mut out = Vec::new();
        let bg = self.draft_bg();
        if let Some(p) = Self::pad_row(bg) {
            out.push(p);
        }
        match (self, bg) {
            (Self::Plain, _) => out.push("› Ask Codex to do anything".to_owned()),
            (_, Some(b)) => out.push(format!(
                "\x1b[0;1;{b}m›\x1b[0;{b}m \x1b[0;2;{b}mAsk Codex to do anything\x1b[0;{b}m{:94}\x1b[0m",
                ""
            )),
            (_, None) => out.push("\x1b[0;1m›\x1b[0m \x1b[0;2mAsk Codex to do anything\x1b[0m".to_owned()),
        }
        if let Some(p) = Self::pad_row(bg) {
            out.push(p);
        }
        out.extend(self.footer());
        out
    }

    fn footer(self) -> Vec<String> {
        match self {
            Self::DarkTruecolor => vec![
                "  \x1b[0;38;2;246;226;183mgpt-5.4-nano default\x1b[0;38;2;140;145;155m · \x1b[0;38;2;171;223;167m/home/demo/tide-pool\x1b[0m".to_owned(),
                "                                                                                               \x1b[0;38;2;140;145;155m⚠ \x1b[0;38;2;196;167;103m1 warning\x1b[0;38;2;140;145;155m · \x1b[0;1;38;2;224;230;241mf2\x1b[0;38;2;140;145;155m to view\x1b[0m".to_owned(),
            ],
            Self::LightTruecolor => vec![
                "  \x1b[0;38;2;152;102;34mgpt-5.4-nano default\x1b[0;38;2;110;112;117m · \x1b[0;38;2;59;127;44m/home/demo/tide-pool\x1b[0m".to_owned(),
                "                                                                                               \x1b[0;38;2;110;112;117m⚠ \x1b[0;38;2;139;98;20m1 warning\x1b[0;38;2;110;112;117m · \x1b[0;1;38;2;60;63;69mf2\x1b[0;38;2;110;112;117m to view\x1b[0m".to_owned(),
            ],
            Self::Color256 => vec![
                "  \x1b[0;38;5;223mgpt-5.4-nano default\x1b[0;38;5;246m · \x1b[0;38;5;151m/home/demo/tide-pool\x1b[0m".to_owned(),
                "                                                                                               \x1b[0;38;5;246m⚠ \x1b[0;38;5;179m1 warning\x1b[0;38;5;246m · \x1b[0;1;38;5;254mf2\x1b[0;38;5;246m to view\x1b[0m".to_owned(),
            ],
            Self::Color16 => vec![
                "  \x1b[0;38;5;6mgpt-5.4-nano default\x1b[0m · \x1b[0;38;5;2m/home/demo/tide-pool\x1b[0m".to_owned(),
                "                                                                                               ⚠ 1 warning · \x1b[0;1mf2\x1b[0m to view".to_owned(),
            ],
            Self::Plain => vec![
                "  gpt-5.4-nano default · /home/demo/tide-pool".to_owned(),
                "                                                                                               ⚠ 1 warning · f2 to view".to_owned(),
            ],
        }
    }

    fn bullet(self, text: &str) -> String {
        match self {
            Self::Plain => format!("• {text}"),
            _ => format!("\x1b[0;2m• \x1b[0m{text}"),
        }
    }

    fn tool_rows(self) -> Vec<String> {
        match self {
            Self::Plain => vec!["• Explored".to_owned(), "  └ Read parser.py".to_owned()],
            _ => vec![
                "\x1b[0;2m• \x1b[0mExplored".to_owned(),
                "\x1b[0;2m  └ \x1b[0mRead parser.py".to_owned(),
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    OneLine,
    WrappedLong,
    TwoPara,
    ThreeParaWrapped,
    IndentTwo,
    StartsDash,
    StartsPipe,
    StartsGt,
    StartsNumP2,
    StartsNumP1,
    PastedMarker,
    DirectTool,
    DirectBullet,
    DirectDraftOneWithFooter,
    DirectDraftMultiWithFooter,
    DirectDraftMultiNoFooter,
}

impl Shape {
    const ALL: &[Self] = &[
        Self::OneLine,
        Self::WrappedLong,
        Self::TwoPara,
        Self::ThreeParaWrapped,
        Self::IndentTwo,
        Self::StartsDash,
        Self::StartsPipe,
        Self::StartsGt,
        Self::StartsNumP2,
        Self::StartsNumP1,
        Self::PastedMarker,
        Self::DirectTool,
        Self::DirectBullet,
        Self::DirectDraftOneWithFooter,
        Self::DirectDraftMultiWithFooter,
        Self::DirectDraftMultiNoFooter,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnState {
    Submitted,
    Draft,
}

const THREE_PARA_ROWS: &[&str] = &[
    "I want to understand how the tide-pool project turns raw buoy readings into the daily harbour summary. Start with the",
    "parser: read the module that decodes a reading.",
    "",
    "Then look at the export step. It writes a CSV file and a JSON file for each station, and I think the two files do not",
    "always agree.",
    "",
    "Do not change any file yet. Give me a short list of what you found.",
];

const THREE_PARA_EXPECTED: &str = "I want to understand how the tide-pool project turns raw buoy readings into the daily harbour summary. Start with the parser: read the module that decodes a reading.\n\nThen look at the export step. It writes a CSV file and a JSON file for each station, and I think the two files do not always agree.\n\nDo not change any file yet. Give me a short list of what you found.";

const TWO_PARA_ROWS: &[&str] = &[
    "First paragraph about parser.py.",
    "",
    "Second paragraph about export.py.",
];

const TWO_PARA_EXPECTED: &str = "First paragraph about parser.py.\n\nSecond paragraph about export.py.";

fn nodes_text(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => {
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                for i in inlines {
                    out.push_str(&i.text);
                }
            }
            Node::Code { text, .. } => {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
            Node::List { items, .. } => {
                for it in items {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&nodes_text(&it.nodes));
                }
            }
            Node::Quote(children) => {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&nodes_text(children));
            }
            Node::Table { head, rows } => {
                for c in head {
                    for i in c {
                        out.push_str(&i.text);
                    }
                }
                for r in rows {
                    for c in r {
                        for i in c {
                            out.push_str(&i.text);
                        }
                    }
                }
            }
            Node::Embed(e) => out.push_str(e.asset.as_str()),
        }
    }
    out
}

fn summarize(doc: &ConversationDocument) -> (Vec<String>, Vec<String>, usize) {
    let mut persons = Vec::new();
    let mut agents = Vec::new();
    let mut tools = 0usize;
    for b in &doc.blocks {
        match &b.body {
            BlockBody::Person(n) => persons.push(nodes_text(n)),
            BlockBody::Agent(n) => agents.push(nodes_text(n)),
            BlockBody::ToolRun(t) => tools += t.len(),
            _ => {}
        }
    }
    (persons, agents, tools)
}

fn shape_prompt_rows(shape: Shape) -> (&'static [&'static str], &'static str) {
    match shape {
        Shape::OneLine => (&["Summarize tide-pool."], "Summarize tide-pool."),
        Shape::WrappedLong => (
            &[
                "I want to understand how the tide-pool project turns raw buoy readings into the daily harbour summary. Start with the",
                "parser: read the module that decodes a reading.",
            ],
            "I want to understand how the tide-pool project turns raw buoy readings into the daily harbour summary. Start with the parser: read the module that decodes a reading.",
        ),
        Shape::TwoPara
        | Shape::DirectTool
        | Shape::DirectBullet
        | Shape::DirectDraftOneWithFooter
        | Shape::DirectDraftMultiWithFooter
        | Shape::DirectDraftMultiNoFooter => (TWO_PARA_ROWS, TWO_PARA_EXPECTED),
        Shape::ThreeParaWrapped => (THREE_PARA_ROWS, THREE_PARA_EXPECTED),
        Shape::IndentTwo => (
            &["Intro paragraph.", "", "  indented two spaces on its own"],
            "Intro paragraph.\n\n  indented two spaces on its own",
        ),
        Shape::StartsDash => (
            &["Check this list:", "", "- dash item"],
            "Check this list:\n\n- dash item",
        ),
        Shape::StartsPipe => (
            &["Check this table:", "", "| col_a | col_b |"],
            "Check this table:\n\n| col_a | col_b |",
        ),
        Shape::StartsGt => (
            &["Check this quote:", "", "> quote line"],
            "Check this quote:\n\n> quote line",
        ),
        Shape::StartsNumP2 => (
            &["Check this step:", "", "1. numbered item"],
            "Check this step:\n\n1. numbered item",
        ),
        Shape::StartsNumP1 => (
            &["1. Check parser.py", "2. Check export.py"],
            "1. Check parser.py\n2. Check export.py",
        ),
        Shape::PastedMarker => (&["[Pasted Content 1425 chars]"], "[Pasted Content 1425 chars]"),
    }
}

fn build_cell(
    mode: ColorMode,
    shape: Shape,
    state: TurnState,
) -> (ConversationDocument, &'static str, usize, usize, Option<&'static str>) {
    let (rows, expected_person) = shape_prompt_rows(shape);
    match state {
        TurnState::Submitted => {
            let mut lines = mode.render_submitted(rows);
            let (want_agents, want_tools) = match shape {
                Shape::DirectTool => {
                    lines.extend(mode.tool_rows());
                    lines.push(String::new());
                    lines.extend(mode.empty_box());
                    (0, 1)
                }
                Shape::DirectBullet => {
                    lines.push(mode.bullet("Done."));
                    lines.push(String::new());
                    lines.extend(mode.empty_box());
                    (1, 0)
                }
                Shape::DirectDraftOneWithFooter => {
                    lines.push(String::new());
                    lines.extend(mode.render_draft(&["Unsent one-line draft."], true));
                    (0, 0)
                }
                Shape::DirectDraftMultiWithFooter => {
                    lines.push(String::new());
                    lines.extend(mode.render_draft(&["Draft para 1.", "", "Draft para 2."], true));
                    (0, 0)
                }
                Shape::DirectDraftMultiNoFooter => {
                    lines.push(String::new());
                    lines.extend(mode.render_draft(&["Draft para 1.", "", "Draft para 2."], false));
                    (0, 0)
                }
                _ => {
                    lines.push(String::new());
                    lines.push(mode.bullet("Done."));
                    lines.push(String::new());
                    lines.extend(mode.empty_box());
                    (1, 0)
                }
            };
            let doc = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, lines), None);
            (doc, expected_person, want_agents, want_tools, None)
        }
        TurnState::Draft => {
            let (lines, prior) = match shape {
                Shape::StartsNumP1 => {
                    let mut d = mode.render_submitted(&["Earlier turn."]);
                    d.push(String::new());
                    d.push(mode.bullet("Done."));
                    d.push(String::new());
                    d.extend(mode.render_draft(rows, true));
                    (d, Some("Earlier turn."))
                }
                Shape::DirectTool => (
                    mode.render_draft(&["Check this:", "", "Read 2 files (ctrl+o to expand)"], true),
                    None,
                ),
                Shape::DirectBullet => (
                    mode.render_draft(&["Check this:", "", "• Not an agent bullet"], true),
                    None,
                ),
                Shape::DirectDraftOneWithFooter => (mode.render_draft(&["Unsent one-line draft."], false), None),
                Shape::DirectDraftMultiWithFooter => {
                    (mode.render_draft(&["Draft para 1.", "", "Draft para 2."], true), None)
                }
                Shape::DirectDraftMultiNoFooter => {
                    (mode.render_draft(&["Draft para 1.", "", "Draft para 2."], false), None)
                }
                _ => (mode.render_draft(rows, true), None),
            };
            let doc = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, lines), None);
            (doc, expected_person, 0, 0, prior)
        }
    }
}

fn assert_cell_passes(mode: ColorMode, shape: Shape, state: TurnState) {
    let (doc, expected_person, want_agents, want_tools, prior) = build_cell(mode, shape, state);
    let (persons, agents, tools) = summarize(&doc);
    match state {
        TurnState::Submitted => {
            assert!(
                doc.has_conversation_form,
                "{} {shape:?} submitted: expected conversation form",
                mode.name()
            );
            assert_eq!(
                persons,
                vec![expected_person],
                "{} {shape:?} submitted: person turn text mismatch",
                mode.name()
            );
            assert_eq!(
                agents.len(),
                want_agents,
                "{} {shape:?} submitted: unexpected agent blocks {agents:?}",
                mode.name()
            );
            assert_eq!(
                tools,
                want_tools,
                "{} {shape:?} submitted: tool count mismatch",
                mode.name()
            );
            assert!(
                doc.permission_prompt.is_none(),
                "{} {shape:?} submitted: unexpected permission prompt {:?}",
                mode.name(),
                doc.permission_prompt
            );
        }
        TurnState::Draft => {
            if let Some(prior_text) = prior {
                assert!(
                    doc.has_conversation_form,
                    "{} {shape:?} draft after history",
                    mode.name()
                );
                assert_eq!(
                    persons,
                    vec![prior_text],
                    "{} {shape:?} draft leaked person",
                    mode.name()
                );
                assert_eq!(agents, vec!["Done."], "{} {shape:?} draft leaked agent", mode.name());
                assert_eq!(tools, 0, "{} {shape:?} draft leaked tool", mode.name());
            } else {
                assert!(
                    !doc.has_conversation_form && doc.blocks.is_empty(),
                    "{} {shape:?} draft must emit zero blocks, got {:?}",
                    mode.name(),
                    doc.blocks
                );
            }
            assert!(
                doc.permission_prompt.is_none(),
                "{} {shape:?} draft must not trigger permission prompt: {:?}",
                mode.name(),
                doc.permission_prompt
            );
            assert!(
                doc.status.is_none(),
                "{} {shape:?} draft must not set status: {:?}",
                mode.name(),
                doc.status
            );
        }
    }
}

const fn is_stated_limit(mode: ColorMode, shape: Shape, state: TurnState) -> bool {
    matches!(
        (mode, shape, state),
        (
            ColorMode::Plain,
            Shape::StartsNumP1 | Shape::DirectDraftMultiNoFooter,
            TurnState::Submitted
        )
    )
}

// --- 44 dedicated tests, one per cell fixed against the previous PR head ---

// Dark truecolor (2 fixed cells)
#[test]
fn fixed_cell_dark_truecolor_starts_num_p1_submitted() {
    assert_cell_passes(ColorMode::DarkTruecolor, Shape::StartsNumP1, TurnState::Submitted);
}
#[test]
fn fixed_cell_dark_truecolor_starts_num_p1_draft() {
    assert_cell_passes(ColorMode::DarkTruecolor, Shape::StartsNumP1, TurnState::Draft);
}

// Light truecolor (2 fixed cells)
#[test]
fn fixed_cell_light_truecolor_starts_num_p1_submitted() {
    assert_cell_passes(ColorMode::LightTruecolor, Shape::StartsNumP1, TurnState::Submitted);
}
#[test]
fn fixed_cell_light_truecolor_starts_num_p1_draft() {
    assert_cell_passes(ColorMode::LightTruecolor, Shape::StartsNumP1, TurnState::Draft);
}

// 256-color (2 fixed cells)
#[test]
fn fixed_cell_256_color_starts_num_p1_submitted() {
    assert_cell_passes(ColorMode::Color256, Shape::StartsNumP1, TurnState::Submitted);
}
#[test]
fn fixed_cell_256_color_starts_num_p1_draft() {
    assert_cell_passes(ColorMode::Color256, Shape::StartsNumP1, TurnState::Draft);
}

// 16-color (14 fixed cells)
#[test]
fn fixed_cell_16_color_two_para_submitted() {
    assert_cell_passes(ColorMode::Color16, Shape::TwoPara, TurnState::Submitted);
}
#[test]
fn fixed_cell_16_color_three_para_wrapped_submitted() {
    assert_cell_passes(ColorMode::Color16, Shape::ThreeParaWrapped, TurnState::Submitted);
}
#[test]
fn fixed_cell_16_color_indent_two_submitted() {
    assert_cell_passes(ColorMode::Color16, Shape::IndentTwo, TurnState::Submitted);
}
#[test]
fn fixed_cell_16_color_starts_dash_submitted() {
    assert_cell_passes(ColorMode::Color16, Shape::StartsDash, TurnState::Submitted);
}
#[test]
fn fixed_cell_16_color_starts_pipe_submitted() {
    assert_cell_passes(ColorMode::Color16, Shape::StartsPipe, TurnState::Submitted);
}
#[test]
fn fixed_cell_16_color_starts_gt_submitted() {
    assert_cell_passes(ColorMode::Color16, Shape::StartsGt, TurnState::Submitted);
}
#[test]
fn fixed_cell_16_color_starts_num_p2_submitted() {
    assert_cell_passes(ColorMode::Color16, Shape::StartsNumP2, TurnState::Submitted);
}
#[test]
fn fixed_cell_16_color_starts_num_p1_submitted() {
    assert_cell_passes(ColorMode::Color16, Shape::StartsNumP1, TurnState::Submitted);
}
#[test]
fn fixed_cell_16_color_starts_num_p1_draft() {
    assert_cell_passes(ColorMode::Color16, Shape::StartsNumP1, TurnState::Draft);
}
#[test]
fn fixed_cell_16_color_direct_tool_submitted() {
    assert_cell_passes(ColorMode::Color16, Shape::DirectTool, TurnState::Submitted);
}
#[test]
fn fixed_cell_16_color_direct_bullet_submitted() {
    assert_cell_passes(ColorMode::Color16, Shape::DirectBullet, TurnState::Submitted);
}
#[test]
fn fixed_cell_16_color_direct_draft_one_with_footer_submitted() {
    assert_cell_passes(
        ColorMode::Color16,
        Shape::DirectDraftOneWithFooter,
        TurnState::Submitted,
    );
}
#[test]
fn fixed_cell_16_color_direct_draft_multi_with_footer_submitted() {
    assert_cell_passes(
        ColorMode::Color16,
        Shape::DirectDraftMultiWithFooter,
        TurnState::Submitted,
    );
}
#[test]
fn fixed_cell_16_color_direct_draft_multi_no_footer_hard_cell_submitted() {
    assert_cell_passes(
        ColorMode::Color16,
        Shape::DirectDraftMultiNoFooter,
        TurnState::Submitted,
    );
}

// Plain text without styles (24 fixed cells)
#[test]
fn fixed_cell_plain_two_para_submitted() {
    assert_cell_passes(ColorMode::Plain, Shape::TwoPara, TurnState::Submitted);
}
#[test]
fn fixed_cell_plain_two_para_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::TwoPara, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_three_para_wrapped_submitted() {
    assert_cell_passes(ColorMode::Plain, Shape::ThreeParaWrapped, TurnState::Submitted);
}
#[test]
fn fixed_cell_plain_three_para_wrapped_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::ThreeParaWrapped, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_indent_two_submitted() {
    assert_cell_passes(ColorMode::Plain, Shape::IndentTwo, TurnState::Submitted);
}
#[test]
fn fixed_cell_plain_indent_two_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::IndentTwo, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_starts_dash_submitted() {
    assert_cell_passes(ColorMode::Plain, Shape::StartsDash, TurnState::Submitted);
}
#[test]
fn fixed_cell_plain_starts_dash_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::StartsDash, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_starts_pipe_submitted() {
    assert_cell_passes(ColorMode::Plain, Shape::StartsPipe, TurnState::Submitted);
}
#[test]
fn fixed_cell_plain_starts_pipe_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::StartsPipe, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_starts_gt_submitted() {
    assert_cell_passes(ColorMode::Plain, Shape::StartsGt, TurnState::Submitted);
}
#[test]
fn fixed_cell_plain_starts_gt_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::StartsGt, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_starts_num_p2_submitted() {
    assert_cell_passes(ColorMode::Plain, Shape::StartsNumP2, TurnState::Submitted);
}
#[test]
fn fixed_cell_plain_starts_num_p2_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::StartsNumP2, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_starts_num_p1_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::StartsNumP1, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_direct_tool_submitted() {
    assert_cell_passes(ColorMode::Plain, Shape::DirectTool, TurnState::Submitted);
}
#[test]
fn fixed_cell_plain_direct_tool_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::DirectTool, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_direct_bullet_submitted() {
    assert_cell_passes(ColorMode::Plain, Shape::DirectBullet, TurnState::Submitted);
}
#[test]
fn fixed_cell_plain_direct_bullet_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::DirectBullet, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_direct_draft_one_with_footer_submitted() {
    assert_cell_passes(ColorMode::Plain, Shape::DirectDraftOneWithFooter, TurnState::Submitted);
}
#[test]
fn fixed_cell_plain_bare_draft_one_no_footer_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::DirectDraftOneWithFooter, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_direct_draft_multi_with_footer_submitted() {
    assert_cell_passes(
        ColorMode::Plain,
        Shape::DirectDraftMultiWithFooter,
        TurnState::Submitted,
    );
}
#[test]
fn fixed_cell_plain_draft_multi_with_footer_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::DirectDraftMultiWithFooter, TurnState::Draft);
}
#[test]
fn fixed_cell_plain_bare_draft_multi_no_footer_draft() {
    assert_cell_passes(ColorMode::Plain, Shape::DirectDraftMultiNoFooter, TurnState::Draft);
}

#[test]
fn matrix_all_158_non_limit_cells_pass() {
    let mut checked = 0usize;
    for &mode in ColorMode::ALL {
        for &shape in Shape::ALL {
            for state in [TurnState::Submitted, TurnState::Draft] {
                if is_stated_limit(mode, shape, state) {
                    continue;
                }
                assert_cell_passes(mode, shape, state);
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 158);
}

#[test]
fn matrix_plain_text_stated_limits_fail_closed_with_zero_false_turns() {
    // Limit 1: unstyled plain text without footer, borders, or subsequent reply
    // has no structure separating a submitted multi-paragraph prompt from a live
    // multi-paragraph draft; fail closed to zero turns rather than emitting a false turn.
    let (hard_doc, _, _, _, _) = build_cell(ColorMode::Plain, Shape::DirectDraftMultiNoFooter, TurnState::Submitted);
    assert!(!hard_doc.has_conversation_form);
    assert!(hard_doc.blocks.is_empty());
    assert!(hard_doc.permission_prompt.is_none());

    // Limit 2: unstyled plain text starting on line 1 with `› 1. ...` followed
    // directly by `  2. ...` is syntactically identical to an embedded plain-text
    // numbered cursor menu (`› 1. Yes` / `  2. No`).
    let (num_doc, _, _, _, _) = build_cell(ColorMode::Plain, Shape::StartsNumP1, TurnState::Submitted);
    let (persons, agents, _) = summarize(&num_doc);
    assert!(persons.is_empty());
    assert_eq!(agents, vec!["Done."]);
}

#[test]
fn codex_unbanded_turn_ends_on_chrome_and_live_composer_not_blank_row() {
    // Unbanded 16-color submitted prompt followed by a Worked timing chrome row
    // and then another indented line: the chrome row must close the person turn.
    let with_chrome = TerminalLines::from_raw_lines(
        0,
        [
            "\x1b[0;1;2m› \x1b[0mFirst paragraph.",
            "",
            "  Second paragraph.",
            "",
            "\x1b[0;2m  Worked for 2s • 01:05\x1b[0m",
            "",
            "\x1b[0;2m• \x1b[0mSummary line.",
        ],
    );
    let doc = build(AgentKind::Codex, &with_chrome, None);
    let (persons, agents, _) = summarize(&doc);
    assert_eq!(persons, vec!["First paragraph.\n\nSecond paragraph."]);
    assert_eq!(agents, vec!["Summary line."]);

    // Real Codex `esc again to edit previous message` footer below an empty box
    // must be stripped as chrome without leaking the box or footer.
    let esc_edit = TerminalLines::from_raw_lines(
        0,
        [
            "\x1b[0;1;2m› \x1b[0mFirst paragraph.",
            "",
            "  Second paragraph.",
            "",
            "\x1b[0;2m• \x1b[0mOK",
            "",
            "\x1b[0;1m›\x1b[0m \x1b[0;2mAsk Codex to do anything\x1b[0m",
            "  \x1b[0;38;5;6mgpt-5.4-nano default\x1b[0m · \x1b[0;38;5;2m/home/demo/tide-pool\x1b[0m",
            "  \x1b[0;1mesc\x1b[0m again to edit previous message",
        ],
    );
    let doc2 = build(AgentKind::Codex, &esc_edit, None);
    let (p2, a2, _) = summarize(&doc2);
    assert_eq!(p2, vec!["First paragraph.\n\nSecond paragraph."]);
    assert_eq!(a2, vec!["OK"]);
}
