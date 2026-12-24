//! The text that the person selects in a transcript.
//!
//! A selection is two places in the document, not two labels on the screen, so it
//! stays when a scroll, new text or a resize takes its ends out of view. The view
//! registers the labels that it paints only while the primary button is down or
//! while it has a selection.

use std::ops::Range;
use std::sync::Arc;

use egui::emath::TSTransform;
use egui::text::CCursor;
use egui::text_selection::accesskit_text::update_accesskit_for_text_widget;
use egui::text_selection::visuals::paint_text_selection;
use egui::text_selection::{
    CCursorRange,
    text_cursor_state::{ccursor_next_word, ccursor_previous_word, find_line_start, slice_char_range},
};
use egui::{
    Context, CursorIcon, Event, Galley, Id, ImeEvent, InputOptions, InputState, Key, Label, OutputCommand, Pos2, Rect,
    Response, Role, Stroke, Ui, ViewportIdMap, WidgetInfo, WidgetText,
};
use horizon_conversation::BlockId;
use horizon_core::TextPoint;

/// Whether the copy shortcut belongs to selected text of a transcript in this window.
pub fn has_selected_text(ctx: &Context) -> bool {
    with_window(ctx, |window| window.owns_copy)
}

/// The transcript `view` goes to its next document. `next` takes the range and its settled text. It
/// gives the blocks at both ends in that document, or `None` when the selected text is gone.
pub(super) fn change_document(
    ui: &Ui,
    view: Id,
    next: impl FnOnce(Range<TextPoint>, Option<&str>) -> Option<[BlockId; 2]>,
) {
    with_window(ui.ctx(), |window| {
        window.chosen = window.chosen.take().and_then(|mut chosen| {
            if chosen.view == view {
                let ends = next(chosen.range(), chosen.text.as_deref())?;
                chosen.move_to(ends);
            }
            Some(chosen)
        });
    });
}

/// Frame time in which a drag past an edge scrolls one step. A step is the number of lines to the
/// pointer, at most [`EDGE_SCROLL_MAX_LINES`]. The Terminal view has the same speed.
const EDGE_SCROLL_SECONDS: f32 = 0.016;
const EDGE_SCROLL_MAX_LINES: f32 = 5.0;
/// A slow frame does not scroll further than this frame time.
const EDGE_SCROLL_MAX_FRAME_SECONDS: f32 = 0.1;

/// Distance that a drag past the edge of `view` scrolls in this frame. Positive goes to the end.
pub(super) fn edge_scroll_step(ui: &Ui, view: Id, line_height: f32) -> Option<f32> {
    let past_edge = with_window(ui.ctx(), |window| {
        let chosen = window.chosen.as_ref().filter(|chosen| chosen.view == view)?;
        (chosen.held && chosen.past_edge.abs() > 0.0).then_some(chosen.past_edge)
    })?;
    let (is_down, frame_time) = ui.input(|input| (input.pointer.primary_down(), input.stable_dt));
    if !is_down || line_height <= 0.0 {
        return None;
    }
    let lines = (past_edge.abs() / line_height).ceil().min(EDGE_SCROLL_MAX_LINES);
    let steps = frame_time.min(EDGE_SCROLL_MAX_FRAME_SECONDS) / EDGE_SCROLL_SECONDS;
    Some(past_edge.signum() * lines * line_height * steps)
}

/// Start the pass of the transcript `view`.
pub(super) fn begin_view(ui: &Ui, view: Id) {
    let button_active = ui.input(|input| input.pointer.primary_down() || input.pointer.primary_pressed());
    with_window(ui.ctx(), |window| {
        let has_selection = window.chosen.as_ref().is_some_and(|chosen| chosen.view == view);
        window.pass = (button_active || has_selection).then(|| ViewPass {
            view,
            block: None,
            last: None,
            continues: false,
            labels: Vec::new(),
        });
    });
}

