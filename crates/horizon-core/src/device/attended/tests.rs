use super::*;

#[test]
fn bounded_input_and_hex_only_text() {
    use DeviceInputCommand::{Key, Pointer, Scroll, Text};
    for command in [
        Key { keysym: 0, down: true },
        Key {
            keysym: u32::MAX,
            down: true,
        },
        Pointer {
            x: 0,
            y: 0,
            button_mask: 128,
        },
        Scroll {
            x: 0,
            y: 0,
            delta_x: i32::MIN,
            delta_y: 1,
        },
        Text(String::new()),
        Text("x".repeat(4097)),
        Text("a\0b".into()),
    ] {
        assert!(!protocol::valid(&command, (2, 1)));
    }
    let text = Text("ø\nstop".into());
    assert!(protocol::valid(&text, (2, 1)));
    let mut buffer = Vec::new();
    protocol::encode_input(&mut buffer, &text).expect("text command");
    assert_eq!(buffer, b"text c3b80a73746f70\n");
}

#[test]
fn sync_direct_desktop_jpeg_requires_exact_bounded_dimensions() {
    let image = turbojpeg::Image {
        pixels: &[255, 0, 0, 255, 0, 0][..],
        width: 2,
        height: 1,
        pitch: 6,
        format: turbojpeg::PixelFormat::RGB,
    };
    let encoded = turbojpeg::compress(image, 95, turbojpeg::Subsamp::None).expect("synthetic JPEG");
    let mut decoder = protocol::Decoder::new().expect("decoder");
    for (width, height) in [(0, 1), (2, 0), (3, 1), (2, 2), (3841, 1), (2, 2161)] {
        assert!(decoder.decode(width, height, &encoded).is_err());
    }
    assert!(decoder.decode(2, 1, &[]).is_err());
    assert!(decoder.decode(2, 1, b"invalid").is_err());
    assert_eq!(decoder.decode(2, 1, &encoded).expect("valid image").len(), 8);
}
