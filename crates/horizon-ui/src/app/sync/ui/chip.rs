//! The one toolbar control of Device Sync: the board that this window shows, and the
//! state of the connection behind it.

use egui::{Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};
use horizon_core::sync::{HomeHealth, HomeHealthLevel, HubLatencyEvent, evaluate_home_health};

use super::latency::{latency_label, paint_reading};
use super::state::SyncControlState;
use super::{SyncVisualState, sync_state_color};
use crate::theme;

const PAD_LEFT: f32 = 10.0;
const PAD_RIGHT: f32 = 9.0;
const GLYPH: f32 = 14.0;
const GAP: f32 = 8.0;
const MARK: f32 = 7.0;
const MARK_GAP: f32 = 6.0;
const CHEVRON: f32 = 8.0;
const CHEVRON_GAP: f32 = 7.0;
const FONT: f32 = 11.5;

/// What the left part of the chip stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app::sync) enum ChipGlyph {
    /// Device Sync without a board to name: not set up, or an error before a home is known.
    Sync,
    /// This device is the home.
    House,
    /// The window shows the board of a home.
    Server,
    /// The window shows the board of this device.
    Laptop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app::sync) enum ChipMark {
    Dot(SyncVisualState),
    /// The last heartbeat got no reply.
    Missed,
    /// The connection to the hub is down.
    Disconnected,
    Alert,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app::sync) enum ChipTone {
    /// A latency reading in milliseconds.
    Reading,
    Soft,
    Dim,
    Warn,
    Error,
}

/// The right part of the chip: the state of the connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app::sync) struct ChipStatus {
    pub mark: ChipMark,
    pub text: String,
    pub tone: ChipTone,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app::sync) struct SyncChip {
    pub glyph: ChipGlyph,
    /// The board that the window shows, or the name of the control when there is none.
    pub title: String,
    pub status: Option<ChipStatus>,
    /// The chip opens a list to choose from.
    pub chevron: bool,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::app::sync) struct SyncChipInput<'a> {
    pub state: &'a SyncControlState,
    /// The window shows the board of this device.
    pub local_board: bool,
    /// The saved home that a connection attempt goes to.
    pub active_home_name: Option<&'a str>,
    /// The newest hub heartbeat, on an away device with a live subscription.
    pub latency: Option<HubLatencyEvent>,
    /// The status of a pending planned restart of the home, such as `Restarts in 3 min`.
    pub restart: Option<&'a str>,
    /// Live host resource health of the home, when online.
    pub health: Option<HomeHealth>,
}

