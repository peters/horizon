//! G3 wall-clock hit detection on the tokens of one site.
//!
//! A hit is one matched operator or method token. One source expression can
//! give more than one hit (`last.elapsed() >= REFRESH_INTERVAL` gives two); the
//! tables store the hit count of a site, so a count is exact but is not a
//! count of timers.

use super::parse::Angles;
use super::tokens::{Token, TokenKind, skip_delim};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Hit {
    pub(crate) line: usize,
    pub(crate) detail: &'static str,
}

const DURATION_SUFFIXES: &[&str] = &[
    "_INTERVAL",
    "_TIMEOUT",
    "_DELAY",
    "_COOLDOWN",
    "_DEBOUNCE",
    "_TTL",
    "_WINDOW",
    "_GRACE",
    "_HOLD",
    "_WAIT",
    "_DURATION",
    "_HEARTBEAT",
    "_KEEPALIVE",
    "_QUIET",
    "_CADENCE",
    "_FOR",
    "_AFTER",
    "_REFRESH",
    "_REQUEST_POLL",
    "_SECS",
    "_MILLIS",
    "_MS",
];

const NON_TIME_SUFFIXES: &[&str] = &[
    "_id",
    "_idx",
    "_index",
    "_len",
    "_count",
    "_size",
    "_seq",
    "_gen",
    "_generation",
    "_row",
    "_col",
    "_line",
    "_byte",
    "_bytes",
    "_char",
    "_chars",
    "_page",
    "_width",
    "_height",
    "_pos",
    "_offset",
    "_x",
    "_y",
    "_rect",
    "_scroll",
    "_cursor",
    "_selection",
    "_revision",
    "_epoch",
    "_version",
    "_hash",
    "_key",
    "_slot",
    "_frame",
    "_step",
    "_port",
    "_pid",
    "_fd",
    "_rank",
    "_score",
    "_order",
    "_item",
    "_entry",
    "_node",
    "_panel",
    "_tab",
    "_button",
    "_path",
    "_url",
    "_name",
    "_text",
    "_query",
    "_value",
    "_result",
    "_status",
    "_state",
    "_mode",
    "_kind",
    "_type",
    "_error",
    "_code",
    "_msg",
    "_message",
    "_event",
    "_action",
    "_cmd",
    "_command",
    "_request",
    "_response",
    "_reply",
    "_answer",
    "_output",
    "_input",
    "_max",
    "_min",
    "_total",
    "_num",
    "_limit",
    "_cap",
    "_budget",
    "_frac",
    "_ratio",
    "_scale",
    "_zoom",
    "_alpha",
    "_color",
    "_pixel",
    "_pixels",
    "_px",
    "_pt",
    "_pts",
    "_millis",
];

fn is_duration_ident(s: &str) -> bool {
    if matches!(
        s,
        "Duration"
            | "INTERVAL"
            | "REFRESH"
            | "every"
            | "interval"
            | "timeout"
            | "cooldown"
            | "debounce"
            | "backoff"
            | "ttl"
            | "revalidate_after"
            | "repo_list_ttl"
            | "stall_timeout"
    ) {
        return true;
    }
    if s.starts_with("MAX_") && !(s.ends_with("_WAIT") || s.ends_with("_DURATION")) {
        return false;
    }
    DURATION_SUFFIXES.iter().any(|suffix| s.ends_with(suffix))
}

fn is_now_ident(s: &str) -> bool {
    matches!(s, "now" | "now_instant" | "now_millis")
}

fn is_deadline_or_schedule_ident(s: &str) -> bool {
    matches!(
        s,
        "deadline"
            | "until"
            | "due"
            | "due_at"
            | "retry_at"
            | "next_due"
            | "next_check"
            | "next_poll"
            | "next_refresh"
            | "next_probe"
            | "next_retry"
            | "expires"
            | "expires_at"
            | "last_motion_at"
    )
}

fn is_stored_time_ident(s: &str) -> bool {
    if is_deadline_or_schedule_ident(s)
        || matches!(
            s,
            "enter_at"
                | "loading_at"
                | "next_sync"
                | "next_tick"
                | "next_scan"
                | "next_at"
                | "scheduled"
                | "at"
                | "started_at"
                | "shown_at"
                | "opened_at"
                | "changed_at"
                | "delivered_at"
                | "pressed_at"
                | "fetched_at"
                | "leased_at"
                | "published_at"
                | "budget_end"
        )
        || s.ends_with("_deadline")
        || s.ends_with("_until")
        || s.ends_with("_since")
    {
        return true;
    }
    if s.starts_with("last_") || s.starts_with("next_") {
        return !NON_TIME_SUFFIXES.iter().any(|suffix| s.ends_with(suffix));
    }
    false
}

fn slice_has_instant_now(slice: &[Token]) -> bool {
    slice
        .windows(3)
        .any(|w| matches!(w[0].text.as_str(), "Instant" | "SystemTime") && w[1].text == "::" && w[2].text == "now")
}

fn is_primitive_or_type_ident(tok: &Token) -> bool {
    if tok.kind != TokenKind::Ident {
        return false;
    }
    tok.text.starts_with(|c: char| c.is_ascii_uppercase())
        || matches!(
            tok.text.as_str(),
            "u8" | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "f32"
                | "f64"
                | "bool"
                | "str"
        )
}

