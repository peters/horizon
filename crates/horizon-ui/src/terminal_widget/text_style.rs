use std::sync::{Arc, LazyLock};

use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Pos2, Rect, Shape, Stroke};

use crate::theme;

pub(crate) const TERMINAL_BOLD_FACE: &str = "jetbrains-mono-bold";
pub(crate) const TERMINAL_ITALIC_FACE: &str = "jetbrains-mono-italic";
pub(crate) const TERMINAL_BOLD_ITALIC_FACE: &str = "jetbrains-mono-bold-italic";

static TERMINAL_BOLD_FAMILY: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name(Arc::from(TERMINAL_BOLD_FACE)));
static TERMINAL_ITALIC_FAMILY: LazyLock<FontFamily> =
    LazyLock::new(|| FontFamily::Name(Arc::from(TERMINAL_ITALIC_FACE)));
static TERMINAL_BOLD_ITALIC_FAMILY: LazyLock<FontFamily> =
    LazyLock::new(|| FontFamily::Name(Arc::from(TERMINAL_BOLD_ITALIC_FACE)));

#[must_use]
pub(crate) fn bold_family() -> FontFamily {
    TERMINAL_BOLD_FAMILY.clone()
}

#[must_use]
pub(crate) fn italic_family() -> FontFamily {
    TERMINAL_ITALIC_FAMILY.clone()
}

#[must_use]
pub(crate) fn bold_italic_family() -> FontFamily {
    TERMINAL_BOLD_ITALIC_FAMILY.clone()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TerminalFace {
    Regular,
    Bold,
    Italic,
    BoldItalic,
}

impl TerminalFace {
    #[must_use]
    pub(super) const fn of(flags: Flags) -> Self {
        match (flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC)) {
            (false, false) => Self::Regular,
            (true, false) => Self::Bold,
            (false, true) => Self::Italic,
            (true, true) => Self::BoldItalic,
        }
    }
}

/// Register the bold, italic and bold-italic terminal faces as named families
/// that fall back through the `Monospace` chain in order.
pub(crate) fn register_terminal_faces(fonts: &mut FontDefinitions) {
    let monospace = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();

    let faces: [(&str, &'static [u8], FontFamily); 3] = [
        (
            TERMINAL_BOLD_FACE,
            include_bytes!("../../assets/fonts/JetBrainsMono-Bold.ttf"),
            bold_family(),
        ),
        (
            TERMINAL_ITALIC_FACE,
            include_bytes!("../../assets/fonts/JetBrainsMono-Italic.ttf"),
            italic_family(),
        ),
        (
            TERMINAL_BOLD_ITALIC_FACE,
            include_bytes!("../../assets/fonts/JetBrainsMono-BoldItalic.ttf"),
            bold_italic_family(),
        ),
    ];

    for (name, bytes, family) in faces {
        fonts
            .font_data
            .insert(name.to_owned(), FontData::from_static(bytes).into());
        let mut chain = Vec::with_capacity(1 + monospace.len());
        chain.push(name.to_owned());
        chain.extend(monospace.iter().cloned());
        fonts.families.insert(family, chain);
    }
}

/// Per-rebuild resolver for terminal font faces. Falls back to
/// `FontFamily::Monospace` when the active font definitions do not register
/// the three styled families, avoiding an egui panic on unknown named families.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TerminalFaces {
    styled: bool,
}

impl TerminalFaces {
    #[must_use]
    pub(super) fn from_definitions(definitions: &FontDefinitions) -> Self {
        let families = &definitions.families;
        let styled = families.contains_key(&*TERMINAL_BOLD_FAMILY)
            && families.contains_key(&*TERMINAL_ITALIC_FAMILY)
            && families.contains_key(&*TERMINAL_BOLD_ITALIC_FAMILY);
        Self { styled }
    }

    #[must_use]
    pub(super) fn font_id(self, face: TerminalFace, size: f32) -> FontId {
        if !self.styled {
            return FontId::monospace(size);
        }
        match face {
            TerminalFace::Regular => FontId::monospace(size),
            TerminalFace::Bold => FontId::new(size, bold_family()),
            TerminalFace::Italic => FontId::new(size, italic_family()),
            TerminalFace::BoldItalic => FontId::new(size, bold_italic_family()),
        }
    }
}

pub(super) fn has_cell_decoration(cell: &Cell) -> bool {
    cell.flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
}

