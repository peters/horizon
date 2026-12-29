use std::io::Cursor;

use image::{ImageFormat, Rgba, RgbaImage};

mod kept;
mod panel_sources;
mod places;
mod property;
mod resolve;
mod worker;

pub(super) fn make_png(width: u32, height: u32) -> Vec<u8> {
    let img = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(width, height, Rgba([40, 120, 220, 255])));
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).expect("encode png");
    buf.into_inner()
}
