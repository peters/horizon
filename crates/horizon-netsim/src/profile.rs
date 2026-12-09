//! Canonical network impairment profile table.
//!
//! Every profile is defined once here in terms of delay, jitter, loss, rate
//! limits, and periodic gaps. Both the userspace TCP simulator and the Linux
//! `tc netem` scripts derive their parameters from this table.

use std::fmt::{self, Write as _};
use std::str::FromStr;
use std::time::Duration;

use thiserror::Error;

use crate::NetSimError;

/// Maximum allowed custom one-way delay in milliseconds (5 seconds).
pub const MAX_CUSTOM_DELAY_MS: u64 = 5_000;
/// Maximum allowed custom symmetric jitter bound in milliseconds (2 seconds).
pub const MAX_CUSTOM_JITTER_MS: u64 = 2_000;
/// Maximum allowed custom packet loss percentage (50%).
pub const MAX_CUSTOM_LOSS_PERCENT: f64 = 50.0;
/// Minimum allowed custom direction rate limit in kbit/s.
pub const MIN_CUSTOM_RATE_KBIT: u64 = 10;
/// Maximum allowed custom direction rate limit in kbit/s (1 Gbit/s).
pub const MAX_CUSTOM_RATE_KBIT: u64 = 1_000_000;
/// Minimum allowed interval between periodic blackouts in seconds.
pub const MIN_BLACKOUT_EVERY_SECS: u64 = 5;
/// Maximum allowed interval between periodic blackouts in seconds (1 hour).
pub const MAX_BLACKOUT_EVERY_SECS: u64 = 3_600;
/// Minimum allowed periodic blackout duration in seconds.
pub const MIN_BLACKOUT_FOR_SECS: u64 = 1;
/// Maximum allowed periodic blackout duration in seconds (5 minutes).
pub const MAX_BLACKOUT_FOR_SECS: u64 = 300;

/// Typed validation error for [`CustomLinkParams`].
#[derive(Debug, Clone, PartialEq, Error)]
pub enum CustomParamError {
    /// One-way delay exceeded [`MAX_CUSTOM_DELAY_MS`].
    #[error("delay_ms {0} is out of bounds; allowed range is 0..={MAX_CUSTOM_DELAY_MS}")]
    DelayOutOfBounds(u64),
    /// Jitter bound exceeded [`MAX_CUSTOM_JITTER_MS`].
    #[error("jitter_ms {0} is out of bounds; allowed range is 0..={MAX_CUSTOM_JITTER_MS}")]
    JitterOutOfBounds(u64),
    /// Loss percentage was NaN, infinite, negative, or above [`MAX_CUSTOM_LOSS_PERCENT`].
    #[error("loss_percent {0} is out of bounds; allowed range is 0.0..={MAX_CUSTOM_LOSS_PERCENT}")]
    LossOutOfBounds(f64),
    /// Downstream rate limit was outside [`MIN_CUSTOM_RATE_KBIT`]..=[`MAX_CUSTOM_RATE_KBIT`].
    #[error("down_kbit {0} is out of bounds; allowed range is {MIN_CUSTOM_RATE_KBIT}..={MAX_CUSTOM_RATE_KBIT}")]
    DownKbitOutOfBounds(u64),
    /// Upstream rate limit was outside [`MIN_CUSTOM_RATE_KBIT`]..=[`MAX_CUSTOM_RATE_KBIT`].
    #[error("up_kbit {0} is out of bounds; allowed range is {MIN_CUSTOM_RATE_KBIT}..={MAX_CUSTOM_RATE_KBIT}")]
    UpKbitOutOfBounds(u64),
    /// Only one of `blackout_every_secs` and `blackout_for_secs` was set.
    #[error("blackout_every_secs and blackout_for_secs must be provided together")]
    BlackoutPairIncomplete,
    /// Periodic blackout interval was outside [`MIN_BLACKOUT_EVERY_SECS`]..=[`MAX_BLACKOUT_EVERY_SECS`].
    #[error(
        "blackout_every_secs {0} is out of bounds; allowed range is {MIN_BLACKOUT_EVERY_SECS}..={MAX_BLACKOUT_EVERY_SECS}"
    )]
    BlackoutEveryOutOfBounds(u64),
    /// Periodic blackout duration was outside [`MIN_BLACKOUT_FOR_SECS`]..=[`MAX_BLACKOUT_FOR_SECS`].
    #[error(
        "blackout_for_secs {0} is out of bounds; allowed range is {MIN_BLACKOUT_FOR_SECS}..={MAX_BLACKOUT_FOR_SECS}"
    )]
    BlackoutForOutOfBounds(u64),
}

