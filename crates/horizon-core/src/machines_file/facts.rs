//! Display metadata, uptime/accrued-cost formatting, and wall-clock helpers
//! for registered machines in `<horizon_home>/machines.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

/// Display metadata carried by a registered machine from `machines.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MachineFacts {
    pub provider: Option<String>,
    pub size: Option<String>,
    pub place: Option<String>,
    pub price_per_hour: Option<String>,
    pub task: Option<String>,
    pub started_at_millis: Option<i64>,
}

impl MachineFacts {
    /// Hardware/region/provider specification line: `size · place` when present,
    /// otherwise `provider`, otherwise `fallback_host`.
    #[must_use]
    pub fn spec_line(&self, fallback_host: &str) -> String {
        match (self.size.as_deref(), self.place.as_deref()) {
            (Some(size), Some(place)) => format!("{size} \u{00b7} {place}"),
            (Some(size), None) => size.to_owned(),
            (None, Some(place)) => place.to_owned(),
            (None, None) => self.provider.clone().unwrap_or_else(|| fallback_host.to_owned()),
        }
    }

    /// Secondary display line for a sidebar machine row: shows `task · size` (or
    /// `task`) when a task is active, otherwise falls back to [`Self::spec_line`].
    #[must_use]
    pub fn second_line(&self, fallback_host: &str) -> String {
        if let Some(task) = self.task.as_deref() {
            match self.size.as_deref() {
                Some(size) => format!("{task} \u{00b7} {size}"),
                None => task.to_owned(),
            }
        } else {
            self.spec_line(fallback_host)
        }
    }

    /// Hourly price label formatted with a `/h` suffix when absent.
    #[must_use]
    pub fn price_label(&self) -> Option<String> {
        self.price_per_hour.as_deref().map(format_price_per_hour)
    }

    /// Top-right sidebar badge: live elapsed uptime (and accrued cost when
    /// `price_per_hour` parses as a numeric rate) when `started_at_millis` is
    /// set, otherwise the formatted hourly price label.
    #[must_use]
    pub fn status_badge(&self, now_millis: i64) -> Option<String> {
        let Some(started) = self.started_at_millis else {
            return self.price_label();
        };
        let elapsed_ms = now_millis.saturating_sub(started).max(0);
        let uptime = format_uptime_millis(elapsed_ms);
        match self.price_per_hour.as_deref() {
            Some(price) => {
                if let Some((prefix, rate)) = parse_hourly_rate(price) {
                    let accrued = accrued_cost(rate, elapsed_ms);
                    Some(format!("{uptime} \u{00b7} {prefix}{accrued:.2}"))
                } else {
                    Some(format!("{uptime} \u{00b7} {}", format_price_per_hour(price)))
                }
            }
            None => Some(uptime),
        }
    }
}

/// Format an hourly price fact without duplicating an existing `/h` or `/hr` suffix.
#[must_use]
pub fn format_price_per_hour(price: &str) -> String {
    if price.ends_with("/h") || price.ends_with("/hr") {
        price.to_owned()
    } else {
        format!("{price}/h")
    }
}

/// Format a non-negative elapsed duration in milliseconds as a compact uptime
/// string (`<1m`, `24m`, `1h 12m`, `2d 3h`).
#[must_use]
pub fn format_uptime_millis(elapsed_millis: i64) -> String {
    let total_mins = elapsed_millis.max(0) / 60_000;
    if total_mins == 0 {
        return "<1m".to_owned();
    }
    if total_mins < 60 {
        return format!("{total_mins}m");
    }
    if total_mins < 1_440 {
        let hours = total_mins / 60;
        let mins = total_mins % 60;
        return if mins == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {mins}m")
        };
    }
    let days = total_mins / 1_440;
    let hours = (total_mins % 1_440) / 60;
    if hours == 0 {
        format!("{days}d")
    } else {
        format!("{days}d {hours}h")
    }
}

/// Parse an hourly rate fact such as `"$0.59/h"`, `"€0.42/hr"`, or `"0.59"` into
/// `(currency_prefix, rate_per_hour)`.
#[must_use]
pub fn parse_hourly_rate(price: &str) -> Option<(&str, f64)> {
    let trimmed = price.trim();
    let lower = trimmed.to_ascii_lowercase();
    let base_len = if lower.ends_with("/hour") {
        trimmed.len() - 5
    } else if lower.ends_with("/hr") {
        trimmed.len() - 3
    } else if lower.ends_with("/h") {
        trimmed.len() - 2
    } else {
        trimmed.len()
    };
    let core = trimmed.get(..base_len)?.trim();
    let digit_idx = core.find(|ch: char| ch.is_ascii_digit())?;
    let (prefix, num_part) = core.split_at(digit_idx);
    if prefix.contains('-') || prefix.contains('+') {
        return None;
    }
    let rate: f64 = num_part.trim().parse().ok()?;
    if !rate.is_finite() || !(0.0..=1_000_000.0).contains(&rate) {
        return None;
    }
    Some((prefix, rate))
}