fn check_method_wall_clock_hit(body: &[Token], i: usize) -> Option<(usize, &'static str)> {
    if i + 2 >= body.len() || body[i + 1].kind != TokenKind::Ident || body[i + 2].text != "(" {
        return None;
    }
    let line = body[i + 1].line;
    match body[i + 1].text.as_str() {
        "elapsed" => Some((line, "elapsed()")),
        "duration_since" | "saturating_duration_since" | "checked_duration_since" => {
            let end = skip_delim(body, i + 2, "(", ")");
            let is_unix_epoch = body[i + 3..end.saturating_sub(1)]
                .iter()
                .any(|t| t.text == "UNIX_EPOCH");
            (!is_unix_epoch).then_some((line, "duration_since()"))
        }
        "cmp" | "partial_cmp" | "lt" | "le" | "gt" | "ge" => {
            let lo = i.saturating_sub(4);
            let end = skip_delim(body, i + 2, "(", ")");
            let seg = &body[lo..end];
            let has_now_and_time = seg.iter().any(|t| t.kind == TokenKind::Ident && is_now_ident(&t.text))
                && seg.iter().any(|t| {
                    t.kind == TokenKind::Ident && (is_stored_time_ident(&t.text) || is_duration_ident(&t.text))
                });
            (slice_has_instant_now(seg) || has_now_and_time).then_some((line, "time Ord::cmp comparison"))
        }
        _ => None,
    }
}

fn check_comparison_wall_clock_hit(body: &[Token], i: usize, angles: &Angles) -> Option<(usize, &'static str)> {
    let op = body[i].text.as_str();
    let line = body[i].line;
    // The parser says which `<` and `>` are comparisons. Only the tokens of
    // a macro invocation are not parsed; there a token rule separates a
    // comparison from a generic argument list.
    let parsed_comparison = angles.comparisons.contains(&body[i].position());
    if !parsed_comparison && !angles.unparsed.contains(&body[i].position()) {
        return None;
    }
    let token_rule = !parsed_comparison;
    if token_rule && op == "<" && i > 0 {
        let prev = &body[i - 1];
        if matches!(prev.text.as_str(), "::" | "impl" | "for" | "as")
            || (prev.kind == TokenKind::Ident && prev.text.starts_with(|c: char| c.is_ascii_uppercase()))
        {
            return None;
        }
    }
    let mut lstart = i;
    while lstart > 0 && i - lstart < 8 {
        if matches!(
            body[lstart - 1].text.as_str(),
            ";" | "{" | "}" | "," | "&&" | "||" | "=>" | "if" | "while" | "let" | "return" | "="
        ) {
            break;
        }
        lstart -= 1;
    }
    let mut rend = i + 1;
    while rend < body.len() && rend - (i + 1) < 8 {
        if matches!(body[rend].text.as_str(), ";" | "{" | "}" | "," | "&&" | "||" | "=>") {
            break;
        }
        rend += 1;
    }
    let left = &body[lstart..i];
    let right = &body[i + 1..rend];
    if token_rule && op == ">" {
        if right.is_empty()
            || matches!(
                right[0].text.as_str(),
                "::" | "(" | ")" | "]" | "}" | ";" | "," | "." | "?" | "->"
            )
        {
            return None;
        }
        if left.last().is_some_and(is_primitive_or_type_ident) {
            return None;
        }
    }
    let seg = &body[lstart..rend];
    if slice_has_instant_now(seg) {
        return Some((line, "Instant::now() comparison"));
    }
    if seg
        .iter()
        .any(|t| t.kind == TokenKind::Ident && is_duration_ident(&t.text))
    {
        return Some((line, "Duration/interval threshold comparison"));
    }
    let has_now = seg.iter().any(|t| t.kind == TokenKind::Ident && is_now_ident(&t.text));
    if has_now && seg.iter().any(|t| t.kind == TokenKind::Ident && !is_now_ident(&t.text)) {
        return Some((line, "now vs stored-time comparison"));
    }
    let has_stored = seg
        .iter()
        .any(|t| t.kind == TokenKind::Ident && is_stored_time_ident(&t.text));
    if has_stored
        && seg
            .iter()
            .any(|t| t.kind == TokenKind::Ident && is_deadline_or_schedule_ident(&t.text))
    {
        return Some((line, "deadline/schedule comparison"));
    }
    None
}

pub(crate) fn wall_clock_hits(body: &[Token], angles: &Angles) -> Vec<Hit> {
    let mut hits = Vec::new();
    for i in 0..body.len() {
        if body[i].kind != TokenKind::Punc {
            continue;
        }
        let hit = match body[i].text.as_str() {
            "." | "::" => check_method_wall_clock_hit(body, i),
            "-" => {
                let lo = i.saturating_sub(6);
                slice_has_instant_now(&body[lo..i]).then_some((body[i].line, "Instant::now() subtraction"))
            }
            ">=" | "<=" | "<" | ">" => check_comparison_wall_clock_hit(body, i, angles),
            _ => None,
        };
        if let Some((line, detail)) = hit {
            hits.push(Hit { line, detail });
        }
    }
    hits
}
