use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use base64::Engine as _;
use browserctl_core::{BrowserButton, BrowserCommand, BrowserInput, BrowserKeyChord, BrowserModifiers};
use horizon_sync_protocol::{
    MAX_BROWSER_COORD, MAX_BROWSER_FRAME_DIM, MAX_BROWSER_FRAME_PIXELS, MAX_BROWSER_KEY_BYTES,
    MAX_BROWSER_PNG_B64_BYTES, MAX_BROWSER_TEXT_BYTES, SyncBrowserAction, SyncMouseButton, is_safe_browser_url,
};

#[derive(Clone)]
pub struct SyncedBrowserHandle {
    pub action_tx: mpsc::SyncSender<(String, SyncBrowserAction)>,
    pub writable: Arc<AtomicBool>,
}

type BrowserMap = Mutex<HashMap<String, SyncedBrowserHandle>>;

fn synced_browsers() -> &'static BrowserMap {
    static MAP: OnceLock<BrowserMap> = OnceLock::new();
    MAP.get_or_init(Mutex::default)
}

pub fn register_synced_browser(
    panel_local_id: &str,
    action_tx: mpsc::SyncSender<(String, SyncBrowserAction)>,
    writable: Arc<AtomicBool>,
) {
    synced_browsers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(panel_local_id.to_string(), SyncedBrowserHandle { action_tx, writable });
}

pub fn unregister_synced_browser(panel_local_id: &str) {
    synced_browsers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(panel_local_id);
}

#[must_use]
pub fn synced_browser_writable(panel_local_id: &str) -> Option<bool> {
    synced_browsers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(panel_local_id)
        .map(|entry| entry.writable.load(Ordering::Acquire))
}

#[must_use]
pub fn try_send_synced(panel_local_id: &str, command: &BrowserCommand) -> Option<bool> {
    let handle = synced_browsers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(panel_local_id)
        .cloned()?;
    if !handle.writable.load(Ordering::Acquire) {
        return Some(false);
    }
    let Some(action) = command_to_sync_action(command) else {
        return Some(true);
    };
    Some(handle.action_tx.try_send((panel_local_id.to_string(), action)).is_ok())
}

#[must_use]
pub fn command_to_sync_action(command: &BrowserCommand) -> Option<SyncBrowserAction> {
    match command {
        BrowserCommand::Navigate(url) => {
            is_safe_browser_url(url).then(|| SyncBrowserAction::Navigate { url: url.clone() })
        }
        BrowserCommand::Back => Some(SyncBrowserAction::Back),
        BrowserCommand::Forward => Some(SyncBrowserAction::Forward),
        BrowserCommand::Reload => Some(SyncBrowserAction::Reload),
        BrowserCommand::SetViewport { width, height } => {
            (*width > 0 && *height > 0 && *width <= MAX_BROWSER_FRAME_DIM && *height <= MAX_BROWSER_FRAME_DIM)
                .then_some(SyncBrowserAction::Resize {
                    width: *width,
                    height: *height,
                })
        }
        BrowserCommand::HandoffDone => Some(SyncBrowserAction::HandoffDone),
        BrowserCommand::Input(input) => match input {
            BrowserInput::MousePress { x, y, button, .. } => Some(SyncBrowserAction::PointerDown {
                x: clamp_coord_f32(*x)?,
                y: clamp_coord_f32(*y)?,
                button: to_sync_button(*button),
            }),
            BrowserInput::MouseMove { x, y, .. } => Some(SyncBrowserAction::PointerMove {
                x: clamp_coord_f32(*x)?,
                y: clamp_coord_f32(*y)?,
            }),
            BrowserInput::MouseRelease { x, y, button, .. } => Some(SyncBrowserAction::PointerUp {
                x: clamp_coord_f32(*x)?,
                y: clamp_coord_f32(*y)?,
                button: to_sync_button(*button),
            }),
            BrowserInput::Wheel {
                x, y, delta_x, delta_y, ..
            } => Some(SyncBrowserAction::Wheel {
                x: clamp_coord_f32(*x)?,
                y: clamp_coord_f32(*y)?,
                dx: clamp_coord_f32(*delta_x)?,
                dy: clamp_coord_f32(*delta_y)?,
            }),
            BrowserInput::InsertText { text } => {
                (text.len() <= MAX_BROWSER_TEXT_BYTES).then(|| SyncBrowserAction::Text { text: text.clone() })
            }
            BrowserInput::KeyDown { key, modifiers, .. } => {
                let formatted = format_key_chord(*key, *modifiers);
                (formatted.len() <= MAX_BROWSER_KEY_BYTES).then_some(SyncBrowserAction::Key { key: formatted })
            }
            BrowserInput::KeyUp { .. } => None,
        },
        BrowserCommand::Stop
        | BrowserCommand::DropFiles { .. }
        | BrowserCommand::Video { .. }
        | BrowserCommand::Orientation { .. }
        | BrowserCommand::NativeSelectChoose { .. }
        | BrowserCommand::NativeSelectDismiss => None,
    }
}

