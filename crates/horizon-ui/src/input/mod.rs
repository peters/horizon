mod functional_key;
mod ime_commit;
mod keyboard;
mod mouse;
#[cfg(target_os = "linux")]
mod native_files;
mod sequence;
mod terminal_local;
mod winit_keyboard;

pub use functional_key::KittyFunctionalKey;
pub(crate) use ime_commit::ImeCommitNormalizer;
pub use keyboard::{
    ExtraModifiers, KeyEventContext, KeyIdentity, KeyTranslation, paste_bytes, should_defer_textual_key,
    translate_functional_key_event, translate_key_event_with_physical, translate_text_event,
};
pub use mouse::{WheelAction, mouse_button_report, mouse_motion_report, wheel_action};
pub(crate) use terminal_local::{TerminalLocalCommand, terminal_local_command};
pub(crate) use winit_keyboard::{FrameKeyEvent, ObservedKeyboardInputs, TerminalInputEvent, terminal_input_events};

#[derive(Clone, Copy)]
pub struct GridPoint {
    pub line: usize,
    pub column: usize,
}

#[derive(Clone, Copy, Default)]
pub struct PointerButtons {
    pub primary: bool,
    pub middle: bool,
    pub secondary: bool,
}

#[cfg(test)]
mod tests {
    use super::{
        GridPoint, PointerButtons, WheelAction, mouse_button_report, mouse_motion_report, paste_bytes,
        translate_key_event_with_physical, translate_text_event, wheel_action,
    };
    use alacritty_terminal::term::TermMode;
    use egui::{Key, Modifiers, MouseWheelUnit, PointerButton, Vec2};

    fn translate_key_event(
        key: Key,
        pressed: bool,
        repeat: bool,
        modifiers: Modifiers,
        mode: TermMode,
    ) -> Option<super::KeyTranslation> {
        translate_key_event_with_physical(
            super::KeyIdentity::new(key, None, None),
            super::KeyEventContext::new(pressed, repeat, modifiers, mode),
        )
    }

    #[test]
    fn app_cursor_mode_uses_ss3_sequences() {
        let translation =
            translate_key_event(Key::ArrowUp, true, false, Modifiers::NONE, TermMode::APP_CURSOR).expect("up");

        assert_eq!(translation.bytes, b"\x1bOA");
    }

    #[test]
    fn ctrl_letter_maps_to_control_code() {
        let translation = translate_key_event(Key::C, true, false, Modifiers::CTRL, TermMode::NONE).expect("ctrl-c");

        assert_eq!(translation.bytes, vec![3]);
    }

    #[test]
    fn kitty_escape_uses_csi_u_sequence() {
        let translation = translate_key_event(
            Key::Escape,
            true,
            false,
            Modifiers::NONE,
            TermMode::DISAMBIGUATE_ESC_CODES,
        )
        .expect("kitty escape");

        assert_eq!(translation.bytes, b"\x1b[27u");
    }

    #[test]
    fn bracketed_paste_filters_escape_and_ctrl_c() {
        let bytes = paste_bytes("hi\x1bthere\x03", TermMode::BRACKETED_PASTE, true);

        assert_eq!(bytes, b"\x1b[200~hithere\x1b[201~");
    }

    #[test]
    fn sgr_mouse_reports_button_release() {
        let bytes = mouse_button_report(
            PointerButton::Primary,
            false,
            Modifiers::NONE,
            TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE,
            GridPoint { line: 3, column: 8 },
        )
        .expect("mouse release");

        assert_eq!(bytes, b"\x1b[<0;9;4m");
    }

    #[test]
    fn legacy_mouse_release_clamps_to_the_protocol_edge() {
        for (mode, edge) in [
            (TermMode::MOUSE_REPORT_CLICK, 222),
            (TermMode::MOUSE_REPORT_CLICK | TermMode::UTF8_MOUSE, 2014),
        ] {
            let far = GridPoint {
                line: 10_000,
                column: 10_000,
            };
            let edge = GridPoint {
                line: edge,
                column: edge,
            };

            assert_eq!(
                mouse_button_report(PointerButton::Primary, false, Modifiers::NONE, mode, far),
                mouse_button_report(PointerButton::Primary, false, Modifiers::NONE, mode, edge),
            );
            assert_eq!(
                mouse_button_report(PointerButton::Primary, true, Modifiers::NONE, mode, far),
                Some(Vec::new()),
            );
        }
    }