pub(super) fn append_cell_decoration(
    shapes: &mut Vec<Shape>,
    cell_rect: Rect,
    cell: &Cell,
    colors: &Colors,
    color: Color32,
) {
    if cell.flags.intersects(Flags::ALL_UNDERLINES) {
        let underline_color = cell
            .underline_color()
            .map_or(color, |underline| theme::terminal_color_to_egui(underline, colors));
        append_underline(shapes, cell_rect, cell.flags, underline_color);
    }

    if cell.flags.contains(Flags::STRIKEOUT) {
        let y = cell_rect.center().y;
        shapes.push(Shape::line_segment(
            [Pos2::new(cell_rect.min.x, y), Pos2::new(cell_rect.max.x, y)],
            Stroke::new(1.0_f32, color),
        ));
    }
}

fn append_underline(shapes: &mut Vec<Shape>, cell_rect: Rect, flags: Flags, color: Color32) {
    let stroke = Stroke::new(1.0_f32, color);
    let top_limit = cell_rect.min.y + 0.5;
    let bottom_limit = (cell_rect.max.y - 0.5).max(top_limit);
    let single_y = (cell_rect.max.y - 1.5).clamp(top_limit, bottom_limit);

    if flags.contains(Flags::DOUBLE_UNDERLINE) {
        let bottom_y = (cell_rect.max.y - 1.0).clamp(top_limit, bottom_limit);
        let top_y = (bottom_y - 2.0).clamp(top_limit, bottom_limit);
        shapes.push(Shape::line_segment(
            [Pos2::new(cell_rect.min.x, top_y), Pos2::new(cell_rect.max.x, top_y)],
            stroke,
        ));
        shapes.push(Shape::line_segment(
            [
                Pos2::new(cell_rect.min.x, bottom_y),
                Pos2::new(cell_rect.max.x, bottom_y),
            ],
            stroke,
        ));
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        let step = cell_rect.width() / 3.0;
        for idx in 0..3_u8 {
            let offset = f32::from(idx);
            let x0 = cell_rect.min.x + (offset + 0.25) * step;
            let x1 = cell_rect.min.x + (offset + 0.75) * step;
            shapes.push(Shape::line_segment(
                [Pos2::new(x0, single_y), Pos2::new(x1, single_y)],
                stroke,
            ));
        }
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        let inset = cell_rect.width() * 0.2;
        shapes.push(Shape::line_segment(
            [
                Pos2::new(cell_rect.min.x + inset, single_y),
                Pos2::new(cell_rect.max.x - inset, single_y),
            ],
            stroke,
        ));
    } else if flags.contains(Flags::UNDERCURL) {
        let wave_y = (cell_rect.max.y - 2.0).clamp(top_limit, bottom_limit);
        let max_amp = (wave_y - top_limit).min(bottom_limit - wave_y).max(0.0);
        let amp = 1.0_f32.min(max_amp);
        let width = cell_rect.width();
        let points = vec![
            Pos2::new(cell_rect.min.x, wave_y),
            Pos2::new(cell_rect.min.x + width * 0.25, wave_y - amp),
            Pos2::new(cell_rect.min.x + width * 0.50, wave_y),
            Pos2::new(cell_rect.min.x + width * 0.75, wave_y + amp),
            Pos2::new(cell_rect.max.x, wave_y),
        ];
        shapes.push(Shape::line(points, stroke));
    } else {
        shapes.push(Shape::line_segment(
            [
                Pos2::new(cell_rect.min.x, single_y),
                Pos2::new(cell_rect.max.x, single_y),
            ],
            stroke,
        ));
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::event::{Event as PtyEvent, EventListener};
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::term::cell::{Cell, Flags};
    use alacritty_terminal::term::color::Colors;
    use alacritty_terminal::term::{Config as TermConfig, Term};
    use alacritty_terminal::vte::ansi;
    use egui::{Color32, FontFamily, FontId, Pos2, Rect, Shape, Vec2};
    use horizon_core::TerminalGridSize;

    use super::{
        TerminalFace, TerminalFaces, append_cell_decoration, bold_family, bold_italic_family, has_cell_decoration,
        italic_family,
    };
    use crate::app::bootstrap::configure_fonts;
    use crate::terminal_widget::grid_viewport::{
        CellMetrics, GridFit, GridOffsets, GridViewport, GridViewportInput, grid_viewport,
    };
    use crate::terminal_widget::render::build_grid_shapes;
    use crate::test_egui::DiscardTextures as _;

    struct NoopProxy;

    impl EventListener for NoopProxy {
        fn send_event(&self, _event: PtyEvent) {}
    }

    struct WideTestGridSize;

    impl Dimensions for WideTestGridSize {
        fn total_lines(&self) -> usize {
            4
        }

        fn screen_lines(&self) -> usize {
            4
        }

        fn columns(&self) -> usize {
            40
        }
    }

    fn test_term_with_text(text: &str) -> Term<NoopProxy> {
        let mut term = Term::new(TermConfig::default(), &WideTestGridSize, NoopProxy);
        let mut parser = ansi::Processor::<ansi::StdSyncHandler>::default();
        parser.advance(&mut term, text.as_bytes());
        term
    }

    fn test_viewport(font_size: f32) -> GridViewport {
        grid_viewport(
            &GridViewportInput {
                body: Vec2::new(320.0, 64.0),
                base: CellMetrics {
                    font_size,
                    char_width: 8.0,
                    line_height: 16.0,
                },
                grid: TerminalGridSize::new(4, 40),
                fit: GridFit::Exact,
                offsets: GridOffsets::default(),
            },
            |size| Vec2::new(size * 0.6, size * 1.3),
        )
    }

    fn build_shapes_for_text(ctx: &egui::Context, text: &str, viewport: &GridViewport) -> Vec<Shape> {
        let term = test_term_with_text(text);
        let mut shapes = Vec::new();
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 64.0));
                    shapes = build_grid_shapes(ui, rect, term.renderable_content(), viewport);
                });
            })
            .discard_textures();
        shapes
    }

    fn text_shape_runs(shapes: &[Shape]) -> Vec<(String, FontFamily, Pos2)> {
        shapes
            .iter()
            .filter_map(|shape| match shape {
                Shape::Text(text) => {
                    let family = text
                        .galley
                        .job
                        .sections
                        .first()
                        .map(|section| section.format.font_id.family.clone())
                        .expect("text shape galley has at least one section");
                    Some((text.galley.job.text.clone(), family, text.pos))
                }
                _ => None,
            })
            .collect()
    }

    fn assert_decoration_inside_rect(shapes: &[Shape], cell_rect: Rect) {
        let eps = 1e-4_f32;
        for shape in shapes {
            match shape {
                Shape::LineSegment { points, stroke } => {
                    let half = stroke.width * 0.5;
                    for p in points {
                        assert!(
                            p.x >= cell_rect.min.x - eps && p.x <= cell_rect.max.x + eps,
                            "segment x {} outside {:?}",
                            p.x,
                            cell_rect
                        );
                        assert!(
                            p.y - half >= cell_rect.min.y - eps && p.y + half <= cell_rect.max.y + eps,
                            "segment y {} +/- {} outside {:?}",
                            p.y,
                            half,
                            cell_rect
                        );
                    }
                }
                Shape::Path(path) => {
                    let half = path.stroke.width * 0.5;
                    for p in &path.points {
                        assert!(
                            p.x >= cell_rect.min.x - eps && p.x <= cell_rect.max.x + eps,
                            "path x {} outside {:?}",
                            p.x,
                            cell_rect
                        );
                        assert!(
                            p.y - half >= cell_rect.min.y - eps && p.y + half <= cell_rect.max.y + eps,
                            "path y {} +/- {} outside {:?}",
                            p.y,
                            half,
                            cell_rect
                        );
                    }
                }
                other => panic!("unexpected decoration shape: {other:?}"),
            }
        }
    }

    #[test]
    fn terminal_face_maps_bold_italic_and_dim_flags() {
        assert_eq!(TerminalFace::of(Flags::empty()), TerminalFace::Regular);
        assert_eq!(TerminalFace::of(Flags::BOLD), TerminalFace::Bold);
        assert_eq!(TerminalFace::of(Flags::ITALIC), TerminalFace::Italic);
        assert_eq!(TerminalFace::of(Flags::BOLD_ITALIC), TerminalFace::BoldItalic);
        assert_eq!(TerminalFace::of(Flags::DIM_BOLD), TerminalFace::Bold);
        assert_eq!(TerminalFace::of(Flags::DIM), TerminalFace::Regular);
        assert_eq!(TerminalFace::of(Flags::DIM | Flags::ITALIC), TerminalFace::Italic);
        assert_eq!(
            TerminalFace::of(Flags::DIM_BOLD | Flags::ITALIC),
            TerminalFace::BoldItalic
        );
    }

    #[test]
    fn all_four_faces_have_identical_glyph_advance_at_two_sizes() {
        let ctx = egui::Context::default();
        ctx.set_fonts(configure_fonts());

        ctx.fonts_mut(|fonts| {
            let faces = TerminalFaces::from_definitions(fonts.definitions());
            for size in [13.0_f32, 14.5_f32] {
                for ch in ['M', 'i', '0', '─'] {
                    let regular = fonts.glyph_width(&FontId::monospace(size), ch);
                    assert!(regular > 0.0, "regular advance for {ch:?} at {size} must be positive");
                    for face in [TerminalFace::Bold, TerminalFace::Italic, TerminalFace::BoldItalic] {
                        let styled = fonts.glyph_width(&faces.font_id(face, size), ch);
                        assert!(
                            (styled - regular).abs() <= 1e-4,
                            "advance mismatch for {ch:?} at {size} in {face:?}: {styled} vs {regular}"
                        );
                    }
                }
            }
        });
    }

    #[test]
    fn styled_runs_use_expected_font_families_and_batch_uniform_bold() {
        let ctx = egui::Context::default();
        ctx.set_fonts(configure_fonts());
        let viewport = test_viewport(13.0);

        let mixed = build_shapes_for_text(
            &ctx,
            "plain \x1b[1mbold\x1b[0m \x1b[3mital\x1b[0m \x1b[1;3mboth\x1b[0m",
            &viewport,
        );
        let runs = text_shape_runs(&mixed);
        let labels_and_families: Vec<(&str, &FontFamily)> =
            runs.iter().map(|(text, family, _)| (text.trim_end(), family)).collect();
        assert_eq!(
            labels_and_families,
            vec![
                ("plain", &FontFamily::Monospace),
                ("bold", &bold_family()),
                ("ital", &italic_family()),
                ("both", &bold_italic_family()),
            ]
        );

        let uniform = build_shapes_for_text(&ctx, "\x1b[1muniform bold line\x1b[0m", &viewport);
        let uniform_runs = text_shape_runs(&uniform);
        assert_eq!(
            uniform_runs.len(),
            1,
            "uniform bold line must stay batched in one shape"
        );
        assert_eq!(uniform_runs[0].0, "uniform bold line");
        assert_eq!(uniform_runs[0].1, bold_family());
    }

    #[test]
    fn default_context_without_terminal_faces_falls_back_to_monospace() {
        let ctx = egui::Context::default();
        let viewport = test_viewport(13.0);

        let shapes = build_shapes_for_text(
            &ctx,
            "\x1b[1mbold\x1b[0m \x1b[3mital\x1b[0m \x1b[1;3mboth\x1b[0m",
            &viewport,
        );
        let runs = text_shape_runs(&shapes);
        assert_eq!(runs.len(), 3);
        for (_, family, _) in &runs {
            assert_eq!(family, &FontFamily::Monospace);
        }
    }

    #[test]
    fn wide_cjk_and_emoji_in_bold_run_keep_regular_position_and_width() {
        let ctx = egui::Context::default();
        ctx.set_fonts(configure_fonts());
        let viewport = test_viewport(13.0);

        let regular = text_shape_runs(&build_shapes_for_text(&ctx, "a中b🔥c", &viewport));
        let bold = text_shape_runs(&build_shapes_for_text(&ctx, "\x1b[1ma中b🔥c\x1b[0m", &viewport));

        // The regular run also holds the blank cells after the text; the bold run ends at the reset.
        let regular_positions: Vec<(&str, Pos2)> =
            regular.iter().map(|(text, _, pos)| (text.trim_end(), *pos)).collect();
        let bold_positions: Vec<(&str, Pos2)> = bold.iter().map(|(text, _, pos)| (text.trim_end(), *pos)).collect();

        assert_eq!(regular_positions, bold_positions);
        assert_eq!(regular_positions.len(), 5);
        for (_, family, _) in &bold {
            assert_eq!(family, &bold_family());
        }
    }

    #[test]
    fn underline_styles_produce_distinct_shapes_inside_cell_rect() {
        let cell_rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(7.8, 16.9));
        let colors = Colors::default();
        let styles = [
            Flags::UNDERLINE,
            Flags::DOUBLE_UNDERLINE,
            Flags::UNDERCURL,
            Flags::DOTTED_UNDERLINE,
            Flags::DASHED_UNDERLINE,
        ];

        let mut all_shapes = Vec::with_capacity(styles.len());
        for flags in styles {
            let cell = Cell {
                flags,
                ..Cell::default()
            };
            assert!(has_cell_decoration(&cell));
            let mut shapes = Vec::new();
            append_cell_decoration(&mut shapes, cell_rect, &cell, &colors, Color32::WHITE);
            assert!(!shapes.is_empty(), "style {flags:?} must produce at least one shape");
            assert_decoration_inside_rect(&shapes, cell_rect);
            all_shapes.push(shapes);
        }

        for i in 0..all_shapes.len() {
            for j in (i + 1)..all_shapes.len() {
                assert_ne!(
                    all_shapes[i], all_shapes[j],
                    "underline styles {:?} and {:?} must produce distinct shapes",
                    styles[i], styles[j]
                );
            }
        }

        assert_eq!(all_shapes[0].len(), 1);
        assert_eq!(all_shapes[1].len(), 2);
        assert_eq!(all_shapes[2].len(), 1);
        assert!(matches!(&all_shapes[2][0], Shape::Path(path) if path.points.len() == 5));
        assert_eq!(all_shapes[3].len(), 3);
        assert_eq!(all_shapes[4].len(), 1);
    }
}
