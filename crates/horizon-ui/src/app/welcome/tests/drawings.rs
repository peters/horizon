//! The drawings of the tiles, on a window that changes size.

use egui::Context;

use super::tiles_app;
use super::{frame_shapes_at, painted_drawings, tile_rects};

const SIZES: [[f32; 2]; 6] = [
    [1600.0, 1000.0],
    [2560.0, 1300.0],
    [1280.0, 800.0],
    [1000.0, 700.0],
    [800.0, 600.0],
    [1600.0, 1000.0],
];

#[test]
fn the_drawing_of_a_tile_stands_in_the_band_of_its_tile_after_a_resize() {
    let (_temp, mut app) = tiles_app();
    let ctx = Context::default();

    for size in SIZES {
        let shapes = frame_shapes_at(&ctx, &mut app, size);
        let tiles = tile_rects(&shapes);
        let drawings = painted_drawings(&shapes);
        assert!(
            drawings.is_empty() || drawings.len() == tiles.len(),
            "the page draws one drawing per tile at {size:?}, or none: {} drawings, {} tiles",
            drawings.len(),
            tiles.len()
        );
        for (tile, drawing) in tiles.iter().zip(drawings.iter()) {
            let inner = tile.shrink(super::TILE_PAD);
            assert!((drawing.band.min.x - inner.min.x).abs() < 0.6);
            assert!((drawing.band.min.y - inner.min.y).abs() < 0.6);
            assert!((drawing.band.width() - inner.width()).abs() < 0.6);
            assert!(tile.expand(0.6).contains_rect(drawing.bounds));
            assert!(drawing.band.expand(0.6).contains_rect(drawing.bounds));
        }
    }
}
