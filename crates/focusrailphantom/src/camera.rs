// SPDX-License-Identifier: GPL-3.0-only
//! A still camera that takes time to shoot, recharge, write and wake.

use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::Deserialize;

use crate::ParamError;
use crate::clock::Clock;

#[cfg(test)]
mod tests;

/// What one camera can do. Durations are in seconds; charges are in the unit of
/// the battery capacity.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraParams {
    /// From the release to the start of the exposure.
    pub shutter_lag_s: f64,
    /// The exposure time until another one is set.
    pub exposure_s: f64,
    /// From one flash to the next; `None` shoots without a flash.
    pub flash_recycle_s: Option<f64>,
    /// How many shots the write buffer holds.
    pub buffer_shots: u32,
    /// How long one shot takes from the buffer to the card.
    pub write_s: f64,
    /// How many shots the card holds.
    pub card_shots: u64,
    pub battery_capacity: f64,
    pub drain_per_shot: f64,
    pub drain_per_s_awake: f64,
    pub drain_per_s_asleep: f64,
    /// The idle time after which the camera falls asleep.
    pub sleep_after_s: f64,
    /// How long waking up takes.
    pub wake_s: f64,
}

impl CameraParams {
    /// Rejects the first value that no camera can run with.
    pub fn validate(&self) -> Result<(), ParamError> {
        self.timing().map(drop)
    }

    /// Whether `charge` is too little for a shot: none, or less than a shot
    /// drains.
    pub fn too_low_to_shoot(&self, charge: f64) -> bool {
        charge <= 0.0 || charge < self.drain_per_shot
    }

    fn timing(&self) -> Result<Timing, ParamError> {
        if self.buffer_shots == 0 {
            return Err(ParamError {
                field: "buffer_shots",
                reason: "must hold at least one shot",
            });
        }
        let charges = [
            ("battery_capacity", self.battery_capacity),
            ("drain_per_shot", self.drain_per_shot),
            ("drain_per_s_awake", self.drain_per_s_awake),
            ("drain_per_s_asleep", self.drain_per_s_asleep),
        ];
        let bad = |&(_, charge): &(_, f64)| !(charge.is_finite() && charge >= 0.0);
        if let Some((field, _)) = charges.into_iter().find(bad) {
            return Err(ParamError {
                field,
                reason: "must be a number that is not negative",
            });
        }
        let duration = |field, seconds| {
            Duration::try_from_secs_f64(seconds).map_err(|_| ParamError {
                field,
                reason: "must be a number of seconds that is not negative",
            })
        };
        Ok(Timing {
            lag: duration("shutter_lag_s", self.shutter_lag_s)?,
            start_exposure: duration("exposure_s", self.exposure_s)?,
            recycle: duration("flash_recycle_s", self.flash_recycle_s.unwrap_or(0.0))?,
            write: duration("write_s", self.write_s)?,
            sleep_after: duration("sleep_after_s", self.sleep_after_s)?,
            wake: duration("wake_s", self.wake_s)?,
        })
    }
}

/// The durations of a configuration.
#[derive(Debug, Clone, Copy)]
struct Timing {
    lag: Duration,
    /// The exposure time a camera starts with.
    start_exposure: Duration,
    /// Zero without a flash.
    recycle: Duration,
    write: Duration,
    sleep_after: Duration,
    wake: Duration,
}

/// `times_s` as durations, if they make a list that offers `exposure`.
pub(crate) fn exposure_list(
    times_s: &[f64],
    exposure: Duration,
) -> Result<Vec<Duration>, ParamError> {
    // The rules hold for the durations: rounding can end at zero or make two
    // times one.
    let times: Option<Vec<Duration>> = times_s
        .iter()
        .map(|&seconds| Duration::try_from_secs_f64(seconds).ok())
        .collect();
    let times = times
        .filter(|times| {
            times.first().is_some_and(|first| !first.is_zero())
                && times.is_sorted_by(|earlier, later| earlier < later)
        })
        .ok_or(ParamError {
            field: "offered_exposures_s",
            reason: "must list at least one exposure time, all positive and in ascending order",
        })?;
    if !times.contains(&exposure) {
        return Err(ParamError {
            field: "exposure_s",
            reason: "must be one of the offered exposure times",
        });
    }
    Ok(times)
}