impl CustomParamError {
    /// Stable machine-readable error code shared across CLI, UI, and MCP.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::DelayOutOfBounds(_) => "delay_out_of_bounds",
            Self::JitterOutOfBounds(_) => "jitter_out_of_bounds",
            Self::LossOutOfBounds(_) => "loss_out_of_bounds",
            Self::DownKbitOutOfBounds(_) => "down_kbit_out_of_bounds",
            Self::UpKbitOutOfBounds(_) => "up_kbit_out_of_bounds",
            Self::BlackoutPairIncomplete => "invalid_blackout",
            Self::BlackoutEveryOutOfBounds(_) => "blackout_every_out_of_bounds",
            Self::BlackoutForOutOfBounds(_) => "blackout_for_out_of_bounds",
        }
    }
}

/// Validated custom network impairment parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CustomLinkParams {
    /// Base one-way propagation delay in milliseconds.
    pub delay_ms: u64,
    /// Symmetric one-way jitter bound in milliseconds (`+-jitter_ms`).
    pub jitter_ms: u64,
    /// Packet loss probability in permille (tenths of a percent, `0..=500`).
    pub loss_permille: u16,
    /// Optional downstream (target -> client) rate limit in kbit/s.
    pub rate_down_kbit: Option<u64>,
    /// Optional upstream (client -> target) rate limit in kbit/s.
    pub rate_up_kbit: Option<u64>,
    /// Optional periodic full-link blackout schedule.
    pub gap: Option<GapSchedule>,
}

impl CustomLinkParams {
    /// Validates and constructs custom impairment parameters.
    ///
    /// # Errors
    /// Returns [`CustomParamError`] if any field is outside its allowed range.
    pub fn validated(
        delay_ms: u64,
        jitter_ms: u64,
        loss_percent: f64,
        down_kbit: Option<u64>,
        up_kbit: Option<u64>,
        blackout_every_secs: Option<u64>,
        blackout_for_secs: Option<u64>,
    ) -> Result<Self, CustomParamError> {
        if delay_ms > MAX_CUSTOM_DELAY_MS {
            return Err(CustomParamError::DelayOutOfBounds(delay_ms));
        }
        if jitter_ms > MAX_CUSTOM_JITTER_MS {
            return Err(CustomParamError::JitterOutOfBounds(jitter_ms));
        }
        if !loss_percent.is_finite() || !(0.0..=MAX_CUSTOM_LOSS_PERCENT).contains(&loss_percent) {
            return Err(CustomParamError::LossOutOfBounds(loss_percent));
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let loss_permille = (loss_percent * 10.0).round().clamp(0.0, 500.0) as u16;
        if let Some(down) = down_kbit
            && !(MIN_CUSTOM_RATE_KBIT..=MAX_CUSTOM_RATE_KBIT).contains(&down)
        {
            return Err(CustomParamError::DownKbitOutOfBounds(down));
        }
        if let Some(up) = up_kbit
            && !(MIN_CUSTOM_RATE_KBIT..=MAX_CUSTOM_RATE_KBIT).contains(&up)
        {
            return Err(CustomParamError::UpKbitOutOfBounds(up));
        }
        let gap = match (blackout_every_secs, blackout_for_secs) {
            (None, None) => None,
            (Some(_), None) | (None, Some(_)) => return Err(CustomParamError::BlackoutPairIncomplete),
            (Some(every), Some(dur)) => {
                if !(MIN_BLACKOUT_EVERY_SECS..=MAX_BLACKOUT_EVERY_SECS).contains(&every) {
                    return Err(CustomParamError::BlackoutEveryOutOfBounds(every));
                }
                if !(MIN_BLACKOUT_FOR_SECS..=MAX_BLACKOUT_FOR_SECS).contains(&dur) {
                    return Err(CustomParamError::BlackoutForOutOfBounds(dur));
                }
                Some(GapSchedule::new(every.saturating_mul(1_000), dur.saturating_mul(1_000)))
            }
        };
        Ok(Self {
            delay_ms,
            jitter_ms,
            loss_permille,
            rate_down_kbit: down_kbit,
            rate_up_kbit: up_kbit,
            gap,
        })
    }

    /// Converts these custom parameters into a [`NetworkProfile`] for [`crate::DirectionShaper`].
    #[must_use]
    pub const fn as_network_profile(self) -> NetworkProfile {
        NetworkProfile {
            name: ProfileName::Clean,
            delay_ms: self.delay_ms,
            jitter_ms: self.jitter_ms,
            loss_permille: self.loss_permille,
            rate_down_kbit: self.rate_down_kbit,
            rate_up_kbit: self.rate_up_kbit,
            gap: self.gap,
        }
    }

    /// Loss percentage derived from `loss_permille`.
    #[must_use]
    pub fn loss_percent(self) -> f64 {
        f64::from(self.loss_permille) / 10.0
    }

    /// Formats a short one-line numeric summary of these parameters.
    #[must_use]
    pub fn one_line_summary(self) -> String {
        self.as_network_profile().one_line_summary()
    }
}

/// Either a canonical named profile or a validated custom parameter set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkSpec {
    /// One of the canonical named profiles.
    Profile(ProfileName),
    /// An explicit validated custom parameter set.
    Custom(CustomLinkParams),
}

