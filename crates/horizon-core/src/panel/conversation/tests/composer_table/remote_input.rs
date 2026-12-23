//! The write table for input from another device.

use super::{DECISION_TABLE, PanelAgentState};

#[test]
fn remote_raw_bytes_validation_matches_decision_table() {
    for row in DECISION_TABLE {
        for &state in row.states {
            let label = format!("{} [{state:?}]", row.doc_label);
            assert_eq!(
                crate::validate_remote_raw_bytes(state, crate::RemoteTerminalInputKind::DirectTerminalInput),
                Ok(()),
                "DirectTerminalInput must pass in {label}"
            );
            let expected_remote_submit = match state {
                PanelAgentState::PermissionOpen(_) | PanelAgentState::OverlayOpen | PanelAgentState::Starting => {
                    Err(row
                        .submit
                        .expected_error()
                        .expect("permission, overlay, or starting error"))
                }
                PanelAgentState::WaitingForInput
                | PanelAgentState::Working
                | PanelAgentState::QuestionOpen(_)
                | PanelAgentState::Exited
                | PanelAgentState::AlternateScreen => Ok(()),
            };
            assert_eq!(
                crate::validate_remote_raw_bytes(state, crate::RemoteTerminalInputKind::ComposerSubmit),
                expected_remote_submit,
                "ComposerSubmit remote validation in {label}"
            );
        }
    }
}
