//! A path in quotes that a program broke over two or more result rows.

use std::borrow::Cow;

/// The most rows of one path.
const MAX_ROWS: usize = 4;

/// Join each quoted path that ends on a later row, as Codex breaks a long
/// JSON result (CONV-352). The proof is the open quote before an absolute
/// path at the end of the row. All other rows stay as they are.
pub(super) fn join_rows<'a>(lines: &[&'a str]) -> Vec<Cow<'a, str>> {
    let mut joined = Vec::with_capacity(lines.len());
    let mut idx = 0;
    while idx < lines.len() {
        let rows = rows_of_open_path(&lines[idx..]);
        joined.push(if rows == 1 {
            Cow::Borrowed(lines[idx])
        } else {
            Cow::Owned(lines[idx..idx + rows].iter().map(|row| row.trim()).collect())
        });
        idx += rows;
    }
    joined
}

fn rows_of_open_path(lines: &[&str]) -> usize {
    let opens = lines[0].trim_end().rsplit_once('"').is_some_and(|(_, path)| {
        (path.starts_with('/') || path.starts_with("~/")) && !path.contains(char::is_whitespace)
    });
    if !opens {
        return 1;
    }
    for (idx, row) in lines.iter().enumerate().take(MAX_ROWS).skip(1) {
        let (part, closes) = match row.trim().split_once('"') {
            Some((part, _)) => (part, true),
            None => (row.trim(), false),
        };
        if part.contains(char::is_whitespace) {
            return 1;
        }
        if closes {
            return idx + 1;
        }
    }
    1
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
        ] {
            assert_eq!(join_rows(&rows), rows);
        }
    }
}
