//! Off-UI-thread attachment sizing with UI-side sequence ordering per
//! conversation composer. The stat threads and their limits are in
//! [`stat_pool`].

mod stat_pool;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use egui::Context;
use horizon_conversation::{
    AssetRef, ComposerAttachment, ComposerError, ComposerLimits, DocumentLimits, SUPPORTED_IMAGE_EXTENSIONS,
};
use horizon_core::PanelId;

use self::stat_pool::{AttachmentStatFn, StatLimits, StatPool, StatRequest};
use crate::conversation_composer::ComposerWidgetState;

#[derive(Clone, Copy)]
enum AttachmentSequence {
    File(u64),
    PastedImage(u64),
}

/// Result of off-UI-thread attachment sizing for one dropped or picked file.
pub(in crate::app) struct StagedAttachmentResult {
    pub(in crate::app) panel_id: PanelId,
    seq: AttachmentSequence,
    path: PathBuf,
    outcome: Result<usize, String>,
}

#[derive(Default)]
struct PanelAttachmentOrder {
    committed_seqs: Vec<u64>,
}

fn validate_attachment_file(path: &Path) -> Result<usize, String> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => {
            let max = ComposerLimits::MAX_ATTACHMENT_BYTES;
            usize::try_from(meta.len()).map_err(|_| format!("attachment size exceeds limit of {max} bytes"))
        }
        Ok(_) => Err("only regular files can be attached".to_owned()),
        Err(err) => Err(format!("cannot read attachment: {err}")),
    }
}

/// Non-blocking file-size validator for composer attachments so the UI thread
/// never performs `std::fs::metadata`.
///
/// The stats run on the threads of [`stat_pool`], where a stat that hangs
/// costs only itself: it loses its worker slot after a short grace period and
/// is reported as not readable at a deadline. Order is decided on the UI
/// thread at enqueue time via sequence numbers: a finished
/// attachment is inserted into its reserved sequence slot without waiting on
/// unfinished earlier files.
pub(in crate::app) struct ComposerAttachmentStager {
    pool: Arc<StatPool>,
    next_seq: u64,
    panel_order: HashMap<PanelId, PanelAttachmentOrder>,
    rx: Receiver<StagedAttachmentResult>,
}

impl ComposerAttachmentStager {
    pub(in crate::app) fn new() -> Self {
        Self::with_stat_fn_and_limits(Arc::new(validate_attachment_file), StatLimits::default())
    }