#[must_use]
pub(in crate::app::sync) fn sync_chip(input: SyncChipInput<'_>) -> SyncChip {
    let status = |mark, text: &str, tone| {
        Some(ChipStatus {
            mark,
            text: text.to_string(),
            tone,
        })
    };
    match input.state {
        SyncControlState::NotSetUp => SyncChip {
            glyph: ChipGlyph::Sync,
            title: "Sync".into(),
            status: None,
            chevron: false,
        },
        // Before the first home is saved, there is no board to choose and the chip names the control.
        SyncControlState::Connecting if input.local_board && input.active_home_name.is_some() => SyncChip {
            glyph: ChipGlyph::Laptop,
            title: "Local".into(),
            status: status(
                ChipMark::Dot(SyncVisualState::Connecting),
                "Connecting\u{2026}",
                ChipTone::Warn,
            ),
            chevron: true,
        },
        SyncControlState::Connecting => SyncChip {
            glyph: input.active_home_name.map_or(ChipGlyph::Sync, |_| ChipGlyph::Server),
            title: input.active_home_name.unwrap_or("Sync").to_string(),
            status: status(
                ChipMark::Dot(SyncVisualState::Connecting),
                "Connecting\u{2026}",
                ChipTone::Warn,
            ),
            chevron: true,
        },
        SyncControlState::Home { online_devices } => SyncChip {
            glyph: ChipGlyph::House,
            title: "Home".into(),
            status: strained_health_status(input.health).or_else(|| match online_devices {
                0 => None,
                1 => status(ChipMark::Dot(SyncVisualState::Online), "1 device", ChipTone::Soft),
                count => status(
                    ChipMark::Dot(SyncVisualState::Online),
                    &format!("{count} devices"),
                    ChipTone::Soft,
                ),
            }),
            chevron: true,
        },
        SyncControlState::ConnectedHome { home_name } if input.local_board => SyncChip {
            glyph: ChipGlyph::Laptop,
            title: "Local".into(),
            status: status(ChipMark::Dot(SyncVisualState::Online), home_name, ChipTone::Dim),
            chevron: true,
        },
        SyncControlState::ConnectedHome { home_name } => SyncChip {
            glyph: ChipGlyph::Server,
            title: home_name.clone(),
            status: Some(input.restart.map_or_else(
                || connected_away_status(input.latency, input.health),
                |text| ChipStatus {
                    mark: ChipMark::Dot(SyncVisualState::Connecting),
                    text: text.to_owned(),
                    tone: ChipTone::Warn,
                },
            )),
            chevron: true,
        },
        SyncControlState::HomeOffline { home_name } if input.local_board => SyncChip {
            glyph: ChipGlyph::Laptop,
            title: "Local".into(),
            status: status(ChipMark::Dot(SyncVisualState::Offline), home_name, ChipTone::Dim),
            chevron: true,
        },
        SyncControlState::HomeOffline { home_name } => SyncChip {
            glyph: ChipGlyph::Server,
            title: home_name.clone(),
            status: status(offline_mark(input.latency), "Offline", ChipTone::Soft),
            chevron: true,
        },
        SyncControlState::Unreachable { home_name } if input.local_board => SyncChip {
            glyph: ChipGlyph::Laptop,
            title: "Local".into(),
            status: status(ChipMark::Alert, home_name, ChipTone::Error),
            chevron: true,
        },
        SyncControlState::Unreachable { home_name } => SyncChip {
            glyph: ChipGlyph::Server,
            title: home_name.clone(),
            status: status(ChipMark::Alert, "Not reachable", ChipTone::Error),
            chevron: true,
        },
        SyncControlState::RefusedPairingCode
        | SyncControlState::RemovedDevice
        | SyncControlState::OtherError { .. } => SyncChip {
            glyph: ChipGlyph::Sync,
            title: "Sync".into(),
            status: status(ChipMark::Alert, "Error", ChipTone::Error),
            chevron: true,
        },
    }
}

fn strained_health_status(health: Option<HomeHealth>) -> Option<ChipStatus> {
    let eval = evaluate_home_health(&health?);
    match eval.level {
        HomeHealthLevel::Healthy => None,
        HomeHealthLevel::Busy => Some(ChipStatus {
            mark: ChipMark::Dot(SyncVisualState::Connecting),
            text: eval.badge.to_owned(),
            tone: ChipTone::Warn,
        }),
        HomeHealthLevel::Overloaded => Some(ChipStatus {
            mark: ChipMark::Alert,
            text: eval.badge.to_owned(),
            tone: ChipTone::Error,
        }),
    }
}

fn connected_away_status(latency: Option<HubLatencyEvent>, health: Option<HomeHealth>) -> ChipStatus {
    if matches!(latency, Some(HubLatencyEvent::Missed | HubLatencyEvent::Disconnected)) {
        return connected_status(latency);
    }
    strained_health_status(health).unwrap_or_else(|| connected_status(latency))
}

fn connected_status(latency: Option<HubLatencyEvent>) -> ChipStatus {
    let (text, _) = latency_label(latency, "\u{2026}");
    let (mark, tone) = match latency {
        Some(HubLatencyEvent::Missed) => (ChipMark::Missed, ChipTone::Warn),
        Some(HubLatencyEvent::Disconnected) => (ChipMark::Disconnected, ChipTone::Error),
        Some(HubLatencyEvent::Reply(_)) => (ChipMark::Dot(SyncVisualState::Online), ChipTone::Reading),
        _ => (ChipMark::Dot(SyncVisualState::Online), ChipTone::Soft),
    };
    ChipStatus { mark, text, tone }
}

fn offline_mark(latency: Option<HubLatencyEvent>) -> ChipMark {
    if latency == Some(HubLatencyEvent::Disconnected) {
        ChipMark::Disconnected
    } else {
        ChipMark::Dot(SyncVisualState::Offline)
    }
}

impl ChipStatus {
    fn text_width(&self, measure: &mut impl FnMut(&str, FontId) -> f32) -> f32 {
        match self.text.strip_suffix(" ms") {
            Some(number) if self.tone == ChipTone::Reading => {
                measure(number, FontId::monospace(FONT)) + 3.0 + measure("ms", FontId::proportional(FONT - 1.0))
            }
            _ => measure(&self.text, FontId::proportional(FONT)),
        }
    }

