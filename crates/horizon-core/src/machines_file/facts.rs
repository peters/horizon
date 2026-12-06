//! Display metadata, uptime/accrued-cost formatting, and wall-clock helpers
//! for registered machines in `<horizon_home>/machines.json`.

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

/// Input describing one machine's pricing and start time for footer cost totals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MachineCostInput<'a> {
    pub price_per_hour: Option<&'a str>,
    pub started_at_millis: Option<i64>,
}

/// Aggregated hourly rate and today's accrued cost across machines with a
/// parsable hourly rate.
#[derive(Clone, Debug, PartialEq)]
pub struct MachinesCostSummary {
    pub currency_prefix: String,
    pub hourly_rate: f64,
    pub today_cost: Option<f64>,
}

impl MachinesCostSummary {
    /// Format the summary for the sidebar Machines footer header, such as
    /// `"$0.78/h · $1.77 today"` or `"$0.78/h"`.
    #[must_use]
    pub fn format_label(&self) -> String {
        match self.today_cost {
            Some(today) => format!(
                "{}{:.2}/h \u{00b7} {}{:.2} today",
                self.currency_prefix, self.hourly_rate, self.currency_prefix, today
            ),
            None => format!("{}{:.2}/h", self.currency_prefix, self.hourly_rate),
        }
    }
}

/// Sum hourly rates and today's accrued cost across machines with a parsable
/// hourly rate.
///
/// Only machines with a parsable `price_per_hour` contribute to `hourly_rate`.
/// Only priced machines with a `started_at_millis` contribute to `today_cost`,
/// accruing from `started_at_millis.max(midnight_millis)` up to `now_millis`.
#[must_use]
pub fn summarize_machines_cost(
    machines: &[MachineCostInput<'_>],
    now_millis: i64,
    midnight_millis: i64,
) -> Option<MachinesCostSummary> {
    let mut total_hourly = 0.0_f64;
    let mut any_rate = false;
    let mut currency_prefix: Option<&str> = None;
    let mut total_today = 0.0_f64;
    let mut any_today = false;

    for machine in machines {
        let Some(price) = machine.price_per_hour else {
            continue;
        };
        let Some((prefix, rate)) = parse_hourly_rate(price) else {
            continue;
        };
        any_rate = true;
        total_hourly += rate;
        if currency_prefix.is_none() && !prefix.is_empty() {
            currency_prefix = Some(prefix);
        }
        if let Some(started) = machine.started_at_millis {
            let effective_start = started.max(midnight_millis);
            let elapsed_ms = now_millis.saturating_sub(effective_start).max(0);
            total_today += accrued_cost(rate, elapsed_ms);
            any_today = true;
        }
    }

    if !any_rate {
        return None;
    }

    Some(MachinesCostSummary {
        currency_prefix: currency_prefix.unwrap_or("$").to_owned(),
        hourly_rate: total_hourly,
        today_cost: any_today.then_some(total_today),
    })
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