/// The next labels belong to `block`, in the order of [`horizon_core::block_text_runs`].
pub(super) fn begin_block(ui: &Ui, block: BlockId) {
    with_window(ui.ctx(), |window| {
        if let Some(pass) = &mut window.pass {
            (pass.block, pass.last, pass.continues) = (Some(block), None, false);
        }
    });
}

/// The next labels are not text of the transcript.
pub(super) fn finish_block(ui: &Ui) {
    with_window(ui.ctx(), |window| {
        if let Some(pass) = &mut window.pass {
            pass.block = None;
        }
    });
}

/// The next label continues the text run of the last one after a line break.
pub(super) fn continue_run(ui: &Ui) {
    with_window(ui.ctx(), |window| {
        if let Some(pass) = &mut window.pass {
            pass.continues = true;
        }
    });
}

/// End the pass that [`begin_view`] started. `text_of` gives the text of a range of the document.
pub(super) fn finish_view(ui: &Ui, text_of: impl Fn(Range<TextPoint>) -> String) {
    let clip = ui.clip_rect();
    let pointer = pointer_in_layer(ui).filter(|_| clip.is_positive());
    let past_edge = pointer.map_or(0.0, |pos| pos.y - pos.y.clamp(clip.top(), clip.bottom()));
    let pointer = pointer.map(|pos| clip.clamp(pos));
    let (down, dragged, copies) = ui.input(|input| {
        (
            input.pointer.primary_down(),
            input.pointer.is_decidedly_dragging(),
            input
                .events
                .iter()
                .any(|event| matches!(event, Event::Copy | Event::Cut)),
        )
    });
    let mut settled = None;
    with_window(ui.ctx(), |window| {
        let Some(pass) = window.pass.take() else { return };
        #[cfg(test)]
        {
            let labels = pass.labels.iter();
            window.painted = labels
                .map(|label| (label.start, label.galley.text().to_owned()))
                .collect();
        }
        let Some(chosen) = window.chosen.as_mut().filter(|chosen| chosen.view == pass.view) else {
            return;
        };
        window.owner_painted = true;
        if chosen.held {
            if dragged {
                // The press after a drag is a first press.
                window.presses = Presses::default();
            }
            if dragged
                && let Some(head) = pointer.and_then(|pos| pass.unit_near(pos, chosen.unit))
                && head != chosen.head
            {
                chosen.head = head;
                // The labels of this pass still show the last range.
                ui.ctx().request_repaint();
            }
            let past_edge = if down && dragged { past_edge } else { 0.0 };
            let last = std::mem::replace(&mut chosen.past_edge, past_edge);
            if (past_edge - last).abs() > 0.0 {
                // The next frame takes the first step.
                ui.ctx().request_repaint();
            }
            chosen.held = down;
        }
        let range = chosen.range();
        if range.is_empty() {
            return;
        }
        if !chosen.held && chosen.text.is_none() {
            let text = text_of(range.clone());
            settled = Some(text.clone());
            chosen.text = Some(text);
        }
        if copies {
            window.copy = Some(chosen.text.clone().unwrap_or_else(|| text_of(range)));
        }
    });
    if let Some(text) = settled.filter(|text| !text.is_empty()) {
        ui.ctx().send_cmd(OutputCommand::TextSelectionSettled(text));
    }
}

/// The press of this pass scrolls the transcript, so it does not end the selection.
pub(super) fn keep_for_this_press(ui: &Ui) {
    with_window(ui.ctx(), |window| window.press_taken = true);
}