/// One shot, as instants of the camera's clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Capture {
    pub exposure_start: Duration,
    pub exposure_end: Duration,
    /// When the shot is fully written to the card.
    pub on_card: Duration,
    /// The focus had drifted when the shot was taken, which its photo gets
    /// from [`Shot::focus_drifted`](crate::image::Shot::focus_drifted).
    pub focus_drifted: bool,
}

/// Why a camera is not ready yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// The previous shot's lag or exposure is running.
    Exposing,
    FlashRecharging,
    BufferFull,
    /// The camera is waking up.
    Asleep,
}

/// Why a camera takes no shot until something about it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    CardFull,
    BatteryEmpty,
}

/// A failure that a caller sets on a camera and clears again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraFault {
    /// The next fire that would take a shot takes none; the fault then clears
    /// itself.
    Misfire,
    /// Every fire reports [`FireError::NoAnswer`], until the fault is cleared.
    NoAnswer,
}

/// A fire that took no shot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FireError {
    /// A fire at `until` finds this reason gone.
    NotReady {
        until: Duration,
        reason: Wait,
    },
    Refused(Refusal),
    /// The trigger failed, by [`CameraFault::Misfire`].
    Misfire,
    /// The camera answers no fire, by [`CameraFault::NoAnswer`].
    NoAnswer,
}

impl fmt::Display for FireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::NotReady { until, reason } => {
                let reason = match reason {
                    Wait::Exposing => "the camera is exposing",
                    Wait::FlashRecharging => "the flash is recharging",
                    Wait::BufferFull => "the buffer is full",
                    Wait::Asleep => "the camera is waking up",
                };
                write!(f, "{reason}; ready at {until:?}")
            }
            Self::Refused(Refusal::CardFull) => f.write_str("the card is full"),
            Self::Refused(Refusal::BatteryEmpty) => f.write_str("the battery is empty"),
            Self::Misfire => f.write_str("the trigger failed and no shot was taken"),
            Self::NoAnswer => f.write_str("the camera does not answer"),
        }
    }
}

impl Error for FireError {}

/// An exposure time that the camera does not offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExposureNotOffered {
    pub time: Duration,
}

impl fmt::Display for ExposureNotOffered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the camera offers no exposure time of {:?}", self.time)
    }
}

impl Error for ExposureNotOffered {}

/// What a camera reports about itself at one instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraStatus {
    /// What a fire at this instant would be told to wait for, and until when;
    /// `None` when it would not wait. An empty battery and a full card are no
    /// waits: see `battery` and `card_free`.
    pub ready: Option<(Duration, Wait)>,
    pub asleep: bool,
    /// The charge left, in the unit of the battery capacity.
    pub battery: f64,
    /// How many more shots the card holds.
    pub card_free: u64,
    /// The shots still waiting in the buffer to be written.
    pub buffered: usize,
}

#[derive(Debug)]
struct State {
    /// The exposure times a caller can set, ascending.
    offered: Vec<Duration>,
    /// The exposure time of the next shot.
    exposure: Duration,
    /// When each buffered shot lands on the card, oldest first.
    writing: VecDeque<Duration>,
    /// When the latest shot's exposure ends.
    exposure_end: Duration,
    /// When the flash has recharged.
    flash_ready: Duration,
    /// When the latest wake ends.
    waking_until: Duration,
    /// Where the idle time counts from: the latest of the last landing, flash
    /// recharge, wake end and the camera's creation.
    idle_since: Duration,
    /// Shots taken, the buffered ones included.
    taken: u64,
    /// The most shots `taken` can reach on the card.
    card_shots: u64,
    /// The number `taken` reaches with the first drifted shot; 0 is never.
    drift_from: u64,
    /// The charge left at `settled`.
    battery: f64,
    settled: Duration,
    misfire: bool,
    no_answer: bool,
}