    #[test]
    fn wheel_uses_mouse_reporting_when_enabled() {
        let action = wheel_action(
            Vec2::new(0.0, 12.0),
            MouseWheelUnit::Point,
            Vec2::new(8.0, 12.0),
            Modifiers::NONE,
            TermMode::MOUSE_REPORT_CLICK,
            GridPoint { line: 1, column: 1 },
            false,
        )
        .expect("wheel action");

        assert_eq!(action, WheelAction::Pty(b"\x1b[M`\"\"".to_vec()));
    }

    #[test]
    fn wheel_falls_back_to_scrollback_without_mouse_mode() {
        let action = wheel_action(
            Vec2::new(0.0, 32.0),
            MouseWheelUnit::Point,
            Vec2::new(8.0, 16.0),
            Modifiers::NONE,
            TermMode::NONE,
            GridPoint { line: 0, column: 0 },
            false,
        )
        .expect("scrollback");

        assert_eq!(action, WheelAction::Scrollback(2));
    }

    #[test]
    fn wheel_table_covers_mouse_and_alt_scroll_horizontal_overflow() {
        let cell = Vec2::new(4.0, 8.0);
        let point = GridPoint { line: 3, column: 45 };
        let mouse_sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        let alt_scroll = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        let run = |dx: f32, dy: f32, modifiers: Modifiers, mode: TermMode, has_h: bool| {
            wheel_action(
                Vec2::new(dx, dy),
                MouseWheelUnit::Line,
                cell,
                modifiers,
                mode,
                point,
                has_h,
            )
        };

        // Mouse reporting (no Shift): program gets both axes even when H is true, with scrolled point.
        assert_eq!(
            run(-1.0, 1.0, Modifiers::NONE, mouse_sgr, true),
            Some(WheelAction::Pty(b"\x1b[<64;46;4M\x1b[<67;46;4M".to_vec())),
        );

        // Alternate screen + alternate scroll (no Shift): vertical -> arrows; horizontal -> columns when H, arrows when !H.
        assert_eq!(
            run(0.0, 1.0, Modifiers::NONE, alt_scroll, true),
            Some(WheelAction::Pty(b"\x1bOA".to_vec())),
        );
        assert_eq!(
            run(-2.0, 0.0, Modifiers::NONE, alt_scroll, true),
            Some(WheelAction::HorizontalColumns(2)),
        );
        assert_eq!(
            run(-2.0, 0.0, Modifiers::NONE, alt_scroll, false),
            Some(WheelAction::Pty(b"\x1bOC\x1bOC".to_vec())),
        );
        assert_eq!(
            run(-1.0, 1.0, Modifiers::NONE, alt_scroll, true),
            Some(WheelAction::PtyAndHorizontal {
                pty: b"\x1bOA".to_vec(),
                columns: 1,
            }),
        );

        // Shift + wheel under mouse reporting or alternate scroll: vertical -> local scrollback bypass;
        // native horizontal -> view columns when H, None when !H.
        for mode in [mouse_sgr, alt_scroll] {
            assert_eq!(
                run(0.0, 2.0, Modifiers::SHIFT, mode, true),
                Some(WheelAction::Scrollback(2)),
            );
            assert_eq!(
                run(-3.0, 0.0, Modifiers::SHIFT, mode, true),
                Some(WheelAction::HorizontalColumns(3)),
            );
            assert_eq!(run(-3.0, 0.0, Modifiers::SHIFT, mode, false), None);
        }
    }

