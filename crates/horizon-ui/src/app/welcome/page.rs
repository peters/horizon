//! The page of four tiles: the heading with its line, the four starts, the
//! section that picks an earlier session up, and the row of shortcuts under
//! them.

use egui::{Context, CornerRadius, FontId, Id, Order, Painter, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};

use crate::theme;
use crate::typeface::Weight;

use super::super::HorizonApp;
use super::super::session_pickup::SessionPickup;
use super::cache::WelcomeMetrics;
use super::home_card;
use super::layout::{ROW_GAP, TILE_GAP, page_width};
use super::location::{Location, Press};
use super::pickup as pickup_section;
use super::pickup::PickupSectionPress;
use super::{
    HEADING_BLOCK_GAP, HEADING_FONT, HEADING_GAP, HEADING_MAX_WIDTH, KEY_FONT, KEY_RADIUS, LEAD_FONT, PAGE_PAD_BOTTOM,
    SHORTCUT_GAP, SHORTCUT_ROW, SHORTCUTS_FONT, SHORTCUTS_GAP, SHORTCUTS_LEAD, WelcomeTarget, WelcomeTile, centred_job,
    page_frame, page_top, paint_tile,
};

impl HorizonApp {
    /// Draws the first start page while the active board is empty.
    pub(super) fn render_tiles_page(&mut self, ctx: &Context) {
        let Some(target_is_local) = self.welcome_target().map(WelcomeTarget::is_local) else {
            return;
        };
        let canvas = self.canvas_rect(ctx);
        let width = page_width(canvas.width());
        let pickup = if target_is_local {
            self.session_pickup.first_page()
        } else {
            Vec::new()
        };
        let measure = ctx.layer_painter(egui::LayerId::new(
            Order::Background,
            Id::unique("welcome_page_measure"),
        ));
        let shortcut_lines = self.shortcut_lines(target_is_local);
        let foot_rows = shortcut_rows(&measure, width, &shortcut_lines);
        let home_active = target_is_local && self.is_local_home_active();
        let location = Location {
            local: target_is_local,
            hosting: home_active,
            saved: !self.template_config.sync.homes.is_empty(),
        };
        let painted = {
            let target = match self.sync.shown_home_board() {
                None => WelcomeTarget::Local,
                Some(node_id) => WelcomeTarget::Home {
                    node_id,
                    name: self.sync.remote_node_display_name_str(node_id),
                    full_access: self.template_config.sync.effective_device_role()
                        == horizon_core::sync::SyncDeviceRole::Full,
                },
            };
            let (heading, lead, metrics) = self.welcome.metrics(
                &measure,
                width,
                pickup.len(),
                foot_rows,
                canvas.height(),
                home_active,
                target,
            );
            let top = page_top(canvas.height(), metrics.block_height) + canvas.min.y;
            let left = canvas.min.x + (canvas.width() - width) * 0.5;
            let inner = Rect::from_min_max(Pos2::new(left, top), Pos2::new(left + width, canvas.max.y));
            let tiles = target.tiles();
            page_frame(
                ctx,
                inner,
                metrics.block_height + PAGE_PAD_BOTTOM,
                "welcome_page",
                |ui, content| {
                    paint_page(
                        ui,
                        content,
                        heading,
                        lead,
                        location,
                        tiles,
                        metrics,
                        &shortcut_lines,
                        &pickup,
                        &self.session_pickup,
                    )
                },
            )
            .unwrap_or_default()
        };

        match painted.location {
            Press::Location => self.open_welcome_location(ctx),
            Press::Tests => self.open_test_settings(ctx, target_is_local),
            Press::None => {
                if let Some(tile) = painted.tile {
                    self.start_welcome_tile(ctx, tile);
                }
            }
        }
        if target_is_local && painted.home_card {
            self.request_local_home_from_welcome(ctx);
        }
        if target_is_local && let Some(press) = painted.pickup {
            self.apply_welcome_pickup_press(ctx, &press);
        }
    }
}

