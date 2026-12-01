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