#[must_use]
pub fn sync_action_to_commands(action: &SyncBrowserAction) -> Vec<BrowserCommand> {
    match action {
        SyncBrowserAction::Navigate { url } => {
            if !is_safe_browser_url(url) {
                return Vec::new();
            }
            vec![BrowserCommand::Navigate(url.clone())]
        }
        SyncBrowserAction::Back => vec![BrowserCommand::Back],
        SyncBrowserAction::Forward => vec![BrowserCommand::Forward],
        SyncBrowserAction::Reload => vec![BrowserCommand::Reload],
        SyncBrowserAction::Resize { width, height } => {
            if *width == 0 || *height == 0 || *width > MAX_BROWSER_FRAME_DIM || *height > MAX_BROWSER_FRAME_DIM {
                return Vec::new();
            }
            vec![BrowserCommand::SetViewport {
                width: *width,
                height: *height,
            }]
        }
        SyncBrowserAction::HandoffDone => vec![BrowserCommand::HandoffDone],
        SyncBrowserAction::Text { text } => {
            if text.len() > MAX_BROWSER_TEXT_BYTES {
                return Vec::new();
            }
            vec![BrowserCommand::Input(BrowserInput::InsertText { text: text.clone() })]
        }
        SyncBrowserAction::Key { key } => key_chord_to_commands(key),
        pointer => pointer_action_to_commands(pointer),
    }
}

fn pointer_action_to_commands(action: &SyncBrowserAction) -> Vec<BrowserCommand> {
    match action {
        SyncBrowserAction::Click { x, y, button } if coords_valid(&[*x, *y]) => {
            let btn = from_sync_button(*button);
            vec![
                BrowserCommand::Input(BrowserInput::MousePress {
                    x: f64::from(*x),
                    y: f64::from(*y),
                    button: btn,
                    click_count: 1,
                    buttons: button_mask(btn),
                    modifiers: BrowserModifiers::none(),
                }),
                BrowserCommand::Input(BrowserInput::MouseRelease {
                    x: f64::from(*x),
                    y: f64::from(*y),
                    button: btn,
                    click_count: 1,
                    buttons: 0,
                    modifiers: BrowserModifiers::none(),
                }),
            ]
        }
        SyncBrowserAction::PointerDown { x, y, button } if coords_valid(&[*x, *y]) => {
            let btn = from_sync_button(*button);
            vec![BrowserCommand::Input(BrowserInput::MousePress {
                x: f64::from(*x),
                y: f64::from(*y),
                button: btn,
                click_count: 1,
                buttons: button_mask(btn),
                modifiers: BrowserModifiers::none(),
            })]
        }
        SyncBrowserAction::PointerMove { x, y } if coords_valid(&[*x, *y]) => {
            vec![BrowserCommand::Input(BrowserInput::MouseMove {
                x: f64::from(*x),
                y: f64::from(*y),
                buttons: 0,
                modifiers: BrowserModifiers::none(),
            })]
        }
        SyncBrowserAction::PointerUp { x, y, button } if coords_valid(&[*x, *y]) => {
            vec![BrowserCommand::Input(BrowserInput::MouseRelease {
                x: f64::from(*x),
                y: f64::from(*y),
                button: from_sync_button(*button),
                click_count: 1,
                buttons: 0,
                modifiers: BrowserModifiers::none(),
            })]
        }
        SyncBrowserAction::Wheel { x, y, dx, dy } if coords_valid(&[*x, *y, *dx, *dy]) => {
            vec![BrowserCommand::Input(BrowserInput::Wheel {
                x: f64::from(*x),
                y: f64::from(*y),
                delta_x: f64::from(*dx),
                delta_y: f64::from(*dy),
                modifiers: BrowserModifiers::none(),
            })]
        }
        _ => Vec::new(),
    }
}

