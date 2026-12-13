//! The space order of the Conversation surface in a short panel.
//!
//! One pure function decides who gives up height when the panel body cannot
//! hold everything. The card choices and the action row are never given up.
//! The other parts give up height in a fixed order:
//!
//! 1. the message list, down to no height;
//! 2. the attachment tray, which becomes one line, and then a count in the
//!    action row when the draft is at one line and the line does not fit;
//! 3. the draft, down to one line (it scrolls inside);
//! 4. the card body, down to one line (it scrolls inside);
//! 5. the card choices, which then scroll as one list.
//!
//! If an open card and the composer do not fit together in their smallest
//! sizes, the card has the body alone and the composer is not shown. The
//! card body then becomes one line. If that is still too high, the choices
//! list keeps one choice while the card body gives up its last line, and only
//! then the choices list becomes smaller than one choice.

/// A part that can become smaller: the height that it asks for and the
/// smallest height that the space order gives it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Flex {
    /// Height that shows the full part.
    pub want: f32,
    /// Smallest height in the space order (one line).
    pub least: f32,
}

impl Flex {
    /// A part with `want` as its full height and `least` as its smallest
    /// height. Values that are not finite or below zero count as zero, and
    /// `least` is never larger than `want`.
    #[must_use]
    pub fn new(want: f32, least: f32) -> Self {
        let want = non_negative(want);
        Self {
            want,
            least: non_negative(least).min(want),
        }
    }

    /// Give up at most `deficit` points down to `floor`. Returns the new
    /// height and the deficit that remains.
    fn shrink(height: f32, floor: f32, deficit: f32) -> (f32, f32) {
        let given = (height - floor).max(0.0).min(deficit);
        (height - given, deficit - given)
    }
}

/// How the attachment tray is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayMode {
    /// No attachment is staged.
    Empty,
    /// All tiles are visible.
    Open,
    /// One line with the number of attachments.
    Line,
    /// No height in the composer: the action row shows the number of
    /// attachments.
    Count,
    /// The person opened the tray from the line, and the body holds the
    /// line, one row of tiles and one draft line. The tiles scroll inside
    /// the height that the plan gives.
    Pinned,
}

/// Heights that the parts of the Conversation surface ask for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpaceDemand {
    /// Height of the panel body.
    pub body_height: f32,
    /// Height of everything that never becomes smaller: margins, the action
    /// row, the card title and the card frame.
    pub fixed: f32,
    /// Height of the open tray, zero without attachments.
    pub tray_open: f32,
    /// Height of the tray as one line.
    pub tray_line: f32,
    /// Height of the tray line and one row of tiles: the smallest tray that
    /// opens in place.
    pub tray_row: f32,
    /// The person opened the tray from its line or from the count.
    pub tray_pinned: bool,
    /// The draft field.
    pub draft: Flex,
    /// The card body: description and command preview.
    pub card_body: Flex,
    /// The card choices: all choices together, and one choice as the smallest
    /// list.
    pub choices: Flex,
    /// Height of the fixed parts when the open card has the body alone: the
    /// margins, the card frame and the card title. `None` without a card.
    pub card_alone: Option<f32>,
}

/// Heights that the space order gives to each part.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpacePlan {
    /// Height that remains for the message list.
    pub transcript: f32,
    /// How the tray is shown.
    pub tray_mode: TrayMode,
    /// Height of the tray in that mode.
    pub tray: f32,
    /// Height of the draft field.
    pub draft: f32,
    /// Height of the card body.
    pub card_body: f32,
    /// Height of the choices list.
    pub choices: f32,
    /// The choices list is smaller than its content and scrolls.
    pub choices_scroll: bool,
    /// The open card has the body alone: the composer is not shown.
    pub card_owns_body: bool,
}

fn non_negative(value: f32) -> f32 {
    if value.is_finite() { value.max(0.0) } else { 0.0 }
}