    fn color(&self) -> Color32 {
        match self.tone {
            ChipTone::Reading | ChipTone::Soft => theme::FG_SOFT(),
            ChipTone::Dim => theme::FG_DIM(),
            ChipTone::Warn => theme::PALETTE_YELLOW(),
            ChipTone::Error => theme::PALETTE_RED(),
        }
    }
}

impl SyncChip {
    /// The width that shows the whole chip. `measure` gives the width of a text in a font.
    pub(in crate::app::sync) fn content_width(&self, mut measure: impl FnMut(&str, FontId) -> f32) -> f32 {
        let title = measure(&self.title, FontId::proportional(FONT));
        let status = self.status.as_ref().map_or(0.0, |status| {
            GAP + 1.0 + GAP + MARK + MARK_GAP + status.text_width(&mut measure)
        });
        let chevron = if self.chevron { CHEVRON_GAP + CHEVRON } else { 0.0 };
        PAD_LEFT + GLYPH + GAP + title + status + chevron + PAD_RIGHT
    }

    /// Paints the chip in `rect`. `open` is the state with the popover on screen, `hot`
    /// is hover or keyboard focus.
    pub(in crate::app::sync) fn paint(&self, p: &Painter, rect: Rect, open: bool, hot: bool) {
        let error = self.status.as_ref().is_some_and(|s| s.tone == ChipTone::Error);
        let fill = if open {
            theme::alpha(theme::ACCENT(), 40)
        } else if hot {
            theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.08)
        } else {
            theme::PANEL_BG_ALT()
        };
        let border = if open {
            theme::ACCENT()
        } else if error {
            theme::PALETTE_RED()
        } else {
            theme::BORDER_SUBTLE()
        };
        p.rect_filled(rect, CornerRadius::same(10), fill);
        p.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, theme::alpha(border, 210)),
            StrokeKind::Inside,
        );

        let y = rect.center().y;
        let glyph_center = Pos2::new(rect.left() + PAD_LEFT + GLYPH * 0.5, y);
        paint_glyph(p, glyph_center, self.glyph);

        let mut right = rect.right() - PAD_RIGHT;
        if self.chevron {
            let c = Pos2::new(right - CHEVRON * 0.5, y + 0.5);
            let half = CHEVRON * 0.5;
            let stroke = Stroke::new(1.4, theme::FG_DIM());
            p.line_segment([c + Vec2::new(-half, -2.0), c + Vec2::new(0.0, 2.0)], stroke);
            p.line_segment([c + Vec2::new(0.0, 2.0), c + Vec2::new(half, -2.0)], stroke);
            right -= CHEVRON + CHEVRON_GAP;
        }
        if let Some(status) = &self.status {
            let width =
                status.text_width(&mut |text, font| p.layout_no_wrap(text.to_string(), font, Color32::WHITE).size().x);
            let color = status.color();
            if status.tone == ChipTone::Reading {
                paint_reading(p, Pos2::new(right, y), &status.text, color, FONT);
            } else {
                p.text(
                    Pos2::new(right, y),
                    Align2::RIGHT_CENTER,
                    &status.text,
                    FontId::proportional(FONT),
                    color,
                );
            }
            right -= width + MARK_GAP + MARK * 0.5;
            paint_mark(p, Pos2::new(right, y), status.mark);
            right -= MARK * 0.5 + GAP;
            p.vline(right, (y - 6.0)..=(y + 6.0), Stroke::new(1.0, theme::BORDER_SUBTLE()));
            right -= GAP;
        }

        let title_left = rect.left() + PAD_LEFT + GLYPH + GAP;
        let mut job = egui::text::LayoutJob::single_section(
            self.title.clone(),
            egui::TextFormat {
                font_id: FontId::proportional(FONT),
                color: theme::FG(),
                ..Default::default()
            },
        );
        job.wrap = egui::text::TextWrapping {
            max_width: (right - title_left).max(12.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('\u{2026}'),
        };
        let clipped = p.with_clip_rect(rect.intersect(p.clip_rect()));
        let galley = clipped.layout_job(job);
        clipped.galley(Pos2::new(title_left, y - galley.size().y * 0.5), galley, theme::FG());
    }
}