    #[test]
    fn wheel_table_covers_plain_and_shift_horizontal_overflow() {
        let cell = Vec2::new(4.0, 8.0);
        let point = GridPoint { line: 3, column: 45 };

        // Shift + vertical-only outside mouse/alt-scroll: columns when H, scrollback when !H.
        assert_eq!(
            wheel_action(
                Vec2::new(0.0, -3.0),
                MouseWheelUnit::Line,
                cell,
                Modifiers::SHIFT,
                TermMode::NONE,
                point,
                true
            ),
            Some(WheelAction::HorizontalColumns(3)),
        );
        assert_eq!(
            wheel_action(
                Vec2::new(0.0, 2.0),
                MouseWheelUnit::Line,
                cell,
                Modifiers::SHIFT,
                TermMode::NONE,
                point,
                true
            ),
            Some(WheelAction::HorizontalColumns(-2)),
        );
        assert_eq!(
            wheel_action(
                Vec2::new(0.0, 2.0),
                MouseWheelUnit::Line,
                cell,
                Modifiers::SHIFT,
                TermMode::NONE,
                point,
                false
            ),
            Some(WheelAction::Scrollback(2)),
        );

        // Native horizontal delta (macOS Shift+wheel or trackpad swipe): columns when H, None when !H.
        assert_eq!(
            wheel_action(
                Vec2::new(-12.0, 0.0),
                MouseWheelUnit::Point,
                cell,
                Modifiers::NONE,
                TermMode::NONE,
                point,
                true
            ),
            Some(WheelAction::HorizontalColumns(3)),
        );
        assert_eq!(
            wheel_action(
                Vec2::new(8.0, 0.0),
                MouseWheelUnit::Point,
                cell,
                Modifiers::SHIFT,
                TermMode::NONE,
                point,
                true
            ),
            Some(WheelAction::HorizontalColumns(-2)),
        );
        assert_eq!(
            wheel_action(
                Vec2::new(-12.0, 0.0),
                MouseWheelUnit::Point,
                cell,
                Modifiers::NONE,
                TermMode::NONE,
                point,
                false
            ),
            None,
        );

        // Diagonal trackpad swipe when H moves both axes.
        assert_eq!(
            wheel_action(
                Vec2::new(-8.0, 16.0),
                MouseWheelUnit::Point,
                cell,
                Modifiers::NONE,
                TermMode::NONE,
                point,
                true
            ),
            Some(WheelAction::ScrollBoth { lines: 2, columns: 2 }),
        );
    }

    #[test]
    fn mouse_motion_uses_drag_report_codes() {
        let bytes = mouse_motion_report(
            PointerButtons {
                primary: true,
                middle: false,
                secondary: false,
            },
            Modifiers::NONE,
            TermMode::MOUSE_DRAG,
            GridPoint { line: 0, column: 0 },
        )
        .expect("drag motion");

        assert_eq!(bytes, b"\x1b[M@!!");
    }

    #[test]
    fn home_end_produce_correct_sequences_in_normal_mode() {
        let home = translate_key_event(Key::Home, true, false, Modifiers::NONE, TermMode::NONE)
            .expect("Home should produce a sequence");
        assert_eq!(home.bytes, b"\x1b[H", "Home in normal mode");

        let end = translate_key_event(Key::End, true, false, Modifiers::NONE, TermMode::NONE)
            .expect("End should produce a sequence");
        assert_eq!(end.bytes, b"\x1b[F", "End in normal mode");
    }

    #[test]
    fn home_end_use_ss3_in_app_cursor_mode() {
        let home = translate_key_event(Key::Home, true, false, Modifiers::NONE, TermMode::APP_CURSOR)
            .expect("Home app-cursor");
        assert_eq!(home.bytes, b"\x1bOH");

        let end =
            translate_key_event(Key::End, true, false, Modifiers::NONE, TermMode::APP_CURSOR).expect("End app-cursor");
        assert_eq!(end.bytes, b"\x1bOF");
    }

    /// Regression: the kitty keyboard protocol only carries the explicit key
    /// number "1" when modifiers, an event type, or associated text are
    /// present. Unmodified Home/End must therefore be plain `CSI H` / `CSI F`
    /// (like the arrow keys), because spec-conformant parsers such as pi-tui
    /// match `CSI H` but not the non-standard `CSI 1 H`.
    #[test]
    fn home_end_omit_key_number_without_modifiers_in_kitty_mode() {
        let home = translate_key_event(
            Key::Home,
            true,
            false,
            Modifiers::NONE,
            TermMode::DISAMBIGUATE_ESC_CODES,
        )
        .expect("Home kitty");
        assert_eq!(home.bytes, b"\x1b[H", "unmodified Home must be CSI H in kitty mode");

        let end = translate_key_event(Key::End, true, false, Modifiers::NONE, TermMode::DISAMBIGUATE_ESC_CODES)
            .expect("End kitty");
        assert_eq!(end.bytes, b"\x1b[F", "unmodified End must be CSI F in kitty mode");
    }