/// Paint `galley` as a label whose text the person can select.
pub(super) fn paint_label(ui: &mut Ui, galley: &Arc<Galley>) -> Response {
    let label = Label::new(WidgetText::Galley(Arc::clone(galley))).selectable(true);
    let (pos, mut galley, mut response) = label.layout_in_ui(ui);
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), galley.text()));
    let visible = ui.is_rect_visible(response.rect);
    let highlight = with_window(ui.ctx(), |window| window.register(ui, &response, pos, &galley, visible));
    if !visible {
        return response;
    }
    if galley.elided {
        response = response.on_hover_text(galley.text());
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Text);
    }

    let to_screen = ui.ctx().layer_transform_to_global(ui.layer_id()).unwrap_or_default();
    let from_galley = to_screen * TSTransform::from_translation(pos.to_vec2());
    update_accesskit_for_text_widget(ui.ctx(), response.id, highlight, from_galley, &galley);
    if let Some(range) = &highlight {
        paint_text_selection(&mut galley, ui.visuals(), range, None);
    }
    let color = ui.visuals().text_color();
    let underline = if response.has_focus() || response.highlighted() {
        Stroke::new(1.0, color)
    } else {
        Stroke::NONE
    };
    ui.painter()
        .add(egui::epaint::TextShape::new(pos, galley, color).with_underline(underline));
    response
}

fn with_window<R>(ctx: &Context, run: impl FnOnce(&mut Window) -> R) -> R {
    let viewport = ctx.viewport_id();
    let plugin = ctx.plugin_or_default::<TranscriptSelection>();
    let mut plugin = plugin.lock();
    run(plugin.windows.entry(viewport).or_default())
}

fn pointer_in_layer(ui: &Ui) -> Option<Pos2> {
    let pointer = ui.input(|input| input.pointer.interact_pos())?;
    Some(ui.ctx().layer_transform_from_global(ui.layer_id()).unwrap_or_default() * pointer)
}

/// A window has at most one transcript selection.
#[derive(Default)]
struct TranscriptSelection {
    windows: ViewportIdMap<Window>,
}

#[derive(Default)]
struct Window {
    chosen: Option<Chosen>,
    presses: Presses,
    /// The transcript that paints now.
    pass: Option<ViewPass>,
    owns_copy: bool,
    // The rest is about this pass only.
    press_taken: bool,
    owner_painted: bool,
    on_screen: bool,
    copy: Option<String>,
    /// Place and text of each label of the last pass.
    #[cfg(test)]
    painted: Vec<(TextPoint, String)>,
}

struct Chosen {
    view: Id,
    /// The unit under the press. The range always contains it.
    anchor: Range<TextPoint>,
    /// The unit under the pointer.
    head: Range<TextPoint>,
    unit: Unit,
    /// The pointer still moves the head.
    held: bool,
    /// Distance of the pointer above (negative) or below the text area.
    past_edge: f32,
    /// The person typed or sent text after the selection, so it ends when it goes out of view.
    outdated: bool,
    /// What the person selected, from the document of that moment.
    text: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Unit {
    #[default]
    Character,
    Word,
    Line,
}

/// Presses in the same place that follow each other quickly.
#[derive(Default)]
struct Presses {
    time: f64,
    pos: Pos2,
    unit: Unit,
}

struct ViewPass {
    view: Id,
    block: Option<BlockId>,
    /// End of the last label of this block.
    last: Option<TextPoint>,
    continues: bool,
    /// The labels in view.
    labels: Vec<PaintedLabel>,
}

struct PaintedLabel {
    start: TextPoint,
    galley: Arc<Galley>,
    pos: Pos2,
    /// The part in view.
    rect: Rect,
}

impl egui::Plugin for TranscriptSelection {
    fn debug_name(&self) -> &'static str {
        "TranscriptSelection"
    }

