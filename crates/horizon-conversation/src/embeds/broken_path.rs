//! A path in quotes that a program broke over two or more result rows.

use std::borrow::Cow;

/// The most rows of one path.
const MAX_ROWS: usize = 4;

/// The signs before a quote that opens. A quote after a word closes.
const BEFORE_QUOTE: [char; 6] = [':', ',', '=', '(', '[', '{'];

/// Join each quoted path that ends on a later row, as Codex breaks a long
/// JSON result (CONV-352). The proof is the open quote before an absolute
/// path at the end of the row. All other rows stay as they are.
pub(super) fn join_rows<'a>(lines: &[&'a str]) -> Vec<Cow<'a, str>> {
    let mut joined = Vec::with_capacity(lines.len());
    let mut rest = lines;
    while let Some((first, mut below)) = rest.split_first() {
        let mut row = Cow::Borrowed(*first);
        // The row that ends one path can start the next one.
        while let Some(rows) = rows_of_open_path(&row, below) {
            let path_rows = below[..rows].iter().map(|row| row.trim());
            row = Cow::Owned(std::iter::once(row.trim()).chain(path_rows).collect());
            below = &below[rows..];
        }
        joined.push(row);
        rest = below;
    }
    joined
}

/// Count the rows in `below` that end the path at the end of `row`.
fn rows_of_open_path(row: &str, below: &[&str]) -> Option<usize> {
    let (before, path) = row.trim_end().rsplit_once('"')?;
    let opens = before
        .chars()
        .next_back()
        .is_none_or(|ch| ch.is_whitespace() || BEFORE_QUOTE.contains(&ch));
    if !opens || !(path.starts_with('/') || path.starts_with("~/")) || path.contains(char::is_whitespace) {
        return None;
    }
    for (idx, row) in below.iter().take(MAX_ROWS - 1).enumerate() {
        let (part, closes) = match row.trim().split_once('"') {
            Some((part, _)) => (part, true),
            None => (row.trim(), false),
        };
        if part.contains(char::is_whitespace) {
            return None;
        }
        if closes {
            return Some(idx + 1);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::join_rows;

    #[test]
    fn a_quoted_path_is_joined_up_to_its_closing_quote() {
        let rows = [
            r#"{"height": 9, "path": "/srv/"#,
            "  tide-shots/",
            r#"pier.png", "width": 7}"#,
        ];
        assert_eq!(
            join_rows(&rows),
            [r#"{"height": 9, "path": "/srv/tide-shots/pier.png", "width": 7}"#]
        );
        assert_eq!(join_rows(&[r#""/srv/a.png"#, r#"","#]), [r#""/srv/a.png","#]);
        assert_eq!(
            join_rows(&[r#""~/tide-"#, r#"shots/a.png""#]),
            [r#""~/tide-shots/a.png""#]
        );
        assert_eq!(
            join_rows(&[r#"["/srv/"#, r#"a.png","/srv/"#, r#"b.png"]"#, "end"]),
            [r#"["/srv/a.png","/srv/b.png"]"#, "end"]
        );
    }

    #[test]
    fn rows_without_an_open_quoted_path_stay_apart() {
        for rows in [
            [r#""path": "/srv/a.png""#, r#""path": "/srv/b.png""#],
            ["/srv/", "shots/a.png"],
            [r#""note": "see /srv/"#, r#"shots/a.png""#],
            [r#""path": "/srv/"#, r#"two words.png""#],
            [r#""path": "/srv/"#, "shots/a.png"],
            [r#""path": "shots/"#, r#"a.png""#],
            [r#""north"/srv/a.png"#, r#""/srv/b.png""#],
        ] {
            assert_eq!(join_rows(&rows), rows);
        }
    }
}