    #[test]
    fn home_end_keep_key_number_with_modifiers_in_kitty_mode() {
        let home = translate_key_event(
            Key::Home,
            true,
            false,
            Modifiers::SHIFT,
            TermMode::DISAMBIGUATE_ESC_CODES,
        )
        .expect("shift Home kitty");
        assert_eq!(home.bytes, b"\x1b[1;2H", "shift+Home must be CSI 1;2 H in kitty mode");

        let end = translate_key_event(
            Key::End,
            true,
            false,
            Modifiers::SHIFT,
            TermMode::DISAMBIGUATE_ESC_CODES,
        )
        .expect("shift End kitty");
        assert_eq!(end.bytes, b"\x1b[1;2F", "shift+End must be CSI 1;2 F in kitty mode");
    }

    #[test]
    fn navigation_keys_produce_correct_csi_sequences() {
        let page_up = translate_key_event(Key::PageUp, true, false, Modifiers::NONE, TermMode::NONE).expect("PageUp");
        assert_eq!(page_up.bytes, b"\x1b[5~");

        let page_down =
            translate_key_event(Key::PageDown, true, false, Modifiers::NONE, TermMode::NONE).expect("PageDown");
        assert_eq!(page_down.bytes, b"\x1b[6~");

        let insert = translate_key_event(Key::Insert, true, false, Modifiers::NONE, TermMode::NONE).expect("Insert");
        assert_eq!(insert.bytes, b"\x1b[2~");

        let delete = translate_key_event(Key::Delete, true, false, Modifiers::NONE, TermMode::NONE).expect("Delete");
        assert_eq!(delete.bytes, b"\x1b[3~");
    }

    #[test]
    fn legacy_c0_keys_match_expected_sequences() {
        let cases: [(&str, Key, Modifiers, &[u8]); 14] = [
            ("shift enter", Key::Enter, Modifiers::SHIFT, b"\r"),
            ("alt enter", Key::Enter, Modifiers::ALT, b"\x1b\r"),
            (
                "alt shift enter",
                Key::Enter,
                Modifiers::ALT | Modifiers::SHIFT,
                b"\x1b\r",
            ),
            ("shift escape", Key::Escape, Modifiers::SHIFT, b"\x1b"),
            ("ctrl escape", Key::Escape, Modifiers::CTRL, b"\x1b"),
            ("alt escape", Key::Escape, Modifiers::ALT, b"\x1b\x1b"),
            ("shift backspace", Key::Backspace, Modifiers::SHIFT, b"\x7f"),
            ("ctrl backspace", Key::Backspace, Modifiers::CTRL, b"\x08"),
            ("alt backspace", Key::Backspace, Modifiers::ALT, b"\x1b\x7f"),
            (
                "ctrl alt backspace",
                Key::Backspace,
                Modifiers::CTRL | Modifiers::ALT,
                b"\x1b\x08",
            ),
            ("ctrl tab", Key::Tab, Modifiers::CTRL, b"\t"),
            ("shift tab", Key::Tab, Modifiers::SHIFT, b"\x1b[Z"),
            (
                "ctrl shift tab",
                Key::Tab,
                Modifiers::CTRL | Modifiers::SHIFT,
                b"\x1b[Z",
            ),
            (
                "alt shift tab",
                Key::Tab,
                Modifiers::ALT | Modifiers::SHIFT,
                b"\x1b\x1b[Z",
            ),
        ];

        for (name, key, modifiers, expected) in cases {
            let translation =
                translate_key_event(key, true, false, modifiers, TermMode::NONE).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(translation.bytes, expected, "{name}");
        }
    }

