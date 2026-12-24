//! Shape a long text in parts of whole lines and join the parts into one galley.
//!
//! epaint keeps the lines of a galley only while it is asked for that galley.
//! A cached code block does not ask, so one more line would shape every line
//! again. The parts stay with the cached entry instead: an update compares
//! them with the new text and shapes only the parts that changed.

use std::sync::Arc;

use egui::text::{ByteIndex, LayoutJob, LayoutSection};
use egui::{Galley, Ui};

/// Lines in one part.
pub(super) const LINES_PER_PART: usize = 4;

/// One galley for the whole text, with the parts for the next update.
pub(super) struct JoinedGalley {
    pub galley: Arc<Galley>,
    pub parts: Arc<[Arc<Galley>]>,
    /// Parts that `earlier` could not supply.
    pub shaped: usize,
}

/// Lay out an unwrapped `job`, and take each part that did not change from `earlier`.
pub(super) fn layout_in_parts(ui: &Ui, job: LayoutJob, earlier: &[Arc<Galley>]) -> JoinedGalley {
    let pixels_per_point = ui.ctx().pixels_per_point();
    let mut shaped = 0;
    let parts: Arc<[Arc<Galley>]> = split_job(&job, LINES_PER_PART)
        .into_iter()
        .enumerate()
        .map(|(index, part)| {
            let unchanged = earlier.get(index).filter(|galley| {
                galley.pixels_per_point.to_bits() == pixels_per_point.to_bits() && *galley.job == part
            });
            unchanged.map_or_else(
                || {
                    shaped += 1;
                    ui.painter().layout_job(part)
                },
                Arc::clone,
            )
        })
        .collect();
    let galley = match &*parts {
        [only] => Arc::clone(only),
        _ => Arc::new(Galley::concat(Arc::new(job), &parts, pixels_per_point)),
    };
    JoinedGalley { galley, parts, shaped }
}

/// Cut `job` after each `lines` lines, by the rule that epaint uses for one line:
/// [`Galley::concat`] adds the newline between two parts, and a newline at the
/// end of the text stays with the last part.
fn split_job(job: &LayoutJob, lines: usize) -> Vec<LayoutJob> {
    let text = job.text.as_str();
    let mut parts = Vec::new();
    let mut first_section = 0;
    let mut start = 0;
    while start < text.len() {
        let mut end = text[start..]
            .match_indices('\n')
            .nth(lines.saturating_sub(1))
            .map_or(text.len(), |(offset, _)| start + offset);
        if end + 1 == text.len() {
            end = text.len();
        }
        // A token can start in an earlier part and end in a later one.
        while job
            .sections
            .get(first_section)
            .is_some_and(|section| section.byte_range.end <= ByteIndex(start))
        {
            first_section += 1;
        }
        let sections = job.sections[first_section..]
            .iter()
            .take_while(|section| section.byte_range.start <= ByteIndex(end))
            .map(|section| LayoutSection {
                leading_space: if ByteIndex(start) <= section.byte_range.start {
                    section.leading_space
                } else {
                    0.0
                },
                byte_range: section.byte_range.start.saturating_sub(start)
                    ..section.byte_range.end.min(ByteIndex(end)).saturating_sub(start),
                ..section.clone()
            })
            .collect();
        parts.push(LayoutJob {
            text: text[start..end].to_owned(),
            sections,
            wrap: job.wrap,
            first_row_min_height: if start == 0 { job.first_row_min_height } else { 0.0 },
            ..*job
        });
        start = end + 1;
    }
    if parts.is_empty() {
        parts.push(job.clone());
    }
    parts
}
