//! Some space-aligned tables have one heavy heading rule and a light
//! rule between records. Trailing empty columns need no padding.

use super::{ReaderLimits, is_table_rule};

/// The heading and each data record start in the first column.
/// Only a later column can continue on a line of its own.
pub(super) fn extent(lines: &[String], rule: usize, starts: &[usize]) -> Option<(usize, usize)> {
    let header = lines[rule].trim_end();
    if starts.len() < 2
        || starts.len() > ReaderLimits::MAX_TABLE_COLUMNS
        || !header.chars().all(|ch| matches!(ch, ' ' | '━'))
    {
        return None;
    }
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
