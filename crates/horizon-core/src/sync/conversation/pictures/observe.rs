//! Observation of the pixel dimensions of one conversation picture file.

use horizon_conversation::AssetRef;

use crate::conversation_assets::{ConversationAssetRoots, open_resolved_asset};
use crate::picture::probe_dimensions_from_opened_file;

/// Open `asset` through the confined resolver and read its pixel dimensions from the header.
///
/// Uses the resolver, the allowed roots and the size limits that the home bytes server and the
/// desktop conversation view use. Each call opens the file again, so the result tells what the
/// asset names at the time of the call.
///
/// Returns `None` when the resolver refuses the asset, the file is missing, is too large, or
/// cannot be read, or the header does not give picture dimensions inside the picture limits.
pub(super) fn observe_picture_dimensions(asset: &AssetRef, roots: &ConversationAssetRoots) -> Option<[u32; 2]> {
    let opened = open_resolved_asset(asset, roots).ok()?;
    probe_dimensions_from_opened_file(opened.file, roots.max_bytes).ok()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::AtomicBool;

    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use tempfile::TempDir;

    use super::*;
    use crate::sync::conversation::pictures::encode::{PictureEncodeCache, resolve_and_encode_picture};

    fn encoded(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let rgba = DynamicImage::ImageRgba8(RgbaImage::from_pixel(width, height, Rgba([20, 120, 210, 255])));
        let picture = if format == ImageFormat::Jpeg {
            DynamicImage::ImageRgb8(rgba.into_rgb8())
        } else {
            rgba
        };
        let mut bytes = Cursor::new(Vec::new());
        picture.write_to(&mut bytes, format).expect("encode picture");
        bytes.into_inner()
    }

    /// The stamp comes from the header and the chunk dimensions come from the decode. This test
    /// proves that the two agree for each picture format that the bytes server can serve.
    #[test]
    fn header_dimensions_equal_served_original_dimensions_for_each_format() {
        let dir = TempDir::new().expect("dir");
        let roots = ConversationAssetRoots::for_panel(Some(dir.path().to_path_buf()));
        let formats = [
            ("pic.png", ImageFormat::Png),
            ("pic.jpg", ImageFormat::Jpeg),
            ("pic.gif", ImageFormat::Gif),
            ("pic.webp", ImageFormat::WebP),
            ("pic.bmp", ImageFormat::Bmp),
        ];
        let mut cache = PictureEncodeCache::default();
        for (name, format) in formats {
            std::fs::write(dir.path().join(name), encoded(37, 23, format)).expect("write picture");
            let asset = AssetRef::new(name);
            let observed = observe_picture_dimensions(&asset, &roots);
            let served = resolve_and_encode_picture(&asset, &roots, 0, &AtomicBool::new(false), &mut cache)
                .unwrap_or_else(|outcome| panic!("{name} must be served, got {outcome:?}"));
            assert_eq!(observed, Some([37, 23]), "header dimensions of {name}");
            assert_eq!(observed, Some(served.original_size), "header and decode of {name}");
        }
    }

    #[test]
    fn observation_gives_none_for_each_file_that_is_not_an_allowed_picture() {
        let dir = TempDir::new().expect("dir");
        let outside = TempDir::new().expect("outside");
        let roots = ConversationAssetRoots::for_panel(Some(dir.path().to_path_buf()));
        std::fs::write(dir.path().join("empty.png"), b"").expect("write empty");
        std::fs::write(dir.path().join("notes.png"), b"plain text, not a picture").expect("write text");
        let png = encoded(16, 16, ImageFormat::Png);
        std::fs::write(dir.path().join("cut.png"), &png[..20]).expect("write cut header");
        std::fs::create_dir(dir.path().join("folder.png")).expect("mkdir");
        std::fs::write(outside.path().join("secret.png"), &png).expect("write outside");
        std::fs::File::create(dir.path().join("huge.png"))
            .expect("create huge")
            .set_len(roots.max_bytes + 1)
            .expect("set_len huge");
        let outside_path = outside.path().join("secret.png").display().to_string();

        for name in [
            "missing.png",
            "empty.png",
            "notes.png",
            "cut.png",
            "folder.png",
            "huge.png",
            "../secret.png",
            outside_path.as_str(),
            "https://example.com/pic.png",
            "",
        ] {
            assert_eq!(
                observe_picture_dimensions(&AssetRef::new(name), &roots),
                None,
                "`{name}` must give no dimensions"
            );
        }
        // A picture that the roots do not allow gives no dimensions, also when the file is valid.
        std::fs::write(dir.path().join("chart.png"), &png).expect("write chart");
        assert_eq!(
            observe_picture_dimensions(&AssetRef::new("chart.png"), &roots),
            Some([16, 16])
        );
        assert_eq!(
            observe_picture_dimensions(&AssetRef::new("chart.png"), &ConversationAssetRoots::default()),
            None
        );
    }
}
