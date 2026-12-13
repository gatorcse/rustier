use std::fmt;
use std::str::FromStr;
#[cfg(any(test, feature = "test-util"))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::CacheParseError;

/// Time source used by cache TTL expiration and host throttling.
pub trait Clock: fmt::Debug + Send + Sync {
    /// Current wall-clock time in milliseconds since the Unix epoch.
    fn now_millis(&self) -> u64;
}

/// Default wall-clock implementation backed by [`SystemTime::now`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_millis(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }
}

/// Deterministic controllable clock for testing TTL and throttling without sleeping.
#[cfg(any(test, feature = "test-util"))]
#[derive(Debug)]
pub struct FixedClock {
    millis: AtomicU64,
}

#[cfg(any(test, feature = "test-util"))]
impl FixedClock {
    /// Creates a [`FixedClock`] initialized at `epoch_millis`.
    #[must_use]
    pub fn from_epoch_millis(epoch_millis: u64) -> Self {
        Self {
            millis: AtomicU64::new(epoch_millis),
        }
    }

    /// Sets the clock to `epoch_millis`.
    pub fn set_millis(&self, epoch_millis: u64) {
        self.millis.store(epoch_millis, Ordering::SeqCst);
    }

    /// Advances the clock forward by `duration`.
    pub fn advance(&self, duration: Duration) {
        let add = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        self.millis.fetch_add(add, Ordering::SeqCst);
    }
}

#[cfg(any(test, feature = "test-util"))]
impl Clock for FixedClock {
    fn now_millis(&self) -> u64 {
        self.millis.load(Ordering::SeqCst)
    }
}

/// Cache time-to-live (TTL) duration, matching Coursier's finite/infinite `Duration`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ttl {
    Finite(Duration),
    Infinite,
}

impl Default for Ttl {
    fn default() -> Self {
        Self::Finite(Duration::from_secs(24 * 60 * 60))
    }
}

impl Ttl {
    /// Returns `Some(millis)` for finite TTLs, or `None` for [`Ttl::Infinite`].
    #[must_use]
    pub fn finite_millis(self) -> Option<u64> {
        match self {
            Self::Finite(d) => Some(u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            Self::Infinite => None,
        }
    }
}

/// Parses a Scala-compatible duration string (`"0"`, `"inf"`, `"Inf"`, `"infinite"`,
/// `"24h"`, `"24 hours"`, `"30m"`, `"30 min"`, `"10s"`, `"500ms"`, `"1d"`, `"100us"`, `"100ns"`).
pub fn parse_duration(s: &str) -> Result<Ttl, CacheParseError> {
    let err = |reason: String| CacheParseError::InvalidDuration {
        input: s.to_owned(),
        reason,
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(err("empty duration string".to_owned()));
    }
    if trimmed.bytes().all(|b| b == b'0') {
        return Ok(Ttl::Finite(Duration::ZERO));
    }

    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "inf" | "+inf" | "infinite" | "duration.inf") {
        return Ok(Ttl::Infinite);
    }

    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '+')
        .unwrap_or(trimmed.len());
    let num_part = trimmed[..split_idx].trim();
    let unit_part = trimmed[split_idx..].trim().to_ascii_lowercase();

    if num_part.is_empty() {
        return Err(err("missing numeric value".to_owned()));
    }
    if unit_part.is_empty() {
        return Err(err("missing duration unit".to_owned()));
    }

    let value: f64 = num_part
        .parse()
        .map_err(|e| err(format!("invalid duration number: {e}")))?;
    if !value.is_finite() || value < 0.0 {
        return Err(err(
            "duration value must be finite and non-negative".to_owned()
        ));
    }

    let nanos_per_unit: f64 = match unit_part.as_str() {
        "ns" | "nano" | "nanos" | "nanosecond" | "nanoseconds" => 1.0,
        "us" | "µs" | "micro" | "micros" | "microsecond" | "microseconds" => 1_000.0,
        "ms" | "milli" | "millis" | "millisecond" | "milliseconds" => 1_000_000.0,
        "s" | "sec" | "secs" | "second" | "seconds" => 1_000_000_000.0,
        "m" | "min" | "mins" | "minute" | "minutes" => 60.0 * 1_000_000_000.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3_600.0 * 1_000_000_000.0,
        "d" | "day" | "days" => 86_400.0 * 1_000_000_000.0,
        _ => return Err(err(format!("unknown duration unit '{unit_part}'"))),
    };

    let total_nanos = value * nanos_per_unit;
    if !total_nanos.is_finite() || total_nanos > (u64::MAX as f64) * 1_000_000_000.0 {
        return Ok(Ttl::Infinite);
    }
    let secs = (total_nanos / 1_000_000_000.0).floor();
    let rem_nanos = (total_nanos - secs * 1_000_000_000.0).round() as u32;
    let (extra_secs, subsec_nanos) = if rem_nanos >= 1_000_000_000 {
        (1u64, rem_nanos - 1_000_000_000)
    } else {
        (0u64, rem_nanos)
    };
    Ok(Ttl::Finite(Duration::new(
        (secs as u64).saturating_add(extra_secs),
        subsec_nanos,
    )))
}

impl FromStr for Ttl {
    type Err = CacheParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        parse_duration(s)
    }
}