impl LinkSpec {
    /// Short display label: the canonical profile name, or `"custom"`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Profile(name) => name.as_str(),
            Self::Custom(_) => "custom",
        }
    }

    /// Returns the canonical profile name if this spec is a named profile.
    #[must_use]
    pub const fn profile_name(self) -> Option<ProfileName> {
        match self {
            Self::Profile(name) => Some(name),
            Self::Custom(_) => None,
        }
    }

    /// Returns the custom parameters if this spec is custom.
    #[must_use]
    pub const fn custom_params(self) -> Option<CustomLinkParams> {
        match self {
            Self::Profile(_) => None,
            Self::Custom(params) => Some(params),
        }
    }

    /// Converts this spec into a [`NetworkProfile`] for the shaper and proxy.
    #[must_use]
    pub const fn as_network_profile(self) -> NetworkProfile {
        match self {
            Self::Profile(name) => name.profile(),
            Self::Custom(params) => params.as_network_profile(),
        }
    }

    /// Formats a short one-line numeric summary derived from the active parameters.
    #[must_use]
    pub fn one_line_summary(self) -> String {
        self.as_network_profile().one_line_summary()
    }
}

/// Traffic direction relative to the away device (client) and home/hub (target).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Away device (client) to home or hub (target).
    Up,
    /// Home or hub (target) to away device (client).
    Down,
}

impl Direction {
    /// Canonical lowercase name of this direction.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

impl FromStr for Direction {
    type Err = NetSimError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "up" | "egress" => Ok(Self::Up),
            "down" | "ingress" => Ok(Self::Down),
            other => Err(NetSimError::UnknownDirection(other.to_owned())),
        }
    }
}

/// Periodic full-link gap where no bytes pass while TCP connections stay open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GapSchedule {
    /// Healthy interval before each gap, in milliseconds.
    pub interval_ms: u64,
    /// Gap duration during which bytes are held, in milliseconds.
    pub duration_ms: u64,
}

impl GapSchedule {
    /// Creates a new periodic gap schedule from millisecond values.
    #[must_use]
    pub const fn new(interval_ms: u64, duration_ms: u64) -> Self {
        Self {
            interval_ms,
            duration_ms,
        }
    }

    /// Healthy interval before each gap.
    #[must_use]
    pub const fn interval(self) -> Duration {
        Duration::from_millis(self.interval_ms)
    }

    /// Duration of each gap.
    #[must_use]
    pub const fn duration(self) -> Duration {
        Duration::from_millis(self.duration_ms)
    }

    /// Total cycle length (`interval_ms + duration_ms`).
    #[must_use]
    pub const fn cycle_ms(self) -> u64 {
        self.interval_ms.saturating_add(self.duration_ms)
    }
}

/// Named network impairment profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileName {
    /// No impairment.
    Clean,
    /// 50 ms +- 10 ms each way, 0.5% loss.
    MidHaul,
    /// 150 ms +- 20 ms each way, 0.5% loss.
    LongHaul,
    /// 25 ms +- 15 ms each way, 1% loss, 1 s gap every 15 s.
    Satellite,
    /// 150 ms +- 50 ms each way, 4% loss, 3 Mbit/s down / 1 Mbit/s up, 3 s gap every 60 s.
    LossyMobile,
    /// 150 ms +- 20 ms each way, 2% loss, 5 s gap every 30 s.
    Blackout,
    /// 180 ms +- 100 ms each way (160 to 560 ms RTT), 3.5% loss, 1.5 Mbit/s down / 500 kbit/s up, 5 s gap every 30 s.
    Train,
    /// 200 ms +- 30 ms each way (~400 ms RTT), 3% loss, 200 kbit/s down / 120 kbit/s up.
    WeakCell,
    /// 350 ms +- 25 ms each way (~700 ms RTT), 1% loss.
    GeoSatellite,
}

impl ProfileName {
    /// All canonical profile names in table order.
    pub const ALL: [Self; 9] = [
        Self::Clean,
        Self::MidHaul,
        Self::LongHaul,
        Self::Satellite,
        Self::LossyMobile,
        Self::Blackout,
        Self::Train,
        Self::WeakCell,
        Self::GeoSatellite,
    ];

