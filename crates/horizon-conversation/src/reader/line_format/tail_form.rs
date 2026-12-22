//! Puts the form at the end of the terminal in the document.

use super::LineFormatBodyOutput;
use crate::model::PermissionPromptKind;
use crate::reader::permission::TrailingForm;
use crate::reader::raw::{RawBlock, RawBlockContent, RawStatus};

pub(super) fn apply_line_format_tail_state(
    body_out: &mut LineFormatBodyOutput,
    codex_tail_busy: bool,
    form: TrailingForm,
    window_base: u64,
) {
    if codex_tail_busy
        && !body_out.ended_with_completed_marker
        && !matches!(
            body_out.doc.blocks.last().map(|b| &b.content),
            Some(RawBlockContent::Question(_))
        )
        && body_out.doc.has_conversation_form
        && body_out.doc.status.is_none()
    {
        body_out.doc.status = Some(RawStatus {
            symbol: "•".to_owned(),
            text: "Working…".to_owned(),
        });
    }
    if let Some((start, question)) = form.question {
        body_out.doc.has_conversation_form = true;
        body_out.doc.blocks.push(RawBlock {
            id: window_base.saturating_add(start as u64),
            content: RawBlockContent::Question(question),
        });
    }
    if let Some((_, mut prompt)) = form.prompt {
        let recognized = prompt.kind != PermissionPromptKind::Unknown;
        if recognized || body_out.doc.has_conversation_form {
            if recognized {
                body_out.doc.has_conversation_form = true;
            } else if let Some(title) = body_out.prompt_title {
                title.clone_into(&mut prompt.title);
            }
            body_out.doc.permission_prompt = Some(prompt);
        }
    }
}