    /// The composer consumes the keys that it handles, so read them before it does.
    fn on_begin_pass(&mut self, ui: &mut Ui) {
        let Some(window) = self.windows.get_mut(&ui.ctx().viewport_id()) else {
            return;
        };
        let (escape, other_work) = ui.input(|input| {
            (
                input.key_pressed(Key::Escape),
                input.events.iter().any(starts_other_work),
            )
        });
        window.chosen = window.chosen.take().filter(|_| !escape);
        if let Some(chosen) = &mut window.chosen {
            chosen.outdated |= other_work;
        }
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        let Some(window) = self.windows.get_mut(&ctx.viewport_id()) else {
            return;
        };
        window.pass = None;
        let taken = std::mem::take(&mut window.press_taken);
        let on_screen = std::mem::take(&mut window.on_screen);
        let owner_painted = std::mem::take(&mut window.owner_painted);
        let pressed_elsewhere = !taken && ctx.input(|input| input.pointer.primary_pressed());
        window.chosen = window
            .chosen
            .take()
            .filter(|chosen| !pressed_elsewhere && (on_screen || !chosen.outdated));
        if window.chosen.as_ref().is_some_and(|chosen| chosen.held) {
            ctx.set_cursor_icon(CursorIcon::Text);
        }
        window.owns_copy = owner_painted && window.chosen.as_ref().is_some_and(|chosen| !chosen.range().is_empty());
        if let Some(text) = window.copy.take().filter(|text| !text.is_empty())
            // The text field with the focus copies its own selection first.
            && !ctx.output(|output| output.commands.iter().any(|command| matches!(command, OutputCommand::CopyText(_))))
        {
            ctx.copy_text(text);
        }
    }
}

/// The person goes on without the selected text. Keys that scroll do not count.
fn starts_other_work(event: &Event) -> bool {
    matches!(
        event,
        Event::Text(_)
            | Event::Paste(_)
            | Event::Ime(ImeEvent::Commit(_))
            | Event::Key {
                key: Key::Enter,
                pressed: true,
                ..
            }
    )
}

impl Window {
    /// Give the label its place in the document, take a press on it, and return its selected part.
    fn register(
        &mut self,
        ui: &Ui,
        response: &Response,
        pos: Pos2,
        galley: &Arc<Galley>,
        visible: bool,
    ) -> Option<CCursorRange> {
        let start = self.pass.as_mut()?.place(galley)?;
        if !visible {
            return None;
        }
        let label = PaintedLabel {
            start,
            galley: Arc::clone(galley),
            pos,
            rect: response.rect.intersect(ui.clip_rect()),
        };
        if (response.is_pointer_button_down_on() || response.clicked())
            && let Some(pointer) = pointer_in_layer(ui)
        {
            let options = ui.ctx().options(|options| options.input_options);
            ui.input(|input| self.press(input, &options, response.sense.senses_drag(), &label, pointer));
        }
        let pass = self.pass.as_mut()?;
        let chosen = self.chosen.as_ref().filter(|chosen| chosen.view == pass.view);
        let selected = chosen.and_then(|chosen| label.selected_part(&chosen.range()));
        pass.labels.push(label);
        self.on_screen |= selected.is_some();
        selected
    }

    fn press(
        &mut self,
        input: &InputState,
        options: &InputOptions,
        draggable: bool,
        label: &PaintedLabel,
        pointer: Pos2,
    ) {
        let Some(view) = self.pass.as_ref().map(|pass| pass.view) else {
            return;
        };
        if !input.pointer.primary_pressed() {
            return;
        }
        self.press_taken = true;
        let unit = self.presses.next(input.time, options, pointer);
        let head = label.unit_at(pointer, unit);
        let extended = self
            .chosen
            .take()
            .filter(|chosen| input.modifiers.shift && chosen.view == view);
        self.chosen = Some(Chosen {
            view,
            anchor: extended.map_or_else(|| head.clone(), |chosen| chosen.anchor),
            head,
            unit,
            // A drag on a touch screen scrolls.
            held: draggable,
            past_edge: 0.0,
            outdated: false,
            text: None,
        });
    }
}

impl Presses {
    fn next(&mut self, time: f64, options: &InputOptions, pos: Pos2) -> Unit {
        let elapsed = time - self.time;
        let same_place = self.pos.distance(pos) < options.max_click_dist;
        // A second pass of the same frame sees the same press again.
        if !(same_place && elapsed == 0.0) {
            self.unit = match self.unit {
                Unit::Character if same_place && elapsed < options.max_double_click_delay => Unit::Word,
                Unit::Word if same_place && elapsed < options.max_double_click_delay => Unit::Line,
                _ => Unit::Character,
            };
        }
        (self.time, self.pos) = (time, pos);
        self.unit
    }
}