fn key_chord_to_commands(key: &str) -> Vec<BrowserCommand> {
    if key.len() > MAX_BROWSER_KEY_BYTES {
        return Vec::new();
    }
    let Ok(chord) = BrowserKeyChord::parse(key) else {
        return Vec::new();
    };
    let text = match chord.key {
        browserctl_core::BrowserKey::Char(ch)
            if !chord.modifiers.ctrl && !chord.modifiers.meta && !chord.modifiers.alt =>
        {
            Some(ch.to_string())
        }
        _ => None,
    };
    vec![
        BrowserCommand::Input(BrowserInput::KeyDown {
            physical_key: Some(chord.key),
            key: chord.key,
            text: text.clone(),
            modifiers: chord.modifiers,
            repeat: false,
            edit_command: None,
        }),
        BrowserCommand::Input(BrowserInput::KeyUp {
            physical_key: Some(chord.key),
            key: chord.key,
            text,
            modifiers: chord.modifiers,
        }),
    ]
}

/// Encode bounded RGB24 pixels into a base64 PNG off the UI thread.
#[must_use]
pub fn encode_rgb_png_base64(width: u32, height: u32, rgb: &[u8]) -> Option<String> {
    if width == 0
        || height == 0
        || width > MAX_BROWSER_FRAME_DIM
        || height > MAX_BROWSER_FRAME_DIM
        || u64::from(width).saturating_mul(u64::from(height)) > MAX_BROWSER_FRAME_PIXELS
    {
        return None;
    }
    let expected = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(3)?;
    if expected == 0 || rgb.len() != expected {
        return None;
    }
    let mut out = Vec::with_capacity(expected / 4);
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(rgb).ok()?;
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(&out);
    (encoded.len() <= MAX_BROWSER_PNG_B64_BYTES).then_some(encoded)
}

/// Decode a bounded base64 PNG into tightly-packed RGB24 bytes off the UI thread,
/// verifying that PNG header dimensions match `(expected_width, expected_height)`.
#[must_use]
pub fn decode_png_base64_rgb(expected_width: u32, expected_height: u32, png_b64: &str) -> Option<Vec<u8>> {
    if expected_width == 0
        || expected_height == 0
        || expected_width > MAX_BROWSER_FRAME_DIM
        || expected_height > MAX_BROWSER_FRAME_DIM
        || png_b64.is_empty()
        || png_b64.len() > MAX_BROWSER_PNG_B64_BYTES
    {
        return None;
    }
    let pixels = u64::from(expected_width).checked_mul(u64::from(expected_height))?;
    if pixels > MAX_BROWSER_FRAME_PIXELS {
        return None;
    }
    let png_bytes = base64::engine::general_purpose::STANDARD.decode(png_b64).ok()?;
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if info.width != expected_width || info.height != expected_height {
        return None;
    }
    let max_buf = usize::try_from(pixels.checked_mul(4)?).ok()?;
    let buf_size = reader.output_buffer_size()?;
    if buf_size == 0 || buf_size > max_buf {
        return None;
    }
    let mut raw = vec![0u8; buf_size];
    let out_info = reader.next_frame(&mut raw).ok()?;
    let frame_bytes = &raw[..out_info.buffer_size()];
    let expected_rgb = usize::try_from(pixels.checked_mul(3)?).ok()?;

    match out_info.color_type {
        png::ColorType::Rgb => {
            if frame_bytes.len() != expected_rgb {
                return None;
            }
            raw.truncate(expected_rgb);
            Some(raw)
        }
        png::ColorType::Rgba => {
            let mut rgb = Vec::with_capacity(expected_rgb);
            for chunk in frame_bytes.as_chunks::<4>().0 {
                rgb.extend_from_slice(&chunk[..3]);
            }
            (rgb.len() == expected_rgb).then_some(rgb)
        }
        png::ColorType::Grayscale => {
            let mut rgb = Vec::with_capacity(expected_rgb);
            for &lum in frame_bytes {
                rgb.extend_from_slice(&[lum, lum, lum]);
            }
            (rgb.len() == expected_rgb).then_some(rgb)
        }
        png::ColorType::GrayscaleAlpha => {
            let mut rgb = Vec::with_capacity(expected_rgb);
            for chunk in frame_bytes.as_chunks::<2>().0 {
                let lum = chunk[0];
                rgb.extend_from_slice(&[lum, lum, lum]);
            }
            (rgb.len() == expected_rgb).then_some(rgb)
        }
        png::ColorType::Indexed => None,
    }
}