    fn with_stat_fn_and_limits(stat_fn: AttachmentStatFn, limits: StatLimits) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            pool: StatPool::new(stat_fn, limits, tx),
            next_seq: 1,
            panel_order: HashMap::new(),
            rx,
        }
    }

    // Zero precedes every staged file. Do not reuse a pending picture's
    // sequence when a panel goes away and another one gets its ID.
    fn allocate_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = seq.saturating_add(1);
        seq
    }

    pub(in crate::app) fn reserve_image(&mut self, ctx: &Context, state: &mut ComposerWidgetState) -> u64 {
        let seq = self.allocate_seq();
        state.expect_image(ctx, seq);
        seq
    }

    pub(in crate::app) fn picture_written(
        &self,
        ctx: &Context,
        state: &mut ComposerWidgetState,
        panel_id: PanelId,
        seq: u64,
        path: Option<PathBuf>,
    ) {
        if let Some(path) = path {
            if state.expects_image(seq) {
                self.check(ctx, panel_id, path, AttachmentSequence::PastedImage(seq));
            }
        } else if state.finish_image_paste(seq) {
            state.set_submit_error("Could not save the pasted image. Check the draft before sending.");
        }
    }

    pub(in crate::app) fn enqueue(&mut self, ctx: &Context, panel_id: PanelId, path: PathBuf) {
        let seq = self.allocate_seq();
        self.check(ctx, panel_id, path, AttachmentSequence::File(seq));
    }

    fn check(&self, ctx: &Context, panel_id: PanelId, path: PathBuf, seq: AttachmentSequence) {
        stat_pool::submit(
            &self.pool,
            StatRequest {
                panel_id,
                seq,
                path,
                repaint_ctx: ctx.clone(),
            },
        );
    }

    pub(in crate::app) fn take_finished(&self) -> Vec<StagedAttachmentResult> {
        self.rx.try_iter().collect()
    }

    pub(in crate::app) fn apply_result(&mut self, result: StagedAttachmentResult, state: &mut ComposerWidgetState) {
        let seq = match result.seq {
            AttachmentSequence::File(seq) => seq,
            AttachmentSequence::PastedImage(seq) if state.finish_image_paste(seq) => seq,
            AttachmentSequence::PastedImage(_) => return,
        };
        match result.outcome {
            Ok(byte_size) => {
                let _ = self.stage_at_seq(result.panel_id, seq, state, &result.path, byte_size);
            }
            Err(message) => {
                state.set_submit_error(message);
            }
        }
    }

    pub(in crate::app) fn stage_direct(
        &mut self,
        panel_id: PanelId,
        state: &mut ComposerWidgetState,
        path: &Path,
        byte_size: usize,
    ) -> Result<(), ComposerError> {
        let seq = self.allocate_seq();
        self.stage_at_seq(panel_id, seq, state, path, byte_size)
    }

    pub(in crate::app) fn note_removed(&mut self, panel_id: PanelId, index: usize) {
        if let Some(order) = self.panel_order.get_mut(&panel_id)
            && index < order.committed_seqs.len()
        {
            order.committed_seqs.remove(index);
        }
    }

    pub(in crate::app) fn clear_panel(&mut self, panel_id: PanelId) {
        self.panel_order.remove(&panel_id);
    }

    fn stage_at_seq(
        &mut self,
        panel_id: PanelId,
        seq: u64,
        state: &mut ComposerWidgetState,
        path: &Path,
        byte_size: usize,
    ) -> Result<(), ComposerError> {
        let order = self.panel_order.entry(panel_id).or_default();
        if state.draft.attachments.is_empty() {
            order.committed_seqs.clear();
        } else if order.committed_seqs.len() > state.draft.attachments.len() {
            order.committed_seqs.truncate(state.draft.attachments.len());
        } else if order.committed_seqs.len() < state.draft.attachments.len() {
            let pad = order.committed_seqs.last().copied().unwrap_or(0);
            let missing = state.draft.attachments.len() - order.committed_seqs.len();
            order.committed_seqs.extend(std::iter::repeat_n(pad, missing));
        }
        let insert_idx = order.committed_seqs.partition_point(|&existing| existing < seq);
        stage_ready_attachment_at(state, path, byte_size, insert_idx)?;
        order.committed_seqs.insert(insert_idx, seq);
        Ok(())
    }

    #[cfg(test)]
    fn recv_next_for_test(&self, timeout: std::time::Duration) -> StagedAttachmentResult {
        self.rx
            .recv_timeout(timeout)
            .expect("timed out waiting for staged attachment result")
    }

    #[cfg(test)]
    fn wait_for_counts_for_test(
        &self,
        timeout: std::time::Duration,
        accept: impl Fn(stat_pool::PoolCounts) -> bool,
    ) -> stat_pool::PoolCounts {
        self.pool.wait_for_counts(timeout, accept)
    }
}

#[cfg(test)]
pub(in crate::app) fn stage_ready_attachment(
    state: &mut ComposerWidgetState,
    path: &Path,
    byte_size: usize,
) -> Result<(), ComposerError> {
    stage_ready_attachment_at(state, path, byte_size, state.draft.attachments.len())
}

fn stage_ready_attachment_at(
    state: &mut ComposerWidgetState,
    path: &Path,
    byte_size: usize,
    index: usize,
) -> Result<(), ComposerError> {
    let path_str = path.to_string_lossy();
    if path_str.len() > DocumentLimits::MAX_ASSET_REF_BYTES {
        let err = ComposerError::InvalidAttachmentRef {
            len: path_str.len(),
            max: DocumentLimits::MAX_ASSET_REF_BYTES,
        };
        state.set_submit_error(err.to_string());
        return Err(err);
    }
    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("attachment")
        .to_owned();
    let is_image = path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|ext| {
        SUPPORTED_IMAGE_EXTENSIONS
            .iter()
            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
    });
    let attachment = ComposerAttachment {
        asset: AssetRef::new(path_str.into_owned()),
        name,
        byte_size,
        is_image,
        upload_percent: None,
    };
    if let Err(err) = state.draft.insert_attachment(index, attachment) {
        state.set_submit_error(err.to_string());
        return Err(err);
    }
    state.clear_submit_error();
    Ok(())
}