fn paint_mark(p: &Painter, center: Pos2, mark: ChipMark) {
    match mark {
        ChipMark::Dot(state) => {
            let color = if state == SyncVisualState::Offline {
                theme::FG_DIM()
            } else {
                sync_state_color(state)
            };
            p.circle_filled(center, 3.0, color);
        }
        ChipMark::Missed => {
            p.circle_stroke(center, 3.0, Stroke::new(1.5, theme::PALETTE_YELLOW()));
        }
        ChipMark::Disconnected => {
            let stroke = Stroke::new(1.3, theme::PALETTE_RED());
            p.circle_stroke(center, 3.0, stroke);
            p.line_segment([center + Vec2::new(-2.2, 2.2), center + Vec2::new(2.2, -2.2)], stroke);
        }
        ChipMark::Alert => {
            let stroke = Stroke::new(1.3, theme::PALETTE_RED());
            p.circle_stroke(center, 3.5, stroke);
            p.line_segment([center + Vec2::new(0.0, -1.8), center + Vec2::new(0.0, 0.4)], stroke);
            p.circle_filled(center + Vec2::new(0.0, 1.9), 0.6, theme::PALETTE_RED());
        }
    }
}

fn paint_glyph(p: &Painter, c: Pos2, glyph: ChipGlyph) {
    let accent = Stroke::new(1.3, theme::ACCENT());
    let soft = Stroke::new(1.3, theme::FG_SOFT());
    match glyph {
        ChipGlyph::Server => {
            for dy in [-3.25, 3.25] {
                let unit = Rect::from_center_size(Pos2::new(c.x, c.y + dy), Vec2::new(12.0, 4.5));
                p.rect_stroke(unit, CornerRadius::same(1), accent, StrokeKind::Inside);
                p.circle_filled(Pos2::new(unit.left() + 2.8, unit.center().y), 0.7, theme::ACCENT());
            }
        }
        ChipGlyph::Laptop => {
            let screen = Rect::from_center_size(Pos2::new(c.x, c.y - 1.5), Vec2::new(10.0, 7.0));
            p.rect_stroke(screen, CornerRadius::same(1), soft, StrokeKind::Inside);
            p.line_segment([Pos2::new(c.x - 6.5, c.y + 4.5), Pos2::new(c.x + 6.5, c.y + 4.5)], soft);
        }
        ChipGlyph::House => {
            let roof = [
                Pos2::new(c.x - 5.5, c.y - 0.5),
                Pos2::new(c.x, c.y - 5.0),
                Pos2::new(c.x + 5.5, c.y - 0.5),
            ];
            p.line_segment([roof[0], roof[1]], accent);
            p.line_segment([roof[1], roof[2]], accent);
            let walls = [
                Pos2::new(c.x - 4.0, c.y - 1.5),
                Pos2::new(c.x - 4.0, c.y + 5.0),
                Pos2::new(c.x + 4.0, c.y + 5.0),
                Pos2::new(c.x + 4.0, c.y - 1.5),
            ];
            for pair in walls.windows(2) {
                p.line_segment([pair[0], pair[1]], accent);
            }
        }
        ChipGlyph::Sync => {
            // Two arrows, one each way.
            for (dy, dir) in [(-2.5_f32, 1.0_f32), (2.5, -1.0)] {
                let from = Pos2::new(c.x - 5.0 * dir, c.y + dy);
                let to = Pos2::new(c.x + 5.0 * dir, c.y + dy);
                p.line_segment([from, to], soft);
                p.line_segment([to, to + Vec2::new(-2.5 * dir, -2.0)], soft);
                p.line_segment([to, to + Vec2::new(-2.5 * dir, 2.0)], soft);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn chip(state: &SyncControlState, local_board: bool, latency: Option<HubLatencyEvent>) -> SyncChip {
        sync_chip(SyncChipInput {
            state,
            local_board,
            active_home_name: Some("cloud-node"),
            latency,
            restart: None,
            health: None,
        })
    }

    fn connected() -> SyncControlState {
        SyncControlState::ConnectedHome {
            home_name: "cloud-node".into(),
        }
    }

    #[test]
    fn a_pending_restart_replaces_the_reading_on_the_home_board_only() {
        let state = connected();
        let input = |local_board| SyncChipInput {
            state: &state,
            local_board,
            active_home_name: Some("cloud-node"),
            latency: Some(HubLatencyEvent::Reply(Duration::from_millis(12))),
            restart: Some("Restarts in 3 min"),
            health: None,
        };
        let home = sync_chip(input(false));
        assert_eq!(home.title, "cloud-node");
        let status = home.status.expect("status");
        assert_eq!(
            (status.text.as_str(), status.tone, status.mark),
            (
                "Restarts in 3 min",
                ChipTone::Warn,
                ChipMark::Dot(SyncVisualState::Connecting)
            )
        );
        let local = sync_chip(input(true));
        assert_eq!(
            local.status.expect("status").text,
            "cloud-node",
            "the local board keeps the home name"
        );
    }

    #[test]
    fn home_board_names_the_home_and_reads_the_latency() {
        let reply = Some(HubLatencyEvent::Reply(Duration::from_millis(18)));
        let shown = chip(&connected(), false, reply);

        assert_eq!(shown.glyph, ChipGlyph::Server);
        assert_eq!(shown.title, "cloud-node");
        let status = shown.status.expect("status");
        assert_eq!(status.text, "18 ms");
        assert_eq!(status.tone, ChipTone::Reading);
        assert_eq!(status.mark, ChipMark::Dot(SyncVisualState::Online));
        assert!(shown.chevron);
    }

    #[test]
    fn local_board_names_local_and_keeps_the_home_in_the_status() {
        let shown = chip(&connected(), true, None);

        assert_eq!(shown.glyph, ChipGlyph::Laptop);
        assert_eq!(shown.title, "Local");
        let status = shown.status.expect("status");
        assert_eq!(status.text, "cloud-node");
        assert_eq!(status.mark, ChipMark::Dot(SyncVisualState::Online));

        let offline = SyncControlState::HomeOffline {
            home_name: "cloud-node".into(),
        };
        let shown = chip(&offline, true, None);
        assert_eq!(shown.title, "Local");
        assert_eq!(
            shown.status.expect("status").mark,
            ChipMark::Dot(SyncVisualState::Offline)
        );

        let unreachable = SyncControlState::Unreachable {
            home_name: "cloud-node".into(),
        };
        let connecting = chip(&SyncControlState::Connecting, true, None);
        assert_eq!(
            (connecting.glyph, connecting.title.as_str()),
            (ChipGlyph::Laptop, "Local")
        );
        assert_eq!(connecting.status.expect("status").text, "Connecting\u{2026}");
        let first_pairing = sync_chip(SyncChipInput {
            state: &SyncControlState::Connecting,
            local_board: true,
            active_home_name: None,
            latency: None,
            restart: None,
            health: None,
        });
        assert_eq!(first_pairing.title, "Sync");

        let shown = chip(&unreachable, true, None);
        assert_eq!((shown.glyph, shown.title.as_str()), (ChipGlyph::Laptop, "Local"));
        assert_eq!(shown.status.expect("status").mark, ChipMark::Alert);
    }

    #[test]
    fn missed_and_lost_heartbeats_change_the_mark() {
        let missed = chip(&connected(), false, Some(HubLatencyEvent::Missed))
            .status
            .expect("status");
        assert_eq!((missed.mark, missed.tone), (ChipMark::Missed, ChipTone::Warn));

        let offline = SyncControlState::HomeOffline {
            home_name: "cloud-node".into(),
        };
        let lost = chip(&offline, false, Some(HubLatencyEvent::Disconnected))
            .status
            .expect("status");
        assert_eq!(lost.mark, ChipMark::Disconnected);
        assert_eq!(lost.text, "Offline");
    }

    #[test]
    fn home_counts_its_devices_and_setup_has_no_list() {
        let none = chip(&SyncControlState::Home { online_devices: 0 }, false, None);
        assert_eq!((none.glyph, none.status), (ChipGlyph::House, None));
        let one = chip(&SyncControlState::Home { online_devices: 1 }, false, None);
        assert_eq!(one.status.expect("status").text, "1 device");
        let two = chip(&SyncControlState::Home { online_devices: 2 }, false, None);
        assert_eq!(two.status.expect("status").text, "2 devices");

        let setup = chip(&SyncControlState::NotSetUp, true, None);
        assert_eq!(setup.title, "Sync");
        assert!(!setup.chevron && setup.status.is_none());
    }

    #[test]
    fn errors_and_connecting_keep_the_home_name_when_it_is_known() {
        let unreachable = SyncControlState::Unreachable {
            home_name: "cloud-node".into(),
        };
        let shown = chip(&unreachable, false, None);
        assert_eq!(shown.title, "cloud-node");
        let status = shown.status.expect("status");
        assert_eq!((status.mark, status.tone), (ChipMark::Alert, ChipTone::Error));
        assert_eq!(status.text, "Not reachable");

        let connecting = chip(&SyncControlState::Connecting, false, None);
        assert_eq!(connecting.title, "cloud-node");
        assert_eq!(connecting.glyph, ChipGlyph::Server);

        let unnamed = sync_chip(SyncChipInput {
            state: &SyncControlState::Connecting,
            local_board: false,
            active_home_name: None,
            latency: None,
            restart: None,
            health: None,
        });
        assert_eq!((unnamed.glyph, unnamed.title.as_str()), (ChipGlyph::Sync, "Sync"));
        assert_eq!(chip(&SyncControlState::RemovedDevice, false, None).title, "Sync");
    }

    #[test]
    fn width_grows_with_the_status_and_the_chevron() {
        let measure = |text: &str, _font: FontId| {
            #[allow(clippy::cast_precision_loss)]
            let width = text.chars().count() as f32 * 6.5;
            width
        };
        let setup = chip(&SyncControlState::NotSetUp, false, None).content_width(measure);
        let home = chip(&SyncControlState::Home { online_devices: 0 }, false, None).content_width(measure);
        let devices = chip(&SyncControlState::Home { online_devices: 2 }, false, None).content_width(measure);

        assert!(home > setup);
        assert!(devices > home);
    }

    fn sample_chip_health(cpu_percent: u32, disk_avail_gib: u64) -> HomeHealth {
        use horizon_core::sync::GIB_BYTES;
        HomeHealth {
            cpu_percent,
            cpu_cores: 8,
            load_avg_1m_x100: 120,
            memory_used_bytes: 8 * GIB_BYTES,
            memory_total_bytes: 32 * GIB_BYTES,
            disk_avail_bytes: disk_avail_gib * GIB_BYTES,
            disk_total_bytes: 256 * GIB_BYTES,
            uptime_secs: 3_600,
            sampled_at_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn healthy_home_health_stays_calm_on_home_and_away_chips() {
        let calm = sample_chip_health(20, 100);
        let home_state = SyncControlState::Home { online_devices: 2 };
        let away_state = connected();
        let reply = Some(HubLatencyEvent::Reply(Duration::from_millis(18)));

        let calm_home = sync_chip(SyncChipInput {
            state: &home_state,
            local_board: false,
            active_home_name: None,
            latency: None,
            restart: None,
            health: Some(calm),
        });
        assert_eq!(
            calm_home.status,
            Some(ChipStatus {
                mark: ChipMark::Dot(SyncVisualState::Online),
                text: "2 devices".into(),
                tone: ChipTone::Soft,
            })
        );
        let calm_away = sync_chip(SyncChipInput {
            state: &away_state,
            local_board: false,
            active_home_name: Some("cloud-node"),
            latency: reply,
            restart: None,
            health: Some(calm),
        });
        assert_eq!(calm_away.status.expect("status").text, "18 ms");
    }

    #[test]
    fn strained_home_health_surfaces_warning_and_yields_to_restart_or_missed_ping() {
        let home_state = SyncControlState::Home { online_devices: 2 };
        let away_state = connected();
        let reply = Some(HubLatencyEvent::Reply(Duration::from_millis(18)));
        let busy = sample_chip_health(85, 100);
        let disk_full = sample_chip_health(20, 3);

        let busy_home = sync_chip(SyncChipInput {
            state: &home_state,
            local_board: false,
            active_home_name: None,
            latency: None,
            restart: None,
            health: Some(busy),
        });
        assert_eq!(
            busy_home.status,
            Some(ChipStatus {
                mark: ChipMark::Dot(SyncVisualState::Connecting),
                text: "High load".into(),
                tone: ChipTone::Warn,
            })
        );
        let crit_away = sync_chip(SyncChipInput {
            state: &away_state,
            local_board: false,
            active_home_name: Some("cloud-node"),
            latency: reply,
            restart: None,
            health: Some(disk_full),
        });
        assert_eq!(
            crit_away.status,
            Some(ChipStatus {
                mark: ChipMark::Alert,
                text: "Disk full".into(),
                tone: ChipTone::Error,
            })
        );
        let restart_wins = sync_chip(SyncChipInput {
            state: &away_state,
            local_board: false,
            active_home_name: Some("cloud-node"),
            latency: reply,
            restart: Some("Restarts in 2 min"),
            health: Some(disk_full),
        });
        assert_eq!(restart_wins.status.expect("status").text, "Restarts in 2 min");
        let missed_wins = sync_chip(SyncChipInput {
            state: &away_state,
            local_board: false,
            active_home_name: Some("cloud-node"),
            latency: Some(HubLatencyEvent::Missed),
            restart: None,
            health: Some(busy),
        });
        assert_eq!(missed_wins.status.expect("status").mark, ChipMark::Missed);
    }
}
