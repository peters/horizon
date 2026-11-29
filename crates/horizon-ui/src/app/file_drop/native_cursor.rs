//! Global screen-space cursor query for OS file-drop targeting on X11 and macOS.
//!
//! During an OS drag-and-drop, winit does not deliver `CursorMoved` events to
//! the drop target on X11 (XDND) or macOS (`draggingUpdated`), so egui's
//! pointer retains its pre-drag coordinates. Querying the native cursor while a
//! drag is active lets Horizon highlight and target the panel actually under
//! the pointer without requiring macOS Accessibility permissions.

/// Query the current global cursor position in screen (root-window)
/// coordinates. Returns `None` when the platform backend is unavailable.
#[must_use]
pub(super) fn cursor_position() -> Option<(i32, i32)> {
    platform::cursor_position()
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod platform {
    pub(super) fn cursor_position() -> Option<(i32, i32)> {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;

        let (conn, screen_num) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen_num)?.root;
        let reply = conn.query_pointer(root).ok()?.reply().ok()?;
        Some((i32::from(reply.root_x), i32::from(reply.root_y)))
    }
}

#[cfg(target_os = "macos")]
mod platform {
    fn screen_coordinate(value: f64) -> Option<i32> {
        if !value.is_finite() {
            return None;
        }

        let rounded = value.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX));
        #[allow(clippy::cast_possible_truncation)]
        {
            Some(rounded as i32)
        }
    }

    pub(super) fn cursor_position() -> Option<(i32, i32)> {
        use core_graphics::event::CGEvent;
        use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).ok()?;
        let event = CGEvent::new(source).ok()?;
        let point = event.location();
        Some((screen_coordinate(point.x)?, screen_coordinate(point.y)?))
    }

    #[cfg(test)]
    mod tests {
        use super::screen_coordinate;

        #[test]
        fn screen_coordinate_rounds_and_clamps_finite_values() {
            assert_eq!(screen_coordinate(12.6), Some(13));
            assert_eq!(screen_coordinate(-12.4), Some(-12));
            assert_eq!(screen_coordinate(f64::INFINITY), None);
            assert_eq!(screen_coordinate(f64::from(i32::MAX) + 512.0), Some(i32::MAX));
            assert_eq!(screen_coordinate(f64::from(i32::MIN) - 512.0), Some(i32::MIN));
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd", target_os = "macos")))]
mod platform {
    pub(super) fn cursor_position() -> Option<(i32, i32)> {
        None
    }
}