impl Chosen {
    fn range(&self) -> Range<TextPoint> {
        self.anchor.start.min(self.head.start)..self.anchor.end.max(self.head.end)
    }

    /// Give the messages at both ends their ids in the next document.
    fn move_to(&mut self, [start, end]: [BlockId; 2]) {
        let first = self.range().start.block;
        for unit in [&mut self.anchor, &mut self.head] {
            let block = if unit.start.block == first { start } else { end };
            (unit.start.block, unit.end.block) = (block, block);
        }
    }
}

impl ViewPass {
    /// Place of the first character of the next label.
    fn place(&mut self, galley: &Galley) -> Option<TextPoint> {
        let block = self.block?;
        let start = match self.last {
            Some(last) if std::mem::take(&mut self.continues) => TextPoint {
                offset: last.offset + 1,
                ..last
            },
            last => TextPoint {
                block,
                run: last.map_or(0, |last| last.run + 1),
                offset: 0,
            },
        };
        self.last = Some(TextPoint {
            offset: start.offset + galley.end().index.0,
            ..start
        });
        Some(start)
    }

    /// The unit in the label nearest to `pointer`. A label on the same line comes first.
    fn unit_near(&self, pointer: Pos2, unit: Unit) -> Option<Range<TextPoint>> {
        let away = |label: &PaintedLabel| {
            let nearest = label.rect.clamp(pointer);
            ((nearest.y - pointer.y).abs(), (nearest.x - pointer.x).abs())
        };
        let nearest = self.labels.iter().min_by(|a, b| {
            let ((ay, ax), (by, bx)) = (away(a), away(b));
            ay.total_cmp(&by).then(ax.total_cmp(&bx))
        })?;
        Some(nearest.unit_at(pointer, unit))
    }
}

impl PaintedLabel {
    fn unit_at(&self, pointer: Pos2, unit: Unit) -> Range<TextPoint> {
        let at = self.galley.cursor_from_pos(pointer - self.pos);
        let chars = unit_chars(self.galley.text(), at, unit);
        let point = |chars| TextPoint {
            offset: self.start.offset + chars,
            ..self.start
        };
        point(chars.start)..point(chars.end)
    }

    /// The characters of this label in `range`.
    fn selected_part(&self, range: &Range<TextPoint>) -> Option<CCursorRange> {
        let len = self.galley.end().index.0;
        let end = TextPoint {
            offset: self.start.offset + len,
            ..self.start
        };
        // Both ends are now in this label, so they have its block and run.
        let from = range.start.clamp(self.start, end).offset - self.start.offset;
        let to = range.end.clamp(self.start, end).offset - self.start.offset;
        (from < to).then(|| {
            CCursorRange::two(
                CCursor {
                    index: from.into(),
                    prefer_next_row: true,
                },
                CCursor {
                    index: to.into(),
                    prefer_next_row: false,
                },
            )
        })
    }
}

fn unit_chars(text: &str, at: CCursor, unit: Unit) -> Range<usize> {
    if unit == Unit::Character {
        return at.index.0..at.index.0;
    }
    let line_start = find_line_start(text, at).index;
    let rest = slice_char_range(text, line_start..text.chars().count().into());
    let line = rest.split('\n').next().unwrap_or_default();
    let in_line = CCursor::new(at.index - line_start);
    let (start, end) = match unit {
        Unit::Word => (
            ccursor_previous_word(line, in_line).index.0,
            ccursor_next_word(line, in_line).index.0,
        ),
        Unit::Character | Unit::Line => (0, line.chars().count()),
    };
    line_start.0 + start..line_start.0 + end
}

#[cfg(test)]
mod tests;
