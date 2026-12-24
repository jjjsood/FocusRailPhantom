// SPDX-License-Identifier: GPL-3.0-only
//! The time a simulated device runs on.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A source of time that a device can wait on.
pub trait Clock: Send + Sync {
    /// The time since this clock's epoch.
    fn now(&self) -> Duration;

    /// Waits for `deadline`, releasing `guard` for as long as it blocks. It may
    /// return early, when `wake` is notified or spuriously, so the caller looks
    /// at [`now`](Self::now) again.
    fn wait_until<'a, T>(
        &self,
        guard: MutexGuard<'a, T>,
        wake: &Condvar,
        deadline: Duration,
    ) -> MutexGuard<'a, T>;
}

/// The machine's monotonic time.
#[derive(Debug)]
pub struct RealClock {
    epoch: Instant,
}

impl RealClock {
    /// A clock whose epoch is now.
    pub fn new() -> Self {
        Self {
            epoch: Instant::now(),
        }
    }
}

impl Default for RealClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for RealClock {
    fn now(&self) -> Duration {
        self.epoch.elapsed()
    }

    fn wait_until<'a, T>(
        &self,
        guard: MutexGuard<'a, T>,
        wake: &Condvar,
        deadline: Duration,
    ) -> MutexGuard<'a, T> {
        wake.wait_timeout(guard, deadline.saturating_sub(self.now()))
            .expect("no holder of the waited-on state panics")
            .0
    }
}

/// Time that passes only when it is waited for or advanced.
///
/// A wait jumps to its deadline and returns at once, without releasing the
/// guard: a move on this clock is over before another thread can act on it.
#[derive(Debug, Default)]
pub struct VirtualClock {
    now: Mutex<Duration>,
}

impl VirtualClock {
    /// A clock at its epoch.
    pub fn new() -> Self {
        Self::default()
    }

    /// Lets `by` pass.
    pub fn advance(&self, by: Duration) {
        let mut now = self.now.lock().expect("no holder of the time panics");
        *now = now.saturating_add(by);
    }
}

impl Clock for VirtualClock {
    fn now(&self) -> Duration {
        *self.now.lock().expect("no holder of the time panics")
    }

    fn wait_until<'a, T>(
        &self,
        guard: MutexGuard<'a, T>,
        _wake: &Condvar,
        deadline: Duration,
    ) -> MutexGuard<'a, T> {
        let mut now = self.now.lock().expect("no holder of the time panics");
        *now = (*now).max(deadline);
        guard
    }
}

/// Time that stands where the test puts it, so that a move stays under way while
/// the test looks at it.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct HeldClock(Mutex<Duration>);

#[cfg(test)]
impl HeldClock {
    pub(crate) fn set(&self, seconds: f64) {
        *self.0.lock().unwrap() = Duration::from_secs_f64(seconds);
    }
}

#[cfg(test)]
impl Clock for HeldClock {
    fn now(&self) -> Duration {
        *self.0.lock().unwrap()
    }

    fn wait_until<'a, T>(
        &self,
        guard: MutexGuard<'a, T>,
        wake: &Condvar,
        _deadline: Duration,
    ) -> MutexGuard<'a, T> {
        wake.wait_timeout(guard, Duration::from_millis(1))
            .unwrap()
            .0
    }
}
