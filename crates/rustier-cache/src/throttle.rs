use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use url::Url;

use crate::clock::{Clock, SystemClock};

pub(crate) const DEFAULT_MAX_HTTP_RETRY_AFTER: Duration = Duration::from_secs(5);

/// Whether a host is currently clear for requests or under a rate-limit hold-off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    not(any(test, feature = "test-util")),
    expect(unreachable_pub, reason = "Only re-exported through test_util")
)]
pub enum HoldOff {
    Clear,
    Wait(Duration),
    TooLong(Duration),
}

#[derive(Debug)]
struct HostState {
    not_before_millis: u64,
    delay: Duration,
    too_long: bool,
}

/// Per-origin backoff for `429 Too Many Requests` and `Retry-After`.
///
/// Requests share a pause when the URL scheme, host and port match. Use
/// [`crate::FileCache::with_host_throttle`] to share this state across caches.
/// [`Default`] uses the system clock and doubles the delay from one second up
/// to one minute. A server delay above five seconds fails the request promptly
/// while keeping the pause active for that origin.
#[derive(Debug)]
pub struct HostThrottle {
    enabled: bool,
    initial_delay: Duration,
    max_delay: Option<Duration>,
    delay_multiplier: f64,
    max_retry_after: Option<Duration>,
    clock: Arc<dyn Clock>,
    states: Mutex<HashMap<String, HostState>>,
}

impl Default for HostThrottle {
    fn default() -> Self {
        Self::for_cache(Some(DEFAULT_MAX_HTTP_RETRY_AFTER), Arc::new(SystemClock))
    }
}

impl HostThrottle {
    pub(crate) fn for_cache(max_retry_after: Option<Duration>, clock: Arc<dyn Clock>) -> Self {
        Self::new(
            Duration::from_secs(1),
            Some(Duration::from_secs(60)),
            2.0,
            max_retry_after,
            clock,
        )
    }

    /// Creates an independent throttle with an explicit backoff policy and clock.
    ///
    /// `max_delay` caps the computed backoff. `max_retry_after` limits the server
    /// delay a request will wait for. Pass `None` to omit either limit.
    #[must_use]
    pub fn new(
        initial_delay: Duration,
        max_delay: Option<Duration>,
        delay_multiplier: f64,
        max_retry_after: Option<Duration>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            enabled: true,
            initial_delay,
            max_delay,
            delay_multiplier,
            max_retry_after,
            clock,
            states: Mutex::new(HashMap::new()),
        }
    }

    /// Returns `true` if host throttling is enabled.
    #[must_use]
    pub(crate) const fn enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn record_rate_limit(
        &self,
        url: &str,
        retry_after: Option<Duration>,
    ) -> Option<Duration> {
        if !self.enabled {
            return None;
        }
        let key = host_key(url)?;
        let mut guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.entry(key).or_insert_with(|| HostState {
            not_before_millis: 0,
            delay: self.initial_delay,
            too_long: false,
        });

        let now = self.clock.now_millis();
        let too_long = retry_after
            .zip(self.max_retry_after)
            .is_some_and(|(ra, max_ra)| ra > max_ra);

        if state.not_before_millis <= now {
            let ours = state.delay;
            state.delay = cap_duration(scale_duration(ours, self.delay_multiplier), self.max_delay);
            state.too_long = too_long;
            let delay = retry_after.map_or(ours, |ra| ra.max(ours));
            let delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
            state.not_before_millis = now.saturating_add(delay_ms);
            Some(delay)
        } else {
            state.too_long = state.too_long || too_long;
            if let Some(ra) = retry_after {
                let ra_ms = u64::try_from(ra.as_millis()).unwrap_or(u64::MAX);
                state.not_before_millis = state.not_before_millis.max(now.saturating_add(ra_ms));
            }
            None
        }
    }

    pub(crate) fn check(&self, url: &str) -> HoldOff {
        if !self.enabled {
            return HoldOff::Clear;
        }
        let Some(key) = host_key(url) else {
            return HoldOff::Clear;
        };
        let guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.get(&key) else {
            return HoldOff::Clear;
        };
        let now = self.clock.now_millis();
        if state.not_before_millis <= now {
            HoldOff::Clear
        } else {
            let left = Duration::from_millis(state.not_before_millis - now);
            if state.too_long {
                HoldOff::TooLong(left)
            } else {
                HoldOff::Wait(left)
            }
        }
    }

    /// Resets backoff delay after a normal non-throttled response from `url`'s host.
    pub(crate) fn record_success(&self, url: &str) {
        if !self.enabled {
            return;
        }
        let Some(key) = host_key(url) else {
            return;
        };
        let mut guard = self.states.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.get_mut(&key) {
            state.delay = self.initial_delay;
            state.too_long = false;
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
impl HostThrottle {
    /// Creates an isolated [`HostThrottle`] using the system clock and standard defaults.
    #[must_use]
    pub fn with_defaults() -> Self {
        Self::default()
    }

    /// Creates a no-op throttle that never holds requests off.
    #[must_use]
    pub fn nop() -> Self {
        Self {
            enabled: false,
            initial_delay: Duration::ZERO,
            max_delay: None,
            delay_multiplier: 1.0,
            max_retry_after: None,
            clock: Arc::new(SystemClock),
            states: Mutex::new(HashMap::new()),
        }
    }

    /// Records a `429` response for `url`'s host. Returns `Some(delay)` if this response
    /// initiated the pause, or `None` if a pause was already active.
    pub fn rate_limited(&self, url: &str, retry_after: Option<Duration>) -> Option<Duration> {
        self.record_rate_limit(url, retry_after)
    }

    /// Returns whether requests to `url`'s host should proceed or wait.
    #[must_use]
    pub fn hold_off(&self, url: &str) -> HoldOff {
        self.check(url)
    }

    /// Returns whether this throttle enforces pauses.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled()
    }

    /// Simulates a successful response to reset the backoff for this origin.
    pub fn succeeded(&self, url: &str) {
        self.record_success(url);
    }
}

impl fmt::Display for HoldOff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Clear => write!(f, "clear"),
            Self::Wait(d) => write!(f, "wait({d:?})"),
            Self::TooLong(d) => write!(f, "too-long({d:?})"),
        }
    }
}

fn host_key(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let scheme = parsed.scheme();
    let host = parsed.host_str()?;
    let port = parsed.port().map_or(-1, i32::from);
    Some(format!("{scheme}://{host}:{port}"))
}

pub(crate) fn scale_duration(d: Duration, factor: f64) -> Duration {
    let secs = d.as_secs_f64() * factor;
    if !secs.is_finite() || secs < 0.0 {
        d
    } else {
        Duration::try_from_secs_f64(secs).unwrap_or(d)
    }
}

pub(crate) fn cap_duration(d: Duration, max: Option<Duration>) -> Duration {
    match max {
        Some(m) => d.min(m),
        None => d,
    }
}