/// Apply the space order to `demand`.
#[must_use]
pub fn plan_space(demand: SpaceDemand) -> SpacePlan {
    let body = non_negative(demand.body_height);
    let fixed = non_negative(demand.fixed);
    let tray_open = non_negative(demand.tray_open);
    let tray_line = non_negative(demand.tray_line).min(tray_open);
    let tray_row = non_negative(demand.tray_row).clamp(tray_line, tray_open);
    let draft = Flex::new(demand.draft.want, demand.draft.least);
    let card_body = Flex::new(demand.card_body.want, demand.card_body.least);
    let choices = Flex::new(demand.choices.want, demand.choices.least);
    // An opened tray stays in place only while its smallest form fits
    // together with the smallest forms of the other parts.
    let pinned = demand.tray_pinned
        && tray_open > 0.0
        && fixed + tray_row + draft.least + card_body.least + choices.least <= body;

    let mut plan = SpacePlan {
        transcript: 0.0,
        tray_mode: if tray_open <= 0.0 {
            TrayMode::Empty
        } else if pinned {
            TrayMode::Pinned
        } else {
            TrayMode::Open
        },
        tray: tray_open,
        draft: draft.want,
        card_body: card_body.want,
        choices: choices.want,
        choices_scroll: false,
        card_owns_body: false,
    };
    if let Some(alone) = demand.card_alone
        && fixed + draft.least + card_body.least + choices.least > body
    {
        return plan_card_alone(body, non_negative(alone), card_body, choices);
    }
    let wanted = fixed + plan.tray + plan.draft + plan.card_body + plan.choices;
    if wanted <= body {
        plan.transcript = body - wanted;
        if plan.tray_mode == TrayMode::Pinned {
            plan.tray_mode = TrayMode::Open;
        }
        return plan;
    }
    let mut deficit = wanted - body;

    if plan.tray_mode == TrayMode::Open {
        plan.tray_mode = TrayMode::Line;
        plan.tray = tray_line;
        deficit -= tray_open - tray_line;
    }
    if deficit > 0.0 {
        (plan.draft, deficit) = Flex::shrink(plan.draft, draft.least, deficit);
    }
    if deficit > 0.0 && plan.tray_mode == TrayMode::Pinned {
        (plan.tray, deficit) = Flex::shrink(plan.tray, tray_row, deficit);
    }
    if deficit > 0.0 && plan.tray_mode == TrayMode::Line {
        // The count in the action row uses no height.
        plan.tray_mode = TrayMode::Count;
        plan.tray = 0.0;
        deficit -= tray_line;
    }
    if deficit > 0.0 {
        (plan.card_body, plan.choices, deficit) = shrink_card(card_body, choices, deficit);
    }
    plan.transcript = (-deficit).max(0.0);
    plan.choices_scroll = plan.choices < choices.want;
    plan
}

/// The card parts after they give up `deficit`: the card body down to one
/// line, the choices down to one choice, the last line of the card body, and
/// then the choices below one choice. Returns the two heights and the deficit
/// that remains.
fn shrink_card(card_body: Flex, choices: Flex, deficit: f32) -> (f32, f32, f32) {
    let (body, deficit) = Flex::shrink(card_body.want, card_body.least, deficit.max(0.0));
    let (list, deficit) = Flex::shrink(choices.want, choices.least, deficit);
    let (body, deficit) = Flex::shrink(body, 0.0, deficit);
    let (list, deficit) = Flex::shrink(list, 0.0, deficit);
    (body, list, deficit)
}

/// The plan of a card that has the body alone. The composer has no height:
/// no tray, no draft field and no action row.
pub(super) fn plan_card_alone(body: f32, fixed: f32, card_body: Flex, choices: Flex) -> SpacePlan {
    let wanted = fixed + card_body.want + choices.want;
    let (body_height, list, _) = shrink_card(card_body, choices, wanted - body);
    SpacePlan {
        transcript: (body - wanted).max(0.0),
        tray_mode: TrayMode::Empty,
        tray: 0.0,
        draft: 0.0,
        card_body: body_height,
        choices: list,
        choices_scroll: list < choices.want,
        card_owns_body: true,
    }
}
