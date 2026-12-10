//! The geometry of the first start page: how many tiles stand beside each
//! other, and how wide they are.
//!
//! The page answers the width of the canvas: four tiles in one row on a wide
//! window, two rows of two under it, and one column on a narrow one.

/// The space between two tiles of a row, in whole points.
pub(in crate::app) const TILE_GAP: f32 = 16.0;
/// The space between two rows of tiles, in whole points.
pub(in crate::app) const ROW_GAP: f32 = 16.0;
/// The widest that the block of the page grows, in whole points.
pub(in crate::app) const MAX_BLOCK_WIDTH: f32 = 1480.0;
/// The smallest canvas width that holds four tiles in one row.
pub(in crate::app) const FOUR_COLUMNS_MIN_WIDTH: f32 = 900.0;
/// The smallest canvas width that holds three tiles in one row.
pub(in crate::app) const THREE_COLUMNS_MIN_WIDTH: f32 = 700.0;
/// The smallest canvas width that holds two tiles in a row.
pub(in crate::app) const TWO_COLUMNS_MIN_WIDTH: f32 = 520.0;

/// The width of the block of the page on a canvas `canvas_width` wide.
pub(in crate::app) fn page_width(canvas_width: f32) -> f32 {
    (canvas_width - 2.0 * f32::from(super::PAGE_PAD_SIDE)).clamp(1.0, MAX_BLOCK_WIDTH)
}

/// How many tiles stand beside each other on a canvas `width` wide.
pub(in crate::app) fn welcome_columns(width: f32) -> usize {
    if !width.is_finite() || width < TWO_COLUMNS_MIN_WIDTH {
        1
    } else if width < FOUR_COLUMNS_MIN_WIDTH {
        2
    } else {
        4
    }
}

/// How many tiles stand beside each other for a grid of `tile_count` tiles.
///
/// Four tiles follow [`welcome_columns`] (4, 2, or 1). Three tiles sit in one
/// balanced row of three when `width >= THREE_COLUMNS_MIN_WIDTH` and stack in
/// one column below that, so no width leaves an orphan slot.
pub(in crate::app) fn welcome_columns_for(width: f32, tile_count: usize) -> usize {
    match tile_count {
        0 => 0,
        3 => {
            if !width.is_finite() || width < THREE_COLUMNS_MIN_WIDTH {
                1
            } else {
                3
            }
        }
        _ => welcome_columns(width),
    }
}

/// The width of one tile in a grid of `columns` columns that takes `width`
/// points, with the gaps between them.
pub(in crate::app) fn tile_width(width: f32, columns: usize) -> f32 {
    let columns = columns.max(1);
    let gaps = TILE_GAP * u16::try_from(columns.saturating_sub(1)).map_or(0.0, f32::from);
    let divisor = u16::try_from(columns).map_or(1.0, f32::from);
    ((width.max(0.0) - gaps) / divisor).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::{
        FOUR_COLUMNS_MIN_WIDTH, MAX_BLOCK_WIDTH, THREE_COLUMNS_MIN_WIDTH, TILE_GAP, TWO_COLUMNS_MIN_WIDTH, page_width,
        tile_width, welcome_columns, welcome_columns_for,
    };

    #[test]
    fn the_block_stops_at_the_reading_width_of_the_page() {
        assert!((page_width(1200.0) - (1200.0 - 120.0)).abs() <= f32::EPSILON);
        assert!((page_width(5000.0) - MAX_BLOCK_WIDTH).abs() <= f32::EPSILON);
        assert!((page_width(40.0) - 1.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn the_page_answers_the_width_of_the_canvas() {
        assert_eq!(welcome_columns(FOUR_COLUMNS_MIN_WIDTH), 4);
        assert_eq!(welcome_columns(FOUR_COLUMNS_MIN_WIDTH - 1.0), 2);
        assert_eq!(welcome_columns(TWO_COLUMNS_MIN_WIDTH), 2);
        assert_eq!(welcome_columns(TWO_COLUMNS_MIN_WIDTH - 1.0), 1);
        assert_eq!(welcome_columns(400.0), 1);
        assert_eq!(welcome_columns(f32::NAN), 1);
    }

    #[test]
    fn the_tiles_and_their_gaps_fill_the_width() {
        for (width, columns) in [(1088.0, 4_usize), (760.0, 2), (400.0, 1)] {
            let tile = tile_width(width, columns);
            let gaps = TILE_GAP * u16::try_from(columns - 1).map_or(0.0, f32::from);
            let filled = tile * u16::try_from(columns).map_or(1.0, f32::from) + gaps;
            assert!(
                (filled - width).abs() <= f32::EPSILON,
                "{columns} columns fill {width}: {filled}"
            );
        }
        assert!(tile_width(0.0, 4).abs() <= f32::EPSILON);
        assert!(tile_width(-40.0, 2).abs() <= f32::EPSILON);
    }

    #[test]
    fn three_tile_grid_uses_three_columns_or_one_with_no_orphan_slot() {
        assert_eq!(welcome_columns_for(1200.0, 3), 3);
        assert_eq!(welcome_columns_for(THREE_COLUMNS_MIN_WIDTH, 3), 3);
        assert_eq!(welcome_columns_for(THREE_COLUMNS_MIN_WIDTH - 1.0, 3), 1);
        assert_eq!(welcome_columns_for(400.0, 3), 1);
        assert_eq!(welcome_columns_for(f32::NAN, 3), 1);
        assert_eq!(welcome_columns_for(1200.0, 0), 0);
        assert_eq!(welcome_columns_for(FOUR_COLUMNS_MIN_WIDTH, 4), 4);
    }
}