fn clamp_coord_f32(value: f64) -> Option<f32> {
    if !value.is_finite() {
        return None;
    }
    let clamped = value.clamp(-f64::from(MAX_BROWSER_COORD), f64::from(MAX_BROWSER_COORD));
    #[allow(clippy::cast_possible_truncation)]
    let converted = clamped as f32;
    converted.is_finite().then_some(converted)
}

fn coords_valid(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite() && v.abs() <= MAX_BROWSER_COORD)
}

const fn to_sync_button(button: BrowserButton) -> SyncMouseButton {
    match button {
        BrowserButton::Left => SyncMouseButton::Left,
        BrowserButton::Right => SyncMouseButton::Right,
        BrowserButton::Middle => SyncMouseButton::Middle,
    }
}

const fn from_sync_button(button: SyncMouseButton) -> BrowserButton {
    match button {
        SyncMouseButton::Left => BrowserButton::Left,
        SyncMouseButton::Right => BrowserButton::Right,
        SyncMouseButton::Middle => BrowserButton::Middle,
    }
}

const fn button_mask(button: BrowserButton) -> u32 {
    match button {
        BrowserButton::Left => 1,
        BrowserButton::Right => 2,
        BrowserButton::Middle => 4,
    }
}

fn format_key_chord(key: browserctl_core::BrowserKey, modifiers: BrowserModifiers) -> String {
    use browserctl_core::BrowserKey;
    let mut out = String::new();
    for (held, label) in [
        (modifiers.ctrl, "Control"),
        (modifiers.alt, "Alt"),
        (modifiers.meta, "Meta"),
        (modifiers.shift, "Shift"),
    ] {
        if held {
            out.push_str(label);
            out.push('+');
        }
    }
    match key {
        BrowserKey::Char(ch) => out.push(ch),
        BrowserKey::ArrowUp => out.push_str("ArrowUp"),
        BrowserKey::ArrowDown => out.push_str("ArrowDown"),
        BrowserKey::ArrowLeft => out.push_str("ArrowLeft"),
        BrowserKey::ArrowRight => out.push_str("ArrowRight"),
        BrowserKey::Tab => out.push_str("Tab"),
        BrowserKey::Escape => out.push_str("Escape"),
        BrowserKey::Space => out.push_str("Space"),
        BrowserKey::Backspace => out.push_str("Backspace"),
        BrowserKey::Delete => out.push_str("Delete"),
        BrowserKey::Home => out.push_str("Home"),
        BrowserKey::End => out.push_str("End"),
        BrowserKey::PageUp => out.push_str("PageUp"),
        BrowserKey::PageDown => out.push_str("PageDown"),
        BrowserKey::Insert => out.push_str("Insert"),
        _ => out.push_str("Enter"),
    }
    out
}