impl State {
    fn fault(&mut self, fault: CameraFault) -> &mut bool {
        match fault {
            CameraFault::Misfire => &mut self.misfire,
            CameraFault::NoAnswer => &mut self.no_answer,
        }
    }
}

/// A simulated still camera on the clock `C`.
#[derive(Debug)]
pub struct Camera<C> {
    params: CameraParams,
    timing: Timing,
    clock: Arc<C>,
    state: Mutex<State>,
}

impl<C: Clock> Camera<C> {
    /// A camera that is awake, with a full battery and an empty card.
    pub fn new(params: CameraParams, clock: Arc<C>) -> Result<Self, ParamError> {
        let timing = params.timing()?;
        let now = clock.now();
        let state = State {
            offered: vec![timing.start_exposure],
            exposure: timing.start_exposure,
            writing: VecDeque::new(),
            exposure_end: Duration::ZERO,
            flash_ready: Duration::ZERO,
            waking_until: Duration::ZERO,
            idle_since: now,
            taken: 0,
            card_shots: params.card_shots,
            drift_from: 0,
            battery: params.battery_capacity,
            settled: now,
            misfire: false,
            no_answer: false,
        };
        Ok(Self {
            params,
            timing,
            clock,
            state: Mutex::new(state),
        })
    }

    /// Takes a shot, or says why not. It never waits.
    ///
    /// Of several reasons against a shot the first of these is reported:
    /// [`NoAnswer`](FireError::NoAnswer), an empty battery, a full card, a wait
    /// ([`NotReady`](FireError::NotReady)) and [`Misfire`](FireError::Misfire).
    /// A misfire clears itself only in the fire that reports it, and costs no
    /// charge, card space or time.
    pub fn fire(&self) -> Result<Capture, FireError> {
        let (mut state, now) = self.settle();
        if state.no_answer {
            return Err(FireError::NoAnswer);
        }
        if self.params.too_low_to_shoot(state.battery) {
            return Err(FireError::Refused(Refusal::BatteryEmpty));
        }
        if state.taken >= state.card_shots {
            return Err(FireError::Refused(Refusal::CardFull));
        }
        if now > self.sleeps_at(&state) {
            state.waking_until = now.saturating_add(self.timing.wake);
            state.idle_since = state.waking_until;
            return Err(FireError::NotReady {
                until: state.waking_until,
                reason: Wait::Asleep,
            });
        }
        if let Some((until, reason)) = self.pending(&state, now) {
            return Err(FireError::NotReady { until, reason });
        }
        if std::mem::take(&mut state.misfire) {
            return Err(FireError::Misfire);
        }
        let start = now.saturating_add(self.timing.lag);
        let end = start.saturating_add(state.exposure);
        state.exposure_end = end;
        state.flash_ready = start.saturating_add(self.timing.recycle);
        // The card takes one shot at a time.
        let previous = state.writing.back().copied().unwrap_or_default();
        let on_card = end.max(previous).saturating_add(self.timing.write);
        state.writing.push_back(on_card);
        state.idle_since = on_card.max(state.flash_ready);
        state.taken += 1;
        state.battery -= self.params.drain_per_shot;
        Ok(Capture {
            exposure_start: start,
            exposure_end: end,
            on_card,
            focus_drifted: state.drift_from != 0 && state.taken >= state.drift_from,
        })
    }

    /// Sets `fault`; on a camera that has it already, this changes nothing.
    pub fn set_fault(&self, fault: CameraFault) {
        *self.lock().fault(fault) = true;
    }

    /// Clears `fault`; on a camera without it, this changes nothing.
    pub fn clear_fault(&self, fault: CameraFault) {
        *self.lock().fault(fault) = false;
    }

    /// Whether `fault` is set.
    pub fn has_fault(&self, fault: CameraFault) -> bool {
        *self.lock().fault(fault)
    }

    /// Sets the charge left at this instant, in the unit of the battery
    /// capacity; below zero counts as empty.
    pub fn set_battery(&self, charge: f64) {
        self.settle().0.battery = charge.max(0.0);
    }

