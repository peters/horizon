//! Some space-aligned tables have one heavy heading rule and a light
//! rule between records. Trailing empty columns need no padding.

use super::{ReaderLimits, is_table_rule};
use crate::reader::input::display_width;

/// The heading and each data record start in the first column.
/// Only a later column can continue on a line of its own.
pub(super) fn extent(lines: &[String], rule: usize, starts: &[usize]) -> Option<(usize, usize)> {
    let header = heavy_rule(&lines[rule], starts)?;
    let mut lo = rule.checked_sub(1)?;
    while first_column(&lines[lo], starts)? != 0 {
        lo = lo.checked_sub(1)?;
    }

    let divider = header.replace('━', "─");
    let mut next = rule + 1;
    let mut records = 0;
    while let Some(first) = lines.get(next) {
        if first_column(first, starts) != Some(0) {
            break;
        }
        records += 1;
        next += 1;
        while lines
            .get(next)
            .is_some_and(|line| first_column(line, starts).is_some_and(|column| column > 0))
        {
            next += 1;
        }
        if lines.get(next).is_none_or(|line| line.trim_end() != divider) {
            break;
        }
        next += 1;
    }
    (records >= 2).then_some((lo, next - 1))
}

/// The rows of a table that has a light rule between all of its records
/// (CONV-156). A cell in any column can continue on the next row, and the
/// first record can be incomplete. The program draws blank rows around the
/// table and one space before each cell.
pub(super) fn ruled_extent(lines: &[String], rule: usize, starts: &[usize]) -> Option<(usize, usize)> {
    let divider = heavy_rule(&lines[rule], starts)?.replace('━', "─");
    let above = lines[..rule].iter().rev();
    let header_rows = above.take_while(|line| is_cell_row(line, starts)).count();
    let below = lines[rule + 1..].iter();
    let rows = below
        .take_while(|line| line.trim_end() == divider || is_cell_row(line, starts))
        .count();
    let is_apart = |line: Option<&String>| line.is_none_or(|line| line.trim().is_empty());
    let lo = rule - header_rows;
    let hi = rule + rows;
    (header_rows > 0 && is_apart(lo.checked_sub(1).map(|idx| &lines[idx])) && is_apart(lines.get(hi + 1)))
        .then_some((lo, hi))
}

fn heavy_rule<'a>(line: &'a str, starts: &[usize]) -> Option<&'a str> {
    let rule = line.trim_end();
    ((2..=ReaderLimits::MAX_TABLE_COLUMNS).contains(&starts.len()) && rule.chars().all(|ch| matches!(ch, ' ' | '━')))
        .then_some(rule)
}

/// Text starts after the first column of the rule, and the space between two
/// columns is empty.
fn is_cell_row(line: &str, starts: &[usize]) -> bool {
    let indent = line.bytes().take_while(|&b| b == b' ').count();
    if indent == line.len() || starts.first().is_none_or(|&start| indent <= start) || is_table_rule(line) {
        return false;
    }
    let mut column = 0;
    line.chars().all(|ch| {
        let at = column;
        column += display_width(ch);
        ch == ' ' || !starts[1..].iter().any(|&start| at < start && column + 2 > start)
    })
}

fn first_column(line: &str, starts: &[usize]) -> Option<usize> {
    let start = line.bytes().take_while(|&b| b == b' ').count();
    if start == line.len() || is_table_rule(line) {
        return None;
    }
    let first = starts.iter().position(|&s| start == s || start == s + 1)?;
    // Require a margin between populated columns. Beyond the end of the
    // row, all columns are empty.
    let chars: Vec<char> = line.chars().collect();
    if first == 0 && !chars.get(starts[1]..)?.iter().any(|&ch| ch != ' ') {
        return None;
    }
    for &s in &starts[1..] {
        if s < chars.len() && (s < 2 || chars[s - 1] != ' ' || chars[s - 2] != ' ') {
            return None;
        }
    }
    Some(first)
}