    /// Canonical CLI identifier for this profile.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::MidHaul => "mid-haul",
            Self::LongHaul => "long-haul",
            Self::Satellite => "satellite",
            Self::LossyMobile => "lossy-mobile",
            Self::Blackout => "blackout",
            Self::Train => "train",
            Self::WeakCell => "weak-cell",
            Self::GeoSatellite => "geo-satellite",
        }
    }

    /// Returns the immutable parameter record for this profile.
    #[must_use]
    pub const fn profile(self) -> NetworkProfile {
        match self {
            Self::Clean => NetworkProfile {
                name: Self::Clean,
                delay_ms: 0,
                jitter_ms: 0,
                loss_permille: 0,
                rate_down_kbit: None,
                rate_up_kbit: None,
                gap: None,
            },
            Self::MidHaul => NetworkProfile {
                name: Self::MidHaul,
                delay_ms: 50,
                jitter_ms: 10,
                loss_permille: 5,
                rate_down_kbit: None,
                rate_up_kbit: None,
                gap: None,
            },
            Self::LongHaul => NetworkProfile {
                name: Self::LongHaul,
                delay_ms: 150,
                jitter_ms: 20,
                loss_permille: 5,
                rate_down_kbit: None,
                rate_up_kbit: None,
                gap: None,
            },
            Self::Satellite => NetworkProfile {
                name: Self::Satellite,
                delay_ms: 25,
                jitter_ms: 15,
                loss_permille: 10,
                rate_down_kbit: None,
                rate_up_kbit: None,
                gap: Some(GapSchedule::new(15_000, 1_000)),
            },
            Self::LossyMobile => NetworkProfile {
                name: Self::LossyMobile,
                delay_ms: 150,
                jitter_ms: 50,
                loss_permille: 40,
                rate_down_kbit: Some(3_000),
                rate_up_kbit: Some(1_000),
                gap: Some(GapSchedule::new(60_000, 3_000)),
            },
            Self::Blackout => NetworkProfile {
                name: Self::Blackout,
                delay_ms: 150,
                jitter_ms: 20,
                loss_permille: 20,
                rate_down_kbit: None,
                rate_up_kbit: None,
                gap: Some(GapSchedule::new(30_000, 5_000)),
            },
            Self::Train => NetworkProfile {
                name: Self::Train,
                delay_ms: 180,
                jitter_ms: 100,
                loss_permille: 35,
                rate_down_kbit: Some(1_500),
                rate_up_kbit: Some(500),
                gap: Some(GapSchedule::new(30_000, 5_000)),
            },
            Self::WeakCell => NetworkProfile {
                name: Self::WeakCell,
                delay_ms: 200,
                jitter_ms: 30,
                loss_permille: 30,
                rate_down_kbit: Some(200),
                rate_up_kbit: Some(120),
                gap: None,
            },
            Self::GeoSatellite => NetworkProfile {
                name: Self::GeoSatellite,
                delay_ms: 350,
                jitter_ms: 25,
                loss_permille: 10,
                rate_down_kbit: None,
                rate_up_kbit: None,
                gap: None,
            },
        }
    }
}

impl fmt::Display for ProfileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProfileName {
    type Err = NetSimError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "clean" => Ok(Self::Clean),
            "mid-haul" => Ok(Self::MidHaul),
            "long-haul" => Ok(Self::LongHaul),
            "satellite" => Ok(Self::Satellite),
            "lossy-mobile" => Ok(Self::LossyMobile),
            "blackout" => Ok(Self::Blackout),
            "train" => Ok(Self::Train),
            "weak-cell" => Ok(Self::WeakCell),
            "geo-satellite" => Ok(Self::GeoSatellite),
            other => Err(NetSimError::UnknownProfile(other.to_owned())),
        }
    }
}

/// Complete numeric specification of a network impairment profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkProfile {
    /// Canonical profile identifier.
    pub name: ProfileName,
    /// Base one-way propagation delay in milliseconds (applied per direction).
    pub delay_ms: u64,
    /// Symmetric one-way jitter bound in milliseconds (`+-jitter_ms`).
    pub jitter_ms: u64,
    /// Packet loss probability in permille (tenths of a percent, e.g. `5` = `0.5%`, `20` = `2%`).
    pub loss_permille: u16,
    /// Optional downstream (target -> client) rate limit in kbit/s.
    pub rate_down_kbit: Option<u64>,
    /// Optional upstream (client -> target) rate limit in kbit/s.
    pub rate_up_kbit: Option<u64>,
    /// Optional periodic full-link gap schedule.
    pub gap: Option<GapSchedule>,
}

/// Minimum TCP retransmission timeout modeled by the userspace loss-to-stall shaper,
/// matching Linux `TCP_RTO_MIN` (200 ms).
pub const MIN_RTO_STALL_MS: u64 = 200;

impl NetworkProfile {
    /// Returns all canonical profiles in table order.
    #[must_use]
    pub const fn all() -> [Self; 9] {
        [
            ProfileName::Clean.profile(),
            ProfileName::MidHaul.profile(),
            ProfileName::LongHaul.profile(),
            ProfileName::Satellite.profile(),
            ProfileName::LossyMobile.profile(),
            ProfileName::Blackout.profile(),
            ProfileName::Train.profile(),
            ProfileName::WeakCell.profile(),
            ProfileName::GeoSatellite.profile(),
        ]
    }

    /// Returns the rate limit in kbit/s for the requested direction.
    #[must_use]
    pub const fn rate_kbit(self, direction: Direction) -> Option<u64> {
        match direction {
            Direction::Up => self.rate_up_kbit,
            Direction::Down => self.rate_down_kbit,
        }
    }