    #[test]
    fn kitty_shift_enter_remains_modifier_aware() {
        let translation = translate_key_event(
            Key::Enter,
            true,
            false,
            Modifiers::SHIFT,
            TermMode::DISAMBIGUATE_ESC_CODES,
        )
        .expect("kitty shift enter");

        assert_eq!(translation.bytes, b"\x1b[13;2u");
    }

    #[test]
    fn printable_space_stays_on_text_path_without_report_all_keys() {
        let key_translation = translate_key_event(
            Key::Space,
            true,
            false,
            Modifiers::NONE,
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALTERNATE_KEYS,
        );
        assert!(
            key_translation.is_none(),
            "space key press should defer to the text event"
        );

        let text_translation = translate_text_event(
            super::KeyIdentity::new(Key::Space, Some(Key::Space), Some(" ")),
            " ",
            super::KeyEventContext::new(
                true,
                false,
                Modifiers::NONE,
                TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALTERNATE_KEYS,
            ),
        );
        assert!(
            text_translation.is_none(),
            "space text should stay on the raw text path"
        );
    }

    #[test]
    fn printable_space_uses_kitty_sequence_when_report_all_keys_is_enabled() {
        let translation = translate_key_event(
            Key::Space,
            true,
            false,
            Modifiers::NONE,
            TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALTERNATE_KEYS | TermMode::REPORT_ALL_KEYS_AS_ESC,
        )
        .expect("space with report-all");

        assert_eq!(translation.bytes, b"\x1b[32u");
    }

    /// Regression: `AltGr` is reported by winit as Alt. When typing @
    /// via `AltGr+2`, `translate_key_event` must NOT produce an alt-prefixed
    /// sequence for Num2, because the actual character (@) arrives as a
    /// separate Text event. The deferred-alt logic in
    /// `handle_terminal_keyboard_input` handles the mismatch, but
    /// `translate_key_event` itself must return None for Shift+Num2 so
    /// unshifted symbols don't leak through.
    #[test]
    fn altgr_character_keys_do_not_produce_alt_sequence_with_shift() {
        // Shift+Num2 (how @ is typed on US layout) must not produce bytes.
        let result = translate_key_event(Key::Num2, true, false, Modifiers::SHIFT, TermMode::NONE);
        assert!(
            result.is_none(),
            "Shift+Num2 must not produce bytes (text event handles @)"
        );
    }

    #[test]
    fn printable_shifted_symbol_stays_on_text_path_without_report_all_keys() {
        let translation = translate_text_event(
            super::KeyIdentity::new(Key::Num2, Some(Key::Num2), Some("2")),
            "@",
            super::KeyEventContext::new(
                true,
                false,
                Modifiers::SHIFT,
                TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALTERNATE_KEYS,
            ),
        );

        assert!(translation.is_none(), "shifted symbols should stay on the text path");
    }

    #[test]
    fn printable_altgr_symbol_stays_on_text_path_without_report_all_keys() {
        let translation = translate_text_event(
            super::KeyIdentity::new(Key::Num2, Some(Key::Num2), Some("2")),
            "@",
            super::KeyEventContext::new(
                true,
                false,
                Modifiers::ALT,
                TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALTERNATE_KEYS | TermMode::REPORT_ASSOCIATED_TEXT,
            ),
        );

        assert!(translation.is_none(), "AltGr text should stay on the text path");
    }

    #[test]
    fn printable_international_text_stays_on_text_path_without_report_all_keys() {
        let translation = translate_text_event(
            super::KeyIdentity::new(Key::OpenBracket, Some(Key::OpenBracket), Some("å")),
            "å",
            super::KeyEventContext::new(
                true,
                false,
                Modifiers::NONE,
                TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALTERNATE_KEYS,
            ),
        );

        assert!(
            translation.is_none(),
            "plain international text should stay on the text path"
        );
    }

    #[test]
    fn printable_text_uses_kitty_sequences_when_report_all_keys_is_enabled() {
        let translation = translate_text_event(
            super::KeyIdentity::new(Key::OpenBracket, Some(Key::OpenBracket), Some("å")),
            "Å",
            super::KeyEventContext::new(
                true,
                false,
                Modifiers::SHIFT,
                TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALTERNATE_KEYS | TermMode::REPORT_ALL_KEYS_AS_ESC,
            ),
        )
        .expect("shifted international text");

        assert_eq!(translation.bytes, b"\x1b[229:197:91;2u");
    }

