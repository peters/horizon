//! Addresses that a wrap of the program can have cut (CONV-21, CONV-133).

use super::RawParagraph;

const MAX_CUT_WORDS: usize = 64;

impl RawParagraph {
    /// Keep in mind that the program wrapped the text here. It can cut a word
    /// that is longer than a row, so an address at this place can be a part.
    pub(in crate::reader) fn note_wrap(&mut self) {
        let last = self.text.rsplit([' ', '\n']).next();
        if let Some(word) = last.filter(|word| word.contains("://")) {
            self.cut_words.push(word.into());
        }
    }

    /// Append a row that goes on inside a word. The signs at the wrap show this
    /// and do not prove it, so an address across the wrap is not a target.
    pub(in crate::reader) fn append_split(&mut self, next: Self) {
        let start = self.text.rfind([' ', '\n']).map_or(0, |space| space + 1);
        self.append(next, "");
        let word = self.text[start..].split([' ', '\n']).next();
        if let Some(word) = word.filter(|word| word.contains("://")) {
            self.cut_words.push(word.into());
        }
    }

    /// Return `true` when `address` can be a part of a longer one. A sign such
    /// as a period can stand between its end and the wrap, as in `index.` and
    /// `html`. After too many such words, each address counts as cut.
    pub(crate) fn is_cut_address(&self, address: &str) -> bool {
        self.cut_words.len() > MAX_CUT_WORDS || self.cut_words.iter().any(|word| word.contains(address))
    }
}