    /// Computes the RTO-like stall duration in milliseconds for a simulated loss event.
    ///
    /// Userspace TCP cannot drop individual IP packets. The shaper draws the loss once
    /// for each 1448-byte segment that a chunk spans, and a chunk with any lost segment
    /// stalls by `max(200 ms, 2 * delay_ms + 2 * jitter_ms)`
    /// (approximately one RTT plus two jitter margins, floored at Linux `TCP_RTO_MIN`).
    #[must_use]
    pub const fn rto_stall_ms(self) -> u64 {
        if self.loss_permille == 0 {
            return 0;
        }
        let rtt_plus_var = self
            .delay_ms
            .saturating_mul(2)
            .saturating_add(self.jitter_ms.saturating_mul(2));
        if rtt_plus_var < MIN_RTO_STALL_MS {
            MIN_RTO_STALL_MS
        } else {
            rtt_plus_var
        }
    }

    /// Formats the loss percentage string (for example `0%`, `0.5%`, `2%`, `4%`).
    #[must_use]
    pub fn loss_percent_string(self) -> String {
        let whole = self.loss_permille / 10;
        let frac = self.loss_permille % 10;
        if frac == 0 {
            format!("{whole}%")
        } else {
            format!("{whole}.{frac}%")
        }
    }

    /// Formats a short one-line numeric summary derived from this profile's canonical fields.
    #[must_use]
    pub fn one_line_summary(self) -> String {
        if self.delay_ms == 0
            && self.jitter_ms == 0
            && self.loss_permille == 0
            && self.rate_down_kbit.is_none()
            && self.rate_up_kbit.is_none()
            && self.gap.is_none()
        {
            return "0 ms delay, 0% loss".to_owned();
        }
        let mut parts: Vec<String> = Vec::new();
        if self.delay_ms > 0 || self.jitter_ms > 0 {
            if self.jitter_ms > 0 {
                parts.push(format!("{} ms +- {} ms each way", self.delay_ms, self.jitter_ms));
            } else {
                parts.push(format!("{} ms each way", self.delay_ms));
            }
        }
        if self.loss_permille > 0 {
            parts.push(format!("{} loss", self.loss_percent_string()));
        }
        match (self.rate_down_kbit, self.rate_up_kbit) {
            (Some(down), Some(up)) => parts.push(format!("{} down / {} up", format_rate(down), format_rate(up))),
            (Some(down), None) => parts.push(format!("{} down", format_rate(down))),
            (None, Some(up)) => parts.push(format!("{} up", format_rate(up))),
            (None, None) => {}
        }
        if let Some(gap) = self.gap {
            parts.push(format!(
                "{} s gap every {} s",
                gap.duration_ms / 1_000,
                gap.interval_ms / 1_000
            ));
        }
        parts.join(", ")
    }

    /// Formats the `tc qdisc ... netem` arguments for the given direction.
    #[must_use]
    pub fn tc_netem_args(self, direction: Direction) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.delay_ms > 0 || self.jitter_ms > 0 {
            if self.jitter_ms > 0 {
                parts.push(format!("delay {}ms {}ms", self.delay_ms, self.jitter_ms));
            } else {
                parts.push(format!("delay {}ms", self.delay_ms));
            }
        }
        if self.loss_permille > 0 {
            parts.push(format!("loss {}", self.loss_percent_string()));
        }
        if let Some(rate) = self.rate_kbit(direction) {
            parts.push(format!("rate {rate}kbit"));
        }
        if parts.is_empty() {
            "delay 0ms".to_owned()
        } else {
            parts.join(" ")
        }
    }

    /// Formats shell-safe `KEY=VALUE` assignments for `scripts/qualify-sync-netem.sh`
    /// and `scripts/netsim-shape.sh`.
    #[must_use]
    pub fn shell_assignments(self) -> String {
        let (gap_interval_secs, gap_duration_secs) = match self.gap {
            Some(g) => (g.interval_ms / 1_000, g.duration_ms / 1_000),
            None => (0, 0),
        };
        let mut out = String::new();
        let _ = writeln!(out, "PROFILE_NAME={}", self.name.as_str());
        let _ = writeln!(out, "DELAY_MS={}", self.delay_ms);
        let _ = writeln!(out, "JITTER_MS={}", self.jitter_ms);
        let _ = writeln!(out, "LOSS_PCT={}", self.loss_percent_string());
        let _ = writeln!(out, "RATE_UP_KBIT={}", self.rate_up_kbit.unwrap_or(0));
        let _ = writeln!(out, "RATE_DOWN_KBIT={}", self.rate_down_kbit.unwrap_or(0));
        let _ = writeln!(out, "GAP_INTERVAL_SECS={gap_interval_secs}");
        let _ = writeln!(out, "GAP_DURATION_SECS={gap_duration_secs}");
        let _ = writeln!(out, "NETEM_UP='{}'", self.tc_netem_args(Direction::Up));
        let _ = writeln!(out, "NETEM_DOWN='{}'", self.tc_netem_args(Direction::Down));
        out
    }
}

fn format_rate(kbit: u64) -> String {
    if kbit >= 1_000 && kbit.is_multiple_of(1_000) {
        format!("{} Mbit/s", kbit / 1_000)
    } else {
        format!("{kbit} kbit/s")
    }
}