#[derive(Default)]
struct WelcomePagePress {
    tile: Option<WelcomeTile>,
    location: Press,
    home_card: bool,
    pickup: Option<PickupSectionPress>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "paint helper borrows cached slices directly without allocating"
)]
fn paint_page(
    ui: &mut Ui,
    content: Rect,
    heading: &str,
    lead: &str,
    location: Location,
    tiles: &[WelcomeTile],
    metrics: WelcomeMetrics,
    shortcuts: &[(String, String)],
    pickup: &[horizon_core::PickupFolder],
    state: &SessionPickup,
) -> WelcomePagePress {
    let painter = ui.painter().clone();
    let lead_bottom = paint_heading(&painter, content, heading, lead, metrics);
    let location_pressed = location.paint(ui, content, lead_bottom, !tiles.is_empty());
    let y = lead_bottom
        + super::location::height(content.width(), !tiles.is_empty())
        + if tiles.is_empty() {
            0.0
        } else {
            HEADING_BLOCK_GAP - HEADING_GAP
        };
    let mut pressed = None;
    for (index, tile) in tiles.iter().enumerate() {
        let (row, column) = metrics.cell(index);
        let col_f = u16::try_from(column).map_or(0.0, f32::from);
        let row_f = u16::try_from(row).map_or(0.0, f32::from);
        let x = content.min.x + col_f * (metrics.tile_width + TILE_GAP);
        let top = y + row_f * (metrics.tile_height + ROW_GAP);
        let rect = Rect::from_min_size(Pos2::new(x, top), Vec2::new(metrics.tile_width, metrics.tile_height));
        if paint_tile(ui, *tile, rect, index, metrics) {
            pressed = Some(*tile);
        }
    }
    let below_tiles = if tiles.is_empty() {
        y
    } else {
        let rows = u16::try_from(tiles.len().div_ceil(metrics.columns.max(1))).map_or(1.0, f32::from);
        y + rows * metrics.tile_height + (rows - 1.0).max(0.0) * ROW_GAP
    };
    let (home_card, below_home) = if location.local {
        let home_rect = Rect::from_min_size(
            Pos2::new(content.min.x, below_tiles + ROW_GAP),
            Vec2::new(content.width(), metrics.home_card_height),
        );
        (
            home_card::paint_home_card(ui, home_rect, location.hosting),
            home_rect.max.y,
        )
    } else {
        (false, below_tiles)
    };
    let pickup_press = if location.local && metrics.pickup_height > 0.0 {
        pickup_section::paint_section(ui, content, below_home + pickup_section::SECTION_GAP, pickup, |row| {
            state.is_confirmed(row.kind, &row.session_id)
        })
    } else {
        None
    };
    let foot = below_home + metrics.pickup_height + SHORTCUTS_GAP;
    let _ = paint_shortcuts(&painter, content, foot, shortcuts);
    WelcomePagePress {
        tile: pressed,
        location: location_pressed,
        home_card,
        pickup: pickup_press,
    }
}

fn paint_heading(
    painter: &Painter,
    content: Rect,
    heading_text: &str,
    lead_text: &str,
    metrics: WelcomeMetrics,
) -> f32 {
    let center = content.center().x;
    let y = content.min.y + HEADING_GAP;
    let heading = painter.layout_job(centred_job(
        heading_text,
        &FontId::proportional(HEADING_FONT),
        theme::FG(),
        content.width().max(1.0),
        Weight::Black,
    ));
    painter.galley(Pos2::new(center, y), heading, theme::FG());
    let lead_top = y + metrics.heading_height + HEADING_GAP;
    let lead = painter.layout_job(centred_job(
        lead_text,
        &FontId::proportional(LEAD_FONT),
        theme::FG_SOFT(),
        HEADING_MAX_WIDTH.min(content.width().max(1.0)),
        Weight::Regular,
    ));
    painter.galley(Pos2::new(center, lead_top), lead, theme::FG_SOFT());
    lead_top + metrics.lead_height
}

pub(super) fn shortcut_rows(measure: &Painter, width: f32, lines: &[(String, String)]) -> usize {
    let mut unseen = measure.clone();
    unseen.set_invisible();
    let page = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 0.0));
    paint_shortcuts(&unseen, page, 0.0, lines)
}

fn paint_shortcuts(painter: &Painter, content: Rect, top: f32, lines: &[(String, String)]) -> usize {
    let lead = painter.layout_no_wrap(
        SHORTCUTS_LEAD.to_owned(),
        FontId::proportional(SHORTCUTS_FONT),
        theme::FG_SOFT(),
    );
    let height = lead.size().y;
    let (mut x, mut y, mut rows) = (content.min.x, top, 1);
    painter.galley(Pos2::new(x, y), lead.clone(), theme::FG_SOFT());
    x += lead.size().x + SHORTCUT_GAP;
    for (label, keys) in lines {
        let text = painter.layout_no_wrap(label.clone(), FontId::proportional(SHORTCUTS_FONT), theme::FG_SOFT());
        let key = painter.layout_no_wrap(keys.clone(), FontId::monospace(KEY_FONT), theme::FG_SOFT());
        let chip_size = key.size() + Vec2::new(12.0, 4.0);
        if x > content.min.x && x + text.size().x + 6.0 + chip_size.x > content.max.x {
            x = content.min.x;
            y += SHORTCUT_ROW;
            rows += 1;
        }
        painter.galley(Pos2::new(x, y), text.clone(), theme::FG_SOFT());
        x += text.size().x + 6.0;
        let chip = Rect::from_min_size(Pos2::new(x, y + (height - key.size().y) * 0.5 - 1.0), chip_size);
        painter.rect_filled(chip, CornerRadius::same(KEY_RADIUS), theme::PANEL_BG());
        painter.rect_stroke(
            chip,
            CornerRadius::same(KEY_RADIUS),
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        );
        painter.galley(chip.min + Vec2::new(6.0, 2.0), key, theme::FG_SOFT());
        x = chip.max.x + SHORTCUT_GAP;
    }
    rows
}
