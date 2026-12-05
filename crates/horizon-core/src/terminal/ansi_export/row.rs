use std::ops::Range;

use alacritty_terminal::term::cell::Hyperlink;
use horizon_sync_protocol::{MAX_SYNC_LINE_BYTES, osc8};

use super::SGR_RESET;

struct LinkRun {
    range: Range<usize>,
    link: Hyperlink,
}

pub(super) struct ExportRow {
    pub(super) text: String,
    links: Vec<LinkRun>,
}

impl ExportRow {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            text: String::with_capacity(capacity),
            links: Vec::new(),
        }
    }

    pub(super) fn record_link(&mut self, start: usize, link: Hyperlink) {
        if link.uri().len() > osc8::MAX_URI_BYTES {
            return;
        }
        if let Some(last) = self.links.last_mut()
            && last.range.end == start
            && last.link.uri() == link.uri()
        {
            last.range.end = self.text.len();
        } else {
            self.links.push(LinkRun {
                range: start..self.text.len(),
                link,
            });
        }
    }

    pub(super) fn into_ansi(self, spare: usize) -> String {
        if self.links.is_empty() || spare == 0 {
            return self.text;
        }
        let payload = self.text.strip_suffix(SGR_RESET).unwrap_or(&self.text);
        let mut budget = spare.min(MAX_SYNC_LINE_BYTES - SGR_RESET.len() - payload.len());
        let mut out = String::new();
        let mut copied = 0;
        for run in self.links {
            let framing = osc8::PREFIX.len() + osc8::ST.len() + osc8::CLOSE.len();
            if budget <= framing {
                break;
            }
            let Some(uri) = osc8::sanitize_uri(run.link.uri()) else {
                continue;
            };
            let extra = framing + uri.len();
            if extra > budget {
                continue;
            }
            budget -= extra;
            out.push_str(&self.text[copied..run.range.start]);
            out.push_str(osc8::PREFIX);
            out.push_str(&uri);
            out.push_str(osc8::ST);
            copied = run.range.end;
            out.push_str(&self.text[run.range]);
            out.push_str(osc8::CLOSE);
        }
        if copied == 0 {
            return self.text;
        }
        out.push_str(&self.text[copied..]);
        out
    }
}