    /// From the camera's shot number `shot` on, counted from 1, the focus has
    /// drifted; 0 is never. The count is of the shots taken since the camera
    /// was made, a misfire not among them. It neither wakes the camera nor
    /// counts as activity.
    pub fn set_focus_drift(&self, shot: u64) {
        self.lock().drift_from = shot;
    }

    /// Offers the exposure times `times_s`, in seconds and ascending order, in
    /// place of those offered so far. The current exposure time must be among
    /// them. A refused list changes nothing.
    pub fn offer_exposures(&self, times_s: &[f64]) -> Result<(), ParamError> {
        let mut state = self.lock();
        state.offered = exposure_list(times_s, state.exposure)?;
        Ok(())
    }

    /// The exposure times that can be set, ascending. Until a list is
    /// [offered](Self::offer_exposures) that is
    /// [`CameraParams::exposure_s`] alone.
    pub fn offered_exposures(&self) -> Vec<Duration> {
        self.lock().offered.clone()
    }

    /// Sets the exposure time from the next shot on; a running exposure keeps
    /// its end. It neither wakes the camera nor counts as activity, and it is
    /// taken also while the camera can take no shot.
    pub fn set_exposure(&self, time: Duration) -> Result<(), ExposureNotOffered> {
        let mut state = self.lock();
        if !state.offered.contains(&time) {
            return Err(ExposureNotOffered { time });
        }
        state.exposure = time;
        Ok(())
    }

    /// Sets how many more shots the card holds. The shots still in the buffer
    /// are taken already and are not among them.
    pub fn set_card_free(&self, shots: u64) {
        let mut state = self.lock();
        state.card_shots = state.taken.saturating_add(shots);
    }

    /// The charge left at this instant.
    pub fn battery(&self) -> f64 {
        self.settle().0.battery
    }

    /// What the camera would report at this instant. Asking neither takes a
    /// shot nor wakes the camera.
    pub fn status(&self) -> CameraStatus {
        let (state, now) = self.settle();
        let asleep = now > self.sleeps_at(&state);
        let ready = if asleep {
            Some((now.saturating_add(self.timing.wake), Wait::Asleep))
        } else {
            self.pending(&state, now)
        };
        CameraStatus {
            ready,
            asleep,
            battery: state.battery,
            card_free: state.card_shots.saturating_sub(state.taken),
            buffered: state.writing.len(),
        }
    }

    /// Of the waits of an awake camera that run at `now`, the one ending last.
    fn pending(&self, state: &State, now: Duration) -> Option<(Duration, Wait)> {
        let full = state.writing.len() >= self.params.buffer_shots as usize;
        let oldest = state.writing.front().copied().filter(|_| full);
        // Of two waits ending together the one listed last is reported.
        let waits = [
            (oldest.unwrap_or_default(), Wait::BufferFull),
            (state.flash_ready, Wait::FlashRecharging),
            (state.exposure_end, Wait::Exposing),
            (state.waking_until, Wait::Asleep),
        ];
        let pending = waits.into_iter().filter(|&(until, _)| until > now);
        pending.max_by_key(|&(until, _)| until)
    }

    /// The state brought up to this instant.
    fn settle(&self) -> (MutexGuard<'_, State>, Duration) {
        let mut state = self.lock();
        let now = self.clock.now();
        while state.writing.front().is_some_and(|&landing| landing <= now) {
            state.writing.pop_front();
        }
        let sleeps_at = self.sleeps_at(&state);
        let awake = now.min(sleeps_at).saturating_sub(state.settled);
        let asleep = now.saturating_sub(state.settled.max(sleeps_at));
        let drained = awake.as_secs_f64() * self.params.drain_per_s_awake
            + asleep.as_secs_f64() * self.params.drain_per_s_asleep;
        state.battery = (state.battery - drained).max(0.0);
        state.settled = now;
        (state, now)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .expect("no holder of the camera state panics")
    }

    /// The camera is asleep after this instant unless something happens first.
    fn sleeps_at(&self, state: &State) -> Duration {
        state.idle_since.saturating_add(self.timing.sleep_after)
    }
}
