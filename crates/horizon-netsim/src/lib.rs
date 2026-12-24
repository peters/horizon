#![forbid(unsafe_code)]

//! Userspace TCP link simulator and canonical network impairment profiles.
//!
//! This crate provides:
//! - One profile table (`clean`, `mid-haul`, `long-haul`, `satellite`, `lossy-mobile`, `blackout`,
//!   `train`, `weak-cell`, `geo-satellite`)
//!   shared between tests, the `horizon-netsim` CLI, and `tc netem` shell scripts.
//! - A deterministic model of a TCP connection over the link: one-way delay, jitter without
//!   reordering, packet loss with its retransmissions, the growth of the window, a rate limit
//!   and periodic radio-style gaps.
//! - A userspace TCP proxy ([`LinkProxy`]) that requires no root privileges and binds
//!   to loopback by default.
//! - Commands ([`ControlCommand`]) that make a running link dead, silent or different.

pub mod control;
pub mod metrics;
pub mod model;
mod path;
pub mod profile;
pub mod proxy;
mod tcp;

use std::io;

use thiserror::Error;

/// Version of the model that decides when data arrives. Results of two versions do not compare.
///
/// - 1: a fixed delay for each block that the proxy read, and one fixed stall for a loss.
/// - 2: a TCP sender with segments, a window and retransmissions, and a connection setup.
pub const MODEL_VERSION: u32 = 2;

pub use control::{ControlCommand, answer_line};
pub use metrics::{
    DelayHistogram, DirectionMeasurement, LinkMeasurements, LinkMetrics, LinkMetricsGuard, LinkStateSnapshot,
};
pub use model::{ChunkDecision, Clock, GapWindow, SeededRng, SystemClock};
pub use profile::{
    CustomLinkParams, CustomParamError, Direction, GapSchedule, LinkSpec, MAX_BLACKOUT_EVERY_SECS,
    MAX_BLACKOUT_FOR_SECS, MAX_CUSTOM_DELAY_MS, MAX_CUSTOM_JITTER_MS, MAX_CUSTOM_LOSS_PERCENT, MAX_CUSTOM_RATE_KBIT,
    MIN_BLACKOUT_EVERY_SECS, MIN_BLACKOUT_FOR_SECS, MIN_CUSTOM_RATE_KBIT, NetworkProfile, ProfileName,
    format_profile_table,
};
pub use proxy::{ConnectionCounts, DEFAULT_LISTEN_ADDR, DEFAULT_SEED, LinkProxy, LinkStats, ProxyConfig};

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
    /// A control line is not one of the commands.
    #[error("unknown command '{0}' (expected one of: freeze, unfreeze, strand, sever, stats, profile <name>)")]
    UnknownCommand(String),
    /// The program could not start the thread that reads the commands.
    #[error("failed to start the command thread: {0}")]
    CommandThread(#[source] io::Error),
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
