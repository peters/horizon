//! Turn explicit local links in replies into a visible destination.

use crate::links::is_local_address;
use crate::markdown::parse::{allowed_https_link, truncate_utf8};
use crate::model::{DocumentLimits, Inline, InlineStyle};
use crate::reader::RawInlineRun;

pub(super) fn convert_runs(mut source: Vec<RawInlineRun>) -> Vec<Inline> {
    source.truncate(DocumentLimits::MAX_INLINES_PER_SPAN);
    let mut output = Vec::with_capacity(source.len());
    let mut room = DocumentLimits::MAX_TEXT_BYTES.saturating_sub(source.iter().map(|run| run.text.len()).sum());
    let mut extra = DocumentLimits::MAX_INLINES_PER_SPAN - source.len();
    for group in source.chunk_by(|a, b| a.link_uri == b.link_uri) {
        let target = group[0].link_uri.as_deref();
        let link = target.and_then(allowed_https_link);
        output.extend(group.iter().map(|run| Inline {
            text: truncate_utf8(&run.text, DocumentLimits::MAX_TEXT_BYTES).to_owned(),
            style: run.style,
            link: link.map(str::to_owned),
        }));
        // A named local destination must be readable before it can be opened.
        // Leave the wire link unset and keep a literal label only once.
        if extra > 0
            && let Some(address) = target.filter(|s| is_local_address(s))
            && address.len() + 3 <= room
            && !group.iter().any(|run| run.style.is_code())
            && !group.iter().flat_map(|run| run.text.bytes()).eq(address.bytes())
        {
            room -= address.len() + 3;
            extra -= 1;
            output.push(Inline {
                text: format!(" ({address})"),
                style: InlineStyle::NONE,
                link: None,
            });
        }
    }
    output
}