/// Formats the canonical profile table for terminal display.
#[must_use]
pub fn format_profile_table() -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<14} {:<16} {:<8} {:<18} {:<14} RTO STALL",
        "PROFILE", "ONE-WAY DELAY", "LOSS", "RATE (DOWN/UP)", "GAP"
    );
    for p in NetworkProfile::all() {
        let delay = if p.delay_ms == 0 && p.jitter_ms == 0 {
            "0 ms".to_owned()
        } else {
            format!("{} ms +- {} ms", p.delay_ms, p.jitter_ms)
        };
        let loss = p.loss_percent_string();
        let rate = match (p.rate_down_kbit, p.rate_up_kbit) {
            (Some(down), Some(up)) => format!("{down} / {up} kbit/s"),
            (Some(down), None) => format!("{down} / unlimited"),
            (None, Some(up)) => format!("unlimited / {up}"),
            (None, None) => "unlimited".to_owned(),
        };
        let gap = match p.gap {
            Some(g) => format!("{}s / {}s", g.duration_ms / 1_000, g.interval_ms / 1_000),
            None => "none".to_owned(),
        };
        let rto = if p.rto_stall_ms() == 0 {
            "0 ms".to_owned()
        } else {
            format!("{} ms", p.rto_stall_ms())
        };
        let _ = writeln!(
            out,
            "{:<14} {:<16} {:<8} {:<18} {:<14} {}",
            p.name.as_str(),
            delay,
            loss,
            rate,
            gap,
            rto
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_names_round_trip() {
        for name in ProfileName::ALL {
            let parsed: ProfileName = name.as_str().parse().expect("parse canonical profile");
            assert_eq!(parsed, name);
            assert_eq!(name.profile().name, name);
        }
        assert!("unknown".parse::<ProfileName>().is_err());
    }

    #[test]
    fn canonical_profile_numbers_match_specification() {
        let clean = ProfileName::Clean.profile();
        assert_eq!(clean.delay_ms, 0);
        assert_eq!(clean.jitter_ms, 0);
        assert_eq!(clean.loss_permille, 0);
        assert_eq!(clean.rto_stall_ms(), 0);
        assert_eq!(clean.tc_netem_args(Direction::Up), "delay 0ms");

        let mh = ProfileName::MidHaul.profile();
        assert_eq!((mh.delay_ms, mh.jitter_ms, mh.loss_permille), (50, 10, 5));
        assert_eq!(mh.tc_netem_args(Direction::Up), "delay 50ms 10ms loss 0.5%");
        assert_eq!(mh.tc_netem_args(Direction::Down), "delay 50ms 10ms loss 0.5%");
        assert_eq!(mh.rto_stall_ms(), 200);
        assert!(mh.rate_down_kbit.is_none());
        assert!(mh.rate_up_kbit.is_none());
        assert!(mh.gap.is_none());

        let lh = ProfileName::LongHaul.profile();
        assert_eq!((lh.delay_ms, lh.jitter_ms, lh.loss_permille), (150, 20, 5));
        assert_eq!(lh.tc_netem_args(Direction::Up), "delay 150ms 20ms loss 0.5%");
        assert_eq!(lh.rto_stall_ms(), 340);
        assert!(lh.gap.is_none());

        let sat = ProfileName::Satellite.profile();
        assert_eq!((sat.delay_ms, sat.jitter_ms, sat.loss_permille), (25, 15, 10));
        assert_eq!(sat.gap, Some(GapSchedule::new(15_000, 1_000)));
        assert_eq!(sat.rto_stall_ms(), 200);
        assert_eq!(sat.tc_netem_args(Direction::Up), "delay 25ms 15ms loss 1%");

        let mob = ProfileName::LossyMobile.profile();
        assert_eq!((mob.delay_ms, mob.jitter_ms, mob.loss_permille), (150, 50, 40));
        assert_eq!((mob.rate_down_kbit, mob.rate_up_kbit), (Some(3_000), Some(1_000)));
        assert_eq!(mob.gap, Some(GapSchedule::new(60_000, 3_000)));
        assert_eq!(mob.rto_stall_ms(), 400);
        assert_eq!(
            mob.tc_netem_args(Direction::Up),
            "delay 150ms 50ms loss 4% rate 1000kbit"
        );
        assert_eq!(
            mob.tc_netem_args(Direction::Down),
            "delay 150ms 50ms loss 4% rate 3000kbit"
        );

        let blk = ProfileName::Blackout.profile();
        assert_eq!((blk.delay_ms, blk.jitter_ms, blk.loss_permille), (150, 20, 20));
        assert_eq!(blk.gap, Some(GapSchedule::new(30_000, 5_000)));
        assert_eq!(blk.tc_netem_args(Direction::Up), "delay 150ms 20ms loss 2%");

        let trn = ProfileName::Train.profile();
        assert_eq!((trn.delay_ms, trn.jitter_ms, trn.loss_permille), (180, 100, 35));
        assert_eq!((trn.rate_down_kbit, trn.rate_up_kbit), (Some(1_500), Some(500)));
        assert_eq!(trn.gap, Some(GapSchedule::new(30_000, 5_000)));
        assert_eq!(trn.rto_stall_ms(), 560);
        assert_eq!(
            trn.tc_netem_args(Direction::Up),
            "delay 180ms 100ms loss 3.5% rate 500kbit"
        );
        assert_eq!(
            trn.tc_netem_args(Direction::Down),
            "delay 180ms 100ms loss 3.5% rate 1500kbit"
        );

        let wc = ProfileName::WeakCell.profile();
        assert_eq!((wc.delay_ms, wc.jitter_ms, wc.loss_permille), (200, 30, 30));
        assert_eq!((wc.rate_down_kbit, wc.rate_up_kbit), (Some(200), Some(120)));
        assert!(wc.gap.is_none());
        assert_eq!(wc.rto_stall_ms(), 460);
        assert_eq!(wc.tc_netem_args(Direction::Up), "delay 200ms 30ms loss 3% rate 120kbit");
        assert_eq!(
            wc.tc_netem_args(Direction::Down),
            "delay 200ms 30ms loss 3% rate 200kbit"
        );

        let geo = ProfileName::GeoSatellite.profile();
        assert_eq!((geo.delay_ms, geo.jitter_ms, geo.loss_permille), (350, 25, 10));
        assert!(geo.rate_down_kbit.is_none());
        assert!(geo.rate_up_kbit.is_none());
        assert!(geo.gap.is_none());
        assert_eq!(geo.rto_stall_ms(), 750);
        assert_eq!(geo.tc_netem_args(Direction::Up), "delay 350ms 25ms loss 1%");
    }

    #[test]
    fn table_formatter_lists_all_profiles() {
        let table = format_profile_table();
        for name in ProfileName::ALL {
            assert!(table.contains(name.as_str()), "missing {} in table", name.as_str());
        }
    }

    #[test]
    fn one_line_summary_derives_from_canonical_numbers() {
        assert_eq!(ProfileName::Clean.profile().one_line_summary(), "0 ms delay, 0% loss");
        assert_eq!(
            ProfileName::MidHaul.profile().one_line_summary(),
            "50 ms +- 10 ms each way, 0.5% loss"
        );
        assert_eq!(
            ProfileName::LongHaul.profile().one_line_summary(),
            "150 ms +- 20 ms each way, 0.5% loss"
        );
        assert_eq!(
            ProfileName::Satellite.profile().one_line_summary(),
            "25 ms +- 15 ms each way, 1% loss, 1 s gap every 15 s"
        );
        assert_eq!(
            ProfileName::LossyMobile.profile().one_line_summary(),
            "150 ms +- 50 ms each way, 4% loss, 3 Mbit/s down / 1 Mbit/s up, 3 s gap every 60 s"
        );
        assert_eq!(
            ProfileName::Blackout.profile().one_line_summary(),
            "150 ms +- 20 ms each way, 2% loss, 5 s gap every 30 s"
        );
        assert_eq!(
            ProfileName::Train.profile().one_line_summary(),
            "180 ms +- 100 ms each way, 3.5% loss, 1500 kbit/s down / 500 kbit/s up, 5 s gap every 30 s"
        );
        assert_eq!(
            ProfileName::WeakCell.profile().one_line_summary(),
            "200 ms +- 30 ms each way, 3% loss, 200 kbit/s down / 120 kbit/s up"
        );
        assert_eq!(
            ProfileName::GeoSatellite.profile().one_line_summary(),
            "350 ms +- 25 ms each way, 1% loss"
        );
    }

    #[test]
    fn shell_fallback_table_matches_canonical_profiles() {
        let script_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/netsim-profiles.sh");
        let content = std::fs::read_to_string(&script_path).expect("read scripts/netsim-profiles.sh");
        let start = content
            .find("# BEGIN FALLBACK TABLE")
            .expect("missing BEGIN FALLBACK TABLE marker");
        let end = content
            .find("# END FALLBACK TABLE")
            .expect("missing END FALLBACK TABLE marker");
        let table = &content[start..end];

        let mut prev_start: Option<usize> = None;
        for p in NetworkProfile::all() {
            let header = format!("{})", p.name.as_str());
            let block_start = table
                .find(&header)
                .unwrap_or_else(|| panic!("missing shell fallback entry for {}", p.name.as_str()));
            if let Some(prev) = prev_start {
                assert!(
                    block_start > prev,
                    "shell fallback table order mismatch at {}",
                    p.name.as_str()
                );
            }
            prev_start = Some(block_start);
            let rest = &table[block_start..];
            let block_end = rest.find(";;").expect("case arm terminator");
            let block = &rest[..block_end];

            let expected_up = format!("NETEM_UP=\"{}\"", p.tc_netem_args(Direction::Up));
            let expected_down = format!("NETEM_DOWN=\"{}\"", p.tc_netem_args(Direction::Down));
            let (gap_int, gap_dur) = match p.gap {
                Some(g) => (g.interval_ms / 1_000, g.duration_ms / 1_000),
                None => (0, 0),
            };
            let expected_int = format!("GAP_INTERVAL_SECS={gap_int}");
            let expected_dur = format!("GAP_DURATION_SECS={gap_dur}");

            assert!(
                block.contains(&expected_up),
                "{} missing {expected_up}",
                p.name.as_str()
            );
            assert!(
                block.contains(&expected_down),
                "{} missing {expected_down}",
                p.name.as_str()
            );
            assert!(
                block.contains(&expected_int),
                "{} missing {expected_int}",
                p.name.as_str()
            );
            assert!(
                block.contains(&expected_dur),
                "{} missing {expected_dur}",
                p.name.as_str()
            );
        }
    }

    #[test]
    fn custom_link_params_validation_enforces_all_bounds() {
        let min_valid = CustomLinkParams::validated(
            0,
            0,
            0.0,
            Some(MIN_CUSTOM_RATE_KBIT),
            Some(MIN_CUSTOM_RATE_KBIT),
            Some(MIN_BLACKOUT_EVERY_SECS),
            Some(MIN_BLACKOUT_FOR_SECS),
        )
        .expect("min boundaries valid");
        assert_eq!(min_valid.loss_permille, 0);
        assert_eq!(min_valid.gap, Some(GapSchedule::new(5_000, 1_000)));
        assert_eq!(LinkSpec::Custom(min_valid).label(), "custom");

        let max_valid = CustomLinkParams::validated(
            MAX_CUSTOM_DELAY_MS,
            MAX_CUSTOM_JITTER_MS,
            MAX_CUSTOM_LOSS_PERCENT,
            Some(MAX_CUSTOM_RATE_KBIT),
            Some(MAX_CUSTOM_RATE_KBIT),
            Some(MAX_BLACKOUT_EVERY_SECS),
            Some(MAX_BLACKOUT_FOR_SECS),
        )
        .expect("max boundaries valid");
        assert_eq!(max_valid.loss_permille, 500);
        assert_eq!(max_valid.gap, Some(GapSchedule::new(3_600_000, 300_000)));

        let frac = CustomLinkParams::validated(120, 25, 2.5, Some(500), None, None, None).expect("frac");
        assert_eq!(frac.loss_permille, 25);
        assert_eq!(
            frac.one_line_summary(),
            "120 ms +- 25 ms each way, 2.5% loss, 500 kbit/s down"
        );

        let invalid_cases = [
            (
                (MAX_CUSTOM_DELAY_MS + 1, 0, 0.0, None, None, None, None),
                "delay_out_of_bounds",
            ),
            (
                (0, MAX_CUSTOM_JITTER_MS + 1, 0.0, None, None, None, None),
                "jitter_out_of_bounds",
            ),
            ((0, 0, -0.1, None, None, None, None), "loss_out_of_bounds"),
            ((0, 0, 50.1, None, None, None, None), "loss_out_of_bounds"),
            ((0, 0, f64::NAN, None, None, None, None), "loss_out_of_bounds"),
            ((0, 0, f64::INFINITY, None, None, None, None), "loss_out_of_bounds"),
            (
                (0, 0, 0.0, Some(MIN_CUSTOM_RATE_KBIT - 1), None, None, None),
                "down_kbit_out_of_bounds",
            ),
            (
                (0, 0, 0.0, Some(MAX_CUSTOM_RATE_KBIT + 1), None, None, None),
                "down_kbit_out_of_bounds",
            ),
            (
                (0, 0, 0.0, None, Some(MIN_CUSTOM_RATE_KBIT - 1), None, None),
                "up_kbit_out_of_bounds",
            ),
            (
                (0, 0, 0.0, None, Some(MAX_CUSTOM_RATE_KBIT + 1), None, None),
                "up_kbit_out_of_bounds",
            ),
            ((0, 0, 0.0, None, None, Some(30), None), "invalid_blackout"),
            ((0, 0, 0.0, None, None, None, Some(5)), "invalid_blackout"),
            (
                (0, 0, 0.0, None, None, Some(MIN_BLACKOUT_EVERY_SECS - 1), Some(2)),
                "blackout_every_out_of_bounds",
            ),
            (
                (0, 0, 0.0, None, None, Some(MAX_BLACKOUT_EVERY_SECS + 1), Some(2)),
                "blackout_every_out_of_bounds",
            ),
            ((0, 0, 0.0, None, None, Some(30), Some(0)), "blackout_for_out_of_bounds"),
            (
                (0, 0, 0.0, None, None, Some(30), Some(MAX_BLACKOUT_FOR_SECS + 1)),
                "blackout_for_out_of_bounds",
            ),
        ];
        for ((d, j, l, dn, up, be, bf), expected_code) in invalid_cases {
            assert_eq!(
                CustomLinkParams::validated(d, j, l, dn, up, be, bf)
                    .expect_err(expected_code)
                    .code(),
                expected_code
            );
        }
    }
}
