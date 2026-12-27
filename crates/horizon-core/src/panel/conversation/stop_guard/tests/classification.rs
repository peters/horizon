//! Every composer action and every terminal byte encoding against the
//! interrupt-like classifier.

use horizon_conversation::{ComposerAction, ForwardedKey, ImageAttachmentData, QuestionCardForm};

use crate::panel::conversation::composer::PanelAgentState;
use crate::panel::conversation::stop_guard::{
    InterruptPath, OutgoingPanelAction, classify_interrupt_like_action, is_interrupt_like_terminal_bytes,
};

#[test]
fn classify_interrupt_like_action_covers_every_encoding_and_non_interrupt_keys() {
    assert_composer_action_classification();
    assert_terminal_byte_classification();
}

fn assert_composer_action_classification() {
    let interrupt_actions = [
        ComposerAction::Interrupt,
        ComposerAction::ForwardKey(ForwardedKey::Esc),
        ComposerAction::ForwardKey(ForwardedKey::CtrlC),
    ];
    for action in &interrupt_actions {
        assert_eq!(
            classify_interrupt_like_action(OutgoingPanelAction::Composer {
                action,
                effective_state: PanelAgentState::Working,
                status_active: false,
            }),
            Some(InterruptPath::ComposerWhileWorking)
        );
        assert_eq!(
            classify_interrupt_like_action(OutgoingPanelAction::Composer {
                action,
                effective_state: PanelAgentState::WaitingForInput,
                status_active: false,
            }),
            Some(InterruptPath::ComposerWhileIdle)
        );
        assert_eq!(
            classify_interrupt_like_action(OutgoingPanelAction::Composer {
                action,
                effective_state: PanelAgentState::OverlayOpen,
                status_active: false,
            }),
            Some(InterruptPath::CardOrOverlay)
        );
        // The card of waiting questions takes no key. An active work status
        // makes the key a Stop, and no status leaves the idle path.
        for (status_active, path) in [
            (true, InterruptPath::ComposerWhileWorking),
            (false, InterruptPath::ComposerWhileIdle),
        ] {
            assert_eq!(
                classify_interrupt_like_action(OutgoingPanelAction::Composer {
                    action,
                    effective_state: PanelAgentState::QuestionOpen(QuestionCardForm::Queued),
                    status_active,
                }),
                Some(path)
            );
        }
    }

    let non_interrupt_actions = [
        ComposerAction::Submit {
            text: "hi".to_owned(),
            attachments: Vec::new(),
        },
        ComposerAction::ForwardKey(ForwardedKey::Tab),
        ComposerAction::ForwardKey(ForwardedKey::ShiftTab),
        ComposerAction::ForwardKey(ForwardedKey::Enter),
        ComposerAction::ForwardKey(ForwardedKey::Space),
        ComposerAction::ForwardKey(ForwardedKey::ArrowUp),
        ComposerAction::ForwardKey(ForwardedKey::ArrowDown),
        ComposerAction::ForwardKey(ForwardedKey::ArrowLeft),
        ComposerAction::ForwardKey(ForwardedKey::ArrowRight),
        ComposerAction::InsertNewline,
        ComposerAction::AttachImage(ImageAttachmentData::PickFile),
        ComposerAction::RemoveAttachment { index: 0 },
        ComposerAction::HistoryPrev,
        ComposerAction::HistoryNext,
        ComposerAction::AnswerQuestion { option: 0 },
        ComposerAction::AnswerPermission { option: 0 },
        ComposerAction::SwitchToTerminal,
        ComposerAction::OpenModelPicker,
        ComposerAction::SelectModel {
            model_id: "claude-sonnet-5-5".to_owned(),
            effort: "medium".to_owned(),
        },
        ComposerAction::ClearContext,
        ComposerAction::SubmitQuestion,
        ComposerAction::SkipQuestion,
        ComposerAction::SwitchQuestionTab { tab: 0 },
    ];
    for action in &non_interrupt_actions {
        assert_eq!(
            classify_interrupt_like_action(OutgoingPanelAction::Composer {
                action,
                effective_state: PanelAgentState::Working,
                status_active: false,
            }),
            None,
            "non-interrupt composer action {action:?} must not classify as interrupt-like"
        );
    }
}

fn assert_terminal_byte_classification() {
    let interrupt_encodings: [&[u8]; 18] = [
        b"\x1b",
        b"\x03",
        b"\x1b[27u",
        b"\x1b[27;1u",
        b"\x1b[27;1:1u",
        b"\x1b[27;1:2u",
        b"\x1b[27;1:3u",
        b"\x1b[27;65:3u",
        b"\x1b[27;1;27~",
        b"\x1b[27u\x1b[27;1:3u",
        b"\x1b[99;5u",
        b"\x1b[99;5:1u",
        b"\x1b[99;5:2u",
        b"\x1b[99;5:3u",
        b"\x1b[99:67;5u",
        b"\x1b[99;69u",
        b"\x1b[27;5;99~",
        b"\x1b[99;5u\x1b[99;5:3u",
    ];
    for bytes in interrupt_encodings {
        assert!(
            is_interrupt_like_terminal_bytes(bytes),
            "encoding {bytes:?} must classify as interrupt-like"
        );
        assert_eq!(
            classify_interrupt_like_action(OutgoingPanelAction::TerminalBytes {
                bytes,
                card_or_overlay_open: false,
            }),
            Some(InterruptPath::TerminalHandler)
        );
        assert_eq!(
            classify_interrupt_like_action(OutgoingPanelAction::TerminalBytes {
                bytes,
                card_or_overlay_open: true,
            }),
            Some(InterruptPath::CardOrOverlay)
        );
    }

    let non_interrupt_encodings: [&[u8]; 14] = [
        b"",
        b"a",
        b"c",
        b"\x1b[99u",
        b"\x1b[99;6u",
        b"\x1b[97u",
        b"\x1b[A",
        b"\x1b[Z",
        b"\x1bx",
        b"\x1bOP",
        b"\x1b[200~hello\x1b[201~",
        b"\x04",
        b"\x1a",
        b"\x1c",
    ];
    for bytes in non_interrupt_encodings {
        assert!(
            !is_interrupt_like_terminal_bytes(bytes),
            "non-interrupt encoding {bytes:?} must not classify as interrupt-like"
        );
        assert_eq!(
            classify_interrupt_like_action(OutgoingPanelAction::TerminalBytes {
                bytes,
                card_or_overlay_open: false,
            }),
            None
        );
    }
}