#[allow(clippy::cast_precision_loss)]
fn accrued_cost(rate_per_hour: f64, elapsed_millis: i64) -> f64 {
    rate_per_hour * (elapsed_millis.max(0) as f64) / 3_600_000.0
}

/// Format a non-negative idle duration in milliseconds as a compact label
/// (`Idle <1m`, `Idle 24 m`, `Idle 3 h`, `Idle 2 d`).
#[must_use]
pub fn format_idle_millis(elapsed_millis: i64) -> String {
    let total_mins = elapsed_millis.max(0) / 60_000;
    if total_mins == 0 {
        return "Idle <1m".to_owned();
    }
    if total_mins < 60 {
        return format!("Idle {total_mins} m");
    }
    if total_mins < 1_440 {
        let hours = total_mins / 60;
        return format!("Idle {hours} h");
    }
    let days = total_mins / 1_440;
    format!("Idle {days} d")
}

/// Footer cost term for machines whose price is unknown.
const UNKNOWN_COST: &str = "?";
/// Footer hourly label when no running machine has a price.
const UNKNOWN_HOURLY_RATE: &str = "?/h";

/// Input describing one machine's pricing and start time for footer cost totals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MachineCostInput<'a> {
    pub price_per_hour: Option<&'a str>,
    pub started_at_millis: Option<i64>,
}

/// Aggregated hourly rate and today's accrued cost for one currency prefix.
#[derive(Clone, Debug, PartialEq)]
pub struct CurrencyCostGroup {
    pub currency_prefix: String,
    pub machine_count: usize,
    pub hourly_rate: f64,
    pub today_cost: Option<f64>,
}

/// Aggregated hourly rates and today's accrued costs across machines with a
/// parsable hourly rate, grouped by currency prefix.
///
/// `unpriced_count` counts running machines (with `started_at_millis`) that
/// have no `price_per_hour`: their cost is unknown, so the totals are only a
/// lower bound when it is above zero.
#[derive(Clone, Debug, PartialEq)]
pub struct MachinesCostSummary {
    pub groups: Vec<CurrencyCostGroup>,
    pub unpriced_count: usize,
}

impl MachinesCostSummary {
    /// Whether at least one currency group has an accrued cost for today.
    #[must_use]
    pub fn has_today_cost(&self) -> bool {
        self.groups.iter().any(|group| group.today_cost.is_some())
    }

    /// Format the summary for the sidebar Machines footer header, such as
    /// `"$0.78/h · $1.77 today"`, `"$0.69/h + €0.42/h · $1.50 + €0.80 today"`,
    /// or `"$0.78/h"`. Unpriced running machines add an unknown term: the
    /// label becomes `"$0.24/h + ? · $0.80 + ? today"`, or `"?/h"` when no
    /// machine has a price.
    #[must_use]
    pub fn format_label(&self) -> String {
        let mut hourly_parts: Vec<String> = self
            .groups
            .iter()
            .map(|group| format!("{}{:.2}/h", group.currency_prefix, group.hourly_rate))
            .collect();
        let mut today_parts: Vec<String> = self
            .groups
            .iter()
            .filter_map(|group| {
                group
                    .today_cost
                    .map(|today| format!("{}{:.2}", group.currency_prefix, today))
            })
            .collect();
        if self.unpriced_count > 0 {
            if hourly_parts.is_empty() {
                hourly_parts.push(UNKNOWN_HOURLY_RATE.to_owned());
            } else {
                hourly_parts.push(UNKNOWN_COST.to_owned());
            }
            if !today_parts.is_empty() {
                today_parts.push(UNKNOWN_COST.to_owned());
            }
        }
        let hourly = hourly_parts.join(" + ");
        if today_parts.is_empty() {
            hourly
        } else {
            format!("{hourly} \u{00b7} {} today", today_parts.join(" + "))
        }
    }

    /// Hover text that names the unpriced machines, such as
    /// `"2 running machines have no price"`, or `None` when every running
    /// machine has a price.
    #[must_use]
    pub fn unpriced_note(&self) -> Option<String> {
        match self.unpriced_count {
            0 => None,
            1 => Some("1 running machine has no price".to_owned()),
            count => Some(format!("{count} running machines have no price")),
        }
    }
}

