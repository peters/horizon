#![forbid(unsafe_code)]

//! Userspace TCP link simulator and canonical network impairment profiles.
//!
//! This crate provides:
//! - One profile table (`clean`, `mid-haul`, `long-haul`, `satellite`, `lossy-mobile`, `blackout`,
//!   `train`, `weak-cell`, `geo-satellite`)
//!   shared between tests, the `horizon-netsim` CLI, and `tc netem` shell scripts.
//! - A deterministic per-direction shaper that models one-way delay, jitter without
//!   reordering, RTO-like retransmission stalls for packet loss, token-bucket rate
//!   limits, and periodic radio-style gaps.
//! - A userspace TCP proxy ([`LinkProxy`]) that requires no root privileges and binds
//!   to loopback by default.

pub mod metrics;
pub mod model;
pub mod profile;
pub mod proxy;

use std::io;

use thiserror::Error;

pub use metrics::{
    DelayHistogram, DirectionMeasurement, LinkMeasurements, LinkMetrics, LinkMetricsGuard, LinkStateSnapshot,
};
pub use model::{
    ChunkDecision, Clock, DirectionShaper, GapWindow, ScheduleOutcome, SeededRng, SystemClock, TokenBucket,
};
pub use profile::{
    CustomLinkParams, CustomParamError, Direction, GapSchedule, LinkSpec, MAX_BLACKOUT_EVERY_SECS,
    MAX_BLACKOUT_FOR_SECS, MAX_CUSTOM_DELAY_MS, MAX_CUSTOM_JITTER_MS, MAX_CUSTOM_LOSS_PERCENT, MAX_CUSTOM_RATE_KBIT,
    MIN_BLACKOUT_EVERY_SECS, MIN_BLACKOUT_FOR_SECS, MIN_CUSTOM_RATE_KBIT, NetworkProfile, ProfileName,
    format_profile_table,
};
pub use proxy::{DEFAULT_LISTEN_ADDR, DEFAULT_SEED, LinkProxy, LinkStats, ProxyConfig};

/// Typed errors returned by `horizon-netsim` operations.
#[derive(Debug, Error)]
pub enum NetSimError {
    /// The caller asked for a profile name that is not in the profile table.
    #[error(
        "unknown network profile '{0}' (expected one of: clean, mid-haul, long-haul, satellite, lossy-mobile, blackout, train, weak-cell, geo-satellite)"
    )]
    UnknownProfile(String),
    /// The caller passed an invalid direction name.
    #[error("unknown direction '{0}' (expected 'up' or 'down')")]
    UnknownDirection(String),
    /// The proxy could not bind its local listener socket.
    #[error("failed to bind listener on {addr}: {source}")]
    BindListener {
        /// Requested bind address.
        addr: String,
        /// Underlying OS I/O error.
        #[source]
        source: io::Error,
    },
    /// The proxy could not query its bound local address.
    #[error("failed to read local listener address: {0}")]
    LocalAddr(#[source] io::Error),
    /// The target host:port could not be resolved to any socket address.
    #[error("failed to resolve target '{target}': {source}")]
    ResolveTarget {
        /// Requested target address.
        target: String,
        /// Underlying OS I/O error.
        #[source]
        source: io::Error,
    },
    /// A required CLI option was missing or invalid.
    #[error("{0}")]
    InvalidArgument(String),
    /// The shared [`LinkMetrics`] collector already has an active attached link owner.
    #[error("metrics collector already has an active attached link owner")]
    MetricsAlreadyAttached,
}