    #[test]
    fn printable_layout_cases_stay_on_text_path_without_report_all_keys() {
        type LayoutCase<'a> = (&'a str, Key, &'a str, &'a str, Modifiers);

        let cases: [LayoutCase<'_>; 10] = [
            ("norwegian æ", Key::Quote, "æ", "æ", Modifiers::NONE),
            ("norwegian Æ", Key::Quote, "æ", "Æ", Modifiers::SHIFT),
            ("norwegian ø", Key::Semicolon, "ø", "ø", Modifiers::NONE),
            ("norwegian Ø", Key::Semicolon, "ø", "Ø", Modifiers::SHIFT),
            ("swedish ä", Key::Quote, "ä", "ä", Modifiers::NONE),
            ("swedish Ä", Key::Quote, "ä", "Ä", Modifiers::SHIFT),
            ("swedish ö", Key::Semicolon, "ö", "ö", Modifiers::NONE),
            ("swedish Ö", Key::Semicolon, "ö", "Ö", Modifiers::SHIFT),
            ("us semicolon", Key::Semicolon, ";", ";", Modifiers::NONE),
            ("us colon", Key::Semicolon, ";", ":", Modifiers::SHIFT),
        ];

        for (name, key, unshifted, text, modifiers) in cases {
            let translation = translate_text_event(
                super::KeyIdentity::new(key, Some(key), Some(unshifted)),
                text,
                super::KeyEventContext::new(
                    true,
                    false,
                    modifiers,
                    TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALTERNATE_KEYS,
                ),
            );

            assert!(translation.is_none(), "{name}");
        }
    }

    type KittyConformanceCase<'a> = (
        &'a str,
        super::KeyIdentity<'a>,
        Modifiers,
        super::ExtraModifiers,
        TermMode,
        bool,
        &'a [u8],
    );

    fn assert_kitty_conformance(cases: &[KittyConformanceCase<'_>]) {
        for &(name, identity, modifiers, extra, mode, pressed, expected) in cases {
            let translation = translate_key_event_with_physical(
                identity,
                super::KeyEventContext::new(pressed, false, modifiers, mode).with_extra_modifiers(extra),
            )
            .unwrap_or_else(|| panic!("expected bytes for {name}"));
            assert_eq!(translation.bytes, expected, "{name}");
        }
    }

    #[test]
    fn kitty_keyboard_protocol_conformance_table() {
        let dis = TermMode::DISAMBIGUATE_ESC_CODES;
        let none = super::ExtraModifiers::default();
        let sup = super::ExtraModifiers {
            super_key: true,
            ..none
        };
        let all_mod = super::ExtraModifiers {
            super_key: true,
            hyper: true,
            meta: true,
            caps_lock: true,
            num_lock: true,
        };
        let id = |key, text| super::KeyIdentity::new(key, Some(key), text);

        assert_kitty_conformance(&[
            (
                "Esc",
                id(Key::Escape, None),
                Modifiers::NONE,
                none,
                dis,
                true,
                b"\x1b[27u",
            ),
            ("Enter", id(Key::Enter, None), Modifiers::NONE, none, dis, true, b"\r"),
            ("Tab", id(Key::Tab, None), Modifiers::NONE, none, dis, true, b"\t"),
            (
                "Shift+Tab",
                id(Key::Tab, None),
                Modifiers::SHIFT,
                none,
                dis,
                true,
                b"\x1b[9;2u",
            ),
            (
                "Backspace",
                id(Key::Backspace, None),
                Modifiers::NONE,
                none,
                dis,
                true,
                b"\x7f",
            ),
            (
                "Ctrl+C",
                id(Key::C, Some("c")),
                Modifiers::CTRL,
                none,
                dis,
                true,
                b"\x1b[99;5u",
            ),
            (
                "macOS Command+A -> Super",
                id(Key::A, Some("a")),
                Modifiers::MAC_CMD | Modifiers::COMMAND,
                none,
                dis,
                true,
                b"\x1b[97;9u",
            ),
            (
                "Linux Super+A -> Super",
                id(Key::A, Some("a")),
                Modifiers::NONE,
                sup,
                dis,
                true,
                b"\x1b[97;9u",
            ),
            (
                "macOS Ctrl+Command+A -> Control|Super",
                id(Key::A, Some("a")),
                Modifiers::CTRL | Modifiers::MAC_CMD | Modifiers::COMMAND,
                none,
                dis,
                true,
                b"\x1b[97;13u",
            ),
            (
                "All 8 modifier bits -> 256",
                id(Key::A, Some("a")),
                Modifiers::SHIFT | Modifiers::ALT | Modifiers::CTRL,
                all_mod,
                dis,
                true,
                b"\x1b[97;256u",
            ),
        ]);
    }

    #[test]
    fn kitty_enter_tab_and_backspace_keep_legacy_bytes_until_all_keys_are_reported() {
        let dis = TermMode::DISAMBIGUATE_ESC_CODES;
        let events = dis | TermMode::REPORT_EVENT_TYPES;
        let none = super::ExtraModifiers::default();
        let locks = super::ExtraModifiers {
            caps_lock: true,
            num_lock: true,
            ..none
        };
        let sup = super::ExtraModifiers {
            super_key: true,
            ..none
        };
        let id = |key| super::KeyIdentity::new(key, Some(key), None);

        assert_kitty_conformance(&[
            (
                "Enter with lock keys",
                id(Key::Enter),
                Modifiers::NONE,
                locks,
                dis,
                true,
                b"\r",
            ),
            (
                "Enter with event types",
                id(Key::Enter),
                Modifiers::NONE,
                none,
                events,
                true,
                b"\r",
            ),
            (
                "Ctrl+Enter",
                id(Key::Enter),
                Modifiers::CTRL,
                none,
                dis,
                true,
                b"\x1b[13;5u",
            ),
            (
                "Shift+Enter",
                id(Key::Enter),
                Modifiers::SHIFT,
                none,
                dis,
                true,
                b"\x1b[13;2u",
            ),
            (
                "Alt+Backspace",
                id(Key::Backspace),
                Modifiers::ALT,
                none,
                dis,
                true,
                b"\x1b[127;3u",
            ),
            ("Super+Tab", id(Key::Tab), Modifiers::NONE, sup, dis, true, b"\x1b[9;9u"),
            (
                "Keypad Enter",
                super::KeyIdentity::new(Key::Enter, Some(Key::Enter), None)
                    .with_functional_key(Some(super::KittyFunctionalKey::KpEnter)),
                Modifiers::NONE,
                none,
                dis,
                true,
                b"\x1b[57414u",
            ),
        ]);
        let keypad_enter_release = translate_key_event_with_physical(
            super::KeyIdentity::new(Key::Enter, Some(Key::Enter), None)
                .with_functional_key(Some(super::KittyFunctionalKey::KpEnter)),
            super::KeyEventContext::new(false, false, Modifiers::NONE, events),
        )
        .map(|translation| translation.bytes);
        assert_eq!(keypad_enter_release.as_deref(), Some(&b"\x1b[57414;1:3u"[..]));
    }

    #[test]
    fn kitty_report_all_keys_sends_enter_tab_and_backspace_as_csi_u() {
        let all = TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALL_KEYS_AS_ESC;
        let none = super::ExtraModifiers::default();
        let id = |key| super::KeyIdentity::new(key, Some(key), None);

        assert_kitty_conformance(&[
            (
                "Enter, all keys",
                id(Key::Enter),
                Modifiers::NONE,
                none,
                all,
                true,
                b"\x1b[13u",
            ),
            (
                "Tab, all keys",
                id(Key::Tab),
                Modifiers::NONE,
                none,
                all,
                true,
                b"\x1b[9u",
            ),
            (
                "Backspace, all keys",
                id(Key::Backspace),
                Modifiers::NONE,
                none,
                all,
                true,
                b"\x1b[127u",
            ),
            (
                "Enter release, all keys",
                id(Key::Enter),
                Modifiers::NONE,
                none,
                all | TermMode::REPORT_EVENT_TYPES,
                false,
                b"\x1b[13;1:3u",
            ),
        ]);
    }

    #[test]
    fn kitty_reports_no_release_of_enter_tab_or_backspace_without_report_all_keys() {
        let events = TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_EVENT_TYPES;
        for key in [Key::Enter, Key::Tab, Key::Backspace] {
            for modifiers in [Modifiers::NONE, Modifiers::CTRL] {
                let release = translate_key_event_with_physical(
                    super::KeyIdentity::new(key, Some(key), None),
                    super::KeyEventContext::new(false, false, modifiers, events),
                );
                assert!(
                    release.is_none(),
                    "{key:?} release with {modifiers:?} must not be reported"
                );
            }
        }
    }

    #[test]
    fn kitty_keyboard_protocol_keypad_and_remapped_conformance_table() {
        let dis = TermMode::DISAMBIGUATE_ESC_CODES;
        let all = TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALL_KEYS_AS_ESC;
        let none = super::ExtraModifiers::default();
        let id = |key, text| super::KeyIdentity::new(key, Some(key), text);
        let kp = |key, text, fk| id(key, text).with_functional_key(Some(fk));

        assert_kitty_conformance(&[
            (
                "Keypad 0",
                kp(Key::Num0, Some("0"), super::KittyFunctionalKey::Kp0),
                Modifiers::NONE,
                none,
                dis,
                true,
                b"\x1b[57399u",
            ),
            (
                "Ctrl+Keypad Enter",
                kp(Key::Enter, None, super::KittyFunctionalKey::KpEnter),
                Modifiers::CTRL,
                none,
                dis,
                true,
                b"\x1b[57414;5u",
            ),
            (
                "Remapped F19->æ in disambiguate",
                id(Key::F19, Some("æ")),
                Modifiers::NONE,
                none,
                dis,
                true,
                "æ".as_bytes(),
            ),
            (
                "Remapped Ctrl+F19->æ in disambiguate",
                id(Key::F19, Some("æ")),
                Modifiers::CTRL,
                none,
                dis,
                true,
                b"\x1b[230;5u",
            ),
            (
                "Remapped F19->æ in report-all",
                id(Key::F19, Some("æ")),
                Modifiers::NONE,
                none,
                all,
                true,
                b"\x1b[230u",
            ),
            (
                "Remapped F19->æ release in report-all+event-types",
                id(Key::F19, Some("æ")),
                Modifiers::NONE,
                none,
                all | TermMode::REPORT_EVENT_TYPES,
                false,
                b"\x1b[230;1:3u",
            ),
        ]);
    }

    #[test]
    fn standalone_media_and_modifier_functional_keys_follow_kitty_mode_rules() {
        let disambiguate = TermMode::DISAMBIGUATE_ESC_CODES;
        let report_all = TermMode::DISAMBIGUATE_ESC_CODES | TermMode::REPORT_ALL_KEYS_AS_ESC;

        let media = super::translate_functional_key_event(
            super::KittyFunctionalKey::MediaPlay,
            super::KeyEventContext::new(true, false, Modifiers::NONE, disambiguate),
        )
        .expect("media play in disambiguate mode");
        assert_eq!(media.bytes, b"\x1b[57428u");

        assert!(
            super::translate_functional_key_event(
                super::KittyFunctionalKey::LeftShift,
                super::KeyEventContext::new(true, false, Modifiers::SHIFT, disambiguate),
            )
            .is_none(),
            "standalone modifier keys must not emit in disambiguate-only mode"
        );

        let left_shift = super::translate_functional_key_event(
            super::KittyFunctionalKey::LeftShift,
            super::KeyEventContext::new(true, false, Modifiers::SHIFT, report_all),
        )
        .expect("left shift in report-all mode");
        assert_eq!(left_shift.bytes, b"\x1b[57441;2u");

        let right_ctrl_release = super::translate_functional_key_event(
            super::KittyFunctionalKey::RightControl,
            super::KeyEventContext::new(false, false, Modifiers::CTRL, report_all | TermMode::REPORT_EVENT_TYPES),
        )
        .expect("right control release in report-all + event-types");
        assert_eq!(right_ctrl_release.bytes, b"\x1b[57448;5:3u");
    }
}