/// Sum hourly rates and today's accrued cost across machines with a parsable
/// hourly rate, grouped by currency prefix.
///
/// Only machines with a parsable `price_per_hour` contribute to `hourly_rate`.
/// A machine with `started_at_millis` and no `price_per_hour` counts in
/// `unpriced_count`; an unparsable price (such as `"free"`) is a deliberate
/// label and does not count.
/// Only priced machines with a `started_at_millis` contribute to `today_cost`,
/// accruing from `started_at_millis.max(midnight_millis)` up to `now_millis`.
/// An empty currency prefix joins the sole non-empty prefix when exactly one
/// exists; otherwise it forms its own unprefixed group. Groups are ordered by
/// descending machine count, then ascending currency prefix text.
#[must_use]
pub fn summarize_machines_cost(
    machines: &[MachineCostInput<'_>],
    now_millis: i64,
    midnight_millis: i64,
) -> Option<MachinesCostSummary> {
    let mut parsed: Vec<(&str, f64, Option<f64>)> = Vec::new();
    let mut unpriced_count = 0;
    for machine in machines {
        let Some(price) = machine.price_per_hour.filter(|price| !price.trim().is_empty()) else {
            if machine.started_at_millis.is_some() {
                unpriced_count += 1;
            }
            continue;
        };
        let Some((prefix, rate)) = parse_hourly_rate(price) else {
            continue;
        };
        let today = machine.started_at_millis.map(|started| {
            let effective_start = started.max(midnight_millis);
            let elapsed_ms = now_millis.saturating_sub(effective_start).max(0);
            accrued_cost(rate, elapsed_ms)
        });
        parsed.push((prefix, rate, today));
    }

    if parsed.is_empty() && unpriced_count == 0 {
        return None;
    }

    let mut non_empty_prefixes = BTreeSet::new();
    for &(prefix, _, _) in &parsed {
        if !prefix.is_empty() {
            non_empty_prefixes.insert(prefix);
        }
    }
    let sole_non_empty = (non_empty_prefixes.len() == 1)
        .then(|| non_empty_prefixes.into_iter().next())
        .flatten();

    let mut by_prefix: BTreeMap<&str, CurrencyCostGroup> = BTreeMap::new();
    for (prefix, rate, today) in parsed {
        let key = if prefix.is_empty() {
            sole_non_empty.unwrap_or("")
        } else {
            prefix
        };
        let entry = by_prefix.entry(key).or_insert_with(|| CurrencyCostGroup {
            currency_prefix: key.to_owned(),
            machine_count: 0,
            hourly_rate: 0.0,
            today_cost: None,
        });
        entry.machine_count += 1;
        entry.hourly_rate += rate;
        if let Some(today_delta) = today {
            entry.today_cost = Some(entry.today_cost.unwrap_or(0.0) + today_delta);
        }
    }

    let mut groups: Vec<CurrencyCostGroup> = by_prefix.into_values().collect();
    groups.sort_by(|a, b| {
        b.machine_count
            .cmp(&a.machine_count)
            .then_with(|| a.currency_prefix.cmp(&b.currency_prefix))
    });

    Some(MachinesCostSummary { groups, unpriced_count })
}

/// Unix epoch milliseconds of local midnight (`00:00:00` local time) for the
/// calendar day containing `now_millis` at `utc_offset_seconds`.
#[must_use]
pub fn local_midnight_millis(now_millis: i64, utc_offset_seconds: i32) -> i64 {
    const DAY_MILLIS: i64 = 86_400_000;
    let offset_ms = i64::from(utc_offset_seconds) * 1_000;
    let local_ms = now_millis.saturating_add(offset_ms);
    let local_midnight = local_ms.div_euclid(DAY_MILLIS) * DAY_MILLIS;
    local_midnight.saturating_sub(offset_ms)
}

/// Best-effort local UTC offset in seconds at `now_millis`, falling back to `0`
/// (UTC) if the OS timezone offset cannot be queried.
#[must_use]
pub fn local_utc_offset_seconds(now_millis: i64) -> i32 {
    let now_secs = now_millis.div_euclid(1_000);
    let Ok(conn) = rusqlite::Connection::open_in_memory() else {
        return 0;
    };
    conn.query_row(
        "SELECT CAST(strftime('%s', ?1, 'unixepoch', 'localtime') AS INTEGER) - ?1",
        [now_secs],
        |row| row.get::<_, i64>(0),
    )
    .ok()
    .and_then(|offset| i32::try_from(offset).ok())
    .unwrap_or(0)
}

/// Current wall-clock timestamp in Unix epoch milliseconds (minimum `1`).
#[must_use]
pub fn current_unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .filter(|millis| *millis > 0)
        .unwrap_or(1)
}
